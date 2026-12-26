"""Retrieval eval for the book (roadmap stage A).

    python scripts/book_eval.py pool   [--depth 40] [--only q01,q02]
    python scripts/book_eval.py judge  [--batch 12] [--workers 3]
    python scripts/book_eval.py run    NAME -- <extra uke search args>   (e.g. --mode hybrid)
    python scripts/book_eval.py score  NAME [NAME...]
    python scripts/book_eval.py compare A B   (paired: McNemar on S@5/src@10, sign test on R@50)
    python scripts/book_eval.py agree  [--cli codex] [--sample 400]   (second judge, agreement)
    python scripts/book_eval.py verify NAME [--cli codex] [--top 10]  (answer check by a second model)

Paragraphs are identified by `archive_id:version_sha256:para_index`, so a hit on a window of a
long paragraph and a hit on the whole paragraph are the same paragraph.

`pool` gathers candidates from every search mode for the question and its Arabic version
(TREC-style pooling) into tmp/book_eval/pool/. `judge` labels each pooled paragraph once,
with an LLM through the local `claude` CLI (subscription, no API key):
2 = states the answer, 1 = on the topic only, 0 = unrelated. Judgments are appended to
eval/book/judgments.jsonl and never rewritten. A question with no paragraph labelled 2 is
a "no answer" question. `run` stores a system's ranking in tmp/book_eval/runs/ and adds its first 20 hits to the
pool (judge again after a run of a new system), `score`
reports S@5 (an answer paragraph among the first 5), Recall@20/50 capped at the number of
answer paragraphs, nDCG@10 and P@5, and how many of the first 10 hits were never judged.

Pooled judgments are incomplete by construction: a paragraph no pooled system found is
counted as not relevant. Re-pool after adding a system, then judge the new candidates.
"""
from __future__ import annotations

import argparse
import concurrent.futures as futures
import functools
import json
import math
import os
import shutil
import random
import subprocess
import sys
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(ROOT / "python"))
from uke_reader.book_prompt import judge_prompt
from uke_reader.codex_cli import check_passages

# BOOK_EVAL_SET: another question set with the same layout, e.g. eval/book_independent.
SET = ROOT / os.environ.get("BOOK_EVAL_SET", "eval/book")
QUESTIONS = SET / "questions.jsonl"
JUDGMENTS = SET / "judgments.jsonl"
WORK = ROOT / "tmp" / "book_eval" / SET.name
# BOOK_EVAL_UKE: evaluate another build, e.g. the one before a change.
BUILT_UKE = Path(os.environ.get("BOOK_EVAL_UKE") or
                 ROOT / "target" / "release" / ("uke.exe" if os.name == "nt" else "uke"))
# Searches run from a copy: Windows locks a running exe and `cargo build` would fail for hours.
UKE = WORK / BUILT_UKE.name
JUDGE_MODEL = os.environ.get("BOOK_EVAL_JUDGE_MODEL", "claude-sonnet-5-6")


def questions(only: str | None = None) -> list[dict]:
    qs = [json.loads(line) for line in QUESTIONS.read_text(encoding="utf-8").splitlines() if line.strip()]
    if only:
        wanted = set(only.split(","))
        qs = [q for q in qs if q["id"] in wanted]
    return qs


def para_key(hit: dict) -> str:
    return f"{hit['archive_id']}:{hit['version_sha256']}:{hit['para_index']}"


@functools.cache
def supports_no_rerank(binary: Path) -> bool:
    help_text = subprocess.run(
        [str(binary), "search", "--help"], cwd=ROOT, capture_output=True, check=True, timeout=30,
    ).stdout
    return b"--no-rerank" in help_text.split()


def search(query: str, args: list[str]) -> list[dict]:
    # Preserve the original benchmark defaults across CLI versions.
    options = {arg.split("=", 1)[0] for arg in args}
    if "--mode" not in options:
        args = [*args, "--mode", "lexical"]
    if "--no-rerank" in options or "--rerank" not in options:
        # Older builds already skip reranking and reject --no-rerank.
        args = [arg for arg in args if arg not in ("--rerank", "--no-rerank")]
        if supports_no_rerank(UKE):
            args.append("--no-rerank")
    elif "--rerank-pool" not in options:
        args = [*args, "--rerank-pool", "50"]
    out = subprocess.run(
        [str(UKE), "search", query, "--json", *args],
        capture_output=True, cwd=ROOT, timeout=3600,
    )
    if out.returncode != 0:
        raise RuntimeError(f"uke search {args} failed: {out.stderr.decode('utf-8', 'replace')[-500:]}")
    return json.loads(out.stdout.decode("utf-8"))["hits"]


def queries(q: dict) -> list[str]:
    return [q["question"]] + ([q["arabic"]] if q.get("arabic") else [])


POOL_FROM_RUNS = 20


def add_to_pool(qid: str, hits: list[dict], found_by: str) -> int:
    path = WORK / "pool" / f"{qid}.json"
    path.parent.mkdir(parents=True, exist_ok=True)
    pool = json.loads(path.read_text(encoding="utf-8")) if path.exists() else {}
    for hit in hits:
        key = para_key(hit)
        old = pool.get(key)
        # Keep the longest text seen: the whole paragraph rather than one window.
        if old is None or len(hit["text"]) > len(old["text"]):
            pool[key] = {"quote_uri": hit["quote_uri"], "text": hit["text"],
                         "found_by": sorted(set((old or {}).get("found_by", [])) | {found_by})}
        else:
            old["found_by"] = sorted(set(old["found_by"]) | {found_by})
    path.write_text(json.dumps(pool, ensure_ascii=False, indent=1), encoding="utf-8")
    return len(pool)


def cmd_pool(a: argparse.Namespace) -> None:
    for q in questions(a.only):
        size = 0
        for text in queries(q):
            # Hybrid is fused from these two lists; its top hits come from their tops.
            for mode in ("lexical", "semantic"):
                hits = search(text, ["--mode", mode, "--limit", str(a.depth), "--lang", "all"])
                size = add_to_pool(q["id"], hits, mode)
        print(q["id"], size, "candidates", flush=True)


def load_judgments() -> dict[tuple[str, str], int]:
    out: dict[tuple[str, str], int] = {}
    if JUDGMENTS.exists():
        for line in JUDGMENTS.read_text(encoding="utf-8").splitlines():
            if line.strip():
                j = json.loads(line)
                out[(j["qid"], j["para"])] = j["label"]
    return out


def ask_judge(cli: str, prompt: str) -> str:
    if cli == "claude":
        out = subprocess.run(["claude", "-p", "--model", JUDGE_MODEL], input=prompt.encode("utf-8"),
                             capture_output=True, timeout=600)
        return out.stdout.decode("utf-8", "replace")
    # codex: another vendor; the same call as `python -m uke_reader check`.
    return check_passages(prompt)


def judge_batch(question: str, batch: list[tuple[str, str]], cli: str = "claude") -> dict[str, int]:
    prompt = judge_prompt(question, [text for _, text in batch])
    for attempt in range(3):
        reply = ask_judge(cli, prompt)
        start, end = reply.find("["), reply.rfind("]")
        try:
            labels = json.loads(reply[start:end + 1])
            by_id = {x["id"]: int(x["label"]) for x in labels}
            result = {key: by_id[f"p{i + 1}"] for i, (key, _) in enumerate(batch)}
            if all(v in (0, 1, 2) for v in result.values()):
                return result
        except (ValueError, KeyError, TypeError):
            pass
        time.sleep(10 * (attempt + 1))
    raise RuntimeError(f"judge gave no valid answer: {reply[-300:]}")


def cmd_judge(a: argparse.Namespace) -> None:
    done = load_judgments()
    jobs = []
    for q in questions(a.only):
        path = WORK / "pool" / f"{q['id']}.json"
        if not path.exists():
            continue
        pool = json.loads(path.read_text(encoding="utf-8"))
        todo = [(k, v["text"]) for k, v in pool.items() if (q["id"], k) not in done]
        for i in range(0, len(todo), a.batch):
            jobs.append((q, todo[i:i + a.batch]))
    print(len(jobs), "batches to judge", flush=True)
    JUDGMENTS.parent.mkdir(parents=True, exist_ok=True)
    with futures.ThreadPoolExecutor(a.workers) as pool, JUDGMENTS.open("a", encoding="utf-8", newline="\n") as out:
        running = {pool.submit(judge_batch, q["question"], batch): (q, batch) for q, batch in jobs}
        for n, fut in enumerate(futures.as_completed(running), 1):
            q, batch = running[fut]
            try:
                labels = fut.result()
            except Exception as e:  # one failed batch must not lose the others
                print(q["id"], "judge failed:", e, file=sys.stderr, flush=True)
                continue
            for key, _ in batch:
                out.write(json.dumps({"qid": q["id"], "para": key, "label": labels[key],
                                      "judge": JUDGE_MODEL}, ensure_ascii=False) + "\n")
            out.flush()
            print(f"{n}/{len(jobs)} {q['id']}", flush=True)


def cmd_agree(a: argparse.Namespace) -> None:
    """Label a random sample again with a second judge and report agreement."""
    qs = {q["id"]: q for q in questions()}
    judged = load_judgments()
    out_path = JUDGMENTS.with_name(f"judgments-{a.cli}.jsonl")
    second: dict[tuple[str, str], int] = {}
    if out_path.exists():
        for line in out_path.read_text(encoding="utf-8").splitlines():
            j = json.loads(line)
            second[(j["qid"], j["para"])] = j["label"]
    keys = sorted(judged)
    random.Random(a.seed).shuffle(keys)
    todo = [k for k in keys[:a.sample] if k not in second]
    by_q: dict[str, list[tuple[str, str]]] = {}
    for qid, para in todo:
        text = json.loads((WORK / "pool" / f"{qid}.json").read_text(encoding="utf-8"))[para]["text"]
        by_q.setdefault(qid, []).append((para, text))
    jobs = [(qid, items[i:i + a.batch]) for qid, items in by_q.items() for i in range(0, len(items), a.batch)]
    print(len(jobs), "batches for", a.cli, flush=True)
    with futures.ThreadPoolExecutor(a.workers) as pool, out_path.open("a", encoding="utf-8", newline="\n") as out:
        running = {pool.submit(judge_batch, qs[qid]["question"], batch, a.cli): (qid, batch) for qid, batch in jobs}
        for fut in futures.as_completed(running):
            qid, batch = running[fut]
            try:
                labels = fut.result()
            except Exception as e:  # one failed batch must not lose the others
                print(qid, "judge failed:", e, file=sys.stderr, flush=True)
                continue
            for para, _ in batch:
                second[(qid, para)] = labels[para]
                out.write(json.dumps({"qid": qid, "para": para, "label": labels[para], "judge": a.cli}) + "\n")
            out.flush()
    both = [(judged[k], second[k]) for k in keys[:a.sample] if k in second]
    n = len(both)
    if not n:
        sys.exit("no paragraph was judged by both")
    agree = sum(x == y for x, y in both) / n
    labels = (0, 1, 2)
    pe = sum((sum(x == l for x, _ in both) / n) * (sum(y == l for _, y in both) / n) for l in labels)
    kappa = (agree - pe) / (1 - pe) if pe < 1 else 1.0
    ans = [(x == 2, y == 2) for x, y in both]
    print(f"{n} paragraphs judged by both: exact agreement {agree:.3f}, Cohen kappa {kappa:.3f}")
    print("'states the answer': both", sum(x and y for x, y in ans), "| only first judge",
          sum(x and not y for x, y in ans), "| only", a.cli, sum(y and not x for x, y in ans))


def second_labels(cli: str) -> dict[tuple[str, str], int]:
    path = JUDGMENTS.with_name(f"judgments-{cli}.jsonl")
    out: dict[tuple[str, str], int] = {}
    if path.exists():
        for line in path.read_text(encoding="utf-8").splitlines():
            j = json.loads(line)
            out[(j["qid"], j["para"])] = j["label"]
    return out


def cmd_verify(a: argparse.Namespace) -> None:
    """Answer check: a second model reads the first `top` hits of a run; the question counts as
    answered when it labels one of them 2. Compared with the pool judgments of the first judge."""
    qs = {q["id"]: q for q in questions()}
    ranking = json.loads((WORK / "runs" / f"{a.name}.json").read_text(encoding="utf-8"))
    judged = load_judgments()
    second = second_labels(a.cli)
    todo: dict[str, list[tuple[str, str]]] = {}
    for qid, ranked in ranking.items():
        pool = json.loads((WORK / "pool" / f"{qid}.json").read_text(encoding="utf-8"))
        for para in ranked[:a.top]:
            if (qid, para) not in second and para in pool:
                todo.setdefault(qid, []).append((para, pool[para]["text"]))
    jobs = [(qid, items[i:i + a.batch]) for qid, items in todo.items() for i in range(0, len(items), a.batch)]
    print(len(jobs), "batches for", a.cli, flush=True)
    path = JUDGMENTS.with_name(f"judgments-{a.cli}.jsonl")
    with futures.ThreadPoolExecutor(a.workers) as pool, path.open("a", encoding="utf-8", newline="\n") as out:
        running = {pool.submit(judge_batch, qs[qid]["question"], batch, a.cli): (qid, batch) for qid, batch in jobs}
        for fut in futures.as_completed(running):
            qid, batch = running[fut]
            try:
                labels = fut.result()
            except Exception as e:  # one failed batch must not lose the others
                print(qid, "judge failed:", e, file=sys.stderr, flush=True)
                continue
            for para, _ in batch:
                second[(qid, para)] = labels[para]
                out.write(json.dumps({"qid": qid, "para": para, "label": labels[para], "judge": a.cli}) + "\n")
            out.flush()
    rows = {"answerable": [0, 0], "no answer": [0, 0]}
    for qid, ranked in ranking.items():
        truth = any(l == 2 for (q, _), l in judged.items() if q == qid)
        said = any(second.get((qid, p)) == 2 for p in ranked[:a.top])
        row = rows["answerable" if truth else "no answer"]
        row[0] += 1
        row[1] += said == truth
    for kind, (n, ok) in rows.items():
        print(f"{kind:11} questions: {n:3}, answer check right on {ok} ({ok / max(n, 1):.0%})")


def cmd_run(a: argparse.Namespace) -> None:
    run_dir = WORK / "runs"
    run_dir.mkdir(parents=True, exist_ok=True)
    ranking = {}
    for q in questions(a.only):
        seen, ranked, hits = set(), [], []
        for hit in search(q["question"], ["--limit", "50", *a.search_args]):
            key = para_key(hit)
            if key not in seen:
                seen.add(key)
                ranked.append(key)
                hits.append(hit)
        ranking[q["id"]] = ranked
        # Every evaluated system adds its first hits to the pool, so `judge` labels them.
        add_to_pool(q["id"], hits[:POOL_FROM_RUNS], f"run:{a.name}")
        print(q["id"], len(ranked), flush=True)
    (run_dir / f"{a.name}.json").write_text(json.dumps(ranking, indent=1), encoding="utf-8")


def dcg(gains: list[int]) -> float:
    return sum((2 ** g - 1) / math.log2(i + 2) for i, g in enumerate(gains))


def cmd_score(a: argparse.Namespace) -> None:
    judged = load_judgments()
    qs = questions()
    answers = {q["id"]: {p for (qid, p), l in judged.items() if qid == q["id"] and l == 2} for q in qs}
    graded = {q["id"]: {p: l for (qid, p), l in judged.items() if qid == q["id"]} for q in qs}
    with_answer = [q["id"] for q in qs if answers[q["id"]]]
    print(f"{len(with_answer)} questions with an answer paragraph, {len(qs) - len(with_answer)} without")
    # Questions written from an article know their source paragraph regardless of pooling.
    sources: dict[str, set[str]] = {}
    for line in JUDGMENTS.read_text(encoding="utf-8").splitlines():
        j = json.loads(line)
        if j.get("judge") == "source-of-question":
            sources.setdefault(j["qid"], set()).add(j["para"])
    if sources:
        print(f"{len(sources)} questions with a known source paragraph (src@10: found in the first 10)")
    print(f"{'run':24} {'S@5':>6} {'R@20':>6} {'R@50':>6} {'nDCG@10':>8} {'P@5':>6} {'unjudged@10':>11}"
          + (f" {'src@10':>7}" if sources else ""))
    for name in a.names:
        ranking = json.loads((WORK / "runs" / f"{name}.json").read_text(encoding="utf-8"))
        s5 = r20 = r50 = ndcg = p5 = unjudged = 0.0
        for qid in with_answer:
            ranked = ranking.get(qid, [])
            rel = answers[qid]
            s5 += any(p in rel for p in ranked[:5])
            # Capped recall: a question with 40 answer paragraphs cannot have them all in 20.
            r20 += len(rel & set(ranked[:20])) / min(len(rel), 20)
            r50 += len(rel & set(ranked[:50])) / min(len(rel), 50)
            gains = [graded[qid].get(p, 0) for p in ranked[:10]]
            ideal = sorted(graded[qid].values(), reverse=True)[:10]
            ndcg += dcg(gains) / dcg(ideal) if dcg(ideal) else 0.0
            p5 += sum(1 for p in ranked[:5] if p in rel) / 5
            unjudged += sum(1 for p in ranked[:10] if p not in graded[qid])
        n = len(with_answer) or 1
        src = sum(bool(paras & set(ranking.get(qid, [])[:10])) for qid, paras in sources.items())
        print(f"{name:24} {s5 / n:6.3f} {r20 / n:6.3f} {r50 / n:6.3f} {ndcg / n:8.3f} {p5 / n:6.3f} {unjudged / n:11.1f}"
              + (f" {src / len(sources):7.3f}" if sources else ""))


def mcnemar_p(only_a: int, only_b: int) -> float:
    """Exact two-sided McNemar test: binomial on the discordant questions."""
    n, k = only_a + only_b, min(only_a, only_b)
    if n == 0:
        return 1.0
    return min(1.0, 2 * sum(math.comb(n, i) for i in range(k + 1)) / 2 ** n)


def cmd_compare(a: argparse.Namespace) -> None:
    """Paired comparison of two runs on the same questions (S@5, src@10: McNemar; R@50: sign test)."""
    judged = load_judgments()
    answers: dict[str, set[str]] = {}
    for (qid, p), label in judged.items():
        if label == 2:
            answers.setdefault(qid, set()).add(p)
    sources: dict[str, set[str]] = {}
    for line in JUDGMENTS.read_text(encoding="utf-8").splitlines():
        j = json.loads(line)
        if j.get("judge") == "source-of-question":
            sources.setdefault(j["qid"], set()).add(j["para"])
    runs = [json.loads((WORK / "runs" / f"{n}.json").read_text(encoding="utf-8")) for n in (a.a, a.b)]
    # Pair only questions both runs answered (a run made with --only covers a subset).
    common = set(runs[0]) & set(runs[1])
    skipped = [q["id"] for q in questions() if q["id"] in answers and q["id"] not in common]
    if skipped:
        print(f"{len(skipped)} questions missing from a run and left out: {', '.join(skipped)}")
    qids = [q["id"] for q in questions() if q["id"] in answers and q["id"] in common]
    sources = {q: paras for q, paras in sources.items() if q in common}
    if not qids:
        raise SystemExit("no common questions with an answer paragraph")

    def paired(name, pairs):
        only_a = sum(1 for x, y in pairs if x and not y)
        only_b = sum(1 for x, y in pairs if y and not x)
        print(f"{name:8} {a.a}: {sum(x for x, _ in pairs)}/{len(pairs)}  {a.b}: {sum(y for _, y in pairs)}/{len(pairs)}"
              f"  only {a.a}: {only_a}  only {a.b}: {only_b}  p={mcnemar_p(only_a, only_b):.3f}")

    paired("S@5", [tuple(bool(answers[q] & set(r.get(q, [])[:5])) for r in runs) for q in qids])
    if sources:
        paired("src@10", [tuple(bool(sources[q] & set(r.get(q, [])[:10])) for r in runs) for q in sources])
    r50 = [tuple(len(answers[q] & set(r.get(q, [])[:50])) / min(len(answers[q]), 50) for r in runs) for q in qids]
    better = sum(1 for x, y in r50 if y > x)
    worse = sum(1 for x, y in r50 if y < x)
    print(f"R@50     mean {sum(x for x, _ in r50) / len(r50):.3f} -> {sum(y for _, y in r50) / len(r50):.3f}"
          f"  {a.b} better on {better}, worse on {worse}  sign-test p={mcnemar_p(better, worse):.3f}")


def main() -> None:
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = p.add_subparsers(dest="cmd", required=True)
    s = sub.add_parser("pool"); s.add_argument("--depth", type=int, default=40); s.add_argument("--only")
    s = sub.add_parser("judge"); s.add_argument("--batch", type=int, default=12)
    s.add_argument("--workers", type=int, default=3); s.add_argument("--only")
    s = sub.add_parser("agree"); s.add_argument("--cli", default="codex"); s.add_argument("--sample", type=int, default=400)
    s.add_argument("--seed", type=int, default=1); s.add_argument("--batch", type=int, default=12)
    s.add_argument("--workers", type=int, default=3)
    s = sub.add_parser("verify"); s.add_argument("name"); s.add_argument("--cli", default="codex")
    s.add_argument("--top", type=int, default=10); s.add_argument("--batch", type=int, default=10)
    s.add_argument("--workers", type=int, default=3)
    s = sub.add_parser("run"); s.add_argument("name"); s.add_argument("--only")
    s.add_argument("search_args", nargs=argparse.REMAINDER)
    s = sub.add_parser("score"); s.add_argument("names", nargs="+")
    s = sub.add_parser("compare"); s.add_argument("a"); s.add_argument("b")
    a = p.parse_args()
    if getattr(a, "search_args", None) and a.search_args[0] == "--":
        a.search_args = a.search_args[1:]
    if a.cmd in ("pool", "run"):
        WORK.mkdir(parents=True, exist_ok=True)
        shutil.copy2(BUILT_UKE, UKE)
    {"pool": cmd_pool, "judge": cmd_judge, "agree": cmd_agree, "verify": cmd_verify, "run": cmd_run, "score": cmd_score,
     "compare": cmd_compare}[a.cmd](a)


if __name__ == "__main__":
    main()

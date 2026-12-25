"""Run the book eval questions through RAGFlow retrieval and score them like UKE.

    python rf_eval.py run NAME [--rerank]      # both question sets
    python rf_eval.py judge                     # label new chunks with the same judge and prompt
    python rf_eval.py score NAME...

RAGFlow returns its own chunks, not UKE paragraphs, so its hits are judged on their own text
(key rf:<chunk id>) with the same prompt and judge. src@10: a chunk among the first 10 contains
the question's answer_quote (normalized whitespace)."""
import json, math, os, re, sys
from concurrent import futures
from pathlib import Path
ROOT = Path(r"C:\Users\Dell\Documents\UKE")
sys.path.insert(0, str(ROOT / "scripts"))
import book_eval as be  # noqa: E402  (prompt, judge, dcg)
from rf import login, BASE  # noqa: E402
SETS = ["book", "book_independent"]
RERANK = "bge-reranker-v2-m3-FP16.gguf@rerank@OpenAI-API-Compatible"
WORK = ROOT / "tmp" / "book_eval" / "ragflow"
def qs(set_):
    return [json.loads(l) for l in (ROOT / "eval" / set_ / "questions.jsonl").read_text(encoding="utf-8").splitlines() if l.strip()]
def jpath(set_):
    return ROOT / "eval" / set_ / "judgments-ragflow.jsonl"
def load(set_):
    out = {}
    if jpath(set_).exists():
        for l in jpath(set_).read_text(encoding="utf-8").splitlines():
            j = json.loads(l); out[(j["qid"], j["para"])] = j["label"]
    return out
def run(name, rerank):
    s = login(); ds = json.load(open(Path(__file__).with_name("rf_state.json")))["dataset"]
    for set_ in SETS:
        res = {}
        for q in qs(set_):
            body = {"dataset_ids": [ds], "question": q["question"], "page_size": 50}
            if rerank: body["rerank_id"] = RERANK
            for attempt in range(3):
                r = s.post(f"{BASE}/api/v1/retrieval", json=body, timeout=600).json()
                if r.get("code") == 0: break
                s = login()
            chunks = (r.get("data") or {}).get("chunks", [])
            res[q["id"]] = [{"key": "rf:" + c["id"], "doc": c.get("document_keyword") or c.get("docnm_kwd"), "text": c["content"]} for c in chunks]
            print(set_, q["id"], len(chunks), flush=True)
        (WORK / set_).mkdir(parents=True, exist_ok=True)
        (WORK / set_ / f"{name}.json").write_text(json.dumps(res, ensure_ascii=False), encoding="utf-8")
def judge(top=10, workers=3):
    for set_ in SETS:
        done = load(set_); qmap = {q["id"]: q for q in qs(set_)}; todo = {}
        for f in (WORK / set_).glob("*.json"):
            for qid, hits in json.loads(f.read_text(encoding="utf-8")).items():
                for h in hits[:top]:
                    if (qid, h["key"]) not in done:
                        todo.setdefault(qid, {})[h["key"]] = h["text"]
        jobs = [(qid, list(d.items())[i:i + 10]) for qid, d in todo.items() for i in range(0, len(d), 10)]
        print(set_, len(jobs), "batches", flush=True)
        with futures.ThreadPoolExecutor(workers) as pool, jpath(set_).open("a", encoding="utf-8", newline="\n") as out:
            run_ = {pool.submit(be.judge_batch, qmap[qid]["question"], b): (qid, b) for qid, b in jobs}
            for fut in futures.as_completed(run_):
                qid, b = run_[fut]
                try: labels = fut.result()
                except Exception as e: print("judge failed", e, flush=True); continue
                for k, _ in b:
                    out.write(json.dumps({"qid": qid, "para": k, "label": labels[k], "judge": be.JUDGE_MODEL}) + "\n")
def norm(t): return re.sub(r"\s+", " ", t).strip()
def score(names):
    for set_ in SETS:
        J = load(set_); Q = qs(set_)
        uke_answerable = {q["id"] for q in Q if any(l == 2 for (qid, _), l in be_judgments(set_).items() if qid == q["id"])}
        print(f"\n{set_}: {len(uke_answerable)} answerable questions (by UKE pool judgments)")
        print(f"{'run':20} {'S@5':>6} {'DCG@10n':>8} {'P@5':>6} {'src@10':>7} {'unjudged@10':>11}")
        UJ = be_judgments(set_)
        sources = {}
        for l in (ROOT / "eval" / set_ / "judgments.jsonl").read_text(encoding="utf-8").splitlines():
            j = json.loads(l)
            if j.get("judge") == "source-of-question": sources.setdefault(j["qid"], set()).add(j["para"])
        for name in names:
            if name.startswith("uke:"):
                # UKE paragraphs, scored with the same formulas (DCG@10 against ten answer passages).
                R = json.loads((ROOT / "tmp" / "book_eval" / set_ / "runs" / f"{name[4:]}.json").read_text(encoding="utf-8"))
                s5 = nd = p5 = un = src = nsrc = 0
                for q in Q:
                    if q["id"] not in uke_answerable: continue
                    keys = R.get(q["id"], [])[:10]
                    labs = [UJ.get((q["id"], k)) for k in keys]
                    un += sum(l is None for l in labs); labs = [l or 0 for l in labs]
                    s5 += 2 in labs[:5]; p5 += sum(l == 2 for l in labs[:5]) / 5
                    ideal = [2] * 10  # absolute: comparable across chunkings
                    nd += be.dcg(labs) / be.dcg(ideal) if be.dcg(ideal) else 0
                    if q["id"] in sources:
                        nsrc += 1; src += bool(sources[q["id"]] & set(keys))
                n = len(uke_answerable)
                print(f"{name:20} {s5/n:6.3f} {nd/n:8.3f} {p5/n:6.3f} {(src/nsrc if nsrc else float('nan')):7.3f} {un/n:11.1f}")
                continue
            R = json.loads((WORK / set_ / f"{name}.json").read_text(encoding="utf-8"))
            s5 = nd = p5 = un = src = nsrc = 0
            for q in Q:
                if q["id"] not in uke_answerable: continue
                hits = R.get(q["id"], [])[:10]
                labs = [J.get((q["id"], h["key"])) for h in hits]
                un += sum(l is None for l in labs); labs = [l or 0 for l in labs]
                s5 += 2 in labs[:5]; p5 += sum(l == 2 for l in labs[:5]) / 5
                ideal = [2] * 10  # absolute: comparable across chunkings
                nd += be.dcg(labs) / be.dcg(ideal) if be.dcg(ideal) else 0
                if q.get("answer_quote"):
                    nsrc += 1; aq = norm(q["answer_quote"])[:120]
                    src += any(aq in norm(h["text"]) for h in hits)
            n = len(uke_answerable)
            print(f"{name:20} {s5/n:6.3f} {nd/n:8.3f} {p5/n:6.3f} {(src/nsrc if nsrc else float('nan')):7.3f} {un/n:11.1f}")
def be_judgments(set_):
    out = {}
    for l in (ROOT / "eval" / set_ / "judgments.jsonl").read_text(encoding="utf-8").splitlines():
        j = json.loads(l); out[(j["qid"], j["para"])] = j["label"]
    return out
if __name__ == "__main__":
    cmd = sys.argv[1]
    if cmd == "run": run(sys.argv[2], "--rerank" in sys.argv)
    elif cmd == "judge": judge()
    elif cmd == "score": score(sys.argv[2:])

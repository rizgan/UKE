"""Minimal OpenRouter FRAMES bench: A/A transport check, then 12 preregistered A/B pairs."""

from __future__ import annotations

import hashlib
import json
import os
import subprocess
import sys
import time
from dataclasses import dataclass
from pathlib import Path
from typing import Any, Callable

from . import research
from .frames_epoch2 import COUNT_LIVE_INPUT_NEWLINE
from .openrouter import make_openrouter_infer

ENV_API_KEY = "OPENROUTER_API_KEY"
MODEL = "qwen/qwen3.8-flash"
PROVIDER = "alibaba"
TEMPERATURE = 0
SEED = 42
MAX_TOKENS = 1024

DEFAULT_PRIOR_CONFIRMED_TOKENS = 517_745
UNKNOWN_RESERVE_TOKENS = 220_000
ENDPOINT_MAX_INPUT_TOKENS = 983_616
TOKEN_LIMIT = 4_000_000
AA_ADMISSION_LIMIT = 250_000
BUDGET_USD = 2.0
MAX_AA_INPUT_SPREAD = 0.05

# Worst-case pre-POST reserve (endpoint context max × pessimistic input rate + max output).
WORST_INPUT_USD_PER_M = 0.20
_OUTPUT_USD_PER_M = 0.47
PER_CALL_RESERVE_TOKENS = ENDPOINT_MAX_INPUT_TOKENS + MAX_TOKENS

PAIRS: list[tuple[str, int]] = [
    ("first", 569),
    ("holdout", 751),
    ("first", 743),
    ("holdout", 495),
    ("first", 390),
    ("holdout", 702),
    ("first", 808),
    ("holdout", 376),
    ("first", 144),
    ("holdout", 777),
    ("first", 703),
    ("holdout", 223),
]

OPENROUTER_AA_DIR = "tmp/frames-openrouter-aa"
CODEX_AB_DIR = "tmp/frames-codex-luna-ab"


def openrouter_api_key_configured() -> bool:
    """True iff OPENROUTER_API_KEY is present in the process environment (boolean gate only)."""
    return bool(os.environ.get(ENV_API_KEY, "").strip())


def _read_json(path: Path) -> Any:
    return json.loads(path.read_bytes())


def _write_json(path: Path, value: Any, *, exclusive: bool = True) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    mode = "x" if exclusive else "w"
    with path.open(mode, encoding="utf-8") as fp:
        json.dump(value, fp, indent=2, ensure_ascii=False)


def _sha256_file(path: Path) -> str:
    return hashlib.sha256(path.read_bytes()).hexdigest()


def per_call_cost_reserve_usd() -> float:
    return (
        ENDPOINT_MAX_INPUT_TOKENS * WORST_INPUT_USD_PER_M + MAX_TOKENS * _OUTPUT_USD_PER_M
    ) / 1_000_000


def aa_attempts_root(run_root: Path) -> Path:
    return run_root / "aa" / "attempts"


def bench_attempt_roots(run_root: Path) -> list[Path]:
    roots: list[Path] = []
    for rel in ("aa/attempts", "attempts"):
        path = run_root / rel
        if path.is_dir():
            roots.append(path)
    return roots


def load_bench_constants(repo: Path) -> dict[str, int]:
    path = repo / OPENROUTER_AA_DIR / "protocol.json"
    if not path.is_file():
        return {
            "prior_confirmed": DEFAULT_PRIOR_CONFIRMED_TOKENS,
            "unknown_reserve": UNKNOWN_RESERVE_TOKENS,
            "aa_admission_limit": AA_ADMISSION_LIMIT,
            "max_aa_input_spread": MAX_AA_INPUT_SPREAD,
        }
    protocol = _read_json(path)
    return {
        "prior_confirmed": int(protocol.get("prior_confirmed", DEFAULT_PRIOR_CONFIRMED_TOKENS)),
        "unknown_reserve": int(protocol.get("historical_unknown_reserve", UNKNOWN_RESERVE_TOKENS)),
        "aa_admission_limit": int(protocol.get("aa_admission_limit", AA_ADMISSION_LIMIT)),
        "aa_admission_step_reserve": int(protocol.get("per_call_reserve", UNKNOWN_RESERVE_TOKENS)),
        "max_aa_input_spread": float(protocol.get("max_relative_full_input_spread", MAX_AA_INPUT_SPREAD)),
    }


@dataclass
class BenchAccounting:
    prior_confirmed: int = DEFAULT_PRIOR_CONFIRMED_TOKENS
    unknown_reserve: int = UNKNOWN_RESERVE_TOKENS
    per_call_reserve: int = PER_CALL_RESERVE_TOKENS
    token_limit: int = TOKEN_LIMIT
    budget_usd: float = BUDGET_USD
    cost_reserve_usd: float = 0.0

    def __post_init__(self) -> None:
        if self.cost_reserve_usd <= 0:
            self.cost_reserve_usd = per_call_cost_reserve_usd()

    def iter_attempt_manifests(self, run_root: Path) -> list[dict[str, Any]]:
        manifests: list[dict[str, Any]] = []
        roots = bench_attempt_roots(run_root)
        if not roots:
            roots = [run_root / "attempts"]
        for attempts_root in roots:
            for path in sorted(attempts_root.glob("*/*/attempt.json")):
                doc = _read_json(path)
                if not doc.get("accounting_complete"):
                    raise RuntimeError(f"unknown token usage: {path}")
                receipt = doc.get("billing_receipt")
                if not isinstance(receipt, dict):
                    raise RuntimeError(f"missing billing receipt: {path}")
                manifests.append(doc)
        return manifests

    def spent_tokens(self, run_root: Path) -> int:
        total = 0
        for doc in self.iter_attempt_manifests(run_root):
            receipt = doc["billing_receipt"]
            total += int(receipt["totalTokens"])
        return total

    def spent_usd(self, run_root: Path) -> float:
        total = 0.0
        for doc in self.iter_attempt_manifests(run_root):
            receipt = doc["billing_receipt"]
            cost = receipt.get("cost")
            if cost is None:
                raise RuntimeError("unknown USD spend: cost missing on completed attempt")
            total += float(cost)
        return total

    def _spent_tokens_under(self, attempts_root: Path) -> int:
        total = 0
        if not attempts_root.is_dir():
            return 0
        for path in sorted(attempts_root.glob("*/*/attempt.json")):
            doc = _read_json(path)
            if not doc.get("accounting_complete"):
                raise RuntimeError(f"unknown token usage: {path}")
            receipt = doc.get("billing_receipt")
            if not isinstance(receipt, dict):
                raise RuntimeError(f"missing billing receipt: {path}")
            total += int(receipt["totalTokens"])
        return total

    def aa_spent_tokens(self, run_root: Path) -> int:
        return self._spent_tokens_under(aa_attempts_root(run_root))

    def _spent_usd_under(self, attempts_root: Path) -> float:
        total = 0.0
        if not attempts_root.is_dir():
            return 0.0
        for path in sorted(attempts_root.glob("*/*/attempt.json")):
            doc = _read_json(path)
            if not doc.get("accounting_complete"):
                raise RuntimeError(f"unknown token usage: {path}")
            receipt = doc.get("billing_receipt")
            if not isinstance(receipt, dict):
                raise RuntimeError(f"missing billing receipt: {path}")
            cost = receipt.get("cost")
            if cost is None:
                raise RuntimeError("unknown USD spend: cost missing on completed attempt")
            total += float(cost)
        return total

    def aa_spent_usd(self, run_root: Path) -> float:
        return self._spent_usd_under(aa_attempts_root(run_root))

    def admit_tokens(self, run_root: Path, *, extra_reserve: int | None = None) -> None:
        reserve = self.per_call_reserve if extra_reserve is None else extra_reserve
        spent = self.spent_tokens(run_root)
        projected = self.prior_confirmed + self.unknown_reserve + spent + reserve
        if projected > self.token_limit:
            raise RuntimeError(
                f"token admission refused: prior={self.prior_confirmed} unknown={self.unknown_reserve} "
                f"spent={spent} reserve={reserve} limit={self.token_limit}"
            )

    def admit_usd(self, run_root: Path) -> None:
        spent = self.spent_usd(run_root)
        if spent + self.cost_reserve_usd > self.budget_usd:
            raise RuntimeError(
                f"USD admission refused: spent={spent:.6f} reserve={self.cost_reserve_usd:.6f} "
                f"budget={self.budget_usd}"
            )


def parse_main_argv(argv: list[str], *, default_run_root: Path) -> tuple[str, Path, bool]:
    args = [a for a in argv if a != "--live"]
    live = len(args) != len(argv)
    phase = args[0] if args else "dry-run"
    run_root = default_run_root
    for token in args[1:]:
        if token.startswith("-"):
            raise SystemExit(f"unknown flag {token!r}")
        if run_root != default_run_root:
            raise SystemExit("too many positional arguments")
        run_root = Path(token).resolve()
    return phase, run_root, live


def aa_transport_verified(run_root: Path) -> bool:
    path = run_root / "aa-result.json"
    if not path.is_file():
        return False
    doc = _read_json(path)
    return bool(doc.get("transport_ok")) and not doc.get("dry_run")


def require_aa_transport(run_root: Path) -> None:
    if not aa_transport_verified(run_root):
        raise RuntimeError("A/B refused until verified successful A/A transport")


def load_aa_material(repo: Path) -> dict[str, Any]:
    aa = repo / OPENROUTER_AA_DIR
    protocol_path = aa / "protocol.json"
    request_path = aa / "request.json"
    if not protocol_path.is_file() or not request_path.is_file():
        raise FileNotFoundError(f"missing A/A materials under {aa}")
    protocol = _read_json(protocol_path)
    request_bytes = request_path.read_bytes()
    request_sha = hashlib.sha256(request_bytes).hexdigest()
    if protocol.get("request_sha256") and protocol["request_sha256"] != request_sha:
        raise ValueError("request.json does not match protocol request_sha256")
    source = repo / protocol["source"]
    if not source.is_file():
        raise FileNotFoundError(source)
    source_sha = _sha256_file(source)
    if protocol.get("source_sha256") and protocol["source_sha256"] != source_sha:
        raise ValueError("A/A source prompt bytes do not match protocol source_sha256")
    saved = json.loads(request_bytes.decode("utf-8"))
    if saved.get("model") != MODEL:
        raise ValueError(f"A/A request model must be {MODEL!r}")
    only = saved.get("provider", {}).get("only") or []
    if only != [PROVIDER] or saved.get("provider", {}).get("allow_fallbacks") is not False:
        raise ValueError("A/A request must pin Alibaba only without fallback")
    if saved.get("temperature") != TEMPERATURE or saved.get("seed") != SEED:
        raise ValueError("A/A request must use temperature 0 and seed 42")
    from . import SYSTEM
    from .openrouter import _messages

    prompt = source.read_text(encoding="utf-8")
    rebuilt_user = _messages(prompt)[1]["content"]
    if saved["messages"][1]["content"] != rebuilt_user:
        raise ValueError("A/A request user message does not match epoch2 source prompt")
    if not prompt.startswith(SYSTEM):
        raise ValueError("A/A source must include frozen SYSTEM prefix")
    return {
        "protocol": protocol,
        "request": saved,
        "request_sha256": request_sha,
        "source_path": source,
        "source_sha256": source_sha,
        "user_prompt": prompt,
    }


def load_ab_protocol(repo: Path) -> dict[str, Any]:
    path = repo / CODEX_AB_DIR / "protocol.json"
    if not path.is_file():
        raise FileNotFoundError(path)
    protocol = _read_json(path)
    if list(map(tuple, protocol.get("pairs", []))) != PAIRS:
        raise ValueError("A/B pairs do not match preregistered cohort")
    return protocol


def question_for_pair(repo: Path, sample: str, qid: int) -> str:
    comp = repo / "tmp" / "count_live" / sample / "comparison.json"
    row = next(x for x in _read_json(comp) if x["id"] == qid)
    return row["question"]


def default_uke_binary(repo: Path) -> Path:
    exe = repo / "target" / "release" / "uke.exe"
    if not exe.is_file():
        raise FileNotFoundError(f"UKE binary missing: {exe}")
    return exe


def make_corpus(repo: Path, sample: str, *, binary: Path | None = None):
    from .__main__ import Corpus

    data = repo / "tmp" / "table_trial" / sample / "final"
    uke = binary or default_uke_binary(repo)
    os.environ.update(
        UKE_CORPUS_ID=f"tables-{sample}",
        UKE_LEXICAL_CACHE="1",
        UKE_LEXICAL_CACHE_DIR=str((data / "cache" / "lexical").resolve()),
    )
    return Corpus(str(uke.resolve()), f"framestables{sample}", data / "uke_md")


class InvalidModelDecision(RuntimeError):
    pass


def _search_has_nonempty_query(decision: dict[str, Any]) -> bool:
    searches = decision.get("search", [])
    if not isinstance(searches, list):
        return False
    for term in searches:
        if isinstance(term, str):
            if term.strip():
                return True
            continue
        if not isinstance(term, dict):
            continue
        q = term.get("q")
        if isinstance(q, str) and q.strip() and not term.get("doc"):
            return True
    return False


def _require_first_search(step: str | int, decision: dict[str, Any], *, history_len: int) -> None:
    if step != 0 or history_len > 0:
        return
    if "answer" in decision:
        raise InvalidModelDecision("answer before mandatory first UKE search")
    if not _search_has_nonempty_query(decision):
        raise InvalidModelDecision("first step must include UKE search with a non-empty query")


def _elapsed(start: float) -> float:
    return round(time.perf_counter() - start, 4)


def run_aa(
    repo: Path,
    run_root: Path,
    *,
    live: bool,
    accounting: BenchAccounting | None = None,
    infer_factory: Callable[[Path], Any] | None = None,
    max_input_spread: float = MAX_AA_INPUT_SPREAD,
    aa_admission_limit: int = AA_ADMISSION_LIMIT,
    aa_admission_step_reserve: int = UNKNOWN_RESERVE_TOKENS,
) -> dict[str, Any]:
    """Two byte-identical OpenRouter calls (A/A). Dry-run validates materials only."""
    accounting = accounting or BenchAccounting()
    material = load_aa_material(repo)
    aa_root = run_root / "aa"
    aa_root.mkdir(parents=True, exist_ok=True)
    attempts = aa_root / "attempts"
    attempts.mkdir(exist_ok=True)

    result: dict[str, Any] = {
        "stage": "aa",
        "live": live,
        "api_key_configured": openrouter_api_key_configured(),
        "model": MODEL,
        "provider": PROVIDER,
        "request_sha256": material["request_sha256"],
        "source_sha256": material["source_sha256"],
        "calls": [],
        "per_call_reserve_tokens": PER_CALL_RESERVE_TOKENS,
        "per_call_cost_reserve_usd": accounting.cost_reserve_usd,
    }
    if not live:
        accounting.admit_tokens(run_root, extra_reserve=PER_CALL_RESERVE_TOKENS * 2)
        accounting.admit_usd(run_root)
        result["dry_run"] = True
        result["token_admission_ok"] = True
        _write_json(run_root / "aa-status.json", result, exclusive=False)
        return result

    if not openrouter_api_key_configured():
        raise RuntimeError(f"{ENV_API_KEY} is not set; refuse paid A/A")
    factory = infer_factory or (
        lambda root: make_openrouter_infer(
            MODEL,
            PROVIDER,
            root,
            max_tokens=MAX_TOKENS,
            temperature=TEMPERATURE,
            seed=SEED,
        )
    )
    infer = factory(attempts)
    prompt = material["user_prompt"]
    generation_ids: list[str] = []
    request_digests: list[str] = []
    for idx in range(2):
        accounting.admit_tokens(run_root)
        accounting.admit_usd(run_root)
        if accounting.aa_spent_tokens(run_root) + aa_admission_step_reserve > aa_admission_limit:
            raise RuntimeError("A/A admission limit exceeded")
        step_dir = attempts / str(idx)
        before = set(step_dir.glob("*/attempt.json")) if step_dir.is_dir() else set()
        t0 = time.perf_counter()
        decision = infer(idx, prompt, False, False)
        _require_first_search(0, decision, history_len=0)
        after = set(step_dir.glob("*/attempt.json")) - before
        if len(after) != 1:
            raise RuntimeError("expected one attempt directory per A/A call")
        attempt_path = next(iter(after))
        manifest = _read_json(attempt_path)
        if manifest.get("model") != MODEL:
            raise RuntimeError("model substitution detected")
        req_sha = manifest.get("request_body_sha256")
        if req_sha != material["request_sha256"]:
            raise RuntimeError("A/A request body sha256 does not match preregistered materials")
        request_digests.append(str(req_sha))
        gen = manifest.get("completion_id")
        if not isinstance(gen, str) or not gen.strip() or gen in generation_ids:
            raise RuntimeError("generation id missing or reused")
        generation_ids.append(gen)
        receipt = manifest["billing_receipt"]
        input_prompt = int(receipt["usage_raw"]["prompt_tokens"])
        if input_prompt <= 0:
            raise RuntimeError("A/A prompt_tokens missing or zero")
        result["calls"].append(
            {
                "index": idx,
                "seconds": _elapsed(t0),
                "generation_id": gen,
                "request_body_sha256": req_sha,
                "prompt_tokens": input_prompt,
                "total_tokens": receipt["totalTokens"],
                "cost": receipt.get("cost"),
                "decision": decision,
            }
        )
    if len(request_digests) == 2 and request_digests[0] != request_digests[1]:
        raise RuntimeError("A/A request body digests are not byte-identical across calls")
    if result["calls"]:
        inputs = [c["prompt_tokens"] for c in result["calls"]]
        spread = max(inputs) / min(inputs) - 1 if min(inputs) else 0.0
        result["input_spread"] = spread
        if spread > max_input_spread:
            raise RuntimeError(f"A/A input spread {spread:.4f} exceeds {max_input_spread}")
    result["spent_tokens"] = accounting.spent_tokens(run_root)
    result["spent_usd"] = accounting.spent_usd(run_root)
    result["transport_ok"] = True
    _write_json(run_root / "aa-result.json", result)
    return result


def _latest_attempt(step_root: Path, before: set[Path]) -> Path:
    after = set(step_root.glob("*/attempt.json")) - before
    if len(after) != 1:
        raise RuntimeError("unconfirmed attempt")
    return next(iter(after))


def run_ab_pair(
    repo: Path,
    run_root: Path,
    pair_index: int,
    sample: str,
    qid: int,
    *,
    live: bool,
    accounting: BenchAccounting,
    infer_factory: Callable[[Path], Any] | None = None,
) -> None:
    pair_root = run_root / f"{sample}-{qid}"
    attempts = run_root / "attempts"
    attempts.mkdir(parents=True, exist_ok=True)
    order = "AB" if pair_index % 2 == 0 else "BA"
    question = question_for_pair(repo, sample, qid)

    if not live:
        return

    require_aa_transport(run_root)

    if not openrouter_api_key_configured():
        raise RuntimeError(f"{ENV_API_KEY} is not set; refuse paid A/B")

    factory = infer_factory or (
        lambda root: make_openrouter_infer(
            MODEL, PROVIDER, root, max_tokens=MAX_TOKENS, temperature=TEMPERATURE, seed=SEED
        )
    )
    model = factory(attempts)

    for arm in order:
        folder = pair_root / arm
        if (folder / "freeze.json").exists():
            continue
        folder.mkdir(parents=True, exist_ok=True)
        _write_json(folder / "question.json", question)
        corpus = make_corpus(repo, sample)
        calls: list[dict[str, Any]] = []
        evidence: list[dict[str, Any]] = []
        need_first_search = True
        start = time.perf_counter()

        def infer(step: str | int, prompt: str, can_answer: bool, final: bool):
            nonlocal need_first_search
            accounting.admit_tokens(run_root)
            accounting.admit_usd(run_root)
            step_name = str(step)
            step_root = attempts / step_name
            step_root.mkdir(parents=True, exist_ok=True)
            before = set(step_root.glob("*/attempt.json"))
            t0 = time.perf_counter()
            decision = model(step, prompt, can_answer, final)
            attempt_rel = None
            dt = _elapsed(t0)
            attempt_path = _latest_attempt(step_root, before)
            manifest = _read_json(attempt_path)
            if not manifest.get("accounting_complete"):
                raise RuntimeError("unknown usage after infer")
            attempt_rel = str(attempt_path.relative_to(run_root))
            calls.append(
                {
                    "step": step,
                    "attempt": attempt_rel,
                    "seconds": dt,
                    "cost": manifest.get("billing_receipt", {}).get("cost"),
                    "total_tokens": manifest.get("billing_receipt", {}).get("totalTokens"),
                }
            )
            if need_first_search:
                _require_first_search(step, decision, history_len=0)
                need_first_search = False
            _write_json(folder / f"step-{step}-decision.json", decision)
            return decision

        def retrieve(action: dict[str, Any]) -> list[Any]:
            results = corpus.retrieve(action)
            evidence.append({"decision": action, "results": results})
            path = folder / f"retrieval-{len(evidence)}.json"
            with path.open("x", encoding="utf-8") as fp:
                json.dump(evidence[-1], fp, indent=2, ensure_ascii=False)
            return results

        answer = research(
            question,
            infer,
            retrieve,
            limit=8,
            compact_history=arm == "B",
            newline=COUNT_LIVE_INPUT_NEWLINE,
        )

        summary = {"answer": answer, "elapsed_s": _elapsed(start), "calls": calls}
        _write_json(folder / "answer.json", summary)
        _write_json(
            folder / "freeze.json",
            {"sha256": hashlib.sha256((folder / "answer.json").read_bytes()).hexdigest()},
        )


def forecast_after_two_pairs(run_root: Path, accounting: BenchAccounting) -> dict[str, Any]:
    used_total = accounting.spent_tokens(run_root)
    spent_usd_total = accounting.spent_usd(run_root)
    aa_tokens = accounting.aa_spent_tokens(run_root)
    aa_usd = accounting.aa_spent_usd(run_root)
    ab_tokens = used_total - aa_tokens
    ab_usd = spent_usd_total - aa_usd
    forecast_pilot = aa_tokens + ab_tokens * 6
    forecast_usd = aa_usd + ab_usd * 6
    total = accounting.prior_confirmed + accounting.unknown_reserve + forecast_pilot
    payload = {
        "pairs_attempted": 2,
        "used": used_total,
        "aa_tokens": aa_tokens,
        "ab_tokens": ab_tokens,
        "forecast_pilot": forecast_pilot,
        "forecast_with_prior_and_reserve": total,
        "continue": total <= accounting.token_limit,
        "spent_usd": spent_usd_total,
        "forecast_usd_pilot": forecast_usd,
        "continue_usd": forecast_usd <= accounting.budget_usd,
    }
    _write_json(run_root / "checkpoint.json", payload)
    return payload


def blind_review_bundle(repo: Path, run_root: Path) -> dict[str, Any]:
    """Build blind scoring payload from frozen arms (no paid review calls)."""
    import random

    rows: list[dict[str, Any]] = []
    for sample, qid in PAIRS:
        for arm in ("A", "B"):
            folder = run_root / f"{sample}-{qid}" / arm
            answer_path = folder / "answer.json"
            freeze_path = folder / "freeze.json"
            if not answer_path.is_file():
                continue
            if _sha256_file(answer_path) != _read_json(freeze_path)["sha256"]:
                raise ValueError(f"freeze mismatch: {folder}")
            ans = _read_json(answer_path)
            rows.append({"sample": sample, "qid": qid, "arm": arm, "answer": ans.get("answer"), "calls": ans.get("calls", [])})
    shuffled = rows[:]
    random.SystemRandom(SEED).shuffle(shuffled)
    key: dict[str, list[Any]] = {}
    pack: list[dict[str, Any]] = []
    for i, row in enumerate(shuffled):
        code = f"r{i:02d}"
        key[code] = [row["sample"], row["qid"], row["arm"]]
        ref = next(x for x in _read_json(repo / "tmp/count_live" / row["sample"] / "comparison.json") if x["id"] == row["qid"])
        pack.append({"code": code, "question": ref["question"], "reference": ref["gold"], "candidate": row["answer"]})
    bundle = {"blind_key": key, "review_pack": pack, "row_count": len(rows)}
    _write_json(run_root / "blind-bundle.json", bundle)
    return bundle


def write_protocol(run_root: Path, *, accounting: BenchAccounting | None = None) -> None:
    accounting = accounting or BenchAccounting()
    payload = {
        "pairs": PAIRS,
        "prior_confirmed": accounting.prior_confirmed,
        "reserve_unknown": accounting.unknown_reserve,
        "per_call_reserve": PER_CALL_RESERVE_TOKENS,
        "per_call_cost_reserve_usd": accounting.cost_reserve_usd,
        "endpoint_max_input_tokens": ENDPOINT_MAX_INPUT_TOKENS,
        "limit": TOKEN_LIMIT,
        "budget_usd": BUDGET_USD,
        "model": MODEL,
        "provider": PROVIDER,
        "temperature": TEMPERATURE,
        "seed": SEED,
        "max_tokens": MAX_TOKENS,
        "mode": "open",
        "order": "AB,BA alternating",
        "A": "full",
        "B": "compact",
        "limit_rounds": 8,
        "transport": "openrouter",
        "forecast": "6 x cost of first two pairs; add prior, unknown reserve; halt if over budget",
        "aa_materials": OPENROUTER_AA_DIR,
        "ab_reference": CODEX_AB_DIR,
    }
    _write_json(run_root / "protocol.json", payload, exclusive=False)


def dry_run_validate(repo: Path, run_root: Path) -> dict[str, Any]:
    """Offline gates: materials, pairs, token admission projection, no API key required."""
    load_aa_material(repo)
    load_ab_protocol(repo)
    for sample, qid in PAIRS:
        question_for_pair(repo, sample, qid)
    constants = load_bench_constants(repo)
    accounting = BenchAccounting(
        prior_confirmed=constants["prior_confirmed"],
        unknown_reserve=constants["unknown_reserve"],
    )
    accounting.admit_tokens(run_root, extra_reserve=PER_CALL_RESERVE_TOKENS)
    accounting.admit_usd(run_root)
    write_protocol(run_root, accounting=accounting)
    return {
        "ok": True,
        "api_key_configured": openrouter_api_key_configured(),
        "model": MODEL,
        "provider": PROVIDER,
        "prior_confirmed": accounting.prior_confirmed,
        "unknown_reserve": accounting.unknown_reserve,
        "token_limit": TOKEN_LIMIT,
        "budget_usd": BUDGET_USD,
        "per_call_reserve_tokens": PER_CALL_RESERVE_TOKENS,
        "per_call_cost_reserve_usd": accounting.cost_reserve_usd,
        "pairs": len(PAIRS),
    }


def main(argv: list[str] | None = None) -> int:
    argv = list(sys.argv[1:] if argv is None else argv)
    repo = Path(__file__).resolve().parents[2]
    default_run_root = repo / "tmp" / "frames-openrouter-ab"
    phase, run_root, live = parse_main_argv(argv, default_run_root=default_run_root)

    constants = load_bench_constants(repo)
    accounting = BenchAccounting(
        prior_confirmed=constants["prior_confirmed"],
        unknown_reserve=constants["unknown_reserve"],
    )
    os.chdir(repo)

    if phase == "dry-run":
        out = dry_run_validate(repo, run_root)
        print(json.dumps(out, indent=2))
        return 0
    if phase == "aa":
        if live and not openrouter_api_key_configured():
            print(json.dumps({"api_key_configured": False}, indent=2))
            return 2
        out = run_aa(
            repo,
            run_root,
            live=live,
            accounting=accounting,
            max_input_spread=float(constants["max_aa_input_spread"]),
            aa_admission_limit=int(constants["aa_admission_limit"]),
            aa_admission_step_reserve=int(constants["aa_admission_step_reserve"]),
        )
        print(json.dumps(out, indent=2))
        return 0
    if phase == "checkpoint":
        write_protocol(run_root, accounting=accounting)
        if live:
            require_aa_transport(run_root)
        for i in range(2):
            run_ab_pair(repo, run_root, i, *PAIRS[i], live=live, accounting=accounting)
        if live:
            forecast_after_two_pairs(run_root, accounting)
        return 0
    if phase == "remaining":
        cp = _read_json(run_root / "checkpoint.json")
        if not cp.get("continue") or not cp.get("continue_usd"):
            raise RuntimeError("forecast stop")
        if live:
            require_aa_transport(run_root)
        for i in range(2, len(PAIRS)):
            run_ab_pair(repo, run_root, i, *PAIRS[i], live=live, accounting=accounting)
        blind_review_bundle(repo, run_root)
        return 0
    if phase == "status":
        print(
            json.dumps(
                {
                    "api_key_configured": openrouter_api_key_configured(),
                    "run_root": str(run_root),
                },
                indent=2,
            )
        )
        return 0
    raise SystemExit(f"unknown phase {phase!r}")


if __name__ == "__main__":
    raise SystemExit(main())
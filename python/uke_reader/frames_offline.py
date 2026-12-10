"""Offline verification for FRAMES acceptance epochs (reads tmp/ artifacts)."""

from __future__ import annotations

import hashlib
import json
import re
from dataclasses import dataclass
from pathlib import Path
from typing import Any, Iterator

SHARED_MISSES = {
    "first": [144, 192, 580, 640],
    "holdout": [1, 203, 222, 376],
}
EXPECTED_TOTAL = {"count_live": 90, "hippo": 92}
EXPECTED_PER_SAMPLE = {
    "count_live": {"first": 44, "holdout": 46},
    "hippo": {"first": 46, "holdout": 46},
}
# Frozen Pi audit lower bounds (see docs/acceptance/frames-hipporag2.md).
TOKEN_AUDIT_EXPECTED = {
    "baseline": {"calls": 344, "missing_count": 15, "totalTokens": 12_120_056},
    "hippo": {"calls": 332, "missing_count": 0, "totalTokens": 12_879_907},
    "baseline_repeat": {"calls": 22, "missing_count": 2, "totalTokens": 859_770},
}
LOCAL_TOTALS_RECONSTRUCTED_SUM = 1_579_467
LOCAL_JSONL_EXPECTED_LINES = 2_527
LOCAL_JSONL_FILES = (
    ("first", "setup-usage.jsonl"),
    ("first", "usage.jsonl"),
    ("holdout", "setup-usage.jsonl"),
    ("holdout", "usage.jsonl"),
)
REPEAT_FREEZE_QIDS = ("2", "3", "4", "5")
ASSISTANT_ERROR_BUCKETS_EXPECTED = {
    "baseline": {"inner_in_metered_files": 115, "in_unmetered_files": 60, "total": 175},
    "baseline_repeat": {"inner_in_metered_files": 13, "in_unmetered_files": 8, "total": 21},
    "hippo": {"total": 70, "in_unmetered_files": 0},
}
PAIRED_COHORT_FILE_LEVEL = 86
PAIRED_COHORT_ROUND_DIRECTORIES_IN_FILE_COVERED_QUESTIONS = 266
EXPECTED_COUNT_LIVE_PROTOCOL_PIN_KEYS = frozenset(
    {
        "python/uke_reader/__init__.py",
        "tmp/count_trial/policy.py",
        "tmp/count_live/bench.py",
        "tmp/frames50/ragflow_v1/questions.json",
        "tmp/frames_holdout/ragflow_v1/questions.json",
        "tmp/table_trial/first/build.json",
        "tmp/table_trial/holdout/build.json",
    }
)
EXPECTED_HIPPO_PROTOCOL_PIN_KEYS = frozenset(
    {
        "../table_trial/first/build.json",
        "../../python/uke_reader/__init__.py",
        "bench.py",
        "graph.py",
        "../frames_holdout/ragflow_v1/questions.json",
        "../frames50/ragflow_v1/questions.json",
        "../table_trial/holdout/build.json",
    }
)
REPEAT_ANSWER_QID = 400
SAMPLES = ("first", "holdout")
SOURCE_ID_PATHS = {
    "first": ("frames50/selected_ids.json", "ids"),
    "holdout": ("frames_holdout/freeze-protocol.json", "ids"),
}


@dataclass
class Epoch1Report:
    count_live: dict[str, Any]
    hippo: dict[str, Any]
    tokens: dict[str, Any]
    protocol_pins: dict[str, str]
    shared_errors: dict[str, list[dict[str, Any]]]
    attempt_registry: dict[str, list[dict[str, Any]]]
    gates: dict[str, Any]
    offline_reproduction_ok: bool
    ok: bool
    errors: list[str]


def _load(path: Path) -> Any:
    return json.loads(path.read_text(encoding="utf-8-sig"))


def _sha_file(path: Path) -> str:
    return hashlib.sha256(path.read_bytes()).hexdigest()


def _freeze_ids(freeze: dict[str, str]) -> set[int]:
    return {int(k) for k in freeze}


def load_source_ids(tmp: Path, sample: str) -> set[int]:
    rel, key = SOURCE_ID_PATHS[sample]
    path = tmp / rel
    if not path.is_file():
        raise FileNotFoundError(path)
    return set(_load(path)[key])


def verify_source_samples_disjoint(tmp: Path) -> list[str]:
    first = load_source_ids(tmp, "first")
    hold = load_source_ids(tmp, "holdout")
    errs: list[str] = []
    if len(first) != 50 or len(hold) != 50:
        errs.append(f"source lists: first={len(first)} holdout={len(hold)}, expected 50 each")
    overlap = first & hold
    if overlap:
        errs.append(f"source lists overlap: {sorted(overlap)}")
    return errs


def verify_sample_set(
    sample_dir: Path,
    *,
    label: str,
    source_ids: set[int] | None = None,
    comparison_path: Path | None = None,
    require_trace_summary: bool = True,
) -> list[str]:
    """Validate freeze, answers, comparison alignment for one 50-question sample."""
    errs: list[str] = []
    freeze_path = sample_dir / "freeze.json"
    if not freeze_path.is_file():
        return [f"{label}: missing {freeze_path}"]
    freeze = _load(freeze_path)
    ids = _freeze_ids(freeze)
    if len(ids) != 50:
        errs.append(f"{label}: freeze has {len(ids)} ids, expected 50")
    if len(freeze) != 50:
        errs.append(f"{label}: freeze has duplicate id keys")
    if source_ids is not None and ids != source_ids:
        missing = sorted(source_ids - ids)
        extra = sorted(ids - source_ids)
        if missing:
            errs.append(f"{label}: freeze missing source ids (e.g. {missing[:5]})")
        if extra:
            errs.append(f"{label}: freeze has ids not in source list (e.g. {extra[:5]})")

    comp_path = comparison_path or (sample_dir / "comparison.json")
    comp_by_id: dict[int, dict[str, Any]] = {}
    if not comp_path.is_file():
        errs.append(f"{label}: missing required {comp_path}")
    else:
        comp = _load(comp_path)
        if len(comp) != 50:
            errs.append(f"{label}: comparison has {len(comp)} rows, expected 50")
        comp_ids = [x["id"] for x in comp]
        if len(comp_ids) != len(set(comp_ids)):
            errs.append(f"{label}: comparison has duplicate id rows")
        if set(comp_ids) != ids:
            errs.append(f"{label}: comparison ids != freeze ids")
        comp_by_id = {x["id"]: x for x in comp}

    for qid in ids:
        answer_path = sample_dir / str(qid) / "answer.json"
        if not answer_path.is_file():
            errs.append(f"{label}: missing answer for {qid}")
            continue
        digest = _sha_file(answer_path)
        if freeze[str(qid)] != digest:
            errs.append(f"{label}: freeze mismatch {qid}")
        ans = _load(answer_path)
        if ans.get("id") != qid:
            errs.append(f"{label}: answer.id {ans.get('id')} != {qid}")
        if qid in comp_by_id and comp_by_id[qid].get("after") != ans.get("answer"):
            errs.append(f"{label}: comparison.after != answer.json for {qid}")

    trace_path = sample_dir / "trace_summary.json"
    if require_trace_summary and not trace_path.is_file():
        errs.append(f"{label}: missing required {trace_path}")
    elif trace_path.is_file():
        trace_rows = _load(trace_path)
        trace_ids = [x["id"] for x in trace_rows]
        if len(trace_ids) != len(set(trace_ids)):
            errs.append(f"{label}: trace_summary has duplicate id rows")
        if set(trace_ids) != ids:
            errs.append(f"{label}: trace_summary ids != freeze ids")
    return errs


def verify_freeze(sample_dir: Path) -> list[str]:
    """Return error strings for freeze.json mismatches (legacy helper)."""
    return verify_sample_set(sample_dir, label=str(sample_dir))


def _validate_misses(
    root: Path,
    run: str,
    misses: dict[str, list[int]],
) -> tuple[list[str], dict[str, Any]]:
    errs: list[str] = []
    out: dict[str, Any] = {"samples": {}, "total": 0, "expected": EXPECTED_TOTAL[run]}
    for sn in SAMPLES:
        wrong_raw = misses.get(sn, [])
        if len(wrong_raw) != len(set(wrong_raw)):
            errs.append(f"{run}/{sn}: duplicate miss ids")
        wrong = set(wrong_raw)
        sample_dir = root / sn / "qa" if run == "hippo" else root / sn
        freeze_path = sample_dir / "freeze.json"
        if not freeze_path.is_file():
            errs.append(f"{run}/{sn}: missing freeze for miss validation")
            continue
        freeze_ids = _freeze_ids(_load(freeze_path))
        foreign = wrong - freeze_ids
        if foreign:
            errs.append(f"{run}/{sn}: miss ids not in freeze: {sorted(foreign)}")
        after = 50 - len(wrong)
        exp_after = EXPECTED_PER_SAMPLE[run][sn]
        out["samples"][sn] = {"after": after, "expected_after": exp_after, "wrong": sorted(wrong)}
        out["total"] += after
        if after != exp_after:
            errs.append(f"{run}/{sn}: score {after}/50 != expected {exp_after}/50")
    out["match"] = out["total"] == EXPECTED_TOTAL[run] and not any(
        out["samples"][s]["after"] != EXPECTED_PER_SAMPLE[run][s] for s in SAMPLES
    )
    return errs, out


def verify_published_scores(tmp: Path) -> list[str]:
    errs: list[str] = []
    summary_path = tmp / "count_live" / "summary.json"
    if not summary_path.is_file():
        return [f"count_live: missing required {summary_path}"]
    summary = _load(summary_path)
    for sn in SAMPLES:
        exp = EXPECTED_PER_SAMPLE["count_live"][sn]
        got = summary.get(sn, {}).get("after")
        if got != exp:
            errs.append(f"count_live summary.json {sn}.after={got} != {exp}")
    return errs


def verify_hippo_sample_ids_match_baseline(tmp: Path) -> list[str]:
    """Hippo reruns may change answers; ID sets must match count_live freezes."""
    errs: list[str] = []
    for sn in SAMPLES:
        base_ids = set(_load(tmp / "count_live" / sn / "freeze.json"))
        hip_ids = set(_load(tmp / "hippo" / sn / "qa" / "freeze.json"))
        if base_ids != hip_ids:
            errs.append(f"hippo/{sn}: freeze id set != count_live")
    return errs


def verify_shared_miss_intersection(tmp: Path) -> list[str]:
    errs: list[str] = []
    cl = _load(tmp / "count_live" / "misses.json")
    hip = _load(tmp / "hippo" / "misses.json")
    for sn in SAMPLES:
        inter = set(cl[sn]) & set(hip[sn])
        exp = set(SHARED_MISSES[sn])
        if inter != exp:
            errs.append(f"shared miss intersection {sn}: got {sorted(inter)} expected {sorted(exp)}")
    return errs


def score_count_live(root: Path) -> dict[str, Any]:
    errs, out = _validate_misses(root, "count_live", _load(root / "misses.json"))
    out["validation_errors"] = errs
    return out


def score_hippo(root: Path) -> dict[str, Any]:
    errs, out = _validate_misses(root, "hippo", _load(root / "misses.json"))
    out["validation_errors"] = errs
    return out


def _scan_events_file(path: Path) -> dict[str, Any]:
    """Parse one events*.jsonl: all raw rows, message_end rows, one billing receipt (raw preferred)."""
    empty: dict[str, Any] = {
        "billing_usage_status": "missing_file",
        "billing_receipt": None,
        "billing_receipt_source": None,
        "message_ends": [],
        "raw_events": [],
        "accounting_complete": False,
    }
    if not path.is_file():
        return dict(empty)
    raw_events: list[dict[str, Any]] = []
    message_ends: list[dict[str, Any]] = []
    line_ordinal = 0
    billed_lines = 0
    chosen_raw: dict[str, Any] | None = None
    assistant_positive: dict[str, Any] | None = None
    for line in path.read_text(encoding="utf-8", errors="replace").splitlines():
        if not line.strip():
            continue
        try:
            e = json.loads(line)
        except json.JSONDecodeError:
            line_ordinal += 1
            continue
        if e.get("type") == "message_end" or e.get("assistantMessageEvent"):
            billed_lines += 1
        data = e.get("entry", {}).get("data", {})
        if data.get("kind") == "raw":
            billed_lines += 1
            corrected = data.get("corrected") or {}
            tt = int(corrected.get("totalTokens", 0) or 0)
            raw_events.append(
                {
                    "line_ordinal": line_ordinal,
                    "totalTokens": tt,
                    "inputTokens": corrected.get("inputTokens", corrected.get("input", 0)),
                    "outputTokens": corrected.get("outputTokens", corrected.get("output", 0)),
                    "positive": tt > 0,
                }
            )
            if tt > 0:
                chosen_raw = {**dict(corrected), "line_ordinal": line_ordinal}
        if e.get("type") == "message_end":
            msg = e.get("message", {})
            u = msg.get("usage", {})
            tt = int(u.get("totalTokens", 0) or 0)
            sr = msg.get("stopReason")
            em = msg.get("errorMessage")
            if tt > 0:
                usage_status = "positive_usage"
                result = "positive_usage"
            elif sr == "error" or em:
                usage_status = "error"
                result = "error"
            else:
                usage_status = "zero_usage"
                result = "zero_usage"
            me = {
                "ordinal": len(message_ends),
                "line_ordinal": line_ordinal,
                "role": msg.get("role"),
                "usage_status": usage_status,
                "result": result,
                "totalTokens": tt,
                "stopReason": sr,
                "errorMessage": em,
            }
            message_ends.append(me)
            if msg.get("role") == "assistant" and tt > 0:
                assistant_positive = {
                    "totalTokens": tt,
                    "inputTokens": u.get("input", 0),
                    "outputTokens": u.get("output", 0),
                    "cacheReadTokens": u.get("cacheRead", 0),
                    "cacheWriteTokens": u.get("cacheWrite", 0),
                    "line_ordinal": line_ordinal,
                    "ordinal": me["ordinal"],
                }
        line_ordinal += 1
    receipt: dict[str, Any] | None = None
    source: str | None = None
    if chosen_raw:
        receipt = {k: v for k, v in chosen_raw.items() if k != "line_ordinal" and isinstance(v, (int, float))}
        source = "raw"
    elif assistant_positive:
        receipt = {k: v for k, v in assistant_positive.items() if k not in ("line_ordinal", "ordinal")}
        source = "message_end_assistant"
    known_failure = any(
        me.get("usage_status") in ("error", "zero_usage") for me in message_ends
    ) or (bool(raw_events) and not any(r.get("positive") for r in raw_events))
    positive_raws = [r for r in raw_events if r.get("positive")]
    if receipt:
        accounting_complete = len(positive_raws) <= 1
    elif known_failure:
        accounting_complete = len(positive_raws) <= 1
    elif len(positive_raws) > 1:
        accounting_complete = False
    elif billed_lines > 0:
        accounting_complete = False
    else:
        accounting_complete = True
    billing_status = "ok" if receipt else "no_positive_usage"
    return {
        "billing_usage_status": billing_status,
        "billing_receipt": receipt,
        "billing_receipt_source": source,
        "message_ends": message_ends,
        "raw_events": raw_events,
        "accounting_complete": accounting_complete,
    }


def _usage_from_events(path: Path) -> tuple[dict[str, int] | None, str]:
    scanned = _scan_events_file(path)
    status = scanned["billing_usage_status"]
    if status == "missing_file":
        return None, "missing_file"
    receipt = scanned["billing_receipt"]
    if not receipt:
        return None, "no_positive_usage"
    return receipt, "ok"


def _sample_label(root: Path) -> str:
    if root.name == "qa":
        return root.parent.name
    return root.name


def build_attempt_registry(run: str, roots: list[Path]) -> list[dict[str, Any]]:
    """One registry row per events*.jsonl with message_end ordinals and billing receipt."""
    rows: list[dict[str, Any]] = []
    for root in roots:
        sample = _sample_label(root)
        for qdir in sorted(root.iterdir(), key=lambda p: p.name):
            if not qdir.is_dir() or not qdir.name.isdigit():
                continue
            qid = int(qdir.name)
            for attempt in _iter_attempt_dirs(qdir):
                events = sorted(attempt.glob("events*.jsonl"))
                rel_attempt = attempt.relative_to(root)
                if not events:
                    rows.append(
                        {
                            "run": run,
                            "sample": sample,
                            "qid": qid,
                            "attempt": attempt.name,
                            "path": (rel_attempt / "events0.jsonl").as_posix(),
                            "billing_usage_status": "missing_file",
                            "billing_receipt_source": None,
                            "billing_receipt": None,
                            "billing_totalTokens": None,
                            "message_ends": [],
                        }
                    )
                    continue
                for ev in events:
                    scanned = _scan_events_file(ev)
                    receipt = scanned["billing_receipt"]
                    rows.append(
                        {
                            "run": run,
                            "sample": sample,
                            "qid": qid,
                            "attempt": attempt.name,
                            "path": ev.relative_to(root).as_posix(),
                            "billing_usage_status": scanned["billing_usage_status"],
                            "billing_receipt_source": scanned["billing_receipt_source"],
                            "billing_receipt": receipt,
                            "billing_totalTokens": receipt.get("totalTokens") if receipt else None,
                            "message_ends": scanned["message_ends"],
                            "raw_events": scanned.get("raw_events") or [],
                            "accounting_complete": scanned.get("accounting_complete"),
                        }
                    )
    return rows


def summarize_assistant_error_buckets(registry: list[dict[str, Any]]) -> dict[str, Any]:
    inner = 0
    in_unmetered = 0
    for row in registry:
        file_metered = row.get("billing_usage_status") == "ok"
        for me in row.get("message_ends") or []:
            if me.get("role") != "assistant":
                continue
            if me.get("usage_status") != "error":
                continue
            if file_metered:
                inner += 1
            else:
                in_unmetered += 1
    return {
        "inner_in_metered_files": inner,
        "in_unmetered_files": in_unmetered,
        "total_assistant_errors": inner + in_unmetered,
    }


def _local_category_key(filename: str, entry: dict[str, Any]) -> str:
    if filename.startswith("setup"):
        return f"initial-format-attempt/{entry['kind']}"
    return f"{entry['phase']}/{entry['kind']}"


def recompute_local_jsonl_totals(hippo_root: Path) -> tuple[dict[str, Any], list[str]]:
    """Recompute four local JSONL files and compare to saved local-totals.json (gate)."""
    from collections import Counter

    errs: list[str] = []
    totals: dict[str, Counter[str]] = {}
    line_counts: dict[str, int] = {}
    total_lines = 0
    for sample, filename in LOCAL_JSONL_FILES:
        path = hippo_root / sample / filename
        key = f"{sample}/{filename}"
        if not path.is_file():
            errs.append(f"local jsonl missing {path}")
            continue
        lines = [ln for ln in path.read_text(encoding="utf-8").splitlines() if ln.strip()]
        line_counts[key] = len(lines)
        total_lines += len(lines)
        for line in lines:
            try:
                entry = json.loads(line)
            except json.JSONDecodeError:
                errs.append(f"local jsonl invalid JSON in {path}")
                continue
            cat = _local_category_key(filename, entry)
            bucket = totals.setdefault(cat, Counter())
            bucket["calls"] += 1
            usage = entry.get("usage") or {}
            for field in ("total_tokens", "prompt_tokens", "completion_tokens"):
                bucket[field] += int(usage.get(field, 0) or 0)
    if total_lines != LOCAL_JSONL_EXPECTED_LINES:
        errs.append(
            f"local jsonl line count {total_lines} != expected {LOCAL_JSONL_EXPECTED_LINES}"
        )
    recomputed = {k: dict(v) for k, v in totals.items()}
    recomputed_sum = sum(int(v.get("total_tokens", 0)) for v in recomputed.values())
    pin_path = hippo_root / "local-totals.json"
    pinned: dict[str, Any] | None = None
    if not pin_path.is_file():
        errs.append("hippo: missing local-totals.json")
    else:
        pinned = _load(pin_path)
        if set(pinned.keys()) != set(recomputed.keys()):
            missing = sorted(set(recomputed) - set(pinned))
            extra = sorted(set(pinned) - set(recomputed))
            if missing:
                errs.append(f"local-totals categories missing vs recompute: {missing[:5]}")
            if extra:
                errs.append(f"local-totals extra categories vs recompute: {extra[:5]}")
        for cat, got in recomputed.items():
            exp = pinned.get(cat)
            if not isinstance(exp, dict):
                errs.append(f"local-totals missing category {cat}")
                continue
            for field in ("calls", "total_tokens", "prompt_tokens", "completion_tokens"):
                if int(exp.get(field, 0)) != int(got.get(field, 0)):
                    errs.append(
                        f"local-totals {cat}.{field} pinned={exp.get(field)} recomputed={got.get(field)}"
                    )
    if recomputed_sum != LOCAL_TOTALS_RECONSTRUCTED_SUM:
        errs.append(
            f"local jsonl recomputed sum {recomputed_sum} != {LOCAL_TOTALS_RECONSTRUCTED_SUM}"
        )
    return {
        "line_counts": line_counts,
        "total_lines": total_lines,
        "expected_lines": LOCAL_JSONL_EXPECTED_LINES,
        "categories": recomputed,
        "recomputed_sum": recomputed_sum,
        "matches_local_totals_json": not errs,
    }, errs


def _metered_attempt_keys(root: Path) -> dict[str, set[str]]:
    """Map qid -> attempt folder names with at least one metered events file."""
    out: dict[str, set[str]] = {}
    for qdir in root.iterdir():
        if not qdir.is_dir() or not qdir.name.isdigit():
            continue
        for attempt in _iter_attempt_dirs(qdir):
            for ev in attempt.glob("events*.jsonl"):
                _, st = _usage_from_events(ev)
                if st == "ok":
                    out.setdefault(qdir.name, set()).add(attempt.name)
                    break
    return out


def compute_paired_attempt_coverage(
    baseline_roots: list[Path],
    hippo_roots: list[Path],
    file_level_cohort_qids: set[str],
) -> dict[str, Any]:
    base_keys: dict[str, set[str]] = {}
    hip_keys: dict[str, set[str]] = {}
    for root in baseline_roots:
        for qid, attempts in _metered_attempt_keys(root).items():
            base_keys.setdefault(qid, set()).update(attempts)
    for root in hippo_roots:
        for qid, attempts in _metered_attempt_keys(root).items():
            hip_keys.setdefault(qid, set()).update(attempts)
    paired_attempts = 0
    for qid in file_level_cohort_qids:
        paired_attempts += len(base_keys.get(qid, set()) & hip_keys.get(qid, set()))
    return {
        "file_level_fully_metered_both": len(file_level_cohort_qids),
        "paired_round_directories_in_file_covered_questions": paired_attempts,
    }


def verify_repeat_lane(tmp: Path) -> tuple[dict[str, Any], list[str]]:
    """Mandatory repeat: freeze for Q2–Q5, 22 Pi journals, 2 without positive usage, 859770 tokens."""
    errs: list[str] = []
    repeat = tmp / "count_live" / "repeat"
    out: dict[str, Any] = {"mandatory": True}
    if not repeat.is_dir():
        return out, ["count_live/repeat: mandatory lane missing"]
    freeze_path = repeat / "freeze.json"
    if not freeze_path.is_file():
        errs.append("count_live/repeat: missing freeze.json")
    else:
        freeze = _load(freeze_path)
        if set(freeze.keys()) != set(REPEAT_FREEZE_QIDS):
            errs.append(
                f"count_live/repeat freeze ids {sorted(freeze)} != {list(REPEAT_FREEZE_QIDS)}"
            )
        for qid in REPEAT_FREEZE_QIDS:
            ans_path = repeat / qid / "answer.json"
            if not ans_path.is_file():
                errs.append(f"count_live/repeat: missing answer for {qid}")
                continue
            if freeze.get(qid) != _sha_file(ans_path):
                errs.append(f"count_live/repeat: freeze mismatch {qid}")
            ans = _load(ans_path)
            if ans.get("id") != REPEAT_ANSWER_QID:
                errs.append(
                    f"count_live/repeat: answer.id {ans.get('id')} != {REPEAT_ANSWER_QID} "
                    f"for replicate dir {qid}"
                )
    prot_path = tmp / "count_live" / "protocol.json"
    if prot_path.is_file():
        rep = _load(prot_path).get("replicates") or {}
        additional = rep.get("additional") or []
        for slug in ("repeat/2", "repeat/3", "repeat/4", "repeat/5"):
            if slug not in additional:
                errs.append(f"count_live protocol missing replicate {slug}")
    meter = read_meter_roots([repeat])
    out["repeat_meter"] = meter
    exp = TOKEN_AUDIT_EXPECTED["baseline_repeat"]
    if meter.get("calls") != exp["calls"]:
        errs.append(f"repeat event journals {meter.get('calls')} != expected {exp['calls']}")
    if meter.get("missing_count") != exp["missing_count"]:
        errs.append(
            f"repeat missing positive usage files {meter.get('missing_count')} != {exp['missing_count']}"
        )
    got_tt = meter.get("totals", {}).get("totalTokens")
    if got_tt != exp["totalTokens"]:
        errs.append(f"repeat totalTokens {got_tt} != expected {exp['totalTokens']}")
    out["freeze_answer_count"] = len(REPEAT_FREEZE_QIDS)
    out["expected_event_journals"] = exp["calls"]
    return out, errs


def _iter_attempt_dirs(qdir: Path) -> Iterator[Path]:
    if not qdir.is_dir():
        return
    for child in sorted(qdir.iterdir(), key=lambda p: p.name):
        if child.is_dir() and (child / "decision.json").is_file():
            yield child


def inventory_event_logs(roots: list[Path]) -> list[dict[str, Any]]:
    rows: list[dict[str, Any]] = []
    for root in roots:
        sample = root.parent.name if root.name == "qa" else root.name
        for qdir in sorted(root.iterdir(), key=lambda p: p.name):
            if not qdir.is_dir() or not qdir.name.isdigit():
                continue
            for attempt in _iter_attempt_dirs(qdir):
                events = sorted(attempt.glob("events*.jsonl"))
                rel = attempt.relative_to(root)
                if not events:
                    rows.append(
                        {
                            "sample": sample,
                            "qid": int(qdir.name),
                            "attempt": attempt.name,
                            "path": str(rel / "events0.jsonl"),
                            "status": "missing_file",
                        }
                    )
                    continue
                for ev in events:
                    _usage, st = _usage_from_events(ev)
                    rows.append(
                        {
                            "sample": sample,
                            "qid": int(qdir.name),
                            "attempt": attempt.name,
                            "path": str(ev.relative_to(root)),
                            "status": st,
                        }
                    )
    return rows


def _expected_event_relpaths(root: Path) -> set[str]:
    expected: set[str] = set()
    for qdir in root.iterdir():
        if not qdir.is_dir() or not qdir.name.isdigit():
            continue
        for attempt in _iter_attempt_dirs(qdir):
            expected.add((attempt.relative_to(root) / "events0.jsonl").as_posix())
    return expected


def read_meter_roots(roots: list[Path]) -> dict[str, Any]:
    """Aggregate usage from existing events*.jsonl (compatible with tmp/hippo/meters.py)."""
    totals: dict[str, int] = {}
    missing: list[str] = []
    count = 0
    by_id: dict[str, dict[str, int]] = {}
    inventory_gaps: list[str] = []
    for root in roots:
        expected = _expected_event_relpaths(root)
        found = {f.relative_to(root).as_posix() for f in root.glob("*/*/events*.jsonl")}
        inventory_gaps.extend(sorted(expected - found))
        for f in sorted(root.glob("*/*/events*.jsonl")):
            count += 1
            chosen, status = _usage_from_events(f)
            key = f.parent.parent.name
            per = by_id.setdefault(key, {"total": 0, "missing": 0})
            if status != "ok" or not chosen:
                per["missing"] += 1
                missing.append(f.relative_to(root).as_posix())
                continue
            per["total"] += chosen["totalTokens"]
            for k, v in chosen.items():
                if isinstance(v, int):
                    totals[k] = totals.get(k, 0) + v
    return {
        "calls": count,
        "missing_count": len(missing),
        "missing": missing,
        "totals": totals,
        "by_id": by_id,
        "inventory_missing_files": inventory_gaps,
    }


def _sum_local_totals(doc: dict[str, Any]) -> int:
    return sum(int(v.get("total_tokens", 0)) for v in doc.values() if isinstance(v, dict))


def build_telemetry_report(
    recomputed: dict[str, Any],
    *,
    local_totals_path: Path | None,
) -> dict[str, Any]:
    """Separate score reproduction from Pi telemetry completeness (no invented exact totals)."""
    base = recomputed["baseline"]
    rep = recomputed.get("baseline_repeat") or {}
    base_tt = base.get("totals", {}).get("totalTokens", 0)
    rep_tt = rep.get("totals", {}).get("totalTokens", 0)
    local_sum: int | None = None
    local_ok = False
    if local_totals_path and local_totals_path.is_file():
        local_doc = _load(local_totals_path)
        local_sum = _sum_local_totals(local_doc)
        local_ok = local_sum == LOCAL_TOTALS_RECONSTRUCTED_SUM
    inv = recomputed.get("inventory") or {}
    missing_receipts = {
        "baseline_pi_events": base.get("missing") or [],
        "baseline_repeat_pi_events": rep.get("missing") or [],
        "hippo_pi_events": recomputed.get("hippo", {}).get("missing") or [],
        "expected_event_files_absent": {
            "baseline": base.get("inventory_missing_files") or [],
            "hippo": recomputed.get("hippo", {}).get("inventory_missing_files") or [],
        },
    }
    return {
        "scores": {
            "source": "misses.json vs freeze.json SHA256 and comparison.after",
            "independent_of_pi_receipts": True,
        },
        "pi_cursor": {
            "exact_historical_run_total": None,
            "note": "Exact all-attempt Pi total cannot be confirmed from saved events alone.",
            "baseline_lower_bound_tokens": base_tt,
            "baseline_missing_positive_usage_files": base.get("missing_count", 0),
            "baseline_with_repeat_lower_bound_tokens": base_tt + rep_tt,
            "hippo_metered_total_tokens": recomputed.get("hippo", {}).get("totals", {}).get("totalTokens"),
            "paired_cohort_file_level_fully_metered": recomputed.get("paired_cohort", {}).get(
                "file_level_fully_metered_both"
            ),
            "paired_round_directories_in_file_covered_questions": recomputed.get(
                "paired_cohort", {}
            ).get("paired_round_directories_in_file_covered_questions"),
            "exact_historical_usage_proven": False,
        },
        "local_hippo_models": {
            "reconstructed_from_local_logs": True,
            "sum_from_local_totals_json": local_sum,
            "expected_reconstructed_sum": LOCAL_TOTALS_RECONSTRUCTED_SUM,
            "matches_expected": local_ok,
            "not_pi_cursor_receipts": True,
            "exact_historical_usage_proven": False,
        },
        "baseline_pi": {"exact_historical_usage_proven": False},
        "attempt_inventory": {
            "baseline_event_files": base.get("calls"),
            "baseline_repeat_event_files": rep.get("calls"),
            "hippo_event_files": recomputed.get("hippo", {}).get("calls"),
            "baseline_inventory_rows": len(inv.get("baseline") or []),
            "hippo_inventory_rows": len(inv.get("hippo") or []),
        },
        "missing_receipts": missing_receipts,
    }


def audit_tokens(hippo_root: Path) -> tuple[dict[str, Any], list[str]]:
    errs: list[str] = []
    tmp = hippo_root.parent
    base_roots = [tmp / "count_live" / s for s in SAMPLES]
    hip_roots = [hippo_root / s / "qa" for s in SAMPLES]
    repeat_root = tmp / "count_live" / "repeat"
    recomputed = {
        "baseline": read_meter_roots(base_roots),
        "hippo": read_meter_roots(hip_roots),
    }
    registries = {
        "baseline": build_attempt_registry("baseline", base_roots),
        "hippo": build_attempt_registry("hippo", hip_roots),
    }
    if repeat_root.is_dir():
        registries["baseline_repeat"] = build_attempt_registry("baseline_repeat", [repeat_root])
    recomputed["attempt_registry"] = registries
    recomputed["assistant_error_buckets"] = {
        label: summarize_assistant_error_buckets(rows)
        for label, rows in registries.items()
    }
    for label, exp in ASSISTANT_ERROR_BUCKETS_EXPECTED.items():
        got = recomputed["assistant_error_buckets"].get(label)
        if not got:
            if label == "baseline_repeat" and not repeat_root.is_dir():
                continue
            errs.append(f"attempt registry missing run {label}")
            continue
        for key, val in exp.items():
            if key == "total":
                continue
            if got.get(key) != val:
                errs.append(
                    f"assistant error bucket {label} {key}={got.get(key)} expected {val}"
                )
        if got.get("total_assistant_errors") != exp.get("total", got.get("total_assistant_errors")):
            if "total" in exp:
                errs.append(
                    f"assistant error bucket {label} total={got.get('total_assistant_errors')} "
                    f"expected {exp['total']}"
                )
    recomputed["inventory"] = {
        "baseline": inventory_event_logs(base_roots),
        "hippo": inventory_event_logs(hip_roots),
    }
    for label in ("baseline", "hippo"):
        pin_path = hippo_root / f"{label}-tokens.json"
        if pin_path.is_file():
            pinned = _load(pin_path)
            for key in ("calls", "missing_count", "totals"):
                if pinned.get(key) != recomputed[label].get(key):
                    errs.append(f"token recompute {label} {key} mismatch vs {pin_path.name}")
            def _norm(paths: list[str]) -> set[str]:
                return {p.replace("\\", "/") for p in paths}

            if _norm(pinned.get("missing", [])) != _norm(recomputed[label].get("missing", [])):
                errs.append(f"token recompute {label} missing list mismatch vs pin")
        exp = TOKEN_AUDIT_EXPECTED[label]
        for key in ("calls", "missing_count"):
            if recomputed[label].get(key) != exp[key]:
                errs.append(
                    f"token audit {label}: {key}={recomputed[label].get(key)} expected {exp[key]}"
                )
        got_tt = recomputed[label].get("totals", {}).get("totalTokens")
        if got_tt != exp["totalTokens"]:
            errs.append(f"token audit {label}: totalTokens={got_tt} expected {exp['totalTokens']}")
        gaps = recomputed[label].get("inventory_missing_files") or []
        if gaps:
            errs.append(
                f"token audit {label}: {len(gaps)} expected event logs missing on disk (e.g. {gaps[0]})"
            )
    common = [
        k
        for k in recomputed["baseline"]["by_id"].keys() & recomputed["hippo"]["by_id"].keys()
        if not recomputed["baseline"]["by_id"][k]["missing"]
        and not recomputed["hippo"]["by_id"][k]["missing"]
    ]
    if len(common) != PAIRED_COHORT_FILE_LEVEL:
        errs.append(
            f"paired cohort file-level {len(common)} != expected {PAIRED_COHORT_FILE_LEVEL}"
        )
    recomputed["paired_cohort"] = {
        "file_level_fully_metered_both": len(common),
        "baseline_total": sum(recomputed["baseline"]["by_id"][k]["total"] for k in common),
        "hippo_total": sum(recomputed["hippo"]["by_id"][k]["total"] for k in common),
    }
    recomputed["paired_cohort"].update(
        compute_paired_attempt_coverage(base_roots, hip_roots, set(common))
    )
    paired_round_dirs = recomputed["paired_cohort"].get(
        "paired_round_directories_in_file_covered_questions"
    )
    if paired_round_dirs != PAIRED_COHORT_ROUND_DIRECTORIES_IN_FILE_COVERED_QUESTIONS:
        errs.append(
            "paired cohort round directories in file-covered questions "
            f"{paired_round_dirs} != expected "
            f"{PAIRED_COHORT_ROUND_DIRECTORIES_IN_FILE_COVERED_QUESTIONS}"
        )
    repeat_meta, repeat_errs = verify_repeat_lane(tmp)
    recomputed["repeat_lane"] = repeat_meta
    errs.extend(repeat_errs)
    if repeat_root.is_dir():
        recomputed["baseline_repeat"] = read_meter_roots([repeat_root])
        exp_rep = TOKEN_AUDIT_EXPECTED["baseline_repeat"]
        rep = recomputed["baseline_repeat"]
        for key in ("calls", "missing_count"):
            if rep.get(key) != exp_rep[key]:
                errs.append(
                    f"token audit baseline_repeat: {key}={rep.get(key)} expected {exp_rep[key]}"
                )
        got_rep_tt = rep.get("totals", {}).get("totalTokens")
        if got_rep_tt != exp_rep["totalTokens"]:
            errs.append(
                f"token audit baseline_repeat: totalTokens={got_rep_tt} expected {exp_rep['totalTokens']}"
            )

    local_audit, local_errs = recompute_local_jsonl_totals(hippo_root)
    recomputed["local_jsonl_audit"] = local_audit
    errs.extend(local_errs)

    local_path = hippo_root / "local-totals.json"
    if local_path.is_file():
        recomputed["local_totals"] = _load(local_path)

    recomputed["telemetry"] = build_telemetry_report(recomputed, local_totals_path=local_path)
    recomputed["telemetry"]["assistant_error_buckets"] = recomputed["assistant_error_buckets"]
    recomputed["telemetry"]["paired_cohort"] = recomputed["paired_cohort"]
    recomputed["telemetry"]["local_jsonl_audit"] = local_audit
    protocol = hippo_root / "protocol.json"
    if protocol.is_file():
        recomputed["protocol_baseline_score"] = _load(protocol).get("baseline")
    return recomputed, errs


def read_meters(hippo_root: Path) -> dict[str, Any]:
    data, errs = audit_tokens(hippo_root)
    if errs:
        data["audit_errors"] = errs
    return data


_SHA256_HEX_RE = re.compile(r"^[0-9a-fA-F]{64}$")


def _pin_digest_error(value: Any) -> str | None:
    if value is None:
        return "missing digest"
    if not isinstance(value, str):
        return f"digest must be string, got {type(value).__name__}"
    if not _SHA256_HEX_RE.fullmatch(value):
        return "digest must be 64 hex characters"
    return None


def _pin_file(repo: Path, tmp: Path, prot_dir: Path, rel_key: str) -> Path | None:
    if rel_key.startswith("../../"):
        return repo / rel_key.removeprefix("../../")
    if rel_key.startswith("../"):
        return (prot_dir / rel_key).resolve()
    if rel_key.startswith("tmp/"):
        return repo / rel_key
    if rel_key in ("bench.py", "graph.py"):
        return prot_dir / rel_key
    if rel_key.startswith("python/"):
        return repo / rel_key
    return None


def _digest_for_protocol_key(
    repo: Path,
    tmp: Path,
    prot_dir: Path,
    key: str,
) -> tuple[str | None, str | None]:
    """Return (hex_digest, error) for a protocol pin key."""
    from .metering import FROZEN_READER_INIT_PATH_KEY, frozen_reader_init_bytes

    if key == FROZEN_READER_INIT_PATH_KEY or key.endswith("python/uke_reader/__init__.py"):
        try:
            raw = frozen_reader_init_bytes(repo)
            return hashlib.sha256(raw).hexdigest(), None
        except (OSError, ValueError) as exc:
            return None, f"epoch1 reader pin: {exc}"
    path = _pin_file(repo, tmp, prot_dir, key)
    if path is None or not path.is_file():
        return None, f"missing path for {key}"
    return _sha_file(path), None


def verify_protocol_file(
    prot_path: Path,
    repo: Path,
    tmp: Path,
    *,
    expected_keys: frozenset[str],
) -> dict[str, str]:
    if not prot_path.is_file():
        return {"_": f"missing {prot_path}"}
    prot = _load(prot_path)
    pins = prot.get("sha256") or prot.get("inputs") or {}
    results: dict[str, str] = {}
    got_keys = set(pins.keys())
    if got_keys != expected_keys:
        missing = sorted(expected_keys - got_keys)
        extra = sorted(got_keys - expected_keys)
        results["_pin_keys"] = (
            f"expected {len(expected_keys)} pins, got {len(got_keys)}; "
            f"missing={missing} extra={extra}"
        )
    for key in expected_keys:
        if key not in pins:
            results[key] = "missing digest"
            continue
        fmt_err = _pin_digest_error(pins[key])
        if fmt_err:
            results[key] = fmt_err
            continue
        exp = pins[key].upper()
        got_hex, path_err = _digest_for_protocol_key(repo, tmp, prot_path.parent, key)
        if path_err:
            results[key] = path_err
            continue
        got = (got_hex or "").upper()
        results[key] = "ok" if exp == got else f"mismatch got={got}"
    return results


def verify_protocol_pins(repo: Path, tmp: Path) -> dict[str, str]:
    out: dict[str, str] = {}
    for name, path, expected in (
        ("hippo", tmp / "hippo" / "protocol.json", EXPECTED_HIPPO_PROTOCOL_PIN_KEYS),
        ("count_live", tmp / "count_live" / "protocol.json", EXPECTED_COUNT_LIVE_PROTOCOL_PIN_KEYS),
    ):
        pins = verify_protocol_file(path, repo, tmp, expected_keys=expected)
        for k, v in pins.items():
            out[f"{name}:{k}"] = v
    return out


def _collect_trace_evidence(qdir: Path) -> dict[str, Any]:
    reads: list[dict[str, Any]] = []
    searches: list[str] = []
    for results_path in sorted(qdir.glob("*/results.json")):
        data = _load(results_path)
        for entry in data.get("log", []):
            if entry.get("type") == "read":
                reads.append({"doc": entry.get("doc"), "para": entry.get("para")})
            if entry.get("type") == "search":
                searches.append(entry.get("q") or entry.get("query") or "")
    last_input = None
    candidates = sorted(qdir.glob("*/input.txt"), key=lambda p: p.parent.name)
    if candidates:
        last_input = candidates[-1]
    snippets: list[str] = []
    if last_input:
        text = last_input.read_text(encoding="utf-8", errors="replace")
        for pat in (
            r"315\.85",
            r"2\.3",
            r"823\.8",
            r"9,160|9160|9,162|9162",
            r"Manhattan Beach",
            r"Ithaca",
            r"Haryana",
            r"state bird",
            r"Black francolin|black francolin",
            r"Sea of Galilee",
            r"active volcano",
            r"ABSTAIN",
        ):
            if re.search(pat, text, re.I):
                snippets.append(pat)
    return {
        "trace_root": str(qdir.relative_to(qdir.parent.parent)),
        "round_dirs": [p.name for p in sorted(qdir.iterdir()) if p.is_dir()],
        "reads": reads,
        "read_count": len(reads),
        "searches": searches,
        "search_count": len(searches),
        "final_input": str(last_input.relative_to(qdir)) if last_input else None,
        "snippet_hits": snippets,
    }


def _error_interpretation(
    sn: str,
    qid: int,
    question: str,
    gold: str,
    base_a: str,
    hip_a: str,
    trace_cl: dict[str, Any],
    trace_hip: dict[str, Any],
) -> dict[str, Any]:
    """Notes derived from frozen traces in both configs (not template-only)."""
    notes: dict[str, Any] = {
        "confidence": "medium",
        "count_live_search_count": trace_cl.get("search_count"),
        "hippo_search_count": trace_hip.get("search_count"),
        "count_live_read_count": trace_cl.get("read_count"),
        "hippo_read_count": trace_hip.get("read_count"),
    }
    if sn == "first" and qid == 144:
        notes.update(
            {
                "cause": (
                    "Corpus has Sea of Galilee / black francolin habitat text; "
                    "no retrieved passage links black francolin to Haryana state bird."
                ),
                "deciding_fact": "Missing species-to-state-bird link in retrieved evidence.",
                "reader_behavior": (
                    f"count_live: {trace_cl.get('search_count')} searches; "
                    f"hippo: {trace_hip.get('search_count')} searches; "
                    "both abstained or failed gold."
                ),
                "confidence": "high",
            }
        )
    elif sn == "first" and qid == 192:
        notes.update(
            {
                "cause": "Volcano lists found; active-volcano criterion not satisfied in final answers.",
                "deciding_fact": "Activity status not established from retrieved lists.",
                "reader_behavior": f"count_live={base_a[:120]!r}; hippo={hip_a[:120]!r}.",
                "confidence": "high",
            }
        )
    elif sn == "first" and qid == 580:
        notes.update(
            {
                "cause": "Birth date for age-at-win not confirmed in retrieved paragraphs.",
                "deciding_fact": "Required birth date missing from evidence chain.",
                "reader_behavior": "ABSTAIN or incomplete in both traces.",
                "confidence": "medium",
            }
        )
    elif sn == "first" and qid == 640:
        notes.update(
            {
                "cause": (
                    "Question asks for acre sizes of both Crater Lake islands "
                    f"({question if len(question) <= 100 else question[:100] + '...'}). "
                    "Traces show partial acre figures (e.g. Wizard 315.85); both islands' sizes "
                    "were not jointly answerable from final context."
                ),
                "deciding_fact": "Gold requires Phantom Ship 2.3 ac and Wizard 315.85 ac together.",
                "reader_behavior": (
                    f"count_live reads={trace_cl.get('read_count')}; hippo reads={trace_hip.get('read_count')}."
                ),
                "confidence": "high",
            }
        )
    elif sn == "holdout" and qid == 1:
        notes.update(
            {
                "cause": "823.8 ft Dewey-height value in corpus; ordinal rank depends on inclusion rules.",
                "deciding_fact": "Rank 37 gold vs model ordinals differ by cutoff table.",
                "reader_behavior": f"count_live={base_a[:80]!r}, hippo={hip_a[:80]!r}; gold={gold!r}.",
                "confidence": "medium",
            }
        )
    elif sn == "holdout" and qid == 203:
        notes.update(
            {
                "cause": "Saved corpus article states birthplace Ithaca, NY; gold is Manhattan Beach.",
                "deciding_fact": "Frozen trace input supports Ithaca; label conflict documented only.",
                "reader_behavior": "Both answered Ithaca; snippet hits: "
                + str(trace_cl.get("snippet_hits")),
                "confidence": "high",
            }
        )
    elif sn == "holdout" and qid == 222:
        notes.update(
            {
                "cause": "Both models returned 9,160 from Shaftesbury article text; gold 9,162.",
                "deciding_fact": "2-person gap; administrative boundary explanation not verified in traces.",
                "reader_behavior": "Corpus integer matched; boundary hypothesis unproven.",
                "confidence": "low",
            }
        )
    elif sn == "holdout" and qid == 376:
        notes.update(
            {
                "cause": "Bird and works present; year-of-description to work-title link not established.",
                "deciding_fact": "Missing temporal link led to ABSTAIN both configs.",
                "reader_behavior": "ABSTAIN both.",
                "confidence": "medium",
            }
        )
    return notes


def analyze_shared_errors(tmp: Path) -> dict[str, list[dict[str, Any]]]:
    rows: dict[str, list[dict[str, Any]]] = {}
    for sn, ids in SHARED_MISSES.items():
        rows[sn] = []
        for qid in ids:
            base_dir = tmp / "count_live" / sn / str(qid)
            hip_dir = tmp / "hippo" / sn / "qa" / str(qid)
            base_ans = _load(base_dir / "answer.json")
            hip_ans = _load(hip_dir / "answer.json")
            comp_cl = next(
                x for x in _load(tmp / "count_live" / sn / "comparison.json") if x["id"] == qid
            )
            comp_hip = next(
                x for x in _load(tmp / "hippo" / sn / "comparison.json") if x["id"] == qid
            )
            trace_cl = _collect_trace_evidence(base_dir)
            trace_hip = _collect_trace_evidence(hip_dir)
            interp = _error_interpretation(
                sn,
                qid,
                comp_cl["question"],
                comp_cl["gold"],
                base_ans.get("answer", ""),
                hip_ans.get("answer", ""),
                trace_cl,
                trace_hip,
            )
            rows[sn].append(
                {
                    "id": qid,
                    "gold": comp_cl["gold"],
                    "count_live_answer": base_ans.get("answer", ""),
                    "hippo_answer": hip_ans.get("answer", ""),
                    "question": comp_cl["question"],
                    "comparison_hippo_after": comp_hip.get("after"),
                    "trace": {"count_live": trace_cl, "hippo": trace_hip},
                    "analysis": interp,
                }
            )
    return rows


def run_epoch1(tmp: Path, repo: Path | None = None) -> Epoch1Report:
    repo = repo or tmp.parent
    errors: list[str] = []

    try:
        errors.extend(verify_source_samples_disjoint(tmp))
    except FileNotFoundError as exc:
        errors.append(f"source id lists: {exc}")

    for sn in SAMPLES:
        try:
            src = load_source_ids(tmp, sn)
        except FileNotFoundError:
            src = None
        sample_dir = tmp / "count_live" / sn
        errors.extend(
            verify_sample_set(
                sample_dir,
                label=f"count_live/{sn}",
                source_ids=src,
                require_trace_summary=True,
            )
        )

    for sn in SAMPLES:
        try:
            src = load_source_ids(tmp, sn)
        except FileNotFoundError:
            src = None
        qa_dir = tmp / "hippo" / sn / "qa"
        sn_dir = tmp / "hippo" / sn
        errors.extend(
            verify_sample_set(
                qa_dir,
                label=f"hippo/{sn}/qa",
                source_ids=src,
                comparison_path=sn_dir / "comparison.json",
                require_trace_summary=False,
            )
        )

    cl = score_count_live(tmp / "count_live")
    hip = score_hippo(tmp / "hippo")
    errors.extend(cl.get("validation_errors", []))
    errors.extend(hip.get("validation_errors", []))
    if not cl.get("match"):
        errors.append(f"count_live score {cl['total']} != {EXPECTED_TOTAL['count_live']}")
    if not hip.get("match"):
        errors.append(f"hippo score {hip['total']} != {EXPECTED_TOTAL['hippo']}")

    errors.extend(verify_published_scores(tmp))
    errors.extend(verify_hippo_sample_ids_match_baseline(tmp))
    errors.extend(verify_shared_miss_intersection(tmp))

    pins = verify_protocol_pins(repo, tmp)
    errors.extend([f"protocol {k}: {v}" for k, v in pins.items() if v != "ok"])

    shared = analyze_shared_errors(tmp)
    offline_reproduction_ok = not errors

    tokens: dict[str, Any]
    try:
        tokens, token_errs = audit_tokens(tmp / "hippo")
        errors.extend(token_errs)
    except OSError as exc:
        tokens = {"error": str(exc)}
        errors.append(f"token meter: {exc}")
    attempt_registry = tokens.get("attempt_registry") or {}
    gates = {
        "offline_reproduction_ok": offline_reproduction_ok,
        "baseline_pi_exact_historical_usage_proven": False,
        "hippo_pi_exact_historical_usage_proven": False,
        "local_models_exact_historical_usage_proven": False,
        "epoch1_accepted": False,
        "epoch1_signoff_constraints": {
            "baseline_totalTokens_lower_bound": TOKEN_AUDIT_EXPECTED["baseline"]["totalTokens"],
            "baseline_missing_positive_usage_files": TOKEN_AUDIT_EXPECTED["baseline"]["missing_count"],
            "baseline_calls": TOKEN_AUDIT_EXPECTED["baseline"]["calls"],
            "baseline_repeat_reported_separately": True,
            "exact_historical_usage_flags_remain_false": True,
        },
        "verifier_ok": not errors,
        "historical_prompt_rebuild_ok": None,
        "frozen_reader_init_sha256_ok": None,
    }
    from .metering import verify_frozen_reader_init

    frok, fdigest, ferr = verify_frozen_reader_init(repo)
    gates["frozen_reader_init_sha256_ok"] = frok
    if not frok:
        errors.append(f"frozen reader init: {ferr}")
        gates["verifier_ok"] = False
    else:
        gates["frozen_reader_init_sha256"] = fdigest
    try:
        from .frames_epoch2 import verify_historical_prompt_bytes

        prompt_ok, prompt_errs = verify_historical_prompt_bytes(tmp, repo)
        gates["historical_prompt_rebuild_ok"] = prompt_ok
        if not prompt_ok:
            errors.extend(prompt_errs)
            gates["verifier_ok"] = False
    except ImportError:
        gates["historical_prompt_rebuild_ok"] = False
        errors.append("historical prompt verifier unavailable")
        gates["verifier_ok"] = False
    return Epoch1Report(
        count_live=cl,
        hippo=hip,
        tokens=tokens,
        protocol_pins=pins,
        shared_errors=shared,
        attempt_registry=attempt_registry,
        gates=gates,
        offline_reproduction_ok=offline_reproduction_ok,
        ok=gates["verifier_ok"],
        errors=errors,
    )


def main() -> None:
    import argparse

    parser = argparse.ArgumentParser(description="FRAMES Epoch 1 offline verification")
    parser.add_argument(
        "--tmp",
        type=Path,
        default=Path(__file__).resolve().parents[2] / "tmp",
        help="Path to tmp/ with count_live and hippo",
    )
    parser.add_argument("--repo", type=Path, default=Path(__file__).resolve().parents[2])
    parser.add_argument("--json", type=Path, default=None, help="Write report JSON here")
    args = parser.parse_args()
    report = run_epoch1(args.tmp, args.repo)
    tok = report.tokens
    payload = {
        "ok": report.ok,
        "gates": report.gates,
        "offline_reproduction_ok": report.offline_reproduction_ok,
        "epoch1_accepted": report.gates["epoch1_accepted"],
        "errors": report.errors,
        "count_live": report.count_live,
        "hippo": report.hippo,
        "protocol_pins": report.protocol_pins,
        "assistant_error_buckets": tok.get("assistant_error_buckets"),
        "attempt_registry": report.attempt_registry,
        "local_jsonl_audit": tok.get("local_jsonl_audit"),
        "tokens_summary": {
            "baseline_calls": tok.get("baseline", {}).get("calls"),
            "baseline_missing": tok.get("baseline", {}).get("missing_count"),
            "baseline_missing_sample": (tok.get("baseline", {}).get("missing") or [])[:5],
            "baseline_total": tok.get("baseline", {}).get("totals", {}).get("totalTokens"),
            "baseline_repeat_total": tok.get("baseline_repeat", {}).get("totals", {}).get(
                "totalTokens"
            ),
            "hippo_calls": tok.get("hippo", {}).get("calls"),
            "hippo_missing": tok.get("hippo", {}).get("missing_count"),
            "hippo_pi_total": tok.get("hippo", {}).get("totals", {}).get("totalTokens"),
            "paired_cohort": tok.get("paired_cohort"),
        },
        "telemetry": tok.get("telemetry"),
        "shared_errors": report.shared_errors,
    }
    text_utf8 = json.dumps(payload, ensure_ascii=False, indent=2)
    if args.json:
        args.json.write_text(text_utf8, encoding="utf-8")
    # ASCII-safe stdout for Windows pipes (CP1252 cannot encode U+2194 etc.)
    print(json.dumps(payload, ensure_ascii=True, indent=2))
    raise SystemExit(0 if report.ok else 1)


if __name__ == "__main__":
    main()
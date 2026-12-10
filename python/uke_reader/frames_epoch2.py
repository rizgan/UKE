"""Epoch 2 offline replay: recompute prompt input tokens before/after history compaction."""

from __future__ import annotations

import json
from dataclasses import dataclass
from pathlib import Path
from typing import Any, Iterator

from . import COUNT_FORM, COUNT_POLICY, FINAL_REQUEST, build_evidence_prompt
from .frames_offline import PAIRED_COHORT_FILE_LEVEL, SAMPLES, _load
from .history_compact import compact_history, expand_history

EPOCH2_TOKENIZER = "tiktoken-cl100k_base"
EPOCH2_TOKENIZER_NOTE = (
    "Primary gate: cl100k_base on stdin body only (SYSTEM is already inlined in saved/rebuilt stdin). "
    "external_system_tokens is a diagnostic for the frozen external SYSTEM message alone; "
    "it is not added into the primary totals and is not claimed equivalent to Pi provider inputTokens."
)
EPOCH2_INPUT_REDUCTION_TARGET = 0.15
COUNT_LIVE_INPUT_NEWLINE = "\r\n"


@dataclass
class Epoch2Report:
    prompts: dict[str, Any]
    paired_cohort: dict[str, Any]
    freeze_integrity: dict[str, Any]
    pi_journal_inventory: dict[str, Any]
    gates: dict[str, Any]
    ok: bool
    errors: list[str]


def _round_sort_key(name: str) -> tuple[int, int | str]:
    if name == "final":
        return (1, 0)
    if name.isdigit():
        return (0, int(name))
    return (2, name)


def iter_trace_round_dirs(qdir: Path) -> Iterator[Path]:
    for child in sorted(
        (p for p in qdir.iterdir() if p.is_dir() and (p / "decision.json").is_file()),
        key=lambda p: _round_sort_key(p.name),
    ):
        yield child


def trace_history_before_round(qdir: Path, round_dir: Path) -> list[dict[str, Any]]:
    history: list[dict[str, Any]] = []
    for child in iter_trace_round_dirs(qdir):
        if child == round_dir:
            break
        decision = _load(child / "decision.json")
        if "answer" in decision:
            break
        results_path = child / "results.json"
        if not results_path.is_file():
            continue
        stored = _load(results_path)
        outputs = stored.get("outputs", stored if isinstance(stored, list) else [])
        history.append({"decision": decision, "results": outputs})
    return history


def suffix_for_round(
    round_dir: Path,
    decision: dict[str, Any],
    question: str,
    *,
    newline: str = COUNT_LIVE_INPUT_NEWLINE,
) -> str:
    if "answer" in decision:
        count = bool(COUNT_FORM.search(question))
        if count and round_dir.name != "final":
            return "Generate the next JSON object now."
        if count:
            return COUNT_POLICY + newline + FINAL_REQUEST
        return "Return final answer JSON now." if round_dir.name == "final" else "Generate the next JSON object now."
    return "Generate the next JSON object now."


def replay_prompt_for_round(
    question: str,
    qdir: Path,
    round_dir: Path,
    *,
    compact: bool,
    system: str | None = None,
) -> str:
    history = trace_history_before_round(qdir, round_dir)
    decision = _load(round_dir / "decision.json")
    nl = COUNT_LIVE_INPUT_NEWLINE
    body = build_evidence_prompt(question, history, compact=compact, system=system, newline=nl)
    return body + suffix_for_round(round_dir, decision, question, newline=nl)


def count_tokens(text: str) -> int:
    try:
        import tiktoken
    except ImportError as exc:
        raise RuntimeError("tiktoken required for Epoch 2 replay metrics") from exc
    enc = tiktoken.get_encoding("cl100k_base")
    return len(enc.encode(text))


def count_stdin_input_tokens(stdin_body: str) -> int:
    """Primary Epoch 2 input metric: token count of the stdin body only."""
    return count_tokens(stdin_body)


def count_provider_input_tokens(system: str, stdin_body: str) -> int:
    """Diagnostic only: external SYSTEM tokens plus stdin body. Not the Epoch 2 primary gate."""
    return count_tokens(system) + count_tokens(stdin_body)


def read_saved_input_strict(path: Path) -> tuple[bytes, str]:
    if not path.is_file():
        raise FileNotFoundError(path)
    raw = path.read_bytes()
    return raw, raw.decode("utf-8")


def _question_for_qid(tmp: Path, sample: str, qid: int) -> str:
    comp = _load(tmp / "count_live" / sample / "comparison.json")
    row = next(x for x in comp if x["id"] == qid)
    return row["question"]


def verify_historical_prompt_bytes(tmp: Path, repo: Path) -> tuple[bool, list[str]]:
    from .metering import historical_system_from_frozen

    errs: list[str] = []
    try:
        system = historical_system_from_frozen(repo)
    except (OSError, ValueError) as exc:
        return False, [f"historical SYSTEM: {exc}"]
    for sample in SAMPLES:
        root = tmp / "count_live" / sample
        if not root.is_dir():
            errs.append(f"count_live sample missing: {sample}")
            continue
        for qdir in sorted((p for p in root.iterdir() if p.is_dir() and p.name.isdigit()), key=lambda p: int(p.name)):
            qid = qdir.name
            question = _question_for_qid(tmp, sample, int(qid))
            for round_dir in iter_trace_round_dirs(qdir):
                input_path = round_dir / "input.txt"
                if not input_path.is_file():
                    errs.append(f"missing input.txt {sample}/{qid}/{round_dir.name}")
                    continue
                _, saved = read_saved_input_strict(input_path)
                rebuilt = replay_prompt_for_round(question, qdir, round_dir, compact=False, system=system)
                if rebuilt != saved:
                    errs.append(
                        f"prompt byte mismatch {sample}/{qid}/{round_dir.name} "
                        f"(saved {len(saved.encode('utf-8'))} rebuilt {len(rebuilt.encode('utf-8'))} bytes)"
                    )
    return not errs, errs


def verify_history_compaction_reversible(tmp: Path) -> tuple[bool, list[str], int]:
    """Round-trip compact(history) on every replay row that has input.txt (329 attempts)."""
    errs: list[str] = []
    checked = 0
    for sample in SAMPLES:
        root = tmp / "count_live" / sample
        if not root.is_dir():
            continue
        for qdir in sorted((p for p in root.iterdir() if p.is_dir() and p.name.isdigit()), key=lambda p: int(p.name)):
            for round_dir in iter_trace_round_dirs(qdir):
                if not (round_dir / "input.txt").is_file():
                    continue
                checked += 1
                history = trace_history_before_round(qdir, round_dir)
                compacted = compact_history(history)
                restored = expand_history(compacted)
                if restored != history:
                    errs.append(f"expand(compact(history)) != history at {sample}/{qdir.name}/{round_dir.name}")
    return not errs, errs, checked


def build_pi_journal_inventory(tmp: Path) -> dict[str, Any]:
    from .frames_offline import TOKEN_AUDIT_EXPECTED, audit_tokens, build_attempt_registry

    hippo_root = tmp / "hippo"
    audit, _ = audit_tokens(hippo_root)
    reg = audit.get("attempt_registry") or {}
    baseline_rows = reg.get("baseline") or []
    repeat_rows = reg.get("baseline_repeat") or build_attempt_registry(
        "baseline_repeat", [tmp / "count_live" / "repeat"]
    )
    unknown = [
        r["path"]
        for r in baseline_rows
        if r.get("billing_usage_status") != "ok"
    ]
    repeat_unknown = [
        r["path"]
        for r in repeat_rows
        if r.get("billing_usage_status") != "ok"
    ]
    return {
        "baseline_event_journals": len(baseline_rows),
        "baseline_unknown_usage_paths": unknown,
        "baseline_unknown_usage_count": len(unknown),
        "expected_baseline_calls": TOKEN_AUDIT_EXPECTED["baseline"]["calls"],
        "repeat_event_journals": len(repeat_rows),
        "repeat_unknown_usage_paths": repeat_unknown,
        "repeat_unknown_usage_count": len(repeat_unknown),
        "expected_repeat_calls": TOKEN_AUDIT_EXPECTED["baseline_repeat"]["calls"],
        "hippo_event_journals": len(reg.get("hippo") or []),
        "note": "Provider usage from saved events; repeat lane separate from 344 baseline calls.",
    }


def replay_count_live_prompts(
    tmp: Path,
    *,
    cohort_qids: set[str] | None = None,
    repo: Path | None = None,
) -> dict[str, Any]:
    from .metering import historical_system_from_frozen

    repo = repo or tmp.parent
    system = historical_system_from_frozen(repo)
    rows: list[dict[str, Any]] = []
    baseline_tokens = 0
    compact_tokens = 0
    missing_inputs = 0
    for sample in SAMPLES:
        root = tmp / "count_live" / sample
        for qdir in sorted((p for p in root.iterdir() if p.is_dir() and p.name.isdigit()), key=lambda p: int(p.name)):
            qid = qdir.name
            if cohort_qids is not None and qid not in cohort_qids:
                continue
            question = _question_for_qid(tmp, sample, int(qid))
            for round_dir in iter_trace_round_dirs(qdir):
                input_path = round_dir / "input.txt"
                saved_raw: bytes | None = None
                saved: str | None = None
                if input_path.is_file():
                    saved_raw, saved = read_saved_input_strict(input_path)
                else:
                    missing_inputs += 1
                rebuilt_loose = replay_prompt_for_round(question, qdir, round_dir, compact=False, system=system)
                rebuilt_compact = replay_prompt_for_round(question, qdir, round_dir, compact=True, system=system)
                ext_sys = count_tokens(system)
                bt = count_stdin_input_tokens(rebuilt_loose)
                ct = count_stdin_input_tokens(rebuilt_compact)
                baseline_tokens += bt
                compact_tokens += ct
                row = {
                    "sample": sample,
                    "qid": int(qid),
                    "round": round_dir.name,
                    "metric_primary": "stdin_body_cl100k",
                    "external_system_tokens_diagnostic": ext_sys,
                    "rebuilt_baseline_input_tokens": bt,
                    "rebuilt_compact_input_tokens": ct,
                    "diagnostic_baseline_system_plus_stdin_tokens": ext_sys + bt,
                    "diagnostic_compact_system_plus_stdin_tokens": ext_sys + ct,
                    "saved_input_bytes": len(saved_raw) if saved_raw is not None else None,
                }
                if saved is not None:
                    row["rebuilt_matches_saved_bytes"] = rebuilt_loose == saved
                    row["saved_stdin_input_tokens"] = count_stdin_input_tokens(saved)
                    row["diagnostic_saved_system_plus_stdin_tokens"] = count_provider_input_tokens(system, saved)
                rows.append(row)
    reduction = 0.0 if baseline_tokens == 0 else 1.0 - (compact_tokens / baseline_tokens)
    diagnostic_baseline = sum(r["diagnostic_baseline_system_plus_stdin_tokens"] for r in rows)
    diagnostic_compact = sum(r["diagnostic_compact_system_plus_stdin_tokens"] for r in rows)
    diagnostic_reduction = (
        0.0 if diagnostic_baseline == 0 else 1.0 - (diagnostic_compact / diagnostic_baseline)
    )
    return {
        "tokenizer": EPOCH2_TOKENIZER,
        "tokenizer_note": EPOCH2_TOKENIZER_NOTE,
        "metric_primary": "stdin_body_cl100k",
        "attempt_prompt_rows": len(rows),
        "missing_input_txt": missing_inputs,
        "rebuilt_baseline_input_tokens": baseline_tokens,
        "rebuilt_compact_input_tokens": compact_tokens,
        "reduction_fraction": reduction,
        "reduction_percent": round(reduction * 100, 2),
        "diagnostic_external_system_plus_stdin": {
            "label": "diagnostic_only_not_primary_gate",
            "note": "Sums frozen external SYSTEM tokens with stdin; not claimed equivalent to Pi provider inputTokens.",
            "rebuilt_baseline_input_tokens": diagnostic_baseline,
            "rebuilt_compact_input_tokens": diagnostic_compact,
            "reduction_fraction": diagnostic_reduction,
            "reduction_percent": round(diagnostic_reduction * 100, 2),
        },
        "rows": rows,
    }


def verify_freeze_labels_unchanged(tmp: Path) -> tuple[dict[str, Any], list[str]]:
    """Epoch 1-style freeze SHA alignment on all 50×2 scored questions."""
    from .frames_offline import load_source_ids, verify_sample_set

    errs: list[str] = []
    checked = 0
    for sample in SAMPLES:
        root = tmp / "count_live" / sample
        try:
            source_ids = load_source_ids(tmp, sample)
        except FileNotFoundError as exc:
            errs.append(str(exc))
            continue
        sample_errs = verify_sample_set(
            root,
            label=f"count_live/{sample}",
            source_ids=source_ids,
            require_trace_summary=True,
        )
        errs.extend(sample_errs)
        if not sample_errs:
            checked += 50
    return {
        "frozen_answer_rows_checked": checked,
        "expected_frozen_rows": 100,
        "note": "Epoch 1 verify_sample_set (freeze SHA, comparison.after); not post-compaction LLM quality.",
    }, errs


def paired_cohort_qids(tmp: Path) -> set[str]:
    from .frames_offline import read_meter_roots

    base_roots = [tmp / "count_live" / s for s in SAMPLES]
    hip_roots = [tmp / "hippo" / s / "qa" for s in SAMPLES]
    base = read_meter_roots(base_roots)
    hip = read_meter_roots(hip_roots)
    common = [
        k
        for k in base["by_id"].keys() & hip["by_id"].keys()
        if not base["by_id"][k]["missing"] and not hip["by_id"][k]["missing"]
    ]
    return set(common)


def run_epoch2(tmp: Path, repo: Path | None = None) -> Epoch2Report:
    repo = repo or tmp.parent
    errors: list[str] = []
    from .metering import verify_frozen_reader_init

    frok, fdigest, ferr = verify_frozen_reader_init(repo)
    if not frok:
        errors.append(f"frozen reader init: {ferr}")

    freeze_meta, freeze_errs = verify_freeze_labels_unchanged(tmp)
    errors.extend(freeze_errs)

    compact_ok, compact_errs, compact_checked = verify_history_compaction_reversible(tmp)
    if not compact_ok:
        errors.extend(compact_errs[:5])
        if len(compact_errs) > 5:
            errors.append(f"... and {len(compact_errs) - 5} more compaction reversibility errors")

    prompt_ok, prompt_errs = verify_historical_prompt_bytes(tmp, repo)
    if not prompt_ok:
        errors.extend(prompt_errs[:3])
        if len(prompt_errs) > 3:
            errors.append(f"... and {len(prompt_errs) - 3} more prompt mismatches")

    cohort = paired_cohort_qids(tmp)
    if len(cohort) != PAIRED_COHORT_FILE_LEVEL:
        errors.append(f"paired cohort {len(cohort)} != expected {PAIRED_COHORT_FILE_LEVEL}")

    journal_inv = build_pi_journal_inventory(tmp)
    if journal_inv["baseline_event_journals"] != journal_inv["expected_baseline_calls"]:
        errors.append(
            f"baseline journals {journal_inv['baseline_event_journals']} != "
            f"{journal_inv['expected_baseline_calls']}"
        )

    full = replay_count_live_prompts(tmp, cohort_qids=None, repo=repo)
    paired = replay_count_live_prompts(tmp, cohort_qids=cohort, repo=repo)
    if compact_checked != full.get("attempt_prompt_rows", 0):
        errors.append(
            f"compaction reversibility checked {compact_checked} prompts, "
            f"replay rows {full.get('attempt_prompt_rows')}"
        )
    if freeze_meta.get("frozen_answer_rows_checked") != freeze_meta.get("expected_frozen_rows"):
        errors.append(
            f"freeze integrity checked {freeze_meta.get('frozen_answer_rows_checked')} != "
            f"{freeze_meta.get('expected_frozen_rows')}"
        )
    if full.get("missing_input_txt"):
        errors.append(f"missing input.txt on {full['missing_input_txt']} attempt rows")

    mismatch = [r for r in full["rows"] if r.get("rebuilt_matches_saved_bytes") is False]
    if mismatch:
        errors.append(
            f"historical prompt rebuild mismatch on {len(mismatch)} rows (first {mismatch[0]['sample']}/{mismatch[0]['qid']} r{mismatch[0]['round']})"
        )

    meets = paired["reduction_fraction"] >= EPOCH2_INPUT_REDUCTION_TARGET
    technical_ok = (
        meets
        and not freeze_errs
        and not mismatch
        and compact_ok
        and prompt_ok
        and frok
        and not errors
    )
    gates = {
        "frozen_reader_init_sha256_ok": frok,
        "frozen_reader_init_sha256": fdigest,
        "freeze_label_integrity": not freeze_errs,
        "historical_prompt_rebuild_ok": prompt_ok,
        "history_compaction_reversible": compact_ok,
        "paired_cohort_input_reduction_15pct": meets,
        "paired_cohort_reduction_fraction": paired["reduction_fraction"],
        "post_compaction_llm_quality_verified": False,
        "frozen_answer_quality_is_not_gate": True,
        "epoch2_technical_ok": technical_ok,
        "epoch2_accepted": False,
    }
    freeze_meta["compaction_reversibility_prompts_checked"] = compact_checked

    return Epoch2Report(
        prompts={"all_attempts": full, "paired_cohort_86": paired},
        paired_cohort={"qid_count": len(cohort), "qids_sample": sorted(cohort)[:10]},
        freeze_integrity=freeze_meta,
        pi_journal_inventory=journal_inv,
        gates=gates,
        ok=technical_ok,
        errors=errors,
    )


def main() -> None:
    import argparse

    parser = argparse.ArgumentParser(description="FRAMES Epoch 2 offline replay (token compaction)")
    parser.add_argument("--tmp", type=Path, default=Path(__file__).resolve().parents[2] / "tmp")
    parser.add_argument("--repo", type=Path, default=Path(__file__).resolve().parents[2])
    parser.add_argument("--json", type=Path, default=None)
    args = parser.parse_args()
    report = run_epoch2(args.tmp, args.repo)
    payload = {
        "ok": report.ok,
        "gates": report.gates,
        "errors": report.errors,
        "prompts": report.prompts,
        "paired_cohort": report.paired_cohort,
        "freeze_integrity": report.freeze_integrity,
        "pi_journal_inventory": report.pi_journal_inventory,
    }
    text = json.dumps(payload, ensure_ascii=False, indent=2)
    if args.json:
        args.json.write_text(text, encoding="utf-8")
    print(json.dumps(payload, ensure_ascii=True, indent=2))
    raise SystemExit(0 if report.ok else 1)


if __name__ == "__main__":
    main()
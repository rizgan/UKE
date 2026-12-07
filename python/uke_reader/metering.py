"""Durable Pi attempt journals and billing receipts (shared by runner and offline audit)."""

from __future__ import annotations

import hashlib
import json
import uuid
from dataclasses import dataclass, field
from datetime import datetime, timezone
from pathlib import Path
from typing import Any

from .runtime_events import _usage_components_block, scan_runtime_events_file


@dataclass
class AttemptBudget:
    attempt_id: str
    attempt_dir: Path
    events_path: Path
    preregister_path: Path
    stderr_path: Path
    stdout_path: Path
    input_path: Path
    system_path: Path
    model: str
    step: str | int
    final: bool
    metadata: dict[str, Any] = field(default_factory=dict)


class UsageIncompleteError(RuntimeError):
    """Raised when a metered attempt has no confirmable billing receipt."""

    def __init__(self, message: str, *, retryable: bool = False) -> None:
        super().__init__(message)
        self.retryable = retryable


def _normalize_receipt(receipt: dict[str, Any]) -> dict[str, int] | None:
    """Require explicit nonnegative integer component fields; reject bool/str/fraction."""
    if not receipt:
        return None
    return _usage_components_block(
        {
            "totalTokens": receipt.get("totalTokens"),
            "inputTokens": receipt.get("inputTokens"),
            "outputTokens": receipt.get("outputTokens"),
            "cacheReadTokens": receipt.get("cacheReadTokens"),
            "cacheWriteTokens": receipt.get("cacheWriteTokens"),
            "reasoningTokens": receipt.get("reasoningTokens", receipt.get("reasoning")),
        },
        allow_reasoning=("reasoningTokens" in receipt) or ("reasoning" in receipt),
    )


def reserve_attempt_dir(attempt_root: Path, step: str | int) -> Path:
    """Atomically reserve a fresh attempt directory under step (parallel-safe)."""
    step_dir = attempt_root / str(step)
    step_dir.mkdir(parents=True, exist_ok=True)
    for _ in range(64):
        candidate = step_dir / str(uuid.uuid4())
        try:
            candidate.mkdir()
            return candidate
        except FileExistsError:
            continue
    raise RuntimeError(f"could not reserve attempt directory under {step_dir}")


def stamp_attempt_input_digests(
    budget: AttemptBudget,
    *,
    pi_invoke: dict[str, Any] | None = None,
) -> None:
    """Persist UTF-8 body and SYSTEM digests plus invoke params after artifacts are written."""
    doc = json.loads(budget.preregister_path.read_text(encoding="utf-8"))
    doc["input_sha256"] = hashlib.sha256(budget.input_path.read_bytes()).hexdigest()
    doc["system_sha256"] = hashlib.sha256(budget.system_path.read_bytes()).hexdigest()
    if pi_invoke is not None:
        doc["pi_invoke"] = pi_invoke
    budget.preregister_path.write_text(json.dumps(doc, indent=2), encoding="utf-8")


def mark_attempt_terminal(budget: AttemptBudget, *, outcome: str, status: str, extra: dict[str, Any] | None = None) -> None:
    doc = json.loads(budget.preregister_path.read_text(encoding="utf-8"))
    doc["status"] = status
    doc["outcome"] = outcome
    doc["accounting_complete"] = False
    if extra:
        doc.update(extra)
    budget.preregister_path.write_text(json.dumps(doc, indent=2), encoding="utf-8")


def preregister_attempt(
    attempt_dir: Path,
    *,
    model: str,
    step: str | int,
    final: bool,
    extra: dict[str, Any] | None = None,
) -> AttemptBudget:
    attempt_dir.mkdir(parents=True, exist_ok=True)
    attempt_id = str(uuid.uuid4())
    events_path = attempt_dir / "events0.jsonl"
    preregister_path = attempt_dir / "attempt.json"
    doc = {
        "attempt_id": attempt_id,
        "registered_at": datetime.now(timezone.utc).isoformat(),
        "model": model,
        "step": step,
        "final": final,
        "events_path": events_path.name,
        "status": "registered",
    }
    if extra:
        doc["meta"] = extra
    preregister_path.write_text(json.dumps(doc, indent=2), encoding="utf-8")
    return AttemptBudget(
        attempt_id=attempt_id,
        attempt_dir=attempt_dir,
        events_path=events_path,
        preregister_path=preregister_path,
        stderr_path=attempt_dir / "err0.log",
        stdout_path=attempt_dir / "stdout0.bin",
        input_path=attempt_dir / "input.txt",
        system_path=attempt_dir / "system.txt",
        model=model,
        step=step,
        final=final,
        metadata=doc,
    )


def finalize_attempt_receipt(
    budget: AttemptBudget,
    *,
    outcome: str = "unknown",
    require_receipt: bool = True,
    scanned: dict[str, Any] | None = None,
) -> dict[str, Any]:
    """Read events journal; fail closed if billing receipt is missing or ambiguous.

    Pass ``scanned`` from the live path so the journal is scanned once.
    """
    if scanned is None:
        scanned = scan_runtime_events_file(budget.events_path, requested_model=budget.model)
    # Scan already emits a canonical receipt dict; do not re-normalize.
    receipt = scanned.get("billing_receipt")
    status = scanned.get("billing_usage_status")
    message_ends = scanned.get("message_ends") or []
    raw_events = scanned.get("raw_events") or []
    accounting_complete = bool(scanned.get("accounting_complete")) and bool(receipt)
    ambiguous_reason = scanned.get("ambiguous_reason")
    doc = json.loads(budget.preregister_path.read_text(encoding="utf-8"))
    doc["billing_usage_status"] = status
    doc["billing_receipt_source"] = scanned.get("billing_receipt_source")
    doc["billing_receipt"] = receipt
    doc["message_ends"] = message_ends
    doc["raw_events"] = raw_events
    doc["outcome"] = outcome
    doc["ambiguous_reason"] = ambiguous_reason
    doc["session_ids"] = scanned.get("session_ids")
    doc["pi_session_id"] = scanned.get("pi_session_id")
    doc["billing_spend_status"] = scanned.get("billing_spend_status") or "unknown"
    doc["assistant_decision_ok"] = scanned.get("assistant_decision_ok")
    doc["assistant_decision_reason"] = scanned.get("assistant_decision_reason")
    if not require_receipt:
        # Incomplete stream / lifecycle failure: never mark accounting complete.
        doc["accounting_complete"] = False
        doc["status"] = (
            "failed"
            if outcome in ("process_error", "timeout", "process_io_error", "launch_failed")
            else "blocked_no_receipt"
        )
        budget.preregister_path.write_text(json.dumps(doc, indent=2), encoding="utf-8")
        return doc
    if ambiguous_reason:
        doc["status"] = "blocked_ambiguous"
        doc["accounting_complete"] = False
        budget.preregister_path.write_text(json.dumps(doc, indent=2), encoding="utf-8")
        raise UsageIncompleteError(
            f"Attempt {budget.attempt_id} at {budget.attempt_dir}: ambiguous accounting ({ambiguous_reason})",
            retryable=False,
        )
    if not accounting_complete or status != "ok" or not receipt:
        doc["status"] = "blocked_no_receipt"
        doc["accounting_complete"] = False
        budget.preregister_path.write_text(json.dumps(doc, indent=2), encoding="utf-8")
        raise UsageIncompleteError(
            f"Attempt {budget.attempt_id} at {budget.attempt_dir}: billing_usage_status={status}",
            retryable=False,
        )
    doc["accounting_complete"] = True
    doc["status"] = "completed"
    budget.preregister_path.write_text(json.dumps(doc, indent=2), encoding="utf-8")
    return doc


FROZEN_READER_INIT_SHA256_PIN = "897c78d5055076af4eca059b76a26a144fc6730deef66237eebd7bdffdcca7b9"
FROZEN_READER_INIT_PATH_KEY = "python/uke_reader/__init__.py"
FROZEN_READER_INIT_REL = Path("docs") / "acceptance" / "frozen" / "epoch1-uke_reader-init.bin"


def frozen_reader_init_path(repo: Path) -> Path:
    return repo / FROZEN_READER_INIT_REL


def verify_frozen_reader_init(repo: Path) -> tuple[bool, str | None, str | None]:
    """Return (ok, digest_or_none, error_message_or_none)."""
    path = frozen_reader_init_path(repo)
    if not path.is_file():
        return False, None, f"missing {FROZEN_READER_INIT_REL.as_posix()}"
    raw = path.read_bytes()
    digest = hashlib.sha256(raw).hexdigest()
    if digest.lower() != FROZEN_READER_INIT_SHA256_PIN.lower():
        return False, digest, f"frozen reader sha256 {digest} != pin {FROZEN_READER_INIT_SHA256_PIN}"
    return True, digest, None


def frozen_reader_init_bytes(repo: Path) -> bytes:
    ok, _, err = verify_frozen_reader_init(repo)
    if not ok:
        raise FileNotFoundError(err or "frozen reader snapshot invalid")
    return frozen_reader_init_path(repo).read_bytes()


def historical_system_from_frozen(repo: Path) -> str:
    """SYSTEM string from the frozen Epoch 1 reader snapshot."""
    ns: dict[str, Any] = {}
    src = frozen_reader_init_bytes(repo).decode("utf-8")
    exec(compile(src, "<frozen-epoch1-reader>", "exec"), ns)
    system = ns.get("SYSTEM")
    if not isinstance(system, str) or not system.strip():
        raise ValueError("frozen reader snapshot has no SYSTEM string")
    return system

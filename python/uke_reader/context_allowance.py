"""Verify offered model bodies match rebuilt UKE evidence prompts (offline, no transport)."""

from __future__ import annotations

import hashlib
from dataclasses import dataclass
from pathlib import Path
from typing import Any

from .frames_epoch2 import (
    iter_trace_round_dirs,
    replay_prompt_for_round,
    read_saved_input_strict,
    suffix_for_round,
)
from .frames_offline import _load


def sha256_utf8(text: str) -> str:
    return hashlib.sha256(text.encode("utf-8")).hexdigest()


def sha256_bytes(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


@dataclass(frozen=True)
class AllowanceVerdict:
    ok: bool
    offered_sha256: str
    expected_sha256: str | None
    detail: str | None = None

    def as_dict(self) -> dict[str, Any]:
        return {
            "ok": self.ok,
            "offered_sha256": self.offered_sha256,
            "expected_sha256": self.expected_sha256,
            "detail": self.detail,
        }


class ContextAllowanceRejected(RuntimeError):
    def __init__(self, verdict: AllowanceVerdict):
        self.verdict = verdict
        super().__init__(verdict.detail or "context allowance rejected")


def allowance_against_expected(offered_prompt: str, expected_body: str) -> AllowanceVerdict:
    offered = sha256_utf8(offered_prompt)
    expected = sha256_utf8(expected_body)
    if offered_prompt == expected_body:
        return AllowanceVerdict(True, offered, expected, None)
    return AllowanceVerdict(
        False,
        offered,
        expected,
        f"prompt body mismatch (offered {len(offered_prompt.encode('utf-8'))} "
        f"bytes, expected {len(expected_body.encode('utf-8'))} bytes)",
    )


def allowance_for_trace_round(
    question: str,
    qdir: Path,
    round_dir: Path,
    offered_prompt: str,
    *,
    system: str | None = None,
    compact: bool = False,
) -> AllowanceVerdict:
    rebuilt = replay_prompt_for_round(question, qdir, round_dir, compact=compact, system=system)
    decision = _load(round_dir / "decision.json")
    suffix = suffix_for_round(round_dir, decision, question)
    expected = rebuilt + suffix
    verdict = allowance_against_expected(offered_prompt, expected)
    if verdict.ok:
        return verdict
    input_path = round_dir / "input.txt"
    if input_path.is_file():
        _, saved = read_saved_input_strict(input_path)
        saved_verdict = allowance_against_expected(offered_prompt, saved)
        if saved_verdict.ok:
            return saved_verdict
    return verdict


def round_dir_for_infer_step(qdir: Path, step: str | int, *, final: bool) -> Path:
    name = "final" if final else str(step)
    target = qdir / name
    if not (target / "decision.json").is_file():
        raise FileNotFoundError(f"missing trace round {qdir.name}/{name}/decision.json")
    return target


def ordered_trace_rounds(qdir: Path) -> list[Path]:
    return list(iter_trace_round_dirs(qdir))
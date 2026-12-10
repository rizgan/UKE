"""Closed trace replay — single ``research(..., infer, retrieve)`` contract."""

from __future__ import annotations

import json
from pathlib import Path
from typing import Any, Callable

from . import SYSTEM
from .closed_evidence import format_issued_passages_for_review
from .context_allowance import (
    AllowanceVerdict,
    ContextAllowanceRejected,
    allowance_for_trace_round,
    round_dir_for_infer_step,
)
from .frames_epoch2 import COUNT_LIVE_INPUT_NEWLINE
from .frames_offline import _load
from .metering import historical_system_from_frozen
from .research_gate import PI_CURSOR_CLOSED_REJECTION, closed_bench_enabled

InferFn = Callable[[str | int, str, bool, bool], dict[str, Any]]
RetrieveFn = Callable[[dict[str, Any]], list]


class ClosedLiveInferRejected(RuntimeError):
    """Closed mode: no certified model transport (Pi/Cursor/HTTP)."""


def refuse_closed_live_infer() -> None:
    if closed_bench_enabled():
        raise ClosedLiveInferRejected(PI_CURSOR_CLOSED_REJECTION)


def _trace_results_for_round(round_dir: Path) -> list[Any]:
    path = round_dir / "results.json"
    if not path.is_file():
        return []
    stored = _load(path)
    outputs = stored.get("outputs", stored if isinstance(stored, list) else [])
    return outputs if isinstance(outputs, list) else []


class TraceReplaySession:
    """Replay ``infer`` decisions from a saved count_live question directory."""

    def __init__(self, qdir: Path, question: str, *, repo: Path):
        self.qdir = qdir
        self.question = question
        self.repo = repo
        self.system = historical_system_from_frozen(repo)
        self._last_round: Path | None = None
        self.allowance_verdicts: list[dict[str, Any]] = []

    def infer(self, step: str | int, prompt: str, can_answer: bool, final: bool) -> dict[str, Any]:
        round_dir = round_dir_for_infer_step(self.qdir, step, final=final)
        verdict = allowance_for_trace_round(
            self.question,
            self.qdir,
            round_dir,
            prompt,
            system=self.system,
            compact=False,
        )
        self.allowance_verdicts.append(
            {"step": step, "final": final, "round": round_dir.name, **verdict.as_dict()}
        )
        if not verdict.ok:
            raise ContextAllowanceRejected(verdict)
        decision = _load(round_dir / "decision.json")
        if not isinstance(decision, dict):
            raise ValueError(f"invalid decision.json in {round_dir}")
        self._last_round = round_dir
        return decision

    def retrieve(self, action: dict[str, Any]) -> list[Any]:
        if self._last_round is None:
            return []
        stored = _load(self._last_round / "decision.json")
        if stored != action and json.dumps(stored, sort_keys=True) != json.dumps(action, sort_keys=True):
            raise ValueError(
                f"retrieve action does not match trace decision in {self._last_round.name}"
            )
        return _trace_results_for_round(self._last_round)


def make_trace_replay_infer_retrieve(
    qdir: Path,
    question: str,
    *,
    repo: Path,
) -> tuple[InferFn, RetrieveFn, TraceReplaySession]:
    session = TraceReplaySession(qdir, question, repo=repo)
    return session.infer, session.retrieve, session


def run_closed_trace_replay(
    question: str,
    qdir: Path,
    retrieve: RetrieveFn | None = None,
    *,
    repo: Path,
) -> dict[str, Any]:
    """Offline closed research: ``research(..., infer, retrieve)`` without model spend."""
    from . import research

    infer, trace_retrieve, session = make_trace_replay_infer_retrieve(qdir, question, repo=repo)
    answer = research(
        question,
        infer,
        trace_retrieve if retrieve is None else retrieve,
        compact_history=False,
        system=session.system,
        newline=COUNT_LIVE_INPUT_NEWLINE,
    )
    history = _history_from_trace(qdir)
    return independent_review_bundle(
        question=question,
        answer=answer,
        history=history,
        allowance_verdicts=session.allowance_verdicts,
        transport="closed_trace_replay",
    )


def _history_from_trace(qdir: Path) -> list[dict[str, Any]]:
    history: list[dict[str, Any]] = []
    from .frames_epoch2 import iter_trace_round_dirs

    for round_dir in iter_trace_round_dirs(qdir):
        decision = _load(round_dir / "decision.json")
        if "answer" in decision:
            break
        results = _trace_results_for_round(round_dir)
        history.append({"decision": decision, "results": results})
    return history


def independent_review_bundle(
    *,
    question: str,
    answer: str,
    history: list[dict[str, Any]],
    allowance_verdicts: list[dict[str, Any]] | None = None,
    transport: str,
) -> dict[str, Any]:
    return {
        "transport": transport,
        "transport_certified": False,
        "question": question,
        "answer": answer,
        "issued_passages": format_issued_passages_for_review(history),
        "allowance_verdicts": allowance_verdicts or [],
        "note": "Scoring is manual; see docs/acceptance/frames-closed-bench-requirements.md",
    }


def mock_context_allowance(*, ok: bool = True, offered: str = "", expected: str = "") -> AllowanceVerdict:
    """Test double for allowance gates without a saved trace."""
    from .context_allowance import allowance_against_expected, sha256_utf8

    if ok:
        body = offered or expected or "mock"
        digest = sha256_utf8(body)
        return AllowanceVerdict(True, digest, digest, None)
    return allowance_against_expected(offered or "x", expected or "y")
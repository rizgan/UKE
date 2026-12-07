"""Open vs closed research mode for ``uke_reader``.

Closed research does not use Pi/Cursor SDK transport (not certified). Any closed
run must fail before ``Popen``, toolchain probes, attempt registration, or spend.
"""

from __future__ import annotations

import os
import sys
from typing import NoReturn

_CLOSED_TRUTHY = frozenset({"1", "true", "yes", "on"})
_CLOSED_FALSY = frozenset({"0", "false", "no", "off"})
_CLOSED_ALLOWED = _CLOSED_TRUTHY | _CLOSED_FALSY

_cli_research_mode: str | None = None

PI_CURSOR_CLOSED_REJECTION = "pi_cursor_transport_unavailable_in_closed_research"

SUSPENDED_LIVE_BENCH_MESSAGE = (
    "Suspended closed-bench entrypoint: live Pi spend and filesystem capture are "
    "disabled. Use offline replay tests and manual corpus-based scoring."
)


class InvalidClosedBenchEnv(ValueError):
    """``UKE_CLOSED_BENCH`` was set to a value this build does not accept."""


class ClosedResearchRejected(RuntimeError):
    """Closed mode refused before any Pi subprocess or metering side effects."""

    def __init__(self, reasons: list[str]):
        self.reasons = list(reasons)
        super().__init__("; ".join(reasons))


def bind_cli_research_mode(mode: str | None) -> None:
    global _cli_research_mode
    if mode is None:
        _cli_research_mode = None
        return
    normalized = mode.strip().lower()
    if normalized not in ("open", "closed"):
        raise ValueError(f"unsupported --research-mode {mode!r}")
    _cli_research_mode = normalized


def assert_uke_closed_bench_env_valid() -> None:
    raw = os.environ.get("UKE_CLOSED_BENCH")
    if raw is None:
        return
    if raw.strip().lower() not in _CLOSED_ALLOWED:
        raise InvalidClosedBenchEnv(
            f"UKE_CLOSED_BENCH={raw!r} is invalid; use 0/1, true/false, yes/no, or on/off"
        )


def closed_bench_enabled() -> bool:
    """True when legacy env or CLI requests closed research (env is not weakened)."""
    assert_uke_closed_bench_env_valid()
    env_raw = os.environ.get("UKE_CLOSED_BENCH", "0").strip().lower()
    if env_raw in _CLOSED_TRUTHY:
        return True
    return _cli_research_mode == "closed"


def research_mode() -> str:
    return "closed" if closed_bench_enabled() else "open"


def model_requests_open_provider_fallback(model: str) -> bool:
    if not isinstance(model, str):
        return True
    text = model.strip()
    if not text:
        return True
    if text.lower() == "auto":
        return True
    if "/" in text:
        _provider, _, model_id = text.partition("/")
        if model_id.strip().lower() == "auto":
            return True
    return False


def closed_pi_spawn_reasons(*, model: str) -> list[str]:
    if not closed_bench_enabled():
        return []
    reasons = [PI_CURSOR_CLOSED_REJECTION]
    if model_requests_open_provider_fallback(model):
        reasons.append("open_model_fallback:auto_routing_disallowed")
    return reasons


def assert_closed_research_allows_pi_spawn(*, model: str) -> None:
    reasons = closed_pi_spawn_reasons(model=model)
    if reasons:
        raise ClosedResearchRejected(reasons)


def refuse_closed_research_cli() -> NoReturn:
    reasons = closed_pi_spawn_reasons(model="cursor/composer-2.5")
    msg = reasons[0] if reasons else PI_CURSOR_CLOSED_REJECTION
    raise SystemExit(f"Closed research mode: {msg}")


def halt_suspended_live_bench_entrypoint(_script: str | os.PathLike[str] | None = None) -> NoReturn:
    del _script
    print(SUSPENDED_LIVE_BENCH_MESSAGE, file=sys.stderr)
    raise SystemExit(2)
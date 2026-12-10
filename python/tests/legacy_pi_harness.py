"""Historical Pi journal test harness. Never used by a production transport."""

import argparse
from contextlib import nullcontext
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import tempfile
import threading
import uuid
from typing import Any

from uke_reader import SYSTEM, decode_decision, research
from uke_reader.metering import (
    UsageIncompleteError,
    finalize_attempt_receipt,
    mark_attempt_terminal,
    preregister_attempt,
    reserve_attempt_dir,
    stamp_attempt_input_digests,
)
from uke_reader.research_gate import (
    ClosedResearchRejected,
    assert_closed_research_allows_pi_spawn,
    assert_uke_closed_bench_env_valid,
    bind_cli_research_mode,
    closed_bench_enabled,
    refuse_closed_research_cli,
)
from uke_reader.runtime_events import RuntimeEventScanner


def open_pi_invoke_argv(model: str) -> list[str]:
    """Pi CLI tail shared by the live runner (SYSTEM passed once via --system-prompt)."""
    return [
        "--model",
        model,
        "--approve",
        "--no-context-files",
        "--no-session",
        "--no-skills",
        "--no-mcp",
        "--no-tools",
        "--thinking",
        "off",
        "--mode",
        "json",
        "--system-prompt",
        SYSTEM,
        "-p",
    ]


def open_pi_invoke_record(model: str) -> dict[str, Any]:
    """Serializable invoke params for attempt journals (no secrets)."""
    return {
        "transport": "pi_open",
        "model": model,
        "argv_tail": open_pi_invoke_argv(model),
        "system_source": "uke_reader.SYSTEM",
        "stdin_includes_system": True,
        "external_system_prompt": True,
    }


def _close_pipe(pipe) -> None:
    if pipe is None:
        return
    try:
        pipe.close()
    except OSError:
        pass


def _kill_reap(proc: subprocess.Popen[bytes]) -> int | None:
    try:
        if proc.poll() is None:
            proc.kill()
        return proc.wait()
    except OSError:
        return proc.poll()


PI_ISOLATED_SETTINGS = {
    "retry": {"enabled": False, "provider": {"maxRetries": 0}},
    "compaction": {"enabled": False},
}

def _write_isolated_pi_settings(work: Path) -> Path:
    """Project settings under the fresh Pi cwd; disable retry and Pi compaction."""
    settings_dir = work / ".pi"
    settings_dir.mkdir(parents=True, exist_ok=True)
    settings_path = settings_dir / "settings.json"
    settings_path.write_text(json.dumps(PI_ISOLATED_SETTINGS, indent=2) + "\n", encoding="utf-8")
    return settings_path


def _persist_stdout(budget, stdout_capture: bytearray, *, required: bool = False) -> None:
    try:
        budget.stdout_path.write_bytes(bytes(stdout_capture))
    except OSError:
        if required:
            raise


def _fail_post_spawn(
    budget,
    *,
    outcome: str,
    message: str,
    stdout_capture: bytearray,
    proc: subprocess.Popen[bytes] | None = None,
    scanned: dict | None = None,
) -> None:
    if proc is not None:
        _kill_reap(proc)
        _close_pipe(proc.stdout)
    _persist_stdout(budget, stdout_capture, required=False)
    finalize_attempt_receipt(budget, outcome=outcome, require_receipt=False, scanned=scanned)
    raise UsageIncompleteError(message, retryable=False)


def pi_turn(
    binary,
    model,
    prompt,
    can_answer,
    final,
    *,
    attempt_dir: Path,
    step=0,
    try_index=0,
    pi_launcher: list[str] | None = None,
    work_dir: Path | None = None,
):
    try:
        assert_closed_research_allows_pi_spawn(model=model)
    except ClosedResearchRejected as exc:
        raise UsageIncompleteError(
            f"Closed research rejected before Pi spawn ({'; '.join(exc.reasons)})",
            retryable=False,
        ) from exc
    args = (pi_launcher if pi_launcher is not None else [binary]) + open_pi_invoke_argv(model)
    attempt_dir.mkdir(parents=True, exist_ok=True)
    budget = preregister_attempt(
        attempt_dir,
        model=model,
        step=step,
        final=final,
        extra={"try_index": try_index},
    )
    budget.input_path.write_bytes(prompt.encode("utf-8"))
    budget.system_path.write_bytes(SYSTEM.encode("utf-8"))
    stamp_attempt_input_digests(budget, pi_invoke=open_pi_invoke_record(model))
    stdout_capture = bytearray()
    outcome = "invalid_response"
    exit_code: int | None = None
    proc: subprocess.Popen[bytes] | None = None
    stream_scanner = RuntimeEventScanner(requested_model=model)
    try:
        with budget.events_path.open("wb") as events_fp, budget.stderr_path.open("wb") as stderr_fp:
            with (tempfile.TemporaryDirectory() if work_dir is None else nullcontext(work_dir)) as work:
                work_path = Path(work)
                _write_isolated_pi_settings(work_path)
                spawn_args = args
                with tempfile.TemporaryFile() as inp:
                    inp.write(prompt.encode("utf-8"))
                    inp.seek(0)
                    try:
                        proc = subprocess.Popen(
                            spawn_args,
                            env=os.environ.copy(),
                            cwd=work_path,
                            stdin=inp,
                            stdout=subprocess.PIPE,
                            stderr=stderr_fp,
                        )
                    except OSError as exc:
                        mark_attempt_terminal(
                            budget,
                            outcome="launch_failed",
                            status="failed",
                            extra={"launch_error": str(exc)},
                        )
                        raise UsageIncompleteError(
                            f"Pi launch failed at {attempt_dir}: {exc}",
                            retryable=True,
                        ) from exc
                    deadline = threading.Timer(240, proc.kill)
                    deadline.start()
                    try:
                        assert proc.stdout is not None
                        try:
                            for line in proc.stdout:
                                stdout_capture.extend(line)
                                events_fp.write(line)
                                events_fp.flush()
                                stream_scanner.feed_bytes(line)
                        except OSError as exc:
                            deadline.cancel()
                            _fail_post_spawn(
                                budget,
                                outcome="process_io_error",
                                message=f"Pi stream I/O failed at {attempt_dir}: {exc}",
                                stdout_capture=stdout_capture,
                                proc=proc,
                                scanned=stream_scanner.finalize(),
                            )
                    finally:
                        deadline.cancel()
                    try:
                        exit_code = proc.wait(timeout=5)
                    except subprocess.TimeoutExpired:
                        _fail_post_spawn(
                            budget,
                            outcome="timeout",
                            message=f"Pi wait timed out at {attempt_dir}",
                            stdout_capture=stdout_capture,
                            proc=proc,
                            scanned=stream_scanner.finalize(),
                        )
                    except OSError as exc:
                        _fail_post_spawn(
                            budget,
                            outcome="process_io_error",
                            message=f"Pi wait failed at {attempt_dir}: {exc}",
                            stdout_capture=stdout_capture,
                            proc=proc,
                            scanned=stream_scanner.finalize(),
                        )
                    finally:
                        _close_pipe(proc.stdout)
                    if exit_code != 0:
                        outcome = "process_error"
    except UsageIncompleteError:
        raise
    try:
        _persist_stdout(budget, stdout_capture, required=True)
    except OSError as exc:
        scanned = stream_scanner.finalize()
        _fail_post_spawn(
            budget,
            outcome="process_io_error",
            message=f"Pi stdout artifact write failed at {attempt_dir}: {exc}",
            stdout_capture=stdout_capture,
            scanned=scanned,
        )

    scanned = stream_scanner.finalize()
    if exit_code not in (None, 0):
        finalize_attempt_receipt(budget, outcome=outcome, require_receipt=False, scanned=scanned)
        raise UsageIncompleteError(
            f"Pi exited {exit_code} at {attempt_dir}",
            retryable=False,
        )

    if not scanned.get("assistant_decision_ok"):
        reason = scanned.get("assistant_decision_reason") or "invalid_assistant_turn"
        outcome = "invalid_response"
        finalize_attempt_receipt(budget, outcome=outcome, require_receipt=False, scanned=scanned)
        raise UsageIncompleteError(
            f"Pi assistant turn rejected at {attempt_dir} ({reason})",
            retryable=False,
        )

    authoritative = scanned.get("assistant_decision_text") or ""
    decision = decode_decision(authoritative, can_answer, final)
    if decision:
        outcome = "success"
        finalize_attempt_receipt(budget, outcome=outcome, scanned=scanned)
        return decision
    try:
        finalize_attempt_receipt(budget, outcome=outcome, scanned=scanned)
    except UsageIncompleteError as exc:
        raise UsageIncompleteError(
            f"Pi did not return a valid decision at {attempt_dir} ({outcome})",
            retryable=False,
        ) from exc
    raise UsageIncompleteError(
        f"Pi did not return a valid decision at {attempt_dir} ({outcome})",
        retryable=False,
    )



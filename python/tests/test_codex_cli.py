"""Offline Codex CLI infer tests (mock subprocess, no live model)."""

from __future__ import annotations

import json
import os
import unittest
from pathlib import Path
from tempfile import TemporaryDirectory
from unittest.mock import patch

from uke_reader.codex_cli import (
    _build_exec_argv,
    codex_turn,
    make_codex_infer,
)


def _decision(**fields) -> str:
    return json.dumps({**fields})


def _usage(
    *,
    input_tokens: int = 100,
    output_tokens: int = 20,
    cached: int = 40,
    cache_write: int = 10,
    include_cache_write: bool = True,
) -> dict:
    usage = {
        "input_tokens": input_tokens,
        "cached_input_tokens": cached,
        "output_tokens": output_tokens,
        "total_tokens": input_tokens + output_tokens,
        "reasoning_output_tokens": 0,
    }
    if include_cache_write:
        usage["cache_write_input_tokens"] = cache_write
    return usage


def _jsonl(*events: dict) -> bytes:
    return ("".join(json.dumps(event, separators=(",", ":")) + "\n" for event in events)).encode("utf-8")


def _ok_stdout(model: str, *, content: str, usage: dict | None = None) -> bytes:
    usage = usage or _usage()
    return _jsonl(
        {"type": "thread.started", "thread_id": "thread-test"},
        {"type": "turn.started", "thread_settings": {"model": model}},
        {
            "type": "item.completed",
            "item": {"type": "agent_message", "content": [{"type": "text", "text": content}]},
        },
        {"type": "turn.completed", "usage": usage},
    )


class CodexCliTests(unittest.TestCase):
    @patch("uke_reader.codex_cli._run_codex_exec")
    def test_subscription_cli_0172_receipt_without_total_or_model(self, mock_exec):
        events = _jsonl(
            {"type": "thread.started", "thread_id": "test-thread"},
            {"type": "turn.started"},
            {"type": "item.completed", "item": {"id": "item_0", "type": "agent_message",
                                                "text": '{"search":["lookup"]}'}},
            {"type": "turn.completed", "usage": {"input_tokens": 12616, "cached_input_tokens": 7424,
                                                 "cache_write_input_tokens": 0, "output_tokens": 67,
                                                 "reasoning_output_tokens": 0}},
        )
        self.assertIn("search", self._turn(mock_exec, events, model="gpt-6-luna"))
        attempt = json.loads((self._adir() / "attempt.json").read_bytes())
        self.assertEqual(attempt["billing_receipt"]["totalTokens"], 12683)
        self.assertEqual(attempt["billing_receipt"]["inputTokens"], 5192)
        self.assertEqual(attempt["model_identity_status"], "requested_only")
        self.assertEqual(attempt["billing_spend_status"], "unknown")

    def setUp(self) -> None:
        self._td = TemporaryDirectory()
        self.attempt_root = Path(self._td.name)
        self.addCleanup(self._td.cleanup)
        self.env = patch.dict(os.environ, {"UKE_CLOSED_BENCH": "0"})
        self.env.start()
        self.addCleanup(self.env.stop)
        self.login = patch("uke_reader.codex_cli._codex_login_status", return_value="Logged in using ChatGPT")
        self.login.start()
        self.addCleanup(self.login.stop)

    def _adir(self, step: str | int = 0) -> Path:
        return next((self.attempt_root / str(step)).iterdir())

    def _turn(self, mock_exec, stdout: bytes, *, exit_code: int = 0, model: str = "gpt-5.3-codex", **kwargs):
        from uke_reader import SYSTEM

        mock_exec.return_value = (exit_code, stdout, b"")
        defaults = dict(
            model=model,
            attempt_root=self.attempt_root,
            step=0,
            prompt=SYSTEM + "\nQUESTION",
            can_answer=False,
            final=False,
        )
        defaults.update(kwargs)
        return codex_turn(**defaults)

    @patch("uke_reader.codex_cli._run_codex_exec")
    def test_happy_path_artifacts_and_factory(self, mock_exec) -> None:
        model = "gpt-5.3-codex"
        content = _decision(search=["term"], read=[])
        self._turn(mock_exec, _ok_stdout(model, content=content))
        adir = self._adir()
        self.assertEqual(mock_exec.call_count, 1)
        argv, stdin_bytes = mock_exec.call_args[0]
        self.assertEqual(stdin_bytes, b"QUESTION")
        self.assertEqual(
            (adir / "codex_exec_prompt.sha256").read_text(encoding="ascii"),
            __import__("hashlib").sha256(stdin_bytes).hexdigest(),
        )
        invoke = json.loads((adir / "codex_exec_public.json").read_text(encoding="utf-8"))
        self.assertEqual(invoke["argv"], argv)
        self.assertTrue((self.attempt_root / "codex_cwd").is_dir())
        receipt = json.loads((adir / "codex_usage_receipt.json").read_text(encoding="utf-8"))
        self.assertEqual(receipt["cacheReadTokens"], 40)
        self.assertEqual(receipt["cacheWriteTokens"], 10)
        self.assertEqual(receipt["inputTokens"], 50)
        self.assertEqual(receipt["billing_spend_status"], "unknown")
        self.assertEqual(receipt["accounting_note"], "usage_metering_not_billing")
        attempt = json.loads((adir / "attempt.json").read_text(encoding="utf-8"))
        self.assertTrue(attempt["accounting_complete"])
        self.assertEqual(attempt["model_identity_status"], "confirmed")

        infer = make_codex_infer(model, self.attempt_root)
        mock_exec.return_value = (0, _ok_stdout(model, content=_decision(search=["x"])), b"")
        self.assertIn("search", infer(1, "ignored prompt wiring uses args", False, False))

    def test_build_exec_argv_minimal_flags(self) -> None:
        argv = _build_exec_argv(model="gpt-5.3-codex", empty_cwd=Path("C:/tmp/empty"))
        joined = " ".join(argv)
        self.assertIn("--json", argv)
        self.assertIn("--ephemeral", argv)
        self.assertIn("--ignore-user-config", argv)
        self.assertIn("--skip-git-repo-check", argv)
        self.assertIn("read-only", argv)
        self.assertIn("forced_login_method=chatgpt", joined)
        self.assertEqual(argv[-1], "-")

    @patch("uke_reader.codex_cli._run_codex_exec")
    def test_cache_write_unknown_blocks_accounting(self, mock_exec) -> None:
        model = "gpt-5.3-codex"
        usage = _usage(include_cache_write=False)
        stdout = _ok_stdout(model, content=_decision(search=["a"]), usage=usage)
        with self.assertRaises(RuntimeError) as ctx:
            self._turn(mock_exec, stdout, model=model)
        self.assertIn("cache_write_unknown", str(ctx.exception))
        attempt = json.loads((self._adir() / "attempt.json").read_text(encoding="utf-8"))
        self.assertFalse(attempt["accounting_complete"])
        receipt = json.loads((self._adir() / "codex_usage_receipt.json").read_text(encoding="utf-8"))
        self.assertEqual(receipt["cache_write_status"], "unknown")
        self.assertIsNone(receipt["cacheWriteTokens"])

    @patch("uke_reader.codex_cli._run_codex_exec")
    def test_tool_action_rejected(self, mock_exec) -> None:
        model = "gpt-5.3-codex"
        stdout = _jsonl(
            {"type": "turn.started", "thread_settings": {"model": model}},
            {
                "type": "item.completed",
                "item": {"type": "command_execution", "command": ["echo", "hi"]},
            },
            {"type": "turn.completed", "usage": _usage()},
        )
        with self.assertRaises(RuntimeError) as ctx:
            self._turn(mock_exec, stdout, model=model)
        self.assertIn("tool_or_action_observed", str(ctx.exception))
        self.assertTrue((self._adir() / "codex_stdout.jsonl").is_file())

    @patch("uke_reader.codex_cli._run_codex_exec")
    def test_multiple_turn_completed_rejected(self, mock_exec) -> None:
        model = "gpt-5.3-codex"
        stdout = _ok_stdout(model, content=_decision(search=["a"]))
        stdout += _jsonl({"type": "turn.completed", "usage": _usage(input_tokens=11, output_tokens=2)})
        with self.assertRaises(RuntimeError) as ctx:
            self._turn(mock_exec, stdout, model=model)
        self.assertIn("turn_completed_not_one", str(ctx.exception))

    @patch("uke_reader.codex_cli._run_codex_exec")
    def test_model_identity_unknown(self, mock_exec) -> None:
        model = "gpt-5.3-codex"
        stdout = _jsonl(
            {"type": "turn.started"},
            {
                "type": "item.completed",
                "item": {"type": "agent_message", "content": [{"type": "text", "text": _decision(search=["z"])}]},
            },
            {"type": "turn.completed", "usage": _usage()},
        )
        self.assertIn("search", self._turn(mock_exec, stdout, model=model))
        attempt = json.loads((self._adir() / "attempt.json").read_bytes())
        self.assertEqual(attempt["model_identity_status"], "requested_only")
        self.assertIsNone(attempt["actual_model"])

    @patch("uke_reader.codex_cli._run_codex_exec")
    def test_invalid_json_stdout_rejected(self, mock_exec) -> None:
        with self.assertRaises(RuntimeError) as ctx:
            mock_exec.return_value = (0, b"not-json\n", b"")
            codex_turn(
                model="gpt-5.3-codex",
                attempt_root=self.attempt_root,
                step=0,
                prompt="x",
                can_answer=False,
                final=False,
            )
        self.assertIn("stdout_invalid_json", str(ctx.exception))

    @patch("uke_reader.codex_cli._run_codex_exec")
    def test_single_exec_no_retry(self, mock_exec) -> None:
        mock_exec.side_effect = TimeoutError("timed out")
        with self.assertRaises(RuntimeError):
            codex_turn(
                model="gpt-5.3-codex",
                attempt_root=self.attempt_root,
                step=0,
                prompt="x",
                can_answer=False,
                final=False,
                timeout=0.01,
            )
        self.assertEqual(mock_exec.call_count, 1)

    @patch("uke_reader.codex_cli._run_codex_exec")
    def test_closed_gate_before_exec(self, mock_exec) -> None:
        os.environ["UKE_CLOSED_BENCH"] = "1"
        with self.assertRaises(RuntimeError) as ctx:
            codex_turn(
                model="gpt-5.3-codex",
                attempt_root=self.attempt_root,
                step=0,
                prompt="p",
                can_answer=False,
                final=False,
            )
        self.assertIn("closed_research", str(ctx.exception))
        mock_exec.assert_not_called()


if __name__ == "__main__":
    unittest.main()

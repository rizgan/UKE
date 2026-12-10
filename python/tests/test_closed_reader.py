import os
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

from tests.legacy_pi_harness import pi_turn
from uke_reader.metering import UsageIncompleteError
from uke_reader.research_gate import (
    ClosedResearchRejected,
    InvalidClosedBenchEnv,
    assert_closed_research_allows_pi_spawn,
    assert_uke_closed_bench_env_valid,
    bind_cli_research_mode,
    closed_bench_enabled,
    model_requests_open_provider_fallback,
    PI_CURSOR_CLOSED_REJECTION,
)


class ResearchGateEnvTests(unittest.TestCase):
    def setUp(self):
        self._saved_cli = os.environ.get("UKE_CLOSED_BENCH")
        bind_cli_research_mode(None)

    def tearDown(self):
        if self._saved_cli is None:
            os.environ.pop("UKE_CLOSED_BENCH", None)
        else:
            os.environ["UKE_CLOSED_BENCH"] = self._saved_cli
        bind_cli_research_mode(None)

    def test_invalid_closed_bench_env_rejected(self):
        os.environ["UKE_CLOSED_BENCH"] = "maybe"
        with self.assertRaises(InvalidClosedBenchEnv):
            assert_uke_closed_bench_env_valid()

    def test_empty_or_whitespace_closed_bench_env_rejected(self):
        for bad in ("", "   ", "\t"):
            with self.subTest(bad=repr(bad)):
                os.environ["UKE_CLOSED_BENCH"] = bad
                with self.assertRaises(InvalidClosedBenchEnv):
                    assert_uke_closed_bench_env_valid()

    def test_unset_closed_bench_env_accepted(self):
        os.environ.pop("UKE_CLOSED_BENCH", None)
        assert_uke_closed_bench_env_valid()

    def test_legacy_closed_bench_still_enables_closed(self):
        os.environ["UKE_CLOSED_BENCH"] = "1"
        bind_cli_research_mode("open")
        self.assertTrue(closed_bench_enabled())

    def test_cli_closed_without_env(self):
        os.environ.pop("UKE_CLOSED_BENCH", None)
        bind_cli_research_mode("closed")
        self.assertTrue(closed_bench_enabled())

    def test_open_cli_and_env_zero(self):
        os.environ["UKE_CLOSED_BENCH"] = "0"
        bind_cli_research_mode("open")
        self.assertFalse(closed_bench_enabled())


class ResearchGatePiTests(unittest.TestCase):
    def setUp(self):
        self._saved = os.environ.get("UKE_CLOSED_BENCH")
        os.environ["UKE_CLOSED_BENCH"] = "1"
        bind_cli_research_mode(None)

    def tearDown(self):
        if self._saved is None:
            os.environ.pop("UKE_CLOSED_BENCH", None)
        else:
            os.environ["UKE_CLOSED_BENCH"] = self._saved
        bind_cli_research_mode(None)

    def test_auto_model_flagged_when_closed(self):
        self.assertTrue(model_requests_open_provider_fallback("cursor/auto"))

    def test_guard_rejects_before_spawn_even_with_fake_launcher(self):
        with self.assertRaises(ClosedResearchRejected) as ctx:
            assert_closed_research_allows_pi_spawn(model="cursor/composer-2.5")
        self.assertIn(PI_CURSOR_CLOSED_REJECTION, ctx.exception.reasons)

    @patch("tests.legacy_pi_harness.subprocess.Popen")
    def test_pi_turn_never_spawns_when_closed(self, popen_mock):
        with tempfile.TemporaryDirectory() as td:
            attempt = Path(td) / "0"
            with self.assertRaises(UsageIncompleteError):
                pi_turn(
                    "pi",
                    "cursor/composer-2.5",
                    "prompt",
                    False,
                    False,
                    attempt_dir=attempt,
                    pi_launcher=[sys.executable, "-c", "print('should not run')"],
                )
            popen_mock.assert_not_called()
            self.assertFalse(attempt.exists())

    @patch("tests.legacy_pi_harness.subprocess.Popen")
    def test_pi_turn_open_mode_reaches_popen(self, popen_mock):
        os.environ.pop("UKE_CLOSED_BENCH", None)
        bind_cli_research_mode("open")
        popen_mock.side_effect = OSError(2, "mock pi launcher missing")
        with tempfile.TemporaryDirectory() as td:
            attempt = Path(td) / "0"
            with self.assertRaises(UsageIncompleteError) as ctx:
                pi_turn("pi", "cursor/composer-2.5", "prompt", False, False, attempt_dir=attempt)
        popen_mock.assert_called_once()
        self.assertIn("Pi launch failed", str(ctx.exception))
        self.assertTrue(ctx.exception.retryable)


class ResearchGateCliTests(unittest.TestCase):
    def test_cli_closed_exits_before_uke_lookup(self):
        env = {**os.environ, "UKE_CLOSED_BENCH": "0"}
        repo = Path(__file__).resolve().parents[2]
        proc = subprocess.run(
            [
                sys.executable,
                "-m",
                "uke_reader",
                "question?",
                "--research-mode",
                "closed",
                "--database",
                "x",
                "--data-dir",
                str(repo / "python"),
            ],
            cwd=repo / "python",
            env=env,
            capture_output=True,
            text=True,
        )
        self.assertNotEqual(proc.returncode, 0)
        self.assertIn("verified effective context", proc.stderr + proc.stdout)


if __name__ == "__main__":
    unittest.main()
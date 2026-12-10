import json
import os
import stat
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

from tests.legacy_pi_harness import pi_turn
from uke_reader.metering import UsageIncompleteError, _normalize_receipt


USAGE_V1_RAW_HELPER = r'''
def usage_v1_start(session_id="01a2478d-3496-75ab-97bb-57ea757d94f3", turn_id="6daca28a-e76f-4643-b99e-76f34d0b9a4d", anchor_id="anchor-1"):
    return {
        "type": "entry_appended",
        "entry": {
            "type": "custom",
            "customType": "pi-cursor-sdk:usage-v1",
            "data": {
                "kind": "start",
                "version": 1,
                "turnId": turn_id,
                "origin": {"sessionId": session_id, "anchorId": anchor_id},
                "data": {"model": {"id": "auto", "provider": "cursor"}, "purpose": "normal"},
            },
        },
    }

def usage_v1_raw(corrected, session_id="01a2478d-3496-75ab-97bb-57ea757d94f3", turn_id="6daca28a-e76f-4643-b99e-76f34d0b9a4d", anchor_id="anchor-1"):
    return {
        "type": "entry_appended",
        "entry": {
            "type": "custom",
            "customType": "pi-cursor-sdk:usage-v1",
            "data": {
                "kind": "raw",
                "corrected": corrected,
                "version": 1,
                "turnId": turn_id,
                "origin": {"sessionId": session_id, "anchorId": anchor_id},
            },
        },
    }
'''

FAKE_PI = (
    USAGE_V1_RAW_HELPER
    + r'''
import json, os, sys
from pathlib import Path

probe = os.environ.get("FAKE_PI_SETTINGS_PROBE")
if probe:
    try:
        settings = Path(".pi") / "settings.json"
        Path(probe).write_text(settings.read_text(encoding="utf-8") if settings.is_file() else "", encoding="utf-8")
    except OSError:
        pass

def _calls():
    state = os.environ.get("FAKE_PI_STATE")
    if state:
        p = Path(state)
        n = int(p.read_text(encoding="utf-8")) + 1 if p.is_file() else 1
        p.write_text(str(n), encoding="utf-8")
        return n
    return int(os.environ.get("FAKE_PI_CALLS", "0")) + 1

calls = _calls()
mode = os.environ.get("FAKE_PI_MODE", "success_late_raw")
script = {
    "success_late_raw": [
        {"type": "session", "version": 3, "id": "01a2478d-3496-75ab-97bb-57ea757d94f3"},
        {"type": "message_start", "message": {"role": "assistant", "content": []}},
        {"type": "message_end", "message": {"role": "assistant", "content": [{"type": "text", "text": '{"search":["t"]}'}], "provider": "cursor", "model": "auto", "stopReason": "stop"}},
        usage_v1_start(),
        usage_v1_raw({"totalTokens": 42, "inputTokens": 30, "outputTokens": 12, "cacheReadTokens": 0, "cacheWriteTokens": 0}),
    ],
    "no_receipt": [
        {"type": "message_update", "assistantMessageEvent": {"type": "text_delta", "delta": "not json"}},
        {"type": "message_end", "message": {"role": "assistant", "content": [{"type": "text", "text": "not json"}], "usage": {"totalTokens": 0, "input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0}, "stopReason": "error", "errorMessage": "bad"}},
    ],
    "absent_usage_message_end": [
        {"type": "message_end", "message": {"role": "assistant", "content": [{"type": "text", "text": '{"search":["x"]}'}], "stopReason": "stop", "provider": "cursor", "model": "auto"}},
    ],
    "decision_no_receipt": [
        {"type": "message_update", "assistantMessageEvent": {"type": "text_delta", "delta": '{"search":["orphan"]}'}},
        {"type": "message_end", "message": {"role": "assistant", "content": [{"type": "text", "text": '{"search":["orphan"]}'}], "stopReason": "stop", "provider": "cursor", "model": "auto"}},
    ],
    "process_error_newer_message_end": [
        {"type": "message_update", "assistantMessageEvent": {"type": "text_delta", "delta": '{"search":["old"]}'}},
        {"type": "message_end", "message": {"role": "assistant", "content": [{"type": "text", "text": '{"search":["new"]}'}], "usage": {"totalTokens": 0, "input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0}, "stopReason": "error", "errorMessage": "bad"}},
    ],
    "error_payload_with_valid_json": [
        {"type": "message_end", "message": {"role": "assistant", "content": [{"type": "text", "text": '{"search":["x"]}'}], "stopReason": "error", "errorMessage": "provider"}},
        usage_v1_start(),
        usage_v1_raw({"totalTokens": 9, "inputTokens": 5, "outputTokens": 4, "cacheReadTokens": 0, "cacheWriteTokens": 0}),
    ],
    "two_assistant_turns": [
        {"type": "message_end", "message": {"role": "assistant", "content": [{"type": "text", "text": '{"search":["a"]}'}], "usage": {"totalTokens": 5, "input": 3, "output": 2, "cacheRead": 0, "cacheWrite": 0}, "stopReason": "stop"}},
        {"type": "message_end", "message": {"role": "assistant", "content": [{"type": "text", "text": '{"search":["b"]}'}]}},
    ],
    "error_placeholder_and_raw_exit1": [
        {"type": "message_end", "message": {"role": "assistant", "content": [{"type": "text", "text": "nope"}], "usage": {"totalTokens": 0, "input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0}, "stopReason": "error", "errorMessage": "bad"}},
        usage_v1_start(),
        usage_v1_raw({"totalTokens": 9, "inputTokens": 5, "outputTokens": 4, "cacheReadTokens": 0, "cacheWriteTokens": 0}),
    ],
    "zero_error_exit1": [
        {"type": "message_end", "message": {"role": "assistant", "content": [{"type": "text", "text": "nope"}], "usage": {"totalTokens": 0, "input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0}, "stopReason": "error", "errorMessage": "bad"}},
    ],
}[mode]
exit_code = int(os.environ.get("FAKE_PI_EXIT", "0"))
for event in script:
    sys.stdout.write(json.dumps(event) + "\n")
    sys.stdout.flush()
sys.exit(exit_code)
'''
)


class PiTurnMeteringTests(unittest.TestCase):
    def _fake_pi(self, tmp: Path) -> str:
        script = tmp / "fake_pi.py"
        script.write_text(FAKE_PI, encoding="utf-8")
        if os.name == "nt":
            wrapper = tmp / "pi.cmd"
            wrapper.write_text(f'@"{sys.executable}" "{script}" %*\n', encoding="utf-8")
            return str(wrapper)
        script.chmod(script.stat().st_mode | stat.S_IEXEC)
        return str(script)

    def test_normalize_receipt_rejects_bool_str_fraction(self):
        self.assertIsNone(
            _normalize_receipt(
                {
                    "totalTokens": True,
                    "inputTokens": True,
                    "outputTokens": 0,
                    "cacheReadTokens": 0,
                    "cacheWriteTokens": 0,
                }
            )
        )
        self.assertIsNone(
            _normalize_receipt(
                {
                    "totalTokens": "5",
                    "inputTokens": "3",
                    "outputTokens": "2",
                    "cacheReadTokens": "0",
                    "cacheWriteTokens": "0",
                }
            )
        )
        self.assertIsNone(
            _normalize_receipt(
                {
                    "totalTokens": 100,
                    "inputTokens": -4,
                    "outputTokens": 2,
                    "cacheReadTokens": 0,
                    "cacheWriteTokens": 0,
                }
            )
        )

    def test_late_raw_receipt_after_valid_decision(self):
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            os.environ["FAKE_PI_MODE"] = "success_late_raw"
            os.environ.pop("FAKE_PI_STATE", None)
            os.environ["FAKE_PI_EXIT"] = "0"
            probe = root / "settings_probe.json"
            os.environ["FAKE_PI_SETTINGS_PROBE"] = str(probe)
            self._fake_pi(root)
            attempt = root / "0" / "try0"
            attempt.mkdir(parents=True)
            decision = pi_turn(
                "pi",
                "cursor/auto",
                "Research question: q\nHistory\n",
                False,
                False,
                attempt_dir=attempt,
                pi_launcher=[sys.executable, str(root / "fake_pi.py")],
            )
            self.assertIn("search", decision)
            receipt = json.loads((attempt / "attempt.json").read_text(encoding="utf-8"))
            self.assertEqual(receipt["status"], "completed")
            self.assertEqual(receipt["billing_receipt"]["totalTokens"], 42)
            self.assertTrue(receipt.get("accounting_complete"))
            self.assertEqual(len(receipt.get("input_sha256") or ""), 64)
            self.assertEqual(len(receipt.get("system_sha256") or ""), 64)
            self.assertEqual(receipt.get("pi_invoke", {}).get("transport"), "pi_open")
            self.assertEqual(receipt.get("billing_spend_status"), "confirmed")
            settings = json.loads(probe.read_text(encoding="utf-8"))
            self.assertFalse(settings["retry"]["enabled"])
            self.assertEqual(settings["retry"]["provider"]["maxRetries"], 0)
            self.assertFalse(settings["compaction"]["enabled"])
            os.environ.pop("FAKE_PI_SETTINGS_PROBE", None)

    def test_no_receipt_blocks_and_raises(self):
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            os.environ["FAKE_PI_MODE"] = "no_receipt"
            os.environ["FAKE_PI_EXIT"] = "0"
            self._fake_pi(root)
            attempt = root / "0" / "try0"
            attempt.mkdir(parents=True)
            with self.assertRaises(UsageIncompleteError) as ctx:
                pi_turn(
                    "pi",
                    "cursor/auto",
                    "prompt",
                    False,
                    False,
                    attempt_dir=attempt,
                    pi_launcher=[sys.executable, str(root / "fake_pi.py")],
                )
            self.assertFalse(ctx.exception.retryable)
            doc = json.loads((attempt / "attempt.json").read_text(encoding="utf-8"))
            self.assertIn(doc["status"], {"blocked_no_receipt", "blocked_ambiguous"})

    def test_error_payload_with_valid_json_rejected(self):
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            os.environ["FAKE_PI_MODE"] = "error_payload_with_valid_json"
            os.environ["FAKE_PI_EXIT"] = "0"
            self._fake_pi(root)
            attempt = root / "0" / "try0"
            attempt.mkdir(parents=True)
            with self.assertRaises(UsageIncompleteError) as ctx:
                pi_turn(
                    "pi",
                    "cursor/auto",
                    "prompt",
                    False,
                    False,
                    attempt_dir=attempt,
                    pi_launcher=[sys.executable, str(root / "fake_pi.py")],
                )
            self.assertFalse(ctx.exception.retryable)
            self.assertIn("assistant_error_payload", str(ctx.exception))

    def test_two_assistant_turns_rejected(self):
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            os.environ["FAKE_PI_MODE"] = "two_assistant_turns"
            os.environ["FAKE_PI_EXIT"] = "0"
            self._fake_pi(root)
            attempt = root / "0" / "try0"
            attempt.mkdir(parents=True)
            with self.assertRaises(UsageIncompleteError) as ctx:
                pi_turn(
                    "pi",
                    "cursor/auto",
                    "prompt",
                    False,
                    False,
                    attempt_dir=attempt,
                    pi_launcher=[sys.executable, str(root / "fake_pi.py")],
                )
            self.assertFalse(ctx.exception.retryable)

    def test_process_error_does_not_accept_early_delta(self):
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            os.environ["FAKE_PI_MODE"] = "process_error_newer_message_end"
            os.environ["FAKE_PI_EXIT"] = "1"
            self._fake_pi(root)
            attempt = root / "0" / "x"
            attempt.mkdir(parents=True)
            with self.assertRaises(UsageIncompleteError) as ctx:
                pi_turn(
                    "pi",
                    "cursor/auto",
                    "prompt",
                    False,
                    False,
                    attempt_dir=attempt,
                    pi_launcher=[sys.executable, str(root / "fake_pi.py")],
                )
            self.assertFalse(ctx.exception.retryable)
            doc = json.loads((attempt / "attempt.json").read_text(encoding="utf-8"))
            self.assertEqual(doc["status"], "failed")
            self.assertEqual(doc.get("outcome"), "process_error")

    def test_post_spawn_wait_timeout_no_retry_and_journal_kept(self):
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            os.environ["FAKE_PI_MODE"] = "success_late_raw"
            os.environ["FAKE_PI_EXIT"] = "0"
            self._fake_pi(root)
            attempt = root / "0" / "try0"
            attempt.mkdir(parents=True)
            real_wait = subprocess.Popen.wait

            def wait_timeout(self, timeout=None):
                if timeout is not None:
                    raise subprocess.TimeoutExpired(cmd=self.args, timeout=timeout)
                return real_wait(self)

            with mock.patch.object(subprocess.Popen, "wait", wait_timeout):
                with self.assertRaises(UsageIncompleteError) as ctx:
                    pi_turn(
                        "pi",
                        "cursor/auto",
                        "prompt",
                        False,
                        False,
                        attempt_dir=attempt,
                        pi_launcher=[sys.executable, str(root / "fake_pi.py")],
                    )
            self.assertFalse(ctx.exception.retryable)
            doc = json.loads((attempt / "attempt.json").read_text(encoding="utf-8"))
            self.assertEqual(doc.get("outcome"), "timeout")
            self.assertEqual(doc["status"], "failed")
            self.assertTrue((attempt / "events0.jsonl").is_file())
            self.assertGreater((attempt / "events0.jsonl").stat().st_size, 0)
            self.assertTrue((attempt / "stdout0.bin").is_file())


if __name__ == "__main__":
    unittest.main()

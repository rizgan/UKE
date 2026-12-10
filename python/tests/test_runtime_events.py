import json
import tempfile
import unittest
from pathlib import Path

from uke_reader.metering import finalize_attempt_receipt, preregister_attempt
from uke_reader.runtime_events import RuntimeEventScanner, scan_runtime_events_file


def _usage_v1_raw(
    corrected: dict,
    *,
    session_id: str = "sess-1",
    turn_id: str = "turn-1",
    anchor_id: str = "anchor-1",
    version: int = 1,
    event_type: str = "entry_appended",
    custom_type: str = "pi-cursor-sdk:usage-v1",
    entry_type: str = "custom",
) -> dict:
    return {
        "type": event_type,
        "entry": {
            "type": entry_type,
            "customType": custom_type,
            "data": {
                "kind": "raw",
                "corrected": corrected,
                "version": version,
                "turnId": turn_id,
                "origin": {"sessionId": session_id, "anchorId": anchor_id},
            },
        },
    }


def _usage_v1_start(
    *,
    session_id: str = "sess-1",
    turn_id: str = "turn-1",
    anchor_id: str = "anchor-1",
    version: int = 1,
    provider: str | None = "cursor",
    model_id: str | None = "auto",
    include_model: bool = True,
) -> dict:
    data: dict = {
        "kind": "start",
        "version": version,
        "turnId": turn_id,
        "origin": {"sessionId": session_id, "anchorId": anchor_id},
    }
    if include_model:
        data["data"] = {
            "model": {"id": model_id, "provider": provider},
            "modelSelection": {"id": model_id},
            "purpose": "normal",
        }
    return {
        "type": "entry_appended",
        "entry": {
            "type": "custom",
            "customType": "pi-cursor-sdk:usage-v1",
            "data": data,
        },
    }


def _pi_session(session_id: str = "01a2478c-bdc6-765a-a15c-47ebf728d872") -> dict:
    return {"type": "session", "version": 3, "id": session_id}


def _usage_origin_v1(
    *,
    session_id: str = "sess-1",
    turn_id: str = "turn-1",
    anchor_id: str = "anchor-1",
) -> dict:
    return {
        "type": "entry_appended",
        "entry": {
            "type": "custom",
            "customType": "pi-cursor-sdk:usage-origin-v1",
            "data": {
                "version": 1,
                "turnId": turn_id,
                "origin": {"sessionId": session_id, "anchorId": anchor_id},
            },
        },
    }


def _assistant_end_full(
    text: str = "{}",
    *,
    usage: dict | None = None,
    stop_reason: str | None = None,
    error_message: str | None = None,
    provider: str | None = None,
    model: str | None = None,
) -> dict:
    msg: dict = {
        "role": "assistant",
        "content": [{"type": "text", "text": text}],
    }
    if usage is not None:
        msg["usage"] = usage
    if stop_reason is not None:
        msg["stopReason"] = stop_reason
    if error_message is not None:
        msg["errorMessage"] = error_message
    if provider is not None:
        msg["provider"] = provider
    if model is not None:
        msg["model"] = model
    return {"type": "message_end", "message": msg}


POSITIVE = {
    "inputTokens": 3,
    "outputTokens": 2,
    "cacheReadTokens": 0,
    "cacheWriteTokens": 0,
    "totalTokens": 5,
}

REAL_SHAPE = {
    "inputTokens": 21258,
    "outputTokens": 963,
    "cacheReadTokens": 2816,
    "cacheWriteTokens": 0,
    "reasoningTokens": 851,
    "totalTokens": 25037,
}


class RuntimeEventsTests(unittest.TestCase):
    def _write(self, events: list[dict]) -> Path:
        td = tempfile.mkdtemp()
        path = Path(td) / "events0.jsonl"
        path.write_text("\n".join(json.dumps(e) for e in events) + "\n", encoding="utf-8")
        return path

    def _write_raw_lines(self, lines: list[str]) -> Path:
        td = tempfile.mkdtemp()
        path = Path(td) / "events0.jsonl"
        path.write_text("\n".join(lines) + "\n", encoding="utf-8")
        return path

    def test_single_raw_receipt_ok(self):
        path = self._write([_usage_v1_start(), _usage_v1_raw(POSITIVE)])
        scanned = scan_runtime_events_file(path, requested_model="cursor/auto")
        self.assertTrue(scanned["accounting_complete"])
        self.assertEqual(scanned["billing_receipt"]["totalTokens"], 5)
        self.assertEqual(scanned["billing_receipt_source"], "raw")

    def test_orphan_raw_without_start_rejected(self):
        path = self._write([_usage_v1_raw(POSITIVE)])
        scanned = scan_runtime_events_file(path)
        self.assertFalse(scanned["accounting_complete"])
        self.assertIsNone(scanned["billing_receipt"])
        self.assertEqual(scanned["ambiguous_reason"], "invalid_raw_event")

    def test_raw_before_start_rejected(self):
        path = self._write([_usage_v1_raw(POSITIVE), _usage_v1_start()])
        scanned = scan_runtime_events_file(path)
        self.assertFalse(scanned["accounting_complete"])
        self.assertIsNone(scanned["billing_receipt"])

    def test_bool_version_true_rejected(self):
        path = self._write(
            [
                _usage_v1_start(),
                _usage_v1_raw(POSITIVE, version=True),  # type: ignore[arg-type]
            ]
        )
        scanned = scan_runtime_events_file(path)
        self.assertFalse(scanned["accounting_complete"])
        self.assertIsNone(scanned["billing_receipt"])

    def test_two_assistant_turns_ambiguous(self):
        path = self._write(
            [
                _assistant_end_full(
                    usage={
                        "totalTokens": 5,
                        "input": 3,
                        "output": 2,
                        "cacheRead": 0,
                        "cacheWrite": 0,
                    }
                ),
                _assistant_end_full(),
            ]
        )
        scanned = scan_runtime_events_file(path)
        self.assertEqual(scanned["ambiguous_reason"], "multiple_assistant_turns")
        self.assertFalse(scanned["accounting_complete"])
        self.assertIsNone(scanned["billing_receipt"])

    def test_two_positive_assistants_do_not_sum(self):
        path = self._write(
            [
                _assistant_end_full(
                    usage={
                        "totalTokens": 5,
                        "input": 3,
                        "output": 2,
                        "cacheRead": 0,
                        "cacheWrite": 0,
                    }
                ),
                _assistant_end_full(
                    usage={
                        "totalTokens": 5,
                        "input": 3,
                        "output": 2,
                        "cacheRead": 0,
                        "cacheWrite": 0,
                    }
                ),
            ]
        )
        scanned = scan_runtime_events_file(path)
        self.assertFalse(scanned["accounting_complete"])
        self.assertIsNone(scanned["billing_receipt"])

    def test_total_only_message_end_invalid(self):
        path = self._write([_assistant_end_full(usage={"totalTokens": 5})])
        scanned = scan_runtime_events_file(path)
        self.assertIsNone(scanned["billing_receipt"])
        self.assertFalse(scanned["accounting_complete"])

    def test_missing_usage_accounting_incomplete(self):
        path = self._write([_assistant_end_full(text='{"search":["x"]}', stop_reason="stop")])
        scanned = scan_runtime_events_file(path)
        self.assertFalse(scanned["accounting_complete"])
        self.assertIsNone(scanned["billing_receipt"])

    def test_bool_and_string_components_rejected(self):
        path = self._write(
            [
                _assistant_end_full(
                    usage={
                        "totalTokens": True,
                        "input": True,
                        "output": False,
                        "cacheRead": False,
                        "cacheWrite": False,
                    }
                )
            ]
        )
        scanned = scan_runtime_events_file(path)
        self.assertIsNone(scanned["billing_receipt"])

        path2 = self._write(
            [
                _usage_v1_start(),
                _usage_v1_raw(
                    {
                        "totalTokens": "5",
                        "inputTokens": "3",
                        "outputTokens": "2",
                        "cacheReadTokens": "0",
                        "cacheWriteTokens": "0",
                    }
                ),
            ]
        )
        scanned2 = scan_runtime_events_file(path2)
        self.assertIsNone(scanned2["billing_receipt"])
        self.assertEqual(scanned2["ambiguous_reason"], "invalid_raw_event")

    def test_invalid_components_rejected(self):
        path = self._write(
            [_assistant_end_full(usage={"totalTokens": 100, "input": -4, "output": 2.7})]
        )
        scanned = scan_runtime_events_file(path)
        self.assertIsNone(scanned["billing_receipt"])

    def test_reasoning_not_double_counted(self):
        corrected = {
            "inputTokens": 10,
            "outputTokens": 5,
            "cacheReadTokens": 0,
            "cacheWriteTokens": 0,
            "reasoningTokens": 3,
            "totalTokens": 15,
        }
        path = self._write([_usage_v1_start(), _usage_v1_raw(corrected)])
        scanned = scan_runtime_events_file(path)
        self.assertTrue(scanned["accounting_complete"])
        self.assertEqual(scanned["billing_receipt"]["totalTokens"], 15)

    def test_reasoning_exceeding_output_rejected(self):
        corrected = {
            "inputTokens": 10,
            "outputTokens": 5,
            "cacheReadTokens": 0,
            "cacheWriteTokens": 0,
            "reasoningTokens": 9,
            "totalTokens": 15,
        }
        path = self._write([_usage_v1_start(), _usage_v1_raw(corrected)])
        scanned = scan_runtime_events_file(path)
        self.assertFalse(scanned["accounting_complete"])
        self.assertIsNone(scanned["billing_receipt"])

    def test_non_usage_v1_raw_invalid(self):
        path = self._write(
            [
                {
                    "type": "unrelated",
                    "entry": {
                        "data": {
                            "kind": "raw",
                            "corrected": {
                                "inputTokens": 1,
                                "outputTokens": 1,
                                "cacheReadTokens": 0,
                                "cacheWriteTokens": 0,
                                "totalTokens": 2,
                            },
                        }
                    },
                }
            ]
        )
        scanned = scan_runtime_events_file(path)
        self.assertEqual(scanned["ambiguous_reason"], "invalid_raw_event")

    def test_foreign_turn_or_session_rejected(self):
        path = self._write(
            [
                _usage_v1_start(session_id="sess-a", turn_id="turn-a"),
                _usage_v1_raw(POSITIVE, session_id="sess-b", turn_id="turn-a"),
            ]
        )
        scanned = scan_runtime_events_file(path)
        self.assertFalse(scanned["accounting_complete"])
        self.assertIsNone(scanned["billing_receipt"])

        path2 = self._write(
            [
                _usage_v1_start(session_id="sess-a", turn_id="turn-a"),
                _usage_v1_raw(POSITIVE, session_id="sess-a", turn_id="turn-b"),
            ]
        )
        scanned2 = scan_runtime_events_file(path2)
        self.assertFalse(scanned2["accounting_complete"])
        self.assertIsNone(scanned2["billing_receipt"])

    def test_foreign_anchor_rejected(self):
        path = self._write(
            [
                _usage_v1_start(anchor_id="a1"),
                _usage_v1_raw(POSITIVE, anchor_id="a2"),
            ]
        )
        scanned = scan_runtime_events_file(path)
        self.assertFalse(scanned["accounting_complete"])
        self.assertIsNone(scanned["billing_receipt"])

    def test_extra_start_rejected(self):
        path = self._write(
            [
                _usage_v1_start(turn_id="turn-a"),
                _usage_v1_start(turn_id="turn-b"),
                _usage_v1_raw(POSITIVE, turn_id="turn-a"),
            ]
        )
        scanned = scan_runtime_events_file(path)
        self.assertFalse(scanned["accounting_complete"])
        self.assertEqual(scanned["ambiguous_reason"], "multiple_usage_starts")

    def test_wrong_event_type_rejected(self):
        path = self._write(
            [
                _usage_v1_start(),
                _usage_v1_raw(POSITIVE, event_type="custom_event"),
            ]
        )
        scanned = scan_runtime_events_file(path)
        self.assertFalse(scanned["accounting_complete"])
        self.assertIsNone(scanned["billing_receipt"])

    def test_raw_without_binding_fields_rejected(self):
        event = _usage_v1_raw(POSITIVE)
        del event["entry"]["data"]["turnId"]
        path = self._write([_usage_v1_start(), event])
        scanned = scan_runtime_events_file(path)
        self.assertFalse(scanned["accounting_complete"])
        self.assertIsNone(scanned["billing_receipt"])

    def test_matching_raw_and_assistant_count_once(self):
        assistant_usage = {
            "totalTokens": 5,
            "input": 3,
            "output": 2,
            "cacheRead": 0,
            "cacheWrite": 0,
        }
        path = self._write(
            [
                _usage_v1_start(),
                _usage_v1_raw(POSITIVE),
                _assistant_end_full(
                    text='{"search":["x"]}',
                    usage=assistant_usage,
                    stop_reason="stop",
                    provider="cursor",
                    model="auto",
                ),
            ]
        )
        scanned = scan_runtime_events_file(path, requested_model="cursor/auto")
        self.assertTrue(scanned["accounting_complete"])
        self.assertEqual(scanned["billing_receipt"]["totalTokens"], 5)
        self.assertEqual(scanned["billing_receipt_source"], "raw")
        self.assertTrue(scanned["assistant_decision_ok"])

    def test_conflicting_raw_and_assistant_blocked(self):
        path = self._write(
            [
                _usage_v1_start(),
                _usage_v1_raw(POSITIVE),
                _assistant_end_full(
                    usage={
                        "totalTokens": 9,
                        "input": 7,
                        "output": 2,
                        "cacheRead": 0,
                        "cacheWrite": 0,
                    },
                    stop_reason="stop",
                ),
            ]
        )
        scanned = scan_runtime_events_file(path)
        self.assertFalse(scanned["accounting_complete"])
        self.assertEqual(scanned["ambiguous_reason"], "conflicting_usage_components")
        self.assertIsNone(scanned["billing_receipt"])

    def test_real_shape_start_raw_assistant_once(self):
        """Mirror tmp/count_live/repeat/3/1/events0.jsonl usage shape (read-only reference)."""
        path = self._write(
            [
                {"type": "message_start", "message": {"role": "assistant", "content": []}},
                _usage_v1_start(
                    session_id="01a2478c-bdc6-765a-a15c-47ebf728d872",
                    turn_id="4259854c-83fe-498b-9204-7ae2526b8ae7",
                    anchor_id="10fafda3",
                ),
                _usage_v1_raw(
                    REAL_SHAPE,
                    session_id="01a2478c-bdc6-765a-a15c-47ebf728d872",
                    turn_id="4259854c-83fe-498b-9204-7ae2526b8ae7",
                    anchor_id="10fafda3",
                ),
                _assistant_end_full(
                    text='{"search":["Anderssen Morphy match 1858"]}',
                    usage={
                        "input": 21258,
                        "output": 963,
                        "cacheRead": 2816,
                        "cacheWrite": 0,
                        "totalTokens": 25037,
                    },
                    stop_reason="stop",
                    provider="cursor",
                    model="auto",
                ),
                {"type": "agent_end", "willRetry": False},
            ]
        )
        scanned = scan_runtime_events_file(path, requested_model="cursor/auto")
        self.assertIsNone(scanned["ambiguous_reason"])
        self.assertTrue(scanned["accounting_complete"])
        self.assertEqual(scanned["billing_receipt"]["totalTokens"], 25037)
        self.assertEqual(scanned["billing_receipt_source"], "raw")
        self.assertEqual(
            scanned["billing_receipt"],
            {
                "totalTokens": 25037,
                "inputTokens": 21258,
                "outputTokens": 963,
                "cacheReadTokens": 2816,
                "cacheWriteTokens": 0,
            },
        )

    def test_unfinished_assistant_start_after_complete_rejected(self):
        path = self._write(
            [
                _usage_v1_start(),
                _usage_v1_raw(POSITIVE),
                _assistant_end_full(
                    text='{"search":["a"]}',
                    usage={
                        "totalTokens": 5,
                        "input": 3,
                        "output": 2,
                        "cacheRead": 0,
                        "cacheWrite": 0,
                    },
                    stop_reason="stop",
                ),
                {"type": "message_start", "message": {"role": "assistant", "content": []}},
            ]
        )
        scanned = scan_runtime_events_file(path)
        self.assertEqual(scanned["ambiguous_reason"], "unfinished_assistant_turn")
        self.assertFalse(scanned["accounting_complete"])
        self.assertFalse(scanned["assistant_decision_ok"])

    def test_aborted_stop_reason_rejects_valid_json(self):
        path = self._write(
            [
                _usage_v1_start(),
                _usage_v1_raw(POSITIVE),
                _assistant_end_full(
                    text='{"search":["x"]}',
                    usage={
                        "totalTokens": 5,
                        "input": 3,
                        "output": 2,
                        "cacheRead": 0,
                        "cacheWrite": 0,
                    },
                    stop_reason="aborted",
                ),
            ]
        )
        scanned = scan_runtime_events_file(path)
        self.assertFalse(scanned["assistant_decision_ok"])
        self.assertEqual(scanned["assistant_decision_reason"], "assistant_error_payload")

    def test_will_retry_indicated_rejected(self):
        path = self._write(
            [
                _usage_v1_start(),
                _usage_v1_raw(POSITIVE),
                _assistant_end_full(
                    text='{"search":["x"]}',
                    usage={
                        "totalTokens": 5,
                        "input": 3,
                        "output": 2,
                        "cacheRead": 0,
                        "cacheWrite": 0,
                    },
                    stop_reason="stop",
                ),
                {"type": "agent_end", "willRetry": True},
            ]
        )
        scanned = scan_runtime_events_file(path)
        self.assertEqual(scanned["ambiguous_reason"], "retry_indicated")
        self.assertFalse(scanned["accounting_complete"])

    def test_wrong_assistant_provider_rejected(self):
        path = self._write(
            [
                _usage_v1_start(),
                _usage_v1_raw(POSITIVE),
                _assistant_end_full(
                    text='{"search":["x"]}',
                    usage={
                        "totalTokens": 5,
                        "input": 3,
                        "output": 2,
                        "cacheRead": 0,
                        "cacheWrite": 0,
                    },
                    stop_reason="stop",
                    provider="openai",
                    model="auto",
                ),
            ]
        )
        scanned = scan_runtime_events_file(path, requested_model="cursor/auto")
        self.assertFalse(scanned["accounting_complete"])
        self.assertEqual(scanned["ambiguous_reason"], "identity_mismatch")

    def test_error_placeholder_with_positive_raw_receipt_ok_decision_rejected(self):
        path = self._write(
            [
                _assistant_end_full(
                    usage={
                        "totalTokens": 0,
                        "input": 0,
                        "output": 0,
                        "cacheRead": 0,
                        "cacheWrite": 0,
                    },
                    stop_reason="error",
                    error_message="bad",
                ),
                _usage_v1_start(),
                _usage_v1_raw(
                    {
                        "inputTokens": 10,
                        "outputTokens": 1,
                        "cacheReadTokens": 0,
                        "cacheWriteTokens": 0,
                        "totalTokens": 11,
                    }
                ),
            ]
        )
        scanned = scan_runtime_events_file(path, requested_model="cursor/auto")
        self.assertTrue(scanned["accounting_complete"])
        self.assertEqual(scanned["billing_receipt"]["totalTokens"], 11)
        self.assertFalse(scanned["assistant_decision_ok"])

    def test_truncated_message_end_ambiguous(self):
        path = self._write_raw_lines(['{"type":"message_end",'])
        scanned = scan_runtime_events_file(path)
        self.assertEqual(scanned["ambiguous_reason"], "truncated_journal")
        self.assertFalse(scanned["accounting_complete"])

    def test_valid_receipt_plus_truncated_rejected(self):
        path = self._write_raw_lines(
            [
                json.dumps(_usage_v1_start()),
                json.dumps(_usage_v1_raw(POSITIVE)),
                '{"type":"message_end",',
            ]
        )
        scanned = scan_runtime_events_file(path)
        self.assertEqual(scanned["ambiguous_reason"], "truncated_journal")
        self.assertFalse(scanned["accounting_complete"])
        self.assertIsNone(scanned["billing_receipt"])

    def test_assistant_fallback_when_identity_proven(self):
        path = self._write(
            [
                _assistant_end_full(
                    text='{"search":["x"]}',
                    usage={
                        "totalTokens": 5,
                        "input": 3,
                        "output": 2,
                        "cacheRead": 0,
                        "cacheWrite": 0,
                    },
                    stop_reason="stop",
                    provider="cursor",
                    model="auto",
                )
            ]
        )
        scanned = scan_runtime_events_file(path, requested_model="cursor/auto")
        self.assertTrue(scanned["accounting_complete"])
        self.assertEqual(scanned["billing_receipt_source"], "message_end_assistant")

    def test_truncated_raw_after_valid_receipt_rejected(self):
        path = self._write_raw_lines(
            [
                json.dumps(_usage_v1_start()),
                json.dumps(_usage_v1_raw(POSITIVE)),
                json.dumps(
                    _assistant_end_full(
                        text='{"search":["x"]}',
                        usage={
                            "totalTokens": 5,
                            "input": 3,
                            "output": 2,
                            "cacheRead": 0,
                            "cacheWrite": 0,
                        },
                        stop_reason="stop",
                        provider="cursor",
                        model="auto",
                    )
                ),
                '{"type":"entry_appended","entry":',
            ]
        )
        scanned = scan_runtime_events_file(path, requested_model="cursor/auto")
        self.assertEqual(scanned["ambiguous_reason"], "truncated_journal")
        self.assertFalse(scanned["accounting_complete"])
        self.assertFalse(scanned["assistant_decision_ok"])
        self.assertIsNone(scanned["billing_receipt"])

    def test_truncated_assistant_type_prefix_rejected(self):
        path = self._write_raw_lines(
            [
                json.dumps(_usage_v1_start()),
                json.dumps(_usage_v1_raw(POSITIVE)),
                '{"type":"message_e',
            ]
        )
        scanned = scan_runtime_events_file(path, requested_model="cursor/auto")
        self.assertEqual(scanned["ambiguous_reason"], "truncated_journal")
        self.assertFalse(scanned["accounting_complete"])
        self.assertFalse(scanned["assistant_decision_ok"])

    def test_json_array_line_rejected(self):
        path = self._write_raw_lines(
            [
                json.dumps(_usage_v1_start()),
                json.dumps(_usage_v1_raw(POSITIVE)),
                "[]",
            ]
        )
        scanned = scan_runtime_events_file(path, requested_model="cursor/auto")
        self.assertEqual(scanned["ambiguous_reason"], "malformed_event")
        self.assertFalse(scanned["accounting_complete"])
        self.assertFalse(scanned["assistant_decision_ok"])

    def test_dangling_turn_start_rejected(self):
        path = self._write(
            [
                {"type": "turn_start"},
                _usage_v1_start(),
                _usage_v1_raw(POSITIVE),
                _assistant_end_full(
                    text='{"search":["x"]}',
                    usage={
                        "totalTokens": 5,
                        "input": 3,
                        "output": 2,
                        "cacheRead": 0,
                        "cacheWrite": 0,
                    },
                    stop_reason="stop",
                    provider="cursor",
                    model="auto",
                ),
            ]
        )
        scanned = scan_runtime_events_file(path, requested_model="cursor/auto")
        self.assertEqual(scanned["ambiguous_reason"], "unclosed_turn")
        self.assertFalse(scanned["accounting_complete"])
        self.assertFalse(scanned["assistant_decision_ok"])

    def test_missing_expected_provider_model_rejected(self):
        path = self._write(
            [
                _usage_v1_start(),
                _usage_v1_raw(POSITIVE),
                _assistant_end_full(
                    text='{"search":["x"]}',
                    usage={
                        "totalTokens": 5,
                        "input": 3,
                        "output": 2,
                        "cacheRead": 0,
                        "cacheWrite": 0,
                    },
                    stop_reason="stop",
                ),
            ]
        )
        scanned = scan_runtime_events_file(path, requested_model="cursor/auto")
        self.assertEqual(scanned["ambiguous_reason"], "identity_mismatch")
        self.assertFalse(scanned["accounting_complete"])
        self.assertFalse(scanned["assistant_decision_ok"])

    def test_stop_reason_list_no_crash_rejected(self):
        path = self._write(
            [
                _usage_v1_start(),
                _usage_v1_raw(POSITIVE),
                {
                    "type": "message_end",
                    "message": {
                        "role": "assistant",
                        "content": [{"type": "text", "text": '{"search":["x"]}'}],
                        "usage": {
                            "totalTokens": 5,
                            "input": 3,
                            "output": 2,
                            "cacheRead": 0,
                            "cacheWrite": 0,
                        },
                        "stopReason": [],
                        "provider": "cursor",
                        "model": "auto",
                    },
                },
            ]
        )
        scanned = scan_runtime_events_file(path, requested_model="cursor/auto")
        self.assertEqual(scanned["ambiguous_reason"], "unsupported_stop_reason")
        self.assertFalse(scanned["accounting_complete"])
        self.assertFalse(scanned["assistant_decision_ok"])

    def test_managed_skills_removed_diagnostic_skipped_positive(self):
        line = (
            '09:38:37.029 INFO  managed_skills.removed ctx=syncBuiltinSkills '
            'meta={skill_id: "automate", reason: "enabled_false", server_enabled: false, '
            "had_manifest_entry: true, last_synced_ms_ago: 337533}"
        )
        path = self._write_raw_lines(
            [
                json.dumps(_usage_v1_start()),
                line,
                json.dumps(_usage_v1_raw(POSITIVE)),
                json.dumps(
                    _assistant_end_full(
                        text='{"search":["x"]}',
                        usage={
                            "totalTokens": 5,
                            "input": 3,
                            "output": 2,
                            "cacheRead": 0,
                            "cacheWrite": 0,
                        },
                        stop_reason="stop",
                        provider="cursor",
                        model="auto",
                    )
                ),
            ]
        )
        scanned = scan_runtime_events_file(path, requested_model="cursor/auto")
        self.assertIsNone(scanned["ambiguous_reason"])
        self.assertTrue(scanned["accounting_complete"])

    def test_managed_skills_removed_diagnostic_rejects_invalid(self):
        base_events = [
            json.dumps(_usage_v1_start()),
            json.dumps(_usage_v1_raw(POSITIVE)),
            json.dumps(
                _assistant_end_full(
                    text='{"search":["x"]}',
                    usage={
                        "totalTokens": 5,
                        "input": 3,
                        "output": 2,
                        "cacheRead": 0,
                        "cacheWrite": 0,
                    },
                    stop_reason="stop",
                    provider="cursor",
                    model="auto",
                )
            ),
        ]
        reject_lines = [
            "09:38:37.029 INFO  managed_skills.removed ctx=syncBuiltinSkills",
            '09:38:37.029 INFO  managed_skills.removed ctx=other meta={skill_id: "a", reason: "b", server_enabled: false, had_manifest_entry: true, last_synced_ms_ago: 1}',
            "09:38:37.029 INFO  something.else entirely",
            '09:38:37.029 INFO  managed_skills.removed ctx=syncBuiltinSkills meta={skill_id: "a"',
        ]
        for bad in reject_lines:
            with self.subTest(line=bad):
                path = self._write_raw_lines([bad, *base_events])
                scanned = scan_runtime_events_file(path, requested_model="cursor/auto")
                self.assertEqual(scanned["ambiguous_reason"], "truncated_journal")
                self.assertFalse(scanned["accounting_complete"])

    def test_pilot_first569_events0_journal_accepts_receipt_13627(self):
        path = Path(
            "tmp/frames-epoch2-pilot/53349189-cf1c-475b-bd22-0bbade2bfcb2/first-569/A/0/events0.jsonl"
        )
        root = Path(__file__).resolve().parents[2]
        events_path = root / path
        if not events_path.is_file():
            self.skipTest(f"missing bench journal: {events_path}")
        scanned = scan_runtime_events_file(events_path, requested_model="cursor/composer-2.5")
        self.assertIsNone(scanned["ambiguous_reason"])
        self.assertTrue(scanned["accounting_complete"])
        self.assertEqual(scanned["billing_receipt"]["totalTokens"], 13627)

    def test_startup_info_diagnostics_skipped_real_shape(self):
        path = self._write_raw_lines(
            [
                json.dumps({"type": "turn_start"}),
                json.dumps({"type": "message_start", "message": {"role": "assistant", "content": []}}),
                json.dumps(
                    _usage_v1_start(
                        session_id="01a2478c-bdc6-765a-a15c-47ebf728d872",
                        turn_id="4259854c-83fe-498b-9204-7ae2526b8ae7",
                        anchor_id="10fafda3",
                    )
                ),
                '18:52:22.338 INFO  Resolved the fallback encoding for shell output meta={encoding: "none"}',
                "18:52:26.388 INFO  CursorPluginsAgentSkillsService load completed meta={durationMs: 5}",
                "18:52:26.459 INFO  LocalCursorRulesService load completed meta={durationMs: 79}",
                "18:52:26.499 INFO  AgentSkillsCursorRulesService load completed meta={durationMs: 118}",
                json.dumps(
                    _usage_v1_raw(
                        REAL_SHAPE,
                        session_id="01a2478c-bdc6-765a-a15c-47ebf728d872",
                        turn_id="4259854c-83fe-498b-9204-7ae2526b8ae7",
                        anchor_id="10fafda3",
                    )
                ),
                json.dumps(
                    _assistant_end_full(
                        text='{"search":["Anderssen Morphy match 1858"]}',
                        usage={
                            "input": 21258,
                            "output": 963,
                            "cacheRead": 2816,
                            "cacheWrite": 0,
                            "totalTokens": 25037,
                        },
                        stop_reason="stop",
                        provider="cursor",
                        model="auto",
                    )
                ),
                json.dumps({"type": "turn_end", "message": {"role": "assistant", "content": []}, "toolResults": []}),
                json.dumps({"type": "agent_end", "willRetry": False}),
            ]
        )
        scanned = scan_runtime_events_file(path, requested_model="cursor/auto")
        self.assertIsNone(scanned["ambiguous_reason"])
        self.assertTrue(scanned["accounting_complete"])
        self.assertEqual(scanned["billing_receipt"]["totalTokens"], 25037)
        self.assertTrue(scanned["assistant_decision_ok"])

    def test_type_list_malformed_not_typeerror(self):
        path = self._write(
            [
                _usage_v1_start(),
                _usage_v1_raw(POSITIVE),
                _assistant_end_full(
                    text='{"search":["x"]}',
                    usage={"totalTokens": 5, "input": 3, "output": 2, "cacheRead": 0, "cacheWrite": 0},
                    stop_reason="stop",
                    provider="cursor",
                    model="auto",
                ),
                {"type": []},
            ]
        )
        scanned = scan_runtime_events_file(path, requested_model="cursor/auto")
        self.assertEqual(scanned["ambiguous_reason"], "malformed_event")
        self.assertFalse(scanned["accounting_complete"])
        self.assertFalse(scanned["assistant_decision_ok"])

    def test_missing_type_malformed(self):
        path = self._write(
            [
                _usage_v1_start(),
                _usage_v1_raw(POSITIVE),
                _assistant_end_full(
                    text='{"search":["x"]}',
                    usage={"totalTokens": 5, "input": 3, "output": 2, "cacheRead": 0, "cacheWrite": 0},
                    stop_reason="stop",
                    provider="cursor",
                    model="auto",
                ),
                {},
            ]
        )
        scanned = scan_runtime_events_file(path, requested_model="cursor/auto")
        self.assertEqual(scanned["ambiguous_reason"], "malformed_event")
        self.assertFalse(scanned["accounting_complete"])

    def test_message_end_list_message_malformed(self):
        path = self._write(
            [
                _usage_v1_start(),
                _usage_v1_raw(POSITIVE),
                _assistant_end_full(
                    text='{"search":["x"]}',
                    usage={"totalTokens": 5, "input": 3, "output": 2, "cacheRead": 0, "cacheWrite": 0},
                    stop_reason="stop",
                    provider="cursor",
                    model="auto",
                ),
                {"type": "message_end", "message": []},
            ]
        )
        scanned = scan_runtime_events_file(path, requested_model="cursor/auto")
        self.assertEqual(scanned["ambiguous_reason"], "malformed_event")
        self.assertFalse(scanned["accounting_complete"])

    def test_extra_closed_turn_cycle_rejected(self):
        path = self._write(
            [
                {"type": "turn_start"},
                _usage_v1_start(),
                _usage_v1_raw(POSITIVE),
                _assistant_end_full(
                    text='{"search":["x"]}',
                    usage={"totalTokens": 5, "input": 3, "output": 2, "cacheRead": 0, "cacheWrite": 0},
                    stop_reason="stop",
                    provider="cursor",
                    model="auto",
                ),
                {"type": "turn_end", "message": {"role": "assistant", "content": []}},
                {"type": "turn_start"},
                {"type": "turn_end", "message": {"role": "assistant", "content": []}},
            ]
        )
        scanned = scan_runtime_events_file(path, requested_model="cursor/auto")
        self.assertEqual(scanned["ambiguous_reason"], "extra_turn")
        self.assertFalse(scanned["accounting_complete"])
        self.assertFalse(scanned["assistant_decision_ok"])

    def test_will_retry_string_true_malformed(self):
        path = self._write(
            [
                _usage_v1_start(),
                _usage_v1_raw(POSITIVE),
                _assistant_end_full(
                    text='{"search":["x"]}',
                    usage={"totalTokens": 5, "input": 3, "output": 2, "cacheRead": 0, "cacheWrite": 0},
                    stop_reason="stop",
                    provider="cursor",
                    model="auto",
                ),
                {"type": "agent_end", "willRetry": "true"},
            ]
        )
        scanned = scan_runtime_events_file(path, requested_model="cursor/auto")
        self.assertEqual(scanned["ambiguous_reason"], "malformed_event")
        self.assertFalse(scanned["accounting_complete"])
        self.assertFalse(scanned["assistant_decision_ok"])

    def test_invalid_utf8_rejected(self):
        td = tempfile.mkdtemp()
        path = Path(td) / "events0.jsonl"
        path.write_bytes(b'{"type":"agent_start"}\n\xff\xfe\n')
        scanned = scan_runtime_events_file(path, requested_model="cursor/auto")
        self.assertEqual(scanned["ambiguous_reason"], "truncated_journal")
        self.assertFalse(scanned["accounting_complete"])

    def test_raw_receipt_must_match_pi_session_id(self):
        sid = "01a2478c-bdc6-765a-a15c-47ebf728d872"
        path = self._write(
            [
                _pi_session(sid),
                _usage_v1_start(session_id=sid),
                _usage_v1_raw(POSITIVE, session_id="other-session-id"),
            ]
        )
        scanned = scan_runtime_events_file(path, requested_model="cursor/auto")
        self.assertEqual(scanned["ambiguous_reason"], "foreign_session_receipt")
        self.assertFalse(scanned["accounting_complete"])
        self.assertEqual(scanned["billing_spend_status"], "unknown")

    def test_usage_origin_turn_must_match_start_and_raw(self):
        sid = "01a2478c-bdc6-765a-a15c-47ebf728d872"
        path = self._write(
            [
                _pi_session(sid),
                _usage_origin_v1(session_id=sid, turn_id="turn-a", anchor_id="a1"),
                _usage_v1_start(session_id=sid, turn_id="turn-b", anchor_id="a1"),
                _usage_v1_raw(POSITIVE, session_id=sid, turn_id="turn-b", anchor_id="a1"),
            ]
        )
        scanned = scan_runtime_events_file(path, requested_model="cursor/auto")
        self.assertEqual(scanned["ambiguous_reason"], "raw_turn_session_mismatch")
        self.assertFalse(scanned["accounting_complete"])

    def test_assistant_message_end_without_content_rejected(self):
        path = self._write(
            [
                _usage_v1_start(),
                _usage_v1_raw(POSITIVE),
                {
                    "type": "message_end",
                    "message": {
                        "role": "assistant",
                        "content": [],
                        "stopReason": "stop",
                        "provider": "cursor",
                        "model": "auto",
                    },
                },
            ]
        )
        scanned = scan_runtime_events_file(path, requested_model="cursor/auto")
        self.assertEqual(scanned["ambiguous_reason"], "assistant_without_content")
        self.assertFalse(scanned["accounting_complete"])
        self.assertIsNone(scanned["billing_receipt"])

    def test_empty_journal_unknown_spend_persisted(self):
        with tempfile.TemporaryDirectory() as td:
            attempt_dir = Path(td) / "attempt"
            budget = preregister_attempt(attempt_dir, model="cursor/auto", step=0, final=False)
            budget.events_path.write_text("", encoding="utf-8")
            scanned = scan_runtime_events_file(budget.events_path, requested_model="cursor/auto")
            self.assertFalse(scanned["accounting_complete"])
            self.assertEqual(scanned["billing_spend_status"], "unknown")
            doc = finalize_attempt_receipt(
                budget, outcome="invalid_response", require_receipt=False, scanned=scanned
            )
            self.assertFalse(doc["accounting_complete"])
            self.assertEqual(doc["billing_spend_status"], "unknown")

    def test_zero_placeholder_usage_unknown_not_confirmed(self):
        path = self._write(
            [
                _assistant_end_full(
                    text="nope",
                    usage={
                        "totalTokens": 0,
                        "input": 0,
                        "output": 0,
                        "cacheRead": 0,
                        "cacheWrite": 0,
                    },
                    stop_reason="error",
                    error_message="bad",
                )
            ]
        )
        scanned = scan_runtime_events_file(path, requested_model="cursor/auto")
        self.assertFalse(scanned["accounting_complete"])
        self.assertEqual(scanned["billing_spend_status"], "unknown")

    def test_stream_scanner_bad_line_does_not_raise_and_finalizes_incomplete(self):
        scanner = RuntimeEventScanner(requested_model="cursor/auto")
        scanner.feed_line(json.dumps(_usage_v1_start()))
        scanner.feed_line(json.dumps(_usage_v1_raw(POSITIVE)))
        scanner.feed_line('{"type":"message_end",')
        result = scanner.finalize()
        self.assertEqual(result["ambiguous_reason"], "truncated_journal")
        self.assertFalse(result["accounting_complete"])
        self.assertEqual(result["billing_spend_status"], "unknown")

    def test_realistic_pi_session_origin_start_raw_assistant_fixture(self):
        sid = "01a2478c-bdc6-765a-a15c-47ebf728d872"
        turn = "4259854c-83fe-498b-9204-7ae2526b8ae7"
        anchor = "10fafda3"
        path = self._write(
            [
                _pi_session(sid),
                {"type": "agent_start"},
                {"type": "turn_start"},
                {"type": "message_start", "message": {"role": "assistant", "content": []}},
                _usage_origin_v1(session_id=sid, turn_id=turn, anchor_id="e678d469"),
                _usage_v1_start(session_id=sid, turn_id=turn, anchor_id=anchor),
                _usage_v1_raw(REAL_SHAPE, session_id=sid, turn_id=turn, anchor_id=anchor),
                _assistant_end_full(
                    text='{"search":["Anderssen Morphy match 1858"]}',
                    usage={
                        "input": 21258,
                        "output": 963,
                        "cacheRead": 2816,
                        "cacheWrite": 0,
                        "totalTokens": 25037,
                    },
                    stop_reason="stop",
                    provider="cursor",
                    model="auto",
                ),
                {"type": "turn_end", "message": {"role": "assistant", "content": []}},
                {"type": "agent_end", "willRetry": False},
            ]
        )
        scanned = scan_runtime_events_file(path, requested_model="cursor/auto")
        self.assertIsNone(scanned["ambiguous_reason"])
        self.assertTrue(scanned["accounting_complete"])
        self.assertEqual(scanned["billing_spend_status"], "confirmed")
        self.assertEqual(scanned["pi_session_id"], sid)
        self.assertEqual(scanned["billing_receipt"]["totalTokens"], 25037)


if __name__ == "__main__":
    unittest.main()

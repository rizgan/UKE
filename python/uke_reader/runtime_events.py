"""Strict Pi event journal parsing for the live runner (not historical Epoch 1 audit)."""

from __future__ import annotations

import json
import re
from pathlib import Path
from typing import Any

USAGE_CUSTOM_TYPE = "pi-cursor-sdk:usage-v1"
USAGE_ORIGIN_CUSTOM_TYPE = "pi-cursor-sdk:usage-origin-v1"
USAGE_EVENT_TYPE = "entry_appended"
USAGE_ENTRY_TYPE = "custom"
USAGE_VERSION = 1
RECEIPT_KEYS = ("totalTokens", "inputTokens", "outputTokens", "cacheReadTokens", "cacheWriteTokens")
RETRY_EVENT_TYPES = frozenset({"auto_retry_start", "auto_retry_end", "summarization_retry_scheduled"})
_INFO_LINE_PREFIX = r"^\d{2}:\d{2}:\d{2}\.\d{3} INFO  "
# Four INFO prefixes observed across saved successful journals (timestamp + message base).
_DIAGNOSTIC_INFO = re.compile(
    _INFO_LINE_PREFIX
    + "(?:"
    + "Resolved the fallback encoding for shell output|"
    + "CursorPluginsAgentSkillsService load completed|"
    + "LocalCursorRulesService load completed|"
    + "AgentSkillsCursorRulesService load completed"
    + ")(?:\\s|$)"
)
# Full-line skill sync diagnostics (ctx + complete meta map); not arbitrary INFO suffixes.
_DIAGNOSTIC_MANAGED_SKILLS_REMOVED = re.compile(
    _INFO_LINE_PREFIX
    + r"managed_skills\.removed ctx=syncBuiltinSkills meta=\{"
    + r'skill_id: "[^"]+", reason: "[^"]+", server_enabled: (?:true|false), '
    + r"had_manifest_entry: (?:true|false), last_synced_ms_ago: \d+\}$"
)


def _diagnostic_journal_line(line: str) -> bool:
    return bool(_DIAGNOSTIC_INFO.match(line) or _DIAGNOSTIC_MANAGED_SKILLS_REMOVED.match(line))


def _non_neg_int(value: Any) -> int | None:
    if isinstance(value, bool) or value is None:
        return None
    if isinstance(value, int):
        return value if value >= 0 else None
    return None


def _exact_version(value: Any) -> bool:
    return isinstance(value, int) and not isinstance(value, bool) and value == USAGE_VERSION


def _usage_components_block(block: dict[str, Any], *, allow_reasoning: bool = False) -> dict[str, int] | None:
    """Require explicit finite nonnegative integer components; cache counted once.

    Proven Pi receipt: input+output+cacheRead+cacheWrite == total.
    reasoningTokens (when present) is a subset of output and must not be added again.
    """
    total = _non_neg_int(block.get("totalTokens", block.get("total")))
    inp = _non_neg_int(block.get("inputTokens", block.get("input")))
    out = _non_neg_int(block.get("outputTokens", block.get("output")))
    cache_r = _non_neg_int(block.get("cacheReadTokens", block.get("cacheRead")))
    cache_w = _non_neg_int(block.get("cacheWriteTokens", block.get("cacheWrite")))
    if None in (total, inp, out, cache_r, cache_w):
        return None
    if total == 0:
        return None
    if inp + out + cache_r + cache_w != total:
        return None
    if allow_reasoning and "reasoningTokens" in block:
        reasoning = _non_neg_int(block.get("reasoningTokens"))
        if reasoning is None or reasoning > out:
            return None
    elif allow_reasoning and "reasoning" in block:
        reasoning = _non_neg_int(block.get("reasoning"))
        if reasoning is None or reasoning > out:
            return None
    return {k: v for k, v in zip(RECEIPT_KEYS, (total, inp, out, cache_r, cache_w))}


def _split_requested_model(requested_model: str | None) -> tuple[str | None, str | None]:
    if not requested_model or not isinstance(requested_model, str):
        return None, None
    text = requested_model.strip()
    if not text or "/" not in text:
        return None, text or None
    provider, _, model_id = text.partition("/")
    return (provider.strip() or None), (model_id.strip() or None)


def _origin_ids(data: dict[str, Any]) -> tuple[str | None, str | None]:
    origin = data.get("origin")
    if not isinstance(origin, dict):
        return None, None
    session_id = origin.get("sessionId")
    anchor_id = origin.get("anchorId")
    session_id = session_id if isinstance(session_id, str) and session_id.strip() else None
    anchor_id = anchor_id if isinstance(anchor_id, str) and anchor_id.strip() else None
    return session_id, anchor_id


def _start_model_identity(data: dict[str, Any]) -> tuple[str | None, str | None]:
    nested = data.get("data")
    if not isinstance(nested, dict):
        return None, None
    model = nested.get("model")
    if not isinstance(model, dict):
        return None, None
    provider = model.get("provider")
    model_id = model.get("id")
    provider = provider if isinstance(provider, str) and provider.strip() else None
    model_id = model_id if isinstance(model_id, str) and model_id.strip() else None
    return provider, model_id


def _identity_required(
    *,
    provider: str | None,
    model_id: str | None,
    expected_provider: str | None,
    expected_model_id: str | None,
) -> bool:
    """When a requested model is set, provider and model must be present and equal."""
    if expected_provider is None and expected_model_id is None:
        return True
    if expected_provider is not None and provider != expected_provider:
        return False
    if expected_model_id is not None and model_id != expected_model_id:
        return False
    return True


def _stop_class(stop_reason: Any, error_message: Any) -> str:
    """Classify stop without hashing (lists/dicts must not TypeError)."""
    if error_message:
        return "abnormal"
    if stop_reason is None or stop_reason == "stop":
        return "normal"
    if stop_reason == "error" or stop_reason == "aborted":
        return "abnormal"
    return "unsupported"


def _assistant_from_event(event: dict[str, Any], *, line_ordinal: int) -> dict[str, Any] | None:
    if event.get("type") != "message_end":
        return None
    msg = event.get("message")
    if not isinstance(msg, dict) or msg.get("role") != "assistant":
        return None
    text_parts: list[str] = []
    content = msg.get("content")
    if isinstance(content, list):
        for block in content:
            if isinstance(block, dict) and block.get("type") == "text" and isinstance(block.get("text"), str):
                text_parts.append(block["text"])
    usage: dict[str, int] | None = None
    usage_status = "missing_usage"
    u = msg.get("usage")
    if isinstance(u, dict) and u:
        comps = _usage_components_block(
            {
                "totalTokens": u.get("totalTokens"),
                "input": u.get("input"),
                "output": u.get("output"),
                "cacheRead": u.get("cacheRead"),
                "cacheWrite": u.get("cacheWrite"),
                "reasoning": u.get("reasoning"),
            },
            allow_reasoning="reasoning" in u,
        )
        if comps:
            usage = comps
            usage_status = "positive_usage"
        else:
            tt = _non_neg_int(u.get("totalTokens"))
            if tt == 0:
                usage_status = "error" if _stop_class(msg.get("stopReason"), msg.get("errorMessage")) == "abnormal" else "zero_usage"
            elif tt is None and not any(k in u for k in ("input", "output", "cacheRead", "cacheWrite", "totalTokens")):
                usage_status = "missing_usage"
            else:
                usage_status = "invalid_usage"
    elif _stop_class(msg.get("stopReason"), msg.get("errorMessage")) == "abnormal":
        usage_status = "error"
    else:
        usage_status = "missing_usage" if u is None else "zero_usage"

    stop_reason = msg.get("stopReason")
    stop_class = _stop_class(stop_reason, msg.get("errorMessage"))
    provider = msg.get("provider") if isinstance(msg.get("provider"), str) else None
    model_id = msg.get("model") if isinstance(msg.get("model"), str) else None
    return {
        "line_ordinal": line_ordinal,
        "usage_status": usage_status,
        "usage": usage,
        "stopReason": stop_reason,
        "errorMessage": msg.get("errorMessage"),
        "text": "".join(text_parts),
        "provider": provider,
        "model_id": model_id,
        "stop_class": stop_class,
        "is_error": stop_class != "normal",
    }


def _usage_origin_data(event: dict[str, Any]) -> dict[str, Any] | None:
    entry = event.get("entry")
    if event.get("type") != USAGE_EVENT_TYPE or not isinstance(entry, dict):
        return None
    if entry.get("customType") != USAGE_ORIGIN_CUSTOM_TYPE:
        return None
    if entry.get("type") != USAGE_ENTRY_TYPE:
        return None
    data = entry.get("data")
    if not isinstance(data, dict) or not _exact_version(data.get("version")):
        return None
    turn_id = data.get("turnId")
    session_id, anchor_id = _origin_ids(data)
    if not isinstance(turn_id, str) or not turn_id.strip() or not session_id or not anchor_id:
        return None
    return {
        "turnId": turn_id,
        "sessionId": session_id,
        "anchorId": anchor_id,
        "line_ordinal": None,
    }


def _pi_session_line_id(event: dict[str, Any]) -> str | None:
    if event.get("type") != "session":
        return None
    sid = event.get("id")
    return sid if isinstance(sid, str) and sid.strip() else None


def _usage_data(event: dict[str, Any]) -> tuple[dict[str, Any] | None, str | None]:
    """Return (data, reject_reason). reject_reason set when envelope looks like usage but is invalid."""
    entry = event.get("entry")
    looks_usage = isinstance(entry, dict) and (
        entry.get("customType") == USAGE_CUSTOM_TYPE
        or (isinstance(entry.get("data"), dict) and entry["data"].get("kind") in ("raw", "start"))
    )
    if event.get("type") != USAGE_EVENT_TYPE:
        return (None, "invalid_usage_envelope") if looks_usage else (None, None)
    if not isinstance(entry, dict):
        return None, None
    if entry.get("type") != USAGE_ENTRY_TYPE:
        return (None, "invalid_usage_envelope") if looks_usage else (None, None)
    if entry.get("customType") != USAGE_CUSTOM_TYPE:
        nested = entry.get("data")
        if isinstance(nested, dict) and nested.get("kind") == "raw":
            return None, "non_usage_v1_raw"
        return None, None
    data = entry.get("data")
    if not isinstance(data, dict) or not _exact_version(data.get("version")):
        return None, "invalid_usage_envelope"
    return data, None


def _parse_start(data: dict[str, Any], *, line_ordinal: int) -> dict[str, Any] | None:
    if data.get("kind") != "start":
        return None
    turn_id = data.get("turnId")
    session_id, anchor_id = _origin_ids(data)
    if not isinstance(turn_id, str) or not turn_id.strip() or not session_id or not anchor_id:
        return None
    provider, model_id = _start_model_identity(data)
    return {
        "line_ordinal": line_ordinal,
        "turnId": turn_id,
        "sessionId": session_id,
        "anchorId": anchor_id,
        "provider": provider,
        "model_id": model_id,
    }


def _parse_raw(data: dict[str, Any], *, line_ordinal: int) -> dict[str, Any] | None:
    if data.get("kind") != "raw":
        return None
    turn_id = data.get("turnId")
    session_id, anchor_id = _origin_ids(data)
    if not isinstance(turn_id, str) or not turn_id.strip() or not session_id or not anchor_id:
        return None
    corrected = data.get("corrected")
    if not isinstance(corrected, dict):
        return None
    comps = _usage_components_block(corrected, allow_reasoning=True)
    if not comps:
        return None
    return {**comps, "line_ordinal": line_ordinal, "sessionId": session_id, "turnId": turn_id, "anchorId": anchor_id}


def _binding_ok(start: dict[str, Any], raw: dict[str, Any]) -> bool:
    return (
        start["turnId"] == raw["turnId"]
        and start["sessionId"] == raw["sessionId"]
        and start["anchorId"] == raw["anchorId"]
        and start["line_ordinal"] < raw["line_ordinal"]
    )


def _empty_scan() -> dict[str, Any]:
    return {
        "billing_usage_status": "missing_file",
        "billing_receipt": None,
        "billing_receipt_source": None,
        "billing_spend_status": "unknown",
        "message_ends": [],
        "raw_events": [],
        "accounting_complete": False,
        "journal_truncated": False,
        "ambiguous_reason": None,
        "session_ids": [],
        "pi_session_id": None,
        "assistant_decision_text": None,
        "assistant_decision_ok": False,
        "assistant_decision_reason": None,
    }


def _message_role(event: dict[str, Any]) -> str | None:
    msg = event.get("message")
    if not isinstance(msg, dict):
        return None
    role = msg.get("role")
    return role if isinstance(role, str) and role else None


def _session_id_matches_pi(pi_session_id: str | None, session_id: str) -> bool:
    return pi_session_id is None or pi_session_id == session_id


class RuntimeEventScanner:
    """Incremental JSONL scanner; never raises — use finalize() for terminal accounting."""

    def __init__(self, *, requested_model: str | None = None) -> None:
        self.expected_provider, self.expected_model_id = _split_requested_model(requested_model)
        self.start: dict[str, Any] | None = None
        self.raw: dict[str, Any] | None = None
        self.assistant: dict[str, Any] | None = None
        self.usage_origin: dict[str, Any] | None = None
        self.reject: str | None = None
        self.open_assistant = 0
        self.open_turn = 0
        self.closed_turn = 0
        self.session_ids: set[str] = set()
        self.pi_session_id: str | None = None
        self.line_ordinal = 0
        self._saw_journal_line = False

    def fail(self, reason: str) -> None:
        self.reject = self.reject or reason

    def feed_line(self, line: str) -> None:
        try:
            self._feed_line_inner(line)
        except Exception:
            self.fail("malformed_event")

    def feed_bytes(self, chunk: bytes) -> None:
        try:
            text = chunk.decode("utf-8")
        except UnicodeDecodeError:
            self.fail("truncated_journal")
            return
        for line in text.splitlines():
            self.feed_line(line)

    def _feed_line_inner(self, line: str) -> None:
        stripped = line.strip()
        if not stripped:
            return
        if _diagnostic_journal_line(stripped):
            return
        self._saw_journal_line = True
        try:
            event = json.loads(stripped)
        except json.JSONDecodeError:
            self.fail("truncated_journal")
            self.line_ordinal += 1
            return
        if not isinstance(event, dict):
            self.fail("malformed_event")
            self.line_ordinal += 1
            return

        event_type = event.get("type")
        if not isinstance(event_type, str) or not event_type:
            self.fail("malformed_event")
            self.line_ordinal += 1
            return

        session_id = _pi_session_line_id(event)
        if session_id is not None:
            if self.pi_session_id is None:
                self.pi_session_id = session_id
            elif self.pi_session_id != session_id:
                self.fail("multiple_pi_sessions")

        if event_type in RETRY_EVENT_TYPES:
            self.fail("retry_indicated")
        elif event_type == "agent_end" and "willRetry" in event:
            will_retry = event.get("willRetry")
            if will_retry is True:
                self.fail("retry_indicated")
            elif will_retry is not False:
                self.fail("malformed_event")

        if event_type == "turn_start":
            if self.open_turn or self.closed_turn:
                self.fail("extra_turn")
            self.open_turn = 1
        elif event_type == "turn_end":
            if self.open_turn != 1 or _message_role(event) is None:
                self.fail("extra_turn" if self.open_turn != 1 else "malformed_event")
            else:
                self.open_turn = 0
                self.closed_turn = 1

        if event_type in ("message_start", "message_end"):
            role = _message_role(event)
            if role is None:
                self.fail("malformed_event")
            elif event_type == "message_start" and role == "assistant":
                self.open_assistant += 1

        me = _assistant_from_event(event, line_ordinal=self.line_ordinal)
        if me is not None:
            msg = event.get("message")
            content = msg.get("content") if isinstance(msg, dict) else None
            has_text = isinstance(content, list) and any(
                isinstance(block, dict)
                and block.get("type") == "text"
                and isinstance(block.get("text"), str)
                and block.get("text")
                for block in content
            )
            if not has_text:
                self.fail("assistant_without_content")
            if self.open_assistant > 0:
                self.open_assistant -= 1
            if self.assistant is not None:
                self.fail("multiple_assistant_turns")
            else:
                self.assistant = me
                if me["stop_class"] == "unsupported":
                    self.fail("unsupported_stop_reason")
                elif me["stop_class"] == "normal" and not _identity_required(
                    provider=me.get("provider"),
                    model_id=me.get("model_id"),
                    expected_provider=self.expected_provider,
                    expected_model_id=self.expected_model_id,
                ):
                    self.fail("identity_mismatch")
                elif me.get("usage_status") == "invalid_usage":
                    self.fail("invalid_assistant_usage")

        origin = _usage_origin_data(event)
        if origin is not None:
            origin["line_ordinal"] = self.line_ordinal
            if self.usage_origin is not None:
                self.fail("multiple_usage_origins")
            elif not _session_id_matches_pi(self.pi_session_id, origin["sessionId"]):
                self.fail("foreign_session_receipt")
            else:
                self.usage_origin = origin
                self.session_ids.add(origin["sessionId"])

        data, usage_reject = _usage_data(event)
        if usage_reject:
            self.fail("invalid_raw_event")
        elif isinstance(data, dict):
            kind = data.get("kind")
            if kind == "start":
                parsed = _parse_start(data, line_ordinal=self.line_ordinal)
                if not parsed:
                    self.fail("invalid_raw_event")
                elif not _session_id_matches_pi(self.pi_session_id, parsed["sessionId"]):
                    self.fail("foreign_session_receipt")
                elif self.usage_origin is not None and (
                    parsed["turnId"] != self.usage_origin["turnId"]
                    or parsed["sessionId"] != self.usage_origin["sessionId"]
                ):
                    self.fail("raw_turn_session_mismatch")
                elif self.start is not None:
                    self.fail("multiple_usage_starts")
                else:
                    self.start = parsed
                    self.session_ids.add(parsed["sessionId"])
                    if not _identity_required(
                        provider=parsed.get("provider"),
                        model_id=parsed.get("model_id"),
                        expected_provider=self.expected_provider,
                        expected_model_id=self.expected_model_id,
                    ):
                        self.fail("identity_mismatch")
            elif kind == "raw":
                parsed_raw = _parse_raw(data, line_ordinal=self.line_ordinal)
                if not parsed_raw:
                    self.fail("invalid_raw_event")
                elif not _session_id_matches_pi(self.pi_session_id, parsed_raw["sessionId"]):
                    self.fail("foreign_session_receipt")
                elif self.raw is not None:
                    self.fail("multiple_positive_raw_receipts")
                else:
                    self.raw = parsed_raw
                    self.session_ids.add(parsed_raw["sessionId"])
            elif kind is not None and isinstance(data.get("corrected"), dict):
                self.fail("invalid_raw_event")

        self.line_ordinal += 1

    def finalize(self) -> dict[str, Any]:
        if self.open_turn:
            self.fail("unclosed_turn")
        if self.open_assistant > 0:
            self.fail("unfinished_assistant_turn")

        if self.raw is not None:
            if self.start is None or not _binding_ok(self.start, self.raw):
                self.fail("invalid_raw_event" if self.start is None else "raw_turn_session_mismatch")
            elif self.usage_origin is not None and (
                self.start["turnId"] != self.usage_origin["turnId"]
                or self.start["sessionId"] != self.usage_origin["sessionId"]
            ):
                self.fail("raw_turn_session_mismatch")

        receipt: dict[str, int] | None = None
        source: str | None = None
        if self.reject is None:
            raw_receipt = {k: self.raw[k] for k in RECEIPT_KEYS} if self.raw is not None else None
            asst_receipt = self.assistant.get("usage") if self.assistant else None
            if raw_receipt is not None:
                if asst_receipt is not None and asst_receipt != raw_receipt:
                    self.fail("conflicting_usage_components")
                else:
                    receipt = raw_receipt
                    source = "raw"
            elif (
                self.assistant is not None
                and asst_receipt is not None
                and self.assistant.get("stop_class") == "normal"
            ):
                receipt = dict(asst_receipt)
                source = "message_end_assistant"

        reject = self.reject
        if reject is not None:
            decision_reason = reject
            decision_text = None
            decision_ok = False
        elif self.assistant is None:
            decision_reason = "no_assistant_turn"
            decision_text = None
            decision_ok = False
        elif self.assistant.get("stop_class") == "abnormal":
            decision_reason = "assistant_error_payload"
            decision_text = None
            decision_ok = False
        else:
            decision_reason = None
            decision_text = self.assistant.get("text") or ""
            decision_ok = True

        message_ends = []
        if self.assistant is not None:
            message_ends.append({k: v for k, v in self.assistant.items() if k != "stop_class"})
        accounting_complete = bool(receipt) and reject is None
        spend_status = "confirmed" if accounting_complete else "unknown"
        out = _empty_scan()
        if not self._saw_journal_line and self.line_ordinal == 0 and self.reject is None:
            return out
        out.update(
            {
                "billing_usage_status": "ok" if receipt is not None and reject is None else "no_positive_usage",
                "billing_receipt": receipt if reject is None else None,
                "billing_receipt_source": source if reject is None else None,
                "billing_spend_status": spend_status,
                "message_ends": message_ends,
                "raw_events": [self.raw] if self.raw is not None else [],
                "accounting_complete": accounting_complete,
                "journal_truncated": reject == "truncated_journal",
                "ambiguous_reason": reject,
                "session_ids": sorted(self.session_ids),
                "pi_session_id": self.pi_session_id,
                "assistant_decision_text": decision_text,
                "assistant_decision_ok": decision_ok,
                "assistant_decision_reason": decision_reason,
            }
        )
        return out


def scan_runtime_events_file(
    path: Path,
    *,
    requested_model: str | None = None,
) -> dict[str, Any]:
    """Fail-closed accounting for one runner attempt journal (single-pass)."""
    if not path.is_file():
        return _empty_scan()
    scanner = RuntimeEventScanner(requested_model=requested_model)
    try:
        text = path.read_bytes().decode("utf-8")
    except UnicodeDecodeError:
        scanner.fail("truncated_journal")
        return scanner.finalize()
    for line in text.splitlines():
        scanner.feed_line(line)
    return scanner.finalize()

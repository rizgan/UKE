"""OpenRouter chat/completions infer (stdlib urllib, one shot, no retries)."""

from __future__ import annotations

import hashlib
import json
import math
import sys
from http.client import HTTPException
import os
import re
import urllib.error
import urllib.request
from pathlib import Path
from typing import Any, Callable

from . import SYSTEM, decode_decision
from .metering import mark_attempt_terminal, preregister_attempt, reserve_attempt_dir
from .research_gate import closed_bench_enabled

InferFn = Callable[[str | int, str, bool, bool], dict[str, Any]]

OPENROUTER_CHAT_COMPLETIONS_URL = "https://openrouter.ai/api/v1/chat/completions"
_ENV_API_KEY = "OPENROUTER_API_KEY"
_BAD_SELECTOR = re.compile(r"[:@]|(?:^|/)openrouter/|\bauto\b|(?:^|/)presets/|(?:^|/)variants/", re.I)
_PLUGINS_OFF = (
    {"id": "web", "enabled": False},
    {"id": "context-compression", "enabled": False},
    {"id": "response-healing", "enabled": False},
)
_MAX_FINITE_COST = sys.float_info.max


def _valid_generation_id(value: Any) -> bool:
    return isinstance(value, str) and bool(value.strip())


def _cost_acceptable(cost: Any) -> bool:
    if type(cost) is bool:
        return False
    if type(cost) is float:
        return math.isfinite(cost) and 0 <= cost <= _MAX_FINITE_COST
    if type(cost) is int:
        if cost < 0:
            return False
        return cost <= int(_MAX_FINITE_COST)
    return False


def _nn_int(value: Any) -> int | None:
    if isinstance(value, bool) or value is None:
        return None
    return value if isinstance(value, int) and value >= 0 else None


def _assert_selector(name: str, value: str) -> str:
    if not isinstance(value, str) or not value.strip():
        raise ValueError(f"{name} must be a non-empty string")
    text = value.strip()
    if _BAD_SELECTOR.search(text):
        raise ValueError(f"forbidden {name} selector: {value!r}")
    slug = r"[A-Za-z0-9][A-Za-z0-9._-]*"
    pattern = f"{slug}/{slug}" if name == "model" else slug
    if not re.fullmatch(pattern, text) or text.lower().startswith("openrouter/"):
        raise ValueError(f"{name} must be an explicit slug")
    return text


def _messages(prompt: str) -> list[dict[str, str]]:
    user = prompt
    if prompt.startswith(SYSTEM):
        tail = prompt[len(SYSTEM) :]
        if tail.startswith("\r\n"):
            user = tail[2:]
        elif tail.startswith("\n"):
            user = tail[1:]
        else:
            user = tail
    return [{"role": "system", "content": SYSTEM}, {"role": "user", "content": user}]


def _build_body(*, model: str, provider: str, prompt: str, max_tokens: int) -> dict[str, Any]:
    model = _assert_selector("model", model)
    provider = _assert_selector("provider", provider)
    return {
        "model": model,
        "messages": _messages(prompt),
        "max_tokens": max_tokens,
        "stream": False,
        "transforms": [],
        "plugins": list(_PLUGINS_OFF),
        "provider": {"order": [provider], "only": [provider], "allow_fallbacks": False, "require_parameters": True},
    }


def _usage_receipt(usage: Any) -> tuple[dict[str, Any] | None, str | None]:
    if not isinstance(usage, dict):
        return None, "usage_missing"
    total, prompt_t, completion_t = (
        _nn_int(usage.get("total_tokens")),
        _nn_int(usage.get("prompt_tokens")),
        _nn_int(usage.get("completion_tokens")),
    )
    if None in (total, prompt_t, completion_t) or prompt_t + completion_t != total:
        return None, "usage_incomplete"
    details = usage.get("prompt_tokens_details")
    if not isinstance(details, dict) or "cached_tokens" not in details:
        return None, "cached_tokens_missing"
    cache_read = _nn_int(details.get("cached_tokens"))
    if cache_read is None or cache_read > prompt_t:
        return None, "cache_read_invalid"
    cache_write = _nn_int(details.get("cache_write_tokens"))
    if cache_write is None or cache_read + cache_write > prompt_t:
        return None, "cache_write_invalid"
    input_t = prompt_t - cache_read - cache_write
    comp_details = usage.get("completion_tokens_details")
    reasoning = None
    if isinstance(comp_details, dict) and "reasoning_tokens" in comp_details:
        reasoning = _nn_int(comp_details.get("reasoning_tokens"))
        if reasoning is None or reasoning > completion_t:
            return None, "reasoning_invalid"
    if input_t + completion_t + cache_read + cache_write != total:
        return None, "usage_component_sum_mismatch"
    receipt: dict[str, Any] = {
        "transport": "openrouter_chat_completions",
        "totalTokens": total,
        "inputTokens": input_t,
        "outputTokens": completion_t,
        "cacheReadTokens": cache_read,
        "cacheWriteTokens": cache_write,
        "usage_raw": dict(usage),
        "server_control_certified": False,
    }
    if reasoning is not None:
        receipt["reasoningTokens"] = reasoning
    cost = usage.get("cost")
    if not _cost_acceptable(cost):
        return receipt, "cost_missing_or_invalid"
    receipt["cost"] = cost
    return receipt, None


class _NoRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, req, fp, code, msg, headers, newurl):
        raise RuntimeError(f"HTTP redirect {code} forbidden")


def _urllib_post(body_bytes: bytes, *, api_key: str, timeout: float) -> tuple[int, bytes]:
    opener = urllib.request.build_opener(_NoRedirect(), urllib.request.ProxyHandler({}))
    req = urllib.request.Request(
        OPENROUTER_CHAT_COMPLETIONS_URL,
        data=body_bytes,
        method="POST",
        headers={
            "Accept": "application/json",
            "Content-Type": "application/json",
            "Authorization": f"Bearer {api_key}",
        },
    )
    try:
        with opener.open(req, timeout=timeout) as resp:
            return resp.status, resp.read()
    except urllib.error.HTTPError as exc:
        return exc.code, exc.read()


def openrouter_turn(*, model: str, provider: str, attempt_root: Path, step: str | int,
                    prompt: str, can_answer: bool, final: bool, max_tokens: int = 1024,
                    timeout: float = 120.0, temperature: float | None = None,
                    seed: int | None = None) -> dict[str, Any]:
    if closed_bench_enabled():
        raise RuntimeError("openrouter_unavailable_in_closed_research")
    if not (type(step) is int and step >= 0 or step == "final"):
        raise ValueError("invalid research step")
    if type(max_tokens) is not int or max_tokens < 1:
        raise ValueError("max_tokens must be a positive integer")
    key = os.environ.get(_ENV_API_KEY, "").strip()
    if not key:
        raise RuntimeError(f"{_ENV_API_KEY} is not set")
    if any(key in field for field in (model, provider, prompt)):
        raise ValueError("credential found in request data")
    body = _build_body(model=model, provider=provider, prompt=prompt, max_tokens=max_tokens)
    if temperature is not None:
        if type(temperature) not in (int, float) or not 0 <= temperature <= 2:
            raise ValueError("temperature must be between 0 and 2")
        body["temperature"] = temperature
    if seed is not None:
        if type(seed) is not int:
            raise ValueError("seed must be an integer")
        body["seed"] = seed
    data = json.dumps(body, separators=(",", ":"), sort_keys=True).encode("utf-8")
    digest = hashlib.sha256(data).hexdigest()
    directory = reserve_attempt_dir(attempt_root, step)
    budget = preregister_attempt(directory, model=model, step=step, final=final)
    budget.system_path.write_bytes(SYSTEM.encode())
    budget.input_path.write_bytes(body["messages"][1]["content"].encode())
    (directory / "openrouter_request_public.json").write_bytes(data)
    (directory / "openrouter_request_public.sha256").write_text(digest, encoding="ascii")
    manifest = json.loads(budget.preregister_path.read_bytes())
    manifest.update(transport="openrouter", request_body_sha256=digest, provider=provider,
                    openrouter_endpoint=OPENROUTER_CHAT_COMPLETIONS_URL,
                    accounting_complete=False, billing_spend_status="unknown",
                    server_control_certified=False)
    budget.preregister_path.write_text(json.dumps(manifest, indent=2), encoding="utf-8")
    try:
        status, raw = _urllib_post(data, api_key=key, timeout=timeout)
    except (OSError, HTTPException, RuntimeError):
        mark_attempt_terminal(budget, status="failed", outcome="transport_error")
        raise RuntimeError("OpenRouter transport error; spend unknown") from None

    key_echoed = key.encode() in raw
    raw = raw.replace(key.encode(), b"[REDACTED]")
    (directory / "openrouter_response_raw.bin").write_bytes(raw)
    try:
        response = json.loads(raw.decode("utf-8"))
    except (UnicodeError, ValueError):
        response = None
    if not isinstance(response, dict):
        mark_attempt_terminal(budget, status="failed", outcome="malformed_response",
                              extra={"http_status": status})
        raise RuntimeError("invalid OpenRouter response; spend unknown")
    choices_raw = response.get("choices")
    choice_raw = (
        choices_raw[0]
        if isinstance(choices_raw, list) and len(choices_raw) == 1 and isinstance(choices_raw[0], dict)
        else {}
    )
    message_raw = choice_raw.get("message")
    assistant_content = (
        message_raw.get("content")
        if isinstance(message_raw, dict) and isinstance(message_raw.get("content"), str)
        else None
    )
    # JSON escapes may decode to the credential even when the raw body did not contain it.
    if key in json.dumps(response, ensure_ascii=False):
        key_echoed = True
        response = json.loads(json.dumps(response, ensure_ascii=False).replace(key, "[REDACTED]"))
        (directory / "openrouter_response_raw.bin").write_text(json.dumps(response), encoding="utf-8")
    receipt, usage_error = _usage_receipt(response.get("usage"))
    if receipt is not None:
        (directory / "openrouter_billing_receipt.json").write_text(json.dumps(receipt), encoding="utf-8")
    actual_provider = response.get("provider")
    generation = response.get("id")
    choices = response.get("choices")
    choice = choices[0] if isinstance(choices, list) and len(choices) == 1 and isinstance(choices[0], dict) else {}
    message = choice.get("message")
    decision = None
    if status != 200 or response.get("error") or choice.get("error"):
        outcome = "provider_error"
    elif not _valid_generation_id(generation):
        outcome = "completion_id_missing"
    elif response.get("model") != body["model"]:
        outcome = "model_mismatch"
    elif not isinstance(actual_provider, str) or actual_provider.casefold() != provider.casefold():
        outcome = "provider_mismatch"
    elif choice.get("finish_reason") != "stop":
        outcome = "finish_reason_not_stop"
    elif key_echoed:
        outcome = "credential_in_decision"
    elif usage_error:
        outcome = usage_error
    elif (isinstance(message, dict) and message.get("role") == "assistant"
          and not any(message.get(field) for field in ("tool_calls", "function_call", "annotations", "refusal"))
          and isinstance(assistant_content, str)):
        decision = decode_decision(assistant_content, can_answer, final)
        if decision is not None and key in json.dumps(decision, ensure_ascii=False):
            decision = None
            outcome = "credential_in_decision"
            message["content"] = "[REDACTED]"
            (directory / "openrouter_response_raw.bin").write_bytes(json.dumps(response).encode())
        else:
            outcome = "success" if decision else "invalid_decision"
    else:
        outcome = "invalid_decision"
    gen_ok = _valid_generation_id(generation)
    mark_attempt_terminal(budget, outcome=outcome, status="completed" if decision else "failed",
                          extra={"http_status": status, "completion_id": generation,
                                 "actual_model": response.get("model"), "actual_provider": actual_provider,
                                 "billing_receipt": receipt, "billing_usage_status": usage_error or "ok",
                                 "accounting_complete": not usage_error and gen_ok,
                                 "billing_spend_status": "known" if not usage_error and gen_ok else "unknown"})
    if decision is None:
        raise RuntimeError(f"OpenRouter attempt rejected: {outcome}")
    return decision


def make_openrouter_infer(
    model: str,
    provider: str,
    attempt_root: Path,
    *,
    max_tokens: int = 1024,
    timeout: float = 120.0,
    temperature: float | None = None,
    seed: int | None = None,
) -> InferFn:
    def infer(step: str | int, prompt: str, can_answer: bool, final: bool) -> dict[str, Any]:
        return openrouter_turn(
            model=model,
            provider=provider,
            attempt_root=attempt_root,
            step=step,
            prompt=prompt,
            can_answer=can_answer,
            final=final,
            max_tokens=max_tokens,
            timeout=timeout,
            temperature=temperature,
            seed=seed,
        )

    return infer

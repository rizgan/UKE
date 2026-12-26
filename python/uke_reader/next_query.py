"""Follow-up query generator for `uke search --follow-ups N` (local LLM first, cloud fallback).

Reads {"question": str, "passages": [{"title", "text"}]} on stdin, writes
{"status": "query"|"stop"|"unavailable", "query"?, "provider"?, "cost_usd"?, "error"?}.

Local: an OpenAI-compatible server (llama.cpp) at UKE_FOLLOWUP_LOCAL_URL, else UKE_LLM_BASE_URL.
It is skipped when every llama.cpp slot is busy, unreachable, or slower than
UKE_FOLLOWUP_LOCAL_TIMEOUT seconds (default 30; a model squeezed out of GPU memory by another job
answers in minutes, not seconds). Cloud (paid): OpenRouter gpt-oss-120b on DeepInfra, only with the
owner's explicit opt-in UKE_FOLLOWUP_CLOUD=1, a key (OPENROUTER_API_KEY or UKE_FOLLOWUP_DPAPI_FILE),
and while the day's spend in the ledger stays under UKE_CLOUD_DAILY_USD (default 3). The ledger is
one per user (UKE_CLOUD_LEDGER, default ~/.uke/cloud-ledger.sqlite), so every checkout and process
shares the same cap. Requests never follow redirects, so the key cannot be forwarded elsewhere.
"""

import json
import os
import sqlite3
import sys
import time
import urllib.error
import urllib.request
from contextlib import closing
from datetime import date
from decimal import Decimal
from pathlib import Path

from .followup import PROMPT, NoRedirect, provider_key, validate_query

UNITS = 10_000_000_000  # ledger amounts are integer units of 10^-10 USD
RESERVATION = 19_087_360  # worst case of one call under max_price and the token caps below
CLOUD_URL = "https://openrouter.ai/api/v1/chat/completions"
CLOUD_MODEL = "openai/gpt-oss-120b"
SCHEMA = {"type": "object", "properties": {"query": {"type": "string"}},
          "required": ["query"], "additionalProperties": False}


OPENER = urllib.request.build_opener(NoRedirect())


class Busy(Exception):
    pass


def prompt_for(question, passages):
    rows = [dict(title=p.get("title", ""), text=p.get("text", ""), id=i) for i, p in enumerate(passages)]
    prompt = PROMPT + "\n" + json.dumps(dict(input=question, passages=rows), ensure_ascii=False)
    if len(prompt.encode("utf-8")) > 16_000:
        raise ValueError("prompt too large")
    return prompt


def parse(content):
    query = validate_query(json.loads(content)["query"])
    return {"status": "stop"} if query.upper() == "STOP" else {"status": "query", "query": query}


def post(url, body, timeout, headers=()):
    req = urllib.request.Request(url, data=json.dumps(body).encode("utf-8"),
                                 headers={"Content-Type": "application/json", **dict(headers)})
    with OPENER.open(req, timeout=timeout) as reply:
        raw = reply.read(2_000_001)
    if len(raw) > 2_000_000:
        raise ValueError("response too large")
    return json.loads(raw, parse_float=Decimal)


def local_base():
    return (os.environ.get("UKE_FOLLOWUP_LOCAL_URL") or os.environ.get("UKE_LLM_BASE_URL")
            or "http://127.0.0.1:28742/v1").rstrip("/")


def slots_busy(base):
    """True when llama.cpp reports every slot processing; unknown counts as free."""
    root = base[:-3] if base.endswith("/v1") else base
    try:
        with OPENER.open(root + "/slots", timeout=2) as reply:
            slots = json.loads(reply.read(200_000))
    except (OSError, ValueError):
        return False
    return isinstance(slots, list) and bool(slots) and all(s.get("is_processing") for s in slots)


def ask_local(prompt):
    base = local_base()
    if slots_busy(base):
        raise Busy("local slots busy")
    body = {"model": os.environ.get("UKE_FOLLOWUP_LOCAL_MODEL") or os.environ.get("UKE_LLM_MODEL") or "local",
            "messages": [{"role": "user", "content": prompt}], "temperature": 0, "max_tokens": 200,
            "response_format": {"type": "json_schema",
                                "json_schema": {"name": "query", "strict": True, "schema": SCHEMA}}}
    timeout = float(os.environ.get("UKE_FOLLOWUP_LOCAL_TIMEOUT", "30"))
    try:
        response = post(base + "/chat/completions", body, timeout)
    except (OSError, ValueError) as error:  # refused, timeout, HTTP 5xx, bad JSON
        raise Busy(type(error).__name__) from None
    return parse(response["choices"][0]["message"]["content"])


def ledger_path():
    explicit = os.environ.get("UKE_CLOUD_LEDGER")
    path = Path(explicit) if explicit else Path.home() / ".uke" / "cloud-ledger.sqlite"
    path.parent.mkdir(parents=True, exist_ok=True)
    return path


def daily_cap_units():
    return int(Decimal(os.environ.get("UKE_CLOUD_DAILY_USD", "3")) * UNITS)


def connect(path):
    db = sqlite3.connect(path, timeout=30, isolation_level=None)
    db.execute("""CREATE TABLE IF NOT EXISTS cloud_call (
        id INTEGER PRIMARY KEY, day TEXT NOT NULL, reserved_units INTEGER NOT NULL,
        cost_units INTEGER, receipt_invalid INTEGER NOT NULL DEFAULT 0)""")
    return db


def reserve(path, today):
    with closing(connect(path)) as db:
        db.execute("BEGIN IMMEDIATE")
        try:
            spent, invalid = db.execute(
                "SELECT COALESCE(SUM(COALESCE(cost_units, reserved_units)), 0), "
                "COALESCE(MAX(receipt_invalid), 0) FROM cloud_call WHERE day=?", (today,)).fetchone()
            if invalid or spent + RESERVATION > daily_cap_units():
                raise Busy("cloud daily budget exhausted")
            attempt = db.execute("INSERT INTO cloud_call(day, reserved_units) VALUES (?, ?)",
                                 (today, RESERVATION)).lastrowid
            db.execute("COMMIT")
            return attempt
        except BaseException:
            db.execute("ROLLBACK")
            raise


def settle(path, attempt, response):
    """Record the provider-reported cost; an unverifiable receipt keeps the reservation and
    blocks the cloud for the rest of the day."""
    try:
        usage = response["usage"]
        cost = Decimal(str(usage["cost"]))
        units = cost * UNITS
        if not (response.get("provider") == "DeepInfra" and response.get("model") == CLOUD_MODEL
                and cost.is_finite() and 0 <= units <= RESERVATION):
            raise ValueError("invalid receipt")
    except (ArithmeticError, KeyError, TypeError, ValueError):
        with closing(connect(path)) as db:
            db.execute("UPDATE cloud_call SET receipt_invalid=1 WHERE id=?", (attempt,))
        raise ValueError("unverified provider receipt") from None
    with closing(connect(path)) as db:
        db.execute("UPDATE cloud_call SET cost_units=? WHERE id=?",
                   (int(units.to_integral_value(rounding="ROUND_CEILING")), attempt))
    return str(cost)


def ask_cloud(prompt, key=None, today=None):
    if os.environ.get("UKE_FOLLOWUP_CLOUD") != "1":
        raise Busy("cloud not enabled (UKE_FOLLOWUP_CLOUD=1)")
    key = key or provider_key()
    if not key:
        raise Busy("no cloud credential")
    if key in prompt:
        raise ValueError("invalid prompt envelope")
    path = ledger_path()
    attempt = reserve(path, today or date.today().isoformat())
    body = {
        "model": CLOUD_MODEL, "messages": [{"role": "user", "content": prompt}],
        "temperature": 0, "max_tokens": 4096, "reasoning": {"effort": "low"},
        "response_format": {"type": "json_schema",
                            "json_schema": {"name": "query", "strict": True, "schema": SCHEMA}},
        "usage": {"include": True}, "transforms": [],
        "provider": {"only": ["deepinfra/bf16"], "allow_fallbacks": False, "require_parameters": True,
                     "max_price": {"prompt": .037, "completion": .17}},
    }
    # On failure there is no receipt: the reservation stays counted against today's cap.
    response = post(CLOUD_URL, body, 45, {"Authorization": f"Bearer {key}"})
    if key.encode() in json.dumps(response, default=str).encode():
        raise ValueError("invalid response")
    cost = settle(path, attempt, response)
    choice = response["choices"][0]
    if choice.get("finish_reason") != "stop":
        raise ValueError("incomplete cloud response")
    return {**parse(choice["message"]["content"]), "cost_usd": cost}


def next_query(question, passages):
    prompt = prompt_for(question, passages)
    reasons = []
    for provider, ask in (("local", ask_local), ("cloud", ask_cloud)):
        started = time.monotonic()
        try:
            result = ask(prompt)
            return {**result, "provider": provider, "seconds": round(time.monotonic() - started, 1)}
        except Busy as why:
            reasons.append(f"{provider}: {why}")
        except Exception as error:  # keep prompts, bodies and credentials out of the output
            reasons.append(f"{provider}: {type(error).__name__}")
    return {"status": "unavailable", "error": "; ".join(reasons)}


def main():
    data = json.load(sys.stdin.buffer)
    result = next_query(data["question"], data.get("passages", []))
    sys.stdout.buffer.write(json.dumps(result, ensure_ascii=False).encode("utf-8"))


if __name__ == "__main__":
    main()

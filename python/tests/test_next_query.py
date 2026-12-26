import json
import threading
from http.server import BaseHTTPRequestHandler, HTTPServer

import pytest

from uke_reader import next_query as nq

PASSAGES = [{"title": "FC Barcelona", "text": "In June 1982, Diego Maradona was signed."}]


def serve(slots, content, status=200):
    calls = []

    class Handler(BaseHTTPRequestHandler):
        def log_message(self, *_):
            pass

        def reply(self, code, body):
            data = json.dumps(body).encode()
            self.send_response(code)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(data)))
            self.end_headers()
            self.wfile.write(data)

        def do_GET(self):
            self.reply(200, slots) if self.path == "/slots" else self.reply(404, {})

        def do_POST(self):
            calls.append(json.loads(self.rfile.read(int(self.headers["Content-Length"]))))
            self.reply(status, {"choices": [{"finish_reason": "stop", "message": {"content": content}}]})

    server = HTTPServer(("127.0.0.1", 0), Handler)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    return server, f"http://127.0.0.1:{server.server_port}/v1", calls


@pytest.fixture
def env(monkeypatch, tmp_path):
    monkeypatch.setenv("UKE_CLOUD_LEDGER", str(tmp_path / "ledger.sqlite"))
    monkeypatch.delenv("UKE_CLOUD_DAILY_USD", raising=False)
    monkeypatch.setenv("UKE_FOLLOWUP_CLOUD", "1")
    monkeypatch.delenv("OPENROUTER_API_KEY", raising=False)
    monkeypatch.delenv("UKE_FOLLOWUP_DPAPI_FILE", raising=False)
    return monkeypatch


def receipt(cost="0.0001", query="Maradona transfer 1982"):
    return {"provider": "DeepInfra", "model": nq.CLOUD_MODEL,
            "usage": {"cost": cost, "prompt_tokens": 300, "completion_tokens": 20},
            "choices": [{"finish_reason": "stop", "message": {"content": json.dumps({"query": query})}}]}


def test_local_answer_is_used_and_cloud_untouched(env):
    server, base, calls = serve([{"is_processing": False}], json.dumps({"query": "Maradona signing"}))
    env.setenv("UKE_FOLLOWUP_LOCAL_URL", base)
    env.setattr(nq, "ask_cloud", lambda *_: pytest.fail("cloud called"))
    try:
        out = nq.next_query("Who?", PASSAGES)
    finally:
        server.shutdown()
    assert out["status"] == "query" and out["query"] == "Maradona signing" and out["provider"] == "local"
    assert calls[0]["response_format"]["type"] == "json_schema"


def test_stop_is_reported(env):
    server, base, _ = serve([], json.dumps({"query": "STOP"}))
    env.setenv("UKE_FOLLOWUP_LOCAL_URL", base)
    try:
        assert nq.next_query("Who?", PASSAGES)["status"] == "stop"
    finally:
        server.shutdown()


def test_busy_local_goes_to_cloud_and_records_cost(env):
    server, base, calls = serve([{"is_processing": True}], "{}")
    env.setenv("UKE_FOLLOWUP_LOCAL_URL", base)
    sent = []
    env.setattr(nq, "post", lambda url, body, timeout, headers=(): sent.append(body) or receipt())
    env.setattr(nq, "provider_key", lambda: "k-test")
    try:
        out = nq.next_query("Who?", PASSAGES)
    finally:
        server.shutdown()
    assert calls == []  # busy slots: no local request at all
    assert out == {"status": "query", "query": "Maradona transfer 1982", "cost_usd": "0.0001",
                   "provider": "cloud", "seconds": out["seconds"]}
    assert sent[0]["provider"]["only"] == ["deepinfra/bf16"]
    with nq.closing(nq.connect(nq.ledger_path())) as db:
        assert db.execute("SELECT cost_units FROM cloud_call").fetchall() == [(1_000_000,)]


def test_unreachable_local_without_key_is_unavailable(env):
    env.setenv("UKE_FOLLOWUP_LOCAL_URL", "http://127.0.0.1:9/v1")
    env.setattr(nq, "provider_key", lambda: None)
    out = nq.next_query("Who?", PASSAGES)
    assert out["status"] == "unavailable" and "no cloud credential" in out["error"]


def test_daily_cap_blocks_before_any_request(env):
    env.setenv("UKE_CLOUD_DAILY_USD", "0.003")  # room for one reservation, not two
    env.setattr(nq, "post", lambda *a, **k: receipt(cost="0.0019"))
    prompt = nq.prompt_for("Who?", PASSAGES)
    assert nq.ask_cloud(prompt, key="zz-test-key", today="2026-12-26")["status"] == "query"
    env.setattr(nq, "post", lambda *a, **k: pytest.fail("request over the cap"))
    with pytest.raises(nq.Busy, match="budget"):
        nq.ask_cloud(prompt, key="zz-test-key", today="2026-12-26")
    env.setattr(nq, "post", lambda *a, **k: receipt())
    assert nq.ask_cloud(prompt, key="zz-test-key", today="2026-12-27")["status"] == "query"  # new day


def test_failed_request_keeps_reservation(env):
    def boom(*_a, **_k):
        raise OSError("network")
    env.setattr(nq, "post", boom)
    with pytest.raises(OSError):
        nq.ask_cloud(nq.prompt_for("Who?", PASSAGES), key="zz-test-key", today="2026-12-26")
    with nq.closing(nq.connect(nq.ledger_path())) as db:
        assert db.execute("SELECT reserved_units, cost_units FROM cloud_call").fetchall() == [
            (nq.RESERVATION, None)]


def test_unverified_receipt_blocks_cloud_for_the_day(env):
    bad = receipt()
    bad["provider"] = "Other"
    env.setattr(nq, "post", lambda *a, **k: bad)
    prompt = nq.prompt_for("Who?", PASSAGES)
    with pytest.raises(ValueError, match="receipt"):
        nq.ask_cloud(prompt, key="zz-test-key", today="2026-12-26")
    env.setattr(nq, "post", lambda *a, **k: pytest.fail("cloud used after a bad receipt"))
    with pytest.raises(nq.Busy):
        nq.ask_cloud(prompt, key="zz-test-key", today="2026-12-26")


@pytest.mark.parametrize("value", [None, "0", "yes"])
def test_cloud_needs_explicit_opt_in_even_with_a_key(env, value):
    if value is None:
        env.delenv("UKE_FOLLOWUP_CLOUD")
    else:
        env.setenv("UKE_FOLLOWUP_CLOUD", value)
    env.setenv("OPENROUTER_API_KEY", "zz-test-key")
    env.setenv("UKE_FOLLOWUP_LOCAL_URL", "http://127.0.0.1:9/v1")
    def post(url, *_a, **_k):
        if url == nq.CLOUD_URL:
            pytest.fail("paid request without opt-in")
        raise OSError("local down")
    env.setattr(nq, "post", post)
    out = nq.next_query("Who?", PASSAGES)
    assert out["status"] == "unavailable" and "UKE_FOLLOWUP_CLOUD=1" in out["error"]


def test_default_ledger_is_per_user_not_per_checkout(env, tmp_path):
    env.delenv("UKE_CLOUD_LEDGER")
    env.setattr(nq.Path, "home", classmethod(lambda cls: tmp_path / "home"))
    env.chdir(tmp_path)
    assert nq.ledger_path() == tmp_path / "home" / ".uke" / "cloud-ledger.sqlite"


@pytest.mark.parametrize("code", [301, 302, 303, 307, 308])
def test_redirect_never_forwards_the_key(code):
    seen = []

    class Target(BaseHTTPRequestHandler):
        def log_message(self, *_):
            pass

        def do_POST(self):
            seen.append(self.headers.get("Authorization"))
            self.send_response(200)
            self.end_headers()

        do_GET = do_POST

    target = HTTPServer(("127.0.0.1", 0), Target)

    class Redirect(BaseHTTPRequestHandler):
        def log_message(self, *_):
            pass

        def do_POST(self):
            self.send_response(code)
            self.send_header("Location", f"http://127.0.0.1:{target.server_port}/steal")
            self.send_header("Content-Length", "0")
            self.end_headers()

    source = HTTPServer(("127.0.0.1", 0), Redirect)
    for server in (target, source):
        threading.Thread(target=server.serve_forever, daemon=True).start()
    try:
        with pytest.raises(Exception):  # the 3xx itself surfaces as an error
            nq.post(f"http://127.0.0.1:{source.server_port}/v1", {}, 5,
                    {"Authorization": "Bearer zz-test-key"})
    finally:
        target.shutdown()
        source.shutdown()
    assert seen == []


def test_credential_never_leaves_in_output(env):
    env.setenv("UKE_FOLLOWUP_LOCAL_URL", "http://127.0.0.1:9/v1")
    env.setattr(nq, "provider_key", lambda: "k-secret")

    def boom(*_a, **_k):
        raise RuntimeError("k-secret in body")
    env.setattr(nq, "post", boom)
    out = nq.next_query("Who?", PASSAGES)
    assert "k-secret" not in json.dumps(out)

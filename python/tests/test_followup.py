import os
import tempfile

import pytest
import tiktoken
from requests.exceptions import RequestException

from uke_reader.followup import choose, generate, validate_query


def test_frozen_reservation_noop_preserves_original_order(monkeypatch):
    # joint_pack verifies the cached file before calling tiktoken, so populate
    # the cache first and make tiktoken's default path explicit for joint_pack.
    if not os.getenv("TIKTOKEN_CACHE_DIR"):
        cache = os.getenv("DATA_GYM_CACHE_DIR") or os.path.join(tempfile.gettempdir(), "data-gym-cache")
        monkeypatch.setenv("TIKTOKEN_CACHE_DIR", cache)
    try:
        tiktoken.get_encoding("o200k_harmony")
    except (RequestException, FileNotFoundError) as exc:
        pytest.skip(f"Cannot load tiktoken o200k_harmony from cache or network ({type(exc).__name__})")

    original = [{"id": 0, "title": "Café", "text": "آزادی", "quote_uri": "a"}]
    assert choose("Who?", "Café", original, original)["status"] == "reservation_no_op"


def test_query_validation_matches_frozen_rule():
    assert validate_query(" STOP ") == "STOP"
    for text in ("", "word\nword", "x" * 241):
        with pytest.raises(ValueError):
            validate_query(text)


def test_missing_configuration_never_attempts_provider(monkeypatch):
    monkeypatch.delenv("UKE_FOLLOWUP_LEDGER", raising=False)
    assert generate("question", []) == {"status": "disabled"}


def test_generator_only_uses_its_own_provider_credential(monkeypatch):
    from uke_reader.followup import provider_key

    monkeypatch.delenv("OPENROUTER_API_KEY", raising=False)
    monkeypatch.delenv("UKE_FOLLOWUP_DPAPI_FILE", raising=False)
    monkeypatch.setenv("UKE_LLM_API_KEY", "different-provider")
    assert provider_key() is None
    monkeypatch.setenv("OPENROUTER_API_KEY", "generator-provider")
    assert provider_key() == "generator-provider"


def test_budget_reservation_and_receipt(monkeypatch, tmp_path):
    from uke_reader import followup
    from uke_reader.followup_transport import SharedGate

    monkeypatch.setattr(followup, "CEILING", followup.PRIOR + followup.RESERVATION)
    gate = SharedGate(tmp_path / "ledger.sqlite")
    attempt = followup.reserve(gate)
    with pytest.raises(RuntimeError, match="budget"):
        followup.reserve(gate)
    response = {
        "provider": "DeepInfra", "model": "openai/gpt-oss-120b",
        "usage": {"cost": 0, "prompt_tokens": 6, "completion_tokens": 3},
    }
    assert followup.settle(gate, attempt, response)["cost_usd"] == "0"
    attempt = followup.reserve(gate)
    with pytest.raises(ValueError, match="unverified"):
        followup.settle(gate, attempt, {**response, "provider": "other"})
    with pytest.raises(RuntimeError, match="budget"):
        followup.reserve(gate)

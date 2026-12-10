"""Offline OpenRouter infer tests (mock urllib POST, no live API)."""

from __future__ import annotations

import json
import os
import unittest
from pathlib import Path
from tempfile import TemporaryDirectory
from unittest.mock import patch

from uke_reader.context_allowance import sha256_bytes
from uke_reader.openrouter import (
    OPENROUTER_CHAT_COMPLETIONS_URL,
    make_openrouter_infer,
    openrouter_turn,
)


def _decision(**fields) -> str:
    return json.dumps({**fields})


def _usage(*, prompt: int = 12, completion: int = 6, cached: int = 3, cache_write: int = 1, cost=0.001):
    total = prompt + completion
    return {
        "prompt_tokens": prompt,
        "completion_tokens": completion,
        "total_tokens": total,
        "cost": cost,
        "prompt_tokens_details": {
            "cached_tokens": cached,
            "cache_write_tokens": cache_write,
        },
        "completion_tokens_details": {"reasoning_tokens": 2},
    }


def _ok_body(model: str, provider: str, *, content: str, usage: dict | None = None, **overrides):
    body = {
        "id": "gen-test-ok",
        "model": model,
        "provider": provider,
        "choices": [{"message": {"role": "assistant", "content": content}, "finish_reason": "stop"}],
        "usage": usage or _usage(),
    }
    body.update(overrides)
    return body


class OpenRouterTests(unittest.TestCase):
    def setUp(self) -> None:
        self._td = TemporaryDirectory()
        self.attempt_root = Path(self._td.name)
        self.addCleanup(self._td.cleanup)
        env = patch.dict(os.environ, {"OPENROUTER_API_KEY": "test-secret-key-not-for-logs",
                                      "UKE_CLOSED_BENCH": "0"})
        env.start()
        self.addCleanup(env.stop)

    def _adir(self, step: str | int = 0) -> Path:
        return next((self.attempt_root / str(step)).iterdir())

    def _turn(self, mock_post, response_body: dict | None = None, status: int = 200, **kwargs):
        from uke_reader import SYSTEM

        if response_body is not None:
            mock_post.return_value = (status, json.dumps(response_body).encode("utf-8"))
        defaults = dict(
            model="alibaba/qwen-test",
            provider="Alibaba",
            attempt_root=self.attempt_root,
            step=0,
            prompt=SYSTEM + "\nQUESTION",
            can_answer=False,
            final=False,
        )
        defaults.update(kwargs)
        return openrouter_turn(**defaults)

    @patch("uke_reader.openrouter._urllib_post")
    def test_happy_path_messages_and_factory(self, mock_post) -> None:
        model, provider = "alibaba/qwen-test", "Alibaba"
        body = _ok_body(model, "ALIBABA", content=_decision(search=["term"], read=[]))
        self._turn(mock_post, body)
        self.assertEqual(mock_post.call_count, 1)
        adir = self._adir()
        req_bytes = (adir / "openrouter_request_public.json").read_bytes()
        self.assertEqual(
            (adir / "openrouter_request_public.sha256").read_text(encoding="utf-8"),
            sha256_bytes(req_bytes),
        )
        saved = json.loads(req_bytes.decode("utf-8"))
        self.assertEqual(saved["provider"]["order"], [provider])
        self.assertEqual(saved["provider"]["only"], [provider])
        self.assertFalse(saved["provider"]["allow_fallbacks"])
        self.assertTrue(saved["provider"]["require_parameters"])
        self.assertEqual(saved["transforms"], [])
        self.assertTrue(all(not p.get("enabled") for p in saved["plugins"]))
        self.assertNotIn("temperature", saved)
        self.assertNotIn("top_p", saved)
        from uke_reader import SYSTEM

        self.assertEqual(
            saved["messages"],
            [{"role": "system", "content": SYSTEM}, {"role": "user", "content": "QUESTION"}],
        )
        receipt = json.loads((adir / "openrouter_billing_receipt.json").read_text(encoding="utf-8"))
        self.assertEqual(receipt["inputTokens"], 8)
        self.assertEqual(receipt["cacheReadTokens"], 3)
        self.assertEqual(receipt["cacheWriteTokens"], 1)
        self.assertEqual(receipt["cost"], 0.001)
        attempt = json.loads((adir / "attempt.json").read_text(encoding="utf-8"))
        self.assertEqual(attempt["openrouter_endpoint"], OPENROUTER_CHAT_COMPLETIONS_URL)
        self.assertTrue(attempt["accounting_complete"])
        infer = make_openrouter_infer(model, provider, self.attempt_root)
        mock_post.return_value = (
            200,
            json.dumps(_ok_body(model, provider, content=_decision(search=["x"]))).encode(),
        )
        self.assertIn("search", infer(1, SYSTEM + "\nQ2", False, False))

    @patch("uke_reader.openrouter._urllib_post")
    def test_pre_send_metadata_before_post(self, mock_post) -> None:
        recorded: list[dict] = []

        def check_pre(*_a, **_k):
            recorded.append(json.loads((self._adir() / "attempt.json").read_text(encoding="utf-8")))
            self.assertEqual(_a[0], (self._adir() / "openrouter_request_public.json").read_bytes())
            self.assertEqual(sha256_bytes(_a[0]), recorded[-1]["request_body_sha256"])
            return 200, json.dumps(_ok_body("deepseek/ds", "DeepSeek", content=_decision(search=["a"]))).encode()

        mock_post.side_effect = check_pre
        self._turn(mock_post, model="deepseek/ds", provider="DeepSeek")
        self.assertTrue(recorded)
        self.assertEqual(recorded[0]["openrouter_endpoint"], OPENROUTER_CHAT_COMPLETIONS_URL)
        self.assertIn("request_body_sha256", recorded[0])

    @patch("uke_reader.openrouter._urllib_post")
    def test_missing_usage_fail_closed_with_raw(self, mock_post) -> None:
        body = _ok_body("openai/gpt-5.6-luna", "OpenAI", content=_decision(search=["a"]))
        del body["usage"]
        mock_post.return_value = (200, json.dumps(body).encode())
        with self.assertRaises(RuntimeError):
            self._turn(mock_post, body, model="openai/gpt-5.6-luna", provider="OpenAI")
        adir = self._adir()
        self.assertTrue((adir / "openrouter_response_raw.bin").is_file())
        attempt = json.loads((adir / "attempt.json").read_text(encoding="utf-8"))
        self.assertFalse(attempt["accounting_complete"])

    @patch("uke_reader.openrouter._urllib_post")
    def test_provider_casefold_mismatch(self, mock_post) -> None:
        body = _ok_body("alibaba/qwen-test", "OtherCloud", content=_decision(search=["a"]))
        mock_post.return_value = (200, json.dumps(body).encode())
        with self.assertRaises(RuntimeError) as ctx:
            self._turn(mock_post, body)
        self.assertIn("provider_mismatch", str(ctx.exception))
        receipt = json.loads((self._adir() / "openrouter_billing_receipt.json").read_text(encoding="utf-8"))
        self.assertEqual(receipt["totalTokens"], 18)

    @patch("uke_reader.openrouter._urllib_post")
    def test_missing_completion_id(self, mock_post) -> None:
        body = _ok_body("alibaba/qwen-test", "Alibaba", content=_decision(search=["a"]))
        del body["id"]
        mock_post.return_value = (200, json.dumps(body).encode())
        with self.assertRaises(RuntimeError) as ctx:
            self._turn(mock_post, body)
        self.assertIn("completion_id_missing", str(ctx.exception))

    @patch("uke_reader.openrouter._urllib_post")
    def test_invalid_decision_still_accounts_usage(self, mock_post) -> None:
        body = _ok_body("alibaba/qwen-test", "Alibaba", content="not json")
        mock_post.return_value = (200, json.dumps(body).encode())
        with self.assertRaises(RuntimeError):
            self._turn(mock_post, body)
        attempt = json.loads((self._adir() / "attempt.json").read_text(encoding="utf-8"))
        self.assertTrue(attempt["accounting_complete"])
        self.assertEqual(attempt["outcome"], "invalid_decision")

    @patch("uke_reader.openrouter._urllib_post")
    def test_finish_reason_not_stop(self, mock_post) -> None:
        body = _ok_body("alibaba/qwen-test", "Alibaba", content=_decision(search=["a"]))
        body["choices"][0]["finish_reason"] = "length"
        mock_post.return_value = (200, json.dumps(body).encode())
        with self.assertRaises(RuntimeError) as ctx:
            self._turn(mock_post, body)
        self.assertIn("finish_reason_not_stop", str(ctx.exception))

    @patch("uke_reader.openrouter._urllib_post")
    def test_zero_cost_numeric(self, mock_post) -> None:
        usage = _usage(cost=0)
        body = _ok_body("openai/gpt-5.6-luna", "OpenAI", content=_decision(search=["z"]), usage=usage)
        mock_post.return_value = (200, json.dumps(body).encode())
        self._turn(mock_post, body, model="openai/gpt-5.6-luna", provider="OpenAI")
        receipt = json.loads((self._adir() / "openrouter_billing_receipt.json").read_text(encoding="utf-8"))
        self.assertEqual(receipt["cost"], 0)

    @patch("uke_reader.openrouter._urllib_post")
    def test_timeout_single_post_no_retry(self, mock_post) -> None:
        mock_post.side_effect = TimeoutError("timed out")
        with self.assertRaises(RuntimeError):
            openrouter_turn(
                model="alibaba/qwen-test",
                provider="Alibaba",
                attempt_root=self.attempt_root,
                step=0,
                prompt="x",
                can_answer=False,
                final=False,
                timeout=0.01,
            )
        self.assertEqual(mock_post.call_count, 1)

    @patch("uke_reader.openrouter._urllib_post")
    def test_redirect_forbidden(self, mock_post) -> None:
        mock_post.side_effect = RuntimeError("HTTP redirect 302 forbidden")
        with self.assertRaises(RuntimeError):
            self._turn(mock_post, _ok_body("a/m", "Alibaba", content="{}"))
        self.assertEqual(mock_post.call_count, 1)

    @patch("uke_reader.openrouter._urllib_post")
    def test_secret_not_in_artifacts_or_errors(self, mock_post) -> None:
        secret = "test-secret-key-not-for-logs"
        body = _ok_body("alibaba/qwen-test", "Alibaba", content=_decision(search=["a"]))
        body["error"] = {"message": "echo " + secret}
        del body["usage"]
        mock_post.return_value = (200, json.dumps(body).encode())
        with self.assertRaises(RuntimeError) as ctx:
            self._turn(mock_post, body)
        self.assertNotIn(secret, str(ctx.exception))
        adir = self._adir()
        for path in adir.rglob("*"):
            if path.is_file():
                text = path.read_bytes().decode("utf-8", errors="replace")
                self.assertNotIn(secret, text)
        saved_req = (adir / "openrouter_request_public.json").read_text(encoding="utf-8")
        self.assertNotIn("Bearer", saved_req)

    @patch("uke_reader.openrouter._urllib_post")
    def test_partial_usage_or_wrong_model_never_returns_decision(self, post):
        for step, reason in enumerate(("cache_write_invalid", "cost_missing_or_invalid", "model_mismatch")):
            with self.subTest(reason=reason):
                body = _ok_body("alibaba/qwen-test", "Alibaba", content=_decision(search=["x"]))
                if step == 0:
                    del body["usage"]["prompt_tokens_details"]["cache_write_tokens"]
                elif step == 1:
                    del body["usage"]["cost"]
                else:
                    body["model"] += "-other"
                with self.assertRaisesRegex(RuntimeError, reason):
                    self._turn(post, body, step=step)
                self.assertEqual(json.loads((self._adir(step) / "attempt.json").read_bytes())
                                 ["accounting_complete"], step == 2)

    def _codex156_assert_no_secret_leak(self, adir: Path, secret: str) -> None:
        for path in adir.rglob("*"):
            if path.is_file():
                text = path.read_bytes().decode("utf-8", errors="replace")
                self.assertNotIn(secret, text)

    @patch("uke_reader.openrouter._urllib_post")
    def test_codex156_regression_secret_after_decode_decision(self, mock_post) -> None:
        secret = "test-secret-key-not-for-logs"
        content = '{"search":["' + "".join(f"\\u{ord(ch):04x}" for ch in secret) + '"],"read":[]}'
        body = _ok_body("alibaba/qwen-test", "Alibaba", content=content)
        raw = json.dumps(body).encode("utf-8")
        self.assertNotIn(secret.encode(), raw)
        mock_post.return_value = (200, raw)
        with self.assertRaises(RuntimeError) as ctx:
            self._turn(mock_post, body)
        self.assertIn("credential_in_decision", str(ctx.exception))
        adir = self._adir()
        self.assertTrue((adir / "openrouter_billing_receipt.json").is_file())
        attempt = json.loads((adir / "attempt.json").read_text(encoding="utf-8"))
        self.assertEqual(attempt["outcome"], "credential_in_decision")
        self.assertTrue(attempt["accounting_complete"])
        self.assertEqual(attempt["billing_spend_status"], "known")
        self._codex156_assert_no_secret_leak(adir, secret)

    @patch("uke_reader.openrouter._urllib_post")
    def test_codex156_regression_generation_id_strip_accounting(self, mock_post) -> None:
        secret = "test-secret-key-not-for-logs"
        body = _ok_body("alibaba/qwen-test", "Alibaba", content=_decision(search=["a"]), id="   ")
        mock_post.return_value = (200, json.dumps(body).encode())
        with self.assertRaises(RuntimeError) as ctx:
            self._turn(mock_post, body)
        self.assertIn("completion_id_missing", str(ctx.exception))
        attempt = json.loads((self._adir() / "attempt.json").read_text(encoding="utf-8"))
        self.assertFalse(attempt["accounting_complete"])
        self.assertEqual(attempt["billing_spend_status"], "unknown")
        self.assertTrue((self._adir() / "openrouter_billing_receipt.json").is_file())
        self._codex156_assert_no_secret_leak(self._adir(), secret)

    @patch("uke_reader.openrouter._urllib_post")
    def test_codex156_regression_huge_int_cost_finite_float_only(self, mock_post) -> None:
        secret = "test-secret-key-not-for-logs"
        usage = _usage(cost=10**400)
        body = _ok_body(
            "alibaba/qwen-test",
            "Alibaba",
            content=_decision(search=["a"]),
            usage=usage,
        )
        mock_post.return_value = (200, json.dumps(body).encode())
        with self.assertRaises(RuntimeError) as ctx:
            self._turn(mock_post, body)
        self.assertIn("cost_missing_or_invalid", str(ctx.exception))
        receipt = json.loads((self._adir() / "openrouter_billing_receipt.json").read_text(encoding="utf-8"))
        self.assertNotIn("cost", receipt)
        attempt = json.loads((self._adir() / "attempt.json").read_text(encoding="utf-8"))
        self.assertFalse(attempt["accounting_complete"])
        self.assertEqual(attempt["billing_spend_status"], "unknown")
        self._codex156_assert_no_secret_leak(self._adir(), secret)

    @patch("uke_reader.openrouter._urllib_post")
    def test_closed_gate_before_post(self, mock_post) -> None:
        os.environ["UKE_CLOSED_BENCH"] = "1"
        with self.assertRaises(RuntimeError) as ctx:
            openrouter_turn(
                model="alibaba/qwen-test",
                provider="Alibaba",
                attempt_root=self.attempt_root,
                step=0,
                prompt="p",
                can_answer=False,
                final=False,
            )
        self.assertIn("closed_research", str(ctx.exception))
        mock_post.assert_not_called()


if __name__ == "__main__":
    unittest.main()

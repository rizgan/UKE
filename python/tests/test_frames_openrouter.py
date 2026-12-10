"""Offline tests for OpenRouter FRAMES bench runner (no live API)."""

from __future__ import annotations

import json
import os
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

from uke_reader import frames_openrouter as bench
from uke_reader.openrouter import make_openrouter_infer

REPO = Path(__file__).resolve().parents[2]
HAS_AA = (REPO / bench.OPENROUTER_AA_DIR / "protocol.json").is_file()
HAS_AB = (REPO / bench.CODEX_AB_DIR / "protocol.json").is_file()
HAS_FRAMES = (REPO / "tmp/count_live/first/comparison.json").is_file()
HAS_UKE = (REPO / "target/release/uke.exe").is_file()


def _usage(prompt: int = 120, completion: int = 10, cached: int = 0, cache_write: int = 0, cost: float = 0.0001):
    total = prompt + completion
    return {
        "prompt_tokens": prompt,
        "completion_tokens": completion,
        "total_tokens": total,
        "cost": cost,
        "prompt_tokens_details": {"cached_tokens": cached, "cache_write_tokens": cache_write},
        "completion_tokens_details": {"reasoning_tokens": 0},
    }


def _or_body(*, gen_id: str, content: str, usage: dict | None = None):
    return {
        "id": gen_id,
        "model": bench.MODEL,
        "provider": "Alibaba",
        "choices": [{"message": {"role": "assistant", "content": content}, "finish_reason": "stop"}],
        "usage": usage or _usage(),
    }


_HISTORY_MARKER = (
    "History of decisions and tool results (hit format: doc, para, title, passage):\n"
)
_MOCK_SEARCH = '{"search":["mvp nhl"]}'
_MOCK_ANSWER = '{"answer":"mock answer"}'


def _openrouter_user_content(body_bytes: bytes) -> str:
    body = json.loads(body_bytes.decode("utf-8"))
    for msg in body.get("messages") or []:
        if msg.get("role") == "user" and isinstance(msg.get("content"), str):
            return msg["content"]
    raise ValueError("OpenRouter mock request missing user message")


def _mock_decision_content(user: str) -> str:
    text = user.replace("\r\n", "\n")
    if "final reading step" in text or (
        "Return final answer JSON now." in text
        and "Generate the next JSON object now." not in text
    ):
        return _MOCK_ANSWER
    marker_at = text.find(_HISTORY_MARKER)
    if marker_at >= 0:
        hist_line = text[marker_at + len(_HISTORY_MARKER) :].split("\n", 1)[0].strip()
        if hist_line == "[]":
            return _MOCK_SEARCH
    return _MOCK_ANSWER


class BenchAccountingTests(unittest.TestCase):
    def test_token_admission_includes_prior_unknown_and_reserve(self):
        constants = bench.load_bench_constants(REPO) if HAS_AA else {}
        prior = constants.get("prior_confirmed", bench.DEFAULT_PRIOR_CONFIRMED_TOKENS)
        acct = bench.BenchAccounting(prior_confirmed=prior)
        with tempfile.TemporaryDirectory() as td:
            run_root = Path(td)
            step = run_root / "attempts" / "0" / "attempt-id"
            step.mkdir(parents=True)
            manifest = {
                "accounting_complete": True,
                "billing_receipt": {"totalTokens": 100, "cost": 0.0, "usage_raw": {}},
            }
            (step / "attempt.json").write_text(json.dumps(manifest), encoding="utf-8")
            spent = acct.spent_tokens(run_root)
            self.assertEqual(spent, 100)
            ceiling = acct.prior_confirmed + acct.unknown_reserve + spent + acct.per_call_reserve
            self.assertLessEqual(ceiling, acct.token_limit)
            with self.assertRaises(RuntimeError):
                acct.admit_tokens(run_root, extra_reserve=acct.token_limit)

    def test_cumulative_aa_and_ab_attempts(self):
        acct = bench.BenchAccounting()
        with tempfile.TemporaryDirectory() as td:
            run_root = Path(td)
            for rel, tokens in (("aa/attempts/0/a", 40), ("attempts/0/b", 60)):
                step = run_root / rel
                step.mkdir(parents=True)
                (step / "attempt.json").write_text(
                    json.dumps(
                        {
                            "accounting_complete": True,
                            "billing_receipt": {"totalTokens": tokens, "cost": 0.0, "usage_raw": {}},
                        }
                    ),
                    encoding="utf-8",
                )
            self.assertEqual(acct.spent_tokens(run_root), 100)

    def test_unknown_usage_fail_closed(self):
        acct = bench.BenchAccounting()
        with tempfile.TemporaryDirectory() as td:
            run_root = Path(td)
            attempt = run_root / "attempts" / "0" / "x"
            attempt.mkdir(parents=True)
            (attempt / "attempt.json").write_text(json.dumps({"accounting_complete": False}), encoding="utf-8")
            with self.assertRaises(RuntimeError):
                acct.spent_tokens(run_root)
            with self.assertRaises(RuntimeError):
                acct.admit_tokens(run_root)

    def test_per_call_usd_reserve_worst_case(self):
        reserve = bench.per_call_cost_reserve_usd()
        expected = (
            bench.ENDPOINT_MAX_INPUT_TOKENS * bench.WORST_INPUT_USD_PER_M
            + bench.MAX_TOKENS * bench._OUTPUT_USD_PER_M
        ) / 1_000_000
        self.assertAlmostEqual(reserve, expected)


class ArgvTests(unittest.TestCase):
    def test_live_flag_not_run_root(self):
        default = REPO / "tmp/frames-openrouter-ab"
        phase, run_root, live = bench.parse_main_argv(["aa", "--live"], default_run_root=default)
        self.assertEqual(phase, "aa")
        self.assertEqual(run_root, default)
        self.assertTrue(live)

        phase2, run_root2, live2 = bench.parse_main_argv(
            ["aa", "--live", str(default)],
            default_run_root=default,
        )
        self.assertEqual(run_root2, default.resolve())
        self.assertTrue(live2)


class ApiKeyTests(unittest.TestCase):
    def test_boolean_env_gate_only(self):
        with patch.dict(os.environ, {}, clear=True):
            os.environ.pop(bench.ENV_API_KEY, None)
            self.assertFalse(bench.openrouter_api_key_configured())
        with patch.dict(os.environ, {bench.ENV_API_KEY: "  secret  "}):
            self.assertTrue(bench.openrouter_api_key_configured())


@unittest.skipUnless(HAS_AA and HAS_AB and HAS_FRAMES, "bench fixtures missing")
class BenchFixtureTests(unittest.TestCase):
    def test_aa_material_and_ab_protocol(self):
        material = bench.load_aa_material(REPO)
        self.assertEqual(material["request"]["model"], bench.MODEL)
        bench.load_ab_protocol(REPO)
        self.assertEqual(bench.PAIRS[0], ("first", 569))
        constants = bench.load_bench_constants(REPO)
        self.assertEqual(constants["prior_confirmed"], bench.DEFAULT_PRIOR_CONFIRMED_TOKENS)

    def test_dry_run_writes_protocol(self):
        with tempfile.TemporaryDirectory() as td:
            run_root = Path(td)
            out = bench.dry_run_validate(REPO, run_root)
            self.assertTrue(out["ok"])
            self.assertFalse(out["api_key_configured"])
            protocol = json.loads((run_root / "protocol.json").read_text(encoding="utf-8"))
            self.assertEqual(protocol["prior_confirmed"], bench.DEFAULT_PRIOR_CONFIRMED_TOKENS)
            self.assertEqual(protocol["budget_usd"], 2.0)
            self.assertEqual(protocol["per_call_reserve"], bench.PER_CALL_RESERVE_TOKENS)

    def test_aa_dry_run_no_network(self):
        with tempfile.TemporaryDirectory() as td:
            run_root = Path(td)
            result = bench.run_aa(REPO, run_root, live=False)
            self.assertTrue(result["dry_run"])
            self.assertFalse(result["api_key_configured"])

    @patch("uke_reader.openrouter._urllib_post")
    def test_aa_live_path_mocked(self, mock_post):
        search = _or_body(gen_id="gen-aa-1", content='{"search":["mvp nhl"]}')
        search2 = _or_body(gen_id="gen-aa-2", content='{"search":["mvp nhl"]}', usage=_usage(prompt=122))
        mock_post.side_effect = [
            (200, json.dumps(search).encode()),
            (200, json.dumps(search2).encode()),
        ]
        material = bench.load_aa_material(REPO)
        with tempfile.TemporaryDirectory() as td:
            run_root = Path(td)
            with patch.dict(os.environ, {bench.ENV_API_KEY: "test-key", "UKE_CLOSED_BENCH": "0"}):
                result = bench.run_aa(REPO, run_root, live=True)
            self.assertEqual(len(result["calls"]), 2)
            self.assertTrue(result["transport_ok"])
            self.assertEqual(result["calls"][0]["generation_id"], "gen-aa-1")
            self.assertLessEqual(result["input_spread"], 0.05)
            self.assertEqual(result["calls"][0]["request_body_sha256"], result["calls"][1]["request_body_sha256"])
            self.assertEqual(result["calls"][0]["request_body_sha256"], material["request_sha256"])
            self.assertGreater(result["calls"][0]["prompt_tokens"], 0)
            self.assertGreater(result["calls"][1]["prompt_tokens"], 0)
            self.assertEqual(mock_post.call_count, 2)

    def test_ab_refused_without_aa(self):
        with tempfile.TemporaryDirectory() as td:
            run_root = Path(td)
            acct = bench.BenchAccounting()
            with patch.dict(os.environ, {bench.ENV_API_KEY: "test-key", "UKE_CLOSED_BENCH": "0"}):
                with self.assertRaises(RuntimeError):
                    bench.run_ab_pair(REPO, run_root, 0, *bench.PAIRS[0], live=True, accounting=acct)

    def test_forecast_checkpoint(self):
        acct = bench.BenchAccounting(prior_confirmed=bench.DEFAULT_PRIOR_CONFIRMED_TOKENS)
        manifest = {
            "accounting_complete": True,
            "billing_receipt": {
                "totalTokens": 1000,
                "cost": 0.01,
                "usage_raw": {"prompt_tokens": 900, "completion_tokens": 100},
            },
        }

        def write_attempt(rel: str) -> None:
            step = run_root / rel
            step.mkdir(parents=True)
            (step / "attempt.json").write_text(json.dumps(manifest), encoding="utf-8")

        with tempfile.TemporaryDirectory() as td:
            run_root = Path(td)
            write_attempt("aa/attempts/0/a")
            manifest_ab = {**manifest, "billing_receipt": {**manifest["billing_receipt"], "totalTokens": 500, "cost": 0.005}}
            step = run_root / "attempts" / "0" / "a"
            step.mkdir(parents=True)
            (step / "attempt.json").write_text(json.dumps(manifest_ab), encoding="utf-8")
            cp = bench.forecast_after_two_pairs(run_root, acct)
            self.assertEqual(cp["aa_tokens"], 1000)
            self.assertEqual(cp["ab_tokens"], 500)
            self.assertEqual(cp["used"], 1500)
            self.assertEqual(cp["forecast_pilot"], 1000 + 500 * 6)
            self.assertAlmostEqual(cp["forecast_usd_pilot"], 0.01 + 0.005 * 6)
            token_total = acct.prior_confirmed + acct.unknown_reserve + cp["forecast_pilot"]
            self.assertEqual(cp["forecast_with_prior_and_reserve"], token_total)
            self.assertEqual(cp["continue"], token_total <= acct.token_limit)
            self.assertEqual(cp["continue_usd"], cp["forecast_usd_pilot"] <= acct.budget_usd)

    def test_require_first_search_both_aa_calls(self):
        empty = bench.InvalidModelDecision
        with self.assertRaises(empty):
            bench._require_first_search(0, {"search": [""]}, history_len=0)
        with self.assertRaises(empty):
            bench._require_first_search(0, {"search": [{"q": "   "}]}, history_len=0)
        bench._require_first_search(1, {"answer": "x"}, history_len=0)
        bench._require_first_search(0, {"search": ["mvp nhl"]}, history_len=0)

    def test_remaining_stops_when_continue_usd_false(self):
        with tempfile.TemporaryDirectory() as td:
            run_root = Path(td)
            (run_root / "checkpoint.json").write_text(
                json.dumps({"continue": True, "continue_usd": False}),
                encoding="utf-8",
            )
            with self.assertRaisesRegex(RuntimeError, "forecast stop"):
                bench.main(["remaining", str(run_root)])

    @patch("uke_reader.openrouter._urllib_post")
    def test_aa_second_call_scoped_only_doc_stops(self, mock_post):
        ok = _or_body(gen_id="gen-aa-1", content='{"search":["mvp nhl"]}')
        scoped_only = _or_body(gen_id="gen-aa-2", content='{"search":[{"q":"mvp","doc":"42"}]}')
        mock_post.side_effect = [
            (200, json.dumps(ok).encode()),
            (200, json.dumps(scoped_only).encode()),
        ]
        with tempfile.TemporaryDirectory() as td:
            run_root = Path(td)
            with patch.dict(os.environ, {bench.ENV_API_KEY: "test-key", "UKE_CLOSED_BENCH": "0"}):
                with self.assertRaises(bench.InvalidModelDecision):
                    bench.run_aa(REPO, run_root, live=True)
            self.assertEqual(mock_post.call_count, 2)


@unittest.skipUnless(HAS_AA and HAS_AB and HAS_FRAMES and HAS_UKE, "full bench fixtures missing")
class BenchIntegrationTests(unittest.TestCase):
    @patch("uke_reader.openrouter._urllib_post")
    def test_mock_http_aa_then_twelve_pairs(self, mock_post):
        call_idx = 0

        def post_response(*args, **kwargs):
            nonlocal call_idx
            call_idx += 1
            user = _openrouter_user_content(args[0])
            content = _mock_decision_content(user)
            gen_id = f"gen-aa-{call_idx}" if call_idx <= 2 else f"gen-{call_idx}"
            usage = _usage(prompt=100 + call_idx) if call_idx <= 2 else None
            return (200, json.dumps(_or_body(gen_id=gen_id, content=content, usage=usage)).encode())

        mock_post.side_effect = post_response

        with tempfile.TemporaryDirectory() as td:
            run_root = Path(td)
            acct = bench.BenchAccounting(
                prior_confirmed=bench.load_bench_constants(REPO)["prior_confirmed"],
                unknown_reserve=bench.load_bench_constants(REPO)["unknown_reserve"],
            )
            env = {bench.ENV_API_KEY: "test-key", "UKE_CLOSED_BENCH": "0"}
            with patch.dict(os.environ, env):
                bench.dry_run_validate(REPO, run_root)
                aa = bench.run_aa(REPO, run_root, live=True, accounting=acct)
                self.assertTrue(aa["transport_ok"])
                for i in range(2):
                    bench.run_ab_pair(REPO, run_root, i, *bench.PAIRS[i], live=True, accounting=acct)
                cp = bench.forecast_after_two_pairs(run_root, acct)
                for i in range(2, len(bench.PAIRS)):
                    bench.run_ab_pair(REPO, run_root, i, *bench.PAIRS[i], live=True, accounting=acct)
                bundle = bench.blind_review_bundle(REPO, run_root)
            self.assertEqual(cp["pairs_attempted"], 2)
            self.assertIn("forecast_usd_pilot", cp)
            self.assertEqual(bundle["row_count"], 24)
            self.assertGreater(mock_post.call_count, 2)
            aa_attempts = list((run_root / "aa" / "attempts").rglob("openrouter_request_public.sha256"))
            digests = {p.read_text(encoding="ascii").strip() for p in aa_attempts}
            self.assertEqual(len(digests), 1)
            first_arm = run_root / "first-569" / "A"
            self.assertTrue((first_arm / "retrieval-1.json").is_file())
            self.assertTrue((first_arm / "step-0-decision.json").is_file())


if __name__ == "__main__":
    unittest.main()
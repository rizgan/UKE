import json
import os
import tempfile
import unittest
from pathlib import Path

from uke_reader.controlled_infer import (
    ClosedLiveInferRejected,
    make_trace_replay_infer_retrieve,
    refuse_closed_live_infer,
    run_closed_trace_replay,
)
from tests.legacy_pi_harness import open_pi_invoke_record
from uke_reader.research_gate import bind_cli_research_mode

TMP = Path(__file__).resolve().parents[2] / "tmp"
REPO = Path(__file__).resolve().parents[2]
HAS_TRACE = (TMP / "count_live" / "first" / "14" / "0" / "decision.json").is_file()
REVIEW_PATH = REPO / "docs" / "acceptance" / "frames-closed-infer-minimum-review.json"


class ControlledInferUnit(unittest.TestCase):
    def test_open_invoke_record_has_model_and_argv(self):
        rec = open_pi_invoke_record("cursor/composer-2.5")
        self.assertEqual(rec["transport"], "pi_open")
        self.assertEqual(rec["model"], "cursor/composer-2.5")
        self.assertIn("--no-tools", rec["argv_tail"])
        self.assertTrue(rec["stdin_includes_system"])

    def test_refuse_closed_live_infer_when_closed(self):
        saved = os.environ.get("UKE_CLOSED_BENCH")
        bind_cli_research_mode("closed")
        os.environ["UKE_CLOSED_BENCH"] = "1"
        try:
            with self.assertRaises(ClosedLiveInferRejected):
                refuse_closed_live_infer()
        finally:
            bind_cli_research_mode(None)
            if saved is None:
                os.environ.pop("UKE_CLOSED_BENCH", None)
            else:
                os.environ["UKE_CLOSED_BENCH"] = saved

    def test_no_env_transport_bypass_documented(self):
        self.assertFalse(hasattr(__import__("uke_reader.research_gate", fromlist=["research_gate"]), "UKE_CLOSED_PI_TRANSPORT_OK"))


@unittest.skipUnless(HAS_TRACE, "tmp/count_live trace missing")
class ControlledInferTraceIntegration(unittest.TestCase):
    def _question(self) -> str:
        comp = json.loads((TMP / "count_live" / "first" / "comparison.json").read_text(encoding="utf-8"))
        row = next(x for x in comp if x["id"] == 14)
        return row["question"]

    def test_trace_replay_research_and_allowance(self):
        qdir = TMP / "count_live" / "first" / "14"
        question = self._question()
        report = run_closed_trace_replay(question, qdir, repo=REPO)
        self.assertFalse(report["transport_certified"])
        self.assertEqual(report["transport"], "closed_trace_replay")
        self.assertTrue(report["allowance_verdicts"])
        self.assertTrue(all(v["ok"] for v in report["allowance_verdicts"]))
        self.assertIsInstance(report["issued_passages"], list)
        self.assertTrue(report["answer"])

    def test_infer_signature_matches_research(self):
        qdir = TMP / "count_live" / "first" / "14"
        question = self._question()
        infer, retrieve, session = make_trace_replay_infer_retrieve(qdir, question, repo=REPO)
        decision = infer(0, _first_prompt(qdir, question, REPO), False, False)
        self.assertIn("search", decision)
        rows = retrieve(decision)
        self.assertTrue(rows)
        self.assertTrue(session.allowance_verdicts[0]["ok"])


def _first_prompt(qdir: Path, question: str, repo: Path) -> str:
    round_dir = qdir / "0"
    from uke_reader.metering import historical_system_from_frozen

    from uke_reader.frames_epoch2 import replay_prompt_for_round, suffix_for_round
    from uke_reader.frames_offline import _load

    system = historical_system_from_frozen(repo)
    rebuilt = replay_prompt_for_round(question, qdir, round_dir, compact=False, system=system)
    decision = _load(round_dir / "decision.json")
    suffix = suffix_for_round(round_dir, decision, question)
    return rebuilt + suffix


class ControlledInferReviewArtifact(unittest.TestCase):
    @unittest.skipUnless(HAS_TRACE, "tmp/count_live trace missing")
    def test_write_minimum_review_json(self):
        qdir = TMP / "count_live" / "first" / "14"
        comp = json.loads((TMP / "count_live" / "first" / "comparison.json").read_text(encoding="utf-8"))
        question = next(x for x in comp if x["id"] == 14)["question"]
        report = run_closed_trace_replay(question, qdir, repo=REPO)
        report["evidence"] = {
            "trace_qdir": str(qdir.relative_to(REPO)).replace("\\", "/"),
            "allowance_rounds": len(report["allowance_verdicts"]),
            "issued_passage_rows": len(report["issued_passages"]),
        }
        payload = json.dumps(report, ensure_ascii=False, indent=2) + "\n"
        REVIEW_PATH.write_text(payload, encoding="utf-8")
        self.assertTrue(REVIEW_PATH.is_file())


if __name__ == "__main__":
    unittest.main()
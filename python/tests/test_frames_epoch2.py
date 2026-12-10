import json
import shutil
import tempfile
import unittest
from pathlib import Path

from uke_reader.frames_epoch2 import (
    count_stdin_input_tokens,
    read_saved_input_strict,
    replay_count_live_prompts,
    run_epoch2,
    verify_freeze_labels_unchanged,
    verify_historical_prompt_bytes,
)
from uke_reader.metering import verify_frozen_reader_init

TMP = Path(__file__).resolve().parents[2] / "tmp"
REPO = Path(__file__).resolve().parents[2]
HAS_FRAMES = (TMP / "count_live" / "first" / "comparison.json").is_file()


class Epoch2Unit(unittest.TestCase):
    def test_frozen_reader_sha_pin(self):
        ok, digest, err = verify_frozen_reader_init(REPO)
        self.assertTrue(ok, err)
        self.assertTrue(digest.startswith("897c78"))

    def test_missing_input_strict_raises(self):
        with tempfile.TemporaryDirectory() as td:
            with self.assertRaises(FileNotFoundError):
                read_saved_input_strict(Path(td) / "nope.txt")

    def test_deleting_input_breaks_prompt_gate(self):
        with tempfile.TemporaryDirectory() as td:
            tmp = Path(td)
            sample = tmp / "count_live" / "first"
            round_dir = sample / "1" / "0"
            round_dir.mkdir(parents=True)
            (sample / "comparison.json").write_text(
                '[{"id":1,"question":"q?","after":"a","gold":"g"}]',
                encoding="utf-8",
            )
            (round_dir / "decision.json").write_text("{}", encoding="utf-8")
            (round_dir / "input.txt").write_text("x", encoding="utf-8")
            repo = tmp
            shutil.copytree(
                REPO / "docs" / "acceptance" / "frozen",
                repo / "docs" / "acceptance" / "frozen",
            )
            (round_dir / "input.txt").unlink()
            ok_after, errs = verify_historical_prompt_bytes(tmp, repo)
            self.assertFalse(ok_after)
            self.assertTrue(any("missing input.txt" in e for e in errs))

    def test_freeze_integrity_rejects_empty_answers(self):
        with tempfile.TemporaryDirectory() as td:
            tmp = Path(td)
            sample = tmp / "count_live" / "first"
            sample.mkdir(parents=True)
            (sample / "freeze.json").write_text("[]", encoding="utf-8")
            (sample / "comparison.json").write_text("[]", encoding="utf-8")
            meta, errs = verify_freeze_labels_unchanged(tmp)
            self.assertTrue(errs)
            self.assertEqual(meta.get("frozen_answer_rows_checked"), 0)


@unittest.skipUnless(HAS_FRAMES, "tmp/count_live not present")
class Epoch2Integration(unittest.TestCase):
    def test_replay_matches_all_saved_inputs(self):
        ok, errs = verify_historical_prompt_bytes(TMP, REPO)
        self.assertTrue(ok, errs[:5])

    def test_epoch2_technical_gate(self):
        report = run_epoch2(TMP, REPO)
        self.assertTrue(report.gates["history_compaction_reversible"], report.errors)
        self.assertTrue(report.gates["historical_prompt_rebuild_ok"])
        self.assertTrue(report.gates["freeze_label_integrity"], report.errors)
        self.assertEqual(report.freeze_integrity.get("frozen_answer_rows_checked"), 100)
        self.assertFalse(report.gates["epoch2_accepted"])
        self.assertFalse(report.gates["post_compaction_llm_quality_verified"])
        if report.ok:
            self.assertTrue(report.gates["paired_cohort_input_reduction_15pct"])

    def test_primary_metric_is_stdin_only(self):
        paired = replay_count_live_prompts(TMP, cohort_qids={"14"}, repo=REPO)
        self.assertEqual(paired.get("metric_primary"), "stdin_body_cl100k")
        row = paired["rows"][0]
        self.assertEqual(row["rebuilt_baseline_input_tokens"], row["saved_stdin_input_tokens"])
        self.assertGreater(row["external_system_tokens_diagnostic"], 100)
        self.assertEqual(
            row["diagnostic_baseline_system_plus_stdin_tokens"],
            row["external_system_tokens_diagnostic"] + row["rebuilt_baseline_input_tokens"],
        )
        # Primary must not silently include the external SYSTEM addend twice.
        self.assertEqual(
            row["rebuilt_baseline_input_tokens"],
            count_stdin_input_tokens(
                (TMP / "count_live" / row["sample"] / str(row["qid"]) / row["round"] / "input.txt").read_text(
                    encoding="utf-8"
                )
            ),
        )
        diag = paired["diagnostic_external_system_plus_stdin"]
        self.assertIn("diagnostic_only", diag["label"])


if __name__ == "__main__":
    unittest.main()

import hashlib
import json
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

from uke_reader.frames_offline import (
    ASSISTANT_ERROR_BUCKETS_EXPECTED,
    EXPECTED_PER_SAMPLE,
    EXPECTED_TOTAL,
    LOCAL_JSONL_EXPECTED_LINES,
    LOCAL_TOTALS_RECONSTRUCTED_SUM,
    PAIRED_COHORT_FILE_LEVEL,
    PAIRED_COHORT_ROUND_DIRECTORIES_IN_FILE_COVERED_QUESTIONS,
    REPEAT_ANSWER_QID,
    _pin_file,
    verify_protocol_file,
    EXPECTED_COUNT_LIVE_PROTOCOL_PIN_KEYS,
    EXPECTED_HIPPO_PROTOCOL_PIN_KEYS,
    SHARED_MISSES,
    TOKEN_AUDIT_EXPECTED,
    _scan_events_file,
    _sum_local_totals,
    _validate_misses,
    analyze_shared_errors,
    audit_tokens,
    build_attempt_registry,
    build_telemetry_report,
    load_source_ids,
    recompute_local_jsonl_totals,
    read_meter_roots,
    run_epoch1,
    score_count_live,
    score_hippo,
    summarize_assistant_error_buckets,
    verify_repeat_lane,
    verify_sample_set,
    verify_source_samples_disjoint,
)

TMP = Path(__file__).resolve().parents[2] / "tmp"
HAS_FRAMES = (TMP / "count_live" / "misses.json").is_file() and (TMP / "hippo" / "misses.json").is_file()
REPO = Path(__file__).resolve().parents[2]


@unittest.skipUnless(HAS_FRAMES, "tmp/count_live FRAMES artifacts not present")
class FramesOfflineIntegration(unittest.TestCase):
    def test_scores_90_and_92_per_sample(self):
        cl = score_count_live(TMP / "count_live")
        hip = score_hippo(TMP / "hippo")
        self.assertEqual(cl["total"], EXPECTED_TOTAL["count_live"])
        self.assertEqual(hip["total"], EXPECTED_TOTAL["hippo"])
        for sn, exp in EXPECTED_PER_SAMPLE["count_live"].items():
            self.assertEqual(cl["samples"][sn]["after"], exp)
        for sn, exp in EXPECTED_PER_SAMPLE["hippo"].items():
            self.assertEqual(hip["samples"][sn]["after"], exp)

    def test_epoch1_verifier_passes(self):
        report = run_epoch1(TMP, REPO)
        self.assertTrue(report.ok, report.errors)

    def test_gates_separate_reproduction_from_epoch_acceptance(self):
        report = run_epoch1(TMP, REPO)
        self.assertTrue(report.offline_reproduction_ok)
        self.assertFalse(report.gates["epoch1_accepted"])
        self.assertTrue(report.gates["verifier_ok"], report.errors)
        self.assertTrue(report.gates["frozen_reader_init_sha256_ok"])
        self.assertTrue(report.gates["historical_prompt_rebuild_ok"])
        self.assertIn("epoch1_signoff_constraints", report.gates)
        self.assertEqual(
            report.gates["epoch1_signoff_constraints"]["baseline_totalTokens_lower_bound"],
            12_120_056,
        )
        self.assertEqual(
            report.gates["epoch1_signoff_constraints"]["baseline_missing_positive_usage_files"],
            15,
        )
        self.assertFalse(report.gates["baseline_pi_exact_historical_usage_proven"])
        self.assertFalse(report.gates["hippo_pi_exact_historical_usage_proven"])
        self.assertFalse(report.gates["local_models_exact_historical_usage_proven"])

    def test_attempt_registry_and_error_buckets(self):
        data, errs = audit_tokens(TMP / "hippo")
        self.assertEqual(errs, [])
        for run, exp in ASSISTANT_ERROR_BUCKETS_EXPECTED.items():
            got = data["assistant_error_buckets"][run]
            for key, val in exp.items():
                if key == "total":
                    self.assertEqual(got["total_assistant_errors"], val)
                else:
                    self.assertEqual(got[key], val)
        reg = data["attempt_registry"]["baseline"]
        self.assertGreater(len(reg), 0)
        row = reg[0]
        self.assertIn("message_ends", row)
        self.assertIn("billing_receipt_source", row)

    def test_local_jsonl_recompute_matches_saved_summary(self):
        audit, errs = recompute_local_jsonl_totals(TMP / "hippo")
        self.assertEqual(errs, [], errs)
        self.assertEqual(audit["total_lines"], LOCAL_JSONL_EXPECTED_LINES)
        self.assertTrue(audit["matches_local_totals_json"])

    def test_repeat_lane_mandatory_pins(self):
        meta, errs = verify_repeat_lane(TMP)
        self.assertEqual(errs, [])
        self.assertEqual(meta["expected_event_journals"], 22)
        self.assertEqual(meta["freeze_answer_count"], 4)

    def test_paired_cohort_file_vs_attempt_level(self):
        data, errs = audit_tokens(TMP / "hippo")
        self.assertEqual(errs, [])
        cohort = data["paired_cohort"]
        self.assertEqual(cohort["file_level_fully_metered_both"], PAIRED_COHORT_FILE_LEVEL)
        self.assertEqual(
            cohort["paired_round_directories_in_file_covered_questions"],
            PAIRED_COHORT_ROUND_DIRECTORIES_IN_FILE_COVERED_QUESTIONS,
        )

    def test_source_lists_match_freezes(self):
        for sn in ("first", "holdout"):
            src = load_source_ids(TMP, sn)
            self.assertEqual(len(src), 50)
        self.assertEqual(verify_source_samples_disjoint(TMP), [])

    def test_eight_shared_miss_ids(self):
        for sn, ids in SHARED_MISSES.items():
            self.assertEqual(len(ids), 4)
        shared = analyze_shared_errors(TMP)
        self.assertEqual(len(shared["first"]), 4)
        self.assertEqual(len(shared["holdout"]), 4)
        for sn in ("first", "holdout"):
            for row in shared[sn]:
                tr = row["trace"]
                self.assertIn("count_live", tr)
                self.assertIn("hippo", tr)
                self.assertIn("analysis", row)
                self.assertIn("count_live_search_count", row["analysis"])

    def test_token_audit_matches_pins(self):
        data, errs = audit_tokens(TMP / "hippo")
        self.assertEqual(errs, [], errs)
        self.assertEqual(data["baseline"]["missing_count"], 15)
        self.assertEqual(data["hippo"]["missing_count"], 0)
        rep = data["baseline_repeat"]
        self.assertEqual(rep["calls"], TOKEN_AUDIT_EXPECTED["baseline_repeat"]["calls"])
        self.assertEqual(rep["totals"]["totalTokens"], TOKEN_AUDIT_EXPECTED["baseline_repeat"]["totalTokens"])

    def test_telemetry_distinguishes_scores_from_pi(self):
        data, errs = audit_tokens(TMP / "hippo")
        self.assertEqual(errs, [])
        tel = data["telemetry"]
        self.assertTrue(tel["scores"]["independent_of_pi_receipts"])
        self.assertIsNone(tel["pi_cursor"]["exact_historical_run_total"])
        self.assertTrue(tel["local_hippo_models"]["reconstructed_from_local_logs"])
        self.assertEqual(
            tel["local_hippo_models"]["sum_from_local_totals_json"],
            LOCAL_TOTALS_RECONSTRUCTED_SUM,
        )

    def test_cli_stdout_cp1252_pipe(self):
        env = {**dict(__import__("os").environ), "PYTHONPATH": "python", "PYTHONIOENCODING": "cp1252"}
        proc = subprocess.run(
            [sys.executable, "-m", "uke_reader.frames_offline", "--tmp", str(TMP)],
            cwd=REPO,
            env=env,
            capture_output=True,
            text=True,
            encoding="cp1252",
            errors="strict",
        )
        self.assertEqual(proc.returncode, 0, proc.stderr)
        self.assertIn('"ok":true', proc.stdout.replace(" ", ""))


class FramesOfflineUnit(unittest.TestCase):
    def test_expected_totals(self):
        self.assertEqual(EXPECTED_TOTAL["count_live"], 90)
        self.assertEqual(EXPECTED_TOTAL["hippo"], 92)

    def _write_sample(self, sample_dir: Path, qids: list[int]) -> None:
        sample_dir.mkdir(parents=True, exist_ok=True)
        freeze = {}
        comp = []
        trace = []
        for qid in qids:
            ans = sample_dir / str(qid) / "answer.json"
            ans.parent.mkdir(parents=True)
            payload = {"id": qid, "answer": "x"}
            ans.write_text(json.dumps(payload), encoding="utf-8")
            freeze[str(qid)] = __import__("hashlib").sha256(ans.read_bytes()).hexdigest()
            comp.append({"id": qid, "after": "x", "question": "q", "gold": "g"})
            trace.append({"id": qid, "answer": "x"})
        (sample_dir / "freeze.json").write_text(json.dumps(freeze), encoding="utf-8")
        (sample_dir / "comparison.json").write_text(json.dumps(comp), encoding="utf-8")
        (sample_dir / "trace_summary.json").write_text(json.dumps(trace), encoding="utf-8")

    def test_incomplete_freeze_rejected(self):
        with tempfile.TemporaryDirectory() as td:
            root = Path(td) / "first"
            root.mkdir()
            (root / "freeze.json").write_text("{}", encoding="utf-8")
            errs = verify_sample_set(root, label="test")
            self.assertTrue(any("expected 50" in e for e in errs))

    def test_missing_comparison_rejected(self):
        with tempfile.TemporaryDirectory() as td:
            root = Path(td) / "first"
            self._write_sample(root, list(range(50)))
            (root / "comparison.json").unlink()
            errs = verify_sample_set(root, label="test")
            self.assertTrue(any("missing required" in e and "comparison" in e for e in errs))

    def test_missing_trace_summary_rejected_when_required(self):
        with tempfile.TemporaryDirectory() as td:
            root = Path(td) / "first"
            self._write_sample(root, list(range(50)))
            (root / "trace_summary.json").unlink()
            errs = verify_sample_set(root, label="test", require_trace_summary=True)
            self.assertTrue(any("trace_summary" in e for e in errs))

    def test_duplicate_comparison_rows_rejected(self):
        with tempfile.TemporaryDirectory() as td:
            root = Path(td) / "first"
            self._write_sample(root, list(range(50)))
            comp = json.loads((root / "comparison.json").read_text(encoding="utf-8"))
            comp.append(comp[0])
            (root / "comparison.json").write_text(json.dumps(comp), encoding="utf-8")
            errs = verify_sample_set(root, label="test")
            self.assertTrue(any("duplicate" in e for e in errs))

    def test_freeze_must_match_source_ids(self):
        with tempfile.TemporaryDirectory() as td:
            root = Path(td) / "first"
            self._write_sample(root, list(range(50)))
            src = set(range(1, 51))
            errs = verify_sample_set(root, label="test", source_ids=src)
            self.assertTrue(any("missing source ids" in e or "not in source" in e for e in errs))

    def test_foreign_miss_id_rejected(self):
        with tempfile.TemporaryDirectory() as td:
            base = Path(td)
            self._write_sample(base / "first", list(range(50)))
            self._write_sample(base / "holdout", list(range(50)))
            misses = {"first": [999], "holdout": []}
            errs, _ = _validate_misses(base, "count_live", misses)
            self.assertTrue(any("not in freeze" in e for e in errs))

    def test_wrong_per_sample_score_rejected(self):
        with tempfile.TemporaryDirectory() as td:
            base = Path(td)
            self._write_sample(base / "first", list(range(50)))
            self._write_sample(base / "holdout", list(range(50)))
            misses = {"first": [], "holdout": []}
            _, out = _validate_misses(base, "count_live", misses)
            self.assertFalse(out["match"])
            self.assertEqual(out["samples"]["first"]["after"], 50)

    def test_missing_event_log_increases_inventory_gaps(self):
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            qdir = root / "first" / "1" / "0"
            qdir.mkdir(parents=True)
            (qdir / "decision.json").write_text("{}", encoding="utf-8")
            meter = read_meter_roots([root / "first"])
            self.assertEqual(meter["inventory_missing_files"], ["1/0/events0.jsonl"])

    def test_build_telemetry_report_marks_reconstructed_local(self):
        fake = {
            "baseline": {"totals": {"totalTokens": 100}, "missing": [], "calls": 1, "missing_count": 0},
            "hippo": {"totals": {"totalTokens": 200}, "missing": [], "calls": 1, "missing_count": 0},
            "baseline_repeat": {"totals": {"totalTokens": 50}, "missing": [], "calls": 1},
            "inventory": {"baseline": [], "hippo": []},
            "paired_cohort": {"fully_metered_both": 0},
        }
        tel = build_telemetry_report(fake, local_totals_path=None)
        self.assertIsNone(tel["pi_cursor"]["exact_historical_run_total"])
        self.assertEqual(tel["pi_cursor"]["baseline_with_repeat_lower_bound_tokens"], 150)

    def test_sum_local_totals_helper(self):
        doc = {"a": {"total_tokens": 10}, "b": {"total_tokens": 5}}
        self.assertEqual(_sum_local_totals(doc), 15)

    def test_local_jsonl_category_mismatch_fails_gate(self):
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            (root / "first").mkdir()
            path = root / "first" / "usage.jsonl"
            path.write_text(
                '{"phase":"index","kind":"llm","usage":{"total_tokens":9,"prompt_tokens":9,"completion_tokens":0}}\n',
                encoding="utf-8",
            )
            (root / "local-totals.json").write_text(
                '{"index/llm":{"calls":1,"total_tokens":8,"prompt_tokens":8,"completion_tokens":0}}',
                encoding="utf-8",
            )
            _, errs = recompute_local_jsonl_totals(root)
            self.assertTrue(any("index/llm" in e for e in errs))

    def test_assistant_error_bucket_mismatch_detected(self):
        registry = [
            {
                "billing_usage_status": "ok",
                "message_ends": [
                    {"role": "assistant", "usage_status": "error"},
                ],
            }
        ]
        got = summarize_assistant_error_buckets(registry)
        self.assertEqual(got["inner_in_metered_files"], 1)
        self.assertNotEqual(got, ASSISTANT_ERROR_BUCKETS_EXPECTED["baseline"])

    def test_missing_repeat_freeze_rejected(self):
        with tempfile.TemporaryDirectory() as td:
            tmp = Path(td)
            (tmp / "count_live" / "repeat").mkdir(parents=True)
            _, errs = verify_repeat_lane(tmp)
            self.assertTrue(any("freeze" in e for e in errs))

    def test_repeat_answer_id_must_be_400(self):
        with tempfile.TemporaryDirectory() as td:
            tmp = Path(td)
            repeat = tmp / "count_live" / "repeat"
            repeat.mkdir(parents=True)
            freeze = {}
            for slug in ("2", "3", "4", "5"):
                ans = repeat / slug / "answer.json"
                ans.parent.mkdir(parents=True)
                payload = {"id": 99, "answer": "x"}
                ans.write_text(json.dumps(payload), encoding="utf-8")
                freeze[slug] = __import__("hashlib").sha256(ans.read_bytes()).hexdigest()
            (repeat / "freeze.json").write_text(json.dumps(freeze), encoding="utf-8")
            _, errs = verify_repeat_lane(tmp)
            self.assertTrue(
                any(str(REPEAT_ANSWER_QID) in e and "answer.id" in e for e in errs)
            )

    def _copy_frozen_reader_bin(self, repo: Path) -> None:
        src = REPO / "docs" / "acceptance" / "frozen" / "epoch1-uke_reader-init.bin"
        if not src.is_file():
            self.skipTest("frozen reader bin not in repo")
        dest = repo / "docs" / "acceptance" / "frozen" / "epoch1-uke_reader-init.bin"
        dest.parent.mkdir(parents=True, exist_ok=True)
        shutil.copy(src, dest)

    def test_protocol_pins_require_full_historical_key_set(self):
        with tempfile.TemporaryDirectory() as td:
            repo = Path(td)
            tmp = repo / "tmp"
            (tmp / "count_live").mkdir(parents=True)
            (tmp / "hippo").mkdir(parents=True)
            (tmp / "count_live" / "protocol.json").write_text(
                json.dumps({"inputs": {}}), encoding="utf-8"
            )
            (tmp / "hippo" / "protocol.json").write_text(
                json.dumps({"sha256": {}}), encoding="utf-8"
            )
            cl = verify_protocol_file(
                tmp / "count_live" / "protocol.json",
                repo,
                tmp,
                expected_keys=EXPECTED_COUNT_LIVE_PROTOCOL_PIN_KEYS,
            )
            hip = verify_protocol_file(
                tmp / "hippo" / "protocol.json",
                repo,
                tmp,
                expected_keys=EXPECTED_HIPPO_PROTOCOL_PIN_KEYS,
            )
            self.assertNotEqual(cl["_pin_keys"], "ok")
            self.assertIn("missing=", cl["_pin_keys"])
            self.assertNotEqual(hip["_pin_keys"], "ok")
            self.assertIn("missing=", hip["_pin_keys"])

    def test_protocol_full_keys_corrupted_digest_count_live(self):
        with tempfile.TemporaryDirectory() as td:
            repo = Path(td)
            self._copy_frozen_reader_bin(repo)
            tmp = repo / "tmp"
            (tmp / "count_live").mkdir(parents=True)
            digests: dict[str, str] = {}
            from uke_reader.metering import frozen_reader_init_bytes

            for key in sorted(EXPECTED_COUNT_LIVE_PROTOCOL_PIN_KEYS):
                if key == "python/uke_reader/__init__.py":
                    digests[key] = hashlib.sha256(frozen_reader_init_bytes(repo)).hexdigest()
                    continue
                path = repo / key
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_text(key, encoding="utf-8")
                digests[key] = hashlib.sha256(path.read_bytes()).hexdigest()
            corrupt_key = sorted(EXPECTED_COUNT_LIVE_PROTOCOL_PIN_KEYS)[0]
            digests[corrupt_key] = "f" * 64
            (tmp / "count_live" / "protocol.json").write_text(
                json.dumps({"inputs": digests}),
                encoding="utf-8",
            )
            results = verify_protocol_file(
                tmp / "count_live" / "protocol.json",
                repo,
                tmp,
                expected_keys=EXPECTED_COUNT_LIVE_PROTOCOL_PIN_KEYS,
            )
            self.assertNotIn("_pin_keys", results)
            self.assertIn("mismatch", results[corrupt_key])
            for key in EXPECTED_COUNT_LIVE_PROTOCOL_PIN_KEYS - {corrupt_key}:
                self.assertEqual(results[key], "ok", key)

    def test_protocol_full_keys_corrupted_digest_hippo(self):
        with tempfile.TemporaryDirectory() as td:
            repo = Path(td)
            self._copy_frozen_reader_bin(repo)
            tmp = repo / "tmp"
            hip = tmp / "hippo"
            hip.mkdir(parents=True)
            digests: dict[str, str] = {}
            for key in sorted(EXPECTED_HIPPO_PROTOCOL_PIN_KEYS):
                path = _pin_file(repo, tmp, hip, key)
                assert path is not None
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_text(key, encoding="utf-8")
                digests[key] = hashlib.sha256(path.read_bytes()).hexdigest().upper()
            corrupt_key = sorted(EXPECTED_HIPPO_PROTOCOL_PIN_KEYS)[0]
            digests[corrupt_key] = "F" * 64
            (hip / "protocol.json").write_text(
                json.dumps({"sha256": digests}),
                encoding="utf-8",
            )
            results = verify_protocol_file(
                hip / "protocol.json",
                repo,
                tmp,
                expected_keys=EXPECTED_HIPPO_PROTOCOL_PIN_KEYS,
            )
            self.assertNotIn("_pin_keys", results)
            self.assertIn("mismatch", results[corrupt_key])
            for key in EXPECTED_HIPPO_PROTOCOL_PIN_KEYS - {corrupt_key}:
                self.assertEqual(results[key], "ok", key)

    def test_protocol_missing_digest_value_fails_closed(self):
        with tempfile.TemporaryDirectory() as td:
            repo = Path(td)
            tmp = repo / "count_live"
            tmp.mkdir(parents=True)
            keys = sorted(EXPECTED_COUNT_LIVE_PROTOCOL_PIN_KEYS)
            inputs = {k: "a" * 64 for k in keys}
            inputs[keys[0]] = None
            (tmp / "protocol.json").write_text(json.dumps({"inputs": inputs}), encoding="utf-8")
            results = verify_protocol_file(
                tmp / "protocol.json",
                repo,
                tmp.parent,
                expected_keys=EXPECTED_COUNT_LIVE_PROTOCOL_PIN_KEYS,
            )
            self.assertEqual(results[keys[0]], "missing digest")

    def test_scan_events_late_raw_wins_over_earlier_message_end(self):
        with tempfile.TemporaryDirectory() as td:
            ev = Path(td) / "events0.jsonl"
            ev.write_text(
                "\n".join(
                    [
                        '{"type":"message_end","message":{"role":"assistant","usage":{"totalTokens":50,"input":1,"output":1,"cacheRead":0,"cacheWrite":0}}}',
                        '{"entry":{"data":{"kind":"raw","corrected":{"totalTokens":77,"inputTokens":10,"outputTokens":67,"cacheReadTokens":0,"cacheWriteTokens":0}}}}',
                    ]
                ),
                encoding="utf-8",
            )
            scanned = _scan_events_file(ev)
            self.assertEqual(scanned["billing_receipt_source"], "raw")
            self.assertEqual(scanned["billing_receipt"]["totalTokens"], 77)
            self.assertEqual(len(scanned["raw_events"]), 1)
            self.assertEqual(len(scanned["message_ends"]), 1)

    def test_scan_events_prefers_raw_receipt_over_message_end(self):
        with tempfile.TemporaryDirectory() as td:
            ev = Path(td) / "events0.jsonl"
            ev.write_text(
                "\n".join(
                    [
                        '{"entry":{"data":{"kind":"raw","corrected":{"totalTokens":99,"inputTokens":1,"outputTokens":2,"cacheReadTokens":0,"cacheWriteTokens":0,"reasoningTokens":5}}}}',
                        '{"type":"message_end","message":{"role":"assistant","usage":{"totalTokens":50,"input":1,"output":1,"cacheRead":0,"cacheWrite":0}}}',
                    ]
                ),
                encoding="utf-8",
            )
            scanned = _scan_events_file(ev)
            self.assertEqual(scanned["billing_receipt_source"], "raw")
            self.assertEqual(scanned["billing_receipt"]["totalTokens"], 99)

    def test_build_attempt_registry_lists_message_end_ordinals(self):
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            attempt = root / "1" / "0"
            attempt.mkdir(parents=True)
            (attempt / "decision.json").write_text("{}", encoding="utf-8")
            (attempt / "events0.jsonl").write_text(
                '{"type":"message_end","message":{"role":"system","usage":{"totalTokens":0}}}\n'
                '{"type":"message_end","message":{"role":"assistant","usage":{"totalTokens":3,"input":1,"output":2,"cacheRead":0,"cacheWrite":0}}}\n',
                encoding="utf-8",
            )
            rows = build_attempt_registry("test", [root])
            self.assertEqual(len(rows), 1)
            self.assertEqual(len(rows[0]["message_ends"]), 2)
            self.assertEqual(rows[0]["message_ends"][1]["ordinal"], 1)


if __name__ == "__main__":
    unittest.main()
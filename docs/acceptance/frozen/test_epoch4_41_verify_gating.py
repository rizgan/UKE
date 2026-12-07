"""Regression: stale verify-result JSON cannot yield full acceptance without live run."""
from __future__ import annotations

import importlib.util
import json
import sys
import unittest
import copy
from unittest.mock import patch
from pathlib import Path

ROOT = Path(__file__).resolve().parent
REPO = ROOT.parents[2]
RESULT_PATH = ROOT / "epoch4-41-verify-result.json"


def _load_verifier():
    path = ROOT / "epoch4_41_verify.py"
    spec = importlib.util.spec_from_file_location("epoch4_41_verify", path)
    mod = importlib.util.module_from_spec(spec)
    assert spec.loader is not None
    sys.modules["epoch4_41_verify"] = mod
    spec.loader.exec_module(mod)
    return mod


V = _load_verifier()


def _wave_ok() -> dict:
    return {
        "wave": 0,
        "accepted": True,
        "final_state_ok": True,
        "content_rows_unchanged_after_retries": True,
        "unique_documents": 1,
        "imported_operations": 2,
        "skipped_operations": 6,
    }


class TestEpoch41VerifyGating(unittest.TestCase):
    def _sample_passing_summary(self) -> dict:
        if RESULT_PATH.is_file():
            data = json.loads(RESULT_PATH.read_text(encoding="utf-8"))
            if V.concurrent_identical_gate_ok(data.get("db_concurrent_identical") or {}):
                return data
        return {
            "verify_run_id": "00000000-0000-4000-8000-000000000099",
            "binary_sha256": "deadbeef",
            "db_surreal_checks_ok": True,
            "db_open_quote_fail": 0,
            "db_bulk_database": "epoch41_ec63632d_iso_1",
            "db_dose_fixture": {
                "gap_recovery_after": "needs_review",
                "v1_cell_value": "5",
                "v2_cell_value": "10",
                "negative_bad_source_sha_rejected": True,
                "negative_tampered_locator_reopen_rejected": True,
            },
            "db_provenance_conflict_rejected": "x",
            "db_revert_tampered_locator": {"doc_current_stays_v2": True},
            "db_concurrent_binding": {
                "final_state_ok": True,
                "unique_binding": True,
                "transient_recovery_ok": True,
                "imported_operations": 1,
                "imported_winners_first_wave_or_retry": 1,
            },
            "db_concurrent_identical": {
                "import_counter_semantics": V.IMPORT_COUNTER_SEMANTICS,
                "waves": [_wave_ok() | {"wave": i} for i in range(5)],
                "all_waves_accepted": True,
            },
            "db_external_id_two_archives": {"rejected_second_archive": True},
            "pilot_work_select_unchanged_this_run": True,
            "pilot_work_select_before": {
                "database": V.PILOT_WORK_DB,
                "matches_codex235_row_counts": True,
            },
            "pilot_work_select_after": {"database": V.PILOT_WORK_DB},
            "pilot_isolated_cli_mcp": {
                "database": "epoch41_ec63632d_iso_1",
                "cli_ok": 31,
                "mcp_ok": 31,
                "mcp_session": True,
                "evidence_digest": "abc",
            },
            "live_db_evidence": {
                "executed": True,
                "cli_mcp_required": True,
                "verify_run_id": "00000000-0000-4000-8000-000000000099",
                "binary_sha256": "deadbeef",
                "cli_ok": 31,
                "mcp_ok": 31,
                "evidence_digest": "abc",
            },
        }

    def test_stale_json_no_run_context_fails(self):
        stale = self._sample_passing_summary()
        self.assertFalse(
            V.evaluate_db_ok(
                stale,
                db_required=True,
                binary_sha=stale.get("binary_sha256"),
                run_context=None,
            )
        )

    def test_stale_json_fake_run_context_not_completed_fails(self):
        stale = self._sample_passing_summary()
        ctx = V.RunContext(
            verify_run_id=stale.get("verify_run_id", "stale-replay"),
            started_at="2020-01-01T00:00:00+00:00",
        )
        self.assertFalse(ctx.surreal_completed)
        self.assertFalse(
            V.evaluate_db_ok(
                stale,
                db_required=True,
                binary_sha=stale.get("binary_sha256"),
                run_context=ctx,
            )
        )

    def test_stale_json_without_cli_mcp_evidence_fails(self):
        stale = self._sample_passing_summary()
        stale.pop("live_db_evidence", None)
        stale.pop("pilot_isolated_cli_mcp", None)
        ctx = V.RunContext(
            verify_run_id=stale.get("verify_run_id", ""),
            started_at="2020-01-01T00:00:00+00:00",
            surreal_completed=True,
        )
        self.assertFalse(
            V.evaluate_db_ok(
                stale,
                db_required=True,
                binary_sha=stale.get("binary_sha256"),
                run_context=ctx,
            )
        )

    def test_stale_json_cli_ok_fields_only_fails_without_live_evidence(self):
        stale = self._sample_passing_summary()
        stale["pilot_isolated_cli_mcp"] = {
            "database": "epoch41_ec63632d_iso_1",
            "cli_ok": 31,
            "mcp_ok": 31,
            "mcp_session": True,
        }
        stale.pop("live_db_evidence", None)
        ctx = V.RunContext(
            verify_run_id=stale.get("verify_run_id", ""),
            started_at="2020-01-01T00:00:00+00:00",
            surreal_completed=True,
        )
        self.assertFalse(
            V.evaluate_db_ok(
                stale,
                db_required=True,
                binary_sha=stale.get("binary_sha256"),
                run_context=ctx,
            )
        )

    def test_offline_only_not_db_ok(self):
        stale = self._sample_passing_summary()
        ctx = V.RunContext(
            verify_run_id=stale.get("verify_run_id", ""),
            started_at="2020-01-01T00:00:00+00:00",
            surreal_completed=True,
        )
        self.assertFalse(
            V.evaluate_db_ok(
                stale,
                db_required=False,
                binary_sha=stale.get("binary_sha256"),
                run_context=ctx,
            )
        )

    def test_multiple_imported_ok_when_final_state_unique(self):
        block = {
            "import_counter_semantics": V.IMPORT_COUNTER_SEMANTICS,
            "waves": [
                {
                    "accepted": True,
                    "final_state_ok": True,
                    "unique_documents": 1,
                    "imported_operations": 6,
                    "skipped_operations": 2,
                }
                for _ in range(5)
            ],
        }
        self.assertTrue(V.concurrent_identical_gate_ok(block))

    def test_legacy_imported_success_only_fails_gate(self):
        block = {
            "import_counter_semantics": V.IMPORT_COUNTER_SEMANTICS,
            "imported_success": 1,
            "waves": [],
        }
        self.assertFalse(V.concurrent_identical_gate_ok(block))

    def test_duplicate_rows_fail_gate(self):
        block = {
            "import_counter_semantics": V.IMPORT_COUNTER_SEMANTICS,
            "waves": [
                {"accepted": False, "final_state_ok": False, "unique_documents": 2}
                for _ in range(5)
            ],
        }
        self.assertFalse(V.concurrent_identical_gate_ok(block))

    def test_binding_provenance_mismatch_fails_gate(self):
        self.assertFalse(
            V.concurrent_binding_gate_ok(
                {
                    "final_state_ok": False,
                    "unique_binding": False,
                    "transient_recovery_ok": True,
                    "imported_operations": 1,
                }
            )
        )

    def test_transient_not_recovered_fails_binding_gate(self):
        self.assertFalse(
            V.concurrent_binding_gate_ok(
                {
                    "final_state_ok": True,
                    "unique_binding": True,
                    "transient_recovery_ok": False,
                    "imported_operations": 1,
                }
            )
        )

    def test_permanent_error_not_counted_transient(self):
        row = {
            "exit": 1,
            "stdout": "run_id=x imported=0 skipped=0 failed=1\n",
            "stderr": 'external_id binding immutable: stored "a" != manifest "b"',
        }
        self.assertFalse(V.is_transient_import_error(row))

    def test_resource_busy_is_transient(self):
        row = {
            "exit": 1,
            "stdout": "",
            "stderr": "Transaction conflict: Resource busy. This transaction can be retried",
        }
        self.assertTrue(V.is_transient_import_error(row))

    def test_retry_exhaustion_fails_recovery_assertion(self):
        first = [
            {
                "call": 1,
                "exit": 1,
                "stdout": "",
                "stderr": "Resource busy. This transaction can be retried",
            }
        ]
        retries = [
            {
                "call": 1,
                "retry_attempt": i,
                "exit": 1,
                "stdout": "",
                "stderr": "Resource busy. This transaction can be retried",
            }
            for i in range(1, 4)
        ]
        with self.assertRaises(AssertionError):
            V.assert_transient_recovery(first, retries, max_attempts=3, require_all_exit_zero=True)


class RaceEvidenceTests(unittest.TestCase):
    def test_validate_stored_rows_against_fixture(self):
        raw = b"# fixture\n"
        sha = V.excerpt_sha(raw)
        key = {"corpus_id": "c", "archive_id": "a"}
        provenance = dict(key, source_object_sha256=sha, source_record="fixture/same.md",
                          profile="medicine", external_id="ext")
        rows = {
            "archive": [dict(provenance, imported_markdown_sha256=sha)],
            "doc_version": [dict(provenance, version_sha256=sha, byte_len=len(raw),
                                 raw_utf8=raw.decode(), raw_b64=V.base64.b64encode(raw).decode())],
            "doc_current": [dict(key, version_sha256=sha)],
            "paragraph": [dict(key, version_sha256=sha, para_index=0, byte_start=0, byte_end=len(raw))],
        }

        def validate(data):
            with patch.object(V, "import_content_rows", return_value=data):
                return V.validate_identical_race_final_state("db", "c", "a", sha, expected_external_id="ext")

        self.assertTrue(validate(rows)["final_state_ok"])
        for table, field, value in [
            ("archive", "source_object_sha256", "wrong"),
            ("doc_version", "source_object_sha256", "wrong"),
            ("doc_version", "original_locator_json", "{}"),
            ("doc_version", "raw_utf8", "wrong"),
            ("doc_version", "raw_b64", "wrong"),
            ("paragraph", "byte_end", 1),
            ("paragraph", "para_index", 1),
        ]:
            with self.subTest(table=table, field=field):
                changed = copy.deepcopy(rows)
                changed[table][0][field] = value
                with self.assertRaises(AssertionError):
                    validate(changed)
        with self.assertRaises(AssertionError):
            validate(dict(rows, paragraph=[]))

    def test_snapshot_preserves_unprojected_fields(self):
        def query(db, sql):
            self.assertTrue(sql.startswith("SELECT * FROM "))
            return [{"result": [{"created_at": "t1"}]}]

        with patch.object(V, "surreal_sql", side_effect=query):
            rows = V.import_content_rows("db", "c", "a")
        self.assertEqual(len(rows), 6)
        self.assertTrue(all(result == [{"created_at": "t1"}] for result in rows.values()))

    def test_binding_failures_require_specific_rejection(self):
        first = {"call": 1, "exit": 1, "stderr": "Resource busy"}
        failure = dict(first, imported=0, skipped=0, failed=1, stderr="disk failure")
        binding = dict(failure, stderr='import 1: archive 1 external_id binding immutable: stored "a" != manifest "b"')
        for result in (failure, binding):
            for wave, retries in (([result], []), ([first], [result])):
                def check():
                    V.assert_transient_recovery(wave, retries, require_all_exit_zero=False,
                                                allow_permanent_on_retry=True)
                if result is binding:
                    check()
                else:
                    with self.assertRaises(AssertionError):
                        check()


if __name__ == "__main__":
    unittest.main()
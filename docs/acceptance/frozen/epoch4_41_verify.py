"""Epoch 4.1 acceptance verifier (offline + Surreal when configured)."""
from __future__ import annotations

import base64
import hashlib
import json
import os
import re
import subprocess
import sys
import tempfile
import threading
import time
import urllib.error
import urllib.request
import uuid
from dataclasses import dataclass, field
from datetime import datetime, timezone
from pathlib import Path

ROOT = Path(__file__).resolve().parent
REPO = ROOT.parents[2]
MANIFEST = ROOT / "epoch4-41-pilot-manifest.json"
PRIMARY_ZIP = ROOT / "epoch4-primary.zip"
RESULT_PATH = ROOT / "epoch4-41-verify-result.json"
PILOT_DATA_DIR = REPO / "tmp" / "epoch4-41-data"
PILOT_IDS_PATH = REPO / "tmp" / "epoch4-41-ids.txt"
STAND_DB_PREFIX = "epoch41_ec63632d"
PILOT_WORK_DB = "epoch41_ec63632d"
# Pre-work pilot row fingerprints (Codex review session 235, 7 Dec 2026) — quote-open batch hash only;
# per-table SHA256 digests were not published before uke-102 work began.
PILOT_BASELINE_CODEX235 = {
    "source": "docs/acceptance/epoch4-1-codex-review.md (повторная приёмка Cursor №235)",
    "captured_before": "uke-102 blocker session",
    "quote_open_sorted_json_sha256": "1e7026eb8cf8cf567e367cb75685da1f6ee7c2d7d0279ed4151cb85f953b7ab3",
    "row_counts": {
        "corpus": 1,
        "archive": 30,
        "doc_version": 35,
        "doc_current": 30,
        "paragraph": 227,
        "chapter": 0,
        "chapter_sentence": 0,
    },
    "manifest_sha256": "3963a3b7bb4b94185063ce48c9dcff483c23ba30e404ec38779fa2c4a2926700",
    "note": "uke-102 post-hoc SELECT hashes do not prove pre-work immutability; compare only to this baseline artifact.",
}
DOSE_V1_JSON = ROOT / "epoch41-dose-v1.json"
DOSE_V2_JSON = ROOT / "epoch41-dose-v2.json"
DOSE_ARCHIVE_ID = "948410001"

# imported/skipped/failed come from src/import_doc.rs ImportReport after each CLI import.
# imported counts documents where import_one returned ImportOutcome::Imported (a write path ran),
# not the number of unique new rows — concurrent races may each report imported=1 while DB dedupes.
# skipped counts ImportOutcome::Skipped (NoOp: version complete and doc_current already matches).
IMPORT_COUNTER_SEMANTICS = {
    "imported": "completed import operations (writes), not unique new documents",
    "skipped": "unchanged doc_current / no-op reimport",
    "failed": "per-document batch failures",
    "source": "src/import_doc.rs ImportReport + main.rs run_id=… imported=… line",
}

IMPORT_COUNTERS_RE = re.compile(
    r"imported=(\d+)\s+skipped=(\d+)\s+failed=(\d+)"
)


def excerpt_sha(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


@dataclass
class RunContext:
    """In-process verifier run; surreal_completed is never written to result JSON."""

    verify_run_id: str
    started_at: str
    live_runs: list[dict] = field(default_factory=list)
    surreal_completed: bool = False

    @classmethod
    def begin(cls) -> RunContext:
        return cls(
            verify_run_id=str(uuid.uuid4()),
            started_at=datetime.now(timezone.utc).isoformat(),
        )

    def record_live(self, **entry: object) -> None:
        row = dict(entry)
        row.setdefault("at_utc", datetime.now(timezone.utc).isoformat())
        self.live_runs.append(row)


def canonical_quote_open_batch_digest(payloads: list[dict]) -> str:
    """Sorted JSON keys, same rule as Codex-235 quote batch SHA."""
    return excerpt_sha(
        json.dumps(payloads, sort_keys=True, ensure_ascii=False).encode("utf-8")
    )


def compute_cli_mcp_live_evidence(
    verify_run_id: str,
    binary_sha256: str,
    isolated_db: str,
    cli_payloads: list[dict],
    *,
    mcp_ok: int,
) -> dict:
    text_digests = [excerpt_sha(p["text"].encode("utf-8")) for p in cli_payloads]
    batch_digest = canonical_quote_open_batch_digest(cli_payloads)
    core = {
        "verify_run_id": verify_run_id,
        "binary_sha256": binary_sha256,
        "database": isolated_db,
        "cli_ok": len(cli_payloads),
        "mcp_ok": mcp_ok,
        "quote_text_sha256": text_digests,
        "quote_payload_sorted_sha256": batch_digest,
        "cli_mcp_required": True,
        "executed": True,
        "work_pilot_mutations": "none",
    }
    core["evidence_digest"] = excerpt_sha(
        json.dumps(
            {k: v for k, v in core.items() if k != "evidence_digest"},
            sort_keys=True,
            ensure_ascii=False,
        ).encode("utf-8")
    )
    return core


def evaluate_db_ok(
    summary: dict,
    *,
    db_required: bool,
    binary_sha: str | None,
    run_context: RunContext | None,
) -> bool:
    """Full DB acceptance gate. Requires live in-process run_context (not replayable from JSON alone)."""
    if not db_required or not binary_sha:
        return False
    if run_context is None or not run_context.surreal_completed:
        return False
    if summary.get("verify_run_id") != run_context.verify_run_id:
        return False

    live = summary.get("live_db_evidence") or {}
    iso_cli_mcp = summary.get("pilot_isolated_cli_mcp") or {}
    if live.get("executed") is not True or live.get("cli_mcp_required") is not True:
        return False
    if live.get("verify_run_id") != run_context.verify_run_id:
        return False
    if live.get("binary_sha256") != binary_sha:
        return False
    digest = live.get("evidence_digest")
    if not digest or digest != iso_cli_mcp.get("evidence_digest"):
        return False
    if live.get("cli_ok") != 31 or live.get("mcp_ok") != 31:
        return False
    if iso_cli_mcp.get("cli_ok") != 31 or iso_cli_mcp.get("mcp_ok") != 31:
        return False
    if iso_cli_mcp.get("mcp_session") is not True:
        return False

    pilot_before = summary.get("pilot_work_select_before") or {}
    pilot_after = summary.get("pilot_work_select_after") or {}
    dose = summary.get("db_dose_fixture") or {}
    bulk_db = summary.get("db_bulk_database", "")

    return (
        summary.get("db_surreal_checks_ok") is True
        and summary.get("db_open_quote_fail", 1) == 0
        and summary.get("db_skipped") is None
        and bulk_db != PILOT_WORK_DB
        and (iso_cli_mcp.get("database") or "") != PILOT_WORK_DB
        and dose.get("gap_recovery_after") == "needs_review"
        and dose.get("v1_cell_value") == "5"
        and dose.get("v2_cell_value") == "10"
        and dose.get("negative_bad_source_sha_rejected") is True
        and dose.get("negative_tampered_locator_reopen_rejected") is True
        and bool(summary.get("db_provenance_conflict_rejected"))
        and (summary.get("db_revert_tampered_locator") or {}).get("doc_current_stays_v2")
        is True
        and concurrent_binding_gate_ok(summary.get("db_concurrent_binding") or {})
        and concurrent_identical_gate_ok(summary.get("db_concurrent_identical") or {})
        and (summary.get("db_external_id_two_archives") or {}).get("rejected_second_archive")
        is True
        and pilot_before.get("matches_codex235_row_counts") is True
        and summary.get("pilot_work_select_unchanged_this_run") is True
        and pilot_before.get("database") == PILOT_WORK_DB
        and pilot_after.get("database") == PILOT_WORK_DB
    )


def uke_bin() -> Path:
    exe = REPO / "target" / "release" / "uke.exe"
    if not exe.is_file():
        exe = REPO / "target" / "debug" / "uke.exe"
    return exe


def quote_uri(corpus: str, archive: str, version_sha: str, start: int, end: int) -> str:
    return f"uke://quote/{corpus}/{archive}/{version_sha}/{start}/{end}"


def verify_manifest_structure(manifest: dict) -> dict:
    assert manifest["schema"] == "uke.epoch4.adapter_manifest.v1"
    docs = manifest["documents"]
    assert len(docs) == 30
    profiles = {p: sum(1 for d in docs if d["profile"] == p) for p in ("history", "law", "medicine")}
    assert profiles == {"history": 10, "law": 10, "medicine": 10}
    externals: set[tuple[str, str]] = set()
    archives: set[str] = set()
    source_records: set[str] = set()
    quotes_total = 0
    for doc in docs:
        assert doc["archive_id"] not in archives
        archives.add(doc["archive_id"])
        key = (manifest["corpus_id"], doc["external_id"])
        assert key not in externals
        externals.add(key)
        source_records.add(doc["source_record"])
        quotes_total += len(doc.get("control_quotes") or [])
    # Ten independent upstream records per history profile slot (no excerpt-only duplicates).
    history_records = {
        d["source_record"] for d in docs if d["profile"] == "history"
    }
    assert len(history_records) == 10
    return {
        "documents": len(docs),
        "profiles": profiles,
        "unique_external_ids": len(externals),
        "unique_source_records_history": len(history_records),
        "control_quote_slots": quotes_total,
        "manifest_sha256": excerpt_sha(MANIFEST.read_bytes()),
    }


def verify_materialized(data_dir: Path, manifest: dict) -> dict:
    opened = failed = 0
    for doc in manifest["documents"]:
        path = data_dir / f"{doc['archive_id']}.md"
        assert path.is_file(), doc["archive_id"]
        raw = path.read_bytes()
        assert excerpt_sha(raw) == doc["imported_markdown_sha256"], doc["archive_id"]
        for cq in doc.get("control_quotes") or []:
            ex = raw[cq["byte_start"] : cq["byte_end"]]
            if excerpt_sha(ex) == cq["excerpt_sha256"]:
                opened += 1
            else:
                failed += 1
    return {
        "control_quotes_opened": opened,
        "control_quotes_failed": failed,
        "control_quote_rate": opened / max(1, opened + failed),
    }


def verify_import_id_list(ids_path: Path, manifest: dict) -> None:
    lines = [ln.strip() for ln in ids_path.read_text(encoding="utf-8").splitlines() if ln.strip()]
    expected = [d["archive_id"] for d in manifest["documents"]]
    assert lines == expected, "import ids list must match adapter manifest order exactly"


def run_uke(args: list[str], *, env: dict | None = None) -> str:
    merged = os.environ.copy()
    if env:
        merged.update(env)
    out = subprocess.check_output([str(uke_bin()), *args], cwd=REPO, env=merged, stderr=subprocess.STDOUT)
    return out.decode("utf-8", errors="replace")


def parse_import_counters(stdout: str) -> dict[str, int] | None:
    for line in reversed(stdout.splitlines()):
        m = IMPORT_COUNTERS_RE.search(line)
        if m:
            return {
                "imported": int(m.group(1)),
                "skipped": int(m.group(2)),
                "failed": int(m.group(3)),
            }
    return None


def run_import_capture(args: list[str], *, env: dict | None = None) -> dict:
    """subprocess.run preserves Windows exit codes; absent counters stay null."""
    merged = os.environ.copy()
    if env:
        merged.update(env)
    proc = subprocess.run(
        [str(uke_bin()), *args],
        cwd=REPO,
        env=merged,
        capture_output=True,
    )
    stdout = proc.stdout.decode("utf-8", errors="replace")
    stderr = proc.stderr.decode("utf-8", errors="replace")
    counters = parse_import_counters(stdout)
    out: dict = {
        "exit": proc.returncode,
        "stdout": stdout,
        "stderr": stderr,
        "imported": counters["imported"] if counters else None,
        "skipped": counters["skipped"] if counters else None,
        "failed": counters["failed"] if counters else None,
    }
    return out


def is_transient_import_error(result: dict) -> bool:
    """Retryable SurrealDB txn conflicts only — not provenance/binding rejections."""
    if result.get("exit") == 0:
        return False
    text = f"{result.get('stdout', '')}\n{result.get('stderr', '')}".lower()
    if "external_id binding immutable" in text:
        return False
    if "provenance" in text and "conflict" in text:
        return False
    if "preflight failed" in text and "can be retried" not in text:
        return False
    if "can be retried" in text or "resource busy" in text:
        return True
    if "notexecuted" in text or "failed transaction" in text:
        return True
    if "transaction conflict" in text:
        return True
    return False


def is_binding_rejection(row: dict) -> bool:
    return (
        row.get("exit") == 1
        and (row.get("imported"), row.get("skipped"), row.get("failed")) == (0, 0, 1)
        and re.search(
            r'^import (\d+): archive \1 external_id binding immutable: stored "([^"]+)" != manifest "([^"]+)"$',
            row.get("stderr", ""), re.MULTILINE,
        ) is not None
    )


def run_barrier_import_wave(
    call_specs: list[dict],
    *,
    env: dict,
) -> list[dict]:
    """Eight workers wait on a barrier, then release together; preserves real exit codes."""
    n = len(call_specs)
    assert n == 8, f"expected 8 concurrent calls, got {n}"
    barrier = threading.Barrier(n)
    results: list[dict | None] = [None] * n
    start_epoch = time.time()

    def _worker(idx: int) -> None:
        barrier.wait()
        spec = call_specs[idx]
        row = run_import_capture(spec["args"], env=env)
        row["call"] = idx + 1
        if "manifest" in spec:
            row["manifest"] = spec["manifest"]
        results[idx] = row

    threads = [threading.Thread(target=_worker, args=(i,)) for i in range(n)]
    for t in threads:
        t.start()
    for t in threads:
        t.join()
    assert all(r is not None for r in results)
    wave = list(results)  # type: ignore[list-item]
    for row in wave:
        row["wave_start_epoch"] = start_epoch
    return wave


def retry_transient_calls(
    call_specs: list[dict],
    first_wave: list[dict],
    *,
    env: dict,
    max_attempts: int = 3,
) -> list[dict]:
    """Retry only transient failures with the same args/manifest bytes after wave 1."""
    retries: list[dict] = []
    for idx, row in enumerate(first_wave):
        if row.get("exit") == 0:
            continue
        if not is_transient_import_error(row):
            continue
        spec = call_specs[idx]
        attempt = 0
        last = row
        while attempt < max_attempts and last.get("exit") != 0 and is_transient_import_error(last):
            attempt += 1
            last = run_import_capture(spec["args"], env=env)
            last["call"] = idx + 1
            last["retry_attempt"] = attempt
            retries.append(last)
    return retries


def assert_transient_recovery(
    first_wave: list[dict],
    retries: list[dict],
    *,
    max_attempts: int = 3,
    require_all_exit_zero: bool,
    allow_permanent_on_retry: bool = False,
) -> None:
    retry_by_call: dict[int, list[dict]] = {}
    for row in retries:
        retry_by_call.setdefault(int(row["call"]), []).append(row)
    for row in first_wave:
        call = int(row["call"])
        if row.get("exit") == 0:
            continue
        if not is_transient_import_error(row):
            assert allow_permanent_on_retry and is_binding_rejection(row), f"unexpected failure: {row}"
            continue
        attempts = retry_by_call.get(call, [])
        if len(attempts) > max_attempts:
            raise AssertionError(f"call {call} exceeded {max_attempts} transient retries")
        recovered = any(r.get("exit") == 0 for r in attempts)
        settled_permanent = allow_permanent_on_retry and attempts and is_binding_rejection(attempts[-1])
        if not recovered and not settled_permanent:
            raise AssertionError(f"call {call} transient failure not recovered: {row}")
    if require_all_exit_zero:
        final_by_call: dict[int, dict] = {}
        for row in first_wave:
            final_by_call[int(row["call"])] = row
        for row in retries:
            if row.get("exit") == 0:
                final_by_call[int(row["call"])] = row
        bad = [c for c, r in final_by_call.items() if r.get("exit") != 0]
        if bad:
            raise AssertionError(f"calls not exit 0 after retries: {bad}")


def import_content_rows(db: str, corpus_id: str, archive_id: str) -> dict:
    """Full rows for content tables; corpus/import_run/metadata fetched separately."""

    rows = {}
    for table in ("archive", "doc_version", "doc_current", "paragraph", "chapter", "chapter_sentence"):
        where = f"corpus_id = {json.dumps(corpus_id)}"
        if table not in ("chapter", "chapter_sentence"):
            where += f" AND archive_id = {json.dumps(archive_id)}"
        rows[table] = surreal_sql(db, f"SELECT * FROM {table} WHERE {where} ORDER BY id;")[0]["result"]
    return rows



def import_metadata_rows(db: str, corpus_id: str) -> dict:
    def select(stmt: str) -> list:
        return surreal_sql(db, stmt)[0]["result"]

    return {
        "corpus": select(
            "SELECT corpus_id, title, created_at "
            f"FROM corpus WHERE corpus_id = {json.dumps(corpus_id)} ORDER BY corpus_id;"
        ),
        "import_run": select(
            "SELECT run_id, archive_id, version_sha256, status, detail, created_at "
            f"FROM import_run WHERE corpus_id = {json.dumps(corpus_id)} ORDER BY created_at;"
        ),
    }


def validate_identical_race_final_state(
    db: str,
    corpus_id: str,
    archive_id: str,
    expected_md_sha: str,
    *,
    expected_external_id: str,
) -> dict:
    rows = import_content_rows(db, corpus_id, archive_id)
    assert len(rows["archive"]) == 1, rows["archive"]
    assert len(rows["doc_version"]) == 1, rows["doc_version"]
    assert len(rows["doc_current"]) == 1, rows["doc_current"]
    arch = rows["archive"][0]
    ver = rows["doc_version"][0]
    cur = rows["doc_current"][0]
    assert arch["external_id"] == expected_external_id == ver["external_id"]
    assert arch["imported_markdown_sha256"] == expected_md_sha
    assert ver["version_sha256"] == expected_md_sha == cur["version_sha256"]
    for record in (arch, ver):
        assert record.get("source_object_sha256") == expected_md_sha, "source SHA mismatch"
        assert record.get("source_record") == "fixture/same.md", "source record mismatch"
        assert record.get("profile") == "medicine", "profile mismatch"
    assert ver.get("original_locator_json") in (None, "", "null"), "unexpected original locator"
    raw = ver["raw_utf8"].encode("utf-8")
    assert excerpt_sha(raw) == expected_md_sha, "raw_utf8 mismatch"
    assert ver.get("raw_b64") == base64.b64encode(raw).decode("ascii"), "raw_b64 mismatch"
    assert ver.get("byte_len") == len(raw), "byte length mismatch"
    assert len(rows["paragraph"]) == 1, "expected one fixture paragraph"
    para = rows["paragraph"][0]
    for record in (arch, ver, cur, para):
        assert record.get("corpus_id") == corpus_id and record.get("archive_id") == archive_id
    assert para.get("version_sha256") == expected_md_sha, "paragraph version mismatch"
    assert (para.get("para_index"), para.get("byte_start"), para.get("byte_end")) == (0, 0, len(raw))
    return {
        "final_state_ok": True,
        "unique_archive_rows": 1,
        "unique_doc_version_rows": 1,
        "unique_doc_current_rows": 1,
        "paragraph_rows": len(rows["paragraph"]),
        "content_rows": rows,
    }


def validate_binding_race_final_state(db: str, corpus_id: str, archive_id: str) -> dict:
    rows = import_content_rows(db, corpus_id, archive_id)
    assert len(rows["archive"]) == 1, rows["archive"]
    assert len(rows["doc_current"]) == 1, rows["doc_current"]
    bound = rows["archive"][0]["external_id"]
    version_externals = {v["external_id"] for v in rows["doc_version"]}
    assert len(version_externals) == 1 and bound in version_externals
    return {
        "final_state_ok": True,
        "unique_binding": True,
        "archive_external_id": bound,
        "doc_version_external_id": bound,
        "content_rows": rows,
    }


def count_import_operations(wave: list[dict], retries: list[dict]) -> dict:
    imported_ops = 0
    skipped_ops = 0
    for row in wave + retries:
        if row.get("exit") != 0:
            continue
        imp = row.get("imported")
        sk = row.get("skipped")
        if imp is not None:
            imported_ops += int(imp)
        if sk is not None:
            skipped_ops += int(sk)
    return {"imported_operations": imported_ops, "skipped_operations": skipped_ops}


def concurrent_identical_gate_ok(block: dict) -> bool:
    if block.get("import_counter_semantics") != IMPORT_COUNTER_SEMANTICS:
        return False
    waves = block.get("waves") or []
    if len(waves) != 5:
        return False
    return all(w.get("accepted") is True for w in waves)


def concurrent_binding_gate_ok(block: dict) -> bool:
    return (
        block.get("final_state_ok") is True
        and block.get("unique_binding") is True
        and block.get("transient_recovery_ok") is True
        and block.get("imported_operations", 0) >= 1
    )


def isolated_db_name() -> str:
    explicit = os.environ.get("UKE_EPOCH41_ISOLATED_DB", "").strip()
    if explicit:
        return explicit
    base = os.environ.get("UKE_EPOCH41_DB", "").strip()
    if base.startswith(STAND_DB_PREFIX):
        return f"{base}_iso_{os.getpid()}"
    return f"{STAND_DB_PREFIX}_iso_{os.getpid()}"


def bulk_verify_db_name() -> tuple[str, str | None]:
    """Never return the live pilot work DB for init-schema/import."""
    requested = os.environ.get("UKE_EPOCH41_DB", "").strip()
    if not requested or requested == PILOT_WORK_DB:
        iso = f"{STAND_DB_PREFIX}_iso_{os.getpid()}"
        redirect = requested or "(default)"
        return iso, f"{redirect} -> {iso}"
    if requested == PILOT_WORK_DB:
        raise AssertionError("UKE_EPOCH41_DB must not target live pilot DB for bulk import")
    return requested, None


def iter_control_quotes(manifest: dict) -> list[tuple[dict, dict, str]]:
    """(doc, control_quote, quote_uri) for every control quote slot."""
    corpus = manifest["corpus_id"]
    out: list[tuple[dict, dict, str]] = []
    for doc in manifest["documents"]:
        for cq in doc.get("control_quotes") or []:
            uri = quote_uri(
                corpus,
                doc["archive_id"],
                doc["imported_markdown_sha256"],
                cq["byte_start"],
                cq["byte_end"],
            )
            out.append((doc, cq, uri))
    return out


def pilot_work_select_snapshot(label: str) -> dict:
    """Read-only SELECT on live pilot DB — no uke CLI/MCP (MCP runs apply_schema)."""
    corpus = "epoch4-pilot-41"

    def q(stmt: str) -> list:
        return surreal_sql(PILOT_WORK_DB, stmt)[0]["result"]

    tables = {
        table: q(f"SELECT * FROM {table} WHERE corpus_id = {json.dumps(corpus)} ORDER BY id;")
        for table in PILOT_BASELINE_CODEX235["row_counts"]
    }
    row_counts = {table: len(records) for table, records in tables.items()}
    digest = excerpt_sha(
        json.dumps(tables, sort_keys=True, ensure_ascii=False).encode("utf-8")
    )
    baseline_counts = PILOT_BASELINE_CODEX235["row_counts"]
    matches_baseline = row_counts == baseline_counts
    return {
        "label": label,
        "database": PILOT_WORK_DB,
        "method": "surreal_sql_select_only",
        "row_counts": row_counts,
        "sha256": digest,
        "matches_codex235_row_counts": matches_baseline,
        "codex235_row_counts": baseline_counts,
    }


def fixture_table_snapshot(db: str, corpus_id: str, archive_id: str) -> dict:
    """Fingerprint every column of the fixture's content rows before and after rejection."""
    payload = import_content_rows(db, corpus_id, archive_id)
    digest = excerpt_sha(json.dumps(payload, sort_keys=True, ensure_ascii=False).encode("utf-8"))
    return {"sha256": digest, "rows": {k: len(v) for k, v in payload.items()}}


def load_dotenv_map(path: Path) -> dict[str, str]:
    out: dict[str, str] = {}
    if not path.is_file():
        return out
    for line in path.read_text(encoding="utf-8").splitlines():
        stripped = line.strip()
        if not stripped or stripped.startswith("#") or "=" not in stripped:
            continue
        key, value = stripped.split("=", 1)
        out[key.strip()] = value.strip().strip('"').strip("'")
    return out


def surreal_sql(database: str, statements: str) -> list:
    dotenv = load_dotenv_map(REPO / ".env")
    url = dotenv.get("UKE_SURREAL_URL", "http://127.0.0.1:28741").rstrip("/")
    ns = dotenv.get("UKE_SURREAL_NS", "uke")
    user = dotenv.get("UKE_SURREAL_USER") or dotenv.get("SURREAL_USER", "root")
    password = dotenv.get("UKE_SURREAL_PASS") or dotenv.get("SURREAL_PASS", "")
    if not password:
        raise AssertionError("Surreal credentials missing in .env")
    auth = base64.b64encode(f"{user}:{password}".encode("utf-8")).decode("ascii")
    req = urllib.request.Request(
        f"{url}/sql",
        data=statements.encode("utf-8"),
        headers={
            "Authorization": f"Basic {auth}",
            "Surreal-NS": ns,
            "Surreal-DB": database,
            "Content-Type": "text/plain",
            "Accept": "application/json",
        },
        method="POST",
    )
    try:
        with urllib.request.urlopen(req, timeout=120) as resp:
            body = resp.read().decode("utf-8", errors="replace")
    except urllib.error.HTTPError as exc:
        body = exc.read().decode("utf-8", errors="replace")
        raise AssertionError(f"Surreal SQL HTTP {exc.code}: {body[-2000:]}") from exc
    parsed = json.loads(body)
    for item in parsed:
        if item.get("status") != "OK":
            raise AssertionError(f"Surreal SQL failed: {item}")
    return parsed


def surreal_select_status(database: str, corpus_id: str, sentence_id: str) -> str:
    q = (
        "SELECT review_status FROM chapter_sentence "
        f"WHERE corpus_id = {json.dumps(corpus_id)} "
        f"AND sentence_id = {json.dumps(sentence_id)} "
        "LIMIT 1;"
    )
    rows = surreal_sql(database, q)
    result = rows[0].get("result") if rows else None
    if not result:
        raise AssertionError(f"chapter_sentence {sentence_id} missing in {database}")
    return result[0]["review_status"]


def build_dose_manifest(corpus_id: str, *, version: int) -> dict:
    sys.path.insert(0, str(REPO / "python"))
    from uke_adapter.materialize import locator_for_record, table_fixture_markdown  # noqa: WPS433

    source_path = DOSE_V1_JSON if version == 1 else DOSE_V2_JSON
    upstream = source_path.read_bytes()
    doc_json = json.loads(upstream.decode("utf-8"))
    md = table_fixture_markdown(doc_json)
    dose = "5" if version == 1 else "10"
    row_pos = md.find(b"| Treatment |")
    col_start = md.find(dose.encode("utf-8"), row_pos)
    col_end = col_start + len(dose)
    excerpt = md[col_start:col_end]
    source_record = f"fixture/epoch41-dose-v{version}.json"
    return {
        "schema": "uke.epoch4.adapter_manifest.v1",
        "corpus_id": corpus_id,
        "documents": [
            {
                "archive_id": DOSE_ARCHIVE_ID,
                "profile": "medicine",
                "external_id": "fixture/dose-table/948410001",
                "source_record": source_record,
                "source_object_sha256": excerpt_sha(upstream),
                "imported_markdown_sha256": excerpt_sha(md),
                "original_locator": locator_for_record(source_record),
                "control_quotes": [
                    {
                        "label": "dose-cell-mg",
                        "byte_start": col_start,
                        "byte_end": col_end,
                        "excerpt_sha256": excerpt_sha(excerpt),
                    }
                ],
            }
        ],
    }


def verify_provenance_conflict_import(
    data_dir: Path,
    ids_path: Path,
    pin_path: Path,
    env: dict,
    summary: dict,
) -> None:
    """Tampered adapter external_id must fail before overwriting sealed archive binding."""
    law_archive = next(
        d["archive_id"]
        for d in json.loads(pin_path.read_bytes())["documents"]
        if d["external_id"] == "contract/1.txt"
    )
    bind_db = f"{isolated_db_name()}_bind_{os.getpid()}"
    run_uke(["init-schema", "--database", bind_db], env=env)
    run_uke(
        [
            "import",
            "--database",
            bind_db,
            "--manifest",
            str(ids_path),
            "--adapter-manifest",
            str(pin_path),
        ],
        env=env,
    )
    tampered = json.loads(pin_path.read_bytes())
    for doc in tampered["documents"]:
        if doc["archive_id"] == law_archive:
            doc["external_id"] = "contract/tampered-conflict.txt"
            break
    tmp_manifest = Path(tempfile.mkdtemp()) / "tampered-manifest.json"
    tmp_manifest.write_text(json.dumps(tampered), encoding="utf-8")
    try:
        run_uke(
            [
                "import",
                "--database",
                bind_db,
                "--manifest",
                str(ids_path),
                "--adapter-manifest",
                str(tmp_manifest),
            ],
            env=env,
        )
        raise AssertionError("conflicting adapter manifest must fail import")
    except subprocess.CalledProcessError:
        summary["db_provenance_conflict_rejected"] = bind_db


def verify_dose_table_two_versions(env: dict, summary: dict) -> None:
    """Two real fixture JSON sources (dose 5 -> 10 mg); reopen via quote-open provenance."""
    sys.path.insert(0, str(REPO / "python"))
    from uke_adapter.materialize import table_fixture_markdown  # noqa: WPS433
    from uke_adapter.upstream import open_original_from_provenance  # noqa: WPS433

    corpus = f"epoch41-dose-{os.getpid()}"
    manifest_v1 = build_dose_manifest(corpus, version=1)
    manifest_v2 = build_dose_manifest(corpus, version=2)
    doc_v1 = manifest_v1["documents"][0]
    doc_v2 = manifest_v2["documents"][0]
    cq_v1 = doc_v1["control_quotes"][0]
    cq_v2 = doc_v2["control_quotes"][0]

    iso_root = Path(tempfile.mkdtemp(prefix="epoch41_dose_fixture_"))
    iso_data = iso_root / "data"
    iso_data.mkdir()
    md_v1 = table_fixture_markdown(json.loads(DOSE_V1_JSON.read_text(encoding="utf-8")))
    md_v2 = table_fixture_markdown(json.loads(DOSE_V2_JSON.read_text(encoding="utf-8")))
    (iso_data / f"{DOSE_ARCHIVE_ID}.md").write_bytes(md_v1)
    ids_path = iso_root / "ids.txt"
    ids_path.write_text(f"{DOSE_ARCHIVE_ID}\n", encoding="utf-8")
    manifest_v1_path = iso_root / "manifest-v1.json"
    manifest_v2_path = iso_root / "manifest-v2.json"
    manifest_v1_path.write_text(json.dumps(manifest_v1), encoding="utf-8")
    manifest_v2_path.write_text(json.dumps(manifest_v2), encoding="utf-8")

    iso_env = {**env, "UKE_DATA_DIR": str(iso_data), "UKE_CORPUS_ID": corpus}
    db = f"{isolated_db_name()}_dose"
    run_uke(["init-schema", "--database", db], env=iso_env)
    run_uke(
        [
            "import",
            "--database",
            db,
            "--manifest",
            str(ids_path),
            "--adapter-manifest",
            str(manifest_v1_path),
        ],
        env=iso_env,
    )

    v1_sha = doc_v1["imported_markdown_sha256"]
    v2_sha = doc_v2["imported_markdown_sha256"]
    v1_uri = quote_uri(corpus, DOSE_ARCHIVE_ID, v1_sha, cq_v1["byte_start"], cq_v1["byte_end"])
    v2_uri = quote_uri(corpus, DOSE_ARCHIVE_ID, v2_sha, cq_v2["byte_start"], cq_v2["byte_end"])

    open_v1 = json.loads(run_uke(["quote-open", "--json", "--database", db, v1_uri], env=iso_env))
    assert excerpt_sha(open_v1["text"].encode("utf-8")) == cq_v1["excerpt_sha256"]
    assert open_v1.get("original_locator_status") == "available"
    cell_v1 = open_original_from_provenance(
        open_v1["source_provenance"], primary_zip=PRIMARY_ZIP, fixture_dir=ROOT
    )
    assert cell_v1["value"] == "5" and cell_v1["unit"] == "mg"
    assert cell_v1["row"] == "Treatment" and cell_v1["header"] == "Dose (mg)"
    assert cell_v1["column_index"] == 0

    refs = json.dumps([{"kind": "quote", "id": v1_uri, "role": "supports"}])
    chapter_write = json.loads(
        run_uke(
            [
                "chapter-write",
                "--json",
                "--database",
                db,
                "--chapter",
                "epoch41-dose",
                "--ordinal",
                "0",
                "--text",
                "Контроль дозы из табличной ячейки.",
                "--refs",
                refs,
            ],
            env=iso_env,
        )
    )
    sentence_id = chapter_write["sentence_id"]
    assert surreal_select_status(db, corpus, sentence_id) == "current"

    (iso_data / f"{DOSE_ARCHIVE_ID}.md").write_bytes(md_v2)
    run_uke(
        [
            "import",
            "--database",
            db,
            "--manifest",
            str(ids_path),
            "--adapter-manifest",
            str(manifest_v2_path),
        ],
        env=iso_env,
    )

    # Controlled gap fixture: V2 current in DB, dependent sentence still current (stale V1 quote ref).
    current_rows = surreal_sql(
        db,
        "SELECT version_sha256 FROM doc_current "
        f"WHERE corpus_id = {json.dumps(corpus)} AND archive_id = {json.dumps(DOSE_ARCHIVE_ID)} LIMIT 1;",
    )
    assert current_rows[0]["result"][0]["version_sha256"] == v2_sha
    surreal_sql(
        db,
        "UPDATE chapter_sentence SET review_status = 'current', updated_at = time::now() "
        f"WHERE corpus_id = {json.dumps(corpus)} AND sentence_id = {json.dumps(sentence_id)};",
    )
    gap_status_before = surreal_select_status(db, corpus, sentence_id)
    assert gap_status_before == "current", "fixture gap must start with current sentence"

    run_uke(
        [
            "import",
            "--database",
            db,
            "--manifest",
            str(ids_path),
            "--adapter-manifest",
            str(manifest_v2_path),
        ],
        env=iso_env,
    )
    gap_status_after = surreal_select_status(db, corpus, sentence_id)
    assert gap_status_after == "needs_review", "NoOp import must recover without chapter-read"

    run_uke(
        [
            "import",
            "--database",
            db,
            "--manifest",
            str(ids_path),
            "--adapter-manifest",
            str(manifest_v2_path),
        ],
        env=iso_env,
    )
    assert surreal_select_status(db, corpus, sentence_id) == "needs_review"

    open_v2 = json.loads(run_uke(["quote-open", "--json", "--database", db, v2_uri], env=iso_env))
    assert excerpt_sha(open_v2["text"].encode("utf-8")) == cq_v2["excerpt_sha256"]
    cell_v2 = open_original_from_provenance(
        open_v2["source_provenance"], primary_zip=PRIMARY_ZIP, fixture_dir=ROOT
    )
    assert cell_v2["value"] == "10" and cell_v2["unit"] == "mg"
    open_v1_after = json.loads(run_uke(["quote-open", "--json", "--database", db, v1_uri], env=iso_env))
    assert excerpt_sha(open_v1_after["text"].encode("utf-8")) == cq_v1["excerpt_sha256"]
    cell_v1_after = open_original_from_provenance(
        open_v1_after["source_provenance"], primary_zip=PRIMARY_ZIP, fixture_dir=ROOT
    )
    assert cell_v1_after["value"] == "5"

    # Negative: tampered locator in provenance must fail reopen.
    bad_prov = json.loads(json.dumps(open_v2["source_provenance"]))
    bad_loc = json.loads(bad_prov["original_locator_json"])
    bad_loc["column_header"] = "Dose (tampered)"
    bad_prov["original_locator_json"] = json.dumps(bad_loc)
    try:
        open_original_from_provenance(
            bad_prov, primary_zip=PRIMARY_ZIP, fixture_dir=ROOT
        )
        raise AssertionError("tampered locator in provenance must fail reopen")
    except ValueError:
        pass

    # Negative: wrong source_object_sha256 must fail import.
    bad_manifest = json.loads(json.dumps(manifest_v2))
    bad_manifest["documents"][0]["source_object_sha256"] = "aa" * 32
    bad_path = iso_root / "manifest-bad-sha.json"
    bad_path.write_text(json.dumps(bad_manifest), encoding="utf-8")
    try:
        run_uke(
            [
                "import",
                "--database",
                db,
                "--manifest",
                str(ids_path),
                "--adapter-manifest",
                str(bad_path),
            ],
            env=iso_env,
        )
        raise AssertionError("tampered source_object_sha256 must fail import")
    except subprocess.CalledProcessError:
        pass

    summary["db_dose_fixture"] = {
        "database": db,
        "corpus_id": corpus,
        "v1_source_sha256": excerpt_sha(DOSE_V1_JSON.read_bytes()),
        "v2_source_sha256": excerpt_sha(DOSE_V2_JSON.read_bytes()),
        "v1_version_sha256": v1_sha,
        "v2_version_sha256": v2_sha,
        "v1_cell_value": cell_v1["value"],
        "v2_cell_value": cell_v2["value"],
        "v1_provenance_reopen": cell_v1,
        "v2_provenance_reopen": cell_v2,
        "gap_recovery_before": gap_status_before,
        "gap_recovery_after": gap_status_after,
        "negative_bad_source_sha_rejected": True,
        "negative_tampered_locator_reopen_rejected": True,
        "v1_uri": v1_uri,
        "v2_uri": v2_uri,
    }


def verify_revert_v1_v2_tampered_locator(env: dict, summary: dict) -> None:
    """V1 -> V2 current, revert V1 with tampered locator must fail and leave V2 snapshot intact."""
    corpus = f"epoch41-revert-{os.getpid()}"
    manifest_v1 = build_dose_manifest(corpus, version=1)
    manifest_v2 = build_dose_manifest(corpus, version=2)
    doc_v1 = manifest_v1["documents"][0]
    v1_sha = doc_v1["imported_markdown_sha256"]
    v2_sha = manifest_v2["documents"][0]["imported_markdown_sha256"]

    iso_root = Path(tempfile.mkdtemp(prefix="epoch41_revert_"))
    iso_data = iso_root / "data"
    iso_data.mkdir()
    sys.path.insert(0, str(REPO / "python"))
    from uke_adapter.materialize import table_fixture_markdown  # noqa: WPS433

    md_v1 = table_fixture_markdown(json.loads(DOSE_V1_JSON.read_text(encoding="utf-8")))
    md_v2 = table_fixture_markdown(json.loads(DOSE_V2_JSON.read_text(encoding="utf-8")))
    ids_path = iso_root / "ids.txt"
    ids_path.write_text(f"{DOSE_ARCHIVE_ID}\n", encoding="utf-8")
    m1 = iso_root / "m1.json"
    m2 = iso_root / "m2.json"
    m1.write_text(json.dumps(manifest_v1), encoding="utf-8")
    m2.write_text(json.dumps(manifest_v2), encoding="utf-8")
    iso_env = {**env, "UKE_DATA_DIR": str(iso_data), "UKE_CORPUS_ID": corpus}
    db = f"{isolated_db_name()}_revert"
    run_uke(["init-schema", "--database", db], env=iso_env)

    (iso_data / f"{DOSE_ARCHIVE_ID}.md").write_bytes(md_v1)
    run_uke(
        ["import", "--database", db, "--manifest", str(ids_path), "--adapter-manifest", str(m1)],
        env=iso_env,
    )
    (iso_data / f"{DOSE_ARCHIVE_ID}.md").write_bytes(md_v2)
    run_uke(
        ["import", "--database", db, "--manifest", str(ids_path), "--adapter-manifest", str(m2)],
        env=iso_env,
    )
    snap_v2 = fixture_table_snapshot(db, corpus, DOSE_ARCHIVE_ID)
    cur = surreal_sql(
        db,
        "SELECT version_sha256 FROM doc_current "
        f"WHERE corpus_id = {json.dumps(corpus)} AND archive_id = {json.dumps(DOSE_ARCHIVE_ID)} LIMIT 1;",
    )[0]["result"][0]["version_sha256"]
    assert cur == v2_sha, cur

    tampered = json.loads(json.dumps(manifest_v1))
    loc = tampered["documents"][0]["original_locator"]
    assert loc is not None
    loc["column_header"] = "Dose (tampered)"
    tampered_path = iso_root / "m1-tampered.json"
    tampered_path.write_text(json.dumps(tampered), encoding="utf-8")
    (iso_data / f"{DOSE_ARCHIVE_ID}.md").write_bytes(md_v1)
    try:
        run_uke(
            [
                "import",
                "--database",
                db,
                "--manifest",
                str(ids_path),
                "--adapter-manifest",
                str(tampered_path),
            ],
            env=iso_env,
        )
        raise AssertionError("V1 revert with tampered locator must fail")
    except subprocess.CalledProcessError:
        pass

    snap_after = fixture_table_snapshot(db, corpus, DOSE_ARCHIVE_ID)
    cur_after = surreal_sql(
        db,
        "SELECT version_sha256 FROM doc_current "
        f"WHERE corpus_id = {json.dumps(corpus)} AND archive_id = {json.dumps(DOSE_ARCHIVE_ID)} LIMIT 1;",
    )[0]["result"][0]["version_sha256"]
    assert cur_after == v2_sha
    assert snap_after["sha256"] == snap_v2["sha256"]
    summary["db_revert_tampered_locator"] = {
        "database": db,
        "v2_version_sha256": v2_sha,
        "snapshot_unchanged": snap_after["sha256"],
        "doc_current_stays_v2": cur_after == v2_sha,
    }


def _identical_race_fixture(wave_idx: int, *, pid: int | None = None) -> dict:
    corpus = f"epoch41-same-w{wave_idx}-{pid or os.getpid()}"
    archive_id = "948411002"
    iso_root = Path(tempfile.mkdtemp(prefix=f"epoch41_same_w{wave_idx}_"))
    iso_data = iso_root / "data"
    iso_data.mkdir()
    md_bytes = b"# identical\nsame bytes for concurrent identical imports\n"
    (iso_data / f"{archive_id}.md").write_bytes(md_bytes)
    ids_path = iso_root / "ids.txt"
    ids_path.write_text(f"{archive_id}\n", encoding="utf-8")
    md_sha = excerpt_sha(md_bytes)
    manifest = {
        "schema": "uke.epoch4.adapter_manifest.v1",
        "corpus_id": corpus,
        "documents": [
            {
                "archive_id": archive_id,
                "profile": "medicine",
                "external_id": "study/948411002",
                "source_record": "fixture/same.md",
                "source_object_sha256": md_sha,
                "imported_markdown_sha256": md_sha,
                "original_locator": None,
                "control_quotes": [],
            }
        ],
    }
    manifest_path = iso_root / "manifest.json"
    manifest_path.write_text(json.dumps(manifest), encoding="utf-8")
    import_args = [
        "import",
        "--database",
        "",  # filled per wave
        "--manifest",
        str(ids_path),
        "--adapter-manifest",
        str(manifest_path),
    ]
    return {
        "corpus": corpus,
        "archive_id": archive_id,
        "md_sha": md_sha,
        "iso_root": iso_root,
        "iso_data": iso_data,
        "ids_path": ids_path,
        "manifest_path": manifest_path,
        "manifest_bytes_sha256": excerpt_sha(manifest_path.read_bytes()),
        "import_args_template": import_args,
    }


def run_identical_race_wave(env: dict, wave_idx: int) -> dict:
    fx = _identical_race_fixture(wave_idx)
    corpus = fx["corpus"]
    archive_id = fx["archive_id"]
    iso_env = {**env, "UKE_DATA_DIR": str(fx["iso_data"]), "UKE_CORPUS_ID": corpus}
    db = f"{isolated_db_name()}_same_w{wave_idx}"
    run_uke(["init-schema", "--database", db], env=iso_env)
    args = list(fx["import_args_template"])
    args[2] = db
    call_specs = [{"args": args, "manifest": str(fx["manifest_path"])} for _ in range(8)]
    first_wave = run_barrier_import_wave(call_specs, env=iso_env)
    before_retries = import_content_rows(db, corpus, archive_id)
    before_meta = import_metadata_rows(db, corpus)
    retries = retry_transient_calls(call_specs, first_wave, env=iso_env, max_attempts=3)
    assert_transient_recovery(
        first_wave, retries, max_attempts=3, require_all_exit_zero=True
    )
    after_retries = import_content_rows(db, corpus, archive_id)
    after_meta = import_metadata_rows(db, corpus)
    content_equal = {
        k: before_retries[k] == after_retries[k]
        for k in (
            "archive",
            "doc_version",
            "doc_current",
            "paragraph",
            "chapter",
            "chapter_sentence",
        )
    }
    final = validate_identical_race_final_state(
        db,
        corpus,
        archive_id,
        fx["md_sha"],
        expected_external_id="study/948411002",
    )
    ops = count_import_operations(first_wave, retries)
    return {
        "wave": wave_idx,
        "database": db,
        "corpus": corpus,
        "archive_id": archive_id,
        "manifest_bytes_sha256": fx["manifest_bytes_sha256"],
        "barrier": "threading.Barrier(8) synchronized start",
        "first_wave": first_wave,
        "retries": retries,
        "before_retries": {"content": before_retries, "metadata": before_meta},
        "after_retries": {"content": after_retries, "metadata": after_meta},
        "content_rows_unchanged_after_retries": all(content_equal.values()),
        "content_rows_equal_detail": content_equal,
        "accepted": final["final_state_ok"] and all(content_equal.values()),
        **final,
        **ops,
        "unique_documents": 1,
    }


def verify_concurrent_identical_import(env: dict, summary: dict) -> None:
    """Five 8-way barrier races (fresh DB each); final uniqueness, not imported==1."""
    waves = [run_identical_race_wave(env, w) for w in range(5)]
    summary["db_concurrent_identical"] = {
        "import_counter_semantics": IMPORT_COUNTER_SEMANTICS,
        "waves": waves,
        "waves_accepted": sum(1 for w in waves if w.get("accepted")),
        "all_waves_accepted": all(w.get("accepted") for w in waves),
    }
    assert summary["db_concurrent_identical"]["all_waves_accepted"], waves


def verify_external_id_two_archives(env: dict, summary: dict) -> None:
    """Same external_id on a second archive_id must be rejected."""
    corpus = f"epoch41-ext-{os.getpid()}"
    iso_root = Path(tempfile.mkdtemp(prefix="epoch41_ext_"))
    iso_data = iso_root / "data"
    iso_data.mkdir()
    md_a = b"# archive a\n"
    md_b = b"# archive b\n"
    (iso_data / "948411003.md").write_bytes(md_a)
    (iso_data / "948411004.md").write_bytes(md_b)
    ids_a_path = iso_root / "ids-a.txt"
    ids_b_path = iso_root / "ids-b.txt"
    ids_a_path.write_text("948411003\n", encoding="utf-8")
    ids_b_path.write_text("948411004\n", encoding="utf-8")
    external = "study/shared-external-948411"
    sha_a = excerpt_sha(md_a)
    sha_b = excerpt_sha(md_b)

    def manifest_for(archive_id: str, md_sha: str) -> dict:
        return {
            "schema": "uke.epoch4.adapter_manifest.v1",
            "corpus_id": corpus,
            "documents": [
                {
                    "archive_id": archive_id,
                    "profile": "medicine",
                    "external_id": external,
                    "source_record": f"fixture/{archive_id}.md",
                    "source_object_sha256": md_sha,
                    "imported_markdown_sha256": md_sha,
                    "original_locator": None,
                    "control_quotes": [],
                }
            ],
        }

    m_a = iso_root / "ma.json"
    m_b = iso_root / "mb.json"
    m_a.write_text(json.dumps(manifest_for("948411003", sha_a)), encoding="utf-8")
    m_b.write_text(json.dumps(manifest_for("948411004", sha_b)), encoding="utf-8")
    iso_env = {**env, "UKE_DATA_DIR": str(iso_data), "UKE_CORPUS_ID": corpus}
    db = f"{isolated_db_name()}_ext"
    run_uke(["init-schema", "--database", db], env=iso_env)
    run_uke(
        ["import", "--database", db, "--manifest", str(ids_a_path), "--adapter-manifest", str(m_a)],
        env=iso_env,
    )
    try:
        run_uke(
            ["import", "--database", db, "--manifest", str(ids_b_path), "--adapter-manifest", str(m_b)],
            env=iso_env,
        )
        raise AssertionError("second archive with same external_id must fail")
    except subprocess.CalledProcessError:
        pass
    bindings = surreal_sql(
        db,
        "SELECT archive_id, external_id FROM archive "
        f"WHERE corpus_id = {json.dumps(corpus)} AND external_id = {json.dumps(external)};",
    )[0]["result"]
    assert len(bindings) == 1
    summary["db_external_id_two_archives"] = {
        "database": db,
        "bindings": bindings,
        "rejected_second_archive": True,
    }


def verify_isolated_pilot_cli_mcp(
    manifest: dict,
    isolated_db: str,
    env: dict,
    summary: dict,
    run_context: RunContext,
) -> None:
    """CLI+MCP 31/31 on isolated pilot COPY — not the live work DB endpoint."""
    assert isolated_db != PILOT_WORK_DB
    slots = list(iter_control_quotes(manifest))
    cli_ok = cli_fail = 0
    cli_payloads: list[dict] = []
    uris: list[str] = []
    run_context.record_live(
        operation="cli_quote_open",
        database=isolated_db,
        count=len(slots),
        side_effects="read on isolated copy only",
    )
    for _doc, cq, uri in slots:
        uris.append(uri)
        payload = json.loads(
            run_uke(["quote-open", "--json", "--database", isolated_db, uri], env=env)
        )
        cli_payloads.append(payload)
        ex = excerpt_sha(payload["text"].encode("utf-8"))
        if ex == cq["excerpt_sha256"]:
            cli_ok += 1
        else:
            cli_fail += 1

    run_context.record_live(
        operation="mcp_open_quote_session",
        database=isolated_db,
        count=len(uris),
        side_effects="apply_schema (DEFINE FIELD OVERWRITE, meta UPSERT) on isolated DB only",
        note="MCP is not read-only; never run on epoch41_ec63632d work endpoint",
    )
    mcp_payloads = mcp_open_quotes_session(uris, isolated_db, env)
    assert len(mcp_payloads) == len(uris)
    mcp_ok = mcp_fail = 0
    for i, (_doc, cq, uri) in enumerate(slots):
        ex = excerpt_sha(mcp_payloads[i]["text"].encode("utf-8"))
        if ex == cq["excerpt_sha256"]:
            mcp_ok += 1
        else:
            mcp_fail += 1
        assert mcp_payloads[i]["text"] == cli_payloads[i]["text"], uri

    assert cli_fail == 0 and mcp_fail == 0
    binary_sha = excerpt_sha(uke_bin().read_bytes())
    evidence = compute_cli_mcp_live_evidence(
        run_context.verify_run_id,
        binary_sha,
        isolated_db,
        cli_payloads,
        mcp_ok=mcp_ok,
    )
    batch_digest = evidence["quote_payload_sorted_sha256"]
    summary["pilot_isolated_cli_mcp"] = {
        "database": isolated_db,
        "note": "isolated imported copy; NOT epoch41_ec63632d work endpoint",
        "cli_ok": cli_ok,
        "mcp_ok": mcp_ok,
        "mcp_session": True,
        "mcp_not_read_only": True,
        "quote_payload_sorted_sha256": batch_digest,
        **evidence,
    }
    summary["live_db_evidence"] = {
        **evidence,
        "canonicalization": "json.dumps(payloads, sort_keys=True, ensure_ascii=False)",
        "codex235_baseline_quote_batch_sha256": PILOT_BASELINE_CODEX235[
            "quote_open_sorted_json_sha256"
        ],
        "quote_batch_comparable_to_codex235": (
            "unverifiable without frozen historical open_quote JSON payloads from session 235"
        ),
    }


def mcp_open_quotes_session(uris: list[str], database: str, env: dict) -> list[dict]:
    """One MCP stdio session (newline JSON-RPC); apply_schema hits isolated DB only."""
    req_lines = [
        json.dumps(
            {
                "jsonrpc": "2.0",
                "id": 1,
                "method": "initialize",
                "params": {
                    "protocolVersion": "2025-03-26",
                    "capabilities": {},
                    "clientInfo": {"name": "epoch41-verify", "version": "1"},
                },
            }
        ),
        json.dumps({"jsonrpc": "2.0", "method": "notifications/initialized", "params": {}}),
    ]
    for idx, uri in enumerate(uris):
        req_lines.append(
            json.dumps(
                {
                    "jsonrpc": "2.0",
                    "id": 10 + idx,
                    "method": "tools/call",
                    "params": {"name": "open_quote", "arguments": {"quote_uri": uri}},
                }
            )
        )
    stdin_payload = "\n".join(req_lines) + "\n"
    proc = subprocess.run(
        [str(uke_bin()), "mcp", "--database", database],
        cwd=REPO,
        env={**os.environ, **env},
        input=stdin_payload,
        capture_output=True,
        text=True,
        encoding="utf-8",
        timeout=300,
    )
    if proc.returncode != 0:
        raise AssertionError(
            f"mcp session failed ({proc.returncode}): {(proc.stderr or '')[-1200:]}"
        )
    by_id: dict[int, dict] = {}
    for raw in proc.stdout.splitlines():
        if not raw.strip():
            continue
        msg = json.loads(raw)
        rid = msg.get("id")
        if isinstance(rid, int) and rid >= 10:
            result = msg.get("result") or {}
            if result.get("isError"):
                raise AssertionError(f"mcp open_quote error id={rid}: {result}")
            by_id[rid] = result.get("structuredContent") or {}
    out: list[dict] = []
    for idx in range(len(uris)):
        payload = by_id.get(10 + idx)
        if not payload:
            raise AssertionError(
                f"mcp missing response id={10 + idx}; stdout tail: {proc.stdout[-1500:]}"
            )
        out.append(payload)
    return out


def verify_concurrent_archive_binding(env: dict, summary: dict) -> None:
    """Eight parallel imports with competing external_id bindings; one winner, retries for transients only."""
    corpus = f"epoch41-race-{os.getpid()}"
    archive_id = "948411000"
    iso_root = Path(tempfile.mkdtemp(prefix="epoch41_race_"))
    iso_data = iso_root / "data"
    iso_data.mkdir()
    md_bytes = b"# race fixture\nidentical markdown bytes\n"
    (iso_data / f"{archive_id}.md").write_bytes(md_bytes)
    ids_path = iso_root / "ids.txt"
    ids_path.write_text(f"{archive_id}\n", encoding="utf-8")
    md_sha = excerpt_sha(md_bytes)
    iso_env = {**env, "UKE_DATA_DIR": str(iso_data), "UKE_CORPUS_ID": corpus}
    db = f"{isolated_db_name()}_race"
    run_uke(["init-schema", "--database", db], env=iso_env)

    call_specs: list[dict] = []
    for idx in range(8):
        manifest = {
            "schema": "uke.epoch4.adapter_manifest.v1",
            "corpus_id": corpus,
            "documents": [
                {
                    "archive_id": archive_id,
                    "profile": "medicine",
                    "external_id": f"study/94841100{idx}",
                    "source_record": "fixture/race.md",
                    "source_object_sha256": md_sha,
                    "imported_markdown_sha256": md_sha,
                    "original_locator": None,
                    "control_quotes": [],
                }
            ],
        }
        path = iso_root / f"manifest-{idx}.json"
        path.write_text(json.dumps(manifest), encoding="utf-8")
        call_specs.append(
            {
                "args": [
                    "import",
                    "--database",
                    db,
                    "--manifest",
                    str(ids_path),
                    "--adapter-manifest",
                    str(path),
                ],
                "manifest": str(path),
            }
        )

    first_wave = run_barrier_import_wave(call_specs, env=iso_env)
    retries = retry_transient_calls(call_specs, first_wave, env=iso_env, max_attempts=3)
    assert_transient_recovery(
        first_wave,
        retries,
        max_attempts=3,
        require_all_exit_zero=False,
        allow_permanent_on_retry=True,
    )
    transient_ok = True
    final = validate_binding_race_final_state(db, corpus, archive_id)
    ops = count_import_operations(first_wave, retries)
    imported_winners = sum(
        1
        for row in first_wave + retries
        if row.get("exit") == 0 and row.get("imported") == 1
    )
    summary["db_concurrent_binding"] = {
        "database": db,
        "barrier": "threading.Barrier(8) synchronized start",
        "first_wave": first_wave,
        "retries": retries,
        "transient_recovery_ok": transient_ok,
        "imported_winners_first_wave_or_retry": imported_winners,
        **final,
        **ops,
    }
    assert imported_winners >= 1, first_wave


def verify_surreal(
    manifest: dict,
    data_dir: Path,
    ids_path: Path,
    pin_path: Path,
    summary: dict,
    run_context: RunContext,
) -> None:
    if os.environ.get("UKE_EPOCH41_VERIFY_DB") != "1":
        summary["db_skipped"] = "set UKE_EPOCH41_VERIFY_DB=1 to run Surreal checks"
        return
    if not uke_bin().is_file():
        summary["db_skipped"] = "uke binary missing; cargo build --release"
        return

    db, redirect = bulk_verify_db_name()
    assert db != PILOT_WORK_DB, "bulk verify must never write to pilot work DB"
    corpus = manifest["corpus_id"]
    env = {
        "UKE_DATA_DIR": str(data_dir),
        "UKE_CORPUS_ID": corpus,
    }
    summary["db_bulk_database"] = db
    summary["db_pilot_work_db_protected"] = PILOT_WORK_DB
    if redirect:
        summary["db_bulk_redirect"] = redirect
    run_context.record_live(
        operation="pilot_work_select_snapshot",
        database=PILOT_WORK_DB,
        label="before_verify_run",
        side_effects="none (Surreal SELECT only, no uke CLI/MCP)",
    )
    summary["pilot_work_select_before"] = pilot_work_select_snapshot("before_verify_run")
    run_context.record_live(
        operation="init-schema",
        database=db,
        side_effects="DDL + apply_schema side effects on isolated ephemeral DB",
    )
    run_uke(["init-schema", "--database", db], env=env)

    first = run_uke(
        [
            "import",
            "--database",
            db,
            "--manifest",
            str(ids_path),
            "--adapter-manifest",
            str(pin_path),
        ],
        env=env,
    )
    summary["db_import_first"] = first.strip().splitlines()[-1]
    backfill = run_uke(
        [
            "import",
            "--database",
            db,
            "--adapter-backfill-provenance",
            "--adapter-manifest",
            str(pin_path),
        ],
        env=env,
    )
    summary["db_backfill"] = backfill.strip().splitlines()[-1]
    second = run_uke(
        [
            "import",
            "--database",
            db,
            "--manifest",
            str(ids_path),
            "--adapter-manifest",
            str(pin_path),
        ],
        env=env,
    )
    summary["db_import_reimport"] = second.strip().splitlines()[-1]
    assert "skipped=30" in second or "skipped=30 " in second, second

    opens_ok = 0
    opens_fail = 0
    derivative_html = 0
    available_txt = 0
    for doc in manifest["documents"]:
        for cq in doc.get("control_quotes") or []:
            uri = quote_uri(
                corpus,
                doc["archive_id"],
                doc["imported_markdown_sha256"],
                cq["byte_start"],
                cq["byte_end"],
            )
            payload = json.loads(run_uke(["quote-open", "--json", "--database", db, uri], env=env))
            ex = excerpt_sha(payload["text"].encode("utf-8"))
            if ex == cq["excerpt_sha256"]:
                opens_ok += 1
            else:
                opens_fail += 1
            prov = payload.get("source_provenance") or {}
            assert prov.get("external_id") == doc["external_id"], uri
            assert prov.get("imported_markdown_sha256") == doc["imported_markdown_sha256"], uri
            status = payload.get("original_locator_status")
            if doc["source_record"].endswith(".html"):
                assert status == "derivative", (doc["archive_id"], status)
                derivative_html += 1
            elif doc.get("original_locator"):
                assert status == "available", (doc["archive_id"], status)
                available_txt += 1
    summary["db_open_quote_ok"] = opens_ok
    summary["db_open_quote_fail"] = opens_fail
    summary["db_locator_derivative_html"] = derivative_html
    summary["db_locator_available"] = available_txt
    assert opens_fail == 0 and opens_ok == summary["control_quote_slots"]

    # CLI + MCP on isolated imported copy (MCP apply_schema must NOT touch work DB).
    verify_isolated_pilot_cli_mcp(manifest, db, env, summary, run_context)

    # Stable external_id in DB across reimport (sample law contract/1).
    law = next(d for d in manifest["documents"] if d["external_id"] == "contract/1.txt")
    uri = quote_uri(
        corpus,
        law["archive_id"],
        law["imported_markdown_sha256"],
        law["control_quotes"][0]["byte_start"],
        law["control_quotes"][0]["byte_end"],
    )
    p1 = json.loads(run_uke(["quote-open", "--json", "--database", db, uri], env=env))
    run_uke(
        [
            "import",
            "--database",
            db,
            "--manifest",
            str(ids_path),
            "--adapter-manifest",
            str(pin_path),
        ],
        env=env,
    )
    p2 = json.loads(run_uke(["quote-open", "--json", "--database", db, uri], env=env))
    assert p1["source_provenance"]["external_id"] == p2["source_provenance"]["external_id"] == "contract/1.txt"

    # Cross-corpus: foreign corpus_id must not read epoch4-pilot-41 doc_version bytes.
    foreign_uri = quote_uri(
        "sinjar-pilot-8",
        law["archive_id"],
        law["imported_markdown_sha256"],
        law["control_quotes"][0]["byte_start"],
        law["control_quotes"][0]["byte_end"],
    )
    try:
        run_uke(["quote-open", "--json", "--database", db, foreign_uri], env=env)
        raise AssertionError("foreign corpus quote-open should fail")
    except subprocess.CalledProcessError:
        summary["db_cross_corpus"] = "foreign_corpus_rejected"

    verify_provenance_conflict_import(data_dir, ids_path, pin_path, env, summary)
    verify_dose_table_two_versions(env, summary)
    verify_revert_v1_v2_tampered_locator(env, summary)
    verify_concurrent_archive_binding(env, summary)
    verify_concurrent_identical_import(env, summary)
    verify_external_id_two_archives(env, summary)
    run_context.record_live(
        operation="pilot_work_select_snapshot",
        database=PILOT_WORK_DB,
        label="after_verify_run",
        side_effects="none (Surreal SELECT only, no uke CLI/MCP)",
    )
    after = pilot_work_select_snapshot("after_verify_run")
    before = summary["pilot_work_select_before"]
    summary["pilot_work_select_after"] = after
    summary["pilot_work_select_unchanged_this_run"] = before["sha256"] == after["sha256"]
    summary["pilot_fingerprint_baseline"] = PILOT_BASELINE_CODEX235
    summary["pilot_fingerprint_note"] = (
        "Codex-235 row counts are the only pre-uke-102 baseline; "
        "SELECT sha256 in this run does not prove immutability before implementation; "
        "no machine row-digest before uke-102 exists and cannot be reconstructed retroactively."
    )
    summary["live_runs_audit"] = {
        "work_endpoint": PILOT_WORK_DB,
        "work_endpoint_mutations_by_verifier": "none — SELECT snapshots only",
        "isolated_cli_mcp": summary.get("pilot_isolated_cli_mcp", {}).get("database"),
        "entries": run_context.live_runs,
    }
    if summary.get("live_db_evidence"):
        summary["live_db_evidence"]["verify_run_completed_at"] = datetime.now(
            timezone.utc
        ).isoformat()
    summary["db_surreal_checks_ok"] = True
    run_context.surreal_completed = True


def main() -> int:
    if not MANIFEST.exists():
        print("missing manifest; run python -m uke_adapter.epoch41", file=sys.stderr)
        return 2
    manifest = json.loads(MANIFEST.read_bytes())
    data_dir = PILOT_DATA_DIR
    ids_path = PILOT_IDS_PATH
    if not data_dir.is_dir():
        print("missing tmp/epoch4-41-data; run materialize step", file=sys.stderr)
        return 2
    if not ids_path.is_file():
        print("missing tmp/epoch4-41-ids.txt; run materialize step", file=sys.stderr)
        return 2

    run_context = RunContext.begin()
    summary: dict = verify_manifest_structure(manifest)
    summary["verify_run_id"] = run_context.verify_run_id
    summary["verify_run_started_at"] = run_context.started_at
    verify_import_id_list(ids_path, manifest)
    summary.update(verify_materialized(data_dir, manifest))
    summary["commands"] = [
        "python -m uke_adapter.epoch41 --data-dir tmp/epoch4-41-data --import-ids tmp/epoch4-41-ids.txt",
        "python docs/acceptance/frozen/epoch4_41_verify.py",
        "cargo test adapter_manifest",
        "cargo test import_doc::tests",
        "python -m unittest python.tests.test_epoch41_adapter",
    ]
    summary["binary_sha256"] = (
        excerpt_sha(uke_bin().read_bytes()) if uke_bin().is_file() else None
    )
    summary["import_counter_semantics"] = IMPORT_COUNTER_SEMANTICS
    summary["env_redacted"] = {
        "UKE_EPOCH41_VERIFY_DB": os.environ.get("UKE_EPOCH41_VERIFY_DB"),
        "UKE_EPOCH41_DB": os.environ.get("UKE_EPOCH41_DB"),
        "UKE_DATA_DIR": os.environ.get("UKE_DATA_DIR"),
        "UKE_CORPUS_ID": os.environ.get("UKE_CORPUS_ID"),
    }

    try:
        verify_surreal(manifest, data_dir, ids_path, MANIFEST, summary, run_context)
    except (subprocess.CalledProcessError, AssertionError) as e:
        if isinstance(e, subprocess.CalledProcessError):
            summary["db_error"] = (e.output or b"").decode("utf-8", errors="replace")[-2000:]
        else:
            summary["db_error"] = str(e)[-2000:]
        offline_ok_err = (
            summary.get("control_quotes_failed", 1) == 0
            and summary.get("documents") == 30
            and summary.get("profiles") == {"history": 10, "law": 10, "medicine": 10}
        )
        summary["positive"] = {"offline_ok": offline_ok_err, "db_ok": False, "acceptance_ok": False}
        summary["negative"] = {"fail_closed": True, "db_fixture_failed": True}
        summary["acceptance_ok"] = False
        print(json.dumps(summary, indent=2))
        RESULT_PATH.write_text(json.dumps(summary, indent=2) + "\n", encoding="utf-8")
        return 1

    offline_ok = (
        summary.get("control_quotes_failed", 1) == 0
        and summary["documents"] == 30
        and summary["profiles"] == {"history": 10, "law": 10, "medicine": 10}
    )

    db_required = os.environ.get("UKE_EPOCH41_VERIFY_DB") == "1"
    binary_sha = summary.get("binary_sha256")
    iso_cli_mcp = summary.get("pilot_isolated_cli_mcp") or {}
    db_ok = evaluate_db_ok(
        summary,
        db_required=db_required,
        binary_sha=binary_sha,
        run_context=run_context if db_required else None,
    )

    partial_ok = offline_ok and not db_ok and not db_required
    acceptance_ok = offline_ok and db_ok
    summary["positive"] = {
        "offline_ok": offline_ok,
        "db_ok": db_ok,
        "partial_ok": partial_ok,
        "acceptance_ok": acceptance_ok,
    }
    summary["negative"] = {
        "offline_only_not_sufficient_for_full_acceptance": offline_ok and not db_ok,
        "db_skipped_when_required": db_required and bool(summary.get("db_skipped")),
        "binary_missing_when_db_required": db_required and not uke_bin().is_file(),
        "pilot_work_db_never_used_for_bulk_or_mcp": (
            summary.get("db_bulk_database") != PILOT_WORK_DB
            and (iso_cli_mcp.get("database") or "") != PILOT_WORK_DB
        ),
        "stale_result_json_cannot_pass_without_run_context": True,
        "cli_mcp_required_for_full_acceptance_when_db_required": db_required,
    }
    summary["offline_ok"] = offline_ok
    summary["db_ok"] = db_ok
    summary["acceptance_ok"] = acceptance_ok
    print(json.dumps(summary, indent=2))
    RESULT_PATH.write_text(json.dumps(summary, indent=2) + "\n", encoding="utf-8")
    if db_required and not uke_bin().is_file():
        return 1
    if db_required and summary.get("db_skipped"):
        return 1
    return 0 if acceptance_ok else 1


if __name__ == "__main__":
    raise SystemExit(main())
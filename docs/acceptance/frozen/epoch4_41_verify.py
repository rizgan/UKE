"""Epoch 4.1 acceptance verifier (offline + Surreal when configured)."""
from __future__ import annotations

from concurrent.futures import ThreadPoolExecutor
import hashlib
import json
import os
import subprocess
import sys
import base64
import urllib.request
import uuid
from pathlib import Path

ROOT = Path(__file__).resolve().parent
REPO = ROOT.parents[2]
MANIFEST = ROOT / "epoch4-41-pilot-manifest.json"
PRIMARY_ZIP = ROOT / "epoch4-primary.zip"
RESULT_PATH = ROOT / "epoch4-41-verify-result.json"
PILOT_DATA_DIR = REPO / "tmp" / "epoch4-41-data"
PILOT_IDS_PATH = REPO / "tmp" / "epoch4-41-ids.txt"
STAND_DB = "epoch41_ec63632d"


def excerpt_sha(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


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



def sql(statement: str) -> list:
    config = {}
    for line in (REPO / ".env").read_text(encoding="utf-8-sig").splitlines():
        if line.strip() and not line.startswith("#") and "=" in line:
            key, value = line.split("=", 1)
            config[key.strip()] = value.strip().strip("'").strip('"')
    config.update(os.environ)
    user = config.get("UKE_SURREAL_USER") or config.get("SURREAL_USER", "root")
    password = config.get("UKE_SURREAL_PASS") or config["SURREAL_PASS"]
    token = base64.b64encode(f"{user}:{password}".encode()).decode()
    url = config.get("UKE_SURREAL_URL", "http://127.0.0.1:28741").rstrip("/")
    req = urllib.request.Request(url + "/sql", statement.encode(), {
        "Authorization": "Basic " + token, "Accept": "application/json",
        "Content-Type": "text/plain", "Surreal-DB": STAND_DB,
        "Surreal-NS": config.get("UKE_SURREAL_NS", "uke"),
    })
    with urllib.request.urlopen(req, timeout=30) as response:
        rows = json.load(response)
    if len(rows) != 1 or rows[0]["status"] != "OK":
        raise RuntimeError("stand SQL check failed")
    return rows[0]["result"]


def mcp_quotes(corpus: str, uris: list[str]) -> list[dict]:
    messages = [
        {"id": i, "jsonrpc": "2.0", "method": "tools/call",
         "params": {"name": "open_quote", "arguments": {"quote_uri": uri}}}
        for i, uri in enumerate(uris, 1)
    ]
    stream = "".join(json.dumps(msg) + "\n" for msg in messages).encode()
    output = subprocess.check_output(
        [str(uke_bin()), "mcp", "--database", STAND_DB], input=stream, cwd=REPO,
        env={**os.environ, "UKE_CORPUS_ID": corpus}, timeout=120,
    )
    replies = [json.loads(line) for line in output.splitlines()]
    assert [r["id"] for r in replies] == [m["id"] for m in messages]
    return [r["result"] for r in replies]


def check_pilot(manifest: dict) -> dict:
    corpus = manifest["corpus_id"]
    env = {"UKE_CORPUS_ID": corpus}
    cli_results = {}
    opened = 0
    for doc in manifest["documents"]:
        for cq in doc["control_quotes"]:
            uri = quote_uri(corpus, doc["archive_id"], doc["imported_markdown_sha256"],
                            cq["byte_start"], cq["byte_end"])
            result = json.loads(run_uke(["quote-open", "--json", "--database", STAND_DB, uri], env=env))
            assert excerpt_sha(result["text"].encode()) == cq["excerpt_sha256"]
            prov = result["source_provenance"]
            for key in ("external_id", "source_record", "source_object_sha256", "imported_markdown_sha256"):
                assert prov[key] == doc[key], (uri, key)
            assert json.loads(prov["original_locator_json"]) == doc["original_locator"]
            expected = "derivative" if doc["source_record"].endswith(".html") else "available"
            assert result["original_locator_status"] == expected
            cli_results[uri] = result
            opened += 1
    assert opened == 31
    for reply, expected in zip(mcp_quotes(corpus, list(cli_results)), cli_results.values(), strict=True):
        assert not reply.get("isError")
        assert json.loads(reply["content"][0]["text"]) == expected

    foreign = "epoch41-foreign"
    try:
        run_uke(["quote-open", "--json", "--database", STAND_DB, uri], env={"UKE_CORPUS_ID": foreign})
    except subprocess.CalledProcessError:
        pass
    else:
        raise AssertionError("CLI accepted an existing URI from another corpus")
    denied, = mcp_quotes(foreign, [uri])
    assert denied["isError"] is True, "MCP accepted an existing URI from another corpus"
    return {"cli": opened, "mcp": len(cli_results), "foreign_existing_uri_rejected": ["cli", "mcp"]}

def check_fixture() -> dict:
    corpus = "epoch41-check-" + uuid.uuid4().hex[:16]
    folder = REPO / "tmp" / corpus
    folder.mkdir()
    archive = "948410001"
    ids = folder / "ids.txt"
    ids.write_text(archive + "\n", encoding="utf-8")
    env = {"UKE_CORPUS_ID": corpus, "UKE_DATA_DIR": str(folder)}
    def cli(*args):
        return run_uke([*args, "--database", STAND_DB], env=env)
    def import_version(doc, raw):
        (folder / f"{archive}.md").write_bytes(raw)
        adapter = folder / "adapter.json"
        adapter.write_text(json.dumps({"schema":"uke.epoch4.adapter_manifest.v1", "corpus_id":corpus,
                                       "documents":[doc]}), encoding="utf-8")
        return cli("import", "--manifest", str(ids), "--adapter-manifest", str(adapter))
    def make_version(value):
        source = folder / f"source-{value}.json"
        source.write_bytes(json.dumps({"headers":["Group", "Dose (mg)"], "units":["", "mg"],
                                      "rows":[["Étude", value]]}, ensure_ascii=False).encode())
        cell = f"{value} mg"
        raw = f"| Group | Dose (mg) |\n|---|---|\n| Étude | {cell} |\n".encode()
        digest = excerpt_sha(raw)
        doc = {"archive_id":archive,"profile":"medicine","external_id":"study/table",
               "source_record":source.name,"source_object_sha256":excerpt_sha(source.read_bytes()),
               "imported_markdown_sha256":digest,"original_locator":{"kind":"json_cell",
               "row":0,"column":1,"row_label":"Étude","header":"Dose (mg)","unit":"mg"}}
        start = raw.index(cell.encode())
        return doc, raw, quote_uri(corpus, archive, digest, start, start + len(cell))
    def reopen(version, value):
        doc, _, uri = version
        payload = json.loads(cli("quote-open", "--json", uri))
        prov = payload["source_provenance"]
        assert payload["version_sha256"] == prov["imported_markdown_sha256"] == doc["imported_markdown_sha256"]
        assert prov["external_id"] == doc["external_id"] and payload["original_locator_status"] == "available"
        assert prov["source_record"] == doc["source_record"]
        original = (folder / prov["source_record"]).read_bytes()
        assert excerpt_sha(original) == prov["source_object_sha256"] == doc["source_object_sha256"]
        table = json.loads(original)
        loc = json.loads(prov["original_locator_json"])
        assert loc == doc["original_locator"]
        row, col = table["rows"][loc["row"]], loc["column"]
        assert row[0] == loc["row_label"] and table["headers"][col] == loc["header"]
        assert row[col] == value and table["units"][col] == loc["unit"]
        assert payload["text"] == f"{row[col]} {loc['unit']}"
    old, new = make_version(5), make_version(10)
    assert "imported=1" in import_version(*old[:2])
    refs = json.dumps([{"kind":"quote","id":old[2],"role":"supports"}])
    sent = json.loads(cli("chapter-write","--json","--chapter","fixture","--ordinal","0",
                          "--text","Trial dose.","--refs",refs))["sentence_id"]
    where = f" WHERE corpus_id={json.dumps(corpus)} AND sentence_id={json.dumps(sent)}"
    def status():
        return sql("SELECT VALUE review_status FROM chapter_sentence" + where)
    assert status() == ["current"]
    assert "imported=1" in import_version(*new[:2])
    assert status() == ["needs_review"]
    # Reconstruct the persisted crash window after version commit and before invalidation.
    sql("UPDATE chapter_sentence SET review_status='current'" + where)
    assert status() == ["current"]
    assert "skipped=1" in import_version(*new[:2])
    assert status() == ["needs_review"]
    current_sql = ("SELECT VALUE version_sha256 FROM doc_current WHERE corpus_id="
                   + json.dumps(corpus) + " AND archive_id=" + json.dumps(archive))
    for version, overrides in [
        (new, {"external_id":"study/conflicting"}),
        (new, {"original_locator":dict(new[0]["original_locator"], column=0)}),
        (old, {"original_locator":dict(old[0]["original_locator"], column=0)}),
    ]:
        try:
            import_version(dict(version[0], **overrides), version[1])
        except subprocess.CalledProcessError:
            pass
        else:
            raise AssertionError("conflicting provenance accepted")
        assert sql(current_sql) == [new[0]["imported_markdown_sha256"]], "conflict moved current version"
    reopen(old, 5)
    reopen(new, 10)
    import_version(*old[:2])
    reopen(old, 5)
    reopen(new, 10)
    # Independent adapters compete to claim the same new archive. Exactly one binding may survive.
    race_archive = "948410002"
    race_ids = folder / "race-ids.txt"
    race_ids.write_text(race_archive + "\n", encoding="utf-8")
    (folder / f"{race_archive}.md").write_bytes(new[1])
    def compete(i):
        external = f"race/{i}"
        race_doc = dict(new[0], archive_id=race_archive, external_id=external)
        path = folder / f"race-{i}.json"
        path.write_text(json.dumps({"schema":"uke.epoch4.adapter_manifest.v1", "corpus_id":corpus,
                                    "documents":[race_doc]}), encoding="utf-8")
        try:
            cli("import", "--manifest", str(race_ids), "--adapter-manifest", str(path))
        except subprocess.CalledProcessError:
            return None
        return external
    with ThreadPoolExecutor(max_workers=8) as pool:
        winners = [v for v in pool.map(compete, range(8)) if v is not None]
    assert len(winners) == 1, ("concurrent binding winners", winners)
    for table in ("archive", "doc_version"):
        observed = sql(f"SELECT VALUE external_id FROM {table} WHERE corpus_id={json.dumps(corpus)}"
                       f" AND archive_id={json.dumps(race_archive)}")
        assert observed == winners, (table, observed, winners)
    mixed_pairs = 12
    with ThreadPoolExecutor(max_workers=2) as pool:
        for i in range(mixed_pairs):
            aid = str(948420000 + i)
            external = f"mixed/{i}"
            ids = folder / f"{aid}.ids"
            ids.write_text(aid + "\n", encoding="utf-8")
            (folder / f"{aid}.md").write_bytes(new[1])
            doc = dict(new[0], archive_id=aid, external_id=external)
            path = folder / f"{aid}.json"
            path.write_text(json.dumps({"schema":"uke.epoch4.adapter_manifest.v1", "corpus_id":corpus,
                                        "documents":[doc]}), encoding="utf-8")
            calls = [pool.submit(cli, "import", "--manifest", str(ids), *extra)
                     for extra in ([], ["--adapter-manifest", str(path)])]
            for call in calls:
                call.result()
            for table in ("archive", "doc_version"):
                rows = sql(f"SELECT VALUE external_id FROM {table} WHERE corpus_id={json.dumps(corpus)}"
                           f" AND archive_id={json.dumps(aid)}")
                assert rows == [external], (table, aid, rows)
            uri = new[2].replace("/" + archive + "/", "/" + aid + "/")
            result = json.loads(cli("quote-open", "--json", uri))
            assert result["source_provenance"]["external_id"] == external
    return {"corpus":corpus, "mixed_import_pairs":mixed_pairs, "race_winners":winners,"database":STAND_DB,"sentence_id":sent,"retry_status":"needs_review",
            "source_cell_values":[5,10],"unit":"mg","quote_uris":[old[2],new[2]],
            "conflicting_manifests_rejected":3,"originals_directory":str(folder.relative_to(REPO))}


def main() -> int:
    summary = {"acceptance_ok":False}
    try:
        if not __debug__:
            raise ValueError("assertions required; run Python without -O")
        manifest = json.loads(MANIFEST.read_bytes())
        summary.update(verify_manifest_structure(manifest))
        assert summary["manifest_sha256"] == "3963a3b7bb4b94185063ce48c9dcff483c23ba30e404ec38779fa2c4a2926700"
        verify_import_id_list(PILOT_IDS_PATH, manifest)
        summary.update(verify_materialized(PILOT_DATA_DIR, manifest))
        assert summary["control_quotes_opened"] == 31 and not summary["control_quotes_failed"]
        if os.environ.get("UKE_EPOCH41_VERIFY_DB") != "1":
            raise ValueError("stand checks required for acceptance: set UKE_EPOCH41_VERIFY_DB=1")
        if os.environ.get("UKE_EPOCH41_DB", STAND_DB) != STAND_DB:
            raise ValueError(f"acceptance requires {STAND_DB}")
        summary["db_open_quote_ok"] = check_pilot(manifest)
        summary["db_isolated_fixture"] = check_fixture()
        summary["db_open_quote_after"] = check_pilot(manifest)
        summary["binary_sha256"] = excerpt_sha(uke_bin().read_bytes())
        summary["acceptance_ok"] = True
    except (OSError, ValueError, AssertionError, RuntimeError, subprocess.CalledProcessError, KeyError) as error:
        summary["error"] = repr(error)
        if isinstance(error, subprocess.CalledProcessError):
            summary["diagnostic"] = error.output.decode(errors="replace")[-1000:]
    output = json.dumps(summary, indent=2)
    print(output)
    RESULT_PATH.write_text(output + "\n", encoding="utf-8")
    return 0 if summary["acceptance_ok"] else 1


if __name__ == "__main__":
    raise SystemExit(main())

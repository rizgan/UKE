"""Reopen upstream original bytes for Epoch 4.1 control quotes (bench primary zip)."""
from __future__ import annotations

import json
import zipfile
from pathlib import Path
from typing import Any

from uke_adapter.materialize import materialize_record, sha256_bytes, table_fixture_markdown


def control_quote_markdown_excerpt(doc: dict[str, Any], cq: dict[str, Any], md: bytes) -> bytes:
    ex = md[cq["byte_start"] : cq["byte_end"]]
    if sha256_bytes(ex) != cq["excerpt_sha256"]:
        raise ValueError(
            f"control quote {cq.get('label')} excerpt sha mismatch for archive {doc['archive_id']}"
        )
    return ex


def open_clinical_table_cell(upstream: bytes, locator: dict[str, Any]) -> dict[str, Any]:
    doc = json.loads(upstream.decode("utf-8"))
    table = doc.get("table") or {}
    if table.get("row_header") != locator.get("row_header"):
        raise ValueError(
            f"row_header mismatch: {table.get('row_header')!r} != {locator.get('row_header')!r}"
        )
    if table.get("row_value") != locator.get("row_value"):
        raise ValueError(
            f"row_value mismatch: {table.get('row_value')!r} != {locator.get('row_value')!r}"
        )
    column_header = locator.get("column_header")
    col = next(
        (c for c in table.get("columns") or [] if c.get("header") == column_header),
        None,
    )
    if col is None:
        raise ValueError(f"column {column_header!r} not found in fixture table")
    if col.get("unit") != locator.get("unit"):
        raise ValueError(f"unit mismatch: {col.get('unit')!r} != {locator.get('unit')!r}")
    value = str(col.get("value") or "")
    return {
        "row": table.get("row_value"),
        "column_header": column_header,
        "unit": col.get("unit"),
        "value": value,
        "value_bytes": value.encode("utf-8"),
    }


def resolve_upstream_from_provenance(
    prov: dict[str, Any],
    *,
    primary_zip: Path | None = None,
    fixture_dir: Path | None = None,
) -> bytes:
    """Load upstream object bytes named by quote-open source_provenance."""
    record = prov.get("source_record") or ""
    expected = prov.get("source_object_sha256") or ""
    if not record or not expected:
        raise ValueError("source_provenance missing source_record or source_object_sha256")
    fixture_root = fixture_dir or Path(__file__).resolve().parents[2] / "docs" / "acceptance" / "frozen"
    if record.startswith("fixture/"):
        path = fixture_root / Path(record).name
        raw = path.read_bytes()
    elif primary_zip and primary_zip.is_file():
        with zipfile.ZipFile(primary_zip) as archive:
            raw = archive.read(record)
    else:
        raise ValueError(f"cannot resolve upstream for {record}")
    if sha256_bytes(raw) != expected:
        raise ValueError(
            f"upstream sha mismatch for {record}: got {sha256_bytes(raw)} expected {expected}"
        )
    return raw


def open_original_from_provenance(
    prov: dict[str, Any],
    *,
    primary_zip: Path | None = None,
    fixture_dir: Path | None = None,
) -> dict[str, Any]:
    """Reopen original cell/object using fields returned by quote-open, not the adapter manifest."""
    locator_raw = prov.get("original_locator_json")
    locator: dict[str, Any] = {}
    if isinstance(locator_raw, str) and locator_raw.strip():
        locator = json.loads(locator_raw)
    upstream = resolve_upstream_from_provenance(prov, primary_zip=primary_zip, fixture_dir=fixture_dir)
    out: dict[str, Any] = {"source_object_sha256": sha256_bytes(upstream)}
    kind = locator.get("kind")
    if kind == "clinical_table_json":
        cell = open_clinical_table_cell(upstream, locator)
        columns = (json.loads(upstream.decode("utf-8")).get("table") or {}).get("columns") or []
        col_index = next(
            (i for i, col in enumerate(columns) if col.get("header") == cell["column_header"]),
            None,
        )
        out.update(
            {
                "kind": kind,
                "row": cell["row"],
                "column_index": col_index,
                "header": cell["column_header"],
                "unit": cell["unit"],
                "value": cell["value"],
            }
        )
        return out
    if kind == "pubmed_abstract_json":
        abstract = json.loads(upstream.decode("utf-8")).get("abstract") or ""
        out.update({"kind": kind, "field": "abstract", "abstract_len": len(abstract)})
        return out
    if kind == "contract_nli_text":
        out.update({"kind": kind, "byte_len": len(upstream)})
        return out
    raise ValueError(f"unsupported original locator kind for reopen: {kind!r}")


def materialize_fixture_file(source_path: Path, source_record: str) -> tuple[bytes, bytes]:
    raw = source_path.read_bytes()
    if source_record.startswith("fixture/") and source_record.endswith(".json"):
        doc = json.loads(raw.decode("utf-8"))
        return raw, table_fixture_markdown(doc)
    raise ValueError(f"unsupported inline fixture: {source_record}")


def control_quote_upstream_excerpt(
    primary_zip: Path, doc: dict[str, Any], cq: dict[str, Any]
) -> tuple[bytes, bytes]:
    """Return (upstream_object_bytes, imported_markdown_bytes) and verify control-quote cells."""
    with zipfile.ZipFile(primary_zip) as archive:
        upstream, md = materialize_record(archive, doc["source_record"])
    if sha256_bytes(upstream) != doc["source_object_sha256"]:
        raise ValueError(f"upstream sha mismatch for {doc['source_record']}")
    if sha256_bytes(md) != doc["imported_markdown_sha256"]:
        raise ValueError(f"imported markdown sha mismatch for {doc['archive_id']}")
    ex = control_quote_markdown_excerpt(doc, cq, md)
    locator = doc.get("original_locator") or {}
    kind = locator.get("kind")
    if kind == "pubmed_abstract_json":
        abstract_text = json.loads(upstream.decode("utf-8")).get("abstract") or ""
        if ex.decode("utf-8") not in abstract_text:
            raise ValueError(
                f"control quote bytes not found in pubmed abstract for {doc['external_id']}"
            )
    elif kind == "contract_nli_text":
        if ex not in upstream:
            raise ValueError(f"control quote bytes not found in contract upstream for {doc['external_id']}")
    elif kind == "clinical_table_json":
        cell = open_clinical_table_cell(upstream, locator)
        if cell["value_bytes"] != ex:
            raise ValueError(
                f"control quote bytes mismatch table cell value {cell['value']!r} for {doc['external_id']}"
            )
    return upstream, ex
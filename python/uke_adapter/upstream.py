"""Reopen upstream original bytes for Epoch 4.1 control quotes (bench primary zip)."""
from __future__ import annotations

import json
import zipfile
from pathlib import Path
from typing import Any

from uke_adapter.materialize import materialize_record, sha256_bytes


def control_quote_markdown_excerpt(doc: dict[str, Any], cq: dict[str, Any], md: bytes) -> bytes:
    ex = md[cq["byte_start"] : cq["byte_end"]]
    if sha256_bytes(ex) != cq["excerpt_sha256"]:
        raise ValueError(
            f"control quote {cq.get('label')} excerpt sha mismatch for archive {doc['archive_id']}"
        )
    return ex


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
    return upstream, ex
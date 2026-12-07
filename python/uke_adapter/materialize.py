from __future__ import annotations

import hashlib
import json
import re
import zipfile
from pathlib import Path
from typing import Any


def sha256_bytes(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def normalize_bom(raw: bytes) -> bytes:
    if raw.startswith(b"\xef\xbb\xbf"):
        return raw[3:]
    return raw


def materialize_record(archive: zipfile.ZipFile, source_record: str) -> tuple[bytes, bytes]:
    """Return (upstream_object_bytes, imported_markdown_bytes)."""
    raw = archive.read(source_record)
    upstream = raw
    if source_record.endswith(".txt"):
        md = normalize_bom(raw)
    elif source_record.endswith(".html"):
        md = normalize_bom(_html_to_text(raw))
    elif source_record.startswith("pubmed/") and source_record.endswith(".json"):
        doc = json.loads(raw.decode("utf-8"))
        text = doc.get("abstract") or ""
        md = text.encode("utf-8")
    elif source_record.startswith("scifact/") and source_record.endswith(".json"):
        doc = json.loads(raw.decode("utf-8"))
        sentences = doc.get("abstract") or []
        md = " ".join(sentences).encode("utf-8")
    elif source_record.startswith("contract/") and source_record.endswith(".txt"):
        md = normalize_bom(raw)
    elif source_record.startswith("opinions/") and source_record.endswith(".json"):
        doc = json.loads(raw.decode("utf-8"))
        parts: list[str] = []
        for op in doc.get("casebody", {}).get("opinions", []):
            text = op.get("text") or ""
            if text.strip():
                parts.append(text.strip())
        md = "\n\n".join(parts).encode("utf-8")
    elif source_record.startswith("fixture/") and source_record.endswith(".json"):
        doc = json.loads(raw.decode("utf-8"))
        md = table_fixture_markdown(doc)
    else:
        raise ValueError(f"unsupported source_record for materialize: {source_record}")
    return upstream, md


def _html_to_text(raw: bytes) -> bytes:
    text = raw.decode("utf-8", errors="replace")
    text = re.sub(r"(?is)<(script|style).*?>.*?</\1>", " ", text)
    text = re.sub(r"(?is)<br\s*/?>", "\n", text)
    text = re.sub(r"(?is)</p>", "\n", text)
    text = re.sub(r"<[^>]+>", " ", text)
    text = re.sub(r"[ \t\f\v]+", " ", text)
    lines = [ln.strip() for ln in text.splitlines()]
    cleaned = "\n".join(ln for ln in lines if ln)
    return cleaned.encode("utf-8")


def slice_utf8(md: bytes, byte_start: int, byte_end: int) -> bytes:
    return md[byte_start:byte_end]


def table_fixture_markdown(doc: dict[str, Any]) -> bytes:
    table = doc["table"]
    row_value = table["row_value"]
    columns = {c["header"]: c for c in table["columns"]}
    dose = columns["Dose (mg)"]["value"]
    n_val = columns["N"]["value"]
    text = (
        "# Dose fixture\n\n"
        "| Study arm | Dose (mg) | N |\n"
        "|-----------|-----------|---|\n"
        f"| {row_value} | {dose} | {n_val} |\n"
    )
    return text.encode("utf-8")


def locator_for_record(source_record: str) -> dict[str, Any] | None:
    if source_record.endswith(".txt") and source_record.startswith("history/"):
        return {
            "kind": "history_lines",
            "member": source_record,
            "encoding": "utf-8-sig",
        }
    if source_record.endswith(".html") and source_record.startswith("history/"):
        return {
            "kind": "history_html_visible_text",
            "member": source_record,
            "note": "derivative_only; reopen via frozen epoch4-primary HTML member",
        }
    if source_record.startswith("contract/"):
        return {
            "kind": "contract_nli_text",
            "member": source_record,
            "encoding": "utf-8",
        }
    if source_record.startswith("pubmed/"):
        return {
            "kind": "pubmed_abstract_json",
            "member": source_record,
            "field": "abstract",
        }
    if source_record.startswith("scifact/"):
        return {
            "kind": "scifact_abstract_sentences",
            "member": source_record,
            "field": "abstract",
        }
    if source_record.startswith("opinions/"):
        return {
            "kind": "courtlistener_casebody_opinions",
            "member": source_record,
            "field": "casebody.opinions[].text",
        }
    if source_record.startswith("fixture/") and source_record.endswith(".json"):
        return {
            "kind": "clinical_table_json",
            "member": source_record,
            "row_header": "Study arm",
            "row_value": "Treatment",
            "column_header": "Dose (mg)",
            "unit": "mg",
        }
    return None
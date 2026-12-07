"""Lossless compaction of research history payloads (Epoch 2)."""

from __future__ import annotations

import json
from copy import deepcopy
from typing import Any

_DUP_REF = "__uke_dup_ref__"


def _is_passage_str(passage: Any) -> bool:
    return isinstance(passage, str)


def _is_compact_ref(value: Any) -> bool:
    if not isinstance(value, dict) or set(value) != {_DUP_REF}:
        return False
    oid = value.get(_DUP_REF)
    return isinstance(oid, int) and not isinstance(oid, bool) and oid >= 0


def _reject_reserved_marker(passage: Any) -> None:
    if isinstance(passage, dict) and _DUP_REF in passage:
        raise ValueError("unsupported passage shape: reserved __uke_dup_ref__ marker")


def _identity_key(doc: str, para: int | str, passage: str) -> tuple[str, str, str]:
    """Dedupe string passages by doc/para/text (string domain only)."""
    return (str(doc), str(para), passage)


class _OccurrenceStore:
    """Maps identical passage text to the first stored occurrence id (unambiguous expand)."""

    def __init__(self) -> None:
        self._first_oid: dict[tuple[str, str, str], int] = {}
        self.payloads: list[dict[str, Any]] = []

    def note(self, doc: str, para: int | str, passage: str) -> tuple[bool, int]:
        key = _identity_key(doc, para, passage)
        if key in self._first_oid:
            return False, self._first_oid[key]
        oid = len(self.payloads)
        self.payloads.append({"doc": doc, "para": para, "text": passage, "value": passage})
        self._first_oid[key] = oid
        return True, oid


def _ref_dict(oid: int) -> dict[str, Any]:
    return {_DUP_REF: oid}


def _compact_search_hit(hit: list[Any], store: _OccurrenceStore) -> list[Any]:
    if not isinstance(hit, list) or len(hit) < 4:
        return hit
    doc, para, title, passage = hit[0], hit[1], hit[2], hit[3]
    _reject_reserved_marker(passage)
    if not _is_passage_str(passage):
        return list(hit)
    first, oid = store.note(str(doc), para, passage)
    out = list(hit)
    if first:
        out[3] = passage
        return out
    out[3] = _ref_dict(oid)
    return out


def _compact_read_block(item: dict[str, Any], store: _OccurrenceStore) -> dict[str, Any]:
    doc = str(item.get("read", ""))
    paragraphs = item.get("paragraphs")
    if not doc or not isinstance(paragraphs, list):
        return item
    out_paras: list[Any] = []
    for row in paragraphs:
        if not isinstance(row, (list, tuple)) or len(row) < 2:
            out_paras.append(row)
            continue
        idx, text = row[0], row[1]
        _reject_reserved_marker(text)
        if not _is_passage_str(text):
            out_paras.append(list(row))
            continue
        first, oid = store.note(doc, idx, text)
        if first:
            out_paras.append(list(row))
        else:
            dup_row = list(row)
            dup_row[1] = _ref_dict(oid)
            out_paras.append(dup_row)
    return {**item, "paragraphs": out_paras}


def compact_results(results: list[Any]) -> list[Any]:
    """Dedupe repeated passage bodies; preserve doc, para, title, and passage text."""
    store = _OccurrenceStore()
    return _compact_results_with_seen(results, store)


def compact_history(history: list[dict[str, Any]]) -> list[dict[str, Any]]:
    """Compact each round's tool results; decisions and round order unchanged."""
    compacted: list[dict[str, Any]] = []
    store = _OccurrenceStore()
    for round_ in history:
        entry = deepcopy(round_)
        results = entry.get("results")
        if isinstance(results, list):
            entry["results"] = _compact_results_with_seen(results, store)
        compacted.append(entry)
    return compacted


def _compact_results_with_seen(
    results: list[Any],
    store: _OccurrenceStore,
) -> list[Any]:
    out: list[Any] = []
    for item in results:
        if isinstance(item, dict) and "hits" in item:
            hits = item.get("hits")
            if isinstance(hits, list):
                compact_hits = [_compact_search_hit(h, store) for h in hits]
                out.append({**item, "hits": compact_hits})
                continue
        if isinstance(item, dict) and "read" in item and "paragraphs" in item:
            out.append(_compact_read_block(item, store))
            continue
        out.append(item)
    return out


def _resolve_passage(value: Any, store: _OccurrenceStore) -> Any:
    if _is_compact_ref(value):
        oid = value[_DUP_REF]
        if oid >= len(store.payloads):
            raise ValueError(f"invalid dup ref occurrence {oid}")
        return store.payloads[oid]["value"]
    if isinstance(value, dict) and _DUP_REF in value:
        raise ValueError("unsupported passage shape: reserved __uke_dup_ref__ marker")
    return value


def _expand_search_hit(hit: list[Any], store: _OccurrenceStore) -> list[Any]:
    if not isinstance(hit, list) or len(hit) < 4:
        return list(hit) if isinstance(hit, list) else hit
    out = list(hit)
    passage = hit[3]
    if _is_compact_ref(passage) or (isinstance(passage, dict) and _DUP_REF in passage):
        out[3] = _resolve_passage(passage, store)
        return out
    if _is_passage_str(passage):
        first, oid = store.note(str(hit[0]), hit[1], passage)
        if first:
            store.payloads[oid]["value"] = passage
        out[3] = passage
        return out
    out[3] = passage
    return out


def _expand_read_block(item: dict[str, Any], store: _OccurrenceStore) -> dict[str, Any]:
    doc = str(item.get("read", ""))
    paragraphs = item.get("paragraphs")
    if not doc or not isinstance(paragraphs, list):
        return item
    out_paras: list[Any] = []
    for row in paragraphs:
        if not isinstance(row, (list, tuple)) or len(row) < 2:
            out_paras.append(row)
            continue
        idx, text = row[0], row[1]
        expanded = list(row)
        if _is_compact_ref(text) or (isinstance(text, dict) and _DUP_REF in text):
            expanded[1] = _resolve_passage(text, store)
        elif _is_passage_str(text):
            first, oid = store.note(doc, idx, text)
            if first:
                store.payloads[oid]["value"] = text
            expanded[1] = text
        else:
            expanded[1] = text
        out_paras.append(expanded)
    return {**item, "paragraphs": out_paras}


def expand_results(results: list[Any]) -> list[Any]:
    store = _OccurrenceStore()
    return _expand_results_with_seen(results, store)


def expand_history(history: list[dict[str, Any]]) -> list[dict[str, Any]]:
    store = _OccurrenceStore()
    out: list[dict[str, Any]] = []
    for round_ in history:
        entry = deepcopy(round_)
        results = entry.get("results")
        if isinstance(results, list):
            entry["results"] = _expand_results_with_seen(results, store)
        out.append(entry)
    return out


def _expand_results_with_seen(results: list[Any], store: _OccurrenceStore) -> list[Any]:
    out: list[Any] = []
    for item in results:
        if isinstance(item, dict) and "hits" in item:
            hits = item.get("hits")
            if isinstance(hits, list):
                out.append({**item, "hits": [_expand_search_hit(h, store) for h in hits]})
                continue
        if isinstance(item, dict) and "read" in item and "paragraphs" in item:
            out.append(_expand_read_block(item, store))
            continue
        out.append(deepcopy(item))
    return out


def history_json(history: list[Any], *, compact: bool) -> str:
    payload = compact_history(history) if compact else history
    return json.dumps(payload, ensure_ascii=False)

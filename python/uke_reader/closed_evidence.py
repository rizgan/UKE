"""Helpers for manual closed-research scoring from corpus fragments UKE issued."""

from __future__ import annotations


def collect_issued_passages(history: list) -> list[str]:
    """Passage text from search hits and read neighbors in research history."""
    out: list[str] = []
    for round_item in history:
        if not isinstance(round_item, dict):
            continue
        results = round_item.get("results")
        if not isinstance(results, list):
            continue
        for item in results:
            if not isinstance(item, dict):
                continue
            if "hits" in item and isinstance(item["hits"], list):
                for hit in item["hits"]:
                    if isinstance(hit, list) and len(hit) >= 4 and isinstance(hit[3], str):
                        out.append(hit[3])
                    if isinstance(hit, list) and len(hit) >= 3 and isinstance(hit[2], str):
                        out.append(hit[2])
            paragraphs = item.get("paragraphs")
            if isinstance(paragraphs, list):
                for row in paragraphs:
                    if isinstance(row, list) and len(row) >= 2 and isinstance(row[1], str):
                        out.append(row[1])
    return out


def format_issued_passages_for_review(history: list) -> list[dict[str, object]]:
    """Structured rows (doc, para, title, passage) for independent human scoring."""
    rows: list[dict[str, object]] = []
    for round_item in history:
        if not isinstance(round_item, dict):
            continue
        results = round_item.get("results")
        if not isinstance(results, list):
            continue
        for item in results:
            if not isinstance(item, dict):
                continue
            if "hits" in item and isinstance(item["hits"], list):
                for hit in item["hits"]:
                    if isinstance(hit, list) and len(hit) >= 4:
                        rows.append(
                            {
                                "source": "search_hit",
                                "doc": hit[0],
                                "para": hit[1],
                                "title": hit[2] if len(hit) > 2 else None,
                                "passage": hit[3],
                            }
                        )
            paragraphs = item.get("paragraphs")
            read_doc = item.get("read")
            if isinstance(paragraphs, list):
                for row in paragraphs:
                    if isinstance(row, list) and len(row) >= 2:
                        rows.append(
                            {
                                "source": "read_neighbor",
                                "doc": read_doc,
                                "para": row[0],
                                "title": item.get("title"),
                                "passage": row[1],
                            }
                        )
    return rows
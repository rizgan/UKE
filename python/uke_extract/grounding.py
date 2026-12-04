"""UTF-8 byte grounding: char intervals → exact byte spans; never invent offsets."""

from __future__ import annotations

from dataclasses import dataclass
from typing import Any


@dataclass(frozen=True)
class GroundedSpan:
    char_start: int
    char_end: int
    byte_start: int
    byte_end: int
    text: str


def char_to_byte_range(text: str, char_start: int, char_end: int) -> tuple[int, int]:
    """Map Python Unicode indices to exclusive UTF-8 byte offsets."""
    if char_start < 0 or char_end < char_start or char_end > len(text):
        raise ValueError(
            f"char interval out of bounds: [{char_start},{char_end}) len={len(text)}"
        )
    byte_start = len(text[:char_start].encode("utf-8"))
    byte_end = len(text[:char_end].encode("utf-8"))
    return byte_start, byte_end


def validate_exact_span(raw: bytes, byte_start: int, byte_end: int, expected: str) -> str:
    """Require exact UTF-8 boundaries and byte-identity with expected text."""
    if byte_end <= byte_start or byte_end > len(raw):
        raise ValueError("byte range out of bounds")
    # UTF-8 boundary check
    if byte_start > 0 and (raw[byte_start] & 0b1100_0000) == 0b1000_0000:
        raise ValueError("byte_start is not a UTF-8 boundary")
    if byte_end < len(raw) and (raw[byte_end] & 0b1100_0000) == 0b1000_0000:
        raise ValueError("byte_end is not a UTF-8 boundary")
    slice_bytes = raw[byte_start:byte_end]
    try:
        got = slice_bytes.decode("utf-8")
    except UnicodeDecodeError as e:
        raise ValueError("byte range is not valid UTF-8") from e
    if got != expected:
        raise ValueError("extracted text does not match exact byte span")
    return got


def ground_extraction_text(
    source_text: str,
    extraction_text: str,
    char_start: int | None,
    char_end: int | None,
) -> GroundedSpan:
    """
    Accept only LangExtract-provided char intervals that match exactly.
    Never search/invent alternative offsets when the interval is missing or wrong.
    """
    if char_start is None or char_end is None:
        raise ValueError("missing char_interval; refusing to invent offsets")
    if not extraction_text:
        raise ValueError("empty extraction_text")

    expected_slice = source_text[char_start:char_end]
    if expected_slice != extraction_text:
        raise ValueError(
            "char_interval does not equal extraction_text; refusing to invent offsets"
        )

    raw = source_text.encode("utf-8")
    byte_start, byte_end = char_to_byte_range(source_text, char_start, char_end)
    validate_exact_span(raw, byte_start, byte_end, extraction_text)
    return GroundedSpan(
        char_start=char_start,
        char_end=char_end,
        byte_start=byte_start,
        byte_end=byte_end,
        text=extraction_text,
    )


def attr_str(attrs: dict[str, Any] | None, key: str) -> str:
    if not attrs:
        return ""
    val = attrs.get(key, "")
    if isinstance(val, list):
        return " ".join(str(x) for x in val).strip()
    return str(val).strip() if val is not None else ""


def evidence_is_verbatim(source_text: str, evidence: str) -> bool:
    """Evidence must be empty or an exact substring; no fuzzy repair."""
    if not evidence:
        return True
    return evidence in source_text

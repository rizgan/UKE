"""Material failure modes for UTF-8 grounding (no LLM required)."""

from __future__ import annotations

import unittest

from uke_extract.grounding import (
    char_to_byte_range,
    evidence_is_verbatim,
    ground_extraction_text,
    validate_exact_span,
)


class GroundingFailureModes(unittest.TestCase):
    def test_arabic_char_to_byte_roundtrip(self) -> None:
        text = "مقدمة قالت نورا إن الخطة جاهزة خاتمة"
        needle = "قالت نورا إن الخطة جاهزة"
        c0 = text.index(needle)
        c1 = c0 + len(needle)
        b0, b1 = char_to_byte_range(text, c0, c1)
        raw = text.encode("utf-8")
        self.assertEqual(raw[b0:b1].decode("utf-8"), needle)
        span = ground_extraction_text(text, needle, c0, c1)
        self.assertEqual(span.byte_start, b0)
        self.assertEqual(span.text, needle)

    def test_missing_interval_refuses_invented_offsets(self) -> None:
        text = "قالت نورا إن الخطة جاهزة قالت نورا إن الخطة جاهزة"
        with self.assertRaisesRegex(ValueError, "missing char_interval"):
            ground_extraction_text(text, "قالت نورا إن الخطة جاهزة", None, None)

    def test_mismatched_interval_refuses_search(self) -> None:
        text = "AAAA قالت نورا إن الخطة جاهزة BBBB قالت نورا إن الخطة جاهزة"
        needle = "قالت نورا إن الخطة جاهزة"
        # Point interval at wrong place (Latin prefix) — must fail, not relocate.
        with self.assertRaisesRegex(ValueError, "refusing to invent"):
            ground_extraction_text(text, needle, 0, len(needle))

    def test_duplicate_source_uses_only_claimed_span(self) -> None:
        text = "X قالت نورا إن الخطة جاهزة Y قالت نورا إن الخطة جاهزة Z"
        needle = "قالت نورا إن الخطة جاهزة"
        first = text.index(needle)
        second = text.index(needle, first + 1)
        span = ground_extraction_text(text, needle, second, second + len(needle))
        # Must bind to the second occurrence's bytes, not the first.
        self.assertEqual(text[span.char_start : span.char_end], needle)
        self.assertEqual(span.char_start, second)
        prefix_bytes = text[:second].encode("utf-8")
        self.assertEqual(span.byte_start, len(prefix_bytes))

    def test_mid_codepoint_byte_range_rejected(self) -> None:
        text = "خطة"
        raw = text.encode("utf-8")
        self.assertGreater(len(raw), 1)
        with self.assertRaises(ValueError):
            validate_exact_span(raw, 1, len(raw), text)

    def test_evidence_must_be_exact_substring(self) -> None:
        src = "بحسب بيان رسمي اليوم"
        self.assertTrue(evidence_is_verbatim(src, "بيان رسمي"))
        self.assertFalse(evidence_is_verbatim(src, "بيان غير موجود"))
        self.assertTrue(evidence_is_verbatim(src, ""))


if __name__ == "__main__":
    unittest.main()

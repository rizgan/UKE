"""Candidate materialization failure modes without calling the LLM."""

from __future__ import annotations

import unittest
from types import SimpleNamespace

from uke_extract.grounding import ground_extraction_text
from uke_extract.extract_worker import materialize_candidates


def _ann(extractions):
    return SimpleNamespace(extractions=extractions)


def _ext(*, text, start, end, attrs=None, cls="statement"):
    return SimpleNamespace(
        extraction_class=cls,
        extraction_text=text,
        char_interval=SimpleNamespace(start_pos=start, end_pos=end),
        attributes=attrs or {},
        alignment_status=None,
    )


class MaterializeTests(unittest.TestCase):
    def test_accepts_grounded_statement(self) -> None:
        source = "مقدمة قالت سارة إن المشروع ضروري خاتمة"
        needle = "قالت سارة إن المشروع ضروري"
        c0 = source.index(needle)
        c1 = c0 + len(needle)
        accepted, rejected = materialize_candidates(
            source,
            _ann([_ext(text=needle, start=c0, end=c1, attrs={
                "speaker": "سارة",
                "polarity": "neutral",
                "modality": "asserted",
                "original_date": "",
                "evidence": "المشروع ضروري",
            })]),
        )
        self.assertEqual(len(accepted), 1)
        self.assertEqual(rejected, [])
        self.assertEqual(accepted[0]["statement_ar"], needle)
        self.assertEqual(accepted[0]["status"], "candidate")
        span = ground_extraction_text(source, needle, c0, c1)
        self.assertEqual(accepted[0]["byte_start"], span.byte_start)

    def test_rejects_ungrounded_and_bad_evidence(self) -> None:
        source = "قالت سارة إن المشروع ضروري"
        bad = SimpleNamespace(
            extraction_class="statement",
            extraction_text=source,
            char_interval=None,
            attributes={},
            alignment_status=None,
        )
        c0 = 0
        c1 = len(source)
        bad_ev = _ext(
            text=source,
            start=c0,
            end=c1,
            attrs={"evidence": "نص غير موجود في المصدر"},
        )
        accepted, rejected = materialize_candidates(source, _ann([bad, bad_ev]))
        self.assertEqual(accepted, [])
        self.assertEqual(len(rejected), 2)


if __name__ == "__main__":
    unittest.main()

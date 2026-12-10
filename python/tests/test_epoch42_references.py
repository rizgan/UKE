import json
import unittest
from types import SimpleNamespace
from unittest.mock import patch

from uke_extract.extract_worker import extract_document


class ReferenceWorkerTests(unittest.TestCase):
    @patch("openai.resources.chat.completions.Completions.create")
    def test_profile_uses_original_ranges_and_rejects_bad_references(self, request):
        source = "Réouverture.\r\nL’accès est permis seulement à marée basse.\r\nRéouverture."
        attrs = {"subject": "accès", "relation": "est permis", "object": "quai",
                 "scope": "seulement à marée basse"}
        rows = [
            {"refs": ["s2"], **attrs},
            {"refs": ["s3"], **attrs},
            {"refs": ["s1", "s3"], **attrs},
            {"refs": ["s2", "s2"], **attrs},
            {"refs": ["s99"], **attrs},
            {"refs": "s2", **attrs},
        ]
        request.return_value = SimpleNamespace(
            choices=[SimpleNamespace(finish_reason="stop",
                message=SimpleNamespace(content=json.dumps({"claims": rows, "extractions": []}), refusal=None))],
            usage=SimpleNamespace(prompt_tokens=10, completion_tokens=20),
        )
        result = extract_document({"text": source, "profile": "law"})
        rows = result["candidates"]
        self.assertEqual(len(rows), 2)
        raw = source.encode()
        spans = [raw[r["byte_start"]:r["byte_end"]].decode() for r in rows]
        self.assertEqual(spans, ["L’accès est permis seulement à marée basse.", "Réouverture."])
        self.assertEqual(rows[1]["byte_end"], len(raw))
        self.assertEqual(len(result["rejected"]), 4)
        self.assertEqual(request.call_count, 1)
        self.assertEqual(result["stats"]["model_calls"], 1)
        self.assertEqual(result["stats"]["prompt_tokens"], 10)

    @patch("openai.resources.chat.completions.Completions.create")
    def test_references_are_local_to_call_and_evidence_to_quote(self, request):
        source = "First small unit. Second small unit."
        attrs = {"subject": "unit", "relation": "has", "object": "size"}

        def response(rows):
            return SimpleNamespace(
                choices=[SimpleNamespace(finish_reason="stop",
                    message=SimpleNamespace(content=json.dumps({"claims": rows})))],
                usage=None,
            )

        request.side_effect = [
            response([{"refs": ["s1"], "evidence": "Second", **attrs}]),
            response([{"refs": ["s1"], **attrs}, {"refs": ["s2"], **attrs}]),
        ]
        result = extract_document({"text": source, "profile": "law", "max_char_buffer": 20})
        self.assertEqual([r["statement_ar"] for r in result["candidates"]], ["Second small unit."])
        self.assertEqual([r["index"] for r in result["rejected"]], [0, 1])
        self.assertEqual(result["stats"]["model_calls"], 2)
        self.assertEqual(result["stats"]["model_usage_missing_calls"], 2)

    @patch("openai.resources.chat.completions.Completions.create")
    def test_truncation_surfaces_failure_without_retry(self, request):
        request.return_value = SimpleNamespace(
            choices=[SimpleNamespace(finish_reason="length", message=SimpleNamespace(content=""))],
            usage=None,
        )
        with self.assertRaisesRegex(ValueError, "incomplete extraction response: length"):
            extract_document({"text": "Short excerpt.", "profile": "law"})
        self.assertEqual(request.call_count, 1)

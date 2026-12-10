import unittest

import langextract as lx

from uke_extract.extract_worker import materialize_candidates
from uke_extract.prompt import provenance, resolve_profile


class ProfileTests(unittest.TestCase):
    def test_profiles_have_distinct_reproducible_provenance(self):
        historical = provenance()
        named = [resolve_profile(name) for name in ("history", "law", "medicine")]
        self.assertEqual(len({p.prompt_sha256 for p in named} | {historical["prompt_sha256"]}), 4)
        for profile in named:
            self.assertTrue(profile.examples)
            self.assertEqual(resolve_profile(profile.name).prompt_sha256, profile.prompt_sha256)
        self.assertEqual(provenance(), historical)
        with self.assertRaises(ValueError):
            resolve_profile("typo")

    def test_shared_unicode_span_and_ambiguous_missing_alignment(self):
        text = "Élu en 1983."
        attrs = {"subject": "R.", "relation": "élu", "object": "conseil", "original_date": "1983"}
        aligned = lx.data.Extraction("statement", text, char_interval=lx.data.CharInterval(0, len(text)), attributes=attrs)
        unaligned = lx.data.Extraction("statement", text, attributes={**attrs, "object": "maire"})
        doc = lx.data.AnnotatedDocument(extractions=[aligned, unaligned])
        profile = resolve_profile("history")
        accepted, rejected = materialize_candidates(text, doc, profile)
        self.assertFalse(rejected)
        self.assertEqual([row["byte_end"] for row in accepted], [len(text.encode())] * 2)
        self.assertEqual([row["atomic_claim"]["object"] for row in accepted], ["conseil", "maire"])
        _, ambiguous = materialize_candidates(text + " " + text, doc, profile)
        self.assertEqual(len(ambiguous), 1)
        _, legacy_rejected = materialize_candidates(text, doc)
        self.assertEqual(len(legacy_rejected), 1)


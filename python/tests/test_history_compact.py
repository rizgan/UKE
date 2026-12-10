import unittest

from uke_reader.history_compact import compact_history, expand_history


class HistoryCompactTests(unittest.TestCase):
    def test_dedupes_repeat_search_passage_keeps_doc_para(self):
        passage = "Wizard Island is 315.85 acres in Crater Lake."
        history = [
            {
                "decision": {"search": ["wizard"]},
                "results": [{"query": "wizard", "hits": [["900149", 1, "# Wizard", passage]]}],
            },
            {
                "decision": {"search": ["crater"]},
                "results": [{"query": "crater", "hits": [["900149", 1, "# Wizard", passage]]}],
            },
        ]
        out = compact_history(history)
        second_hit = out[1]["results"][0]["hits"][0]
        self.assertEqual(second_hit[0], "900149")
        self.assertEqual(second_hit[1], 1)
        self.assertIsInstance(second_hit[3], dict)
        self.assertIn("__uke_dup_ref__", second_hit[3])
        self.assertIsInstance(second_hit[3]["__uke_dup_ref__"], int)
        self.assertEqual(expand_history(out), history)

    def test_preserves_unique_numbers_on_dup(self):
        passage_a = "Population 9,160 in 2021."
        passage_b = "Population 9,162 in census."
        history = [
            {
                "decision": {"search": ["a"]},
                "results": [{"query": "a", "hits": [["1", 1, "t", passage_a]]}],
            },
            {
                "decision": {"search": ["b"]},
                "results": [{"query": "b", "hits": [["2", 2, "t", passage_b]]}],
            },
        ]
        compact = compact_history(history)
        self.assertIn("9,160", str(compact[0]["results"]))
        self.assertIn("9,162", str(compact[1]["results"]))

    def test_same_coordinate_different_text_not_collapsed(self):
        excerpt = "Wizard Island is a small volcanic cinder cone."
        full = "Wizard Island is a volcanic cinder cone which forms an island at the west end of Crater Lake " * 40
        history = [
            {
                "decision": {"search": ["w"]},
                "results": [{"query": "w", "hits": [["900149", 1, "# Wizard", excerpt]]}],
            },
            {
                "decision": {"read": [{"doc": "900149", "para": 1}]},
                "results": [
                    {
                        "read": "900149",
                        "title": "# Wizard",
                        "paragraphs": [[1, full]],
                    }
                ],
            },
        ]
        compacted = compact_history(history)
        restored = expand_history(compacted)
        self.assertEqual(restored, history)
        self.assertIn(excerpt, str(compacted[0]["results"]))
        self.assertIn(full[:80], str(compacted[1]["results"]))

    def test_non_string_passage_left_untouched(self):
        history = [
            {
                "decision": {"search": ["a"]},
                "results": [{"query": "a", "hits": [["1", 1, "t", 7]]}],
            },
            {
                "decision": {"search": ["b"]},
                "results": [{"query": "b", "hits": [["1", 1, "t", 7]]}],
            },
        ]
        compacted = compact_history(history)
        self.assertEqual(compacted[0]["results"][0]["hits"][0][3], 7)
        self.assertEqual(compacted[1]["results"][0]["hits"][0][3], 7)
        self.assertEqual(expand_history(compacted), history)

    def test_string_seven_not_collapsed_with_int_seven(self):
        history = [
            {
                "decision": {"search": ["a"]},
                "results": [{"query": "a", "hits": [["1", 1, "t", 7]]}],
            },
            {
                "decision": {"search": ["b"]},
                "results": [{"query": "b", "hits": [["2", 1, "t", "7"]]}],
            },
        ]
        compacted = compact_history(history)
        restored = expand_history(compacted)
        self.assertEqual(restored[0]["results"][0]["hits"][0][3], 7)
        self.assertEqual(restored[1]["results"][0]["hits"][0][3], "7")
        self.assertEqual(restored, history)

    def test_reserved_marker_dict_rejected(self):
        marker = {"__uke_dup_ref__": 0, "nums": ["1"]}
        history = [
            {
                "decision": {"search": ["a"]},
                "results": [{"query": "a", "hits": [["1", 1, "t", marker]]}],
            }
        ]
        with self.assertRaises(ValueError):
            compact_history(history)

    def test_expand_compact_roundtrip_preserves_extra_read_fields(self):
        passage = "Shared body " * 5
        history = [
            {
                "decision": {"read": [{"doc": "1", "para": 0}]},
                "results": [{"read": "1", "title": "T", "paragraphs": [[0, passage, "meta0"]]}],
            },
            {
                "decision": {"read": [{"doc": "1", "para": 0}]},
                "results": [{"read": "1", "title": "T", "paragraphs": [[0, passage, "meta1"]]}],
            },
        ]
        self.assertEqual(expand_history(compact_history(history)), history)

    def test_expand_compact_roundtrip_preserves_extra_hit_fields(self):
        history = [
            {
                "decision": {"search": ["a"]},
                "results": [
                    {
                        "query": "a",
                        "hits": [["1", 1, "t", "passage one", {"meta": "x"}]],
                    }
                ],
            },
            {
                "decision": {"search": ["b"]},
                "results": [
                    {
                        "query": "b",
                        "hits": [["2", 2, "t", "passage one"]],
                    }
                ],
            },
        ]
        self.assertEqual(expand_history(compact_history(history)), history)


if __name__ == "__main__":
    unittest.main()

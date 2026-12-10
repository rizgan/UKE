import unittest

from uke_reader.closed_evidence import collect_issued_passages, format_issued_passages_for_review


class ClosedEvidenceTests(unittest.TestCase):
    def test_collect_and_format_issued_passages(self):
        history = [
            {
                "decision": {"search": ["cam plante"]},
                "results": [
                    {
                        "query": "cam plante",
                        "hits": [["123", 0, "title", "Cam Plante played one NHL season in 1983-84."]],
                    }
                ],
            }
        ]
        passages = collect_issued_passages(history)
        self.assertEqual(len(passages), 2)
        rows = format_issued_passages_for_review(history)
        self.assertEqual(rows[0]["doc"], "123")
        self.assertEqual(rows[0]["para"], 0)
        self.assertIn("Cam Plante", str(rows[0]["passage"]))

    def test_read_neighbor_row_includes_title(self):
        history = [
            {
                "decision": {"read": [{"doc": "456", "para": 1}]},
                "results": [
                    {
                        "read": "456",
                        "title": "Document heading from first paragraph",
                        "paragraphs": [[0, "neighbor zero"], [1, "anchor text"]],
                    }
                ],
            }
        ]
        rows = format_issued_passages_for_review(history)
        read_rows = [r for r in rows if r["source"] == "read_neighbor"]
        self.assertEqual(len(read_rows), 2)
        for row in read_rows:
            self.assertEqual(row["title"], "Document heading from first paragraph")
            self.assertEqual(row["doc"], "456")


if __name__ == "__main__":
    unittest.main()
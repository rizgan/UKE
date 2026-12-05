import unittest

from uke_reader import research, COUNT_POLICY


class ReaderTests(unittest.TestCase):
    def simulate(self, question, decisions, limit=8):
        calls = []
        def infer(step, prompt, can_answer, final):
            calls.append((step, prompt, can_answer, final))
            return decisions.pop(0)
        answer = research(question, infer, lambda action: [{"passage": "source data"}], limit)
        return answer, calls

    def test_count_is_finalized_from_evidence(self):
        answer, calls = self.simulate("How many stations opened?", [
            {"search": ["stations"]}, {"answer": "UNREVIEWED"}, {"answer": "Two"}])
        self.assertEqual(answer, "Two")
        self.assertEqual(len(calls), 3)
        self.assertNotIn(COUNT_POLICY, calls[1][1])
        self.assertIn(COUNT_POLICY, calls[-1][1])
        self.assertIn("source data", calls[-1][1])
        self.assertNotIn("UNREVIEWED", calls[-1][1])
        self.assertTrue(calls[-1][-1])

    def test_ordinary_answer_kept(self):
        answer, calls = self.simulate("Where is the station?", [
            {"search": ["station"]}, {"answer": "Lima"}])
        self.assertEqual((answer, len(calls)), ("Lima", 2))

    def test_budget_limit_finalizes_once(self):
        answer, calls = self.simulate("What was the number of stations?", [
            {"search": ["station"]}, {"answer": "Two"}], 1)
        self.assertEqual((answer, len(calls)), ("Two", 2))
        self.assertTrue(calls[-1][-1])
        self.assertIn(COUNT_POLICY, calls[-1][1])

class CorpusTests(unittest.TestCase):
    def test_reads_versioned_markdown_and_detects_stale_file(self):
        import hashlib
        from pathlib import Path
        import tempfile
        from uke_reader.__main__ import Corpus

        raw = b"# Sample\r\n\r\nOne\r\n \t\r\nTwo\r\n"
        with tempfile.TemporaryDirectory() as work:
            folder = Path(work)
            (folder / "123.md").write_bytes(raw)
            corpus = Corpus("uke", "test", folder)
            hit = {"archive_id": "123", "version_sha256": hashlib.sha256(raw).hexdigest()}
            self.assertEqual(corpus.paragraphs(hit), ["# Sample", "One", "Two"])
            self.assertEqual(corpus.retrieve({"read": [{"doc": "123", "para": 2}]})[0]["paragraphs"],
                             [[1, "One"], [2, "Two"]])
            with self.assertRaises(ValueError):
                corpus.paragraphs({**hit, "version_sha256": "stale"})

    def test_final_pass_cannot_request_more_tools(self):
        from uke_reader.__main__ import decode_decision
        self.assertIsNone(decode_decision('{"search":["more"]}', True, True))
        self.assertIsNone(decode_decision('{"answer":"unsupported"}', False, False))

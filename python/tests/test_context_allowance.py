import unittest

from uke_reader.context_allowance import ContextAllowanceRejected, allowance_against_expected
from uke_reader.controlled_infer import mock_context_allowance


class ContextAllowanceTests(unittest.TestCase):
    def test_identical_prompts_ok(self):
        body = "SYSTEM\nResearch question: q\n"
        v = allowance_against_expected(body, body)
        self.assertTrue(v.ok)
        self.assertEqual(v.offered_sha256, v.expected_sha256)

    def test_mismatch_rejected(self):
        v = allowance_against_expected("offered", "expected")
        self.assertFalse(v.ok)
        self.assertIsNotNone(v.detail)

    def test_mock_allowance(self):
        ok = mock_context_allowance(ok=True, expected="same", offered="same")
        self.assertTrue(ok.ok)
        bad = mock_context_allowance(ok=False, offered="a", expected="b")
        self.assertFalse(bad.ok)

    def test_rejected_raises_from_session_pattern(self):
        v = allowance_against_expected("x", "y")
        with self.assertRaises(ContextAllowanceRejected) as ctx:
            raise ContextAllowanceRejected(v)
        self.assertFalse(ctx.exception.verdict.ok)


if __name__ == "__main__":
    unittest.main()
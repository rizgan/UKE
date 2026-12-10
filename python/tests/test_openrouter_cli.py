import os
import sys
import tempfile
import unittest
from unittest.mock import patch

from uke_reader import __main__ as reader


class OpenRouterCliTests(unittest.TestCase):
    def test_explicit_route_uses_shared_core_without_pi(self):
        with tempfile.TemporaryDirectory() as attempts:
            argv = ["uke_reader", "question", "--database", "archive.db",
                    "--data-dir", ".", "--attempt-root", attempts, "--transport",
                    "openrouter", "--model", "vendor/model", "--provider", "vendor"]
            with (patch.object(sys, "argv", argv),
                  patch.dict(os.environ, {"UKE_CLOSED_BENCH": "0"}),
                  patch.object(reader.shutil, "which", return_value="uke") as which,
                  patch.object(reader, "Corpus") as corpus,
                  patch("uke_reader.openrouter.make_openrouter_infer") as factory,
                  patch.object(reader, "research", return_value="ok") as research,
                  patch("builtins.print")):
                reader.main()
            which.assert_called_once_with("uke")
            research.assert_called_once_with("question", factory.return_value,
                                             corpus.return_value.retrieve)

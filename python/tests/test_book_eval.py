from subprocess import CompletedProcess
from unittest.mock import patch

import pytest

from scripts import book_eval


@pytest.mark.parametrize("modern", [False, True])
def test_search_preserves_unranked_baselines_across_builds(modern, monkeypatch):
    binary = book_eval.WORK / ("current" if modern else "previous")
    monkeypatch.setattr(book_eval, "UKE", binary)
    help_text = b"--mode <MODE>\n--rerank\n"
    if modern:
        help_text += b"--no-rerank  Disable reranking\n"
    prefix = [str(binary), "search"]
    with patch.object(book_eval.subprocess, "run") as run:
        run.side_effect = [
            CompletedProcess([], 0, stdout=help_text),
            *[CompletedProcess([], 0, stdout=b'{"hits":[]}') for _ in range(3)],
        ]
        for args, mode in [([], "lexical"), (["--mode", "semantic"], "semantic"),
                           (["--no-rerank"], "lexical")]:
            book_eval.search("query", args)
            expected = [*prefix, "query", "--json", "--mode", mode]
            if modern:
                expected.append("--no-rerank")
            assert run.call_args.args[0] == expected
        assert run.call_args_list[0].args[0] == [*prefix, "--help"]
        assert run.call_count == 4


@pytest.mark.parametrize("pool", [[], ["--rerank-pool=200"]])
def test_search_preserves_explicit_reranking(pool):
    with patch.object(book_eval.subprocess, "run") as run:
        run.return_value = CompletedProcess([], 0, stdout=b'{"hits":[]}')
        book_eval.search("query", ["--mode=hybrid", "--rerank", *pool])
        assert run.call_args.args[0][4:] == [
            "--mode=hybrid", "--rerank", *(pool or ["--rerank-pool", "50"])
        ]

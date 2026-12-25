import json
import sys
from unittest.mock import Mock

import pytest

from scripts import book_eval
from uke_reader import __main__, check, codex_cli


def hit(i):
    return {"quote_uri": f"uke://quote/{i}", "archive_id": str(i), "text": f"текст {i}"}


@pytest.mark.parametrize("reply", [
    "invalid", "[]", "{}", '[{"id":"p1"}]', '[{"id":"p2","label":2}]',
    '[{"id":"p1","label":true}]', '[{"id":"p1","label":"2"}]',
    '[{"id":"p1","label":3}]', '[{"id":"p1","label":2}] trailing',
    '[{"id":"p1","label":2},{"id":"p1","label":0}]',
])
def test_bad_reply_fails_after_two_retries(monkeypatch, reply):
    checker = Mock(return_value=reply)
    monkeypatch.setattr(check, "check_passages", checker)
    with pytest.raises(RuntimeError, match="3 attempts"):
        check.judge("question", [hit(1)])
    assert checker.call_count == 3


def test_retries_with_same_prompt_as_eval(monkeypatch):
    text = "a" * 2500 + "tail"
    valid = '[{"id":"p1","label":2}]'
    evaluator = Mock(return_value=valid)
    monkeypatch.setattr(book_eval, "ask_judge", evaluator)
    book_eval.judge_batch("question", [("key", text)])
    checker = Mock(side_effect=["oops", "[]", valid])
    monkeypatch.setattr(check, "check_passages", checker)
    assert check.judge("question", [{"text": text}]) == [2]
    prompt = evaluator.call_args.args[1]
    assert "tail" not in prompt
    assert [call.args for call in checker.call_args_list] == [(prompt,)] * 3


@pytest.mark.parametrize("labels, options", [
    ([2, 1, 0, 2], ["--top", "4", "--database", "books"]), ([0, 1], []), ([], []),
])
def test_check_cli(monkeypatch, capsys, labels, options):
    hits = [dict(hit(i), score=99) for i in range(len(labels))]
    run = Mock(return_value=Mock(stdout=json.dumps({"hits": hits}).encode()))
    monkeypatch.setattr(check.subprocess, "run", run)
    checker = Mock(return_value=json.dumps([
        {"id": f"p{i}", "label": label} for i, label in enumerate(labels, 1)
    ]))
    monkeypatch.setattr(check, "check_passages", checker)
    monkeypatch.setenv("UKE_BIN", "fake")
    monkeypatch.setattr(sys, "argv", ["uke_reader", "check", "кто?", *options])
    __main__.main()
    args = ["fake", "search", "--json", "--limit", "4" if options else "10"]
    assert run.call_args.args[0] == args + options[2:] + ["--", "кто?"]
    assert checker.call_count == int(bool(hits))
    assert json.loads(capsys.readouterr().out) == {
        "question": "кто?", "answered": 2 in labels, "checker": "codex",
        "answers": [hit(0), hit(3)] if 2 in labels else [],
        "on_topic": [hit(1)] if hits else [],
    }


def test_checker_sandbox(monkeypatch):
    monkeypatch.setattr(codex_cli, "_codex_login_status", lambda: None)
    monkeypatch.setattr(codex_cli, "_executable", lambda: "codex")
    events = [
        {"type": "turn.started", "model": "configured-model"},
        {"type": "item.completed", "item": {"type": "agent_message", "text": "[]"}},
        {"type": "turn.completed", "usage": {}},
    ]
    run = Mock(return_value=(0, b"\n".join(json.dumps(e).encode() for e in events), b""))
    monkeypatch.setattr(codex_cli, "_run_codex_exec", run)
    assert codex_cli.check_passages("question") == "[]"
    argv, data = run.call_args.args
    assert data == b"question"
    assert argv[argv.index("-s") + 1] == "read-only"
    assert "web_search=disabled" in argv
    assert "mcp_servers={}" in argv
    assert "shell_tool" in argv and "unified_exec" in argv
    assert not {"--ignore-user-config", "--ignore-rules", "-m", "--model"}.intersection(argv)
    assert not any(arg.startswith(("model=", "model_reasoning_effort=", "model_instructions_file="))
                   for arg in argv)

    events.insert(1, {"type": "item.completed", "item": {"type": "mcp_tool_call"}})
    run.return_value = (0, b"\n".join(json.dumps(e).encode() for e in events), b"")
    with pytest.raises(RuntimeError, match="tool_or_action_observed"):
        codex_cli.check_passages("question")

"""Check whether the first default search hits state an answer."""

import argparse
import json
import os
import subprocess

from .book_prompt import judge_prompt
from .codex_cli import check_passages


def search(question, top, database):
    args = [os.environ.get("UKE_BIN", "uke"), "search", "--json", "--limit", str(top)]
    if database is not None:
        args.extend(["--database", database])
    proc = subprocess.run(args + ["--", question], stdout=subprocess.PIPE, check=True, timeout=600)
    hits = json.loads(proc.stdout)["hits"]
    return [{key: hit[key] for key in ("quote_uri", "archive_id", "text")} for hit in hits[:top]]


def parse_labels(reply: str, count: int) -> list[int]:
    # The JSON array may come with a sentence or code fences around it.
    start, end = reply.find("["), reply.rfind("]")
    if start < 0 or end < start:
        raise ValueError("no JSON array in the reply")
    rows = json.loads(reply[start:end + 1])
    if not isinstance(rows, list) or len(rows) != count:
        raise ValueError("expected one label per hit")
    labels = []
    for i, row in enumerate(rows, 1):
        if not isinstance(row, dict) or row.get("id") != f"p{i}":
            raise ValueError(f"expected passage p{i}")
        label = row.get("label")
        if type(label) is not int or label not in (0, 1, 2):
            raise ValueError(f"invalid label for p{i}")
        labels.append(label)
    return labels


def judge(question, hits):
    if not hits:
        return []
    prompt = judge_prompt(question, [hit["text"] for hit in hits])
    for attempt in range(3):
        reply = check_passages(prompt)
        try:
            return parse_labels(reply, len(hits))
        except ValueError as exc:
            if attempt == 2:
                raise RuntimeError(f"Invalid checker reply after 3 attempts: {exc}") from exc


def check(question, top=10, database=None):
    hits = search(question, top, database)
    labels = judge(question, hits)
    answers = [hit for hit, label in zip(hits, labels) if label == 2]
    on_topic = [hit for hit, label in zip(hits, labels) if label == 1]
    return {"question": question, "answered": bool(answers), "answers": answers,
            "on_topic": on_topic, "checker": "codex"}


def main(argv):
    parser = argparse.ArgumentParser(prog="python -m uke_reader check", description=__doc__)
    parser.add_argument("question")
    parser.add_argument("--top", type=int, default=10)
    parser.add_argument("--database")
    args = parser.parse_args(argv)
    if args.top < 1:
        parser.error("--top must be positive")
    try:
        result = check(args.question, args.top, args.database)
    except (OSError, ValueError, RuntimeError, subprocess.SubprocessError) as exc:
        parser.error(str(exc))
    print(json.dumps(result))

"""Run iterative UKE research with an explicitly selected model transport."""

import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import uuid

from . import research
from .research_gate import (
    assert_uke_closed_bench_env_valid, bind_cli_research_mode, closed_bench_enabled,
)


class Corpus:
    def __init__(self, binary, database, data_dir):
        self.binary = binary
        self.database = database
        self.data_dir = data_dir
        self.documents = {}

    def paragraphs(self, hit):
        doc = hit["archive_id"]
        digest = hit["version_sha256"]
        if not re.fullmatch(r"[0-9]+", doc):
            raise ValueError("Invalid archive ID from search")
        cached = self.documents.get(doc)
        if cached is None or cached[0] != digest:
            raw = (self.data_dir / (doc + ".md")).read_bytes()
            if hashlib.sha256(raw).hexdigest() != digest:
                raise ValueError(f"Local Markdown differs from indexed version: {doc}")
            text = raw.decode("utf-8-sig").replace("\r\n", "\n").replace("\r", "\n")
            paragraphs = [part for part in re.split(r"\n(?:[ \t\f\v]*\n)+", text.strip()) if part.strip()]
            self.documents[doc] = (digest, paragraphs)
        return self.documents[doc][1]

    def retrieve(self, action):
        results = []
        for term in action.get("search", [])[:5]:
            if isinstance(term, str):
                term = {"q": term}
            query = term.get("q") if isinstance(term, dict) else None
            scope = str(term.get("doc", "")) if isinstance(term, dict) else ""
            if not isinstance(query, str) or not query.strip() or (scope and scope not in self.documents):
                results.append({"error": "Provide a query and a previously observed document for scoped search."})
                continue
            args = [self.binary, "search", "--database", self.database, "--mode", "lexical", "--no-rerank",
                    "--lang", "all", "--limit", "12", "--json"]
            if scope:
                args.extend(["--archive", scope])
            proc = subprocess.run(args + ["--", query], capture_output=True, check=True,
                                  env={**os.environ, "UKE_DATA_DIR": str(self.data_dir)}, timeout=90)
            payload = json.loads(proc.stdout)
            hits = payload["hits"] if isinstance(payload, dict) else payload
            rows = []
            for hit in hits:
                paragraphs = self.paragraphs(hit)
                rows.append([hit["archive_id"], hit["para_index"], paragraphs[0][:180], hit["text"][:600]])
            results.append({"query": query, "hits": rows})
        for item in action.get("read", [])[:5]:
            doc = str(item.get("doc", "")) if isinstance(item, dict) else ""
            try:
                index = int(item["para"])
            except (TypeError, ValueError, KeyError):
                index = -1
            if doc not in self.documents or not 0 <= index < len(self.documents[doc][1]):
                results.append({"error": "Unknown read anchor."})
                continue
            paragraphs = self.documents[doc][1]
            neighbors = [[n, paragraphs[n][:6500]] for n in range(max(0, index-1), min(len(paragraphs), index+2))]
            results.append({"read": doc, "title": paragraphs[0], "paragraphs": neighbors})
        return results


def default_attempt_root(repo: Path) -> Path:
    root = repo / "tmp" / "reader-attempts" / str(uuid.uuid4())
    root.mkdir(parents=True, exist_ok=True)
    return root


def main():
    if sys.argv[1:2] == ["check"]:
        from .check import main as check_main
        return check_main(sys.argv[2:])

    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("question")
    parser.add_argument("--database", required=True)
    parser.add_argument("--data-dir", type=Path, required=True)
    parser.add_argument("--uke", default=os.environ.get("UKE_BIN", "uke"))
    parser.add_argument("--transport", choices=("codex", "openrouter"), default="codex")
    parser.add_argument("--model", help="Exact model ID (Codex default: gpt-6-luna)")
    parser.add_argument("--provider", help="Single OpenRouter provider slug")
    parser.add_argument("--temperature", type=float, help="OpenRouter sampling temperature")
    parser.add_argument("--seed", type=int, help="OpenRouter sampling seed when supported by the pinned route")
    parser.add_argument(
        "--attempt-root",
        type=Path,
        default=None,
        help="Directory for preregistered attempt folders; default tmp/reader-attempts/<uuid> under repo",
    )
    parser.add_argument(
        "--research-mode",
        choices=("open", "closed"),
        default="open",
        help="Open Research uses the selected transport; Closed Research requires a verified effective context",
    )
    args = parser.parse_args()
    try:
        assert_uke_closed_bench_env_valid()
        bind_cli_research_mode(args.research_mode)
    except ValueError as exc:
        parser.error(str(exc))
    if closed_bench_enabled():
        if args.transport == "openrouter":
            parser.error("Closed Research requires a verified effective context. OpenRouter exposes the client request only.")
        parser.error("Closed Research requires a verified effective context; Codex CLI is available in Open Research.")
    if args.transport == "openrouter" and (not args.model or not args.provider):
        parser.error("OpenRouter requires both --model and --provider.")
    if args.transport != "openrouter" and any(v is not None for v in (args.provider, args.temperature, args.seed)):
        parser.error("--provider, --temperature and --seed apply only to OpenRouter.")
    binary = shutil.which(args.uke)
    if not binary:
        parser.error("Provide the UKE executable with --uke.")
    repo = Path(__file__).resolve().parents[2]
    corpus = Corpus(binary, args.database, args.data_dir.resolve())
    if args.attempt_root is not None:
        attempt_root = args.attempt_root.resolve()
        attempt_root.mkdir(parents=True, exist_ok=True)
    else:
        attempt_root = default_attempt_root(repo)

    if args.transport == "openrouter":
        from .openrouter import make_openrouter_infer
        infer = make_openrouter_infer(args.model, args.provider, attempt_root,
                                      temperature=args.temperature, seed=args.seed)
    else:
        from .codex_cli import make_codex_infer
        infer = make_codex_infer(args.model or "gpt-6-luna", attempt_root)
    print(research(args.question, infer, corpus.retrieve))


if __name__ == "__main__":
    main()

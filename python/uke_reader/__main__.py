"""Run an iterative UKE search with Pi and synthesize the final answer."""

import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import tempfile
import threading

from . import SYSTEM, research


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
            args = [self.binary, "search", "--database", self.database, "--mode", "lexical",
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


def decode_decision(text, can_answer, final):
    # A provider may wrap the JSON in a Markdown fence or a short preamble.
    for match in re.finditer(r"\{", text):
        try:
            obj, _ = json.JSONDecoder().raw_decode(text[match.start():])
        except ValueError:
            continue
        if can_answer and isinstance(obj.get("answer"), str) and obj["answer"].strip():
            return {"answer": obj["answer"]}
        searches, reads = obj.get("search", []), obj.get("read", [])
        if not final and isinstance(searches, list) and isinstance(reads, list) and (searches or reads):
            return {"search": searches[:5], "read": reads[:5]}
    return None


def pi_turn(binary, model, prompt, can_answer, final):
    args = [binary, "--model", model, "--no-context-files", "--no-session", "--no-skills",
            "--no-mcp", "--no-tools", "--thinking", "off", "--mode", "json", "--system-prompt", SYSTEM, "-p"]
    with tempfile.TemporaryDirectory() as work, tempfile.TemporaryFile() as inp:
        inp.write(prompt.encode())
        inp.seek(0)
        with subprocess.Popen(args, cwd=work, stdin=inp, stdout=subprocess.PIPE) as proc:
            deadline = threading.Timer(240, proc.kill)
            deadline.start()
            text = ""
            try:
                for line in proc.stdout:
                    try:
                        event = json.loads(line)
                    except ValueError:
                        continue
                    delta = event.get("assistantMessageEvent", {})
                    if delta.get("type") == "text_delta":
                        text += delta.get("delta", "")
                        if "}" not in delta.get("delta", ""):
                            continue
                    elif event.get("type") == "message_end" and event.get("message", {}).get("role") == "assistant":
                        text = "".join(v["text"] for v in event["message"]["content"] if v["type"] == "text")
                    else:
                        continue
                    decision = decode_decision(text, can_answer, final)
                    if decision:
                        return decision
            finally:
                deadline.cancel()
                if proc.poll() is None:
                    proc.kill()
    raise RuntimeError("Pi did not return a valid decision")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("question")
    parser.add_argument("--database", required=True)
    parser.add_argument("--data-dir", type=Path, required=True)
    parser.add_argument("--uke", default=os.environ.get("UKE_BIN", "uke"))
    parser.add_argument("--model", default="cursor/auto")
    args = parser.parse_args()
    binary, pi = shutil.which(args.uke), shutil.which("pi")
    if not binary or not pi:
        parser.error("Provide the UKE executable with --uke and install pi on PATH.")
    corpus = Corpus(binary, args.database, args.data_dir.resolve())

    def infer(step, prompt, can_answer, final):
        for attempt in range(3):
            try:
                return pi_turn(pi, args.model, prompt, can_answer, final)
            except RuntimeError:
                if attempt == 2:
                    raise

    print(research(args.question, infer, corpus.retrieve))


if __name__ == "__main__":
    main()

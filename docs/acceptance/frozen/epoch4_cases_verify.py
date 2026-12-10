"""Reopen packet excerpts from frozen source documents, without a model or network."""
import hashlib
import json
import re
import zipfile
from pathlib import Path

ROOT = Path(__file__).parent


def original(source, archive, verified=None):
    loc = source["locator"]
    if isinstance(loc, dict):
        if "opinion_index" in loc:
            doc = json.loads(archive.read("opinions/" + Path(loc["file"]).name))
            text = doc["casebody"]["opinions"][loc["opinion_index"]]["text"]
            start, end = loc["char_offsets"]
            return text[start:end]
        # ContractNLI local document IDs are present in public URL/metadata of the case file.
        raw = archive.read(f"contract/{source['document_id']}.txt")
        archive.getinfo(verified["upstream_raw_member"])
        # The frozen blind export named the upstream character offsets "utf8_byte_spans".
        # Retain exactly what both judges saw. Resolve the real bytes from the verified index.
        assert verified["member"] == f"contract/{source['document_id']}.txt"
        assert hashlib.sha256(raw).hexdigest() == verified["source_sha256"]
        text = raw.decode()
        assert verified["utf8_byte_spans"] == [[len(text[:a].encode()),len(text[:b].encode())] for a,b in loc["utf8_byte_spans"]]
        return "\n\n".join(raw[a:b].decode() for a, b in verified["utf8_byte_spans"])
    if loc.startswith("PMID "):
        pmid, start, end = re.findall(r"\d+", loc)
        text = json.loads(archive.read(f"pubmed/{pmid}.json"))["abstract"]
        return text[int(start):int(end)]
    if "scifact/" in loc:
        doc, indices = re.fullmatch(r".*doc_id=(\d+):sentences=([\d,]+)", loc).groups()
        sentences = json.loads(archive.read(f"scifact/{doc}.json"))["abstract"]
        return " ".join(sentences[int(i)] for i in indices.split(","))
    name, lo, hi = re.fullmatch(r"(\w+\.txt) lines (\d+)-(\d+)", loc).groups()
    lines = archive.read("history/" + name).decode("utf-8-sig").splitlines()
    return "\n".join(lines[int(lo)-1:int(hi)])


def main():
    pin = json.loads((ROOT / "epoch4-control/freeze.json").read_bytes())
    hashes = {**pin["case_sha256"], **pin["subsequent_evidence_pins"], "epoch4-blind.json": pin["blind_sha256"]}
    for path, digest in hashes.items():
        assert hashlib.sha256((ROOT / path).read_bytes()).hexdigest() == digest, path
    blind = json.loads((ROOT / "epoch4-blind.json").read_bytes())
    key = json.loads((ROOT / "epoch4-control/key.json").read_bytes())
    verified = json.loads((ROOT / "epoch4-source-locators.json").read_bytes())
    assert len(blind) == len(key) == 90 and {r["code"] for r in blind} == key.keys()
    indexed = {}
    for profile in ("history", "law", "medicine"):
        packet = json.loads((ROOT / f"epoch4-cases/{profile}.json").read_bytes())
        rows = packet["cases"] if isinstance(packet, dict) else packet
        assert len(rows) == len({r["id"] for r in rows}) == 30
        indexed.update({(profile, r["id"]): r for r in rows})
    checked = nonempty = 0
    with zipfile.ZipFile(ROOT / "epoch4-primary.zip") as archive:
        for r in blind:
            k = key[r["code"]]
            row = indexed[k["profile"], k["id"]]
            assert row["question"] == r["question"]
            for idx, (s, shown) in enumerate(zip(row["sources"], r["sources"], strict=True), 1):
                assert original(s, archive, verified.get(r["code"], {}).get(f"S{idx}")) == shown["text"] == s["text"], (k, idx)
                assert shown["id"] == f"S{idx}" and shown["locator"] == s["locator"] and shown["url"] == s.get("url")
                checked += 1
                nonempty += bool(shown["text"].strip())
    print(f"90 questions; 30 per profile; {checked} source slots; {nonempty} nonempty excerpts")


if __name__ == "__main__":
    main()

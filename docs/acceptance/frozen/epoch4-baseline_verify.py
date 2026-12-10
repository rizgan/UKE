#!/usr/bin/env python3
"""Verify Epoch 4.0 reproducible baseline freeze (stdlib only).

Reads ``epoch4-baseline.json`` in this directory, checks product byte pins in the
working tree, and independently reconstructs blind arm-A FRAMES score (93/100)
plus seven diagnostic failures from ``frames-epoch3-results.zip`` only.
"""

from __future__ import annotations

import hashlib
import json
import sys
import zipfile
from datetime import datetime, timezone
from decimal import Decimal
from pathlib import Path

HERE = Path(__file__).resolve().parent
REPO = HERE.parents[2]


def sha256_bytes(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def sha256_file(path: Path) -> str:
    return sha256_bytes(path.read_bytes())


def load_manifest() -> dict:
    path = HERE / "epoch4-baseline.json"
    return json.loads(path.read_text(encoding="utf-8"))


def check_product_pins(manifest: dict, errors: list[str]) -> None:
    product = manifest["product"]
    snapshot = {"files": product["source_sha256"], "binary": product["binary"]["sha256"]}
    if sha256_bytes(json.dumps(snapshot, sort_keys=True, separators=(",", ":")).encode()) != manifest["product_snapshot_id"]:
        errors.append("product_snapshot_id does not identify these inputs")
    restore = product["restore"]
    overlay = REPO / restore["overlay"]
    if not overlay.is_file() or sha256_file(overlay) != restore["overlay_sha256"]:
        errors.append("product restore overlay missing or modified")
    for rel, expected in sorted(product["source_sha256"].items()):
        path = REPO / rel.replace("\\", "/")
        if not path.is_file():
            errors.append(f"missing product source: {rel}")
            continue
        got = sha256_file(path)
        if got != expected:
            errors.append(f"product source hash mismatch: {rel}")

    for label, spec in product.get("dependency_sha256", {}).items():
        path = REPO / label.replace("\\", "/")
        if not path.is_file():
            errors.append(f"missing dependency file: {label}")
            continue
        if sha256_file(path) != spec:
            errors.append(f"dependency hash mismatch: {label}")

    bin_spec = product["binary"]
    bin_path = REPO / bin_spec["path"].replace("\\", "/")
    if not bin_path.is_file():
        errors.append(f"missing product binary: {bin_spec['path']}")
    elif sha256_file(bin_path) != bin_spec["sha256"]:
        errors.append(f"product binary hash mismatch: {bin_spec['path']}")

    sys_sha = product["reader_system_prompt_sha256"]
    sys.path.insert(0, str(REPO / "python"))
    try:
        from uke_reader import SYSTEM  # noqa: WPS433

        got = sha256_bytes(SYSTEM.encode("utf-8"))
        if got != sys_sha:
            errors.append("reader SYSTEM prompt hash mismatch")
    except Exception as exc:  # pragma: no cover - import guard
        errors.append(f"cannot import uke_reader.SYSTEM: {exc}")

    for name, spec in product.get("frozen_artifacts", {}).items():
        path = REPO / spec["path"].replace("\\", "/")
        if not path.is_file():
            errors.append(f"missing frozen artifact: {spec['path']}")
            continue
        if sha256_file(path) != spec["sha256"]:
            errors.append(f"frozen artifact hash mismatch: {spec['path']}")

    for rel, expected in sorted(product.get("corpus_byte_pins", {}).items()):
        path = REPO / rel.replace("\\", "/")
        if not path.is_file():
            errors.append(f"missing corpus pin file: {rel}")
            continue
        if sha256_file(path) != expected:
            errors.append(f"corpus byte pin mismatch: {rel}")

    registry = json.loads((HERE / "epoch4-product-corpora.json").read_bytes())
    with zipfile.ZipFile(HERE / "epoch4-product-corpora.zip") as corpus:
        expected_files = {f"{c}/{i}.md": h for c, ids in registry.items() for i, h in ids.items()}
        if sorted(corpus.namelist()) != sorted(expected_files):
            errors.append("product corpus inventory differs")
        for path, digest in expected_files.items():
            if sha256_bytes(corpus.read(path)) != digest:
                errors.append(f"product document bytes differ: {path}")
        smoke = json.loads((HERE / "epoch4-mcp-smoke.json").read_bytes())
        c, i, version, lo, hi = smoke["quote_uri"].removeprefix("uke://quote/").split("/")
        text = corpus.read(f"{c}/{i}.md")[int(lo):int(hi)]
        if version != registry[c][i] or sha256_bytes(text) != smoke["text_sha256"] or len(text) != smoke["text_bytes"]:
            errors.append("MCP quote does not match frozen source")


def _zip_load(z: zipfile.ZipFile, name: str):
    return json.loads(z.read(name), parse_float=Decimal)


def _grades_from_zip(z: zipfile.ZipFile, prefix: str, directory: str) -> dict:
    out: dict = {"judge1": {}, "judge2": {}}
    for judge in ("judge1", "judge2"):
        path = f"{directory}/{judge}.json"
        if path not in z.namelist():
            continue
        for row in _zip_load(z, path):
            code = row["code"]
            if not code.startswith(prefix):
                continue
            out[judge][code] = bool(row["correct"])
    adj_path = f"{directory}/adjudication.json"
    if adj_path in z.namelist():
        out["adjudication"] = {
            row["code"]: bool(row["correct"]) for row in _zip_load(z, adj_path)
        }
    return out


def _merge_arm_a_scores(z: zipfile.ZipFile) -> dict[tuple, bool]:
    scores: dict[tuple, bool] = {}
    exp_key = _zip_load(z, "experiment/key.json")
    exp_grades = _grades_from_zip(z, "c", "experiment")
    fin_key = _zip_load(z, "final/key.json")
    fin_grades = _grades_from_zip(z, "f", "final")

    def ingest(key: dict, grades: dict) -> None:
        diff: set[str] = set()
        for code, trip in key.items():
            a, b = grades["judge1"][code], grades["judge2"][code]
            if a != b:
                diff.add(code)
            else:
                scores[tuple(trip)] = a
        for code in diff:
            adj = grades.get("adjudication") or {}
            if code in adj:
                scores[tuple(key[code])] = adj[code]

    ingest(exp_key, exp_grades)
    ingest(fin_key, fin_grades)
    return scores


def check_historical_arm_a(manifest: dict, errors: list[str]) -> dict:
    hist = manifest["historical_fr_frames_arm_a"]
    archive_rel = hist["archive"]["path"]
    archive_path = REPO / archive_rel.replace("\\", "/")
    if not archive_path.is_file():
        errors.append(f"missing E3 archive: {archive_rel}")
        return {}
    archive_sha = sha256_file(archive_path)
    if archive_sha != hist["archive"]["sha256"]:
        errors.append("E3 archive zip sha256 mismatch")

    report: dict = {"archive_sha256": archive_sha}
    with zipfile.ZipFile(archive_path) as z:
        for inner, expected in hist["zip_artifact_sha256"].items():
            if inner not in z.namelist():
                errors.append(f"zip missing artifact: {inner}")
                continue
            got = sha256_bytes(z.read(inner))
            if got != expected:
                errors.append(f"zip artifact hash mismatch: {inner}")

        proto = _zip_load(z, "experiment/protocol.json")
        if len(proto["schedule"]) != hist["schedule"]["question_count"]:
            errors.append("protocol schedule question count mismatch")

        scores = _merge_arm_a_scores(z)
        a_correct = sum(1 for k, v in scores.items() if k[2] == "A" and v)
        a_total = sum(1 for k in scores if k[2] == "A")
        report["blind_a_reconstructed"] = {"correct": a_correct, "questions": a_total}
        expected = hist["blind_score_a"]
        if a_correct != expected["correct"] or a_total != expected["questions"]:
            errors.append(
                f"blind A reconstruct {a_correct}/{a_total} != "
                f"{expected['correct']}/{expected['questions']}"
            )

        res = _zip_load(z, "final/results.json")
        if res["arms"]["A"]["correct"] != expected["correct"]:
            errors.append("final/results.json arm A correct mismatch")

        for row in hist["diagnostic_failures"]:
            rel = row["answer_json_zip_path"]
            raw = z.read(rel)
            if sha256_bytes(raw) != row["answer_json_sha256"]:
                errors.append(f"diagnostic answer hash mismatch: {row['slot']}")
            trip = (row["sample"], row["qid"], "A")
            if scores.get(trip) is not False:
                errors.append(f"diagnostic failure not scored incorrect: {row['slot']}")

        listed = {(r["sample"], r["qid"], "A") for r in hist["diagnostic_failures"]}
        actual = {k for k, v in scores.items() if k[2] == "A" and v is False}
        if listed != actual or len(listed) != len(hist["diagnostic_failures"]):
            errors.append("diagnostic list differs from full set of false A labels")
        report["diagnostic_failures_verified"] = len(listed)

    return report


def main() -> int:
    manifest = load_manifest()
    errors: list[str] = []
    check_product_pins(manifest, errors)
    hist_report = check_historical_arm_a(manifest, errors)

    out = {
        "verified_at": datetime.now(timezone.utc).isoformat(),
        "stage": manifest.get("stage"),
        "product_snapshot_id": manifest.get("product_snapshot_id"),
        "ok": not errors,
        "errors": errors,
        "historical_arm_a": hist_report,
    }
    line = json.dumps(out, ensure_ascii=False, indent=2)
    print(line)
    return 0 if not errors else 1


if __name__ == "__main__":
    sys.exit(main())

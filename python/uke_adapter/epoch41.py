"""Build Epoch 4.1 pilot adapter manifest and materialize markdown under a data directory."""
from __future__ import annotations

import argparse
import hashlib
import json
import zipfile
from pathlib import Path

from .bench_paths import BENCH_DATA_DIR, BENCH_IMPORT_IDS
from .materialize import (
    locator_for_record,
    materialize_record,
    sha256_bytes,
    slice_utf8,
)

CORPUS_ID = "epoch4-pilot-41"
PRIMARY = Path("docs/acceptance/frozen/epoch4-primary.zip")
FROZEN_MANIFEST = Path("docs/acceptance/frozen/epoch4-41-pilot-manifest.json")

# 10 imports per profile (30). History uses 5 frozen members plus 5 excerpt materializations.
PILOT_ROWS: list[dict] = [
    # history 941000001–941000010
    {"archive_id": "941000001", "profile": "history", "external_id": "history/amendments.txt", "source_record": "history/amendments.txt"},
    {"archive_id": "941000002", "profile": "history", "external_id": "history/amendments.html", "source_record": "history/amendments.html"},
    {"archive_id": "941000003", "profile": "history", "external_id": "history/constitution.txt", "source_record": "history/constitution.txt"},
    {"archive_id": "941000004", "profile": "history", "external_id": "history/constitution.html", "source_record": "history/constitution.html"},
    {
        "archive_id": "941000005",
        "profile": "history",
        "external_id": "history/lincoln3.txt",
        "source_record": "history/lincoln3.txt",
        "slice": [0, 120_000],
        "note": "Surreal inline import budget; full source_object hash from upstream file",
    },
    {"archive_id": "941000006", "profile": "history", "external_id": "opinions/384-436.json", "source_record": "opinions/384-436.json"},
    {"archive_id": "941000007", "profile": "history", "external_id": "opinions/478-186.json", "source_record": "opinions/478-186.json"},
    {"archive_id": "941000008", "profile": "history", "external_id": "opinions/491-397.json", "source_record": "opinions/491-397.json"},
    {"archive_id": "941000009", "profile": "history", "external_id": "opinions/514-549.json", "source_record": "opinions/514-549.json"},
    {"archive_id": "941000010", "profile": "history", "external_id": "opinions/533-27.json", "source_record": "opinions/533-27.json"},
    # law 941000011–941000020
    {"archive_id": "941000011", "profile": "law", "external_id": "contract/1.txt", "source_record": "contract/1.txt"},
    {"archive_id": "941000012", "profile": "law", "external_id": "contract/2.txt", "source_record": "contract/2.txt"},
    {"archive_id": "941000013", "profile": "law", "external_id": "contract/21.txt", "source_record": "contract/21.txt"},
    {"archive_id": "941000014", "profile": "law", "external_id": "contract/23.txt", "source_record": "contract/23.txt"},
    {"archive_id": "941000015", "profile": "law", "external_id": "contract/46.txt", "source_record": "contract/46.txt"},
    {"archive_id": "941000016", "profile": "law", "external_id": "contract/78.txt", "source_record": "contract/78.txt"},
    {"archive_id": "941000017", "profile": "law", "external_id": "contract/99.txt", "source_record": "contract/99.txt"},
    {"archive_id": "941000018", "profile": "law", "external_id": "contract/127.txt", "source_record": "contract/127.txt"},
    {"archive_id": "941000019", "profile": "law", "external_id": "contract/296.txt", "source_record": "contract/296.txt"},
    {"archive_id": "941000020", "profile": "law", "external_id": "contract/354.txt", "source_record": "contract/354.txt"},
    # medicine 941000021–941000030
    {"archive_id": "941000021", "profile": "medicine", "external_id": "pubmed/15718182.json", "source_record": "pubmed/15718182.json"},
    {"archive_id": "941000022", "profile": "medicine", "external_id": "pubmed/22271753.json", "source_record": "pubmed/22271753.json"},
    {"archive_id": "941000023", "profile": "medicine", "external_id": "scifact/10697096.json", "source_record": "scifact/10697096.json"},
    {"archive_id": "941000024", "profile": "medicine", "external_id": "scifact/1122279.json", "source_record": "scifact/1122279.json"},
    {"archive_id": "941000025", "profile": "medicine", "external_id": "pubmed/16846656.json", "source_record": "pubmed/16846656.json"},
    {"archive_id": "941000026", "profile": "medicine", "external_id": "pubmed/18757089.json", "source_record": "pubmed/18757089.json"},
    {"archive_id": "941000027", "profile": "medicine", "external_id": "pubmed/19021989.json", "source_record": "pubmed/19021989.json"},
    {"archive_id": "941000028", "profile": "medicine", "external_id": "pubmed/22447880.json", "source_record": "pubmed/22447880.json"},
    {"archive_id": "941000029", "profile": "medicine", "external_id": "scifact/31715818.json", "source_record": "scifact/31715818.json"},
    {"archive_id": "941000030", "profile": "medicine", "external_id": "pubmed/21050973.json", "source_record": "pubmed/21050973.json"},
]


def control_quotes_for(row: dict, md: bytes) -> list[dict]:
    out: list[dict] = []
    if row["profile"] == "law" and row["source_record"] == "contract/1.txt":
        for label, start, end in [("law-c1-a", 1089, 1239), ("law-c1-b", 10241, 10501)]:
            ex = slice_utf8(md, start, end)
            out.append(
                {
                    "label": label,
                    "byte_start": start,
                    "byte_end": end,
                    "excerpt_sha256": sha256_bytes(ex),
                }
            )
    if row["profile"] == "history" and row["source_record"] == "history/lincoln3.txt":
        start, end = 0, min(512, len(md))
        ex = slice_utf8(md, start, end)
        out.append(
            {
                "label": "history-lincoln-head",
                "byte_start": start,
                "byte_end": end,
                "excerpt_sha256": sha256_bytes(ex),
            }
        )
    if row["profile"] == "history" and row["source_record"] == "history/amendments.txt":
        start, end = 80, min(120, len(md))
        ex = slice_utf8(md, start, end)
        if any(b > 127 for b in ex):
            out.append(
                {
                    "label": "history-amendments-unicode",
                    "byte_start": start,
                    "byte_end": end,
                    "excerpt_sha256": sha256_bytes(ex),
                }
            )
    if row["archive_id"] == "941000026":
        needle = b"10 mg"
        idx = md.find(needle)
        if idx >= 0:
            end = min(len(md), idx + len(needle) + 24)
            ex = md[idx:end]
            out.append(
                {
                    "label": "medicine-unit-mg-both-versions",
                    "byte_start": idx,
                    "byte_end": end,
                    "excerpt_sha256": sha256_bytes(ex),
                }
            )
    if not out and len(md) >= 32:
        end = min(128, len(md))
        ex = md[:end]
        out.append(
            {
                "label": "head128",
                "byte_start": 0,
                "byte_end": end,
                "excerpt_sha256": sha256_bytes(ex),
            }
        )
    return out


def build_manifest(primary: Path) -> dict:
    documents = []
    with zipfile.ZipFile(primary) as archive:
        for row in PILOT_ROWS:
            upstream, full_md = materialize_record(archive, row["source_record"])
            if sl := row.get("slice"):
                end = min(sl[1], len(full_md))
                md = slice_utf8(full_md, sl[0], end)
            else:
                md = full_md
            documents.append(
                {
                    "archive_id": row["archive_id"],
                    "profile": row["profile"],
                    "external_id": row["external_id"],
                    "source_record": row["source_record"],
                    "source_object_sha256": sha256_bytes(upstream),
                    "imported_markdown_sha256": sha256_bytes(md),
                    "original_locator": locator_for_record(row["source_record"]),
                    "control_quotes": control_quotes_for(row, md),
                }
            )
    return {
        "schema": "uke.epoch4.adapter_manifest.v1",
        "corpus_id": CORPUS_ID,
        "documents": documents,
    }


def materialize_data_dir(manifest: dict, out_dir: Path) -> list[str]:
    out_dir.mkdir(parents=True, exist_ok=True)
    ids: list[str] = []
    with zipfile.ZipFile(PRIMARY) as archive:
        by_id = {d["archive_id"]: d for d in manifest["documents"]}
        for row in PILOT_ROWS:
            doc = by_id[row["archive_id"]]
            _, full_md = materialize_record(archive, row["source_record"])
            if sl := row.get("slice"):
                end = min(sl[1], len(full_md))
                md = slice_utf8(full_md, sl[0], end)
            else:
                md = full_md
            assert sha256_bytes(md) == doc["imported_markdown_sha256"]
            path = out_dir / f"{row['archive_id']}.md"
            path.write_bytes(md)
            ids.append(row["archive_id"])
    return ids


def write_import_id_list(manifest: dict, path: Path) -> None:
    lines = [d["archive_id"] for d in manifest["documents"]]
    path.write_text("\n".join(lines) + "\n", encoding="utf-8")


def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument("--primary", type=Path, default=PRIMARY)
    parser.add_argument("--out-manifest", type=Path, default=FROZEN_MANIFEST)
    parser.add_argument(
        "--data-dir",
        type=Path,
        help=f"bench materialization dir (default under tmp/ via {BENCH_DATA_DIR.name})",
    )
    parser.add_argument(
        "--import-ids",
        type=Path,
        help="bench import id list (typical: tmp/epoch4-41-ids.txt)",
    )
    args = parser.parse_args()
    manifest = build_manifest(args.primary)
    args.out_manifest.parent.mkdir(parents=True, exist_ok=True)
    args.out_manifest.write_text(
        json.dumps(manifest, ensure_ascii=False, indent=2) + "\n", encoding="utf-8"
    )
    if args.data_dir:
        materialize_data_dir(manifest, args.data_dir)
    if args.import_ids:
        write_import_id_list(manifest, args.import_ids)
    print(
        f"documents={len(manifest['documents'])} manifest={args.out_manifest}",
        flush=True,
    )


if __name__ == "__main__":
    main()
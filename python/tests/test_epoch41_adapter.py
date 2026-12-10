import json
import tempfile
import unittest
import zipfile
from pathlib import Path

from uke_adapter.epoch41 import build_manifest, materialize_data_dir, PILOT_ROWS
from uke_adapter.materialize import materialize_record, sha256_bytes

ROOT = Path(__file__).resolve().parents[2]
PRIMARY = ROOT / "docs/acceptance/frozen/epoch4-primary.zip"


class Epoch41AdapterTests(unittest.TestCase):
    def test_build_manifest_has_thirty_documents(self):
        manifest = build_manifest(PRIMARY)
        self.assertEqual(manifest["schema"], "uke.epoch4.adapter_manifest.v1")
        self.assertEqual(len(manifest["documents"]), 30)
        profiles = [d["profile"] for d in manifest["documents"]]
        self.assertEqual(profiles.count("history"), 10)
        self.assertEqual(profiles.count("law"), 10)
        self.assertEqual(profiles.count("medicine"), 10)
        externals = {d["external_id"] for d in manifest["documents"]}
        self.assertEqual(len(externals), 30)
        history_sources = {d["source_record"] for d in manifest["documents"] if d["profile"] == "history"}
        self.assertEqual(len(history_sources), 10)

    def test_materialize_roundtrip_hashes(self):
        manifest = build_manifest(PRIMARY)
        with tempfile.TemporaryDirectory() as tmp:
            materialize_data_dir(manifest, Path(tmp))
            for row in PILOT_ROWS:
                path = Path(tmp) / f"{row['archive_id']}.md"
                digest = sha256_bytes(path.read_bytes())
                doc = next(d for d in manifest["documents"] if d["archive_id"] == row["archive_id"])
                self.assertEqual(digest, doc["imported_markdown_sha256"], row["archive_id"])

    def test_law_contract_control_quotes_open_verbatim(self):
        manifest = build_manifest(PRIMARY)
        with zipfile.ZipFile(PRIMARY) as archive:
            doc = next(d for d in manifest["documents"] if d["external_id"] == "contract/1.txt")
            _, md = materialize_record(archive, "contract/1.txt")
            for cq in doc["control_quotes"]:
                ex = md[cq["byte_start"] : cq["byte_end"]]
                self.assertEqual(sha256_bytes(ex), cq["excerpt_sha256"], cq["label"])


if __name__ == "__main__":
    unittest.main()
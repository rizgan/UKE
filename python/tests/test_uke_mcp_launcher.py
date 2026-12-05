"""Launcher unit tests (no Surreal / no MCP handshake)."""

from __future__ import annotations

import importlib.util
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
MAIN = ROOT / "python" / "uke_mcp" / "__main__.py"


def _load_main():
    spec = importlib.util.spec_from_file_location("uke_mcp_main", MAIN)
    assert spec and spec.loader
    mod = importlib.util.module_from_spec(spec)
    sys.modules["uke_mcp_main"] = mod
    spec.loader.exec_module(mod)
    return mod


def test_candidate_bins_include_target_paths(tmp_path: Path):
    mod = _load_main()
    bins = mod._candidate_bins(tmp_path)
    assert any(p.name in ("uke", "uke.exe") for p in bins)
    assert any("release" in str(p) for p in bins)

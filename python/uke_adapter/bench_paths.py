"""Bench-only paths for Epoch 4.1 pilot materialization (AGENTS.md: tmp/, not product tree)."""
from __future__ import annotations

from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parents[2]
BENCH_DATA_DIR = REPO_ROOT / "tmp" / "epoch4-41-data"
BENCH_IMPORT_IDS = REPO_ROOT / "tmp" / "epoch4-41-ids.txt"
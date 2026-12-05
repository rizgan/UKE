"""
Launch UKE MCP over stdio.

Run from the repository root (so `.env` and `tmp/` resolve):

  python -m uke_mcp
  # or after `cargo build --release`:
  uke mcp

Agents (Pi/Codex) should configure an MCP server with command+args pointing at
one of the above, cwd = repo root. Protocol: MCP 2025-03-26 JSON-RPC.
"""

from __future__ import annotations

import os
import shutil
import subprocess
import sys
from pathlib import Path


def _candidate_bins(root: Path) -> list[Path]:
    names = ["uke.exe", "uke"]
    out: list[Path] = []
    for sub in ("release", "debug"):
        for name in names:
            out.append(root / "target" / sub / name)
    which = shutil.which("uke")
    if which:
        out.append(Path(which))
    return out


def main(argv: list[str] | None = None) -> int:
    argv = list(sys.argv[1:] if argv is None else argv)
    root = Path(os.environ.get("UKE_ROOT", Path.cwd()))
    extra = ["mcp", *argv]

    forced = os.environ.get("UKE_BIN")
    if forced:
        return subprocess.call([forced, *extra], cwd=str(root))

    for bin_path in _candidate_bins(root):
        if bin_path.is_file():
            return subprocess.call([str(bin_path), *extra], cwd=str(root))

    cargo = shutil.which("cargo")
    if not cargo:
        print(
            "uke binary not found; build with `cargo build --release` "
            "or set UKE_BIN / ensure cargo is on PATH",
            file=sys.stderr,
        )
        return 1
    return subprocess.call([cargo, "run", "--quiet", "--", *extra], cwd=str(root))


if __name__ == "__main__":
    raise SystemExit(main())

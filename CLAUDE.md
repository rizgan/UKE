# CLAUDE.md

All project rules live in `AGENTS.md` — they apply to Claude as well.

@AGENTS.md

## Claude-specific notes

- Environment is Windows; prefer PowerShell syntax in docs, but bash (Git Bash) works for commands. Use forward slashes in paths.
- Use the project venv: `.venv/Scripts/python.exe` (Python 3.12). Set `PYTHONPATH=python`.
- Before claiming done: `cargo test --locked`, relevant Python tests, `git diff --check` (see `docs/DEVELOPMENT.md`).
- Read `docs/STATUS.md` first; update it when you finish a meaningful step.
- Do not open private Epoch 4.2 custody data under `tmp/epoch42-*` or `%LOCALAPPDATA%/UKE-Epoch42-*` unless the owner explicitly asks.

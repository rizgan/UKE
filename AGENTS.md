# Agent contract (UKE)

Work only in this repository unless a managed git worktree is explicitly assigned.

## Product vs bench

- **In git:** Rust `uke` CLI, `python/uke_reader`, MCP/extract tooling, tests, `docs/acceptance/`.
- **Bench-only (not product):** `tmp/count_live`, `tmp/hippo`, `tmp/frames50`, `tmp/table_trial` — FRAMES/Hippo traces; do not merge bench scripts into product without an epoch plan.

## FRAMES epochs

Follow `docs/superpowers/plans/2026-12-06-frames-epochs-plan.md`.

1. **Epoch 1:** Offline verification from `tmp/` saves only; prove 90/100 and 92/100; token audit; no live Pi for acceptance.
2. **Epoch 2:** After Epoch 1 sign-off — `uke_reader` history compaction (≥15% input token reduction on frozen replays, no score regression, no label fitting).

**Research mode:** The reader uses direct Codex CLI with ChatGPT login by default (`gpt-6-luna`, low effort). OpenRouter is an explicit alternative requiring separate consent for paid calls. Pi traces remain historical fixtures. The common `research(question, infer, retrieve)` loop uses UKE retrieval. Live Closed Research still stops before inference, including when `UKE_CLOSED_BENCH=1`. See `docs/acceptance/frames-codex-luna-aa.md`.

## Rules

- No fake completion: run verifiers and tests before claiming done.
- No duplicate deployments, stands, or full-repo copies.
- No unrelated refactors during epoch work.
- Evidence over narrative: cite paths, command output, metrics JSON.
## Development ownership

The owner assigned UKE implementation to Codex on 2026-12-07. Scheduled coordinators and delegated reviews must use Codex. Cursor and the Pi cursor/auto provider are unavailable until the owner changes this instruction.

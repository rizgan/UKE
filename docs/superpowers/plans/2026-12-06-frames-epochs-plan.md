# FRAMES acceptance epochs (UKE reader)

**Status:** The owner accepted Epoch 1 on 2026-12-06 with the historical telemetry limitation. The owner **accepted Epoch 2** on 2026-12-06: offline compaction cleared the ≥15% stdin gate ([review #126](../../acceptance/frames-epoch2-review126.md), [replay JSON](../../acceptance/frames-epoch2-replay.json)); the OpenRouter live pilot on **12 questions, one run per arm** cleared the quality gate with **11/12 (91.67%)** on both arms, **47.31%** full input reduction (B vs A), **17.72%** lower B cost vs A, **+24.27%** B wall time vs A — see [8192 acceptance](../../acceptance/frames-openrouter-ab-8192.md) and artifacts under `tmp/frames-openrouter-ab-8192/`. Epoch 3 (HippoRAG 2 arm comparison) is **draft protocol only** — not authorized, no budget spent; see [frames-epoch3-hipporag2.md](frames-epoch3-hipporag2.md). The baseline lower bound is 12,120,056 tokens with 15 of 344 calls lacking positive usage. See [Epoch 1 decision](../../acceptance/frames-epoch1.md). Exact historical usage remains unknown.

**Baseline audit:** Cursor transcript `0dcdc999-d3f5-4e91-9323-dbe5c05d299d` (read-only architecture audit, Dec 6 2026).

## Scope boundaries

- Single repo `C:\Users\Dell\Documents\UKE`; no duplicate project copies or deployment stands.
- No HippoRAG 2 indexing, no live FRAMES re-benchmark, no merge/push unless explicitly requested.
- Product changes only in `python/uke_reader` (and tests); FRAMES traces stay in `tmp/`.

## Epoch 1 — offline reproduction (gate)

**Goal:** Prove 90/100 and 92/100 from saved artifacts; token accounting completeness; shared-error analysis.

| Run | Artifact root | Score | Acceptance source |
|-----|---------------|------:|-------------------|
| Lexical + COUNT final reading | `tmp/count_live/` | 90 (44+46) | `misses.json` + `summary.json` (`assess.py` builds both) |
| Same + graph hints at round 0 only | `tmp/hippo/` | 92 (46+46) | `misses.json` (`report.py` documents; diff vs count_live on first: 195, 400 fixed) |

**Checks (enforced by `python -m uke_reader.frames_offline`):**

1. Per sample: exactly 50 IDs in `freeze.json`, `comparison.json`, `trace_summary.json` (count_live; hippo uses `{sample}/comparison.json` above `qa/`); freeze sets must match `tmp/frames50/selected_ids.json` and `tmp/frames_holdout/freeze-protocol.json`; no duplicate comparison rows; each `answer.json` SHA256 matches freeze and `answer.id`; `comparison.after` matches frozen answer text.
2. `misses.json`: no duplicates; only IDs in freeze; per-sample `44/46` (count_live) and `46/46` (hippo); totals 90 and 92; intersection with other config = eight shared wrong IDs.
3. `summary.json` (count_live) `after` matches published per-sample scores.
4. Token audit inlined in verifier (no `import` of `tmp/hippo/meters.py`): recompute Pi from `events*.jsonl`; emit full **`attempt_registry`** JSON (per `events*.jsonl`: `message_end` ordinals, billing receipt with raw-over-message_end, no double count); bucket assistant errors (**115+60** baseline, **13+8** repeat, **70** hippo); **86** paired cohort is **file-level** only, attempt-level coverage reported separately; mandatory **`count_live/repeat`** (4 freeze answers, 22 journals, 2 without positive usage, **859 770**); recompute four local `*usage.jsonl` (**2527** lines, sum **1 579 467**) vs `local-totals.json` (mismatch fails gate). Gates: `offline_reproduction_ok` vs `*_exact_historical_usage_proven: false`; never set `epoch1_accepted` from the verifier alone.
5. Protocol pins: `tmp/hippo/protocol.json` and `tmp/count_live/protocol.json` SHA256 for reader, bench scripts, corpus build inputs.
6. Shared-error report: eight IDs with **both** `count_live` and `hippo` traces (full read/search lists), and evidence notes (gold conflicts documented without relabeling).

**Verifier (git):** from repo root:

```bash
set PYTHONPATH=python
python -m uke_reader.frames_offline --tmp tmp
```

**Prerequisites (bench, not product):** frozen runs under `tmp/count_live`, `tmp/hippo`; Hippo bench injects three graph supplements after round-0 lexical hits (`tmp/hippo/bench.py`). Verifier reads artifacts only.

## Epoch 2 — history compaction (**accepted 2026-12-06**)

**Goal:** ≥15% reduction in **model input tokens** on frozen replays (rebuilt prompts from saved `decision.json` / `results.json`), without changing scoring labels or gold.

**Acceptance (owner):**

| Layer | Evidence | Outcome |
|-------|----------|---------|
| Offline primary gate | `python -m uke_reader.frames_epoch2` → [frames-epoch2-replay.json](../../acceptance/frames-epoch2-replay.json) | **35.77%** stdin reduction on paired cohort 86; [review #126](../../acceptance/frames-epoch2-review126.md) |
| Live compaction pilot | [frames-openrouter-ab-8192.md](../../acceptance/frames-openrouter-ab-8192.md), `tmp/frames-openrouter-ab-8192/` | One 12-question run per arm; **47.31%** input (B vs A), **11/12** both arms, no A-correct/B-wrong pairs; **$0.080174710** for compact arm total in that run |

Prior failed pilot at max_tokens 1 024: [frames-openrouter-ab.md](../../acceptance/frames-openrouter-ab.md) (**not** acceptance). Cursor SDK pilot: [frames-epoch2-live-pilot.md](../../acceptance/frames-epoch2-live-pilot.md) (**not** acceptance).

**Allowed changes:** History assembly in `uke_reader.research` / `history_compact.py` only — lossless dedupe of repeated passage bodies; preserve doc id, para index, numeric tokens, round order, decisions, `COUNT_POLICY` on count finals.

**Forbidden:** Tuning against `misses.json`; HippoRAG work; re-running Pi for acceptance; using frozen answer match as proof of new-model quality.

**Verifier (git):**

```bash
set PYTHONPATH=python
python -m uke_reader.frames_epoch2 --tmp tmp --json docs/acceptance/frames-epoch2-replay.json
```

**Metrics (evidence JSON):**

- Tokenizer: **`tiktoken` `cl100k_base`**. **Primary gate** uses **stdin body only** (`count_stdin_input_tokens`); SYSTEM is already inlined in saved/rebuilt stdin. Optional diagnostic reports frozen external SYSTEM tokens **separately** (and a labeled SYSTEM+stdin sum) without claiming Pi provider `inputTokens` equivalence.
- Primary gate: **≥15%** reduction on **paired cohort 86** (`rebuilt_compact_input_tokens` vs `rebuilt_baseline_input_tokens`, stdin-only).
- Full-bench replay: all **329** `count_live` attempt rows with `input.txt` for diagnostics (not the 15% gate).
- Compaction: `__uke_dup_ref__` points at the **first occurrence** of a **string** passage body in assembly order (doc, para, text). Non-string structured passages are left untouched; reserved marker dicts are rejected. The frozen reader init pin applies only to the restored historical SYSTEM snapshot, not to live `uke_reader` compaction logic.
- Quality: frozen `comparison.after` vs `answer.json` integrity only; **not** post-compaction LLM re-answers.

**Runner accounting (product):** `python -m uke_reader.__main__ --attempt-root …` preregisters `attempt.json`, writes `events0.jsonl`, finalizes billing receipt via `metering.finalize_attempt_receipt` (undefined usage blocks completion).

## Codex review criteria (independent)

1. Epoch 1 does not require live LLM if freezes + manual miss lists are authoritative.
2. Epoch 2 replay uses the local cl100k_base count over serialized stdin. The live pilot uses provider-reported full input tokens, including cache once. Epoch 1 Pi audit uses persisted `events*.jsonl` totals including cache read once.
3. Dedupe must not strip `COUNT_POLICY` evidence or final-read anchors.
4. `AGENTS.md` epoch section is the agent contract.

**Light tests:** `python -m unittest python.tests.test_frames_offline` (unit tests always run; integration skips without `tmp/`).

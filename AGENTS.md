# Agent contract (UKE)

Work only in this repository unless a managed git worktree is explicitly assigned.

UKE (Universal Knowledge Engine) imports versioned Markdown corpora into SurrealDB, searches them (lexical / semantic / hybrid), and returns citations as exact byte ranges of a stored document version (`uke://quote/...`). Agents use it over MCP. See `README.md` (EN) / `README.ru.md` (RU).

Start of session: read `docs/STATUS.md` (where work stopped), `docs/DONE.md` (what was already done or tried, with results — do not repeat) and `docs/DEVELOPMENT.md` (setup, commands). Add every finished experiment to `docs/DONE.md`.

## Repository map

| Path | What |
|---|---|
| `src/main.rs` | `uke` CLI (clap subcommands: `health`, `init-schema`, `import`, `search`, `index`, `quote-open`, `extract`, `mcp`, `eval-run`, entities/evidence/chapter commands) |
| `src/surreal.rs`, `src/schema.rs`, `src/config.rs` | SurrealDB HTTP client, schema, `.env` config |
| `src/import_doc.rs`, `src/manifest.rs`, `src/adapter_manifest.rs` | Versioned import, manifests, Epoch 4.1 provenance |
| `src/search.rs`, `src/bm25.rs`, `src/rank.rs`, `src/lexical_*.rs`, `src/normalize.rs`, `src/aliases.rs` | Lexical retrieval |
| `src/embed_*.rs`, `src/hybrid_search.rs`, `src/multihop.rs` | Embeddings (BGE-M3), hybrid and multi-hop search |
| `src/quote.rs`, `src/paragraph.rs`, `src/chapter.rs` | Quote URIs, UTF-8 byte ranges, reopen/verify |
| `src/extract.rs`, `src/candidates.rs`, `src/entities.rs`, `src/evidence.rs` | LangExtract claim candidates (Python worker), entities, evidence |
| `src/mcp.rs` | MCP stdio server |
| `python/uke_reader` | FRAMES reader (Codex CLI / OpenRouter transports, metering, compaction) |
| `python/uke_extract` | Extraction worker spawned by `uke extract` |
| `python/uke_adapter` | Epoch 4 corpus adapter / materialization |
| `python/uke_mcp`, `python/uke_wikipedia` | MCP launcher, Wikipedia → Markdown |
| `python/tests` | Python tests (pytest/unittest) |
| `docs/acceptance/` | Acceptance reports; `frozen/` = immutable evidence (do not edit) |
| `docs/superpowers/plans/` | Epoch plans |
| `tmp/` (gitignored) | Bench data, stands, epoch 4.2 custody — never commit |

## Product vs bench

- **In git:** Rust `uke` CLI, `python/uke_reader`, MCP/extract tooling, tests, `docs/acceptance/`.
- **Bench-only (not product):** `tmp/count_live`, `tmp/hippo`, `tmp/frames50`, `tmp/table_trial`, `tmp/epoch42-*` — FRAMES/Hippo traces and 4.2 custody tooling; do not merge bench scripts into product without an epoch plan.

## FRAMES epochs

Follow `docs/superpowers/plans/2026-12-06-frames-epochs-plan.md`.

1. **Epoch 1:** Offline verification from `tmp/` saves only; prove 90/100 and 92/100; token audit; no live Pi for acceptance.
2. **Epoch 2:** After Epoch 1 sign-off — `uke_reader` history compaction (≥15% input token reduction on frozen replays, no score regression, no label fitting).

**Research mode:** The reader uses direct Codex CLI with ChatGPT login by default (`gpt-6-luna`, low effort). OpenRouter is an explicit alternative requiring separate consent for paid calls. Pi traces remain historical fixtures. The common `research(question, infer, retrieve)` loop uses UKE retrieval. Live Closed Research still stops before inference, including when `UKE_CLOSED_BENCH=1`. See `docs/acceptance/frames-codex-luna-aa.md`.

Epoch 4 (multi-profile corpora: history / law / medicine) plan: `docs/superpowers/plans/frames-epoch4.md`. 4.1 accepted (`docs/acceptance/epoch4-1-closure.md`); 4.2 open (`docs/acceptance/epoch4-2.md`).

## Build and test (quick)

```powershell
cargo build --locked
cargo fmt --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked                      # DB/embedding-dependent tests self-skip when services are down
$env:PYTHONPATH='python'; $env:PYTHONDONTWRITEBYTECODE='1'
.\.venv\Scripts\python.exe -m pytest -p no:cacheprovider -q python/tests
git diff --check
```

Known pre-existing failures (not regressions): `test_followup.py::test_frozen_reservation_noop_preserves_original_order` needs `TIKTOKEN_CACHE_DIR`; `test_frames_openrouter.py::...test_mock_http_aa_then_twelve_pairs` needs a running SurrealDB and `target/release/uke.exe`. Details: `docs/DEVELOPMENT.md`.

## Rules

- No fake completion: run verifiers and tests before claiming done.
- No duplicate deployments, stands, or full-repo copies.
- No unrelated refactors during epoch work.
- Evidence over narrative: cite paths, command output, metrics JSON.
- Never edit `docs/acceptance/frozen/*`; add new evidence files instead.
- No paid model calls (OpenRouter etc.) or live benchmark runs without explicit owner consent.
- Never print or commit `.env`, credentials, blind/held-out data (`/heldout/`, `/gold/`), or answer keys.
- The code is `cargo fmt`- and `clippy -D warnings`-clean since 2026-12-25; ADeveloper checks both.
- Commit messages: conventional style (`feat:`, `fix:`, `docs:`, `refactor:`, `test:`). Push only to `main` on `origin` when asked.

## Development ownership

The owner assigned UKE implementation to Codex on 2026-12-07. Scheduled coordinators must use Codex. Since 2026-12-24 delegated reviews use Claude, with Codex as the fallback: a reviewer of another vendor than the implementer is more independent (a Codex review approved a change whose offline case still failed). Cursor and the Pi cursor/auto provider are unavailable until the owner changes this instruction.

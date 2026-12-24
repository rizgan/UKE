# Development guide

## Prerequisites

- Rust (stable, edition 2021) with Cargo; `Cargo.lock` is committed — build with `--locked`.
- Docker with Compose (SurrealDB `v3.2.4`, see `docker-compose.yml`, bound to `127.0.0.1:28741`).
- Python 3.12 in `.venv` (`python -m venv .venv`, then `.venv/Scripts/pip install -r python/requirements-dev.txt`;
  `requirements-lock.txt` alone is the product without test tools).
- Optional local services (OpenAI-compatible):
  - LLM for `uke extract` — llama.cpp at `127.0.0.1:28742/v1`, model alias `uke-extract`.
  - BGE-M3 embeddings for `index` / hybrid search — `127.0.0.1:28743/v1`, 1024 dims.

## Setup

```powershell
cargo run -- env-init          # generates .env with a random password (if absent)
docker compose up -d
cargo run -- health
cargo run -- init-schema
```

Key env vars (`.env.example`): `UKE_SURREAL_URL/NS/DB/USER/PASS`, `UKE_CORPUS_ID`, `UKE_DATA_DIR`, `UKE_LLM_*`, `UKE_EMBED_*`, `UKE_PYTHON`. Override `UKE_SURREAL_DB` per experiment — use fresh database names, never write into accepted stands (e.g. `epoch41_ec63632d`).

## Tests

GitHub Actions runs the Rust stable and Python 3.12 tests on `windows-latest` for every pull request and push to `main`.

```powershell
# Rust: ~194 tests. Tests needing SurrealDB / embeddings / corpora exit early when unavailable.
cargo test --locked

# Python
$env:PYTHONPATH = 'python'
$env:PYTHONDONTWRITEBYTECODE = '1'
.\.venv\Scripts\python.exe -m pytest -p no:cacheprovider -q python/tests

# Focused
cargo test --locked extract::tests::worker_exchange
.\.venv\Scripts\python.exe -m pytest -q python/tests/test_codex_cli.py python/tests/test_openrouter.py python/tests/test_runtime_events.py

git diff --check
```

### Known environment-dependent / pre-existing failures

| Check | Status | Cause |
|---|---|---|
| `cargo fmt --check` | fails | Existing code not rustfmt-clean; format only files you change |
| `cargo clippy --all-targets` | fails | Pre-existing lint (e.g. `QuoteUri::to_string`) |
| `test_followup.py::test_frozen_reservation_noop_preserves_original_order` | skips if `o200k_harmony` is unavailable from both cache and network | tiktoken uses its default cache unless configured. For offline runs, set `TIKTOKEN_CACHE_DIR` to a prepared cache such as `.tiktoken-cache` |
| `test_frames_openrouter.py::BenchIntegrationTests::test_mock_http_aa_then_twelve_pairs` | fails without stand | Calls `target/release/uke.exe search` against live SurrealDB DB `framestablesfirst` |

Baseline as of 2026-12-23 (`main` `2c337a9`): Rust 194 passed; Python 202 passed, 2 failed (above).

Clean environment as ADeveloper checks it (`.adeveloper.toml`: fresh `.venv` from `requirements-dev.txt`,
encoding cached by `setup`, no network): Rust 194 passed; Python 175 passed, 29 skipped.

## Common CLI flows

```powershell
cargo run -- import --manifest .\manifest.txt
cargo run -- search "terms" --limit 5 --json                 # --mode lexical|semantic|hybrid, --lang ar|ru|all
cargo run -- index                                           # embeddings for semantic/hybrid
cargo run -- quote-open "uke://quote/<corpus>/<archive>/<sha>/<start>/<end>"
cargo run -- extract --profile history|law|medicine ...      # needs local LLM
cargo run -- mcp                                             # MCP stdio server (docs/MCP.md)
```

## Conventions

- Citations are byte ranges over immutable document versions — any change touching `quote.rs`, `paragraph.rs`, `import_doc.rs`, or schema must keep existing quote URIs reopenable (add a regression test).
- Schema migrations must be idempotent and must not rewrite existing rows (see `init-schema --enable-atomic-candidates` in `docs/acceptance/epoch4-2.md`).
- Python worker exchange from Rust is bounded (15 min/document in `src/extract.rs`).
- Acceptance evidence goes under `docs/acceptance/`; frozen artifacts are immutable.
- Bench/experiment scripts stay in `tmp/` (gitignored).

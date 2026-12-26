# Project status

Update this file when a meaningful step is finished. Newest first.

## 2026-12-26 — multi-hop retrieval: UKE vs HippoRAG 2

- MuSiQue / 2Wiki / HotpotQA, 50 questions each, same models (`docs/acceptance/multihop-retrieval-bench.md`).
  MuSiQue R@5: UKE hybrid + rerank 60.5, HippoRAG 2 61.3, UKE + follow-up queries (local LLM) 75.0;
  2Wiki / HotpotQA with follow-up 99 / 99.
- `uke search --follow-ups N` / MCP `follow_ups`: supplemental queries, local LLM first, opt-in OpenRouter
  fallback (`UKE_FOLLOWUP_CLOUD=1`) capped at $3/day in `~/.uke/cloud-ledger.sqlite`; Codex review PASS.
- On the book sets follow-ups gave no significant gain and lower nDCG@10 (book questions are single-hop):
  stays opt-in. `scripts/book_eval.py compare` adds paired tests (McNemar / sign test).
- Answer check stays on Codex (`python -m uke_reader check`, 60/60 + 40/40); gpt-oss-120b was worse
  (best 52/60 + 40/40), not adopted.
- OpenRouter key: DPAPI file from `UKE_FOLLOWUP_DPAPI_FILE` (replaced 2026-12-26).
- Local DBs `musique_bench_t`, `wiki2_bench_t`, `hotpot_bench_t`; scripts in `tmp/musique_bench/`.
- Next (agreed order): Arabic lemmas in BM25; compare another reranker (no re-embedding).

## 2026-12-25 — first book eval; reranker; search fixes

- Database `ezidi_book`, corpus `ezidi-archive` (25 617 articles, 385 028 paragraphs), BGE-M3 on `:8888`,
  bge-reranker-v2-m3 on `:8889` (llama.cpp, `-b 8192 -ub 8192`: with `-ub 1024` long paragraphs fail).
- Book eval (`eval/book/`, `scripts/book_eval.py`, full index): semantic or hybrid + rerank of 100 candidates
  S@5 0.94, nDCG@10 0.85 (hybrid alone 0.89 / 0.59). See `docs/ROADMAP.md`.
- Fixed: alias groups counted once per variant in BM25; free text over JSON-RPC (base64); HTTP 413 on big
  documents (`SURREAL_HTTP_MAX_RPC_BODY_SIZE`); long paragraphs embedded as windows; import and index wait out a
  database restart; live tests remove their databases; fmt and clippy clean and checked.
- Faster: lexical snapshot 14× faster to build and without document originals (UKE-4); semantic search reads
  vectors from a local file and hydrates only its hits.
- Through ADeveloper (Codex implements, Claude reviews): UKE-3 reranker, UKE-4 lexical speed, UKE-5 index progress,
  UKE-6 reranker in MCP search, UKE-7/8 `--collapse-reprints`.
- Section 7.1 of the book: chapter `ch7`, readable copy `C:\Users\Dell\Documents\Езиды\Глава_7_1_Кастовая_система.md`.

## 2026-12-24 — clean environment, ADeveloper, accuracy roadmap

- `2bd63e7`: `beautifulsoup4` and `tiktoken` added to `requirements-lock.txt` (imported by `uke_wikipedia` and
  `uke_reader`); `pytest` in the new `requirements-dev.txt`. A fresh `.venv` now runs the Python tests:
  175 passed, 29 skipped, offline with the tiktoken encoding cached.
- `.adeveloper.toml`: checks ADeveloper runs before every pull request (Plane project `UKE`).
- `docs/ROADMAP.md`: how UKE gets ahead of RAGFlow / LightRAG / RAG-Anything on accuracy for the
  Arabic–Russian book; stage A (book evaluation set and a like-for-like comparison) comes first.

## 2026-12-23 — repository cleanup

- `main` = `origin/main`; only branch `main`. Stale `ao/*`, `automation/*`, `orchestrator/*` branches and worktree `uke-123` removed.
- `9e65e22`: shared `SurrealHttp::fetch_current_versions` and `quote_context`, shared `nonnegative_int` in `uke_reader`, 15-min bound on the extract Python worker exchange.
- `2c337a9`: accepted Epoch 4.1 delivery history merged with `-s ours` (main keeps its later 4.1 implementation from `34f92e5`); added `docs/acceptance/epoch4-1-closure.md` and `frozen/epoch4-41-clean-reproduction.json`.

## Epochs

| Epoch | State | Reference |
|---|---|---|
| FRAMES 1–3 | Accepted (UKE reader 93/100 on FRAMES sample) | `docs/acceptance/frames-epoch3-final.md` |
| 4.0 | Done | `docs/acceptance/epoch4-0.md` |
| 4.1 Source adapter, manifests, provenance | Accepted 2026-12-07 | `docs/acceptance/epoch4-1-closure.md` |
| 4.2 Three extraction profiles (history/law/medicine) | **Open** — engineering done, blind acceptance (≥90% precision, ≥80% recall per profile, ≥4/5 insufficiency refusals) not passed | `docs/acceptance/epoch4-2.md` |

## Where 4.2 stopped (2026-12-14)

Work happens outside git in `tmp/epoch42-*` under the CTO writer guard.

- Preregistration frozen: `tmp/epoch42-fresh-accept/PREREGISTRATION.DRAFT.md` (SHA `1f99764d…`).
- Source pool: `tmp/epoch42-source-pool/` (121 ContractNLI references).
- Blind annotation: first 30 B done; one B attempt failed with `ECONNRESET`; owner allowed exactly one technical repeat.
- One-use repeat adapter in `tmp/epoch42-annotation-recovery/technical-repeat/owner-repeat/` (`owner_repeat.py` `a13f6cc7…`, `provision.py` `f75d838b…`; 21 synthetic tests). Prospective and `--plan` worked under guard with no spend.

**Next steps:**
1. Independent review of the latest `owner_repeat.py` (plan r1 does not authorize it).
2. New `--plan`, Astra receipt (must also cover that startup/auth refresh cannot POST outside the fence).
3. Single live B attempt and finalization; then score 4.2 against preregistration.
4. Resolve the sticky `running` guard marker via `-Inspect`/`-Reconcile`.

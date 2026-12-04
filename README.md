# UKE — Sinjar pilot corpus

Stage 1 (import, versioned quotes), stage 2 (lexical paragraph search), stage 3 (LangExtract grounded statement candidates via local llama.cpp), stage 4 (evidence-grounded entity mentions + curator resolve/merge/split), and stage 5 (BGE-M3 hybrid retrieval + evidence-backed events/source links) for eight Arabic markdown articles in `tmp/` (numeric basenames only).

Full documentation (Russian): **[README.ru.md](./README.ru.md)**

## Quick commands

```powershell
cargo build --release
cargo test
cargo run -- search "نادية مراد" --limit 5 --json
cargo run -- search "Надия Мурад" --lang ar --json
# Stage 5 (embeddings on :28743 must be up; parent manages server):
cargo run -- init-schema
cargo run -- index
cargo run -- search "return of displaced" --mode hybrid --language ar --json
cargo run -- source-links-load
cargo run -- events-load
cargo run -- perspectives "housing" --json
# Stage 3 (LLM on :28742 must be up; parent manages server):
# py -3.12 -m venv .venv && .\.venv\Scripts\pip.exe install -r python\requirements.txt
cargo run -- extract --archive 99593
cargo run -- candidates-list --json
# Stage 4 (current versions in SurrealDB; no gold/heldout):
cargo run -- mentions-build
cargo run -- mentions-list --json
cargo run -- entities-resolve "سنجار" --json
```

Aliases: `aliases.toml` (`[[group]]` token synonyms, `[[phrase_group]]` multi-token personal names). `--lang` / `--language` filters **source** language detected per paragraph (Arabic vs Cyrillic); Russian queries still expand via aliases against Arabic sources when `--lang ar|all`.

Lexical retrieval internals (matching, content weighting, diversification): **[docs/LEXICAL_RETRIEVAL.md](./docs/LEXICAL_RETRIEVAL.md)**.

Search ranking stays BM25-based for lexical relevance, then uses scale-independent statement evidence tiers for explicit speaker queries so genuine attributed subject matches with matching intent outrank mention-only filler without changing stored paragraph spans or quote URIs. Statement analysis now distinguishes explicit vs inherited attribution for audit, supports grounded Arabic perspective frames (`بالنسبة إلى/لـ`, `وفقاً لـ`, `بحسب`, `من وجهة نظر`) and conservative omitted-subject continuation for nearby demand/reporting clauses, and keeps ordinary prepositional objects from becoming speakers. Arabic conditional intent is conservative: `إذا`/`لو` still map to `condition`, while plain complementizer `أن` does not. Demand-style retrieval uses generic AR/RU intent families (request / necessity / obligation-style language) rather than raw speaker-name repetition alone.
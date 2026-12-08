# UKE — Universal Knowledge Engine

UKE is a system for searching document collections and tracing results back to their sources. Import your own Markdown corpus, search it through the Rust CLI, or let an agent retrieve and cite evidence over MCP. Each citation identifies an exact passage in a specific document version, so it remains verifiable after the document is updated.

## What UKE does

- **Versioned ingestion.** Import UTF-8 Markdown by manifest. SurrealDB stores immutable versions keyed by SHA-256 and tracks the current version of each document.
- **Lexical, semantic, and hybrid search.** Retrieve paragraphs with BM25-based ranking, BGE-M3 embeddings, or both. Configurable term and name aliases help match queries across languages.
- **Source-linked extraction.** Use LangExtract to propose claims with exact quotations and recorded model and prompt provenance. Review entity mentions and curate source links and events.
- **Evidence workflows.** Reopen quotations by URI, evaluate retrieval against held-out questions, or use MCP to search sources, assemble a chapter draft, and track evidence coverage.

## Quick start

Install Rust with Cargo and Docker with Compose. Run the following in PowerShell from the repository root.

Create a folder such as `C:\data\uke-corpus` with UTF-8 files named by numeric ID, for example `101.md` and `102.md`. In the repository root, create a `manifest.txt` listing those IDs, one per line.

```powershell
cargo run -- env-init
docker compose up -d
cargo run -- health

$env:UKE_DATA_DIR = 'C:\data\uke-corpus'
$env:UKE_CORPUS_ID = 'my-corpus'
$env:UKE_SURREAL_DB = 'my_corpus'

cargo run -- init-schema
cargo run -- import --manifest .\manifest.txt
cargo run -- search "your search terms" --limit 5 --json
```

Search returns a `quote_uri` for each result. Pass it to `cargo run -- quote-open "<quote_uri>"` to read the cited passage. The URI includes the corpus ID, document ID, version hash, and UTF-8 byte range.

For semantic or hybrid search, configure a running OpenAI-compatible BGE-M3 embedding endpoint using [the example environment settings](.env.example). Then run `cargo run -- index` and add `--mode hybrid` or `--mode semantic` to the search command. For agent access, run `cargo run -- mcp` and configure your client as described in the [MCP guide](docs/MCP.md).

## Evaluation results

- **300-document Markdown pilot.** All 300 stored version hashes matched the original files. The audit verified exact source spans and quotation text for all 881 extracted claim candidates. Claim interpretation and attribution still require review. [Pilot report](docs/acceptance/stage7.md)
- **Held-out passage retrieval.** Across 22 answerable questions with 23 expected evidence passages, top-five hybrid search retrieved 19 of 23 passages for Russian queries and 21 of 23 for Arabic queries against the same Arabic corpus. Median hybrid query time in that pilot was 0.74 seconds, including CLI startup. [Pilot report](docs/acceptance/stage7.md)
- **FRAMES question answering.** UKE answered 90 of 100 questions correctly using two Wikipedia-derived Markdown corpora. An experimental run with supplemental HippoRAG 2 retrieval scored 92 of 100 on the same questions. Each setup had one scored run, so the difference does not establish a repeatable improvement. [UKE run](docs/acceptance/frames-final-reading.md) · [Graph experiment](docs/acceptance/frames-hipporag2.md)

## Documentation

- [Corpus manifests and offline evaluation](docs/STAGE7_PILOT.md)
- [Lexical retrieval and ranking](docs/LEXICAL_RETRIEVAL.md)
- [MCP setup and tools](docs/MCP.md)

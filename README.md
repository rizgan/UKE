# UKE — Universal Knowledge Engine

UKE is a system for searching document collections and tracing results back to their sources. Import your own Markdown corpus, search it through the Rust CLI, or let an agent retrieve and cite evidence over MCP. Each citation identifies an exact passage in a stored document version. Updating a document keeps earlier versions available for citation.

## What UKE does

- **Versioned ingestion.** Import UTF-8 Markdown by manifest. SurrealDB stores immutable versions keyed by SHA-256 and tracks the current version of each document.
- **Lexical, semantic, and hybrid search.** Retrieve paragraphs with BM25-based ranking, BGE-M3 embeddings, or both. Configurable term and name aliases help match queries across languages.
- **Source-linked extraction.** The bundled LangExtract prompt targets Arabic news text. Extraction uses Python and an OpenAI-compatible language model to propose claim candidates with exact quotations and recorded model and prompt provenance. UKE also supports reviewing entity mentions and curating source links and events.
- **Evidence workflows.** Reopen quotations by URI and evaluate retrieval against held-out questions. Agents can use MCP to search sources, save draft passages with verified citation links, and record evidence coverage.

## Quick start

Install Rust with Cargo and Docker with Compose. Run the following in PowerShell from the repository root.

Create a folder such as `C:\data\uke-corpus` with UTF-8 files named by numeric ID, for example `101.md` and `102.md`. In the repository root, create a UTF-8 manifest without a byte-order mark. List the IDs without the `.md` extension, one per line.

```powershell
cargo run -- env-init
docker compose up -d
# If SurrealDB is still starting, rerun health before continuing.
cargo run -- health

$env:UKE_DATA_DIR = 'C:\data\uke-corpus'
$env:UKE_CORPUS_ID = 'my-corpus'
$env:UKE_SURREAL_DB = 'my_corpus'

cargo run -- init-schema
cargo run -- import --manifest .\manifest.txt
cargo run -- search "your search terms" --limit 5 --json
```

Search defaults to lexical mode. Replace `your search terms` with words from your documents. Pass a result's `quote_uri` to `cargo run -- quote-open "<quote_uri>"` in the same database to read the cited passage. The URI includes the corpus ID, document ID, version hash, and UTF-8 byte range.

For semantic or hybrid search, configure a running OpenAI-compatible BGE-M3 endpoint using [the example environment settings](.env.example). The endpoint must return a matching model ID and 1,024-dimensional vectors. Set `UKE_EMBED_MODEL_SHA256` to the deployed model's fingerprint, run `cargo run -- index`, and use the same embedding settings when searching with `--mode hybrid` or `--mode semantic`.

For agent access, run `cargo run -- mcp` and configure your client as described in the [MCP guide](docs/MCP.md). Give the MCP process the same corpus and database settings used for import.

## Evaluation results

- **300-document Markdown pilot.** All 300 stored version hashes matched the original files. The audit verified exact source spans and quotation text for all 881 extracted claim candidates. Claim interpretation and attribution still require review. [Pilot report](docs/acceptance/stage7.md)
- **Held-out evidence retrieval.** For 22 answerable questions with 23 expected evidence strings, the top five hybrid results contained 19 of 23 strings for Russian queries and 21 of 23 for Arabic queries against the same Arabic corpus. Median hybrid query time in that pilot was 0.74 seconds, including CLI startup. [Pilot report](docs/acceptance/stage7.md)

### FRAMES question answering

| System and configuration | Answer model | Questions evaluated | Reported accuracy | Source |
| --- | --- | ---: | ---: | --- |
| UKE, optimized baseline | Qwen 3.8 Flash | 100 | **93% (93/100)** | UKE Epoch 3 |
| UKE with supplemental lexical passages | Qwen 3.8 Flash | 100 | 92% (92/100) | UKE Epoch 3 |
| UKE with supplemental HippoRAG 2 passages | Qwen 3.8 Flash | 100 | 90% (90/100) | UKE Epoch 3 |
| RAGFlow, BM25 and grep | MiniMax M3 | Unspecified | 91% | [InfiniFlow paper](https://arxiv.org/html/2610.41172v1#S8) |
| haiku.rag v0.114.0 | Inkling-2-Mini | 822 | 90.88% | [Project benchmark](https://ggozad.github.io/haiku.rag/benchmarks/#frames) |
| FRAMES paper, multi-step retrieval | Gemini 1.5 Pro | 824 | 66% | [Original FRAMES paper](https://aclanthology.org/2025.naacl-long.243/) |

The three UKE configurations used the same 100 previously evaluated questions, the same initial retrieval, and blind grading. The external scores come from separate studies. A head-to-head comparison would require the same questions, corpus, answer model, and grading protocol.

## Documentation

- [Corpus manifests and offline evaluation](docs/STAGE7_PILOT.md)
- [Lexical retrieval and ranking](docs/LEXICAL_RETRIEVAL.md)
- [MCP setup and tools](docs/MCP.md)

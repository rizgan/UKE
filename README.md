# UKE — Universal Knowledge Engine

[![CI](https://github.com/rizgan/UKE/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/rizgan/UKE/actions/workflows/ci.yml)

UKE is a system for searching document collections and tracing results back to their sources. Import your own Markdown corpus, search it through the Rust CLI, or let an agent retrieve and cite evidence over MCP. Each citation identifies an exact passage in a stored document version. Updating a document keeps earlier versions available for citation.

[Русское руководство](README.ru.md) · [Evaluation](#evaluation-results) · [MCP guide](docs/MCP.md)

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
cargo run -- search "your search terms" --mode lexical --no-rerank --limit 5 --json
```

Search defaults to hybrid retrieval and reranks up to 200 candidates. The quick start uses `--mode lexical --no-rerank` to run without either model service. Replace `your search terms` with words from your documents. Pass a result's `quote_uri` to `cargo run -- quote-open "<quote_uri>"` in the same database to read the cited passage. The URI includes the corpus ID, document ID, version hash, and UTF-8 byte range.

For semantic or hybrid search, configure a running OpenAI-compatible BGE-M3 endpoint using [the example environment settings](.env.example). The endpoint must return a matching model ID and 1,024-dimensional vectors. Set `UKE_EMBED_MODEL_SHA256` to the deployed model's fingerprint, run `cargo run -- index`, and use the same embedding settings when searching with `--mode hybrid` or `--mode semantic`.

Add `--collapse-reprints` in any search mode to group exact and near-identical copies after optional reranking. Each hit joins the first matching hit kept in rank order. UKE compares nonempty sequences of normalized words, treating `3` and `٣` alike and leaving number words unchanged. Exact matches qualify at any length. When both paragraphs have at least 8 tokens, they also match if at least 70% of the distinct three-word sequences found in either paragraph occur in both.

Text output shows `reprints: N` under a repeated hit. JSON lists the other copies in rank order as `reprints` entries with `archive_id` and `quote_uri`. The flag is off by default.

All modes use a cross-encoder by default. Change the initial candidate count with `--rerank-pool N` or disable reranking with `--no-rerank`. Existing scripts can still pass `--rerank` to state the default explicitly. For example, run `cargo run -- search "terms" --mode hybrid --rerank --rerank-pool 30 --limit 5 --json`. The output keeps the original scores and quote URIs, adds `rerank_score` and updates ranks. Ties keep retrieval order. A pool smaller than the limit caps the number of results.

Run llama-server with `--pooling rank`. The defaults are `UKE_RERANK_BASE_URL=http://127.0.0.1:8889/v1` and `UKE_RERANK_MODEL=bge-reranker-v2-m3`. UKE posts the query and up to 2,000 characters per paragraph, including the article title prepended to body paragraphs, to `/rerank` in batches of up to 16. Semantic and hybrid reranking also score indexable paragraphs from the ten closest title embeddings. Only hits added by this step carry `"via": "document"` in JSON. Request failures and invalid responses stop the search.

For agent access, run `cargo run -- mcp` and configure your client as described in the [MCP guide](docs/MCP.md). Give the MCP process the same corpus and database settings used for import.

## Check an answer before writing

From the repository root, set `PYTHONPATH=python`, put `uke` on PATH (or set `UKE_BIN`), and sign in to Codex CLI with ChatGPT.

```sh
python -m uke_reader check "What is the role of a Sheikh?" --top 10 --database ezidi_book
```

Omit `--database` to use the configured database. Codex reads up to 2,500 characters per hit from the first 10 default search results (hybrid, rerank 200, document context). Each entry in `answers` (label 2) or `on_topic` (label 1) contains `quote_uri`, `archive_id`, and the full hit `text`. Unrelated hits (0) are omitted.

**Write a sentence only when a label-2 hit supports it.** Reopen its `quote_uri` to verify the wording. If `answered` is false, the checked hits contain no answer. Try another query or increase `--top`.

## Evaluation results

### Finding Arabic evidence from Russian and Arabic queries

The [300-document pilot](docs/acceptance/stage7.md) checked 22 held-out questions in both languages. Each cell counts how many of the 23 expected Arabic text spans appeared in the first five results.

| Query language | Lexical | Semantic | Hybrid |
| --- | ---: | ---: | ---: |
| Russian | 3/23 | **20/23** | 19/23 |
| Arabic | 16/23 | **21/23** | **21/23** |

**Source integrity.** All 300 document hashes matched the original files. All 881 extracted claim candidates had matching quotation text and byte ranges. These checks establish what the source says at a given location. Interpreting the passage and attributing a claim still require review.

### Answering multi-source questions on FRAMES

[UKE evaluation report](docs/acceptance/frames-epoch3-final.md) · 100 previously evaluated questions · Qwen 3.8 Flash · shared initial retrieval and blind grading

| Configuration | Correct answers | Accuracy |
| --- | ---: | ---: |
| UKE | **93/100** | **93%** |
| UKE with supplemental lexical passages | 92/100 | 92% |
| UKE with supplemental HippoRAG 2 passages | 90/100 | 90% |

The experiment tests how supplemental passages affect the UKE reader. It does not evaluate standalone HippoRAG 2. Compared with lexical supplementation, graph passages corrected three answers and introduced five errors. The difference was inconclusive.

**External benchmarks.** [haiku.rag](https://ggozad.github.io/haiku.rag/benchmarks/#frames) reports 90.63% with Qwen4-35B-A3B-FP8 and 90.15% with Inkling-2-Mini on 822 cases. The [original FRAMES study](https://aclanthology.org/2025.naacl-long.243/) reports 66% for multi-step retrieval on 824 questions. Different question sets, models, corpora and grading protocols preclude ranking these systems against the UKE sample.

### Multi-hop retrieval: UKE vs HippoRAG 2

[Experiment report](docs/acceptance/multihop-retrieval-bench.md) · HippoRAG 2 benchmark sets, first 50 questions each, full corpora · same models for all systems (BGE-M3, bge-reranker-v2-m3, local Qwen3.8-27B) · retrieval only

Recall@5 is the share of gold passages among the first five results. "All in top 5" is the share of questions with every gold passage there.

| # | System and mode | Multi-hop | LLM at indexing | LLM at query | MuSiQue R@5 | 2Wiki R@5 | HotpotQA R@5 | All in top 5 (MuSiQue / 2Wiki / HotpotQA) | s/question |
|---|---|:---:|:---:|:---:|---:|---:|---:|---|---:|
| 1 | Plain vector search, BGE-M3 (baseline RAG) | no | no | no | 45.0 | 70.5 | 86.0 | 10 / 38 / 72 % | 0.3 |
| 2 | UKE lexical | no | no | no | 41.0 | 64.0 | 75.0 | 8 / 28 / 52 % | 0.3 |
| 3 | UKE hybrid | no | no | no | 45.5 | 70.0 | 84.0 | 14 / 38 / 68 % | 0.6 |
| 4 | UKE hybrid + reranker | no | no | no | 60.5 | 71.0 | 95.0 | 26 / 38 / 90 % | 1.3 |
| 5 | HippoRAG 2 (graph RAG) | yes, graph | yes, every passage | 1 call | 61.3 | not run | not run | 38 / – / – % | 2.3 |
| 6 | UKE + 1 follow-up query | yes, 1 step | no | 1 call | 74.3 | 94.5 | 99.0 | 48 / 80 / 98 % | 3–4 |
| 7 | UKE + up to 2 follow-up queries | yes, ≤2 steps | no | ≤2 calls | **75.0** | **99.0** | **99.0** | **48 / 98 / 98 %** | 4–7 |

HippoRAG 2 finds the next hop by walking a graph of LLM-extracted entities and facts. UKE has no graph in search; its multi-hop mode asks the LLM for a follow-up query and searches again. HippoRAG 2 ran on MuSiQue only: its graph needs LLM extraction over every passage, published only for MuSiQue. The follow-up used the product prompt on a local model instead of the paid OpenRouter model. With 50 questions per set, differences under about 7 points are within noise.

### Experimental vector search

A local DiskANN F16 trial used 10,000 real vectors with 1,024 dimensions. On 12 held-out questions in Russian and Arabic, the index recovered **479 of 480** exact F32 top-20 neighbors (99.79%). This measures agreement with exhaustive search.

A separate historical test asked two questions in both languages. The standard hybrid path and the DiskANN hybrid variant returned identical ordered top-20 lists for all four queries. Both retrieved the complete evidence chain in **2/4** cases. All **320/320** citation checks across the tested paths matched the stored bytes. The missing second source remains an open retrieval problem.

These figures come from a local experiment. DiskANN is experimental and the standard search configuration remains unchanged.

## Documentation

- [Corpus manifests and offline evaluation](docs/STAGE7_PILOT.md)
- [Lexical retrieval and ranking](docs/LEXICAL_RETRIEVAL.md)
- [MCP setup and tools](docs/MCP.md)
- [Development guide](docs/DEVELOPMENT.md) · [Project status](docs/STATUS.md) · [Agent rules](AGENTS.md)

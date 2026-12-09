# UKE MCP (stage 6)

Stdio JSON-RPC server implementing **MCP protocol version `2025-03-26`**.

## Launch (repo root cwd)

SurrealDB must be reachable; credentials come from `.env`.

```powershell
cd C:\Users\Dell\Documents\UKE
cargo run -- init-schema
cargo run -- mcp
```

Stable binaries:

```powershell
cargo build --release
.\target\release\uke.exe mcp
```

Python launcher (finds `target/*/uke` or falls back to `cargo run`):

```powershell
$env:PYTHONPATH="python"
py -3.12 -m uke_mcp
```

Optional: `UKE_BIN` = absolute path to `uke`; `UKE_ROOT` overrides cwd for the child process.

### Agent configuration

Point the MCP client at stdio. Example:

```json
{
  "mcpServers": {
    "uke": {
      "command": "C:/Users/Dell/Documents/UKE/target/release/uke.exe",
      "args": ["mcp"],
      "cwd": "C:/Users/Dell/Documents/UKE"
    }
  }
}
```

Equivalent with Python module:

```json
{
  "mcpServers": {
    "uke": {
      "command": "py",
      "args": ["-3.12", "-m", "uke_mcp"],
      "cwd": "C:/Users/Dell/Documents/UKE",
      "env": { "PYTHONPATH": "python" }
    }
  }
}
```

Framing: **newline-delimited JSON** is the default (one JSON-RPC object per line, no non-protocol stdout). Legacy `Content-Length` framed requests receive mirrored `Content-Length` responses.

## Handshake

1. Client → `initialize` with `protocolVersion` (prefer `2025-03-26`)
2. Server → `result.protocolVersion = 2025-03-26`, `capabilities.tools`, `serverInfo`
3. Client → `notifications/initialized` (no response)
4. `tools/list` / `tools/call` / `ping`

Invalid `jsonrpc`, unknown methods, and missing `tools/call.name` return JSON-RPC errors (`-32600` / `-32601` / `-32602`). Tool argument failures return `isError: true` tool results (not protocol errors).

## Tools

| Tool | Purpose |
|------|---------|
| `search_corpus` | Ranked hits and `reader_context`. Use `reader_context.passages` for answering. The title, text and ID payload uses at most 1,600 o200k tokens. Each passage carries an exact `quote_uri`. |
| `open_quote` | Open exact source span (+ optional context check) |
| `list_claims` | Corpus statement candidates (pilot: 43 claims) |
| `get_claim_bundle` | Claim + verified quote text; candidates must belong to corpus |
| `set_claim_status` | Auditable status edit; can mark dependent draft sentences |
| `compare_perspectives` | Independent vs derivative sources for a topic |
| `chapter_upsert_sentence` | Russian sentence with verified multi-refs |
| `chapter_render` | Chapter text + citation links |
| `coverage_upsert` / `coverage_list` | supported / disputed / unanswered + justification |
| `mark_source_changed` | Precise dependency invalidation for an archive |
| `list_review_queue` | Sentences with `needs_review` |

Returns include `structuredContent` (machine-readable) and a pretty-printed JSON text block.

**Not provided:** arbitrary SQL, shell, or external LLM review of drafts.

## CLI author/read

Same durable store as MCP:

```powershell
cargo run -- chapter-write --chapter ch1 --title "..." --ordinal 0 --text "..." --kind source_backed --refs "[{...}]" --json
cargo run -- chapter-read ch1 --json
cargo run -- coverage-set --question "..." --status supported --justification "..." --distinction none --refs "[]" --json
cargo run -- coverage-list --json
cargo run -- claim-status <id> --status accepted --note "curator" --json
cargo run -- mark-source-changed --archive 99593 --json
cargo run -- review-queue --json
```

Sentence `kind`: `source_backed` | `analyst_interpretation` | `conflict_note`.  
Coverage `distinction`: `none` | `analyst_interpretation` | `source_conflict` | `evidence_gap`.

Manual sentence correction at the same ordinal **supersedes** the previous row (`historical`) and keeps citations. Unrelated sentences are not marked when a claim/source changes.

## Evidence templates

`evidence/events.toml` and `evidence/source_links.toml` ship **empty by default** on purpose. Loading them does not invent events. Curate grounded rows before `events-open` / perspectives expect content.

### Explicit multi-hop questions

Use this JSON-RPC call when the question requires multiple factual links.

```json
{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"search_corpus","arguments":{"query":"Which larger administrative area contains the town named in this account?","task":"multi_hop","mode":"lexical","limit":20,"reader_anchor_count":6}}}
```

Omit `task` or send `"task":"search"` for ordinary search. Send `"task":"verify"`
for a proposition to verify. Both use single retrieval and keep the ordinary
response shape. Callers explicitly select `multi_hop`. Multi-hop uses lexical
search and six anchors, defaults to limit 20, and applies the same server
corpus, language and archive filter to both passes. `hits` are the original
ranked hits. Feed `reader_context.passages` into the existing reader and use
`open_quote` with the supplied `quote_uri` to open a citation. The context is
limited to 1,600 tokens and passage IDs are consecutive.

Multi-hop returns `retrieval.status`. `joint` means the joint selector produced
the context. `stop`, `reservation_no_op`, `disabled`, `generator_error`,
`generator_unavailable` and `supplemental_error` return the first context.
When received and validated, provider usage appears in `retrieval`.

To enable the generator, launch MCP from the UKE repo root with these server
settings, supplied through the process environment or the repo's local `.env`:

- `UKE_FOLLOWUP_PYTHON` is the absolute path to the Python interpreter with
  `tiktoken==0.12.0` installed.
- `TIKTOKEN_CACHE_DIR` is a durable local directory prewarmed by running
  `python -c "import tiktoken; tiktoken.get_encoding('o200k_harmony')"` with that
  setting. Provision it before enabling paid inference.
- `UKE_FOLLOWUP_LEDGER` is an absolute SQLite path in an existing writable
  directory. Share this same file across all launches and operators on this
  stand. Retain the file when updating the binary. It records attempt
  reservations, verified cost, rate admission and the cumulative USD 15 limit
  starting from USD 5.1655837735.
- Set the provider credential in `OPENROUTER_API_KEY` or, on Windows, set
  `UKE_FOLLOWUP_DPAPI_FILE` to an absolute path to the current Windows user's
  DPAPI-protected PowerShell SecureString file. The generator uses the pinned
  OpenRouter `openai/gpt-oss-120b` route via `deepinfra/bf16`, with one attempt
  and a 45-second admission and request deadline.

The iterative `python -m uke_reader` CLI continues to use its existing
research loop.

On Windows, `scripts/mcp-followup.ps1` starts the same release MCP binary and
injects an existing DPAPI-protected OpenRouter credential into that process.
Use PowerShell 7 under the Windows account that created the credential. For
an MCP client, set the command to `pwsh` and use these arguments, replacing the
last entry with the absolute path to the credential file.

```json
["-NoProfile", "-File", "C:/Users/Dell/Documents/UKE/scripts/mcp-followup.ps1", "-CredentialFile", "C:/path/to/uke-openrouter.dpapi"]
```

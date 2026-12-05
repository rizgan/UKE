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
| `search_corpus` | Lexical/semantic/hybrid search with exact `quote_uri` + context |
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

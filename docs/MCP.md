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

### Контракт для исследовательских агентов в Epoch 4

**Доступно в текущей версии.** Codex, Cursor, Pi и другие клиенты, поддерживающие MCP stdio, используют один сервер UKE. Клиенту нужны команда запуска и разрешённые MCP-операции. Настройки базы остаются на стороне сервера. Для самостоятельного исследования агент вызывает `search_corpus`, затем `open_quote` для выбранного `quote_uri`. Эта пара возвращает фрагмент конкретной версии импортированного документа. Наличие ссылки на внешний оригинал и смысловую поддержку тезиса проверяют отдельно. Перечень операций работающего бинарника и результат проверки сохранены в [протоколе 4.0](acceptance/frozen/epoch4-mcp-smoke.json).

**Этап 4.1 (текущий продукт).** Импорт с JSON-манифестом адаптера: `uke import --manifest ids.txt --adapter-manifest docs/acceptance/frozen/epoch4-41-pilot-manifest.json` (корпус и `UKE_DATA_DIR` должны совпасть с манифестом; перед записью сверяется полное покрытие id и SHA-256). Провенанс хранится на неизменяемой строке `doc_version` и возвращается в `open_quote` по `version_sha256` из URI; HTML-локаторы помечаются `original_locator_status=derivative`, не `available`. Для уже импортированного корпуса: `uke import --adapter-backfill-provenance --adapter-manifest …`. Bench-материализация только под `tmp/`, продукт — `python/uke_adapter` + frozen manifest. Детали: [epoch4-1.md](acceptance/epoch4-1.md).

**Целевой контракт, этапы 4.1–4.4.** Единственный новый пользовательский вызов — `ask_knowledge`. Для запроса достаточно `{"question":"…"}`; необязательный `profile` выбирается из доступных на сервере. Корпус по умолчанию определяется конфигурацией сервера. Клиент не передаёт SQL, адрес базы, пути к файлам или настройки транспорта читателя. Pi здесь выступает внешним MCP-клиентом.

Ответ в `structuredContent` содержит `status` (supported, disputed или insufficient), `answer`, фактические `corpus` и `profile` с версией и массив `claims`. Для каждого тезиса вернуть текст, область действия, основание вывода и ссылки на свидетельства с их ролью. Свидетельство содержит точный `quote_uri` и, при наличии, идентификатор, редакцию и локатор оригинала. Отсутствие оригинала обозначается явно. Для существенного противоречия возвращаются обе цитаты и условие несовместимости. Для insufficient указывается недостающее свидетельство. Ошибки транспорта и недоступность корпуса возвращаются как ошибки инструмента.

Реализация использует тот же `research(question, infer, retrieve)`, тот же поиск UKE и действующую проверку открытия цитаты. Это операция чтения: вопрос не меняет редакционные статусы и не принимает утверждения автоматически. Проверка приёмки проходит из обычного MCP-клиента: обнаружение инструмента, вопрос без внутренних ID, открытие каждой выданной ссылки, совпадение версии и байтов, различение двух редакций, проверка конфликтующих и недостаточных свидетельств. Сервер обязан проверять область разрешённого корпуса для открытия цитаты. Нельзя считать эту изоляцию подтверждённой одиночной проверкой корректного URI. Проверить работу при запрещённом живом транспорте и сохранить прежнее поведение CLI и низкоуровневых инструментов. `ask_knowledge` до этой проверки имеет статус проектного контракта.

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

### Collapse reprints in `search_corpus`

Set `collapse_reprints` (boolean, default `false`) in any mode to group exact and
near-identical paragraphs after optional reranking, before applying `limit` and
building `reader_context`. Each hit joins the first matching kept hit in rank order.
Nonempty normalized token sequences match if equal. When both have at least 8
tokens, they also match if their sets of consecutive word triples have Jaccard
similarity of at least 0.7. Normalization treats `٣` and `3` alike and leaves
number words unchanged.
Only hits with copies include `reprints`, an array of `{archive_id, quote_uri}`
objects in rank order. Search requests three times the limit or the rerank pool,
whichever is larger. When reranking, only the scored pool participates, so fewer
than `limit` distinct hits may remain.

### Search defaults and reranking for `search_corpus`

For `search` and `verify`, the defaults are `mode: "hybrid"`, `rerank: true` and
`rerank_pool: 200`. Set `rerank` to `false` to skip rescoring in any mode.
`multi_hop` always uses lexical retrieval and rejects `rerank: true`.
`rerank_pool` (integer, 1–300 inclusive) caps the initial candidates.
The reranker sees the article title before each body paragraph. Semantic and hybrid
search also score indexable paragraphs from the ten closest title embeddings.
Only hits added by this step carry `"via": "document"`. A pool smaller than `limit` caps the returned hits too.
An explicit `rerank: false` disables scoring even when a pool is supplied.

```json
{"query":"administrative history","mode":"hybrid","rerank":true,"rerank_pool":100,"limit":10}
```

### Multi-hop by supplemental queries: `follow_ups`

`follow_ups` (integer 0–3, default 0; CLI `uke search --follow-ups N`) adds up to N rounds after the
first search. Each round an LLM sees the question and the six best passages so far and returns one
query for the missing link or STOP; the query is searched with the same mode, reranking and filters.
Per-query hit lists are interleaved round-robin (first occurrence of a paragraph wins), truncated to
`limit`, and hits from supplemental queries carry `"via": "follow_up"`. The response adds
`follow_ups`: one step per round with `round`, `status` (`query` | `stop` | `unavailable` |
`search_error`), `query`, `provider` (`local` | `cloud`), `cost_usd`, `error`. A failed round ends the
rounds and keeps the hits found so far. Not combinable with `task: "multi_hop"` (the frozen FRAMES path).

The generator (`python/uke_reader/next_query.py`) tries the local OpenAI-compatible server first
(`UKE_FOLLOWUP_LOCAL_URL`, else `UKE_LLM_BASE_URL`; skipped when all llama.cpp slots are busy or no
answer within `UKE_FOLLOWUP_LOCAL_TIMEOUT`, default 30 s). Only with the owner's explicit opt-in
`UKE_FOLLOWUP_CLOUD=1` does it then call paid OpenRouter `openai/gpt-oss-120b` on DeepInfra, with the key
from `OPENROUTER_API_KEY` or `UKE_FOLLOWUP_DPAPI_FILE` and without following redirects. Cloud spend is
reserved before each call in one ledger per user (`UKE_CLOUD_LEDGER`, default
`~/.uke/cloud-ledger.sqlite`, shared by every checkout and process) and capped per day by
`UKE_CLOUD_DAILY_USD` (default 3); a failed call keeps its reservation, and an unverifiable provider
receipt blocks the cloud for the rest of the day. Model quality matters: on 50 MuSiQue questions R@5 was
60.5 without follow-ups, 64.5 with a 2B local model and 75.0 with Qwen3.8-27B
([benchmark](acceptance/multihop-retrieval-bench.md)).

```json
{"query":"When was the person whose goals Messi's were compared to signed by Barcelona?","follow_ups":2,"rerank_pool":100,"limit":10}
```

Each reranked hit includes `rerank_score`. The server builds `reader_context`
from the reordered hits. If either model service is unreachable or returns invalid data,
the tool reports an error. To search without either service, pass
`{"mode":"lexical","rerank":false}` alongside the query (CLI `--mode lexical --no-rerank`).

## Before writing a book sentence

Run `python -m uke_reader check "<question>" --top 10 --database ezidi_book` from the repository root with `PYTHONPATH=python`, `uke` on PATH (or `UKE_BIN` set), and Codex CLI signed in through ChatGPT. Omit `--database` for the configured database.

**No sentence without a supporting hit labelled 2.** Select a passage from `answers` and reopen its `quote_uri` to verify the exact claim before drafting. Codex judges the first 2,500 characters of each default search hit. The `on_topic` list (label 1) provides leads only. If `answered` is false, no checked hit states the answer. Refine the query or increase `--top`. A checker error leaves the question unresolved.

## CLI author/read

Критерий изоляции для выпуска `ask_knowledge`: запрашиваемый профиль входит в разрешённое множество именно этого корпуса. Тесты должны отказать для существующего URI чужого корпуса и для профиля, который доступен только в другом корпусе. Действующий `open_quote` извлекает идентификатор корпуса из URI; положительный smoke 4.0 подтверждает открытие выбранного документа. При старте текущий бинарник вызывает `apply_schema`; свойство «операция чтения» относится к обработке вопроса, а не к инициализации процесса.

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

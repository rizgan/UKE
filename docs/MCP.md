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

# UKE — Universal Knowledge Engine

[English](README.md) · [Отчёт по арабскому корпусу](docs/acceptance/stage7.md) · [Проверка FRAMES](docs/acceptance/frames-epoch3-final.md)

UKE помогает исследователю найти свидетельство в архиве Markdown и проверить цитату по оригиналу. Можно задать вопрос по-русски, найти арабский абзац и передать его агенту через MCP. Ссылка хранит идентификатор документа, хеш версии и границы цитаты в байтах UTF-8. По ней можно открыть исходный фрагмент и после обновления статьи.

## Результаты проверок

| Проверка | Результат | Условия |
| --- | ---: | --- |
| Поиск по русскому запросу | **20/23** | Ожидаемые арабские фрагменты в первых пяти результатах семантического поиска |
| Поиск по арабскому запросу | **21/23** | Та же выборка из 22 вопросов, семантический и гибридный поиск |
| Точность цитирования | **881/881** | Для каждого кандидата совпали текст и границы цитаты. Хеши всех 300 статей совпали с оригиналами |
| Ответы на вопросы FRAMES | **93/100** | Qwen 3.8 Flash, ранее использованная выборка, слепая оценка |

На тех же 100 вопросах UKE с дополнительными лексическими фрагментами дал 92 верных ответа, с фрагментами HippoRAG 2 — 90. Опыт проверял добавление фрагментов в UKE. Самостоятельный запуск HippoRAG 2 в это сравнение не входил. [Сопоставление с опубликованными результатами других систем](README.md#answering-multi-source-questions-on-frames) учитывает различия выборок и моделей.

**Многошаговый поиск: UKE против HippoRAG 2.** Наборы из протокола HippoRAG 2, по 50 вопросов, полные корпуса, у всех систем одни модели (BGE-M3, bge-reranker-v2-m3, локальная Qwen3.8-27B), проверялся только поиск. R@5 — доля нужных абзацев в первых пяти результатах; «всё в топ-5» — доля вопросов, где найдены все нужные абзацы. [Отчёт](docs/acceptance/multihop-retrieval-bench.md).

| # | Программа и режим | Многошаговый | LLM при индексации | LLM при поиске | MuSiQue R@5 | 2Wiki R@5 | HotpotQA R@5 | Всё в топ-5 (MuSiQue / 2Wiki / Hotpot) | Сек/вопрос |
|---|---|:---:|:---:|:---:|---:|---:|---:|---|---:|
| 1 | Обычный векторный поиск BGE-M3 (базовый RAG) | нет | нет | нет | 45.0 | 70.5 | 86.0 | 10 / 38 / 72 % | 0.3 |
| 2 | UKE, лексический | нет | нет | нет | 41.0 | 64.0 | 75.0 | 8 / 28 / 52 % | 0.3 |
| 3 | UKE, гибридный | нет | нет | нет | 45.5 | 70.0 | 84.0 | 14 / 38 / 68 % | 0.6 |
| 4 | UKE, гибридный + реранкер | нет | нет | нет | 60.5 | 71.0 | 95.0 | 26 / 38 / 90 % | 1.3 |
| 5 | HippoRAG 2 (графовый RAG) | да, через граф | да, по каждому абзацу | 1 вызов | 61.3 | не запускался | не запускался | 38 / — / — % | 2.3 |
| 6 | UKE + 1 уточняющий запрос | да, 1 шаг | нет | 1 вызов | 74.3 | 94.5 | 99.0 | 48 / 80 / 98 % | 3–4 |
| 7 | UKE + до 2 уточняющих запросов | да, до 2 шагов | нет | до 2 вызовов | **75.0** | **99.0** | **99.0** | **48 / 98 / 98 %** | 4–7 |

HippoRAG 2 находит следующий шаг обходом графа сущностей и фактов, которые LLM извлекла из каждого абзаца. В поиске UKE графа нет: в многошаговом режиме LLM пишет уточняющий запрос, и UKE ищет ещё раз. HippoRAG 2 запускался только на MuSiQue — готовый граф опубликован только для него. Уточняющий запрос использовал продуктовый промпт на локальной модели вместо платной модели OpenRouter. При 50 вопросах разница меньше ~7 пунктов в пределах погрешности.

**Эксперимент с DiskANN F16.** На 10 000 реальных векторов индекс вернул 479 из 480 ближайших соседей точного поиска F32 по 24 запросам. В отдельной исторической проверке штатный гибридный поиск и вариант с DiskANN собрали полную цепочку источников в 2 из 4 формулировок. Во всех 320 проверках цитат совпали исходные байты. Полноту поиска свидетельств и правильность их интерпретации нужно оценивать отдельно.

## Практическое руководство по пилоту Sinjar

Локальный корпус из восьми markdown-файлов с **числовыми** именами в `UKE_DATA_DIR` (по умолчанию `tmp/`), версионирование по **SHA256 сырых UTF-8 байт**, абзацы с **байтовыми границами** (включая CRLF и арабский текст), устойчивые URI цитат `uke://quote/...`, журнал импорта.

Файл `tmp/Эталон-Синджар.md` **никогда не импортируется** (эталон этапа 0). Исходники, gold и heldout **не коммитятся**.

**Этап 7 (пилот-раннер):** опциональный `--manifest` с числовыми archive_id для масштабируемого MD-only импорта; extract по манифесту или `--all-current`; офлайн `eval-run` для вопросов вне индекса. Результаты пилота на 300 документах приведены выше.

## Стек

- **SurrealDB** `v3.2.4` в Docker, порт **127.0.0.1:28741**, том `uke_surreal_data`, хранилище `rocksdb://` (в v3.2 схема `file://` не поддерживается)
- **Rust CLI `uke`** — HTTP `/sql` и при необходимости `/rpc`, без тяжёлого SDK

## Быстрый старт

```powershell
cd C:\Users\Dell\Documents\UKE
cargo run -- env-init
docker compose up -d
cargo build --release
cargo run -- health
cargo run -- init-schema
cargo run -- import
```

Повторный `import` идемпотентен: при неизменном SHA256 и совпадении с `doc_current` — без записей; повторно используемая версия (A→B→A) только обновляет `doc_current`.

## Проверка ответа перед написанием текста

В корне репозитория задайте `PYTHONPATH=python`, добавьте `uke` в PATH (или задайте `UKE_BIN`) и войдите в Codex CLI через ChatGPT.

```sh
python -m uke_reader check "Какова роль шейха?" --top 10 --database ezidi_book
```

Без `--database` используется база из настроек. Codex читает до 2500 символов каждого из первых 10 результатов стандартного поиска (гибридный поиск, переранжирование 200 кандидатов, контекст документа). В массив `answers` попадают фрагменты с ответом (метка 2), в `on_topic` — упоминания темы без ответа (1). Каждый элемент содержит `quote_uri`, `archive_id` и полный текст фрагмента `text`. Нерелевантные результаты (0) пропускаются.

**Пишите предложение только при наличии подтверждающего фрагмента с меткой 2.** Откройте его по `quote_uri` и сверьте формулировку. Если `answered` равно `false`, среди проверенных фрагментов ответа нет. Измените запрос или увеличьте `--top`.

## Переменные (.env)

| Переменная | Назначение |
|------------|------------|
| `SURREAL_USER` / `SURREAL_PASS` | root для контейнера |
| `UKE_SURREAL_URL` | по умолчанию `http://127.0.0.1:28741` |
| `UKE_SURREAL_NS` | namespace, по умолчанию `uke` |
| `UKE_SURREAL_DB` | БД пилота, по умолчанию `pilot` |
| `UKE_CORPUS_ID` | идентификатор корпуса, по умолчанию `sinjar-pilot-8` |
| `UKE_DATA_DIR` | каталог archive MD (по умолчанию `tmp`); импорт читает только выбранные id, чужие файлы не копирует |
| `UKE_ALIASES_PATH` | путь к TOML алиасов (по умолчанию `./aliases.toml`) |
| `UKE_GAZETTEER_PATH` | путь к TOML gazetteer этапа 4 (по умолчанию `./gazetteer.toml`) |
| `UKE_EMBED_BASE_URL` | OpenAI-compatible embeddings, по умолчанию `http://127.0.0.1:28743/v1` |
| `UKE_EMBED_MODEL` | `bge-m3` |
| `UKE_EMBED_MODEL_SHA256` | fingerprint модели (обязателен для durable ключей) |
| `UKE_EMBED_DIMS` | `1024` |
| `UKE_RERANK_BASE_URL` | Адрес llama-server с `--pooling rank`, по умолчанию `http://127.0.0.1:8889/v1` |
| `UKE_RERANK_MODEL` | По умолчанию `bge-reranker-v2-m3` |
| `UKE_SOURCE_LINKS_PATH` / `UKE_EVENTS_PATH` | curated TOML этапа 5 |

## Allowlist (archive_id)

`100369`, `103204`, `112548`, `120396`, `132742`, `134012`, `62253`, `99593`

По умолчанию `import` / `extract` работают с этими восемью. Перед импортом проверяются наличие и UTF-8; прочие `.md` в каталоге игнорируются.

### Манифест (этап 7)

Файл манифеста — по одному **числовому** `archive_id` на строку (`#` — комментарий). Запрещены path-separators, control-символы и нечисловые id. Preflight атомарный: если не хватает **одного** файла из манифеста — импорт не начинается.

```powershell
# пример манифеста (создайте сами; не коммитьте corpus sources)
# 99593
# 62253
# 100369

$env:UKE_DATA_DIR = "D:\uke-archive"   # каталог с {id}.md
$env:UKE_CORPUS_ID = "sinjar-scale"    # отдельный корпус при расширении
cargo run -- init-schema --database scale
cargo run -- import --manifest .\manifests\scale-ids.txt --database scale
# повторный import — dedup/resume по SHA256 / doc_current
cargo run -- extract --manifest .\manifests\scale-ids.txt --database scale --run-id scale-extract-1
# или все уже импортированные в этом корпусе:
cargo run -- extract --all-current --database scale --run-id scale-extract-1
cargo run -- mentions-build --database scale
cargo run -- index --database scale
```

Долгий extract без присмотра: задайте стабильный `--run-id` и перезапускайте ту же команду — завершённые документы пропускаются. Mentions/index/search опираются на `doc_current` выбранного `UKE_CORPUS_ID`, без жёсткого фильтра «только 8».

### Поиск с финальным чтением через Pi

Из корня репозитория запустите читатель по импортированному корпусу. Задайте тот же UKE_CORPUS_ID, базу и каталог числовых Markdown-файлов, что и при импорте.

```powershell
$env:PYTHONPATH = "python"
$env:UKE_CORPUS_ID = "archive"
python -m uke_reader --uke target/release/uke.exe --data-dir D:/uke-archive --database archive "How many sites were surveyed?"
```

По умолчанию используется Pi `cursor/auto`. Читатель может выполнить до восьми раундов поиска и открыть соседние абзацы. Для английских вопросов с явной формулировкой подсчёта финальное чтение выполняется по собранным материалам: модель определяет единицу счёта, исключает дубли и обозначает узкое толкование, если оно меняет ответ. При раннем завершении поиска это один дополнительный вызов Pi.

### Импорт HTML из Wikipedia

Конвертер сохраняет текст статьи в Markdown. Из навигационных обёрток он извлекает вложенные таблицы с заголовками столбцов и строками данных, добавляя их после основного текста. Полученный числовой файл импортируется обычным манифестом UKE.

```powershell
python -m pip install -r python/uke_wikipedia/requirements.txt
$env:PYTHONPATH = "python"
python -m uke_wikipedia article.html "$env:UKE_DATA_DIR/12345.md" --title "Article title"
```

### Офлайн-оценка (этап 7)

Вопросы и ожидаемые evidence **вне** индекса (отдельный JSON/TOML). Драйвер пишет top-5 (или `limit`) с `quote_uri`, время на вопрос и опциональное покрытие; rates — post-pass по expected-полям, не «pilot acceptance».

```powershell
# questions.json (пример формы; ожидаемые URI/архивы держите вне git)
# {
#   "questions": [
#     { "id": "q1", "query": "...", "mode": "lexical", "limit": 5,
#       "expected": { "archive_ids": ["99593"], "quote_uris": [] } }
#   ]
# }
cargo run -- eval-run --questions .\heldout\questions.json --out .\tmp\eval\report.json
```

## Схема (кратко)

| Таблица | Назначение |
|---------|------------|
| `meta` | версии схемы `uke-stage1-v1` / `uke-stage3-v1` / `uke-stage4-v1` |
| `corpus` | `corpus_id` |
| `archive` | `archive_id` + basename |
| `doc_version` | неизменяемая версия: `version_sha256`, `byte_len`, `raw_utf8` + `raw_b64` (точные байты; чтение предпочитает `raw_b64`) |
| `doc_current` | указатель текущей версии по архиву |
| `paragraph` | фрагменты абзацев: `para_index`, `byte_start`, `byte_end` |
| `import_run` | журнал запусков импорта |
| `quote` | сохранённые URI (`UPSERT`, идемпотентно) |

Формат URI:

```text
uke://quote/{corpus_id}/{archive_id}/{version_sha256}/{byte_start}/{byte_end}
```

Границы цитаты — на границах UTF-8; окно контекста (margin 64) расширяется с привязкой к UTF-8.

## Этап 2 — лексический поиск по абзацам

Поиск только по **текущим** версиям (`doc_current`) восьми архивов; индекс строится в памяти на каждый запрос (без LLM и без изменения схемы БД).

- **BM25-подобный** стабильный top‑k (фиксированные `k1`/`b`, тай-брейк по `archive_id:para_index`).
- Нормализация **арабской** орфографии, **цифр** (٠–٩ / ۰–۹ → латиница), регистра кириллицы/латиницы.
- **Алиасы** тематики (`[[group]]`) и **многотокенные имена** (`[[phrase_group]]`, min 2 токена, сопоставление по границам токенов) — `aliases.toml`, переопределение: `UKE_ALIASES_PATH`. Отдельные отчества/имена не склеиваются с фамилией; короткие формы (например `السوداني`, `نوح`, `مراد`) — только осмысленные однотокенные группы.
- Для скоринга из markdown **игнорируются** URL и разметка изображений/ссылок; жёсткие переносы строк (`␠␠` перед EOL) сворачиваются в пробел.
- В ответе: `archive_id`, фрагмент/абзац, **байтовые границы** и `uke://quote/...` для `quote-open --context "..."`.

```powershell
cargo run -- search --mode lexical --no-rerank "Синджар реконструкция" --limit 5
cargo run -- search --mode lexical --no-rerank "100 منزل" --archive 99593 --lang ar
cargo run -- search --mode lexical --no-rerank "Надия Мурад" --lang ar --json
cargo run -- search --mode lexical --no-rerank "переселенцы" --lang ru --json   # только абзацы с доминирующей кириллицей
cargo run -- quote-open "uke://quote/..." --context "<фрагмент из поля context>"
```

| Параметр | По умолчанию | Назначение |
|----------|--------------|------------|
| `--limit` | `5` | Число абзацев в выдаче |
| `--archive` | все 8 | Фильтр `archive_id` |
| `--lang` | `all` | фильтр языка **источника** по тексту абзаца (`ar`/`ru`/`all`); запрос на русском по-прежнему расширяется алиасами |
| `--json` | off | JSON на stdout |

## Этап 3 — grounded-кандидаты (LangExtract + local LLM)

Источник: **текущие** версии в SurrealDB (`doc_current` → `doc_version`), не диск и не эталон. Оркестрация в Rust CLI; извлечение — Python 3.12 + `langextract` против OpenAI-compatible **llama.cpp** на `http://127.0.0.1:28742/v1`, модель `uke-extract` (сервер поднимает родительский процесс).

Кандидаты сохраняют **точный** арабский текст и UTF-8 **байтовые** границы, URI `uke://quote/...`, speaker/polarity/modality/date при наличии, provenance (`run_id`, model, `prompt_id`/`prompt_sha256`), `status=candidate`. Транзакция на документ; повтор с тем же `--run-id` пропускает уже `completed` пары (run, version). Смещения не изобретаются: нет `char_interval` или несовпадение текста — отбраковка.

```powershell
# один раз: venv (в .gitignore)
py -3.12 -m venv .venv
.\.venv\Scripts\pip.exe install -r python\requirements.txt

cargo run -- init-schema
# сервер LLM уже должен слушать :28742 (управляет parent)
cargo run -- extract                     # все 8 архивов
cargo run -- extract --archive 99593     # один архив
cargo run -- extract --run-id <uuid>     # продолжение после обрыва
cargo run -- candidates-list --json
cargo run -- candidates-read <candidate_id> --json
```

Отдельная БД для проверки (pilot не трогаем):

```powershell
cargo run -- init-schema --database extract_smoke
cargo run -- import --database extract_smoke
cargo run -- extract --database extract_smoke --archive 99593
```

Переменные: `UKE_LLM_BASE_URL`, `UKE_LLM_MODEL`, `UKE_LLM_API_KEY`, опционально `UKE_PYTHON`. Пакет: `python/uke_extract`, пины: `python/requirements.txt` (+ полный freeze в `requirements-lock.txt`). Корпус наружу не отправляется.

| Таблица | Назначение |
|---------|------------|
| `extraction_run` | run + model/prompt provenance |
| `extraction_doc` | статус по (run, archive, version) — resume |
| `statement_candidate` | grounded кандидат + quote_uri |

## Этап 4 — grounded-упоминания и разрешение сущностей

Источник: **текущие** версии в SurrealDB. Автоматические упоминания людей/мест строятся из:

1. `speaker` кандидатов этапа 3 (только точное исходное написание в байтах версии);
2. арабских вариантов `[[phrase_group]]` из `aliases.toml`;
3. настраиваемого `gazetteer.toml` (`UKE_GAZETTEER_PATH`).

Имена сохраняются **как в оригинале** с URI `uke://quote/{corpus}/{archive}/{version}/{byte_start}/{byte_end}`. Одинаковое написание **не** сливает identity автоматически (`entities-resolve` помечает `ambiguous=true` при нескольких сущностях). Кураторские решения (`accepted`, merge/split/assign) сохраняются при повторном `mentions-build` (стабильные `mention_id` / `entity_id`).

```powershell
cargo run -- init-schema
cargo run -- mentions-build
cargo run -- mentions-build --archive 99593 --database entities_smoke
cargo run -- mentions-list --json
cargo run -- mentions-list --kind place --status suggested --limit 20
cargo run -- mentions-read men_<id> --json
cargo run -- mentions-read men_<id1>,men_<id2> --json
cargo run -- mentions-open men_<id>
cargo run -- mentions-add --archive 99593 --byte-start 1448 --byte-end 1494 --kind place --accept
cargo run -- entities-list --json
cargo run -- entities-resolve "سنجار" --json
cargo run -- entities-assign --mention men_<id> --entity ent_gz_sinjar --accept
cargo run -- entities-assign --mention men_<id> --new --accept
cargo run -- entities-merge --from ent_<a> --into ent_<b>
cargo run -- entities-split --mention men_<id> --new
```

| Таблица | Назначение |
|---------|------------|
| `entity` | стабильная identity (`suggested` / `accepted` / `merged`) |
| `entity_mention` | grounded span + surface + `entity_id` + source |
| `entity_decision` | история assign / merge / split |

## Этап 5 — BGE-M3 hybrid search + evidence (события / источники)

Эмбеддинги: локальный OpenAI-compatible endpoint `:28743`, модель `bge-m3`, **1024** dim, fingerprint `UKE_EMBED_MODEL_SHA256`. Ключ записи: `corpus + version + span + model_id + model_sha256` (+ `text_sha256` для resume). Индексация пакетная, только **текущие** версии allowlist (8 архивов; stage 7 — отдельный манифест). Ошибки модели **не маскируются** нулевыми векторами.

По умолчанию поиск использует гибридный режим и повторное ранжирование. Флаг `--no-rerank` отключает повторное ранжирование, а `--rerank` сохранён для совместимости. Для поиска без обеих моделей используйте `--mode lexical --no-rerank`.

При повторном ранжировании UKE добавляет заголовок статьи перед каждым абзацем, кроме нулевого, и отправляет локальной модели запрос и первые 2000 символов полученного текста. Параметр `--rerank-pool N` задаёт исходное число кандидатов (по умолчанию 200). В режимах semantic и hybrid UKE также оценивает индексируемые абзацы десяти статей, заголовки которых ближе всего к запросу по косинусному сходству. Только добавленные таким способом результаты получают поле `"via": "document"` в JSON. Результаты сортируются по убыванию `rerank_score` с сохранением исходного порядка при равных оценках. Если сервис недоступен или вернул некорректный ответ, поиск завершается с ошибкой.

Поиск: `--mode lexical|semantic|hybrid` (по умолчанию `hybrid`). Hybrid — прозрачный RRF (`fusion=rrf`, lex/sem ranks+scores). Фильтр языка: `--lang` / `--language`. Semantic/hybrid читают `embedding_span` **одним** bulk SELECT (без per-doc roundtrip). Цитаты: `quote-open` по `quote_uri` из выдачи.

Evidence: typed `source_link` (`cites` / `reprints` / `derives_from` / `independent_unknown`) и `event_fact` с датой **события** и датой **статьи** как в тексте, статусом `proposed|completed|reported`. `perspectives` не считает reprint/cite независимым свидетелем. Курация: `evidence/*.toml`. **Поставляемые шаблоны пусты намеренно** — не подразумевают предзаполненных событий; строки добавляются только после grounded-курации.

```powershell
# embeddings server уже на :28743
cargo run -- init-schema
cargo run -- index                          # все 8; resume
cargo run -- index --archive 99593 --batch-size 16
cargo run -- search "إعادة النازحين" --mode lexical --no-rerank --limit 5
cargo run -- search "return of displaced to Sinjar" --mode semantic --language ar --json
cargo run -- search "100 منزل" --mode hybrid --json
cargo run -- search "100 منزل" --mode hybrid --rerank --rerank-pool 50 --limit 5 --json
cargo run -- quote-open "uke://quote/..." --context "<context из hit>"
cargo run -- source-links-load
cargo run -- events-load
cargo run -- events-list --json
# после курации: cargo run -- events-open <event_id>
cargo run -- perspectives "housing" --json
```

| Таблица | Назначение |
|---------|------------|
| `embedding_span` | durable vector + span metadata + model fingerprint |
| `embedding_run` | журнал индексации / resume |
| `source_link` | зависимость источников |
| `event_fact` | событие + точные ссылки/даты |

## Этап 6 — MCP stdio + черновик главы / coverage

Реальный MCP **2025-03-26** JSON-RPC сервер на stdio для внешних агентов (Pi/Codex). Запуск **из корня репозитория** (чтобы читались `.env` и `tmp/`):

```powershell
cargo build --release
.\target\release\uke.exe mcp
# или:
$env:PYTHONPATH="python"; py -3.12 -m uke_mcp
```

Пример MCP-конфига агента (cwd = корень UKE):

```json
{
  "mcpServers": {
    "uke": {
      "command": "uke",
      "args": ["mcp"],
      "cwd": "C:/Users/Dell/Documents/UKE"
    }
  }
}
```

Инструменты: `search_corpus`, `open_quote`, `list_claims`, `get_claim_bundle`, `set_claim_status`, `compare_perspectives`, `chapter_upsert_sentence`, `chapter_render`, `coverage_upsert`, `coverage_list`, `mark_source_changed`, `list_review_queue`. Ответы машиночитаемые (`structuredContent` + JSON text). Произвольный SQL/shell от агента **не выполняется**. Внешний «модельный review» **не обещается**.

Черновик: русские предложения с несколькими exact quote/claim refs на вывод; ссылки проверяются по корпусу; render со ссылками; coverage `supported|disputed|unanswered` с justification и distinction (`analyst_interpretation` / `source_conflict` / `evidence_gap`); правка claim status аудируется; при смене источника/статуса помечаются **только** зависимые предложения (`needs_review`), история citation/draft сохраняется. В пилоте — **43** claim с исходным evidence.

```powershell
cargo run -- init-schema
cargo run -- chapter-write --chapter ch1 --title "Силовые линии" --ordinal 0 --text "..." --refs "[{\"kind\":\"claim\",\"id\":\"<candidate_id>\",\"role\":\"supports\"}]" --json
cargo run -- chapter-read ch1 --json
cargo run -- coverage-set --question "..." --status unanswered --justification "..." --distinction evidence_gap --json
cargo run -- claim-status <candidate_id> --status disputed --note "..." --json
cargo run -- mark-source-changed --archive 99593 --json
cargo run -- review-queue --json
```

Подробности: **[docs/MCP.md](./docs/MCP.md)**.

## Команды CLI

```powershell
cargo run -- env-init              # создать .env
cargo run -- health
cargo run -- init-schema           # pilot, идемпотентно (без REMOVE TABLE)
cargo run -- import
cargo run -- import --manifest .\manifests\ids.txt   # этап 7: числовые id из UKE_DATA_DIR
cargo run -- search "..."          # этап 2 / 5 (--mode)
cargo run -- index                 # этап 5 embeddings (doc_current)
cargo run -- extract               # этап 3 (по умолчанию 8)
cargo run -- extract --manifest .\manifests\ids.txt --run-id run-a
cargo run -- extract --all-current --run-id run-a    # все doc_current корпуса
cargo run -- candidates-list
cargo run -- candidates-read <id>
cargo run -- mentions-build          # этап 4 (doc_current, не только 8)
cargo run -- mentions-list --json
cargo run -- entities-resolve "..."
cargo run -- source-links-load       # этап 5 evidence
cargo run -- events-load
cargo run -- perspectives "..."
cargo run -- mcp                     # этап 6 MCP stdio
cargo run -- chapter-write ...       # этап 6 черновик
cargo run -- chapter-read <id>
cargo run -- coverage-set ...
cargo run -- coverage-list
cargo run -- claim-status <id> --status accepted
cargo run -- mark-source-changed --archive 99593
cargo run -- review-queue
cargo run -- eval-run --questions .\heldout\questions.json --out .\tmp\eval\report.json
cargo run -- run-log --limit 30
cargo run -- quote-create --corpus sinjar-pilot-8 --archive 99593 --byte-start 1448 --byte-end 1494 --context "خطة لبناء 100 منزل في سنجار"
cargo run -- quote-open "uke://quote/..."
cargo run -- smoke-test            # БД smoke, не трогает pilot
```

Отдельная БД: `--database smoke` у `init-schema`, `import`, и т.д.

## Проверка SQL (curl / Surrealist)

Подставьте пользователя и пароль из `.env`.

```powershell
$u = "root"
$p = $env:UKE_SURREAL_PASS
$h = @{ Authorization = "Basic " + [Convert]::ToBase64String([Text.Encoding]::ASCII.GetBytes("${u}:${p}")); "Surreal-NS" = "uke"; "Surreal-DB" = "pilot"; Accept = "application/json" }
Invoke-RestMethod -Method Post -Uri "http://127.0.0.1:28741/sql" -Headers $h -Body "SELECT corpus_id FROM corpus;"
```

Примеры запросов в namespace `uke`, database `pilot`:

```sql
-- Корпус и число архивов
SELECT * FROM corpus;
SELECT count() FROM archive GROUP ALL;

-- Текущие версии (SHA256)
SELECT archive_id, version_sha256 FROM doc_current ORDER BY archive_id;

-- Абзацы документа 99593
SELECT para_index, byte_start, byte_end
FROM paragraph
WHERE archive_id = '99593'
ORDER BY para_index;

-- Журнал импорта
SELECT archive_id, status, version_sha256, message, started_at
FROM import_run
ORDER BY started_at DESC
LIMIT 20;

-- Проверка длины версии
SELECT archive_id, version_sha256, byte_len
FROM doc_version
WHERE archive_id = '99593';
```

## Дымовой тест

```powershell
cargo build
cargo build --release
cargo test
cargo run -- smoke-test
```

Поиск при пустом запросе или archive вне `doc_current` с `--json` отдаёт валидный JSON с `"hits": []`. `--lang ru` фильтрует по кириллическим абзацам (не принудительно пустая выдача).

БД `smoke`: схема без сброса данных, импорт, арабская цитата `99593` с margin по умолчанию.

## Проверка импорта на пустой БД (не pilot/smoke)

Отдельная SurrealDB database + при необходимости копия `tmp/` (пилот не трогаем):

```powershell
$env:UKE_DATA_DIR = "tmp"   # или копия каталога для сценария «отредактированный файл»
cargo run -- init-schema --database fresh_877420e4
cargo run -- import --database fresh_877420e4
cargo run -- import --database fresh_877420e4   # второй раз: skipped=8, failed=0
cargo run -- quote-create --database fresh_877420e4 --corpus sinjar-pilot-8 --archive 99593 `
  --byte-start 1448 --byte-end 1494 --context "خطة لبناء 100 منزل في سنجار"
```

Для «отредактированный корпус»: скопировать `tmp` в `tmp_edited`, изменить один `.md`, задать `UKE_DATA_DIR=tmp_edited`, импорт в **новую** БД — ожидается новый `version_sha256` для затронутого архива, старые версии и `quote` в pilot не затрагиваются.

## Примечания

- Исходные файлы в `tmp/` **не изменяются** импортом.
- `init-schema` идемпотентен (`DEFINE … IF NOT EXISTS`); данные пилота и smoke **не удаляются**.
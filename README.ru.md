# UKE — пилот Sinjar (8 статей): этап 1 + этап 2 (поиск)

Локальный корпус из восьми markdown-файлов с **числовыми** именами в `tmp/`, версионирование по **SHA256 сырых UTF-8 байт**, абзацы с **байтовыми границами** (включая CRLF и арабский текст), устойчивые URI цитат `uke://quote/...`, журнал импорта.

Файл `tmp/Эталон-Синджар.md` **никогда не импортируется** (эталон этапа 0).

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

## Переменные (.env)

| Переменная | Назначение |
|------------|------------|
| `SURREAL_USER` / `SURREAL_PASS` | root для контейнера |
| `UKE_SURREAL_URL` | по умолчанию `http://127.0.0.1:28741` |
| `UKE_SURREAL_NS` | namespace, по умолчанию `uke` |
| `UKE_SURREAL_DB` | БД пилота, по умолчанию `pilot` |
| `UKE_CORPUS_ID` | идентификатор корпуса, по умолчанию `sinjar-pilot-8` |
| `UKE_ALIASES_PATH` | путь к TOML алиасов (по умолчанию `./aliases.toml`) |

## Allowlist (archive_id)

`100369`, `103204`, `112548`, `120396`, `132742`, `134012`, `62253`, `99593`

Перед импортом проверяются наличие и UTF-8 всех восьми файлов; прочие `.md` в каталоге игнорируются.

## Схема (кратко)

| Таблица | Назначение |
|---------|------------|
| `meta` | версия схемы `uke-stage1-v1` |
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
cargo run -- search "Синджар реконструкция" --limit 5
cargo run -- search "100 منزل" --archive 99593 --lang ar
cargo run -- search "Надия Мурад" --lang ar --json
cargo run -- search "переселенцы" --lang ru --json   # пустой hits: русских источников нет
cargo run -- quote-open "uke://quote/..." --context "<фрагмент из поля context>"
```

| Параметр | По умолчанию | Назначение |
|----------|--------------|------------|
| `--limit` | `5` | Число абзацев в выдаче |
| `--archive` | все 8 | Фильтр `archive_id` |
| `--lang` | `all` | `ar` / `all` — арабские источники (запрос может быть на русском, алиасы расширяют токены); `ru` — пустая выдача (в пилоте нет русских документов) |
| `--json` | off | JSON на stdout |

## Команды CLI

```powershell
cargo run -- env-init              # создать .env
cargo run -- health
cargo run -- init-schema           # pilot, идемпотентно (без REMOVE TABLE)
cargo run -- import
cargo run -- search "..."          # этап 2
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

Поиск при пустом запросе, несуществующем `--archive` или `--lang ru` с `--json` отдаёт валидный JSON с `"hits": []`.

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
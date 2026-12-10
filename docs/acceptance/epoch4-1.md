# Epoch 4.1 (card #1). Источник, манифест адаптера, провенанс при импорте

Исходный адаптер реализовал Cursor. Исправления после ревью №236 и повторные проверки выполнил Codex. [Протокол независимой приёмки](epoch4-1-codex-review.md) · [План](../superpowers/plans/frames-epoch4.md)

## Объём карточки #1

- JSON-манифест `uke.epoch4.adapter_manifest.v1`: `(corpus_id, external_id) → archive_id`, отдельные SHA upstream-объекта и импортированного Markdown.
- Rust: `adapter_manifest`, провенанс на `archive` и **immutable `doc_version`**, `--adapter-manifest` / `--adapter-backfill-provenance` у `uke import`, `source_provenance` / `original_locator_status` в `open_quote` (по SHA версии из URI).
- Python: `uke_adapter` (продукт) + `bench_paths` (`tmp/` только для материализации, см. AGENTS.md).
- Офлайн+DB верификатор [epoch4_41_verify.py](frozen/epoch4_41_verify.py); машиночитаемый итог [epoch4-41-verify-result.json](frozen/epoch4-41-verify-result.json).

## Продуктовые изменения (diff)

| Область | Файлы |
|--------|--------|
| Манифест / индекс | `src/adapter_manifest.rs` |
| Импорт + провенанс | `src/import_doc.rs`, `src/main.rs` |
| Схема `archive` + `doc_version` | `src/schema.rs` (`uke-stage6-v3`) |
| Открытие цитаты | `src/chapter.rs` |
| Адаптер | `python/uke_adapter/` (`epoch41.py`, `materialize.py`, `bench_paths.py`) |
| Frozen пилот | `docs/acceptance/frozen/epoch4-41-pilot-manifest.json` |
| Приёмка | `epoch4-1.md`, `epoch4_41_verify.py`, `epoch4-41-verify-result.json` |

## Команды (воспроизведение)

```powershell
cargo build --offline --release
$env:PYTHONPATH = 'python'
$env:UKE_EPOCH41_VERIFY_DB = '1'
python docs/acceptance/frozen/epoch4_41_verify.py
cargo test --offline
python -m unittest python.tests.test_epoch41_adapter
```

Миграция провенанса на уже импортированный стенд (`epoch41_ec63632d`, тот же `.env`):

```text
uke init-schema --database epoch41_ec63632d
uke import --database epoch41_ec63632d --manifest tmp/epoch4-41-ids.txt --adapter-manifest docs/acceptance/frozen/epoch4-41-pilot-manifest.json
uke import --database epoch41_ec63632d --adapter-backfill-provenance --adapter-manifest docs/acceptance/frozen/epoch4-41-pilot-manifest.json
```

Последний прогон импорта на стенде: `imported=5 skipped=25` (новые history opinions + обновлённые SHA), затем `backfill skipped=30`.

## Результат верификатора

См. [epoch4-41-verify-result.json](frozen/epoch4-41-verify-result.json) (`acceptance_ok: true`):

- 30 документов, 10/10/10 профилей, 30 уникальных `external_id`, 10 независимых `source_record` в history (5 founding + 5 `opinions/*.json`, без excerpt-дублей).
- 31/31 контрольных цитат офлайн и в Surreal (`db_open_quote_ok`).
- Повторный import: `skipped=30`; `external_id` стабилен между прогонами.
- HTML-локаторы: `derivative`; reopenable TXT/JSON: `available`.
- В изолированном корпусе открыты ячейки двух оригиналов (5 и 10 mg). После повтора зависимое предложение получило статус `needs_review`. Три конфликтующих манифеста отклонены. Из восьми конкурентных привязок сохранена одна. Проверки обеих версий и старых ссылок записаны в `db_isolated_fixture`.
- Cross-corpus URI отклоняется; `quote-open --json` для провенанса.

SHA-256 frozen-манифеста: `3963a3b7bb4b94185063ce48c9dcff483c23ba30e404ec38779fa2c4a2926700`.

## Фактическая приёмка карточки #1

| Критерий плана 4.1 | Статус |
|--------------------|--------|
| 30/30 источников (external_id + archive_id, 10 уникальных history upstream) | **Да** |
| Контрольные цитаты дословно (Unicode, law contract/1, medicine unit pin) | **Да** (31/31) |
| Провенанс привязан к `doc_version`, читается по SHA из quote URI | **Да** |
| Повторный import без дублей; стабильный `external_id` | **Да** |
| Производный HTML не считается `available` оригиналом | **Да** (`derivative`) |
| Legacy import без `--adapter-manifest` не трогает provenance SQL | **Да** (пустой suffix) |
| 100% переходов к PDF/HTML upstream | **Нет** (ограничения пилота) |
| Платные вызовы / второй стенд | **Не использовались** |

## Ограничения (явные)

1. **History opinions:** конкатенация `casebody.opinions[].text` — инженерный пилот импорта, не полная реконструкция CourtListener HTML/PDF.
2. **`history/lincoln3.txt` (`941000005`):** префикс 120 000 байт Markdown; `source_object_sha256` от полного upstream в zip.
3. **HTML → текст:** derivative-only локатор; статус `derivative`, не `available`.
4. Карточка **#1** не закрывает 4.2–4.4.
5. Bench-only данные: `tmp/epoch4-41-data`, `tmp/epoch4-41-ids.txt` (не в git).

## Блокеры Codex review (7 дек) — исправления в сессии №229

См. handoff [epoch4-1-cursor-handoff-229.md](epoch4-1-cursor-handoff-229.md): immutable `doc_version` provenance, `archive_external_unique`, NoOp `mark_source_changed`, изолированный verifier (`epoch41_ec63632d_iso_*`, без записи в рабочий `epoch41_ec63632d`).

## Для независимого Codex

1. `git diff` по таблице, `cargo test`, `python docs/acceptance/frozen/epoch4_41_verify.py` с `UKE_EPOCH41_VERIFY_DB=1`.
2. Сверить `imported_markdown_sha256` с байтами `tmp/epoch4-41-data/{archive_id}.md`.
3. `uke quote-open --json` на law `contract/1` — `source_provenance.external_id` и `imported_markdown_sha256` совпадают с манифестом и версией в URI.
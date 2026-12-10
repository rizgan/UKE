# Epoch 4.1 card #1 — возврат сессии Cursor №229 (блокеры Codex review)

**Исполнитель:** Cursor CTO (та же сессия-владелец, без второго стенда). **Не закрывает этап 4.1** и **не переходит к 4.2**. Для независимой приёмки координатору (сессия №225).

## Закрытые блокеры (`docs/acceptance/epoch4-1-codex-review.md`)

| # | Суть | Исправление |
|---|------|-------------|
| 1 | Повторный import/backfill перезаписывал `doc_version` provenance; `(corpus, external_id)` не уникален | Иммутабельный sealed provenance на `doc_version`; проверка привязки archive↔external_id; `archive_external_unique`; отклонение конфликтного манифеста |
| 2 | NoOp после коммита версии без пометки `chapter_sentence` | `mark_source_changed` на пути `ImportPlan::NoOp` + изолированный сценарий с `chapter-write` и повторным import |
| 3 | Верификатор без upstream-ячеек и без fail-closed DB | `uke_adapter/upstream.py`; изолированные fixtures `epoch41_ec63632d_iso_*` (не трогают `epoch41_ec63632d` и `tmp/epoch4-41-data` пилота); `acceptance_ok` требует DB при `UKE_EPOCH41_VERIFY_DB=1` |

## Изменённые файлы

- `src/import_doc.rs` — binding, immutable provenance, NoOp recovery mark
- `src/schema.rs` — `archive_external_unique`
- `python/uke_adapter/upstream.py` — сверка control quote с upstream primary zip
- `docs/acceptance/frozen/epoch4_41_verify.py` — изолированные DB/fixtures, conflict manifest, fail-closed
- `docs/acceptance/epoch4-1-cursor-handoff-229.md` — этот handoff

## Команды воспроизведения (без записи в `epoch41_ec63632d`)

```text
cargo build --release
cargo test --offline adapter_manifest
cargo test --offline import_doc::tests
set PYTHONPATH=python
python -m unittest python.tests.test_epoch41_adapter
set UKE_EPOCH41_VERIFY_DB=1
set UKE_DATA_DIR=tmp/epoch4-41-data
set UKE_CORPUS_ID=epoch4-pilot-41
python docs/acceptance/frozen/epoch4_41_verify.py
```

Опционально: `set UKE_EPOCH41_DB=epoch41_ec63632d` — полный import-пилот идёт в отдельную БД `epoch41_ec63632d_iso_<pid>`, рабочая БД стенда не перезаписывается verifier’ом.

## Ограничения

- Платные вызовы и публикации не выполнялись.
- Рабочий пилот `epoch41_ec63632d` и файлы `tmp/epoch4-41-data/*.md` verifier не модифицирует (изолированная копия в temp).
- Карточка остаётся в **pending_review** до решения Codex.

## Evidence (прогон 7 дек 2025, локально)

- `acceptance_ok: true` — `docs/acceptance/frozen/epoch4-41-verify-result.json`
- `cargo test --offline adapter_manifest` 3/3; `import_doc::tests` 9/9
- `python -m unittest python.tests.test_epoch41_adapter` 3/3
- Release `uke.exe` SHA-256: `f0578662b15ece0c85eaa10dcebd17536469cff4e5ee935ef687642fb7566a52`
- Изолированная БД: `epoch41_ec63632d_iso_<pid>`; conflict binding: `epoch41_ec63632d_iso_<pid>_bind_<pid>`
- Старый URI medicine `941000026` (sha `72d19cc1…`) открывается с provenance; ячейка upstream `cf0710a2…`
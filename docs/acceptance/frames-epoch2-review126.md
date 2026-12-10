# Epoch 2 / runner — закрытие независимого ревью №126

**Дата:** 2026-12-06  
**Основание:** вердикт Cursor №125 (обязательные исправления) по рабочей копии поверх `ce2533a`.

## Изменения продукта (`python/uke_reader`)

| Блокер | Исправление |
|--------|-------------|
| Нулевой error-placeholder → платный retry | После `Popen` **`retryable` всегда false**; повтор CLI только при **`launch_failed`**. Unknown/absent/zero usage → `accounting_complete=false`, без retry. Изолированный cwd `.pi/settings.json` с `retry.enabled=false` + `retry.provider.maxRetries=0` и `--approve`; stream `willRetry`/`auto_retry_*` → reject. |
| Одна квитанция на несколько turns / error JSON | **`runtime_events.scan_runtime_events_file`**: >1 assistant `message_end` → ambiguous; unfinished `message_start`; error/aborted `stopReason` → decision rejected even with valid JSON; truncated journal → `truncated_journal`. Matching raw+assistant components count once. Исторический **`frames_offline._scan_events_file`** без изменений. |
| Слабая валидация квитанции | Строгий raw: envelope + `version` exact int `1` (bool True rejected); components int; start required earlier with matching `turnId`+`sessionId`+`anchorId`; start/assistant provider+model vs requested when present. Orphan/foreign/extra starts rejected. |
| CLI теряет терминальное состояние | Post-spawn failures → `accounting_complete=false` even with partial receipt; stdout artifact write failures block success; journal scanned once and reused for finalize. |

## Compaction / метрика / freeze

- **`__uke_dup_ref__`**: только для **string** passages; ссылка на первое вхождение (doc, para, text). Non-string structured content не компактится; reserved marker dict → `ValueError`.
- **Пин SHA256** `docs/acceptance/frozen/epoch1-uke_reader-init.bin` касается только **восстановленного** SYSTEM для replay; live compaction не заморожен.
- **Метрика Epoch 2 (primary):** `count_stdin_input_tokens` = stdin body only (`cl100k_base`). Diagnostic: labeled external SYSTEM + stdin sum (**не** primary gate, без claim эквивалентности Pi `inputTokens`).
- **Обратимость:** `verify_history_compaction_reversible` на каждом измеряемом промпте с `input.txt` (329).
- **Freeze:** Epoch 2 вызывает **`verify_sample_set`** Epoch 1 (100 ответов, SHA + `comparison.after`). `post_compaction_llm_quality_verified=false`.

## Измерения (регенерация `docs/acceptance/frames-epoch2-replay.json`)

| Cohort | Metric | Baseline → compact | Reduction |
|--------|--------|-------------------:|----------:|
| Paired 86 / 276 prompts | **primary stdin** | 3,653,950 → 2,346,881 | **35.77%** |
| Paired 86 / 276 prompts | diagnostic SYSTEM+stdin | 3,716,326 → 2,409,257 | 35.17% |
| Full 329 prompts | primary stdin | 4,611,368 → 2,916,557 | 36.75% |
| Full 329 prompts | diagnostic SYSTEM+stdin | 4,685,722 → 2,990,911 | 36.17% |

Epoch 1 preserved: scores 90/92; baseline 15/344 missing positive usage; lower bound 12,120,056.

## Верификация (без live-моделей)

```bash
set PYTHONPATH=python
python -m unittest python.tests.test_runtime_events python.tests.test_uke_reader_metering python.tests.test_history_compact python.tests.test_frames_offline python.tests.test_frames_epoch2
python -m uke_reader.frames_offline --tmp tmp
python -m uke_reader.frames_epoch2 --tmp tmp --json docs/acceptance/frames-epoch2-replay.json
```

Исторические артефакты в `tmp/` не изменялись. Report JSON regenerated with stdin-primary labeling.

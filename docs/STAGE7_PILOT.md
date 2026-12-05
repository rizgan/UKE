# Этап 7 — pilot runner / интеграция

Для воспроизведения пилота нужны исходные MD, манифест с выбранными идентификаторами и отдельный набор контрольных вопросов. Результаты замеров и условия проверки приведены в [отчёте по этапу 7](acceptance/stage7.md).

## Import с манифестом

```powershell
$env:UKE_DATA_DIR = "D:\uke-archive"
$env:UKE_CORPUS_ID = "sinjar-scale"
cargo run -- import --manifest .\manifests\scale-ids.txt --database scale
```

- По умолчанию без `--manifest` — прежние **8** allowlist id.
- Манифест: только ASCII-цифры; path separators / control / прочие id → отказ **до** любых записей.
- Один отсутствующий `{id}.md` валит весь preflight.
- Несвязанные файлы в `UKE_DATA_DIR` не копируются и не импортируются.
- Повторный импорт: dedup/resume по SHA256 и `doc_current` (уже импортированные корпуса поддерживаются).

## Extract

```powershell
cargo run -- extract --manifest .\manifests\scale-ids.txt --run-id scale-1 --database scale
cargo run -- extract --all-current --run-id scale-1 --database scale
```

`--archive`, `--manifest` и `--all-current` взаимоисключимы. Без флагов — восемь allowlist. Долгий прогон: тот же `--run-id` для resume.

## Eval

```powershell
cargo run -- eval-run --questions .\heldout\questions.json --out .\tmp\eval\report.json --database scale
```

Отчёт revisitable: top-K hits с `quote_uri`, `elapsed_ms`, опциональное coverage по `expected.*` (post-pass, без вызова ranker).

# Этап 7 — pilot runner / интеграция

Для воспроизведения пилота нужны исходные MD, манифест с выбранными идентификаторами и отдельный набор контрольных вопросов. Результаты замеров и условия проверки приведены в [отчёте по этапу 7](acceptance/stage7.md).

## Локальные модели для повторного прогона

В пилоте использовались два процесса llama.cpp. Запустите каждый в своём терминале PowerShell. Укажите полные пути к установленному `llama-server.exe`, GGUF модели Qwen и GGUF модели BGE-M3 в переменных окружения `LLAMA_SERVER_EXE`, `UKE_CLAIMS_GGUF` и `UKE_BGE_GGUF`.

```powershell
& $env:LLAMA_SERVER_EXE -m $env:UKE_CLAIMS_GGUF --alias uke-extract --host 127.0.0.1 --port 28742 -c 8192 -np 1 --reasoning off --no-warmup
```

```powershell
& $env:LLAMA_SERVER_EXE -m $env:UKE_BGE_GGUF --alias bge-m3 --host 127.0.0.1 --port 28743 --embedding --pooling cls -ngl 0 -t 8 -np 2 -c 8192 -b 4096 -ub 4096 --no-warmup
```

Для другой модели эмбеддингов задайте её идентификатор и SHA-256 в конфигурации UKE и постройте новый индекс. Проверка доступности SurrealDB выполняется через `uke health`, модельных серверов — запросом к `/health` на соответствующем порту.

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

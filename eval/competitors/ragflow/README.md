# UKE vs RAGFlow on the book eval (2026-12-25)

Same corpus (all 25 617 articles of `ezidi-archive`), same models for both: BGE-M3 embeddings
(llama.cpp `:8888`) and bge-reranker-v2-m3 (`:8889`). RAGFlow v1.1.0 in Docker with its default
dataset settings (General chunking, default retrieval weights and similarity threshold), set up and
loaded by `rf_setup.py` and `rf_ingest.py` (142 057 chunks). `rf_eval.py run` asks the retrieval API
the same questions, `judge` labels RAGFlow chunks with the same judge and prompt as UKE paragraphs
(`judgments-ragflow.jsonl` of each set), `score` prints `results-2026-12-25.txt`.

Chunks and paragraphs differ, so only unit-free measures are compared: S@5, P@5, DCG@10 against
ten answering passages, and src@10 (the question's source span is in a first-10 hit).

| set | system | S@5 | DCG@10n | P@5 | src@10 |
|---|---|---|---|---|---|
| book (55) | UKE default (hybrid + rerank 200 + document context) | **0.964** | **0.792** | **0.775** | – |
| | UKE hybrid without reranker | 0.873 | 0.560 | 0.473 | – |
| | RAGFlow default | 0.673 | 0.428 | 0.367 | – |
| | RAGFlow + same reranker | 0.709 | 0.549 | 0.527 | – |
| independent (60) | UKE default | **0.900** | **0.585** | **0.450** | **0.833** |
| | UKE hybrid without reranker | 0.633 | 0.342 | 0.240 | 0.367 |
| | RAGFlow default | 0.383 | 0.202 | 0.127 | 0.367 |
| | RAGFlow + same reranker | 0.483 | 0.260 | 0.190 | 0.400 |

Limits: RAGFlow was run with its defaults (a tuned threshold, chunk size or cross-language
option might do better); its larger chunks should help S@5, not hurt it. Questions of the
`book` set were written by the author of UKE's search; the `independent` set was not.

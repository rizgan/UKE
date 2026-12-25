# Book retrieval eval (roadmap stage A, seed)

- `questions.jsonl` — 60 questions along the book plan (`Содержание_книги.md`): 39 Arabic, 21 Russian;
  facts, «who», summaries, and 5 probes that the corpus should not answer. `arabic` is the Arabic
  version of a Russian question, used only for pooling.
- `judgments.jsonl` — one label per (question, paragraph): 2 states the answer, 1 on topic only,
  0 unrelated. Judge: `claude-sonnet-5-6` through the `claude` CLI, passage text only.
- `results/` — rankings of the systems measured on 2026-12-25 and their scores.

Corpus: database `ezidi_book`, corpus `ezidi-archive` (bahzani.net, 25 617 articles, 385 028
paragraphs). Run everything with `scripts/book_eval.py` (see its docstring).

Limits, honestly:
- Pooled judgments: a paragraph no evaluated system returned is counted as not relevant.
  Every run adds its first 20 hits to the pool and is judged before scoring
  (`unjudged@10` = 0 for all rows).
- One LLM judge, no human check yet; a sample of labels should be checked by a person.
- `results/2026-12-25.txt`: measured while semantic search covered about 305 000 of 385 000
  paragraphs. `results/2026-12-25-full-index.txt` (`full-*` rankings): the complete index,
  379 546 vectors; scores of all rows there use the final 7 723 judgments.
- Questions were written by the same assistant that built the systems; a held-out set written
  by someone else is still needed before claims against other systems.

# Independent book eval

Questions written by another vendor's model (Codex, GPT) that never saw the search systems or
their results: `WRITER_TASK.md` is its exact task. It worked only on the book plan and on 160
articles drawn at random from the corpus (seed 20261225).

- `p01`–`p30`: questions from the book plan, written without the corpus.
- `a01`–`a30`: one question per chosen article, paraphrased; `answer_quote` is the exact span
  that answers it. Its paragraph is labelled 2 by `judge: source-of-question`, so `src@10`
  (source paragraph among the first 10 hits) does not depend on pooling.
- Other labels: pooled and judged like `eval/book/` (claude-sonnet-5-6).

Scores: `results/2026-12-25.txt`. Run with `BOOK_EVAL_SET=eval/book_independent python scripts/book_eval.py ...`.

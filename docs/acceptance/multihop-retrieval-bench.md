# UKE vs HippoRAG 2 on multi-hop retrieval (2026-12-26)

Local experiment, retrieval only (no answer grading). Not an epoch acceptance.

## Setup

- Data: HippoRAG 2 reproduce sets ([osunlp/HippoRAG_2](https://huggingface.co/datasets/osunlp/HippoRAG_2)) —
  MuSiQue, 2WikiMultiHopQA, HotpotQA; first 50 questions of each, full corpora (11 656 / 6 119 / 9 811 passages).
- Each passage imported as one UKE paragraph `title\ntext` (the form HippoRAG 2 indexes). Gold passages matched
  by exact (title, text), 132 / 124 / 100 gold passages, none ambiguous.
- Same models for every system: BGE-M3 FP16 embeddings, bge-reranker-v2-m3, local Qwen3.8-27B IQ3_S where an
  LLM is used at query time (llama.cpp). No paid calls.
- Metric as in HippoRAG 2: Recall@5 = share of gold passages among the first 5 distinct passages, averaged;
  "all in top 5" = share of questions with every gold passage in the first 5.
- HippoRAG 2: upstream fork in `tmp/hippo/upstream` (`d5c8329`), graph from the published Llama-3.3-70B OpenIE
  for MuSiQue, query-time fact filter on the local Qwen (50 calls, all valid). Its own dense retrieval gave
  exactly UKE's dense score (45.0), confirming identical embeddings. OpenIE for 2Wiki/HotpotQA is not published;
  building it locally takes many hours per corpus, so HippoRAG 2 ran on MuSiQue only.
- UKE follow-up: the product prompt `uke_reader.followup.PROMPT` on the local LLM (the product calls paid
  OpenRouter `gpt-oss-120b`); each follow-up query searched with hybrid + rerank; lists merged round-robin.

## Results

| # | System and mode | Multi-hop | LLM at indexing | LLM at query | MuSiQue R@5 | 2Wiki R@5 | HotpotQA R@5 | All in top 5 (MuSiQue / 2Wiki / HotpotQA) | s/question |
|---|---|:---:|:---:|:---:|---:|---:|---:|---|---:|
| 1 | Plain vector search, BGE-M3 (baseline RAG) | no | no | no | 45.0 | 70.5 | 86.0 | 10 / 38 / 72 % | 0.3 |
| 2 | UKE lexical | no | no | no | 41.0 | 64.0 | 75.0 | 8 / 28 / 52 % | 0.3 |
| 3 | UKE hybrid | no | no | no | 45.5 | 70.0 | 84.0 | 14 / 38 / 68 % | 0.6 |
| 4 | UKE hybrid + reranker | no | no | no | 60.5 | 71.0 | 95.0 | 26 / 38 / 90 % | 1.3 |
| 5 | HippoRAG 2 (graph RAG) | yes, graph | yes, every passage | 1 call | 61.3 | not run | not run | 38 / – / – % | 2.3 |
| 6 | UKE + 1 follow-up query | yes, 1 step | no | 1 call | 74.3 | 94.5 | 99.0 | 48 / 80 / 98 % | 3–4 |
| 7 | UKE + up to 2 follow-up queries | yes, ≤2 steps | no | ≤2 calls | **75.0** | **99.0** | **99.0** | **48 / 98 / 98 %** | 4–7 |

MuSiQue R@2: row 4 — 45.0, row 5 — 45.7, rows 6–7 — 57.2. R@5 by hops on MuSiQue, row 4: 2-hop 66.7,
3-hop 64.3, 4-hop 36.1.

The HippoRAG 2 paper (1000 questions, NV-Embed-v2 7B + Llama-3.3-70B) reports R@5 of about 75 / 90 / 96 on
these sets; different sample and models, shown for orientation only.

Product path (`uke search --follow-ups 2`, same questions, hybrid + rerank 100): with the 2B local model
MARTHA-2B Q4 (the 27B model did not fit beside another GPU job) R@5 64.5, R@2 44.7, all in top 5 32 % —
the generator model, not the mechanism, sets the gain.

## On the book corpus (2026-12-26)

`uke search --follow-ups 2` with the cloud generator (OpenRouter gpt-oss-120b) on the book evaluation sets,
new hits judged before scoring, paired tests (`scripts/book_eval.py compare`):

| Set | Metric | No follow-ups | 2 follow-ups | Paired test |
|---|---|---:|---:|---|
| `eval/book` (55 answerable) | S@5 | 52/55 | 53/55 | p = 1.0 |
| | R@20 / nDCG@10 / P@5 | 0.645 / 0.795 / 0.753 | 0.583 / 0.729 / 0.684 | R@50 better on 13, worse on 20, p = 0.30 |
| `eval/book_independent` (60 answerable) | S@5 | 54/60 | 56/60 | p = 0.63 |
| | src@10 | 25/30 | 27/30 | p = 0.50 |
| | R@20 / nDCG@10 / P@5 | 0.711 / 0.752 / 0.450 | 0.693 / 0.709 / 0.407 | R@50 better on 16, worse on 17, p = 1.0 |

No significant gain; ranking quality drops because supplemental hits displace direct answers. Book
questions are mostly single-hop (the first search already finds an answer for 90–95 %), unlike MuSiQue
chains. Follow-ups stay opt-in for chain questions; the default search is unchanged.
Raw scores: `eval/*/results/2026-12-26-follow-ups.txt`; rankings `fu0-*.json`, `fu2-*.json`.

**Answer check with a cheap cloud model.** The product answer check (`python -m uke_reader check`, Codex)
was right on 60/60 answerable and 40/40 unanswerable independent questions. The same check on OpenRouter
gpt-oss-120b was worse in every variant: 51/60 and 39/40 (reasoning low, ten passages per request), 52/60
and 40/40 (medium), 49/60 and 38/40 (medium, one passage per request, prompt tuned on `eval/book`). With
ten long Arabic passages per request it gave all of them the same label. Not adopted; code and labels
kept locally in `tmp/answer_check_gptoss/`.

## Limits

- 50 questions per set: about ±6–7 points.
- Retrieval recall only, not answer accuracy.
- The LLM knows Wikipedia; follow-up queries and the HippoRAG filter may draw on parametric knowledge.
- Bench scripts and rankings are local (`tmp/musique_bench/`, gitignored): `prepare_t.py`, `load.sh`,
  `evaluate.py`, `hippo_run.py`, `followup_eval.py`, `RESULTS.md`.

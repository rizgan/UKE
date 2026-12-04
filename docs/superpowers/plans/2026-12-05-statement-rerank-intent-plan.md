# Statement Rerank Intent Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Make statement-aware ranking robust against unbounded BM25 by using scale-independent intent evidence, while conservatively fixing Arabic `أن` misclassification and preserving non-person search behavior.

**Architecture:** Keep BM25 candidate generation and diversification intact, but replace fixed additive statement boosts with a query-intent evidence slate that compares candidates lexicographically before falling back to BM25. Evidence must distinguish subject-speaker + matching content from subject-only and mention-only matches, preserve room for non-speaker facets in compound queries, and avoid rewarding unidentified people. Arabic content cue classification remains token-based but becomes more conservative so the normal complementizer `أن` does not trigger conditional intent by itself.

**Tech Stack:** Rust, `cargo test`, `cargo build --release`

**Spec:** user request in current session

## Global Constraints

- Do not read `tmp`, gold data, existing reports, or pilot DB content.
- Do not tailor heuristics to actual evaluation questions, corpus contents, or specific documents.
- Preserve current non-person search behavior and alias configuration.
- Do not boost unidentified people.

## Review Focus

- High-BM25 mention-only filler must not outrank a weaker genuine attributed answer when the query names a speaker and asks for a reason.
- Same-speaker paragraphs that do not answer the requested intent must rank below the same speaker with matching intent.
- Compound questions with speaker plus independent place/topic facets must still reserve relevance for the non-speaker facet.
- Bare Arabic `أن` must not classify as `condition` without a stronger conditional cue.
- Person-free queries must continue to rank by existing lexical behavior.

---

### Task 1: Lock the regression with failing tests

**Files:**
- Modify: `C:\Users\Dell\Documents\UKE\src\statement_retrieval.rs`

**Interfaces:**
- Consumes: `parse_query_intent(query: &str, aliases: &AliasIndex) -> QueryIntent`, `rerank_statement_candidates(candidates: &[StatementSignals], query: &QueryIntent) -> Vec<String>`
- Produces: failing regression coverage for intent-aware reranking and conservative Arabic `condition` detection

- [ ] **Step 1: Write the failing tests**

Add a synthetic end-to-end rerank test with:
- one mention-only candidate having very high `base_score`
- two genuine attributed candidates for the queried speaker, only one carrying the requested intent
- an assertion that the top hit is the genuine relevant answer, with mention-only filler below both genuine speaker answers

Add an Arabic cue test asserting that text containing normal complementizer `أن` without a true conditional cue does not receive the `condition` label.

- [ ] **Step 2: Run test to verify it fails**

Run: `cd C:\Users\Dell\Documents\UKE; cargo test statement_retrieval -- --nocapture`
Expected: FAIL in the new rerank regression and/or Arabic `condition` test under current additive boost behavior.

### Task 2: Replace additive statement boosts with evidence-tier ordering

**Files:**
- Modify: `C:\Users\Dell\Documents\UKE\src\statement_retrieval.rs`
- Modify: `C:\Users\Dell\Documents\UKE\src\search.rs`

**Interfaces:**
- Consumes: `StatementAnalysis`, `QueryIntent`, candidate BM25/base scores
- Produces: stable statement-intent comparison helpers that separate subject+content, subject-only, and mention-only evidence without depending on BM25 magnitude

- [ ] **Step 1: Implement evidence-tier comparison in `src/statement_retrieval.rs`**

Add helper(s) that derive query-aligned evidence from `StatementAnalysis` and `QueryIntent`, including:
- identified subject-speaker match
- matching requested content labels
- mention-only person overlap
- allowance for independent non-speaker lexical evidence to break ties only after stronger speaker-intent evidence

Update `rerank_statement_candidates(...)` to order by this evidence tuple first, then by `base_score`, then stable index.

- [ ] **Step 2: Thread the same ordering into search ranking**

Replace direct `score + statement.retrieval_boost(...)` ordering in `src/search.rs` with the same evidence-tier result encoded into ranking fields that remain compatible with diversification and relevance floor logic.

- [ ] **Step 3: Run targeted tests**

Run: `cd C:\Users\Dell\Documents\UKE; cargo test statement_retrieval`
Expected: PASS for statement retrieval tests, including the new synthetic regression.

### Task 3: Make Arabic conditional cue detection conservative

**Files:**
- Modify: `C:\Users\Dell\Documents\UKE\src\statement_retrieval.rs`

**Interfaces:**
- Consumes: tokenized query/statement text
- Produces: `classify_content_labels(tokens: &[String]) -> Vec<String>` with stricter `condition` labeling

- [ ] **Step 1: Narrow `condition` cue matching**

Remove or special-case the normalized Arabic complementizer cue so `أن` alone does not trigger `condition`; keep stronger conditional markers such as `إذا` and `لو`.

- [ ] **Step 2: Run targeted tests**

Run: `cd C:\Users\Dell\Documents\UKE; cargo test statement_retrieval::tests::`
Expected: PASS with the new conservative `condition` behavior.

### Task 4: Document and verify the shipped behavior

**Files:**
- Modify: `C:\Users\Dell\Documents\UKE\docs\LEXICAL_RETRIEVAL.md`
- Modify: `C:\Users\Dell\Documents\UKE\README.md`

**Interfaces:**
- Consumes: implemented behavior from Tasks 2-3
- Produces: updated ranking/design docs and verification evidence

- [ ] **Step 1: Update docs**

Describe statement-aware reranking as scale-independent evidence tiers / lexicographic slate selection instead of fixed additive boosts, and note the conservative Arabic conditional cue policy.

- [ ] **Step 2: Run full verification**

Run: `cd C:\Users\Dell\Documents\UKE; cargo test`
Expected: PASS

Run: `cd C:\Users\Dell\Documents\UKE; cargo build --release`
Expected: PASS

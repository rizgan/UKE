# Arabic Attribution And Demand Retrieval Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Fix Arabic speaker attribution and demand-oriented retrieval so perspective frames, inherited omitted-subject continuation, grounded compound surnames, and query intent families behave conservatively and auditably without changing stored paragraph URIs.

**Architecture:** Keep the existing statement-analysis pipeline centralized in `src/statement_retrieval.rs`, extending it with explicit attribution basis metadata, multi-token perspective-frame handling, and conservative contextual inheritance rules. Keep search/ranking integration light in `src/search.rs`: reuse richer statement signals to expose audit fields and rank obligation/request style queries by generic intent families rather than raw speaker-token repetition.

**Tech Stack:** Rust, `cargo test`, `cargo build --release`

**Spec:** user request in current session

## Global Constraints

- Do not read `tmp`, pilot DB, evaluation files, or reports.
- Do not edit `aliases.toml`.
- Do not add case-specific names, IDs, ranks, or benchmark tuning.
- Preserve non-speaker behavior and original paragraph URIs.
- Use only invented tests that cover general behavior, including negative switches and boundary cases.

## Review Focus

- Perspective frames such as `بالنسبة إلى` / `بالنسبة لـ` / `وفقاً لـ` / `بحسب` / `من وجهة نظر` must attribute only real grounded speakers with a proposition, not ordinary objects, topics, places, times, or addressees.
- Coordinated journalistic demand/reporting predicates must inherit a speaker only from an immediately preceding confidently attributed statement in the same article, and only when the continuation morphology genuinely omits the subject.
- Context inheritance must stop on explicit subject resets, unknown/ambiguous targets, addressee readings, and supported gender mismatches instead of leaking across unrelated material.
- Joined/split compound surnames must resolve only when grounded by actual phrase aliases or equivalent local forms already present in the alias index.
- Demand/obligation/recommendation queries must rank genuine attributed answers over name-heavy filler using general intent families rather than speaker-token repetition alone.

---

### Task 1: Lock attribution and demand regressions with failing tests

**Files:**
- Modify: `C:\Users\Dell\Documents\UKE\src\statement_retrieval.rs`

**Interfaces:**
- Consumes: `analyze_statement(...)`, `analyze_statement_with_context(...)`, `parse_query_intent(...)`, `rerank_statement_candidates(...)`
- Produces: failing regression coverage for perspective frames, grounded surname continuation, omitted-subject inheritance, and demand-intent ranking

- [ ] **Step 1: Write the failing tests**

Add invented tests that assert:
- perspective frames attribute `بالنسبة إلى NAME` and `بالنسبة لـNAME` style speakers only when the phrase introduces a proposition
- ordinary objects of `إلى` / `عن` and addressee/topic readings do not become speakers
- coordinated continuation predicates like demands/calls/stressed necessity inherit only from an immediately preceding explicit attribution in the same article, while resets and ambiguous/new subjects do not
- grounded joined/split compound surname continuations resolve, but ungrounded variants do not
- demand-oriented reranking prefers genuine attributed obligation/request answers over mention-only or off-intent candidates

- [ ] **Step 2: Run test to verify it fails**

Run: `cd C:\Users\Dell\Documents\UKE; cargo test statement_retrieval -- --nocapture`
Expected: FAIL in one or more new attribution/reranking regressions before implementation.

### Task 2: Extend statement analysis for explicit vs inherited attribution

**Files:**
- Modify: `C:\Users\Dell\Documents\UKE\src\statement_retrieval.rs`

**Interfaces:**
- Consumes: tokenized text, phrase matches, alias-backed article context
- Produces: `StatementAnalysis` / attribution metadata that distinguishes explicit and inherited speaker basis for audit and ranking

- [ ] **Step 1: Implement attribution basis and conservative context tracking**

Add explicit metadata that records whether attribution was explicit or inherited, and extend article context to retain only the immediately preceding confident attributed statement needed for same-article continuation checks.

- [ ] **Step 2: Implement perspective-frame speaker resolution**

Model multi-token perspective/reporting frames such as `بالنسبة إلى`, `بالنسبة لـ`, `وفقاً لـ`, `بحسب`, and `من وجهة نظر`, requiring a grounded person alias plus genuine proposition-like continuation while excluding ordinary object/addressee/topic/place/time readings.

- [ ] **Step 3: Implement omitted-subject continuation inheritance**

Allow coordinated or adjacent continuation predicates for demands/calls/necessity emphasis to inherit only when the new clause morphology clearly omits the subject and the immediately preceding statement in the same article supplies a confident compatible speaker; reject inheritance on resets, unknown subjects, ambiguous candidates, or supported gender mismatch.

- [ ] **Step 4: Run targeted tests**

Run: `cd C:\Users\Dell\Documents\UKE; cargo test statement_retrieval`
Expected: PASS for statement attribution tests, including the new regressions.

### Task 3: Make demand retrieval intent-family aware

**Files:**
- Modify: `C:\Users\Dell\Documents\UKE\src\statement_retrieval.rs`
- Modify: `C:\Users\Dell\Documents\UKE\src\search.rs`

**Interfaces:**
- Consumes: `QueryIntent`, `StatementAnalysis`, existing rerank/search ordering
- Produces: generic demand/obligation/request intent-family matching and surfaced audit fields without changing paragraph URIs

- [ ] **Step 1: Extend generic query/statement content families**

Add broad RU/AR intent families for task/obligation/necessity/request/recommendation style language and ensure query parsing and statement classification share the same family labels.

- [ ] **Step 2: Reuse those families in reranking and output**

Keep speaker-vs-object behavior conservative while using the new content families to rank attributed demand answers above off-intent or mention-only candidates, and expose explicit vs inherited attribution basis in search output for audit.

- [ ] **Step 3: Run targeted tests**

Run: `cd C:\Users\Dell\Documents\UKE; cargo test statement_retrieval search -- --nocapture`
Expected: PASS for the new demand-intent and audit-signal coverage.

### Task 4: Document and verify the shipped behavior

**Files:**
- Modify: `C:\Users\Dell\Documents\UKE\README.md`
- Modify: `C:\Users\Dell\Documents\UKE\docs\LEXICAL_RETRIEVAL.md`

**Interfaces:**
- Consumes: implemented attribution and retrieval behavior
- Produces: updated docs plus verification evidence

- [ ] **Step 1: Update docs**

Document perspective-frame attribution, conservative inherited speaker continuation, grounded compound surname behavior, demand-intent families, and the explicit/inherited audit field.

- [ ] **Step 2: Run full verification**

Run: `cd C:\Users\Dell\Documents\UKE; cargo test`
Expected: PASS

Run: `cd C:\Users\Dell\Documents\UKE; cargo build --release`
Expected: PASS

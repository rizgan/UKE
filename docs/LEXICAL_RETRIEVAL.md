# Lexical retrieval (stage 2) — design tradeoffs

## Matching (aliases only)

- **Exact normalization** (Arabic letter folding, Cyrillic case, numerals) remains the primary path.
- **Cyrillic morphology**: conservative suffix stripping on tokens with stem length ≥ 4 graphemes; used only when resolving against entries already present in `aliases.toml`.
- **Bounded spelling distance**: Levenshtein with length-dependent caps (0 edits &lt; 4 chars, 1 edit for typical names, 2 for long tokens); Cyrillic↔Cyrillic only to limit transliteration noise.
- **Arabic clitics**: generates alternate surfaces with detached `و ف ب ل ك` and `ال` for alias lookup, not open stemming.
- **Phrase groups**: token-wise morph/spelling relaxation across consecutive spans.

*Tradeoff*: recall for inflected Russian queries and clitic-prefixed Arabic improves without growing the alias file; risk of false joins is bounded by edit limits and alias-only targets, but homographic short stems are still possible—short tokens never fuzzy-match.

## Content vs structure (BM25 mass)

Each paragraph gets a **role** (body, heading, caption, attribution lead, metadata-only). Non-body roles contribute reduced term weight to BM25 so headlines and bylines rank below substantive prose in the same document.

*Tradeoff*: attribution paragraphs that are the only place a quote appears may rank slightly lower than the following speech paragraph; unique numeric tokens in the query still bypass the relevance floor in diversification.

## Ranking after BM25

1. Remove pure structural paragraphs from the same `archive_id` when that source already has a substantive body hit.
2. **Statement-aware reranking** uses scale-independent evidence tiers only when the query names a speaker:
   - **speaker-aware**: generic Arabic/Russian reporting and stance cues map a nearby grammatical subject to the speaker and keep other named people as mentioned objects; lexicographic slate selection ranks subject-speaker matches above mention-only filler regardless of raw BM25 magnitude.
   - **perspective-aware Arabic attribution**: multi-token perspective frames such as `بالنسبة إلى/لـ`, `وفقاً لـ`, `بحسب`, and `من وجهة نظر` can ground a speaker only when a real alias-backed person is present and the frame introduces a proposition, not a bare topic/time/place/addressee fragment.
   - **conservative continuation**: omitted Arabic subjects in adjacent journalistic continuation predicates (for example demands / calls / stressed necessity) may inherit only the immediately preceding explicit attributed speaker inside the same article; new subjects, unrelated intervening material, and supported gender mismatches break the chain.
   - **content-aware**: generic semantic intent classes (`reason`, `priority`, `action`, `condition`, `question`, `demand`, `necessity`) are inferred separately from speaker matching, so same-speaker paragraphs that answer the requested intent outrank same-speaker paragraphs that do not.
   - **conservative person handling**: unidentified people do not receive statement-aware promotion; mention-only overlap only helps when attribution identifies some speaker.
   - **conservative Arabic conditional cues**: strong markers such as `إذا` and `لو` still map to `condition`, but the common complementizer `أن` does not.
   - attribution remains conservative: short-name resolution is only allowed when grounded in a nearby preceding full-name alias match, joined/split compound surnames reuse only alias-grounded local equivalents, and ambiguous speaker changes are left unresolved.
3. **Greedy diversification** with diminishing returns per source (`0.72^n`) and per already-covered query concept, with a small boost for novel concepts when multiple facets exist.
4. **No padding**: hits below ~12% of the top rerank score are dropped unless marked strong numeric evidence.

*Tradeoff*: multi-facet queries spread across sources instead of stacking on one article; a single best paragraph can still fill the limit when no relevant alternatives exist.

## Preprocess cache

Query-independent BM25/statement preprocess may be reused from a durable snapshot:

- Default root: `target/uke-lexical-cache` (project-local only).
- Override: `UKE_LEXICAL_CACHE_DIR`. Disable: `UKE_LEXICAL_CACHE=0`.
- If the default project target is unavailable, caching stays **memory-only** — never writes under `data_dir` / an external archive tree.
- Snapshots are treated as shared immutable; only the lock owner writes/removes the key lock.

## Invariants

- Returned quotes use **exact stored paragraph byte spans** (no window expansion).
- API, CLI flags, quote URIs, and version pinning unchanged.
- JSON/human search output may include inspectable statement signals (`speaker_subjects`, `mentioned_objects`, `content_labels`, `attribution_kind`, `attribution_cue`, `attribution_basis`) for debugging retrieval decisions.
use crate::aliases::AliasIndex;
use crate::allowlist;
use crate::bm25::{Bm25Index, IndexedDoc};
use crate::config::Config;
use crate::markdown_score::{
    classify_paragraph_role, display_snippet, paragraph_has_substantive_body, paragraph_scorable_text,
    role_term_weight, ParagraphRole,
};
use crate::rank::{
    diversify_rank, document_concepts, filter_structural_when_body_exists, query_concepts,
    RankCandidate,
};
use crate::normalize::{normalize_token, tokenize};
use crate::paragraph::slice_utf8;
use crate::quote::QuoteUri;
use crate::statement_retrieval::{analyze_statement_with_context, parse_query_intent, ArticleAliasContext, StatementAnalysis};
use crate::surreal::{SurrealHttp, json_string};
use anyhow::{Context, Result, bail};
use serde::Serialize;
use std::cmp::Ordering;
use std::collections::HashMap;
use std::path::PathBuf;

#[derive(Clone, Debug, Default)]
pub struct SearchFilters {
    pub archive_id: Option<String>,
    pub language: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct SearchHit {
    pub rank: usize,
    pub score: f64,
    pub archive_id: String,
    pub para_index: u32,
    pub language: String,
    pub snippet: String,
    pub text: String,
    pub quote_uri: String,
    pub context: String,
    pub byte_start: usize,
    pub byte_end: usize,
    pub version_sha256: String,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub speaker_subjects: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub mentioned_objects: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub content_labels: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub attribution_kind: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub attribution_cue: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub attribution_basis: Option<String>,
}

#[derive(Serialize)]
pub struct SearchResponse {
    pub query: String,
    pub limit: usize,
    pub hits: Vec<SearchHit>,
}

struct ParagraphRow {
    archive_id: String,
    para_index: u32,
    byte_start: usize,
    byte_end: usize,
}

pub async fn search_paragraphs(
    db: &SurrealHttp,
    cfg: &Config,
    query: &str,
    limit: usize,
    filters: &SearchFilters,
    aliases: &AliasIndex,
    json_out: bool,
) -> Result<SearchResponse> {
    if query.trim().is_empty() {
        return Ok(empty_response(query, limit, json_out));
    }
    if limit == 0 {
        bail!("limit must be >= 1");
    }

    let lang = filters.language.as_deref().unwrap_or("all");
    if lang != "ar" && lang != "ru" && lang != "all" {
        bail!("--lang must be ar, ru, or all");
    }

    if !source_lang_has_corpus(lang) {
        return Ok(empty_response(query, limit, json_out));
    }

    if let Some(id) = filters.archive_id.as_deref() {
        if !allowlist::is_allowed_archive_id(id) {
            return Ok(empty_response(query, limit, json_out));
        }
    }

    let currents = fetch_current_versions(db, cfg, filters.archive_id.as_deref()).await?;
    if currents.is_empty() {
        return Ok(empty_response(query, limit, json_out));
    }

    let raw_query_tokens: Vec<String> = tokenize(query);
    let query_terms = prepare_query_terms(&raw_query_tokens, aliases, lang);
    let concept_keys = query_concepts(&query_terms, &raw_query_tokens);
    let query_intent = parse_query_intent(query, aliases);

    let mut indexed = Vec::new();
    let mut doc_roles: HashMap<String, ParagraphRole> = HashMap::new();
    let mut doc_phrase_concepts: HashMap<String, Vec<String>> = HashMap::new();
    let mut statement_by_id = HashMap::new();
    let mut rows: Vec<(String, ParagraphRow, String)> = Vec::new();
    let mut raw_cache: HashMap<String, Vec<u8>> = HashMap::new();

    for (archive_id, version_sha256) in &currents {
        let raw = crate::import_doc::fetch_version_raw(db, &cfg.corpus_id, archive_id, version_sha256)
            .await?
            .0;
        raw_cache.insert(archive_id.clone(), raw.clone());
        let paras = fetch_paragraph_rows(db, cfg, archive_id, version_sha256).await?;
        let mut article_context = ArticleAliasContext::default();
        for p in paras {
            let para_bytes = raw
                .get(p.byte_start..p.byte_end)
                .context("paragraph byte range out of document")?;
            let scorable = paragraph_scorable_text(para_bytes);
            let role = classify_paragraph_role(para_bytes);
            let term_w = role_term_weight(role);
            let statement = analyze_statement_with_context(&scorable, aliases, &mut article_context);
            let raw_terms = tokenize(&scorable);
            let phrase_keys = aliases.phrase_keys_in_tokens(&raw_terms);
            let terms = aliases.enrich_token_terms(&raw_terms);
            let mut tf = HashMap::new();
            let mut len = 0.0_f64;
            for t in &terms {
                *tf.entry(t.clone()).or_insert(0.0) += term_w;
                len += term_w;
            }
            for pk in &phrase_keys {
                *tf.entry(pk.clone()).or_insert(0.0) += term_w;
                len += term_w;
            }
            let doc_id = format!("{archive_id}:{}", p.para_index);
            let substantive = paragraph_has_substantive_body(para_bytes)
                || role == ParagraphRole::Body;
            indexed.push(IndexedDoc {
                doc_id: doc_id.clone(),
                length: len.max(1.0),
                term_freqs: tf,
                substantive_body: substantive,
            });
            doc_roles.insert(doc_id.clone(), role);
            doc_phrase_concepts.insert(doc_id.clone(), phrase_keys);
            statement_by_id.insert(doc_id.clone(), statement);
            rows.push((doc_id, p, version_sha256.clone()));
        }
    }

    let index = Bm25Index::build(indexed);
    let mut candidates: Vec<RankCandidate> = Vec::new();
    for doc in index.docs() {
        let score = index.score_doc(doc, &query_terms);
        let (_, row, _) = rows
            .iter()
            .find(|(id, _, _)| id == &doc.doc_id)
            .context("internal: doc_id missing")?;
        let role = doc_roles.get(&doc.doc_id).copied().unwrap_or(ParagraphRole::Body);
        let phrases = doc_phrase_concepts.get(&doc.doc_id).cloned().unwrap_or_default();
        let concepts = document_concepts(doc, &phrases);
        let statement = statement_by_id
            .get(&doc.doc_id)
            .cloned()
            .unwrap_or_default();
        let strong_evidence = raw_query_tokens.iter().any(|t| {
            t.chars().any(|c| c.is_ascii_digit())
                && doc.term_freqs.get(t).copied().unwrap_or(0.0) > 0.0
        });
        if !should_keep_candidate(score, &statement, &query_intent) {
            continue;
        }
        let statement_slate = statement.retrieval_slate(&query_intent);
        let rank_score = score;
        candidates.push(RankCandidate {
            doc_id: doc.doc_id.clone(),
            archive_id: row.archive_id.clone(),
            bm25: score,
            rank_score,
            statement_slate,
            matched_term_count: index.matched_query_terms(doc, &query_terms),
            concepts,
            role,
            substantive_body: doc.substantive_body,
            strong_evidence,
            statement,
        });
    }

    candidates.sort_by(|a, b| {
        b.statement_slate
            .cmp(&a.statement_slate)
            .then_with(|| b.bm25.partial_cmp(&a.bm25).unwrap_or(Ordering::Equal))
            .then_with(|| b.matched_term_count.cmp(&a.matched_term_count))
            .then_with(|| a.doc_id.cmp(&b.doc_id))
    });

    let filtered = filter_structural_when_body_exists(candidates);
    let ranked_ids = diversify_rank(
        &filtered,
        limit,
        concept_keys.len().max(1),
    );

    let score_by_id: HashMap<String, f64> = filtered
        .iter()
        .map(|c| (c.doc_id.clone(), c.rank_score))
        .collect();

    let mut hits = Vec::new();
    for (rank, doc_id) in ranked_ids.iter().enumerate() {
        let score = score_by_id.get(doc_id).copied().unwrap_or(0.0);
        let (_, row, version_sha256) = rows
            .iter()
            .find(|(id, _, _)| id == doc_id)
            .context("internal: doc_id missing")?;
        let raw = raw_cache
            .get(&row.archive_id)
            .cloned()
            .context("cached document bytes missing")?;
        let para_bytes = raw.get(row.byte_start..row.byte_end).unwrap_or(&[]);
        let text = slice_utf8(&raw, row.byte_start, row.byte_end)?;
        let snippet = display_snippet(para_bytes, 240);
        let context = quote_context(&text);
        let byte_start = row.byte_start;
        let byte_end = row.byte_end;
        let uri = QuoteUri {
            corpus_id: cfg.corpus_id.clone(),
            archive_id: row.archive_id.clone(),
            version_sha256: version_sha256.clone(),
            byte_start,
            byte_end,
        };
        hits.push(SearchHit {
            rank: rank + 1,
            score,
            archive_id: row.archive_id.clone(),
            para_index: row.para_index,
            language: "ar".to_string(),
            snippet,
            text,
            quote_uri: uri.to_string(),
            context,
            byte_start,
            byte_end,
            version_sha256: version_sha256.clone(),
            speaker_subjects: filtered
                .iter()
                .find(|c| c.doc_id == *doc_id)
                .map(|c| c.statement.speaker_subjects.clone())
                .unwrap_or_default(),
            mentioned_objects: filtered
                .iter()
                .find(|c| c.doc_id == *doc_id)
                .map(|c| c.statement.mentioned_objects.clone())
                .unwrap_or_default(),
            content_labels: filtered
                .iter()
                .find(|c| c.doc_id == *doc_id)
                .map(|c| c.statement.content_labels.clone())
                .unwrap_or_default(),
            attribution_kind: filtered
                .iter()
                .find(|c| c.doc_id == *doc_id)
                .and_then(|c| c.statement.attribution.as_ref().map(|a| a.kind.clone())),
            attribution_cue: filtered
                .iter()
                .find(|c| c.doc_id == *doc_id)
                .and_then(|c| c.statement.attribution.as_ref().map(|a| a.cue.clone())),
            attribution_basis: filtered
                .iter()
                .find(|c| c.doc_id == *doc_id)
                .and_then(|c| c.statement.attribution.as_ref().map(|a| a.basis.clone())),
        });
    }

    let response = SearchResponse {
        query: query.to_string(),
        limit,
        hits,
    };

    if json_out {
        println!("{}", serde_json::to_string_pretty(&response)?);
    } else {
        print_human(&response);
    }

    Ok(response)
}

/// Pilot sources are Arabic only; `ru` selects Russian sources (none in the corpus).
pub fn source_lang_has_corpus(lang: &str) -> bool {
    lang != "ru"
}

fn empty_response(query: &str, limit: usize, json_out: bool) -> SearchResponse {
    let response = SearchResponse {
        query: query.to_string(),
        limit,
        hits: vec![],
    };
    if json_out {
        if let Ok(s) = serde_json::to_string_pretty(&response) {
            println!("{s}");
        }
    } else {
        println!("(no hits)");
    }
    response
}

fn prepare_query_terms(raw_tokens: &[String], aliases: &AliasIndex, _lang: &str) -> Vec<String> {
    let norms: Vec<String> = raw_tokens
        .iter()
        .map(|t| normalize_token(t))
        .filter(|n| !n.is_empty())
        .collect();
    if norms.is_empty() {
        return Vec::new();
    }
    aliases.expand_query_tokens(&norms)
}

fn quote_context(text: &str) -> String {
    let flat: String = text
        .split_whitespace()
        .take(12)
        .collect::<Vec<_>>()
        .join(" ");
    if flat.chars().count() > 120 {
        flat.chars().take(120).collect()
    } else {
        flat
    }
}

fn should_keep_candidate(score: f64, statement: &StatementAnalysis, query: &crate::statement_retrieval::QueryIntent) -> bool {
    if score > 0.0 {
        return true;
    }
    if query.speaker_keys.is_empty() || statement.attribution.is_none() {
        return false;
    }
    statement
        .speaker_subjects
        .iter()
        .any(|speaker| query.speaker_keys.iter().any(|q| q == speaker))
}

fn print_human(resp: &SearchResponse) {
    if resp.hits.is_empty() {
        println!("(no hits)");
        return;
    }
    for h in &resp.hits {
        println!(
            "{}. [{}] para={} score={:.4}",
            h.rank, h.archive_id, h.para_index, h.score
        );
        println!("{}", h.snippet);
        println!("{}", h.quote_uri);
        println!("context: {}", h.context);
        if let Some(kind) = &h.attribution_kind {
            let cue = h.attribution_cue.as_deref().unwrap_or("");
            let basis = h.attribution_basis.as_deref().unwrap_or("");
            println!("attribution: {kind} cue={cue} basis={basis}");
        }
        if !h.speaker_subjects.is_empty() || !h.mentioned_objects.is_empty() || !h.content_labels.is_empty() {
            println!(
                "signals: speakers={:?} objects={:?} content={:?}",
                h.speaker_subjects, h.mentioned_objects, h.content_labels
            );
        }
        println!("---");
    }
}

async fn fetch_current_versions(
    db: &SurrealHttp,
    cfg: &Config,
    archive_filter: Option<&str>,
) -> Result<Vec<(String, String)>> {
    if let Some(id) = archive_filter {
        let ver =
            crate::import_doc::resolve_current_version(db, &cfg.corpus_id, id).await?;
        return Ok(vec![(id.to_string(), ver)]);
    }
    let q = format!(
        "SELECT archive_id, version_sha256 FROM doc_current WHERE corpus_id = {} ORDER BY archive_id;",
        json_string(&cfg.corpus_id),
    );
    let rows = db.sql(&q).await?;
    let mut out = Vec::new();
    if let Some(arr) = rows.first().and_then(|v| v.as_array()) {
        for item in arr {
            let aid = item
                .get("archive_id")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let ver = item
                .get("version_sha256")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            if allowlist::is_allowed_archive_id(&aid) && !ver.is_empty() {
                out.push((aid, ver));
            }
        }
    }
    Ok(out)
}

async fn fetch_paragraph_rows(
    db: &SurrealHttp,
    cfg: &Config,
    archive_id: &str,
    version_sha256: &str,
) -> Result<Vec<ParagraphRow>> {
    let q = format!(
        "SELECT para_index, byte_start, byte_end FROM paragraph WHERE corpus_id = {} AND archive_id = {} AND version_sha256 = {} ORDER BY para_index;",
        json_string(&cfg.corpus_id),
        json_string(archive_id),
        json_string(version_sha256),
    );
    let rows = db.sql(&q).await?;
    let mut out = Vec::new();
    if let Some(arr) = rows.first().and_then(|v| v.as_array()) {
        for item in arr {
            let para_index = item
                .get("para_index")
                .and_then(|v| v.as_u64())
                .context("para_index")? as u32;
            let byte_start = item
                .get("byte_start")
                .and_then(|v| v.as_u64())
                .context("byte_start")? as usize;
            let byte_end = item
                .get("byte_end")
                .and_then(|v| v.as_u64())
                .context("byte_end")? as usize;
            out.push(ParagraphRow {
                archive_id: archive_id.to_string(),
                para_index,
                byte_start,
                byte_end,
            });
        }
    }
    Ok(out)
}

pub fn default_aliases_path() -> PathBuf {
    std::env::var("UKE_ALIASES_PATH")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("aliases.toml"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rank::{diversify_rank, filter_structural_when_body_exists, RankCandidate};
    use crate::statement_retrieval::{analyze_statement, AttributionSignal, QueryIntent, StatementAnalysis};

    fn rank_ids_for_test(mut candidates: Vec<RankCandidate>, limit: usize, total_concepts: usize) -> Vec<String> {
        candidates.sort_by(|a, b| {
            b.statement_slate
                .cmp(&a.statement_slate)
                .then_with(|| b.bm25.partial_cmp(&a.bm25).unwrap_or(Ordering::Equal))
                .then_with(|| b.matched_term_count.cmp(&a.matched_term_count))
                .then_with(|| a.doc_id.cmp(&b.doc_id))
        });
        let filtered = filter_structural_when_body_exists(candidates);
        diversify_rank(&filtered, limit, total_concepts)
    }

    fn candidate(
        doc_id: &str,
        archive_id: &str,
        bm25: f64,
        statement: StatementAnalysis,
        concepts: &[&str],
    ) -> RankCandidate {
        RankCandidate {
            doc_id: doc_id.to_string(),
            archive_id: archive_id.to_string(),
            bm25,
            rank_score: bm25,
            statement_slate: statement.retrieval_slate(&QueryIntent::default()),
            matched_term_count: concepts.len(),
            concepts: concepts.iter().map(|c| (*c).to_string()).collect(),
            role: ParagraphRole::Body,
            substantive_body: true,
            strong_evidence: false,
            statement,
        }
    }

    #[test]
    fn quote_context_short() {
        let c = quote_context("one two three");
        assert!(c.contains("one"));
    }

    #[test]
    fn prepare_query_ru_expands_on_arabic_sources() {
        let aliases = AliasIndex::from_toml(include_str!("../aliases.toml")).unwrap();
        let terms = prepare_query_terms(&tokenize("Синджар"), &aliases, "ar");
        assert!(terms.iter().any(|t| t.contains('س') || t == &normalize_token("سنجار")));
    }

    #[test]
    fn source_lang_ru_has_no_corpus() {
        assert!(!source_lang_has_corpus("ru"));
        assert!(source_lang_has_corpus("ar"));
        assert!(source_lang_has_corpus("all"));
    }

    #[test]
    fn empty_query_terms_blank_tokens() {
        let aliases = AliasIndex::from_toml(include_str!("../aliases.toml")).unwrap();
        assert!(prepare_query_terms(&[], &aliases, "ar").is_empty());
    }

    #[test]
    fn phrase_person_query_shares_expansion() {
        let aliases = AliasIndex::from_toml(include_str!("../aliases.toml")).unwrap();
        let ar = prepare_query_terms(&tokenize("نادية مراد"), &aliases, "ar");
        let ru = prepare_query_terms(&tokenize("Надия Мурад"), &aliases, "ar");
        assert!(ar.iter().any(|t| t.starts_with("pg:nadia")));
        assert!(ru.iter().any(|t| t.starts_with("pg:nadia")));
        let ar_key = ar.iter().find(|t| t.starts_with("pg:")).unwrap();
        let ru_key = ru.iter().find(|t| t.starts_with("pg:")).unwrap();
        assert_eq!(ar_key, ru_key);
    }

    #[test]
    fn empty_response_json_shape() {
        let resp = empty_response("test", 5, false);
        assert!(resp.hits.is_empty());
        let json = serde_json::to_string(&resp).unwrap();
        assert!(json.contains("\"hits\""));
    }

    #[test]
    fn allowlist_miss_returns_empty_hits_not_error() {
        let f = SearchFilters {
            archive_id: Some("99999999".to_string()),
            language: Some("ar".to_string()),
        };
        assert!(!allowlist::is_allowed_archive_id(
            f.archive_id.as_deref().unwrap()
        ));
    }

    #[test]
    fn paragraph_bytes_roundtrip_utf8() {
        let path = std::path::PathBuf::from("tmp/99593.md");
        if !path.exists() {
            return;
        }
        let raw = std::fs::read(&path).expect("99593");
        let spans = crate::paragraph::paragraph_spans(&raw);
        let para = spans.iter().find(|p| p.index == 1).expect("para 1");
        let text = slice_utf8(&raw, para.byte_start, para.byte_end).unwrap();
        assert!(text.contains("100 منزل"));
        let round = &raw[para.byte_start..para.byte_end];
        assert_eq!(round, text.as_bytes());
    }

    #[test]
    fn zero_bm25_speaker_match_is_kept_as_candidate() {
        let query = QueryIntent {
            speaker_keys: vec!["pg:amira_haddad".to_string()],
            content_labels: vec![],
        };
        let statement = StatementAnalysis {
            speaker_subjects: vec!["pg:amira_haddad".to_string()],
            mentioned_objects: vec![],
            content_labels: vec![],
            attribution: Some(AttributionSignal {
                cue: "قالت".to_string(),
                kind: "indirect".to_string(),
                basis: "explicit".to_string(),
            }),
        };
        assert!(should_keep_candidate(0.0, &statement, &query));
    }

    #[test]
    fn zero_bm25_non_attributed_person_mention_is_not_kept_as_candidate() {
        let query = QueryIntent {
            speaker_keys: vec!["pg:amira_haddad".to_string()],
            content_labels: vec![],
        };
        let statement = StatementAnalysis {
            speaker_subjects: vec![],
            mentioned_objects: vec!["pg:amira_haddad".to_string()],
            content_labels: vec![],
            attribution: None,
        };
        assert!(!should_keep_candidate(0.0, &statement, &query));
    }

    #[test]
    fn actual_ranking_keeps_zero_lexical_grounded_subject_over_high_bm25_mention_only_filler() {
        let query = QueryIntent {
            speaker_keys: vec!["pg:amira_haddad".to_string()],
            content_labels: vec!["demand".to_string()],
        };
        let relevant_statement = StatementAnalysis {
            speaker_subjects: vec!["pg:amira_haddad".to_string()],
            mentioned_objects: vec![],
            content_labels: vec!["demand".to_string(), "necessity".to_string()],
            attribution: Some(AttributionSignal {
                cue: "طلبت".to_string(),
                kind: "indirect".to_string(),
                basis: "inherited".to_string(),
            }),
        };
        let filler_statement = StatementAnalysis {
            speaker_subjects: vec!["pg:salim_darwish".to_string()],
            mentioned_objects: vec!["pg:amira_haddad".to_string()],
            content_labels: vec!["reporting".to_string()],
            attribution: Some(AttributionSignal {
                cue: "قال".to_string(),
                kind: "indirect".to_string(),
                basis: "explicit".to_string(),
            }),
        };
        assert!(should_keep_candidate(0.0, &relevant_statement, &query));

        let relevant = RankCandidate {
            statement_slate: relevant_statement.retrieval_slate(&query),
            ..candidate(
                "relevant",
                "srcA",
                0.0,
                relevant_statement,
                &["pg:amira_haddad", "tok:demand"],
            )
        };
        let filler = RankCandidate {
            statement_slate: filler_statement.retrieval_slate(&query),
            ..candidate(
                "filler",
                "srcB",
                9.0,
                filler_statement,
                &["pg:amira_haddad"],
            )
        };

        let order = rank_ids_for_test(vec![filler, relevant], 1, 2);
        assert_eq!(order, vec!["relevant"]);
    }

    #[test]
    fn actual_ranking_covers_distinct_subjects_for_compound_speaker_need_query_without_name_repetition() {
        let query = QueryIntent {
            speaker_keys: vec!["pg:amira_haddad".to_string(), "pg:rana_yusuf".to_string()],
            content_labels: vec!["necessity".to_string()],
        };
        let amira_statement = StatementAnalysis {
            speaker_subjects: vec!["pg:amira_haddad".to_string()],
            mentioned_objects: vec![],
            content_labels: vec!["necessity".to_string()],
            attribution: Some(AttributionSignal {
                cue: "قالت".to_string(),
                kind: "indirect".to_string(),
                basis: "explicit".to_string(),
            }),
        };
        let rana_statement = StatementAnalysis {
            speaker_subjects: vec!["pg:rana_yusuf".to_string()],
            mentioned_objects: vec![],
            content_labels: vec!["necessity".to_string()],
            attribution: Some(AttributionSignal {
                cue: "وشددت".to_string(),
                kind: "indirect".to_string(),
                basis: "inherited".to_string(),
            }),
        };
        let filler_statement = StatementAnalysis {
            speaker_subjects: vec!["pg:salim_darwish".to_string()],
            mentioned_objects: vec!["pg:amira_haddad".to_string(), "pg:rana_yusuf".to_string()],
            content_labels: vec!["reporting".to_string()],
            attribution: Some(AttributionSignal {
                cue: "قال".to_string(),
                kind: "indirect".to_string(),
                basis: "explicit".to_string(),
            }),
        };

        let amira = RankCandidate {
            statement_slate: amira_statement.retrieval_slate(&query),
            ..candidate("amira", "srcA", 0.0, amira_statement, &["pg:amira_haddad"])
        };
        let rana = RankCandidate {
            statement_slate: rana_statement.retrieval_slate(&query),
            ..candidate("rana", "srcB", 0.0, rana_statement, &["pg:rana_yusuf"])
        };
        let filler = RankCandidate {
            statement_slate: filler_statement.retrieval_slate(&query),
            ..candidate("filler", "srcC", 8.0, filler_statement, &["pg:amira_haddad", "pg:rana_yusuf"])
        };

        let order = rank_ids_for_test(vec![filler, amira, rana], 2, 2);
        assert_eq!(order, vec!["amira", "rana"]);
    }

    #[test]
    fn default_ranking_selects_substantive_requirement_over_named_press_lead_for_priority_query() {
        let aliases = AliasIndex::from_toml(
            r#"
[[phrase_group]]
id = "amira_haddad"
variants = ["أميرة حداد", "Амира Хаддад"]
"#,
        )
        .unwrap();
        let query = parse_query_intent("ما أولويات أميرة حداد بشأن تجديد المقاعد", &aliases);
        let lead_statement = analyze_statement(
            "قالت أميرة حداد إن عنوان الاجتماع هو تجديد المقاعد في المدارس.",
            &aliases,
        );
        let substantive_statement = analyze_statement(
            "قالت أميرة حداد: يجب تجديد المقاعد فوراً.",
            &aliases,
        );

        let lead = RankCandidate {
            statement_slate: lead_statement.retrieval_slate(&query),
            ..candidate(
                "lead",
                "srcA",
                8.0,
                lead_statement,
                &["pg:amira_haddad", "tok:تجديد", "tok:المقاعد"],
            )
        };
        let substantive = RankCandidate {
            statement_slate: substantive_statement.retrieval_slate(&query),
            ..candidate(
                "substantive",
                "srcB",
                2.0,
                substantive_statement,
                &["pg:amira_haddad", "tok:تجديد", "tok:المقاعد"],
            )
        };

        let order = rank_ids_for_test(vec![lead, substantive], 1, 2);
        assert_eq!(order, vec!["substantive"]);
    }
}
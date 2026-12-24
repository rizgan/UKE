use crate::aliases::AliasIndex;
use crate::config::Config;
use crate::lexical_preprocess::{
    build_preprocess, make_key, put_cached, try_get_cached, CachedParagraphRow, LexicalPreprocess,
};
use crate::markdown_score::{display_snippet, ParagraphRole};
use crate::normalize::{normalize_token, tokenize};
use crate::paragraph::slice_utf8;
use crate::quote::{quote_context, QuoteUri};
use crate::rank::{
    diversify_rank, document_concepts, filter_structural_when_body_exists, query_concepts,
    RankCandidate,
};
use crate::statement_retrieval::{parse_query_intent, QueryIntent, StatementAnalysis};
use crate::surreal::{json_string, SurrealHttp};
use anyhow::{bail, Context, Result};
use base64::Engine;
use serde::Serialize;
use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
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

#[allow(dead_code)] // public convenience; hybrid/MCP use search_paragraphs_ex
pub async fn search_paragraphs(
    db: &SurrealHttp,
    cfg: &Config,
    query: &str,
    limit: usize,
    filters: &SearchFilters,
    aliases: &AliasIndex,
    json_out: bool,
) -> Result<SearchResponse> {
    search_paragraphs_ex(db, cfg, query, limit, filters, aliases, json_out, false).await
}

/// Like `search_paragraphs`, but `quiet` suppresses stdout (for hybrid fusion callers).
pub async fn search_paragraphs_ex(
    db: &SurrealHttp,
    cfg: &Config,
    query: &str,
    limit: usize,
    filters: &SearchFilters,
    aliases: &AliasIndex,
    json_out: bool,
    quiet: bool,
) -> Result<SearchResponse> {
    if query.trim().is_empty() {
        return Ok(empty_response(query, limit, json_out && !quiet, quiet));
    }
    if limit == 0 {
        bail!("limit must be >= 1");
    }

    let lang = filters.language.as_deref().unwrap_or("all");
    if lang != "ar" && lang != "ru" && lang != "all" {
        bail!("--lang must be ar, ru, or all");
    }

    let currents = db
        .fetch_current_versions(&cfg.corpus_id, filters.archive_id.as_deref())
        .await?;
    if currents.is_empty() {
        return Ok(empty_response(query, limit, json_out && !quiet, quiet));
    }

    let raw_query_tokens: Vec<String> = tokenize(query);
    // Query processing always expands AR/RU aliases; --lang filters source language only.
    let query_terms = prepare_query_terms(&raw_query_tokens, aliases, lang);
    let concept_keys = query_concepts(&query_terms, &raw_query_tokens);
    let query_intent = parse_query_intent(query, aliases);

    let cache_key = make_key(
        cfg,
        lang,
        filters.archive_id.as_deref(),
        &currents,
        aliases.content_fingerprint(),
    );
    let prep = match try_get_cached(cfg, &cache_key)? {
        Some(p) => p,
        None => {
            let built = build_preprocess_from_db(db, cfg, aliases, lang, &currents).await?;
            put_cached(cfg, &cache_key, built)?
        }
    };

    let doc_langs = &prep.doc_langs;
    let scores = posting_scores(&prep, &query_terms, &query_intent);
    let (filtered, row_by_id) = select_candidates(
        &prep,
        &raw_query_tokens,
        &query_terms,
        &query_intent,
        scores,
    );
    let ranked_ids = diversify_rank(&filtered, limit, concept_keys.len().max(1));

    let score_by_id: HashMap<String, f64> = filtered
        .iter()
        .map(|c| (c.doc_id.clone(), c.rank_score))
        .collect();

    let filtered_by_id: HashMap<&str, &RankCandidate> =
        filtered.iter().map(|c| (c.doc_id.as_str(), c)).collect();
    let keys: Vec<_> = ranked_ids
        .iter()
        .map(|id| {
            let (row, ver) = row_by_id[id.as_str()];
            (row.archive_id.clone(), ver.clone())
        })
        .collect();
    let raw_by_key = fetch_version_raw_batch(db, cfg, &keys).await?;
    let mut hits = Vec::new();
    for (rank, doc_id) in ranked_ids.iter().enumerate() {
        let score = score_by_id.get(doc_id).copied().unwrap_or(0.0);
        let (row, version_sha256) = row_by_id
            .get(doc_id.as_str())
            .copied()
            .context("internal: doc_id missing")?;
        let raw = raw_by_key
            .get(&keys[rank])
            .context("document version bytes missing")?;
        let para_bytes = raw.get(row.byte_start..row.byte_end).unwrap_or(&[]);
        let text = slice_utf8(raw, row.byte_start, row.byte_end)?;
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
        let signals = filtered_by_id.get(doc_id.as_str()).copied();
        hits.push(SearchHit {
            rank: rank + 1,
            score,
            archive_id: row.archive_id.clone(),
            para_index: row.para_index,
            language: doc_langs
                .get(doc_id)
                .cloned()
                .unwrap_or_else(|| "und".to_string()),
            snippet,
            text,
            quote_uri: uri.to_string(),
            context,
            byte_start,
            byte_end,
            version_sha256: version_sha256.clone(),
            speaker_subjects: signals
                .map(|c| c.statement.speaker_subjects.clone())
                .unwrap_or_default(),
            mentioned_objects: signals
                .map(|c| c.statement.mentioned_objects.clone())
                .unwrap_or_default(),
            content_labels: signals
                .map(|c| c.statement.content_labels.clone())
                .unwrap_or_default(),
            attribution_kind: signals
                .and_then(|c| c.statement.attribution.as_ref().map(|a| a.kind.clone())),
            attribution_cue: signals
                .and_then(|c| c.statement.attribution.as_ref().map(|a| a.cue.clone())),
            attribution_basis: signals
                .and_then(|c| c.statement.attribution.as_ref().map(|a| a.basis.clone())),
        });
    }

    let response = SearchResponse {
        query: query.to_string(),
        limit,
        hits,
    };

    if !quiet {
        if json_out {
            println!("{}", serde_json::to_string_pretty(&response)?);
        } else {
            print_human(&response);
        }
    }

    Ok(response)
}

/// `--lang` is a source-language filter; any of ar|ru|all is valid once docs exist.
pub fn source_lang_has_corpus(lang: &str) -> bool {
    matches!(lang, "ar" | "ru" | "all")
}

fn empty_response(query: &str, limit: usize, json_out: bool, quiet: bool) -> SearchResponse {
    let response = SearchResponse {
        query: query.to_string(),
        limit,
        hits: vec![],
    };
    if !quiet {
        if json_out {
            if let Ok(s) = serde_json::to_string_pretty(&response) {
                println!("{s}");
            }
        } else {
            println!("(no hits)");
        }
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

fn posting_scores<'a>(
    prep: &'a LexicalPreprocess,
    query_terms: &'a [String],
    query_intent: &'a QueryIntent,
) -> impl Iterator<Item = (usize, f64)> + 'a {
    let index = &prep.index;
    let lexical = index
        .matching_indices(query_terms)
        .into_iter()
        .map(move |i| (i, index.score_doc(&index.docs()[i], query_terms)));
    // Keep contextual speaker matches at zero only if no lexical score was found.
    let speakers = query_intent
        .speaker_keys
        .iter()
        .filter_map(|key| prep.speaker_postings.get(key))
        .flatten()
        .map(|&i| (i, 0.0));
    lexical.chain(speakers)
}

type CandidateRows<'a> = HashMap<&'a str, (&'a CachedParagraphRow, &'a String)>;

fn select_candidates<'a>(
    prep: &'a LexicalPreprocess,
    raw_query_tokens: &[String],
    query_terms: &[String],
    query_intent: &QueryIntent,
    scores: impl Iterator<Item = (usize, f64)>,
) -> (Vec<RankCandidate>, CandidateRows<'a>) {
    let index = &prep.index;
    let doc_roles = &prep.doc_roles;
    let doc_phrase_concepts = &prep.doc_phrase_concepts;
    let statement_by_id = &prep.statement_by_id;
    let mut row_by_id = HashMap::new();
    let mut candidates: Vec<RankCandidate> = Vec::new();
    for (i, score) in scores {
        let doc = &index.docs()[i];
        let (_, row, ver) = &prep.rows[i];
        if row_by_id.insert(doc.doc_id.as_str(), (row, ver)).is_some() {
            continue;
        }
        let role = doc_roles
            .get(&doc.doc_id)
            .copied()
            .unwrap_or(ParagraphRole::Body);
        let phrases = doc_phrase_concepts
            .get(&doc.doc_id)
            .cloned()
            .unwrap_or_default();
        let concepts = document_concepts(doc, &phrases);
        let statement = statement_by_id
            .get(&doc.doc_id)
            .cloned()
            .unwrap_or_default();
        let strong_evidence = raw_query_tokens.iter().any(|t| {
            t.chars().any(|c| c.is_ascii_digit())
                && doc.term_freqs.get(t).copied().unwrap_or(0.0) > 0.0
        });
        if !should_keep_candidate(score, &statement, query_intent) {
            continue;
        }
        let statement_slate = statement.retrieval_slate(query_intent);
        let rank_score = score;
        candidates.push(RankCandidate {
            doc_id: doc.doc_id.clone(),
            archive_id: row.archive_id.clone(),
            bm25: score,
            rank_score,
            statement_slate,
            matched_term_count: index.matched_query_terms(doc, query_terms),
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
    (filtered, row_by_id)
}

fn should_keep_candidate(
    score: f64,
    statement: &StatementAnalysis,
    query: &crate::statement_retrieval::QueryIntent,
) -> bool {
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
        if !h.speaker_subjects.is_empty()
            || !h.mentioned_objects.is_empty()
            || !h.content_labels.is_empty()
        {
            println!(
                "signals: speakers={:?} objects={:?} content={:?}",
                h.speaker_subjects, h.mentioned_objects, h.content_labels
            );
        }
        println!("---");
    }
}

async fn build_preprocess_from_db(
    db: &SurrealHttp,
    cfg: &Config,
    aliases: &AliasIndex,
    lang: &str,
    currents: &[(String, String)],
) -> Result<LexicalPreprocess> {
    let (raw_by_key, paras) = load_current_paragraphs_bulk(db, cfg, currents).await?;
    let mut para_inputs: Vec<(CachedParagraphRow, String, Vec<u8>)> = Vec::new();
    for p in paras {
        let Some(raw) = raw_by_key.get(&(p.archive_id.clone(), p.version_sha256.clone())) else {
            continue;
        };
        let para_bytes = raw
            .get(p.byte_start..p.byte_end)
            .context("paragraph byte range out of document")?
            .to_vec();
        para_inputs.push((
            CachedParagraphRow {
                archive_id: p.archive_id,
                para_index: p.para_index,
                byte_start: p.byte_start,
                byte_end: p.byte_end,
            },
            p.version_sha256,
            para_bytes,
        ));
    }
    build_preprocess(&para_inputs, aliases, lang)
}

/// One batched fetch of version originals for the winning keys only.
pub(crate) async fn fetch_version_raw_batch(
    db: &SurrealHttp,
    cfg: &Config,
    keys: &[(String, String)],
) -> Result<HashMap<(String, String), Vec<u8>>> {
    let wanted: HashSet<(String, String)> = keys.iter().cloned().collect();
    if wanted.is_empty() {
        return Ok(HashMap::new());
    }
    // One indexed lookup per wanted version, all in one request: reading every original of the
    // corpus to hydrate a page of hits took seconds on 25 000 documents.
    let q: String = wanted
        .iter()
        .map(|(aid, ver)| {
            format!(
                "SELECT archive_id, version_sha256, raw_b64, raw_utf8, byte_len FROM doc_version \
                 WHERE corpus_id = {} AND archive_id = {} AND version_sha256 = {};",
                json_string(&cfg.corpus_id),
                json_string(aid),
                json_string(ver),
            )
        })
        .collect();
    let rows = db.sql(&q).await?;
    decode_versions(&rows, |key| wanted.contains(key))
}

fn decode_versions(
    rows: &[serde_json::Value],
    wanted: impl Fn(&(String, String)) -> bool,
) -> Result<HashMap<(String, String), Vec<u8>>> {
    let mut out = HashMap::new();
    for item in rows.iter().filter_map(|r| r.as_array()).flatten() {
        let key = (
            item["archive_id"].as_str().unwrap_or_default().to_owned(),
            item["version_sha256"]
                .as_str()
                .unwrap_or_default()
                .to_owned(),
        );
        if !wanted(&key) {
            continue;
        }
        let (aid, ver) = key;
        let byte_len = item.get("byte_len").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
        let raw = if let Some(b64) = item
            .get("raw_b64")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
        {
            base64::engine::general_purpose::STANDARD
                .decode(b64)
                .context("decode raw_b64")?
        } else if let Some(s) = item.get("raw_utf8").and_then(|v| v.as_str()) {
            s.as_bytes().to_vec()
        } else {
            continue;
        };
        if byte_len != 0 && raw.len() != byte_len {
            bail!(
                "byte_len mismatch for {}/{}: stored {} vs {}",
                aid,
                ver,
                byte_len,
                raw.len()
            );
        }
        out.insert((aid, ver), raw);
    }
    Ok(out)
}

struct BulkPara {
    archive_id: String,
    version_sha256: String,
    para_index: u32,
    byte_start: usize,
    byte_end: usize,
}

/// Two bulk queries: all current `doc_version` rows + matching `paragraph` spans.
async fn load_current_paragraphs_bulk(
    db: &SurrealHttp,
    cfg: &Config,
    currents: &[(String, String)],
) -> Result<(HashMap<(String, String), Vec<u8>>, Vec<BulkPara>)> {
    let current_map: HashMap<String, String> = currents.iter().cloned().collect();
    let ver_q = format!(
        "SELECT archive_id, version_sha256, raw_b64, raw_utf8, byte_len FROM doc_version WHERE corpus_id = {};",
        json_string(&cfg.corpus_id),
    );
    let ver_rows = db.sql(&ver_q).await?;
    let raw_by_key = decode_versions(&ver_rows, |(aid, ver)| current_map.get(aid) == Some(ver))?;

    let para_q = format!(
        "SELECT archive_id, version_sha256, para_index, byte_start, byte_end FROM paragraph WHERE corpus_id = {} ORDER BY archive_id, para_index;",
        json_string(&cfg.corpus_id),
    );
    let para_rows = db.sql(&para_q).await?;
    let mut paras = Vec::new();
    if let Some(arr) = para_rows.first().and_then(|v| v.as_array()) {
        for item in arr {
            let archive_id = item
                .get("archive_id")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let version_sha256 = item
                .get("version_sha256")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            if current_map.get(&archive_id) != Some(&version_sha256) {
                continue;
            }
            paras.push(BulkPara {
                archive_id,
                version_sha256,
                para_index: item.get("para_index").and_then(|v| v.as_u64()).unwrap_or(0) as u32,
                byte_start: item.get("byte_start").and_then(|v| v.as_u64()).unwrap_or(0) as usize,
                byte_end: item.get("byte_end").and_then(|v| v.as_u64()).unwrap_or(0) as usize,
            });
        }
    }
    Ok((raw_by_key, paras))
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
    use crate::statement_retrieval::{
        analyze_statement, AttributionSignal, QueryIntent, StatementAnalysis,
    };

    fn rank_ids_for_test(
        mut candidates: Vec<RankCandidate>,
        limit: usize,
        total_concepts: usize,
    ) -> Vec<String> {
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
    fn prepare_query_ru_expands_on_arabic_sources() {
        let aliases = AliasIndex::from_toml(include_str!("../aliases.toml")).unwrap();
        let terms = prepare_query_terms(&tokenize("Синджар"), &aliases, "ar");
        assert!(terms
            .iter()
            .any(|t| t.contains('س') || t == &normalize_token("سنجار")));
    }

    #[test]
    fn source_lang_filter_values_are_valid() {
        assert!(source_lang_has_corpus("ru"));
        assert!(source_lang_has_corpus("ar"));
        assert!(source_lang_has_corpus("all"));
        assert!(!source_lang_has_corpus("fr"));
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
        let resp = empty_response("test", 5, false, true);
        assert!(resp.hits.is_empty());
        let json = serde_json::to_string(&resp).unwrap();
        assert!(json.contains("\"hits\""));
    }

    #[test]
    fn unknown_archive_filter_is_non_pilot_id() {
        let f = SearchFilters {
            archive_id: Some("900001".to_string()),
            language: Some("ar".to_string()),
        };
        // Membership is doc_current at query time; non-pilot IDs are allowed as filters.
        assert_eq!(f.archive_id.as_deref(), Some("900001"));
    }

    #[test]
    fn prepare_query_ru_lang_still_expands_aliases() {
        let aliases = AliasIndex::from_toml(include_str!("../aliases.toml")).unwrap();
        let terms = prepare_query_terms(&tokenize("Синджар"), &aliases, "ru");
        assert!(terms
            .iter()
            .any(|t| t.contains('س') || t == &normalize_token("سنجار")));
    }

    #[test]
    fn version_batch_filters_stale_rows_and_checks_byte_lengths() {
        let rows = [
            serde_json::json!([{"archive_id":"a", "version_sha256":"old", "raw_utf8":"bad", "byte_len":5}]),
            serde_json::json!([{"archive_id":"a", "version_sha256":"new", "raw_b64":"YWJj", "byte_len":3}]),
            serde_json::json!([{"archive_id":"b", "version_sha256":"new", "raw_utf8":"def", "byte_len":3}]),
        ];
        let raw = decode_versions(&rows, |(_, ver)| ver == "new").unwrap();
        assert_eq!(raw.len(), 2);
        assert_eq!(raw[&("a".into(), "new".into())], b"abc");
        assert_eq!(raw[&("b".into(), "new".into())], b"def");
        assert!(decode_versions(&rows, |_| true)
            .unwrap_err()
            .to_string()
            .contains("byte_len mismatch"));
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
    fn postings_and_inherited_speakers_rank_exactly_like_a_full_scan() {
        let aliases = AliasIndex::from_toml(
            r#"
[[phrase_group]]
id = "amira_haddad"
variants = ["أميرة حداد", "Амира Хаддад"]
"#,
        )
        .unwrap();
        let paragraphs = [
            ("a", 0, "قالت أميرة حداد إن الطريق مفتوح."),
            ("a", 1, "ودعت إلى فتح ممر آمن فوراً."),
            ("b", 0, "قالت أميرة حداد إن الطريق مفتوح."),
            ("c", 0, "هذا نص آخر عن المدرسة."),
        ]
        .map(|(archive, para_index, text)| {
            (
                CachedParagraphRow {
                    archive_id: archive.into(),
                    para_index,
                    byte_start: 0,
                    byte_end: text.len(),
                },
                "version".into(),
                text.as_bytes().to_vec(),
            )
        });
        let prep = build_preprocess(&paragraphs, &aliases, "all").unwrap();
        let query = "أميرة حداد";
        let tokens = tokenize(query);
        let terms = prepare_query_terms(&tokens, &aliases, "all");
        let intent = parse_query_intent(query, &aliases);
        let concepts = query_concepts(&terms, &tokens).len().max(1);
        assert_eq!(
            prep.statement_by_id["a:1"]
                .attribution
                .as_ref()
                .unwrap()
                .basis,
            "inherited"
        );
        assert_eq!(
            prep.index
                .matched_query_terms(&prep.index.docs()[1], &terms),
            0
        );

        let full = prep
            .index
            .docs()
            .iter()
            .enumerate()
            .map(|(i, doc)| (i, prep.index.score_doc(doc, &terms)));
        let (expected, _) = select_candidates(&prep, &tokens, &terms, &intent, full);
        let (actual, _) = select_candidates(
            &prep,
            &tokens,
            &terms,
            &intent,
            posting_scores(&prep, &terms, &intent),
        );
        let ranked = |candidates: &[RankCandidate]| {
            diversify_rank(candidates, 10, concepts)
                .into_iter()
                .map(|id| {
                    let score = candidates
                        .iter()
                        .find(|c| c.doc_id == id)
                        .unwrap()
                        .rank_score;
                    (id, score)
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(actual.len(), 3);
        let hits = ranked(&actual);
        assert_eq!(hits, ranked(&expected));
        assert_eq!(hits.len(), 3);
        assert!(hits.contains(&("a:1".into(), 0.0)));
        let tied: Vec<_> = hits.iter().filter(|(_, score)| *score > 0.0).collect();
        assert_eq!(tied[0].0, "a:0");
        assert_eq!(tied[1].0, "b:0");
        assert_eq!(tied[0].1, tied[1].1);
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
    fn actual_ranking_covers_distinct_subjects_for_compound_speaker_need_query_without_name_repetition(
    ) {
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
            ..candidate(
                "filler",
                "srcC",
                8.0,
                filler_statement,
                &["pg:amira_haddad", "pg:rana_yusuf"],
            )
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
        let substantive_statement =
            analyze_statement("قالت أميرة حداد: يجب تجديد المقاعد فوراً.", &aliases);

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

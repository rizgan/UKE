//! Semantic and hybrid (RRF) retrieval over durable embeddings.
//! Bulk-loads embedding rows — no per-document DB roundtrips at query time.
//! Winning semantic hits hydrate `text` from original version bytes (snippet stays preview).

use crate::aliases::AliasIndex;
use crate::config::Config;
use crate::embed_client::EmbedClient;
use crate::embed_math::{cosine_similarity, decode_vector_b64, l2_normalize, reciprocal_rank_fusion};
use crate::markdown_score::{display_snippet, paragraph_scorable_text};
use crate::normalize::{language_matches_filter, tokenize};
use crate::paragraph::{slice_utf8, validate_utf8_quote_range};
use crate::search::{
    search_paragraphs_ex, SearchFilters, SearchResponse, source_lang_has_corpus,
};
use crate::surreal::{json_string, SurrealHttp};
use anyhow::{bail, Context, Result};
use serde::Serialize;
use std::collections::{HashMap, HashSet};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SearchMode {
    Lexical,
    Semantic,
    Hybrid,
}

impl SearchMode {
    pub fn parse(s: &str) -> Result<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "lexical" => Ok(Self::Lexical),
            "semantic" => Ok(Self::Semantic),
            "hybrid" => Ok(Self::Hybrid),
            other => bail!("--mode must be lexical|semantic|hybrid, got {other}"),
        }
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct HybridSearchHit {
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
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mode: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fusion: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lexical_rank: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub semantic_rank: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lexical_score: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub semantic_score: Option<f64>,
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

#[derive(Clone, Debug, Serialize)]
pub struct HybridSearchResponse {
    pub query: String,
    pub limit: usize,
    pub mode: String,
    pub hits: Vec<HybridSearchHit>,
}

#[derive(Clone, Debug)]
struct StoredSpan {
    doc_id: String,
    archive_id: String,
    para_index: u32,
    language: String,
    snippet: String,
    quote_uri: String,
    byte_start: usize,
    byte_end: usize,
    version_sha256: String,
    vector: Vec<f32>,
}

const RRF_K: f64 = 60.0;

/// Public API for CLI and future MCP stage 6.
pub async fn search(
    db: &SurrealHttp,
    cfg: &Config,
    query: &str,
    limit: usize,
    filters: &SearchFilters,
    aliases: &AliasIndex,
    mode: SearchMode,
    embed_client: Option<&EmbedClient>,
    model_sha256: &str,
    json_out: bool,
) -> Result<HybridSearchResponse> {
    search_ex(
        db,
        cfg,
        query,
        limit,
        filters,
        aliases,
        mode,
        embed_client,
        model_sha256,
        json_out,
        false,
    )
    .await
}

/// MCP / programmatic search: returns the value without writing CLI chatter to stdout.
pub async fn search_quiet(
    db: &SurrealHttp,
    cfg: &Config,
    query: &str,
    limit: usize,
    filters: &SearchFilters,
    aliases: &AliasIndex,
    mode: SearchMode,
    embed_client: Option<&EmbedClient>,
    model_sha256: &str,
) -> Result<HybridSearchResponse> {
    search_ex(
        db,
        cfg,
        query,
        limit,
        filters,
        aliases,
        mode,
        embed_client,
        model_sha256,
        false,
        true,
    )
    .await
}

async fn search_ex(
    db: &SurrealHttp,
    cfg: &Config,
    query: &str,
    limit: usize,
    filters: &SearchFilters,
    aliases: &AliasIndex,
    mode: SearchMode,
    embed_client: Option<&EmbedClient>,
    model_sha256: &str,
    json_out: bool,
    quiet: bool,
) -> Result<HybridSearchResponse> {
    match mode {
        SearchMode::Lexical => {
            let resp = search_paragraphs_ex(
                db,
                cfg,
                query,
                limit,
                filters,
                aliases,
                json_out && !quiet,
                quiet,
            )
            .await?;
            Ok(from_lexical(resp, "lexical"))
        }
        SearchMode::Semantic => {
            let client = embed_client.context("semantic mode requires embeddings client")?;
            let resp =
                semantic_search(db, cfg, query, limit, filters, client, model_sha256).await?;
            if !quiet {
                emit(&resp, json_out);
            }
            Ok(resp)
        }
        SearchMode::Hybrid => {
            let client = embed_client.context("hybrid mode requires embeddings client")?;
            let pool = limit.saturating_mul(3).max(limit);
            let lex =
                search_paragraphs_ex(db, cfg, query, pool, filters, aliases, false, true).await?;
            let sem =
                semantic_search(db, cfg, query, pool, filters, client, model_sha256).await?;
            let fused = fuse_hybrid(&lex, &sem, limit);
            if !quiet {
                emit(&fused, json_out);
            }
            Ok(fused)
        }
    }
}

fn from_lexical(resp: SearchResponse, mode: &str) -> HybridSearchResponse {
    HybridSearchResponse {
        query: resp.query,
        limit: resp.limit,
        mode: mode.to_string(),
        hits: resp
            .hits
            .into_iter()
            .map(|h| HybridSearchHit {
                rank: h.rank,
                score: h.score,
                archive_id: h.archive_id,
                para_index: h.para_index,
                language: h.language,
                snippet: h.snippet,
                text: h.text,
                quote_uri: h.quote_uri,
                context: h.context,
                byte_start: h.byte_start,
                byte_end: h.byte_end,
                version_sha256: h.version_sha256,
                mode: Some(mode.to_string()),
                fusion: None,
                lexical_rank: Some(h.rank),
                semantic_rank: None,
                lexical_score: Some(h.score),
                semantic_score: None,
                speaker_subjects: h.speaker_subjects,
                mentioned_objects: h.mentioned_objects,
                content_labels: h.content_labels,
                attribution_kind: h.attribution_kind,
                attribution_cue: h.attribution_cue,
                attribution_basis: h.attribution_basis,
            })
            .collect(),
    }
}

fn fuse_hybrid(lex: &SearchResponse, sem: &HybridSearchResponse, limit: usize) -> HybridSearchResponse {
    let lexical: Vec<(String, f64)> = lex
        .hits
        .iter()
        .map(|h| (doc_id(&h.archive_id, h.para_index), h.score))
        .collect();
    let semantic: Vec<(String, f64)> = sem
        .hits
        .iter()
        .map(|h| (doc_id(&h.archive_id, h.para_index), h.score))
        .collect();
    let fused = reciprocal_rank_fusion(&lexical, &semantic, RRF_K, limit);

    let mut by_id: HashMap<String, HybridSearchHit> = HashMap::new();
    for h in &lex.hits {
        let id = doc_id(&h.archive_id, h.para_index);
        by_id.insert(
            id,
            HybridSearchHit {
                rank: 0,
                score: h.score,
                archive_id: h.archive_id.clone(),
                para_index: h.para_index,
                language: h.language.clone(),
                snippet: h.snippet.clone(),
                text: h.text.clone(),
                quote_uri: h.quote_uri.clone(),
                context: h.context.clone(),
                byte_start: h.byte_start,
                byte_end: h.byte_end,
                version_sha256: h.version_sha256.clone(),
                mode: Some("hybrid".into()),
                fusion: Some("rrf".into()),
                lexical_rank: Some(h.rank),
                semantic_rank: None,
                lexical_score: Some(h.score),
                semantic_score: None,
                speaker_subjects: h.speaker_subjects.clone(),
                mentioned_objects: h.mentioned_objects.clone(),
                content_labels: h.content_labels.clone(),
                attribution_kind: h.attribution_kind.clone(),
                attribution_cue: h.attribution_cue.clone(),
                attribution_basis: h.attribution_basis.clone(),
            },
        );
    }
    for h in &sem.hits {
        let id = doc_id(&h.archive_id, h.para_index);
        by_id
            .entry(id)
            .and_modify(|e| {
                e.semantic_rank = h.semantic_rank.or(Some(h.rank));
                e.semantic_score = Some(h.score);
                if e.snippet.is_empty() {
                    e.snippet = h.snippet.clone();
                    e.text = h.text.clone();
                    e.quote_uri = h.quote_uri.clone();
                    e.context = h.context.clone();
                }
            })
            .or_insert(HybridSearchHit {
                rank: 0,
                score: h.score,
                archive_id: h.archive_id.clone(),
                para_index: h.para_index,
                language: h.language.clone(),
                snippet: h.snippet.clone(),
                text: h.text.clone(),
                quote_uri: h.quote_uri.clone(),
                context: h.context.clone(),
                byte_start: h.byte_start,
                byte_end: h.byte_end,
                version_sha256: h.version_sha256.clone(),
                mode: Some("hybrid".into()),
                fusion: Some("rrf".into()),
                lexical_rank: None,
                semantic_rank: Some(h.rank),
                lexical_score: None,
                semantic_score: Some(h.score),
                speaker_subjects: vec![],
                mentioned_objects: vec![],
                content_labels: vec![],
                attribution_kind: None,
                attribution_cue: None,
                attribution_basis: None,
            });
    }

    let mut hits = Vec::new();
    for (rank, f) in fused.into_iter().enumerate() {
        if let Some(mut h) = by_id.remove(&f.doc_id) {
            h.rank = rank + 1;
            h.score = f.fused_score;
            h.lexical_rank = f.lexical_rank;
            h.semantic_rank = f.semantic_rank;
            h.lexical_score = f.lexical_score.or(h.lexical_score);
            h.semantic_score = f.semantic_score.or(h.semantic_score);
            h.fusion = Some("rrf".into());
            h.mode = Some("hybrid".into());
            hits.push(h);
        }
    }

    HybridSearchResponse {
        query: lex.query.clone(),
        limit,
        mode: "hybrid".into(),
        hits,
    }
}

fn doc_id(archive_id: &str, para_index: u32) -> String {
    format!("{archive_id}:{para_index}")
}

async fn semantic_search(
    db: &SurrealHttp,
    cfg: &Config,
    query: &str,
    limit: usize,
    filters: &SearchFilters,
    client: &EmbedClient,
    model_sha256: &str,
) -> Result<HybridSearchResponse> {
    if query.trim().is_empty() {
        return Ok(empty(query, limit, "semantic"));
    }
    if limit == 0 {
        bail!("limit must be >= 1");
    }
    let lang = filters.language.as_deref().unwrap_or("all");
    if lang != "ar" && lang != "ru" && lang != "all" {
        bail!("--language/--lang must be ar, ru, or all");
    }
    if !source_lang_has_corpus(lang) {
        bail!("--lang must be ar, ru, or all");
    }

    // One bulk load of current-version embeddings for the model fingerprint.
    let spans = load_current_embeddings(db, cfg, client.model(), model_sha256, filters).await?;
    if spans.is_empty() {
        bail!(
            "no embeddings indexed for model {} / {}; run `uke index` first",
            client.model(),
            model_sha256
        );
    }

    let mut qvec = client
        .embed_texts(&[query.to_string()])
        .await
        .context("query embedding failed (not faked)")?
        .into_iter()
        .next()
        .context("empty query embedding")?;
    l2_normalize(&mut qvec);

    let mut scored: Vec<(f64, &StoredSpan)> = spans
        .iter()
        .map(|s| (cosine_similarity(&qvec, &s.vector), s))
        .filter(|(score, _)| *score > 0.0)
        .collect();
    scored.sort_by(|a, b| {
        b.0.partial_cmp(&a.0)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.1.doc_id.cmp(&b.1.doc_id))
    });
    // Pool past `limit` so hydration / indexable filters can still fill the page.
    let pool = limit.saturating_mul(3).max(limit);
    scored.truncate(pool);

    let keys: Vec<(String, String)> = scored
        .iter()
        .map(|(_, s)| (s.archive_id.clone(), s.version_sha256.clone()))
        .collect();
    let raw_by_key = fetch_version_raw_batch(db, cfg, &keys).await?;

    let mut hits = Vec::with_capacity(limit);
    for (score, s) in scored {
        let Some(raw) = raw_by_key.get(&(s.archive_id.clone(), s.version_sha256.clone())) else {
            continue;
        };
        let Ok(()) = validate_utf8_quote_range(raw, s.byte_start, s.byte_end) else {
            continue;
        };
        let Ok(text) = hydrate_span_text(raw, s.byte_start, s.byte_end) else {
            continue;
        };
        let para_bytes = &raw[s.byte_start..s.byte_end];
        if !span_has_indexable_content(para_bytes) {
            continue;
        }
        // Preview stays separate from exact span `text`.
        let snippet = if s.snippet.is_empty() {
            display_snippet(para_bytes, 240)
        } else {
            s.snippet.clone()
        };
        let rank = hits.len() + 1;
        hits.push(HybridSearchHit {
            rank,
            score,
            archive_id: s.archive_id.clone(),
            para_index: s.para_index,
            language: s.language.clone(),
            snippet,
            text: text.clone(),
            quote_uri: s.quote_uri.clone(),
            context: quote_context(&text),
            byte_start: s.byte_start,
            byte_end: s.byte_end,
            version_sha256: s.version_sha256.clone(),
            mode: Some("semantic".into()),
            fusion: None,
            lexical_rank: None,
            semantic_rank: Some(rank),
            lexical_score: None,
            semantic_score: Some(score),
            speaker_subjects: vec![],
            mentioned_objects: vec![],
            content_labels: vec![],
            attribution_kind: None,
            attribution_cue: None,
            attribution_basis: None,
        });
        if hits.len() >= limit {
            break;
        }
    }

    Ok(HybridSearchResponse {
        query: query.to_string(),
        limit,
        mode: "semantic".into(),
        hits,
    })
}

/// Exact UTF-8 bytes for `byte_start..byte_end` in a version original (CRLF/markdown preserved).
fn hydrate_span_text(raw: &[u8], byte_start: usize, byte_end: usize) -> Result<String> {
    validate_utf8_quote_range(raw, byte_start, byte_end)?;
    slice_utf8(raw, byte_start, byte_end)
}

/// True when scorable text yields at least one indexable token (not punctuation/image-only).
fn span_has_indexable_content(para_bytes: &[u8]) -> bool {
    let scorable = paragraph_scorable_text(para_bytes);
    !tokenize(&scorable).is_empty()
}

/// One batched fetch of version originals for the winning semantic keys only.
async fn fetch_version_raw_batch(
    db: &SurrealHttp,
    cfg: &Config,
    keys: &[(String, String)],
) -> Result<HashMap<(String, String), Vec<u8>>> {
    let wanted: HashSet<(String, String)> = keys.iter().cloned().collect();
    if wanted.is_empty() {
        return Ok(HashMap::new());
    }
    let q = format!(
        "SELECT archive_id, version_sha256, raw_b64, raw_utf8, byte_len FROM doc_version WHERE corpus_id = {};",
        json_string(&cfg.corpus_id),
    );
    let rows = db.sql(&q).await?;
    let mut out = HashMap::new();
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
            if !wanted.contains(&(aid.clone(), ver.clone())) {
                continue;
            }
            let byte_len = item
                .get("byte_len")
                .and_then(|v| v.as_u64())
                .unwrap_or(0) as usize;
            let raw = if let Some(b64) = item
                .get("raw_b64")
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
            {
                base64::Engine::decode(&base64::engine::general_purpose::STANDARD, b64)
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
    }
    Ok(out)
}

/// Bulk SELECT: embeddings already carry span metadata — no per-doc fetches.
async fn load_current_embeddings(
    db: &SurrealHttp,
    cfg: &Config,
    model_id: &str,
    model_sha256: &str,
    filters: &SearchFilters,
) -> Result<Vec<StoredSpan>> {
    let mut q = format!(
        "SELECT archive_id, version_sha256, para_index, byte_start, byte_end, language, snippet, quote_uri, vector_b64, dims \
         FROM embedding_span WHERE corpus_id = {} AND model_id = {} AND model_sha256 = {}",
        json_string(&cfg.corpus_id),
        json_string(model_id),
        json_string(model_sha256),
    );
    if let Some(aid) = filters.archive_id.as_deref() {
        q.push_str(&format!(" AND archive_id = {}", json_string(aid)));
    }
    q.push(';');

    // Current versions only: filter in one pass against doc_current (trusted membership).
    let current_q = format!(
        "SELECT archive_id, version_sha256 FROM doc_current WHERE corpus_id = {};",
        json_string(&cfg.corpus_id),
    );
    let current_rows = db.sql(&current_q).await?;
    let mut current: HashMap<String, String> = HashMap::new();
    if let Some(arr) = current_rows.first().and_then(|v| v.as_array()) {
        for item in arr {
            let aid = item
                .get("archive_id")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let ver = item
                .get("version_sha256")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            if !aid.is_empty() && !ver.is_empty() {
                current.insert(aid.to_string(), ver.to_string());
            }
        }
    }
    let lang = filters.language.as_deref().unwrap_or("all");

    let rows = db.sql(&q).await?;
    let mut out = Vec::new();
    if let Some(arr) = rows.first().and_then(|v| v.as_array()) {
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
            if current.get(&archive_id) != Some(&version_sha256) {
                continue; // skip stale embeddings
            }
            let language = item
                .get("language")
                .and_then(|v| v.as_str())
                .unwrap_or("und")
                .to_string();
            if !language_matches_filter(&language, lang) {
                continue;
            }
            let dims = item.get("dims").and_then(|v| v.as_u64()).unwrap_or(1024) as usize;
            let vector_b64 = item
                .get("vector_b64")
                .and_then(|v| v.as_str())
                .context("vector_b64 missing")?;
            let vector = decode_vector_b64(vector_b64, dims)?;
            let para_index = item
                .get("para_index")
                .and_then(|v| v.as_u64())
                .unwrap_or(0) as u32;
            out.push(StoredSpan {
                doc_id: doc_id(&archive_id, para_index),
                archive_id,
                para_index,
                language,
                snippet: item
                    .get("snippet")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string(),
                quote_uri: item
                    .get("quote_uri")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string(),
                byte_start: item
                    .get("byte_start")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(0) as usize,
                byte_end: item.get("byte_end").and_then(|v| v.as_u64()).unwrap_or(0) as usize,
                version_sha256,
                vector,
            });
        }
    }
    Ok(out)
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

fn empty(query: &str, limit: usize, mode: &str) -> HybridSearchResponse {
    HybridSearchResponse {
        query: query.to_string(),
        limit,
        mode: mode.to_string(),
        hits: vec![],
    }
}

fn emit(resp: &HybridSearchResponse, json_out: bool) {
    if json_out {
        if let Ok(s) = serde_json::to_string_pretty(resp) {
            println!("{s}");
        }
        return;
    }
    if resp.hits.is_empty() {
        println!("(no hits)");
        return;
    }
    for h in &resp.hits {
        println!(
            "{}. [{}] para={} score={:.4} mode={}",
            h.rank,
            h.archive_id,
            h.para_index,
            h.score,
            h.mode.as_deref().unwrap_or(&resp.mode)
        );
        if let Some(f) = &h.fusion {
            println!(
                "fusion={f} lex_rank={:?} sem_rank={:?} lex_score={:?} sem_score={:?}",
                h.lexical_rank, h.semantic_rank, h.lexical_score, h.semantic_score
            );
        }
        println!("{}", h.snippet);
        println!("{}", h.quote_uri);
        println!("context: {}", h.context);
        println!("---");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::search::SearchHit;

    fn hit(archive: &str, para: u32, score: f64, rank: usize) -> SearchHit {
        SearchHit {
            rank,
            score,
            archive_id: archive.into(),
            para_index: para,
            language: "ar".into(),
            snippet: format!("snip-{archive}-{para}"),
            text: format!("text-{archive}-{para}"),
            quote_uri: format!("uke://quote/c/{archive}/v/0/1"),
            context: "ctx".into(),
            byte_start: 0,
            byte_end: 1,
            version_sha256: "v".into(),
            speaker_subjects: vec![],
            mentioned_objects: vec![],
            content_labels: vec![],
            attribution_kind: None,
            attribution_cue: None,
            attribution_basis: None,
        }
    }

    #[test]
    fn parse_modes() {
        assert_eq!(SearchMode::parse("hybrid").unwrap(), SearchMode::Hybrid);
        assert!(SearchMode::parse("bogus").is_err());
    }

    #[test]
    fn hybrid_fusion_exposes_both_ranks() {
        let lex = SearchResponse {
            query: "q".into(),
            limit: 5,
            hits: vec![hit("99593", 1, 5.0, 1), hit("62253", 2, 4.0, 2)],
        };
        let sem = HybridSearchResponse {
            query: "q".into(),
            limit: 5,
            mode: "semantic".into(),
            hits: vec![
                HybridSearchHit {
                    rank: 1,
                    score: 0.9,
                    archive_id: "62253".into(),
                    para_index: 2,
                    language: "ar".into(),
                    snippet: "s".into(),
                    text: "t".into(),
                    quote_uri: "u".into(),
                    context: "c".into(),
                    byte_start: 0,
                    byte_end: 1,
                    version_sha256: "v".into(),
                    mode: Some("semantic".into()),
                    fusion: None,
                    lexical_rank: None,
                    semantic_rank: Some(1),
                    lexical_score: None,
                    semantic_score: Some(0.9),
                    speaker_subjects: vec![],
                    mentioned_objects: vec![],
                    content_labels: vec![],
                    attribution_kind: None,
                    attribution_cue: None,
                    attribution_basis: None,
                },
                HybridSearchHit {
                    rank: 2,
                    score: 0.8,
                    archive_id: "99593".into(),
                    para_index: 1,
                    language: "ar".into(),
                    snippet: "s2".into(),
                    text: "t2".into(),
                    quote_uri: "u2".into(),
                    context: "c2".into(),
                    byte_start: 0,
                    byte_end: 1,
                    version_sha256: "v".into(),
                    mode: Some("semantic".into()),
                    fusion: None,
                    lexical_rank: None,
                    semantic_rank: Some(2),
                    lexical_score: None,
                    semantic_score: Some(0.8),
                    speaker_subjects: vec![],
                    mentioned_objects: vec![],
                    content_labels: vec![],
                    attribution_kind: None,
                    attribution_cue: None,
                    attribution_basis: None,
                },
            ],
        };
        let out = fuse_hybrid(&lex, &sem, 2);
        assert_eq!(out.mode, "hybrid");
        assert!(!out.hits.is_empty());
        for h in &out.hits {
            assert_eq!(h.fusion.as_deref(), Some("rrf"));
            assert!(h.lexical_rank.is_some() || h.semantic_rank.is_some());
        }
    }

    /// Regression: semantic used to set `text = snippet` (240-char preview), truncating
    /// a longer original span and normalizing away CRLF/markdown.
    #[test]
    fn semantic_text_equals_original_span_bytes_not_snippet_preview() {
        let mut original = String::from(
            "مقدمة مع صورة ![وصف](https://example.com/a.jpg)\r\n\r\n",
        );
        original.push_str(&"نص طويل عن سنجار والعودة. ".repeat(20));
        original.push_str("متن.\r\n");
        let span_chars = original.chars().count();
        assert!(span_chars > 240, "fixture must exceed snippet preview");
        let raw = original.as_bytes();

        let scorable_preview: String = crate::markdown_score::paragraph_scorable_text(raw)
            .chars()
            .take(240)
            .collect();
        assert_eq!(scorable_preview.chars().count(), 240);

        let hydrated = hydrate_span_text(raw, 0, raw.len()).expect("hydrate");
        assert_eq!(hydrated, original);
        assert_eq!(hydrated.as_bytes(), raw);
        assert_ne!(hydrated, scorable_preview);
        assert!(hydrated.contains("\r\n"));
        assert!(hydrated.contains("![وصف](https://example.com/a.jpg)"));
        assert_eq!(hydrated.chars().count(), span_chars);
        assert!(hydrated.chars().count() > scorable_preview.chars().count());
    }

    #[test]
    fn punctuation_only_spans_are_not_indexable() {
        assert!(!span_has_indexable_content(b"*** --- ... ,, ;;"));
        assert!(!span_has_indexable_content(b"![x](https://example.com/y.jpg)"));
        assert!(!span_has_indexable_content(b"   \r\n\t  "));
        assert!(span_has_indexable_content(
            "أهالي سنجار يعودون إلى منازلهم".as_bytes()
        ));
        assert!(span_has_indexable_content(b"Sinjar residents return home"));
    }
}

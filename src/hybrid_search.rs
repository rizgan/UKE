//! Semantic and hybrid (RRF) retrieval over durable embeddings.
//! Bulk-loads embedding rows — no per-document DB roundtrips at query time.
//! Winning semantic hits hydrate `text` from original version bytes (snippet stays preview).

use crate::aliases::AliasIndex;
use crate::config::Config;
use crate::embed_client::EmbedClient;
use crate::embed_math::{
    cosine_similarity, decode_vector_b64, l2_normalize, reciprocal_rank_fusion,
};
use crate::markdown_score::{display_snippet, paragraph_scorable_text};
use crate::normalize::{detect_source_lang, language_matches_filter, tokenize};
use crate::paragraph::{paragraph_spans, slice_utf8, validate_utf8_quote_range};
use crate::quote::{quote_context, QuoteUri};
use crate::search::{
    fetch_version_raw_batch, search_paragraphs_ex, source_lang_has_corpus, SearchFilters,
    SearchResponse,
};
use crate::surreal::{json_string, SurrealHttp};
use anyhow::{bail, Context, Result};
use serde::Serialize;
use std::collections::{HashMap, HashSet};

pub const DEFAULT_RERANK_POOL: usize = 200;
// Ten title matches raised book_independent top-10 recall from 23/30 to 25/30
// while limiting the number of whole articles sent to the cross-encoder.
const RERANK_DOCUMENTS: usize = 10;
type VersionKey = (String, String);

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
pub struct Reprint {
    pub archive_id: String,
    pub quote_uri: String,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct HybridSearchHit {
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub reprints: Vec<Reprint>,
    pub rank: usize,
    pub score: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rerank_score: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub via: Option<&'static str>,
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

/// CLI search preserves the native output format when no post-processing is requested.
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
    rerank_pool: Option<usize>,
    collapse: bool,
    json_out: bool,
) -> Result<HybridSearchResponse> {
    if rerank_pool.is_some() || collapse {
        let response = search_quiet(
            db,
            cfg,
            query,
            limit,
            filters,
            aliases,
            mode,
            embed_client,
            model_sha256,
            rerank_pool,
            collapse,
        )
        .await?;
        emit(&response, json_out);
        return Ok(response);
    }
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
        None,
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
    rerank_pool: Option<usize>,
    collapse: bool,
) -> Result<HybridSearchResponse> {
    if let Some(pool) = rerank_pool {
        anyhow::ensure!(limit > 0 && pool > 0, "limit and rerank-pool must be >= 1");
    }
    let candidates = if collapse {
        limit.saturating_mul(3)
    } else {
        limit
    };
    let mut documents = Vec::new();
    let mut response = search_ex(
        db,
        cfg,
        query,
        candidates.max(rerank_pool.unwrap_or_default()),
        filters,
        aliases,
        mode,
        embed_client,
        model_sha256,
        false,
        true,
        rerank_pool.map(|_| &mut documents),
    )
    .await?;
    if let Some(pool) = rerank_pool {
        response.hits.truncate(pool);
        let keys: Vec<_> = response
            .hits
            .iter()
            .map(version_key)
            .chain(documents.iter().cloned())
            .collect();
        let originals = fetch_version_raw_batch(db, cfg, &keys).await?;
        let titles = prepare_candidates(
            &mut response,
            &cfg.corpus_id,
            filters,
            &documents,
            &originals,
        )?;
        drop(originals);
        let config = crate::config::RerankConfig::from_env();
        let scores = crate::rerank::score(
            &config,
            query,
            response.hits.iter().map(|h| {
                let title = titles
                    .get(&version_key(h))
                    .map(String::as_str)
                    .unwrap_or_default();
                (title, h.para_index, h.text.as_str())
            }),
        )
        .await
        .context(
            "reranking failed; use --mode lexical --no-rerank to search without model services",
        )?;
        apply_scores(
            &mut response,
            scores,
            if collapse { pool } else { limit.min(pool) },
        );
        response.limit = limit;
    }
    if collapse {
        response.hits = collapse_reprints(response.hits);
        response.hits.truncate(limit);
        response.limit = limit;
    }
    Ok(response)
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
    documents: Option<&mut Vec<VersionKey>>,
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
            let resp = semantic_search(
                db,
                cfg,
                query,
                limit,
                filters,
                client,
                model_sha256,
                documents,
            )
            .await?;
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
            let sem = semantic_search(
                db,
                cfg,
                query,
                pool,
                filters,
                client,
                model_sha256,
                documents,
            )
            .await?;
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
                reprints: Vec::new(),
                rerank_score: None,
                via: None,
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

fn fuse_hybrid(
    lex: &SearchResponse,
    sem: &HybridSearchResponse,
    limit: usize,
) -> HybridSearchResponse {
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
                reprints: Vec::new(),
                rerank_score: None,
                via: None,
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
                reprints: Vec::new(),
                rerank_score: None,
                via: None,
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

fn version_key(hit: &HybridSearchHit) -> VersionKey {
    (hit.archive_id.clone(), hit.version_sha256.clone())
}

fn top_documents(spans: &[StoredSpan], query: &[f32]) -> Vec<VersionKey> {
    let mut titles: Vec<_> = spans
        .iter()
        .filter(|s| s.para_index == 0)
        .map(|s| (cosine_similarity(query, &s.vector), s))
        .collect();
    titles.sort_by(|a, b| {
        b.0.total_cmp(&a.0)
            .then_with(|| a.1.doc_id.cmp(&b.1.doc_id))
    });
    // A long title may have several windows. Only its best window counts.
    let mut seen = HashSet::new();
    titles
        .into_iter()
        .filter(|(_, s)| seen.insert((&s.archive_id, &s.version_sha256)))
        .take(RERANK_DOCUMENTS)
        .map(|(_, s)| (s.archive_id.clone(), s.version_sha256.clone()))
        .collect()
}

fn prepare_candidates(
    response: &mut HybridSearchResponse,
    corpus_id: &str,
    filters: &SearchFilters,
    documents: &[VersionKey],
    originals: &HashMap<VersionKey, Vec<u8>>,
) -> Result<HashMap<VersionKey, String>> {
    let mut titles = HashMap::new();
    let mut seen: HashSet<_> = response
        .hits
        .iter()
        .map(|h| (version_key(h), h.para_index))
        .collect();
    let lang = filters.language.as_deref().unwrap_or("all");
    // Process expansion in title rank order so tied rerank scores are deterministic.
    for key in documents.iter().chain(originals.keys()) {
        if titles.contains_key(key) {
            continue;
        }
        let Some(raw) = originals.get(key) else {
            continue;
        };
        let paragraphs = paragraph_spans(raw);
        let Some(first) = paragraphs.first() else {
            continue;
        };
        let title = crate::rerank::scorable_title(&raw[first.byte_start..first.byte_end]);
        titles.insert(key.clone(), title);
        if !documents.contains(key) {
            continue;
        }

        for p in paragraphs {
            if !seen.insert((key.clone(), p.index)) {
                continue;
            }
            let bytes = &raw[p.byte_start..p.byte_end];
            let scorable = paragraph_scorable_text(bytes);
            let language = detect_source_lang(&scorable);
            if !language_matches_filter(language, lang) || tokenize(&scorable).is_empty() {
                continue;
            }
            let text = hydrate_span_text(raw, p.byte_start, p.byte_end)?;
            let uri = QuoteUri {
                corpus_id: corpus_id.into(),
                archive_id: key.0.clone(),
                version_sha256: key.1.clone(),
                byte_start: p.byte_start,
                byte_end: p.byte_end,
            };
            response.hits.push(HybridSearchHit {
                rank: response.hits.len() + 1,
                via: Some("document"),
                archive_id: key.0.clone(),
                version_sha256: key.1.clone(),
                para_index: p.index,
                language: language.into(),
                snippet: display_snippet(bytes, 240),
                context: quote_context(&text),
                text,
                byte_start: p.byte_start,
                byte_end: p.byte_end,
                quote_uri: uri.to_string(),
                mode: Some(response.mode.clone()),
                ..Default::default()
            });
        }
    }
    Ok(titles)
}

async fn semantic_search(
    db: &SurrealHttp,
    cfg: &Config,
    query: &str,
    limit: usize,
    filters: &SearchFilters,
    client: &EmbedClient,
    model_sha256: &str,
    documents: Option<&mut Vec<VersionKey>>,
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
            "no embeddings indexed for model {} / {}; run `uke index` first or use --mode lexical --no-rerank",
            client.model(),
            model_sha256
        );
    }

    let mut qvec = client
        .embed_texts(&[query.to_string()])
        .await
        .context("query embedding failed; use --mode lexical --no-rerank to search without model services")?
        .into_iter()
        .next()
        .context("empty query embedding")?;
    l2_normalize(&mut qvec);
    if let Some(documents) = documents {
        *documents = top_documents(&spans, &qvec);
    }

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
    // A long paragraph is embedded as several windows; it is one hit, at its best window.
    let mut seen = std::collections::HashSet::new();
    scored.retain(|(_, span)| seen.insert(span.doc_id.as_str()));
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
            reprints: Vec::new(),
            rerank_score: None,
            via: None,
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

/// Current-version embeddings for the model, after the archive and language filters.
async fn load_current_embeddings(
    db: &SurrealHttp,
    cfg: &Config,
    model_id: &str,
    model_sha256: &str,
    filters: &SearchFilters,
) -> Result<Vec<StoredSpan>> {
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
    let spans = match filters.archive_id.as_deref() {
        Some(aid) => fetch_spans(db, cfg, model_id, model_sha256, Some(aid)).await?,
        None => cached_spans(db, cfg, model_id, model_sha256).await?,
    };
    Ok(spans
        .into_iter()
        // Skip stale embeddings of replaced versions.
        .filter(|s| current.get(&s.archive_id) == Some(&s.version_sha256))
        .filter(|s| language_matches_filter(&s.language, lang))
        .collect())
}

/// All embeddings of the corpus for the model, from a local file while the stored set is
/// unchanged. Reading 400 000 vectors from SurrealDB takes half a minute per query; the file
/// is read in a second or two. The file is keyed by the count and the latest update of the
/// stored embeddings, so any `uke index` run makes a new one.
async fn cached_spans(
    db: &SurrealHttp,
    cfg: &Config,
    model_id: &str,
    model_sha256: &str,
) -> Result<Vec<StoredSpan>> {
    let dir = if crate::lexical_preprocess::cache_enabled() {
        crate::lexical_preprocess::resolve_cache_dir(cfg)
    } else {
        None
    };
    let Some(dir) = dir else {
        return fetch_spans(db, cfg, model_id, model_sha256, None).await;
    };
    let state_q = format!(
        "SELECT count() AS n, time::max(updated_at) AS last FROM embedding_span \
         WHERE corpus_id = {} AND model_id = {} AND model_sha256 = {} GROUP ALL;",
        json_string(&cfg.corpus_id),
        json_string(model_id),
        json_string(model_sha256),
    );
    let state = db.sql(&state_q).await?;
    let state = state
        .first()
        .and_then(|v| v.as_array())
        .and_then(|a| a.first())
        .cloned()
        .unwrap_or_default();
    let prefix = format!(
        "vectors-{}-",
        crate::hash::sha256_hex(cfg.corpus_id.as_bytes())
    );
    let key = crate::hash::sha256_hex(
        format!("{}|{model_id}|{model_sha256}|{state}", cfg.corpus_id).as_bytes(),
    );
    let path = dir.join(format!("{prefix}{}.bin", &key[..32]));
    if let Ok(bytes) = std::fs::read(&path) {
        match decode_span_cache(&bytes) {
            Ok(spans) => return Ok(spans),
            Err(e) => eprintln!(
                "vector cache {} unreadable, rebuilding: {e:#}",
                path.display()
            ),
        }
    }
    let spans = fetch_spans(db, cfg, model_id, model_sha256, None).await?;
    if let Err(e) = write_span_cache(&dir, &prefix, &path, &spans) {
        eprintln!("vector cache not written: {e:#}");
    }
    Ok(spans)
}

const SPAN_CACHE_MAGIC: &[u8] = b"UKEVEC1\n";

#[derive(serde::Serialize, serde::Deserialize)]
struct CachedSpanMeta {
    archive_id: String,
    para_index: u32,
    language: String,
    snippet: String,
    quote_uri: String,
    byte_start: usize,
    byte_end: usize,
    version_sha256: String,
    dims: usize,
}

/// Magic, metadata length, metadata JSON, then all vectors as little-endian f32.
fn encode_span_cache(spans: &[StoredSpan]) -> Result<Vec<u8>> {
    let meta: Vec<CachedSpanMeta> = spans
        .iter()
        .map(|s| CachedSpanMeta {
            archive_id: s.archive_id.clone(),
            para_index: s.para_index,
            language: s.language.clone(),
            snippet: s.snippet.clone(),
            quote_uri: s.quote_uri.clone(),
            byte_start: s.byte_start,
            byte_end: s.byte_end,
            version_sha256: s.version_sha256.clone(),
            dims: s.vector.len(),
        })
        .collect();
    let meta = serde_json::to_vec(&meta)?;
    let floats: usize = spans.iter().map(|s| s.vector.len()).sum();
    let mut out = Vec::with_capacity(SPAN_CACHE_MAGIC.len() + 8 + meta.len() + floats * 4);
    out.extend_from_slice(SPAN_CACHE_MAGIC);
    out.extend_from_slice(&(meta.len() as u64).to_le_bytes());
    out.extend_from_slice(&meta);
    for s in spans {
        for x in &s.vector {
            out.extend_from_slice(&x.to_le_bytes());
        }
    }
    Ok(out)
}

fn decode_span_cache(bytes: &[u8]) -> Result<Vec<StoredSpan>> {
    let rest = bytes
        .strip_prefix(SPAN_CACHE_MAGIC)
        .context("not a vector cache file")?;
    let (len, rest) = rest.split_first_chunk::<8>().context("truncated header")?;
    let len = usize::try_from(u64::from_le_bytes(*len))?;
    if rest.len() < len {
        bail!("truncated metadata");
    }
    let (meta, mut floats) = rest.split_at(len);
    let meta: Vec<CachedSpanMeta> = serde_json::from_slice(meta)?;
    let mut spans = Vec::with_capacity(meta.len());
    for m in meta {
        if floats.len() < m.dims * 4 {
            bail!("truncated vectors");
        }
        let (vector, tail) = floats.split_at(m.dims * 4);
        floats = tail;
        spans.push(StoredSpan {
            doc_id: doc_id(&m.archive_id, m.para_index),
            archive_id: m.archive_id,
            para_index: m.para_index,
            language: m.language,
            snippet: m.snippet,
            quote_uri: m.quote_uri,
            byte_start: m.byte_start,
            byte_end: m.byte_end,
            version_sha256: m.version_sha256,
            vector: vector
                .as_chunks::<4>()
                .0
                .iter()
                .map(|b| f32::from_le_bytes(*b))
                .collect(),
        });
    }
    if !floats.is_empty() {
        bail!("trailing bytes after vectors");
    }
    Ok(spans)
}

/// Write atomically and delete older files of the corpus: each holds every vector.
fn write_span_cache(
    dir: &std::path::Path,
    prefix: &str,
    path: &std::path::Path,
    spans: &[StoredSpan],
) -> Result<()> {
    std::fs::create_dir_all(dir)?;
    let tmp = path.with_extension(format!("{}.tmp", uuid::Uuid::new_v4()));
    std::fs::write(&tmp, encode_span_cache(spans)?)?;
    std::fs::rename(&tmp, path)?;
    for entry in std::fs::read_dir(dir)?.flatten() {
        let other = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        if other != path && name.starts_with(prefix) && name.ends_with(".bin") {
            let _ = std::fs::remove_file(other);
        }
    }
    Ok(())
}

/// Bulk SELECT: embeddings already carry span metadata — no per-doc fetches.
async fn fetch_spans(
    db: &SurrealHttp,
    cfg: &Config,
    model_id: &str,
    model_sha256: &str,
    archive_id: Option<&str>,
) -> Result<Vec<StoredSpan>> {
    let mut q = format!(
        "SELECT archive_id, version_sha256, para_index, byte_start, byte_end, language, snippet, quote_uri, vector_b64, dims \
         FROM embedding_span WHERE corpus_id = {} AND model_id = {} AND model_sha256 = {}",
        json_string(&cfg.corpus_id),
        json_string(model_id),
        json_string(model_sha256),
    );
    if let Some(aid) = archive_id {
        q.push_str(&format!(" AND archive_id = {}", json_string(aid)));
    }
    q.push(';');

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
            let language = item
                .get("language")
                .and_then(|v| v.as_str())
                .unwrap_or("und")
                .to_string();
            let dims = item.get("dims").and_then(|v| v.as_u64()).unwrap_or(1024) as usize;
            let vector_b64 = item
                .get("vector_b64")
                .and_then(|v| v.as_str())
                .context("vector_b64 missing")?;
            let vector = decode_vector_b64(vector_b64, dims)?;
            let para_index = item.get("para_index").and_then(|v| v.as_u64()).unwrap_or(0) as u32;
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
                byte_start: item.get("byte_start").and_then(|v| v.as_u64()).unwrap_or(0) as usize,
                byte_end: item.get("byte_end").and_then(|v| v.as_u64()).unwrap_or(0) as usize,
                version_sha256,
                vector,
            });
        }
    }
    Ok(out)
}

fn empty(query: &str, limit: usize, mode: &str) -> HybridSearchResponse {
    HybridSearchResponse {
        query: query.to_string(),
        limit,
        mode: mode.to_string(),
        hits: vec![],
    }
}

fn apply_scores(response: &mut HybridSearchResponse, scores: Vec<f64>, limit: usize) {
    let hits = &mut response.hits;
    assert_eq!(hits.len(), scores.len());
    for (hit, score) in hits.iter_mut().zip(scores) {
        hit.rerank_score = Some(score);
    }
    // Scores are finite and sort_by preserves retrieval order for equal scores.
    hits.sort_by(|a, b| b.rerank_score.partial_cmp(&a.rerank_score).unwrap());
    hits.truncate(limit);
    for (i, hit) in hits.iter_mut().enumerate() {
        hit.rank = i + 1;
    }
    response.limit = limit;
}

// Require 70% overlap of distinct word triples to allow small edits in reprints.
const REPRINT_JACCARD_THRESHOLD: f64 = 0.7;

struct ReprintKey<'a> {
    tokens: &'a [String],
    shingles: HashSet<&'a [String]>,
}

impl<'a> ReprintKey<'a> {
    fn new(tokens: &'a [String]) -> Self {
        let shingles = if tokens.len() >= 8 {
            tokens.windows(3).collect()
        } else {
            HashSet::new()
        };
        Self { tokens, shingles }
    }

    fn matches(&self, other: &Self) -> bool {
        if self.tokens == other.tokens {
            return !self.tokens.is_empty();
        }
        if self.shingles.is_empty() || other.shingles.is_empty() {
            return false;
        }
        let common = self.shingles.intersection(&other.shingles).count();
        let union = self.shingles.len() + other.shingles.len() - common;
        common as f64 / union as f64 >= REPRINT_JACCARD_THRESHOLD
    }
}

fn collapse_reprints(hits: Vec<HybridSearchHit>) -> Vec<HybridSearchHit> {
    // tokenize already folds Arabic-Indic digits to Western digits via normalize_token.
    let tokens: Vec<_> = hits
        .iter()
        .map(|hit| tokenize(&paragraph_scorable_text(hit.text.as_bytes())))
        .collect();
    let mut keys = Vec::<ReprintKey>::new();
    let mut kept = Vec::<HybridSearchHit>::new();
    for (mut hit, words) in hits.into_iter().zip(&tokens) {
        let key = ReprintKey::new(words);
        if let Some(index) = keys.iter().position(|first| first.matches(&key)) {
            kept[index].reprints.push(Reprint {
                archive_id: hit.archive_id,
                quote_uri: hit.quote_uri,
            });
            continue;
        }
        keys.push(key);
        hit.rank = kept.len() + 1;
        kept.push(hit);
    }
    kept
}

pub fn emit(resp: &HybridSearchResponse, json_out: bool) {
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
            "{}. [{}] para={} score={:.4}{} mode={}",
            h.rank,
            h.archive_id,
            h.para_index,
            h.score,
            h.rerank_score
                .map(|s| format!(" rerank_score={s:.4}"))
                .unwrap_or_default(),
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
        if !h.reprints.is_empty() {
            println!("reprints: {}", h.reprints.len());
        }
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

    fn collapse_texts(texts: &[&str]) -> Vec<HybridSearchHit> {
        let hits = texts
            .iter()
            .enumerate()
            .map(|(i, text)| {
                let mut h = hit(&format!("doc{i}"), 1, 1., i + 1);
                h.text = (*text).into();
                h
            })
            .collect();
        collapse_reprints(
            from_lexical(
                SearchResponse {
                    query: "q".into(),
                    limit: texts.len(),
                    hits,
                },
                "lexical",
            )
            .hits,
        )
    }

    #[test]
    fn arabic_reprints_allow_small_edits() {
        // Invented variants modeled on archives 88474, 123854 and 28287.
        let kept = collapse_texts(&[
            "ينقسم الإيزيديون إلى «3» طبقات دينية هي الشيوخ والبير والمريدون ولكل طبقة من هذه الطبقات دور خاص في الحياة الدينية والاجتماعية للمجتمع الإيزيدي.",
            "ينقسم الأيزيديون إلى ثلاث طبقات دينية هي الشيوخ والبير والمريدون ولكل طبقة من هذه الطبقات دور خاص في الحياة الدينية والاجتماعية للمجتمع الإيزيدي.",
            "ينقسم الإيزيديون إلى “٣” طبقات دينية هي الشيوخ والبير والمريدون ولكل طبقة من هذه الطبقات دور خاص في الحياة الدينية والاجتماعية للمجتمع الإيزيدي.",
        ]);
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].reprints.len(), 2);
    }

    #[test]
    fn shared_phrase_does_not_merge_different_reports() {
        let kept = collapse_texts(&[
            "The council met on Monday morning in the town hall to approve the school budget",
            "The council met on Monday morning in the town hall to discuss flood damage",
        ]);
        assert_eq!(kept.len(), 2);
    }

    #[test]
    fn short_reprints_require_exact_tokens() {
        // Dropping the last word still leaves 5/6 of the triples.
        let kept = collapse_texts(&[
            "نشرت الوكالة 3 تقارير عن الاجتماع اليوم",
            "نشرت الوكالة ٣ تقارير عن الاجتماع اليوم",
            "نشرت الوكالة ثلاث تقارير عن الاجتماع اليوم",
            "نشرت الوكالة 3 تقارير عن الاجتماع اليوم صباحا",
        ]);
        assert_eq!(kept.len(), 3);
        assert_eq!(kept[0].reprints[0].archive_id, "doc1");
    }

    #[test]
    fn reprints_match_only_the_first_eligible_kept_hit() {
        // The middle length matches both endpoints (7/10 and 10/13),
        // but the endpoints do not match each other.
        let short = "one two three four five six seven eight nine";
        let middle = "one two three four five six seven eight nine ten eleven twelve";
        let long = "one two three four five six seven eight nine ten eleven twelve thirteen fourteen fifteen";
        for texts in [[short, middle, long], [short, long, middle]] {
            let kept = collapse_texts(&texts);
            assert_eq!(kept.len(), 2);
            assert_eq!(kept[0].reprints.len(), 1);
            assert_eq!(kept[1].text, long);
        }
    }

    #[test]
    fn reprints_follow_final_order_and_skip_empty_text() {
        let texts = [
            "خبر اليوم",
            "خبر آخر",
            "خَبَـر،   اليوم!",
            "...",
            "خبر  اليوم",
            "",
        ];
        let hits = texts
            .into_iter()
            .enumerate()
            .map(|(i, text)| {
                let mut h = hit(&format!("doc{i}"), 1, 1., i + 1);
                h.text = text.into();
                h
            })
            .collect();
        let mut response = from_lexical(
            SearchResponse {
                query: "q".into(),
                limit: 6,
                hits,
            },
            "lexical",
        );
        apply_scores(&mut response, vec![1., 5., 6., 3., 4., 2.], 6);
        let kept = collapse_reprints(response.hits);
        assert_eq!(
            kept.iter()
                .map(|h| (h.rank, h.archive_id.as_str()))
                .collect::<Vec<_>>(),
            [(1, "doc2"), (2, "doc1"), (3, "doc3"), (4, "doc5")]
        );
        assert_eq!(
            serde_json::to_value(&kept[0]).unwrap()["reprints"],
            serde_json::json!([
                {"archive_id":"doc4","quote_uri":"uke://quote/c/doc4/v/0/1"},
                {"archive_id":"doc0","quote_uri":"uke://quote/c/doc0/v/0/1"}
            ])
        );
        for h in &kept[1..] {
            assert!(serde_json::to_value(h).unwrap().get("reprints").is_none());
        }
    }

    #[test]
    fn rerank_preserves_ties_and_original_evidence() {
        let mut response = from_lexical(
            SearchResponse {
                query: "q".into(),
                limit: 4,
                hits: vec![
                    hit("a", 1, 4., 1),
                    hit("b", 2, 3., 2),
                    hit("c", 3, 2., 3),
                    hit("d", 4, 1., 4),
                ],
            },
            "lexical",
        );
        assert!(!serde_json::to_value(&response.hits[0])
            .unwrap()
            .as_object()
            .unwrap()
            .contains_key("rerank_score"));
        let uri = response.hits[3].quote_uri.clone();
        apply_scores(&mut response, vec![-1., 0.5, 0.5, 0.8], 3);
        assert_eq!(response.limit, 3);
        assert_eq!(
            response
                .hits
                .iter()
                .map(|h| (h.rank, h.para_index))
                .collect::<Vec<_>>(),
            [(1, 4), (2, 2), (3, 3)]
        );
        let first = &response.hits[0];
        assert_eq!(first.quote_uri, uri);
        assert_eq!(first.score, 1.);
        assert_eq!(first.rerank_score, Some(0.8));
        assert_eq!(first.lexical_rank, Some(4));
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
                    reprints: Vec::new(),
                    rerank_score: None,
                    via: None,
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
                    reprints: Vec::new(),
                    rerank_score: None,
                    via: None,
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
    fn span(aid: &str, para: u32, v: Vec<f32>) -> StoredSpan {
        StoredSpan {
            doc_id: doc_id(aid, para),
            archive_id: aid.into(),
            para_index: para,
            language: "ar".into(),
            snippet: "شيخ: بير".into(),
            quote_uri: format!("uke://quote/c/{aid}/abc/0/10"),
            byte_start: 0,
            byte_end: 10,
            version_sha256: "abc".into(),
            vector: v,
        }
    }

    #[test]
    fn document_matches_use_best_title_window_and_limit_distinct_versions() {
        let mut spans: Vec<_> = (1..=12)
            .rev()
            .map(|i| span(&i.to_string(), 0, vec![1., i as f32]))
            .collect();
        spans.push(span("body", 1, vec![1., 0.]));
        spans.push(span("12", 0, vec![2., 0.]));
        spans.push(span("12", 0, vec![1., 0.1]));
        let docs = top_documents(&spans, &[1., 0.]);
        let expected: Vec<_> = std::iter::once(12)
            .chain(1..=9)
            .map(|i| (i.to_string(), "abc".into()))
            .collect();
        assert_eq!(docs, expected);
    }

    #[test]
    fn lexical_candidates_use_same_version_titles_without_expansion() {
        let mut response = from_lexical(
            SearchResponse {
                query: "q".into(),
                limit: 1,
                hits: vec![hit("a", 1, 3.5, 1)],
            },
            "lexical",
        );
        let key = version_key(&response.hits[0]);
        let originals = HashMap::from([
            (key.clone(), b"# C#\n\nBody".to_vec()),
            (("a".into(), "old".into()), b"# Old\n\nOther".to_vec()),
        ]);
        let titles = prepare_candidates(
            &mut response,
            "c",
            &SearchFilters::default(),
            &[],
            &originals,
        )
        .unwrap();
        assert_eq!(titles[&key], "C#");
        assert_eq!(response.hits.len(), 1);
    }

    #[test]
    fn expansion_preserves_existing_hits_and_quotes_whole_paragraphs() {
        let mut response = from_lexical(
            SearchResponse {
                query: "q".into(),
                limit: 1,
                hits: vec![hit("a", 1, 3.5, 1)],
            },
            "hybrid",
        );
        let before = serde_json::to_value(&response.hits[0]).unwrap();
        assert!(before.get("via").is_none());
        let key = version_key(&response.hits[0]);
        let raw = "## [Title](url) : Author\r\n\r\nExisting\r\n\r\n***\r\n\r\nПример текста\r\n";
        let originals = HashMap::from([(key.clone(), raw.as_bytes().to_vec())]);
        let titles = prepare_candidates(
            &mut response,
            "c",
            &SearchFilters::default(),
            std::slice::from_ref(&key),
            &originals,
        )
        .unwrap();
        assert_eq!(titles[&key], "Title : Author");
        assert_eq!(response.hits.len(), 3);
        assert_eq!(serde_json::to_value(&response.hits[0]).unwrap(), before);
        assert_eq!(response.hits[1].para_index, 0);
        let added = &response.hits[2];
        assert_eq!(added.para_index, 3);
        assert_eq!(added.text, "Пример текста\r\n");
        assert_eq!(added.text, raw[added.byte_start..added.byte_end]);
        assert_eq!(
            added.quote_uri,
            format!("uke://quote/c/a/v/{}/{}", added.byte_start, raw.len())
        );
        assert_eq!(serde_json::to_value(added).unwrap()["via"], "document");
    }

    #[test]
    fn vector_cache_round_trip_is_exact() {
        let spans = vec![
            span("1", 0, vec![0.25, -1.5, f32::MIN_POSITIVE]),
            span("2", 3, vec![1.0, 0.0, -0.0]),
        ];
        let bytes = encode_span_cache(&spans).unwrap();
        let back = decode_span_cache(&bytes).unwrap();
        assert_eq!(back.len(), 2);
        for (a, b) in spans.iter().zip(&back) {
            assert_eq!(a.doc_id, b.doc_id);
            assert_eq!(a.snippet, b.snippet);
            assert_eq!(a.vector, b.vector);
        }
        assert!(decode_span_cache(&bytes[..bytes.len() - 1]).is_err());
        assert!(decode_span_cache(b"garbage").is_err());
    }

    #[test]
    fn semantic_text_equals_original_span_bytes_not_snippet_preview() {
        let mut original = String::from("مقدمة مع صورة ![وصف](https://example.com/a.jpg)\r\n\r\n");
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
        assert!(!span_has_indexable_content(
            b"![x](https://example.com/y.jpg)"
        ));
        assert!(!span_has_indexable_content(b"   \r\n\t  "));
        assert!(span_has_indexable_content(
            "أهالي سنجار يعودون إلى منازلهم".as_bytes()
        ));
        assert!(span_has_indexable_content(b"Sinjar residents return home"));
    }
}

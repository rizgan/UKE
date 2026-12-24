//! Durable BGE-M3 paragraph embeddings: batch index + resume.

use crate::config::Config;
use crate::embed_client::{EmbedClient, DEFAULT_EMBED_DIMS};
use crate::embed_math::{encode_vector_b64, l2_normalize, EmbeddingKey};
use crate::hash::sha256_hex;
use crate::markdown_score::paragraph_scorable_text;
use crate::normalize::detect_source_lang;
use crate::paragraph::floor_utf8_boundary;
use crate::surreal::{json_string, SurrealHttp};
use anyhow::{bail, Context, Result};
use base64::Engine;
use serde::Serialize;
use std::collections::HashMap;
use std::time::{Duration, Instant};
use uuid::Uuid;

#[derive(Clone, Debug)]
pub struct IndexOptions {
    pub archive_id: Option<String>,
    /// Only these archives, e.g. the ones a chapter needs first.
    pub archives: Option<Vec<String>>,
    pub run_id: Option<String>,
    pub batch_size: usize,
    pub force: bool,
}

#[derive(Clone, Debug, Serialize)]
pub struct IndexReport {
    pub run_id: String,
    pub model_id: String,
    pub model_sha256: String,
    pub dims: usize,
    pub processed: usize,
    pub skipped: usize,
    pub embedded: usize,
    pub failed: usize,
}

/// Longest span embedded as one vector. Longer paragraphs (whole articles written without blank
/// lines exist in real corpora) are embedded as consecutive windows: BGE-M3 reads at most 8192
/// tokens, and one vector for a long text matches nothing in it well.
const MAX_SPAN_BYTES: usize = 6000;

/// Byte ranges to embed for one paragraph: the paragraph itself or consecutive windows of at most
/// [`MAX_SPAN_BYTES`], cut at a line end, a sentence end or a space when there is one.
fn embedding_windows(raw: &[u8], start: usize, end: usize) -> Vec<(usize, usize)> {
    let end = end.min(raw.len());
    let mut windows = Vec::new();
    let mut pos = start;
    while pos < end {
        while pos < end && raw[pos].is_ascii_whitespace() {
            pos += 1;
        }
        if pos >= end {
            break;
        }
        if end - pos <= MAX_SPAN_BYTES {
            windows.push((pos, end));
            break;
        }
        let limit = floor_utf8_boundary(raw, pos + MAX_SPAN_BYTES);
        let floor = pos + MAX_SPAN_BYTES / 2;
        let cut_after = |pred: &dyn Fn(&[u8], usize) -> bool| {
            (floor..limit).rev().find(|&i| pred(raw, i)).map(|i| i + 1)
        };
        let cut = cut_after(&|b, i| b[i] == b'\n')
            .or_else(|| cut_after(&|b, i| b[i] == b' ' && i > 0 && is_sentence_end(&b[..i])))
            .or_else(|| cut_after(&|b, i| b[i] == b' '))
            .unwrap_or(limit);
        windows.push((pos, cut));
        pos = cut;
    }
    windows
}

fn is_sentence_end(before: &[u8]) -> bool {
    [".", "!", "?", "؟", "…"]
        .iter()
        .any(|mark| before.ends_with(mark.as_bytes()))
}

#[derive(Clone, Debug)]
struct SpanJob {
    archive_id: String,
    version_sha256: String,
    para_index: u32,
    byte_start: usize,
    byte_end: usize,
    language: String,
    text: String,
    text_sha256: String,
    snippet: String,
}

fn format_progress(total: usize, embedded: usize, failed: usize, elapsed: Duration) -> String {
    let done = embedded + failed;
    let percent = if total == 0 {
        0.0
    } else {
        100.0 * done as f64 / total as f64
    };
    let counts = format!(
        "index: {done}/{total} spans ({percent:.1}%), embedded {embedded}, failed {failed}"
    );
    if done == 0 || elapsed.is_zero() {
        return counts;
    }
    let rate = done as f64 / elapsed.as_secs_f64();
    let minutes = (total.saturating_sub(done) as f64 / rate / 60.0).round() as u64;
    format!(
        "{counts}, {rate:.1} spans/s, about {} h {} min left",
        minutes / 60,
        minutes % 60
    )
}

/// Index current-version paragraphs for the selected corpus (`doc_current` membership).
pub async fn index_corpus(
    db: &SurrealHttp,
    cfg: &Config,
    client: &EmbedClient,
    model_sha256: &str,
    opts: &IndexOptions,
) -> Result<IndexReport> {
    if opts.batch_size == 0 {
        bail!("batch_size must be >= 1");
    }
    if client.expected_dims() != DEFAULT_EMBED_DIMS {
        bail!(
            "misconfigured embedding dims: expected {}, got {}",
            DEFAULT_EMBED_DIMS,
            client.expected_dims()
        );
    }
    client
        .validate_endpoint()
        .await
        .context("embedding endpoint validation")?;

    let run_id = opts
        .run_id
        .clone()
        .unwrap_or_else(|| Uuid::new_v4().to_string());
    let model_id = client.model().to_string();

    log_run(db, cfg, &run_id, &model_id, model_sha256, "running", None).await?;

    let mut currents = db
        .fetch_current_versions(&cfg.corpus_id, opts.archive_id.as_deref())
        .await?;
    if let Some(wanted) = &opts.archives {
        let wanted: std::collections::HashSet<&str> = wanted.iter().map(String::as_str).collect();
        currents.retain(|(aid, _)| wanted.contains(aid.as_str()));
        if currents.is_empty() {
            bail!(
                "none of the listed archives is in doc_current for corpus {}",
                cfg.corpus_id
            );
        }
    }
    let subset = opts.archive_id.is_some() || opts.archives.is_some();
    if currents.is_empty() {
        if let Some(want) = opts.archive_id.as_deref() {
            bail!(
                "archive_id {want} is not in doc_current for corpus {}",
                cfg.corpus_id
            );
        }
        bail!("no current document versions to index (import first)");
    }

    // Bulk-load current originals + spans.
    let (raw_by_key, paras) = load_current_index_inputs(db, cfg, &currents, subset).await?;
    let mut jobs = Vec::new();
    for p in paras {
        let Some(raw) = raw_by_key.get(&(p.archive_id.clone(), p.version_sha256.clone())) else {
            continue;
        };
        for (byte_start, byte_end) in embedding_windows(raw, p.byte_start, p.byte_end) {
            let scorable = paragraph_scorable_text(&raw[byte_start..byte_end]);
            if scorable.trim().is_empty() {
                continue;
            }
            let snippet: String = scorable.chars().take(240).collect();
            let language = detect_source_lang(&scorable).to_string();
            jobs.push(SpanJob {
                archive_id: p.archive_id.clone(),
                version_sha256: p.version_sha256.clone(),
                para_index: p.para_index,
                byte_start,
                byte_end,
                language,
                text_sha256: sha256_hex(scorable.as_bytes()),
                text: scorable,
                snippet,
            });
        }
    }

    let existing = load_existing_meta(db, cfg, &model_id, model_sha256, &currents).await?;

    let mut skipped = 0usize;
    let mut to_embed: Vec<SpanJob> = Vec::new();
    let mut to_relabel: Vec<SpanJob> = Vec::new();
    let mut jobs_record_ids = std::collections::HashSet::new();
    for job in jobs {
        let key = EmbeddingKey {
            corpus_id: cfg.corpus_id.clone(),
            archive_id: job.archive_id.clone(),
            version_sha256: job.version_sha256.clone(),
            byte_start: job.byte_start,
            byte_end: job.byte_end,
            model_id: model_id.clone(),
            model_sha256: model_sha256.to_string(),
        };
        jobs_record_ids.insert(key.record_id());
        let fingerprint = format!("{}:{}", key.record_id(), job.text_sha256);
        if !opts.force {
            if let Some(prev) = existing.get(&fingerprint) {
                if prev.language != job.language {
                    // Prior builds hard-coded language=ar — repair metadata without re-embed.
                    to_relabel.push(job);
                } else {
                    skipped += 1;
                }
                continue;
            }
        }
        to_embed.push(job);
    }

    let wanted: std::collections::HashSet<String> = jobs_record_ids;
    let stale: Vec<&String> = existing
        .values()
        .filter(|meta| meta.current && !wanted.contains(&meta.record_id))
        .map(|meta| &meta.record_id)
        .collect();
    for chunk in stale.chunks(500) {
        let ids = chunk
            .iter()
            .map(|id| format!("embedding_span:`{id}`"))
            .collect::<Vec<_>>()
            .join(", ");
        db.sql(&format!("DELETE {ids};")).await?;
    }
    if !stale.is_empty() {
        eprintln!(
            "index: removed {} vectors of spans that are no longer embedded",
            stale.len()
        );
    }

    for job in &to_relabel {
        relabel_span_language(db, cfg, client, model_sha256, job).await?;
        skipped += 1; // counted as resume skip (no new embedding)
    }

    let mut embedded = 0usize;
    let mut failed = 0usize;
    let mut processed = 0usize;

    let started = Instant::now();
    let mut last_progress = started;
    if !to_embed.is_empty() {
        eprintln!("{}", format_progress(to_embed.len(), 0, 0, Duration::ZERO));
    }
    for chunk in to_embed.chunks(opts.batch_size) {
        let texts: Vec<String> = chunk.iter().map(|j| j.text.clone()).collect();
        match client.embed_texts(&texts).await {
            Ok(vectors) => {
                for (job, mut vec) in chunk.iter().zip(vectors) {
                    processed += 1;
                    l2_normalize(&mut vec);
                    let wait = std::time::Duration::from_secs(120);
                    let persisted = crate::surreal::retry_unreachable(db, wait, || {
                        persist_span(db, cfg, client, model_sha256, job, &vec)
                    });
                    match persisted.await {
                        Ok(()) => embedded += 1,
                        Err(e) => {
                            failed += 1;
                            eprintln!("index persist {}:{}: {e:#}", job.archive_id, job.para_index);
                        }
                    }
                }
            }
            Err(e) => {
                // Do not invent vectors — abort; never persist placeholder embeddings.
                let msg = format!("{e:#}");
                let pending = chunk.len();
                log_run(
                    db,
                    cfg,
                    &run_id,
                    &model_id,
                    model_sha256,
                    "failed",
                    Some(&format!("batch of {pending} failed: {msg}")),
                )
                .await
                .ok();
                bail!("embeddings batch failed (not faked): {msg}");
            }
        }
        if last_progress.elapsed() >= Duration::from_secs(30) {
            eprintln!(
                "{}",
                format_progress(to_embed.len(), embedded, failed, started.elapsed())
            );
            last_progress = Instant::now();
        }
    }

    let status = if failed > 0 { "failed" } else { "completed" };
    log_run(db, cfg, &run_id, &model_id, model_sha256, status, None).await?;

    Ok(IndexReport {
        run_id,
        model_id,
        model_sha256: model_sha256.to_string(),
        dims: client.expected_dims(),
        processed: processed + skipped,
        skipped,
        embedded,
        failed,
    })
}

async fn persist_span(
    db: &SurrealHttp,
    cfg: &Config,
    client: &EmbedClient,
    model_sha256: &str,
    job: &SpanJob,
    vector: &[f32],
) -> Result<()> {
    let key = EmbeddingKey {
        corpus_id: cfg.corpus_id.clone(),
        archive_id: job.archive_id.clone(),
        version_sha256: job.version_sha256.clone(),
        byte_start: job.byte_start,
        byte_end: job.byte_end,
        model_id: client.model().to_string(),
        model_sha256: model_sha256.to_string(),
    };
    let rid = format!("embedding_span:`{}`", key.record_id());
    let vector_b64 = encode_vector_b64(vector);
    let quote_uri = format!(
        "uke://quote/{}/{}/{}/{}/{}",
        cfg.corpus_id, job.archive_id, job.version_sha256, job.byte_start, job.byte_end
    );
    let q = format!(
        "UPSERT {rid} SET \
            corpus_id = $corpus_id, \
            archive_id = $archive_id, \
            version_sha256 = $version_sha256, \
            para_index = $para_index, \
            byte_start = $byte_start, \
            byte_end = $byte_end, \
            language = $language, \
            model_id = $model_id, \
            model_sha256 = $model_sha256, \
            dims = $dims, \
            text_sha256 = $text_sha256, \
            snippet = <string> encoding::base64::decode($snippet), \
            quote_uri = $quote_uri, \
            vector_b64 = $vector_b64, \
            updated_at = time::now();"
    );
    db.sql_var(
        &q,
        serde_json::json!({
            "corpus_id": cfg.corpus_id,
            "archive_id": job.archive_id,
            "version_sha256": job.version_sha256,
            "para_index": job.para_index,
            "byte_start": job.byte_start,
            "byte_end": job.byte_end,
            "language": job.language,
            "model_id": client.model(),
            "model_sha256": model_sha256,
            "dims": client.expected_dims() as i64,
            "text_sha256": job.text_sha256,
            "snippet": crate::surreal::text_var(&job.snippet),
            "quote_uri": quote_uri,
            "vector_b64": vector_b64,
        }),
    )
    .await?;
    Ok(())
}

async fn log_run(
    db: &SurrealHttp,
    cfg: &Config,
    run_id: &str,
    model_id: &str,
    model_sha256: &str,
    status: &str,
    message: Option<&str>,
) -> Result<()> {
    let rid = format!("embedding_run:`{}`", run_id);
    let finished = if status == "running" {
        "NONE"
    } else {
        "time::now()"
    };
    let msg_sql = match message {
        Some(m) => format!("message = {},", json_string(m)),
        None => "message = NONE,".to_string(),
    };
    let q = format!(
        "UPSERT {rid} SET \
            run_id = {}, \
            corpus_id = {}, \
            model_id = {}, \
            model_sha256 = {}, \
            status = {}, \
            {msg_sql} \
            updated_at = time::now(), \
            started_at = time::now(), \
            finished_at = {finished};",
        json_string(run_id),
        json_string(&cfg.corpus_id),
        json_string(model_id),
        json_string(model_sha256),
        json_string(status),
    );
    db.sql(&q).await?;
    Ok(())
}

#[derive(Clone, Debug)]
struct ExistingSpanMeta {
    language: String,
    record_id: String,
    /// Belongs to a current version of a document being indexed now.
    current: bool,
}

async fn load_existing_meta(
    db: &SurrealHttp,
    cfg: &Config,
    model_id: &str,
    model_sha256: &str,
    currents: &[(String, String)],
) -> Result<HashMap<String, ExistingSpanMeta>> {
    let current: std::collections::HashSet<(&str, &str)> = currents
        .iter()
        .map(|(a, v)| (a.as_str(), v.as_str()))
        .collect();
    let q = format!(
        "SELECT archive_id, version_sha256, byte_start, byte_end, text_sha256, language \
         FROM embedding_span WHERE corpus_id = {} AND model_id = {} AND model_sha256 = {};",
        json_string(&cfg.corpus_id),
        json_string(model_id),
        json_string(model_sha256),
    );
    let rows = db.sql(&q).await?;
    let mut map = HashMap::new();
    if let Some(arr) = rows.first().and_then(|v| v.as_array()) {
        for item in arr {
            let archive_id = item
                .get("archive_id")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let version_sha256 = item
                .get("version_sha256")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let byte_start = item.get("byte_start").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
            let byte_end = item.get("byte_end").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
            let text_sha256 = item
                .get("text_sha256")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let language = item
                .get("language")
                .and_then(|v| v.as_str())
                .unwrap_or("ar")
                .to_string();
            let key = EmbeddingKey {
                corpus_id: cfg.corpus_id.clone(),
                archive_id: archive_id.to_string(),
                version_sha256: version_sha256.to_string(),
                byte_start,
                byte_end,
                model_id: model_id.to_string(),
                model_sha256: model_sha256.to_string(),
            };
            map.insert(
                format!("{}:{}", key.record_id(), text_sha256),
                ExistingSpanMeta {
                    language,
                    record_id: key.record_id(),
                    current: current.contains(&(archive_id, version_sha256)),
                },
            );
        }
    }
    Ok(map)
}

async fn relabel_span_language(
    db: &SurrealHttp,
    cfg: &Config,
    client: &EmbedClient,
    model_sha256: &str,
    job: &SpanJob,
) -> Result<()> {
    let key = EmbeddingKey {
        corpus_id: cfg.corpus_id.clone(),
        archive_id: job.archive_id.clone(),
        version_sha256: job.version_sha256.clone(),
        byte_start: job.byte_start,
        byte_end: job.byte_end,
        model_id: client.model().to_string(),
        model_sha256: model_sha256.to_string(),
    };
    let rid = format!("embedding_span:`{}`", key.record_id());
    let q = format!(
        "UPDATE {rid} SET language = {}, updated_at = time::now();",
        json_string(&job.language),
    );
    db.sql(&q).await?;
    Ok(())
}

struct IndexPara {
    archive_id: String,
    version_sha256: String,
    para_index: u32,
    byte_start: usize,
    byte_end: usize,
}

async fn load_current_index_inputs(
    db: &SurrealHttp,
    cfg: &Config,
    currents: &[(String, String)],
    subset: bool,
) -> Result<(HashMap<(String, String), Vec<u8>>, Vec<IndexPara>)> {
    let current_map: HashMap<String, String> = currents.iter().cloned().collect();
    // A subset reads only its own documents: the whole corpus may be hundreds of megabytes.
    let ids: Vec<&str> = currents.iter().map(|(aid, _)| aid.as_str()).collect();
    let only = if subset {
        " AND archive_id IN $ids"
    } else {
        ""
    };
    let ver_q = format!(
        "SELECT archive_id, version_sha256, raw_b64, raw_utf8, byte_len FROM doc_version WHERE corpus_id = {}{only};",
        json_string(&cfg.corpus_id),
    );
    let ver_rows = db
        .sql_var(&ver_q, serde_json::json!({ "ids": ids }))
        .await?;
    let mut raw_by_key = HashMap::new();
    if let Some(arr) = ver_rows.first().and_then(|v| v.as_array()) {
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
            if current_map.get(&aid) != Some(&ver) {
                continue;
            }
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
            raw_by_key.insert((aid, ver), raw);
        }
    }

    let para_q = format!(
        "SELECT archive_id, version_sha256, para_index, byte_start, byte_end FROM paragraph WHERE corpus_id = {}{only} ORDER BY archive_id, para_index;",
        json_string(&cfg.corpus_id),
    );
    let para_rows = db
        .sql_var(&para_q, serde_json::json!({ "ids": ids }))
        .await?;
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
            paras.push(IndexPara {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn progress_counts_failed_spans_in_rate_and_remaining_time() {
        assert_eq!(
            format_progress(230_000, 12_359, 1, Duration::from_secs(300)),
            "index: 12360/230000 spans (5.4%), embedded 12359, failed 1, 41.2 spans/s, about 1 h 28 min left"
        );
    }

    #[test]
    fn progress_omits_estimates_without_work_or_elapsed_time() {
        assert_eq!(
            format_progress(10, 0, 0, Duration::from_secs(30)),
            "index: 0/10 spans (0.0%), embedded 0, failed 0"
        );
        assert_eq!(
            format_progress(10, 1, 0, Duration::ZERO),
            "index: 1/10 spans (10.0%), embedded 1, failed 0"
        );
        assert_eq!(
            format_progress(0, 0, 0, Duration::ZERO),
            "index: 0/0 spans (0.0%), embedded 0, failed 0"
        );
    }

    #[test]
    fn index_options_defaults_batch() {
        let o = IndexOptions {
            archive_id: None,
            archives: None,
            run_id: None,
            batch_size: 16,
            force: false,
        };
        assert_eq!(o.batch_size, 16);
    }

    #[test]
    fn short_paragraph_is_one_window() {
        let raw = "  مرحبا بكم".as_bytes();
        assert_eq!(embedding_windows(raw, 0, raw.len()), vec![(2, raw.len())]);
    }

    #[test]
    fn long_paragraph_is_cut_into_windows_at_sentence_ends() {
        let sentence = "قال الشيخ إن الزواج بين الطبقات محرم. ";
        let raw = sentence.repeat(1000);
        let raw = raw.as_bytes();
        let windows = embedding_windows(raw, 0, raw.len());
        assert!(windows.len() > 1);
        assert_eq!(windows.first().unwrap().0, 0);
        assert_eq!(windows.last().unwrap().1, raw.len());
        for pair in windows.windows(2) {
            assert_eq!(pair[0].1, pair[1].0, "windows are contiguous");
        }
        for &(start, end) in &windows {
            assert!(end - start <= MAX_SPAN_BYTES);
            let text = std::str::from_utf8(&raw[start..end]).expect("cut on char boundary");
            if end < raw.len() {
                assert!(
                    text.ends_with(". "),
                    "cut after a sentence: {:?}",
                    &text[text.len() - 20..]
                );
            }
        }
    }

    #[test]
    fn text_without_spaces_is_cut_on_char_boundaries() {
        let raw = "ب".repeat(10_000);
        let raw = raw.as_bytes();
        let windows = embedding_windows(raw, 0, raw.len());
        assert_eq!(windows.last().unwrap().1, raw.len());
        for &(start, end) in &windows {
            assert!(std::str::from_utf8(&raw[start..end]).is_ok());
        }
    }

    #[test]
    fn span_language_from_scorable_text_not_hardcoded() {
        let ar = detect_source_lang("خطة لبناء 100 منزل في سنجار");
        let ru = detect_source_lang("План построить 100 домов в Синджаре");
        assert_eq!(ar, "ar");
        assert_eq!(ru, "ru");
        assert_ne!(ar, "ru");
    }
}

//! Stage 6 — durable Russian chapter drafts, coverage, claim-status audit,
//! and precise dependency invalidation when claims/sources change.

use crate::config::Config;
use crate::import_doc;
use crate::paragraph;
use crate::quote::QuoteUri;
use crate::surreal::{json_string, SurrealHttp};
use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use uuid::Uuid;

pub const COVERAGE_SUPPORTED: &str = "supported";
pub const COVERAGE_DISPUTED: &str = "disputed";
pub const COVERAGE_UNANSWERED: &str = "unanswered";

pub const SENTENCE_SOURCE_BACKED: &str = "source_backed";
pub const SENTENCE_INTERPRETATION: &str = "analyst_interpretation";
pub const SENTENCE_CONFLICT: &str = "conflict_note";

pub const REVIEW_CURRENT: &str = "current";
pub const REVIEW_NEEDS_REVIEW: &str = "needs_review";
pub const REVIEW_HISTORICAL: &str = "historical";

pub const CLAIM_STATUSES: &[&str] = &["candidate", "accepted", "rejected", "disputed"];

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum RefKind {
    Quote,
    Claim,
    Event,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct EvidenceRef {
    pub kind: RefKind,
    /// quote_uri | candidate_id | event_id
    pub id: String,
    /// supports | conflicts | illustrates
    pub role: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[allow(dead_code)]
pub struct ChapterSentence {
    pub sentence_id: String,
    pub chapter_id: String,
    pub corpus_id: String,
    pub ordinal: i64,
    pub text_ru: String,
    pub kind: String,
    pub review_status: String,
    pub refs: Vec<EvidenceRef>,
    pub superseded_by: Option<String>,
    pub created_at: Option<String>,
    pub updated_at: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[allow(dead_code)]
pub struct CoverageRecord {
    pub question_id: String,
    pub corpus_id: String,
    pub chapter_id: Option<String>,
    pub question_text: String,
    pub status: String,
    pub justification: String,
    /// analyst_interpretation | source_conflict | evidence_gap | none
    pub distinction: String,
    pub evidence_refs: Vec<EvidenceRef>,
    pub updated_at: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
#[allow(dead_code)]
pub struct ClaimStatusDecision {
    pub decision_id: String,
    pub corpus_id: String,
    pub candidate_id: String,
    pub from_status: String,
    pub to_status: String,
    pub note: Option<String>,
    pub actor: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct RenderedChapter {
    pub chapter_id: String,
    pub title: String,
    pub sentences: Vec<RenderedSentence>,
}

#[derive(Clone, Debug, Serialize)]
pub struct RenderedSentence {
    pub sentence_id: String,
    pub ordinal: i64,
    pub text_ru: String,
    pub kind: String,
    pub review_status: String,
    pub links: Vec<RenderedLink>,
}

#[derive(Clone, Debug, Serialize)]
pub struct RenderedLink {
    pub kind: String,
    pub id: String,
    pub role: String,
    pub href: String,
}

pub fn parse_coverage_status(s: &str) -> Result<&'static str> {
    match s.trim().to_ascii_lowercase().as_str() {
        "supported" => Ok(COVERAGE_SUPPORTED),
        "disputed" => Ok(COVERAGE_DISPUTED),
        "unanswered" => Ok(COVERAGE_UNANSWERED),
        other => bail!("coverage status must be supported|disputed|unanswered, got {other}"),
    }
}

pub fn parse_sentence_kind(s: &str) -> Result<&'static str> {
    match s.trim().to_ascii_lowercase().as_str() {
        "source_backed" => Ok(SENTENCE_SOURCE_BACKED),
        "analyst_interpretation" | "interpretation" => Ok(SENTENCE_INTERPRETATION),
        "conflict_note" | "conflict" => Ok(SENTENCE_CONFLICT),
        other => bail!(
            "sentence kind must be source_backed|analyst_interpretation|conflict_note, got {other}"
        ),
    }
}

pub fn parse_claim_status(s: &str) -> Result<String> {
    let t = s.trim().to_ascii_lowercase();
    if CLAIM_STATUSES.contains(&t.as_str()) {
        Ok(t)
    } else {
        bail!(
            "claim status must be one of {}, got {s}",
            CLAIM_STATUSES.join("|")
        )
    }
}

pub fn refs_to_json(refs: &[EvidenceRef]) -> Result<String> {
    Ok(serde_json::to_string(refs)?)
}

pub fn refs_from_json(raw: &str) -> Result<Vec<EvidenceRef>> {
    if raw.trim().is_empty() {
        return Ok(vec![]);
    }
    Ok(serde_json::from_str(raw)?)
}

/// Pure: which sentence ids depend on a claim id (exact match in refs).
pub fn dependent_sentence_ids_for_claim(
    sentences: &[(String, Vec<EvidenceRef>)],
    candidate_id: &str,
) -> Vec<String> {
    sentences
        .iter()
        .filter(|(_, refs)| {
            refs.iter().any(|r| {
                matches!(r.kind, RefKind::Claim) && r.id == candidate_id
            })
        })
        .map(|(id, _)| id.clone())
        .collect()
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SourceVersionMeta {
    pub archive_id: String,
    pub version_sha256: String,
}

/// Pure: active sentences whose quote/claim/event refs point at a stale version of `archive_id`.
/// When `current_version` is None, any ref tied to the archive is treated as dependent.
pub fn dependent_sentence_ids_for_archive(
    sentences: &[(String, Vec<EvidenceRef>)],
    archive_id: &str,
    claim_meta: &std::collections::HashMap<String, SourceVersionMeta>,
    event_meta: &std::collections::HashMap<String, SourceVersionMeta>,
    current_version: Option<&str>,
) -> Vec<String> {
    let mut out = Vec::new();
    for (sid, refs) in sentences {
        let mut hit = false;
        for r in refs {
            match r.kind {
                RefKind::Quote => {
                    if let Ok(uri) = QuoteUri::parse(&r.id) {
                        if uri.archive_id == archive_id {
                            hit = match current_version {
                                Some(cur) => uri.version_sha256 != cur,
                                None => true,
                            };
                        }
                    }
                }
                RefKind::Claim => {
                    if let Some(m) = claim_meta.get(&r.id) {
                        if m.archive_id == archive_id {
                            hit = match current_version {
                                Some(cur) => m.version_sha256 != cur,
                                None => true,
                            };
                        }
                    }
                }
                RefKind::Event => {
                    if let Some(m) = event_meta.get(&r.id) {
                        if m.archive_id == archive_id {
                            hit = match current_version {
                                Some(cur) => m.version_sha256 != cur,
                                None => true,
                            };
                        }
                    }
                }
            }
            if hit {
                break;
            }
        }
        if hit {
            out.push(sid.clone());
        }
    }
    out
}

/// Deterministic sentence id: corpus-scoped content hash (idempotent replay).
pub fn sentence_content_id(
    corpus_id: &str,
    chapter_id: &str,
    ordinal: i64,
    text_ru: &str,
    kind: &str,
    refs_json: &str,
) -> String {
    let mut h = Sha256::new();
    h.update(corpus_id.as_bytes());
    h.update(b"|");
    h.update(chapter_id.as_bytes());
    h.update(b"|");
    h.update(ordinal.to_string().as_bytes());
    h.update(b"|");
    h.update(kind.as_bytes());
    h.update(b"|");
    h.update(text_ru.as_bytes());
    h.update(b"|");
    h.update(refs_json.as_bytes());
    format!("cs_{}", hex::encode(h.finalize()))
}

fn decision_id() -> String {
    format!("csd_{}", Uuid::new_v4().simple())
}

fn question_id_default(corpus_id: &str, text: &str) -> String {
    let mut h = Sha256::new();
    h.update(corpus_id.as_bytes());
    h.update(b"|");
    h.update(text.as_bytes());
    format!("q_{}", &hex::encode(h.finalize())[..16])
}

/// Coverage evidence rules: supported needs evidence; disputed needs multiple refs; unanswered may be empty.
pub fn validate_coverage_evidence(status: &str, refs: &[EvidenceRef]) -> Result<()> {
    match status {
        s if s == COVERAGE_SUPPORTED => {
            if refs.is_empty() {
                bail!("supported coverage requires at least one evidence ref");
            }
        }
        s if s == COVERAGE_DISPUTED => {
            if refs.len() < 2 {
                bail!("disputed coverage requires multiple incompatible evidence refs");
            }
        }
        s if s == COVERAGE_UNANSWERED => {}
        other => bail!("unknown coverage status for evidence check: {other}"),
    }
    Ok(())
}

const TXN_MAX_ATTEMPTS: u32 = 6;
const TXN_RETRY_BASE_MS: u64 = 40;

fn txn_backoff(attempt: u32) -> std::time::Duration {
    std::time::Duration::from_millis(TXN_RETRY_BASE_MS * (attempt + 1) as u64)
}

fn is_transaction_conflict(err: &anyhow::Error) -> bool {
    let s = format!("{err:#}").to_lowercase();
    s.contains("transaction")
        || s.contains("conflict")
        || s.contains("unique")
        || s.contains("already exists")
}

fn record_id(table: &str, id: &str) -> String {
    let safe = id.replace('`', "");
    format!("{table}:`{safe}`")
}

pub async fn ensure_chapter(
    db: &SurrealHttp,
    cfg: &Config,
    chapter_id: &str,
    title: &str,
) -> Result<()> {
    if chapter_id.trim().is_empty() {
        bail!("chapter_id required");
    }
    let rid = record_id("chapter", &format!("{}_{}", cfg.corpus_id, chapter_id));
    let q = format!(
        "UPSERT {rid} SET chapter_id = {}, corpus_id = {}, title = {}, \
         lang = 'ru', updated_at = time::now(), created_at = time::now();",
        json_string(chapter_id),
        json_string(&cfg.corpus_id),
        json_string(title),
    );
    db.sql(&q).await?;
    Ok(())
}

pub async fn verify_refs(db: &SurrealHttp, cfg: &Config, refs: &[EvidenceRef]) -> Result<()> {
    for r in refs {
        if r.role.trim().is_empty() {
            bail!("evidence ref role required");
        }
        match r.kind {
            RefKind::Quote => {
                let uri = QuoteUri::parse(&r.id).context("invalid quote_uri in refs")?;
                if uri.corpus_id != cfg.corpus_id {
                    bail!(
                        "quote corpus_id {} does not match configured corpus {}",
                        uri.corpus_id,
                        cfg.corpus_id
                    );
                }
                let (raw, byte_len) = import_doc::fetch_version_raw(
                    db,
                    &uri.corpus_id,
                    &uri.archive_id,
                    &uri.version_sha256,
                )
                .await
                .with_context(|| format!("quote version not in corpus: {}", r.id))?;
                uri.validate_against_version(byte_len, &uri.version_sha256)?;
                paragraph::validate_utf8_quote_range(&raw, uri.byte_start, uri.byte_end)?;
            }
            RefKind::Claim => {
                let row = fetch_candidate_row(db, cfg, &r.id)
                    .await
                    .with_context(|| format!("claim/candidate not in corpus: {}", r.id))?;
                let corp = row
                    .get("corpus_id")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                if corp != cfg.corpus_id {
                    bail!("candidate {} belongs to another corpus", r.id);
                }
            }
            RefKind::Event => {
                let q = "SELECT event_id FROM event_fact WHERE corpus_id = $corpus_id AND event_id = $event_id LIMIT 1;";
                let rows = db
                    .sql_var(
                        q,
                        json!({ "corpus_id": cfg.corpus_id, "event_id": r.id }),
                    )
                    .await?;
                let found = rows
                    .first()
                    .and_then(|v| v.as_array())
                    .map(|a| !a.is_empty())
                    .unwrap_or(false);
                if !found {
                    bail!("event not in corpus: {}", r.id);
                }
            }
        }
    }
    Ok(())
}

pub async fn fetch_candidate_row(
    db: &SurrealHttp,
    cfg: &Config,
    candidate_id: &str,
) -> Result<Value> {
    let rows = db
        .sql_var(
            "SELECT * FROM statement_candidate WHERE candidate_id = $candidate_id AND corpus_id = $corpus_id LIMIT 1;",
            json!({
                "candidate_id": candidate_id,
                "corpus_id": cfg.corpus_id,
            }),
        )
        .await?;
    rows.first()
        .and_then(|v| v.as_array())
        .and_then(|a| a.first())
        .cloned()
        .context("candidate not found")
}

pub async fn list_candidate_rows(
    db: &SurrealHttp,
    cfg: &Config,
    archive_id: Option<&str>,
    status: Option<&str>,
    limit: usize,
) -> Result<Vec<Value>> {
    let mut parts = vec!["corpus_id = $corpus_id".to_string()];
    let mut vars = json!({ "corpus_id": cfg.corpus_id, "limit": limit as i64 });
    if let Some(a) = archive_id {
        parts.push("archive_id = $archive_id".into());
        vars["archive_id"] = json!(a);
    }
    if let Some(s) = status {
        if s != "all" {
            parts.push("status = $status".into());
            vars["status"] = json!(s);
        }
    }
    let where_sql = parts.join(" AND ");
    let q = format!(
        "SELECT candidate_id, run_id, archive_id, version_sha256, byte_start, byte_end, quote_uri, speaker, polarity, modality, original_date, status, created_at, statement_ar, evidence_ar, corpus_id FROM statement_candidate WHERE {where_sql} ORDER BY created_at DESC LIMIT $limit;"
    );
    let rows = db.sql_var(&q, vars).await?;
    Ok(rows
        .first()
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default())
}

pub async fn claim_bundle(
    db: &SurrealHttp,
    cfg: &Config,
    candidate_id: &str,
    margin: usize,
) -> Result<Value> {
    let row = fetch_candidate_row(db, cfg, candidate_id).await?;
    let quote_uri = row
        .get("quote_uri")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let mut quote_text = Value::Null;
    let mut paragraph_text = Value::Null;
    let mut link_ok = false;
    let mut link_error = Value::Null;
    if !quote_uri.is_empty() {
        match open_quote_payload(db, &quote_uri, None, margin).await {
            Ok(p) => {
                quote_text = p.get("text").cloned().unwrap_or(Value::Null);
                paragraph_text = p.get("paragraph").cloned().unwrap_or(Value::Null);
                link_ok = true;
            }
            Err(e) => {
                link_error = json!(e.to_string());
            }
        }
    }
    Ok(json!({
        "candidate": row,
        "quote_uri": quote_uri,
        "quote_text": quote_text,
        "paragraph": paragraph_text,
        "link_verified": link_ok,
        "link_error": link_error,
        "belongs_to_corpus": true,
    }))
}

pub async fn open_quote_payload(
    db: &SurrealHttp,
    uri: &str,
    context: Option<&str>,
    margin: usize,
) -> Result<Value> {
    let parsed = QuoteUri::parse_in_corpus(uri, &db.config().corpus_id)?;
    let (raw, byte_len) = import_doc::fetch_version_raw(
        db,
        &parsed.corpus_id,
        &parsed.archive_id,
        &parsed.version_sha256,
    )
    .await?;
    parsed.validate_against_version(byte_len, &parsed.version_sha256)?;
    paragraph::validate_utf8_quote_range(&raw, parsed.byte_start, parsed.byte_end)?;
    if let Some(ctx) = context {
        parsed.validate_context(&raw, ctx, margin)?;
    }
    let text = paragraph::slice_utf8(&raw, parsed.byte_start, parsed.byte_end)?;
    let spans = paragraph::paragraph_spans(&raw);
    let para_text = paragraph::containing_paragraph(&spans, parsed.byte_start, parsed.byte_end)
        .map(|p| paragraph::slice_utf8(&raw, p.byte_start, p.byte_end))
        .transpose()?
        .unwrap_or_default();
    let source_provenance = import_doc::fetch_version_provenance(
        db,
        &parsed.corpus_id,
        &parsed.archive_id,
        &parsed.version_sha256,
    )
    .await?;
    let mut payload = json!({
        "quote_uri": uri,
        "corpus_id": parsed.corpus_id,
        "archive_id": parsed.archive_id,
        "version_sha256": parsed.version_sha256,
        "byte_start": parsed.byte_start,
        "byte_end": parsed.byte_end,
        "text": text,
        "paragraph": para_text,
        "context_ok": context.is_some(),
    });
    if let Some(ref prov) = source_provenance {
        payload["source_provenance"] = prov.clone();
        payload["original_locator_status"] =
            json!(crate::adapter_manifest::original_locator_status_for_provenance(prov));
    } else {
        payload["original_locator_status"] = json!("unregistered");
    }
    Ok(payload)
}

pub async fn set_claim_status(
    db: &SurrealHttp,
    cfg: &Config,
    candidate_id: &str,
    to_status: &str,
    note: Option<&str>,
    actor: &str,
    mark_dependents: bool,
) -> Result<Value> {
    let to = parse_claim_status(to_status)?;
    let row = fetch_candidate_row(db, cfg, candidate_id).await?;
    let from = row
        .get("status")
        .and_then(|v| v.as_str())
        .unwrap_or("candidate")
        .to_string();
    if from == to {
        return Ok(json!({
            "candidate_id": candidate_id,
            "from_status": from,
            "to_status": to,
            "unchanged": true,
            "decision_id": Value::Null,
            "marked_review": [],
        }));
    }
    let marked = if mark_dependents {
        dependent_ids_for_claim_now(db, cfg, candidate_id).await?
    } else {
        Vec::new()
    };
    let did = decision_id();
    let rid = record_id("claim_status_decision", &did);
    let note_sql = match note {
        Some(n) if !n.is_empty() => format!("note = {},", json_string(n)),
        _ => "note = NONE,".to_string(),
    };
    let mark_sql = if marked.is_empty() {
        String::new()
    } else {
        format!(
            "UPDATE chapter_sentence SET review_status = {}, updated_at = time::now() \
             WHERE corpus_id = {} AND review_status = {} AND sentence_id IN {};\n",
            json_string(REVIEW_NEEDS_REVIEW),
            json_string(&cfg.corpus_id),
            json_string(REVIEW_CURRENT),
            json_string_array(&marked)?,
        )
    };
    let sql = format!(
        "BEGIN TRANSACTION;\n\
         UPDATE statement_candidate SET status = {} WHERE candidate_id = {} AND corpus_id = {};\n\
         CREATE {rid} SET \
           decision_id = {}, corpus_id = {}, candidate_id = {}, \
           from_status = {}, to_status = {}, {note_sql} \
           actor = {}, created_at = time::now();\n\
         {mark_sql}\
         COMMIT TRANSACTION;",
        json_string(&to),
        json_string(candidate_id),
        json_string(&cfg.corpus_id),
        json_string(&did),
        json_string(&cfg.corpus_id),
        json_string(candidate_id),
        json_string(&from),
        json_string(&to),
        json_string(actor),
    );
    for attempt in 0..TXN_MAX_ATTEMPTS {
        match db.sql(&sql).await {
            Ok(_) => {
                return Ok(json!({
                    "candidate_id": candidate_id,
                    "from_status": from,
                    "to_status": to,
                    "unchanged": false,
                    "decision_id": did,
                    "marked_review": marked,
                }));
            }
            Err(e) if is_transaction_conflict(&e) => {
                if attempt + 1 == TXN_MAX_ATTEMPTS {
                    return Err(e.context("claim status transaction exhausted retries"));
                }
                tokio::time::sleep(txn_backoff(attempt)).await;
            }
            Err(e) => return Err(e),
        }
    }
    unreachable!()
}

fn json_string_array(ids: &[String]) -> Result<String> {
    Ok(serde_json::to_string(ids)?)
}

async fn dependent_ids_for_claim_now(
    db: &SurrealHttp,
    cfg: &Config,
    candidate_id: &str,
) -> Result<Vec<String>> {
    let rows = load_current_sentences(db, cfg, None).await?;
    let pairs: Vec<(String, Vec<EvidenceRef>)> = rows
        .iter()
        .filter_map(|r| {
            let id = r.get("sentence_id")?.as_str()?.to_string();
            let refs = refs_from_json(r.get("refs_json")?.as_str()?).ok()?;
            Some((id, refs))
        })
        .collect();
    Ok(dependent_sentence_ids_for_claim(&pairs, candidate_id))
}

#[allow(dead_code)]
pub async fn mark_sentences_for_claim(
    db: &SurrealHttp,
    cfg: &Config,
    candidate_id: &str,
) -> Result<Vec<String>> {
    let ids = dependent_ids_for_claim_now(db, cfg, candidate_id).await?;
    mark_review_ids(db, cfg, &ids).await?;
    Ok(ids)
}

pub async fn mark_source_changed(
    db: &SurrealHttp,
    cfg: &Config,
    archive_id: &str,
) -> Result<Value> {
    let cur = import_doc::resolve_current_version(db, &cfg.corpus_id, archive_id)
        .await
        .ok();
    let claim_meta = load_claim_version_meta(db, cfg, Some(archive_id)).await?;
    let event_meta = load_event_version_meta(db, cfg, Some(archive_id)).await?;
    let rows = load_current_sentences(db, cfg, None).await?;
    let pairs: Vec<(String, Vec<EvidenceRef>)> = rows
        .iter()
        .filter_map(|r| {
            let id = r.get("sentence_id")?.as_str()?.to_string();
            let refs = refs_from_json(r.get("refs_json")?.as_str()?).ok()?;
            Some((id, refs))
        })
        .collect();
    let ids = dependent_sentence_ids_for_archive(
        &pairs,
        archive_id,
        &claim_meta,
        &event_meta,
        cur.as_deref(),
    );
    mark_review_ids(db, cfg, &ids).await?;
    Ok(json!({
        "archive_id": archive_id,
        "current_version_sha256": cur,
        "marked_review": ids,
    }))
}

async fn load_claim_version_meta(
    db: &SurrealHttp,
    cfg: &Config,
    archive_id: Option<&str>,
) -> Result<std::collections::HashMap<String, SourceVersionMeta>> {
    let claims = list_candidate_rows(db, cfg, archive_id, Some("all"), 10_000).await?;
    let mut map = std::collections::HashMap::new();
    for c in claims {
        let id = c
            .get("candidate_id")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let arch = c
            .get("archive_id")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let ver = c
            .get("version_sha256")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        if !id.is_empty() && !arch.is_empty() {
            map.insert(
                id,
                SourceVersionMeta {
                    archive_id: arch,
                    version_sha256: ver,
                },
            );
        }
    }
    Ok(map)
}

async fn load_event_version_meta(
    db: &SurrealHttp,
    cfg: &Config,
    archive_id: Option<&str>,
) -> Result<std::collections::HashMap<String, SourceVersionMeta>> {
    let mut vars = json!({ "corpus_id": cfg.corpus_id });
    let mut where_sql = "corpus_id = $corpus_id".to_string();
    if let Some(a) = archive_id {
        where_sql.push_str(" AND archive_id = $archive_id");
        vars["archive_id"] = json!(a);
    }
    let q = format!(
        "SELECT event_id, archive_id, version_sha256 FROM event_fact WHERE {where_sql};"
    );
    let rows = db.sql_var(&q, vars).await?;
    let arr = rows
        .first()
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    let mut map = std::collections::HashMap::new();
    for c in arr {
        let id = c
            .get("event_id")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let arch = c
            .get("archive_id")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let ver = c
            .get("version_sha256")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        if !id.is_empty() && !arch.is_empty() {
            map.insert(
                id,
                SourceVersionMeta {
                    archive_id: arch,
                    version_sha256: ver,
                },
            );
        }
    }
    Ok(map)
}

async fn mark_review_ids(db: &SurrealHttp, cfg: &Config, ids: &[String]) -> Result<()> {
    if ids.is_empty() {
        return Ok(());
    }
    db.sql_var(
        "UPDATE chapter_sentence SET review_status = $st, updated_at = time::now() \
         WHERE corpus_id = $corpus_id AND review_status = $cur AND sentence_id IN $ids;",
        json!({
            "st": REVIEW_NEEDS_REVIEW,
            "corpus_id": cfg.corpus_id,
            "cur": REVIEW_CURRENT,
            "ids": ids,
        }),
    )
    .await?;
    Ok(())
}

pub async fn load_current_sentences(
    db: &SurrealHttp,
    cfg: &Config,
    chapter_id: Option<&str>,
) -> Result<Vec<Value>> {
    let mut vars = json!({ "corpus_id": cfg.corpus_id });
    let mut where_sql = "corpus_id = $corpus_id AND (review_status = 'current' OR review_status = 'needs_review')".to_string();
    if let Some(ch) = chapter_id {
        where_sql.push_str(" AND chapter_id = $chapter_id");
        vars["chapter_id"] = json!(ch);
    }
    let q = format!(
        "SELECT * FROM chapter_sentence WHERE {where_sql} ORDER BY chapter_id, ordinal, created_at;"
    );
    let rows = db.sql_var(&q, vars).await?;
    Ok(rows
        .first()
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default())
}

/// Record a Russian sentence with verified refs. Supersedes prior current sentence at same ordinal.
/// Identical content is idempotent; reversion restores a historical content row transactionally.
pub async fn upsert_sentence(
    db: &SurrealHttp,
    cfg: &Config,
    chapter_id: &str,
    title: &str,
    ordinal: i64,
    text_ru: &str,
    kind: &str,
    refs: Vec<EvidenceRef>,
) -> Result<Value> {
    if text_ru.trim().is_empty() {
        bail!("text_ru required");
    }
    let kind = parse_sentence_kind(kind)?.to_string();
    verify_refs(db, cfg, &refs).await?;
    ensure_chapter(db, cfg, chapter_id, title).await?;
    let refs_json = refs_to_json(&refs)?;
    let new_id = sentence_content_id(
        &cfg.corpus_id,
        chapter_id,
        ordinal,
        text_ru,
        &kind,
        &refs_json,
    );

    let existing = db
        .sql_var(
            "SELECT sentence_id, review_status FROM chapter_sentence \
             WHERE corpus_id = $corpus_id AND chapter_id = $chapter_id AND ordinal = $ordinal \
               AND (review_status = 'current' OR review_status = 'needs_review');",
            json!({
                "corpus_id": cfg.corpus_id,
                "chapter_id": chapter_id,
                "ordinal": ordinal,
            }),
        )
        .await?;
    let active: Vec<(String, String)> = existing
        .first()
        .and_then(|v| v.as_array())
        .map(|a| {
            a.iter()
                .filter_map(|r| {
                    Some((
                        r.get("sentence_id")?.as_str()?.to_string(),
                        r.get("review_status")?.as_str()?.to_string(),
                    ))
                })
                .collect()
        })
        .unwrap_or_default();

    if active.len() == 1 && active[0].0 == new_id {
        return Ok(json!({
            "sentence_id": new_id,
            "chapter_id": chapter_id,
            "ordinal": ordinal,
            "kind": kind,
            "review_status": active[0].1,
            "refs": refs,
            "superseded": [],
            "idempotent": true,
        }));
    }

    let superseded: Vec<String> = active
        .iter()
        .map(|(id, _)| id.clone())
        .filter(|id| id != &new_id)
        .collect();

    let rid = record_id("chapter_sentence", &format!("{}_{}", cfg.corpus_id, new_id));
    let sql = format!(
        "BEGIN TRANSACTION;\n\
         UPDATE chapter_sentence SET review_status = {}, superseded_by = {}, updated_at = time::now() \
           WHERE corpus_id = {} AND chapter_id = {} AND ordinal = {} \
             AND (review_status = {} OR review_status = {}) AND sentence_id != {};\n\
         LET $exist = (SELECT * FROM chapter_sentence WHERE corpus_id = {} AND sentence_id = {} LIMIT 1);\n\
         IF count($exist) = 0 {{\n\
           CREATE {rid} SET \
             sentence_id = {}, chapter_id = {}, corpus_id = {}, \
             ordinal = {}, text_ru = {}, kind = {}, \
             review_status = {}, refs_json = {}, \
             superseded_by = NONE, created_at = time::now(), updated_at = time::now();\n\
         }} ELSE {{\n\
           UPDATE chapter_sentence SET text_ru = {}, kind = {}, refs_json = {}, \
             review_status = {}, superseded_by = NONE, updated_at = time::now() \
             WHERE corpus_id = {} AND sentence_id = {};\n\
         }};\n\
         COMMIT TRANSACTION;",
        json_string(REVIEW_HISTORICAL),
        json_string(&new_id),
        json_string(&cfg.corpus_id),
        json_string(chapter_id),
        ordinal,
        json_string(REVIEW_CURRENT),
        json_string(REVIEW_NEEDS_REVIEW),
        json_string(&new_id),
        json_string(&cfg.corpus_id),
        json_string(&new_id),
        // CREATE branch
        json_string(&new_id),
        json_string(chapter_id),
        json_string(&cfg.corpus_id),
        ordinal,
        json_string(text_ru),
        json_string(&kind),
        json_string(REVIEW_CURRENT),
        json_string(&refs_json),
        // UPDATE/revive branch
        json_string(text_ru),
        json_string(&kind),
        json_string(&refs_json),
        json_string(REVIEW_CURRENT),
        json_string(&cfg.corpus_id),
        json_string(&new_id),
    );

    for attempt in 0..TXN_MAX_ATTEMPTS {
        match db.sql(&sql).await {
            Ok(_) => {
                return Ok(json!({
                    "sentence_id": new_id,
                    "chapter_id": chapter_id,
                    "ordinal": ordinal,
                    "kind": kind,
                    "review_status": REVIEW_CURRENT,
                    "refs": refs,
                    "superseded": superseded,
                    "idempotent": false,
                }));
            }
            Err(e) if is_transaction_conflict(&e) => {
                if attempt + 1 == TXN_MAX_ATTEMPTS {
                    return Err(e.context("sentence upsert transaction exhausted retries"));
                }
                tokio::time::sleep(txn_backoff(attempt)).await;
            }
            Err(e) => return Err(e),
        }
    }
    unreachable!()
}

/// Collapse duplicate actives per ordinal and mark sentences whose refs are stale vs doc_current.
pub async fn reconcile_active_sentences(
    db: &SurrealHttp,
    cfg: &Config,
    chapter_id: Option<&str>,
) -> Result<()> {
    let rows = load_current_sentences(db, cfg, chapter_id).await?;
    let mut by_ord: std::collections::HashMap<(String, i64), Vec<Value>> =
        std::collections::HashMap::new();
    for r in rows {
        let ch = r
            .get("chapter_id")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let ord = r.get("ordinal").and_then(|v| v.as_i64()).unwrap_or(0);
        by_ord.entry((ch, ord)).or_default().push(r);
    }
    for ((_ch, _ord), mut group) in by_ord {
        if group.len() <= 1 {
            continue;
        }
        group.sort_by(|a, b| {
            let ta = a.get("updated_at").and_then(|v| v.as_str()).unwrap_or("");
            let tb = b.get("updated_at").and_then(|v| v.as_str()).unwrap_or("");
            tb.cmp(ta)
        });
        let keep = group[0]
            .get("sentence_id")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        for loser in group.iter().skip(1) {
            if let Some(id) = loser.get("sentence_id").and_then(|v| v.as_str()) {
                db.sql_var(
                    "UPDATE chapter_sentence SET review_status = $hist, superseded_by = $keep, updated_at = time::now() \
                     WHERE corpus_id = $corpus_id AND sentence_id = $id \
                       AND (review_status = $cur OR review_status = $nr);",
                    json!({
                        "hist": REVIEW_HISTORICAL,
                        "keep": keep,
                        "corpus_id": cfg.corpus_id,
                        "id": id,
                        "cur": REVIEW_CURRENT,
                        "nr": REVIEW_NEEDS_REVIEW,
                    }),
                )
                .await?;
            }
        }
    }

    // Stale-source pass: any active sentence citing non-current version of its archive.
    let active = load_current_sentences(db, cfg, chapter_id).await?;
    let claim_meta = load_claim_version_meta(db, cfg, None).await?;
    let event_meta = load_event_version_meta(db, cfg, None).await?;
    let mut stale_ids = Vec::new();
    let mut current_cache: std::collections::HashMap<String, Option<String>> =
        std::collections::HashMap::new();
    for r in &active {
        let sid = match r.get("sentence_id").and_then(|v| v.as_str()) {
            Some(s) => s.to_string(),
            None => continue,
        };
        let refs = match refs_from_json(r.get("refs_json").and_then(|v| v.as_str()).unwrap_or("[]")) {
            Ok(v) => v,
            Err(_) => continue,
        };
        let mut archives = std::collections::HashSet::new();
        for rf in &refs {
            match rf.kind {
                RefKind::Quote => {
                    if let Ok(uri) = QuoteUri::parse(&rf.id) {
                        archives.insert(uri.archive_id);
                    }
                }
                RefKind::Claim => {
                    if let Some(m) = claim_meta.get(&rf.id) {
                        archives.insert(m.archive_id.clone());
                    }
                }
                RefKind::Event => {
                    if let Some(m) = event_meta.get(&rf.id) {
                        archives.insert(m.archive_id.clone());
                    }
                }
            }
        }
        for arch in archives {
            if !current_cache.contains_key(&arch) {
                let cur = import_doc::resolve_current_version(db, &cfg.corpus_id, &arch)
                    .await
                    .ok();
                current_cache.insert(arch.clone(), cur);
            }
            let cur = current_cache.get(&arch).and_then(|c| c.as_deref());
            let pairs = vec![(sid.clone(), refs.clone())];
            let hit = dependent_sentence_ids_for_archive(
                &pairs,
                &arch,
                &claim_meta,
                &event_meta,
                cur,
            );
            if !hit.is_empty() {
                stale_ids.push(sid.clone());
                break;
            }
        }
    }
    mark_review_ids(db, cfg, &stale_ids).await?;
    Ok(())
}

pub async fn render_chapter(
    db: &SurrealHttp,
    cfg: &Config,
    chapter_id: &str,
) -> Result<RenderedChapter> {
    reconcile_active_sentences(db, cfg, Some(chapter_id)).await?;
    let meta = db
        .sql_var(
            "SELECT title FROM chapter WHERE chapter_id = $chapter_id AND corpus_id = $corpus_id LIMIT 1;",
            json!({
                "chapter_id": chapter_id,
                "corpus_id": cfg.corpus_id,
            }),
        )
        .await?;
    let title = meta
        .first()
        .and_then(|v| v.as_array())
        .and_then(|a| a.first())
        .and_then(|r| r.get("title"))
        .and_then(|v| v.as_str())
        .unwrap_or(chapter_id)
        .to_string();
    let rows = load_current_sentences(db, cfg, Some(chapter_id)).await?;
    let mut sentences = Vec::new();
    for r in rows {
        let refs = refs_from_json(r.get("refs_json").and_then(|v| v.as_str()).unwrap_or("[]"))?;
        let links: Vec<RenderedLink> = refs
            .iter()
            .map(|rf| {
                let href = match rf.kind {
                    RefKind::Quote => rf.id.clone(),
                    RefKind::Claim => format!("uke://claim/{}", rf.id),
                    RefKind::Event => format!("uke://event/{}", rf.id),
                };
                RenderedLink {
                    kind: match rf.kind {
                        RefKind::Quote => "quote".into(),
                        RefKind::Claim => "claim".into(),
                        RefKind::Event => "event".into(),
                    },
                    id: rf.id.clone(),
                    role: rf.role.clone(),
                    href,
                }
            })
            .collect();
        sentences.push(RenderedSentence {
            sentence_id: r
                .get("sentence_id")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .into(),
            ordinal: r.get("ordinal").and_then(|v| v.as_i64()).unwrap_or(0),
            text_ru: r
                .get("text_ru")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .into(),
            kind: r.get("kind").and_then(|v| v.as_str()).unwrap_or("").into(),
            review_status: r
                .get("review_status")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .into(),
            links,
        });
    }
    sentences.sort_by_key(|s| s.ordinal);
    Ok(RenderedChapter {
        chapter_id: chapter_id.to_string(),
        title,
        sentences,
    })
}

pub async fn upsert_coverage(
    db: &SurrealHttp,
    cfg: &Config,
    question_id: Option<&str>,
    chapter_id: Option<&str>,
    question_text: &str,
    status: &str,
    justification: &str,
    distinction: &str,
    evidence_refs: Vec<EvidenceRef>,
) -> Result<Value> {
    let status = parse_coverage_status(status)?.to_string();
    let distinction = match distinction.trim().to_ascii_lowercase().as_str() {
        "" | "none" => "none".to_string(),
        "analyst_interpretation" | "interpretation" => "analyst_interpretation".to_string(),
        "source_conflict" | "conflict" => "source_conflict".to_string(),
        "evidence_gap" | "gap" => "evidence_gap".to_string(),
        other => bail!(
            "distinction must be none|analyst_interpretation|source_conflict|evidence_gap, got {other}"
        ),
    };
    validate_coverage_evidence(&status, &evidence_refs)?;
    verify_refs(db, cfg, &evidence_refs).await?;
    let qid = question_id
        .map(|s| s.to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| question_id_default(&cfg.corpus_id, question_text));
    let refs_json = refs_to_json(&evidence_refs)?;
    let ch_sql = match chapter_id {
        Some(c) if !c.is_empty() => format!("chapter_id = {},", json_string(c)),
        _ => "chapter_id = NONE,".to_string(),
    };
    let rid = record_id(
        "coverage_question",
        &format!("{}_{}", cfg.corpus_id, qid),
    );
    let sql = format!(
        "UPSERT {rid} SET \
           question_id = {}, corpus_id = {}, {ch_sql} \
           question_text = {}, status = {}, justification = {}, \
           distinction = {}, evidence_refs_json = {}, updated_at = time::now();",
        json_string(&qid),
        json_string(&cfg.corpus_id),
        json_string(question_text),
        json_string(&status),
        json_string(justification),
        json_string(&distinction),
        json_string(&refs_json),
    );
    db.sql(&sql).await?;
    Ok(json!({
        "question_id": qid,
        "status": status,
        "distinction": distinction,
        "evidence_refs": evidence_refs,
    }))
}

pub async fn list_coverage(
    db: &SurrealHttp,
    cfg: &Config,
    chapter_id: Option<&str>,
) -> Result<Vec<Value>> {
    let mut vars = json!({ "corpus_id": cfg.corpus_id });
    let mut where_sql = "corpus_id = $corpus_id".to_string();
    if let Some(ch) = chapter_id {
        where_sql.push_str(" AND chapter_id = $chapter_id");
        vars["chapter_id"] = json!(ch);
    }
    let q = format!(
        "SELECT * FROM coverage_question WHERE {where_sql} ORDER BY question_id;"
    );
    let rows = db.sql_var(&q, vars).await?;
    let arr = rows
        .first()
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    let mut out = Vec::new();
    for mut r in arr {
        if let Some(raw) = r.get("evidence_refs_json").and_then(|v| v.as_str()) {
            let refs = refs_from_json(raw).unwrap_or_default();
            r.as_object_mut()
                .map(|o| o.insert("evidence_refs".into(), json!(refs)));
        }
        out.push(r);
    }
    Ok(out)
}

pub async fn list_review_queue(db: &SurrealHttp, cfg: &Config) -> Result<Vec<Value>> {
    reconcile_active_sentences(db, cfg, None).await?;
    let rows = db
        .sql_var(
            "SELECT * FROM chapter_sentence WHERE corpus_id = $corpus_id AND review_status = $st ORDER BY chapter_id, ordinal;",
            json!({
                "corpus_id": cfg.corpus_id,
                "st": REVIEW_NEEDS_REVIEW,
            }),
        )
        .await?;
    Ok(rows
        .first()
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default())
}

#[allow(dead_code)]
pub async fn list_claim_status_decisions(
    db: &SurrealHttp,
    cfg: &Config,
    candidate_id: Option<&str>,
    limit: usize,
) -> Result<Vec<Value>> {
    let mut vars = json!({ "corpus_id": cfg.corpus_id, "limit": limit as i64 });
    let mut where_sql = "corpus_id = $corpus_id".to_string();
    if let Some(c) = candidate_id {
        where_sql.push_str(" AND candidate_id = $candidate_id");
        vars["candidate_id"] = json!(c);
    }
    let q = format!(
        "SELECT * FROM claim_status_decision WHERE {where_sql} ORDER BY created_at DESC LIMIT $limit;"
    );
    let rows = db.sql_var(&q, vars).await?;
    Ok(rows
        .first()
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default())
}

pub fn parse_refs_arg(v: &Value) -> Result<Vec<EvidenceRef>> {
    if v.is_null() {
        return Ok(vec![]);
    }
    if let Some(s) = v.as_str() {
        return refs_from_json(s);
    }
    Ok(serde_json::from_value(v.clone())?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn claim_ref(id: &str) -> EvidenceRef {
        EvidenceRef {
            kind: RefKind::Claim,
            id: id.into(),
            role: "supports".into(),
        }
    }

    fn quote_ref(archive: &str, ver: &str) -> EvidenceRef {
        EvidenceRef {
            kind: RefKind::Quote,
            id: format!("uke://quote/sinjar-pilot-8/{archive}/{ver}/10/20"),
            role: "supports".into(),
        }
    }

    fn event_ref(id: &str) -> EvidenceRef {
        EvidenceRef {
            kind: RefKind::Event,
            id: id.into(),
            role: "illustrates".into(),
        }
    }

    fn meta(archive: &str, ver: &str) -> SourceVersionMeta {
        SourceVersionMeta {
            archive_id: archive.into(),
            version_sha256: ver.into(),
        }
    }

    #[test]
    fn dependent_claim_marks_only_matching_sentences() {
        let sentences = vec![
            ("s1".into(), vec![claim_ref("cA")]),
            ("s2".into(), vec![claim_ref("cB")]),
            ("s3".into(), vec![claim_ref("cA"), claim_ref("cB")]),
        ];
        let ids = dependent_sentence_ids_for_claim(&sentences, "cA");
        assert_eq!(ids, vec!["s1".to_string(), "s3".to_string()]);
    }

    #[test]
    fn dependent_archive_marks_stale_quote_claim_and_event_only() {
        let mut claims = HashMap::new();
        claims.insert("c1".into(), meta("99593", "oldver"));
        claims.insert("c2".into(), meta("99593", "newver"));
        let mut events = HashMap::new();
        events.insert("e1".into(), meta("99593", "oldver"));
        events.insert("e2".into(), meta("62253", "zzz"));
        let sentences = vec![
            ("q-old".into(), vec![quote_ref("99593", "oldver")]),
            ("q-cur".into(), vec![quote_ref("99593", "newver")]),
            ("q-other".into(), vec![quote_ref("62253", "bbb")]),
            ("c-old".into(), vec![claim_ref("c1")]),
            ("c-cur".into(), vec![claim_ref("c2")]),
            ("e-old".into(), vec![event_ref("e1")]),
            ("e-other".into(), vec![event_ref("e2")]),
        ];
        let ids = dependent_sentence_ids_for_archive(
            &sentences,
            "99593",
            &claims,
            &events,
            Some("newver"),
        );
        assert_eq!(
            ids,
            vec![
                "q-old".to_string(),
                "c-old".to_string(),
                "e-old".to_string()
            ]
        );
    }

    #[test]
    fn sentence_hash_includes_corpus_and_is_stable() {
        let a = sentence_content_id("corp-a", "ch1", 0, "текст", "source_backed", "[]");
        let b = sentence_content_id("corp-a", "ch1", 0, "текст", "source_backed", "[]");
        let c = sentence_content_id("corp-b", "ch1", 0, "текст", "source_backed", "[]");
        assert_eq!(a, b);
        assert_ne!(a, c);
        assert!(a.starts_with("cs_"));
    }

    #[test]
    fn coverage_evidence_rules() {
        assert!(validate_coverage_evidence(COVERAGE_SUPPORTED, &[]).is_err());
        assert!(validate_coverage_evidence(COVERAGE_SUPPORTED, &[claim_ref("c1")]).is_ok());
        assert!(validate_coverage_evidence(COVERAGE_DISPUTED, &[claim_ref("c1")]).is_err());
        assert!(validate_coverage_evidence(
            COVERAGE_DISPUTED,
            &[claim_ref("c1"), claim_ref("c2")]
        )
        .is_ok());
        assert!(validate_coverage_evidence(COVERAGE_UNANSWERED, &[]).is_ok());
    }

    #[test]
    fn coverage_and_kind_parsers_reject_unknown() {
        assert!(parse_coverage_status("maybe").is_err());
        assert!(parse_sentence_kind("poem").is_err());
        assert!(parse_claim_status("invented").is_err());
        assert_eq!(parse_coverage_status("Disputed").unwrap(), COVERAGE_DISPUTED);
    }

    #[test]
    fn refs_roundtrip_json() {
        let refs = vec![claim_ref("abc"), quote_ref("99593", "deadbeef")];
        let s = refs_to_json(&refs).unwrap();
        let back = refs_from_json(&s).unwrap();
        assert_eq!(back, refs);
    }

    #[test]
    fn question_id_is_corpus_scoped() {
        let a = question_id_default("corp-a", "same question?");
        let b = question_id_default("corp-b", "same question?");
        assert_ne!(a, b);
    }

    async fn durability_db() -> Option<(SurrealHttp, Config)> {
        let db_name = format!("stage6_durability_{}", Uuid::new_v4().simple());
        let cfg = match Config::load() {
            Ok(c) => c.with_db(&db_name),
            Err(e) => {
                eprintln!("skip: config ({e:#})");
                return None;
            }
        };
        let db = match SurrealHttp::new(cfg.clone()) {
            Ok(db) => db,
            Err(e) => {
                eprintln!("skip: surreal client ({e:#})");
                return None;
            }
        };
        if let Err(e) = db.health().await {
            eprintln!("skip: surreal health ({e:#})");
            return None;
        }
        if let Err(e) = crate::schema::apply_schema(&db).await {
            panic!("durability schema apply failed ({db_name}): {e:#}");
        }
        Some((db, cfg))
    }

    #[tokio::test]
    async fn live_sentence_idempotent_reversion_and_corpus_isolation() {
        let Some((db, cfg_a)) = durability_db().await else {
            eprintln!("skip: Surreal unavailable");
            return;
        };
        let mut cfg_b = cfg_a.clone();
        cfg_b.corpus_id = format!("{}-b", cfg_a.corpus_id);

        let r1 = upsert_sentence(
            &db,
            &cfg_a,
            "ch1",
            "Глава",
            0,
            "Первая формулировка.",
            "analyst_interpretation",
            vec![],
        )
        .await
        .unwrap();
        let id1 = r1["sentence_id"].as_str().unwrap().to_string();

        let again = upsert_sentence(
            &db,
            &cfg_a,
            "ch1",
            "Глава",
            0,
            "Первая формулировка.",
            "analyst_interpretation",
            vec![],
        )
        .await
        .unwrap();
        assert_eq!(again["idempotent"], true);
        assert_eq!(again["sentence_id"], id1);

        let r2 = upsert_sentence(
            &db,
            &cfg_a,
            "ch1",
            "Глава",
            0,
            "Вторая формулировка.",
            "analyst_interpretation",
            vec![],
        )
        .await
        .unwrap();
        assert_eq!(r2["superseded"].as_array().unwrap().len(), 1);
        let id2 = r2["sentence_id"].as_str().unwrap().to_string();
        assert_ne!(id1, id2);

        let reverted = upsert_sentence(
            &db,
            &cfg_a,
            "ch1",
            "Глава",
            0,
            "Первая формулировка.",
            "analyst_interpretation",
            vec![],
        )
        .await
        .unwrap();
        assert_eq!(reverted["sentence_id"], id1);
        assert_eq!(reverted["idempotent"], false);

        let rendered = render_chapter(&db, &cfg_a, "ch1").await.unwrap();
        assert_eq!(rendered.sentences.len(), 1);
        assert_eq!(rendered.sentences[0].sentence_id, id1);
        assert_eq!(rendered.sentences[0].text_ru, "Первая формулировка.");

        // Same chapter_id in another corpus must not overwrite.
        let other = upsert_sentence(
            &db,
            &cfg_b,
            "ch1",
            "Другая глава",
            0,
            "Первая формулировка.",
            "analyst_interpretation",
            vec![],
        )
        .await
        .unwrap();
        assert_ne!(other["sentence_id"], id1);
        let a_again = render_chapter(&db, &cfg_a, "ch1").await.unwrap();
        assert_eq!(a_again.sentences[0].sentence_id, id1);
        let b_view = render_chapter(&db, &cfg_b, "ch1").await.unwrap();
        assert_eq!(b_view.sentences.len(), 1);
        assert_ne!(b_view.sentences[0].sentence_id, id1);

        // Historical rows preserved.
        let hist = db
            .sql_var(
                "SELECT * FROM chapter_sentence WHERE corpus_id = $c AND chapter_id = 'ch1' AND review_status = 'historical';",
                json!({ "c": cfg_a.corpus_id }),
            )
            .await
            .unwrap();
        let hist_n = hist
            .first()
            .and_then(|v| v.as_array())
            .map(|a| a.len())
            .unwrap_or(0);
        assert!(hist_n >= 1, "expected preserved historical rows");
    }

    #[tokio::test]
    async fn live_coverage_rules_and_question_isolation() {
        let Some((db, cfg_a)) = durability_db().await else {
            eprintln!("skip: Surreal unavailable");
            return;
        };
        let mut cfg_b = cfg_a.clone();
        cfg_b.corpus_id = format!("{}-b", cfg_a.corpus_id);

        assert!(upsert_coverage(
            &db,
            &cfg_a,
            Some("q1"),
            None,
            "Вопрос?",
            "supported",
            "нет доказательств",
            "none",
            vec![],
        )
        .await
        .is_err());

        assert!(upsert_coverage(
            &db,
            &cfg_a,
            Some("q1"),
            None,
            "Вопрос?",
            "disputed",
            "спор",
            "source_conflict",
            vec![claim_ref("missing")],
        )
        .await
        .is_err());

        let ok = upsert_coverage(
            &db,
            &cfg_a,
            Some("q1"),
            None,
            "Вопрос?",
            "unanswered",
            "пусто",
            "evidence_gap",
            vec![],
        )
        .await
        .unwrap();
        assert_eq!(ok["question_id"], "q1");

        let _ = upsert_coverage(
            &db,
            &cfg_b,
            Some("q1"),
            None,
            "Другой корпус вопрос",
            "unanswered",
            "пусто",
            "none",
            vec![],
        )
        .await
        .unwrap();

        let list_a = list_coverage(&db, &cfg_a, None).await.unwrap();
        assert_eq!(list_a.len(), 1);
        assert_eq!(list_a[0]["question_text"], "Вопрос?");
        let list_b = list_coverage(&db, &cfg_b, None).await.unwrap();
        assert_eq!(list_b.len(), 1);
        assert_eq!(list_b[0]["question_text"], "Другой корпус вопрос");
    }
}

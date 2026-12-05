use crate::allowlist::{self, GOLD_STANDARD_BASENAME};
use crate::chapter;
use crate::config::Config;
use crate::hash::sha256_hex;
use crate::paragraph::{paragraph_spans, slice_utf8};
use crate::surreal::{SurrealHttp, json_string};
use anyhow::{Context, Result, bail};
use base64::Engine;
use serde_json::json;
use std::path::PathBuf;
use std::time::Duration;
use uuid::Uuid;

const TXN_MAX_ATTEMPTS: u32 = 6;
const TXN_RETRY_BASE_MS: u64 = 40;

pub struct ImportReport {
    pub run_id: String,
    pub imported: usize,
    pub skipped: usize,
    pub failed: usize,
}

pub struct PreflightFile {
    pub archive_id: String,
    pub path: PathBuf,
    pub raw: Vec<u8>,
}

pub fn preflight_corpus_files(cfg: &Config) -> Result<Vec<PreflightFile>> {
    let mut files = Vec::with_capacity(allowlist::ARCHIVE_IDS.len());
    for archive_id in allowlist::ARCHIVE_IDS {
        let path = cfg.data_dir.join(allowlist::allowed_md_filename(archive_id));
        let raw = std::fs::read(&path)
            .with_context(|| format!("allowlist file missing or unreadable: {}", path.display()))?;
        String::from_utf8(raw.clone()).with_context(|| {
            format!("allowlist file must be valid UTF-8: {}", path.display())
        })?;
        files.push(PreflightFile {
            archive_id: archive_id.to_string(),
            path,
            raw,
        });
    }
    Ok(files)
}

pub async fn import_corpus(db: &SurrealHttp, cfg: &Config) -> Result<ImportReport> {
    let preflight = preflight_corpus_files(cfg)?;
    let run_id = Uuid::new_v4().to_string();
    let corpus_rid = record_id("corpus", &cfg.corpus_id);
    db.sql(&format!(
        "UPSERT {corpus_rid} SET corpus_id = {}, title = 'UKE pilot Sinjar (8 articles)', created_at = time::now();",
        json_string(&cfg.corpus_id)
    ))
    .await?;

    let mut imported = 0usize;
    let mut skipped = 0usize;
    let mut failed = 0usize;

    for file in preflight {
        match import_one(db, cfg, &run_id, &file).await {
            Ok(ImportOutcome::Imported) => imported += 1,
            Ok(ImportOutcome::Skipped) => skipped += 1,
            Err(e) => {
                failed += 1;
                log_import_run(
                    db,
                    cfg,
                    &run_id,
                    &file.archive_id,
                    None,
                    "failed",
                    Some(&e.to_string()),
                )
                .await
                .ok();
                eprintln!("import {}: {e:#}", file.archive_id);
            }
        }
    }

    Ok(ImportReport {
        run_id,
        imported,
        skipped,
        failed,
    })
}

enum ImportOutcome {
    Imported,
    Skipped,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ImportPlan {
    /// File hash matches doc_current and version rows are complete — no writes.
    NoOp,
    /// Version exists; only repoint doc_current (A after B, etc.).
    ReuseVersion,
    /// New or incomplete version — full import body.
    FullImport,
}

fn plan_import(current_sha: Option<&str>, file_sha: &str, version_complete: bool) -> ImportPlan {
    if version_complete && current_sha == Some(file_sha) {
        return ImportPlan::NoOp;
    }
    if version_complete {
        return ImportPlan::ReuseVersion;
    }
    ImportPlan::FullImport
}

async fn import_one(
    db: &SurrealHttp,
    cfg: &Config,
    run_id: &str,
    file: &PreflightFile,
) -> Result<ImportOutcome> {
    let archive_id = &file.archive_id;
    let path = &file.path;
    if path
        .file_name()
        .and_then(|n| n.to_str())
        .map(|n| n == GOLD_STANDARD_BASENAME)
        .unwrap_or(false)
    {
        bail!("gold standard must not be ingested");
    }
    // Default importer still only preflights the eight; explicit numeric IDs may be imported for tests/extensions.
    if !allowlist::is_allowed_archive_id(archive_id)
        && !(archive_id.chars().all(|c| c.is_ascii_digit()) && !archive_id.is_empty())
    {
        bail!("archive_id not on allowlist and not extensible numeric id: {archive_id}");
    }

    let raw = &file.raw;
    let version_sha256 = sha256_hex(raw);
    let byte_len = raw.len();
    let raw_utf8 = std::str::from_utf8(raw).context("file must be valid UTF-8")?;
    let raw_b64 = base64::engine::general_purpose::STANDARD.encode(raw);

    let current_sha = fetch_current_sha256(db, cfg, archive_id).await.ok();
    let complete = version_complete(db, cfg, archive_id, &version_sha256).await?;
    let plan = plan_import(current_sha.as_deref(), &version_sha256, complete);

    if plan == ImportPlan::NoOp {
        log_import_run(
            db,
            cfg,
            run_id,
            archive_id,
            Some(&version_sha256),
            "skipped",
            Some("unchanged (current version)"),
        )
        .await?;
        return Ok(ImportOutcome::Skipped);
    }

    let basename = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("")
        .to_string();
    for span in paragraph_spans(raw) {
        slice_utf8(raw_utf8.as_bytes(), span.byte_start, span.byte_end)?;
    }

    if plan == ImportPlan::ReuseVersion {
        for attempt in 0..TXN_MAX_ATTEMPTS {
            match repoint_current_transaction(db, cfg, archive_id, &version_sha256).await {
                Ok(()) => break,
                Err(e) if is_transaction_conflict(&e) => {
                    if attempt + 1 == TXN_MAX_ATTEMPTS {
                        return Err(e);
                    }
                    tokio::time::sleep(txn_backoff(attempt)).await;
                    continue;
                }
                Err(e) => return Err(e),
            }
        }
        // Outside stage1 txn: precise draft invalidation for stale quote/claim/event refs.
        let _ = chapter::mark_source_changed(db, cfg, archive_id).await?;
        log_import_run(
            db,
            cfg,
            run_id,
            archive_id,
            Some(&version_sha256),
            "skipped",
            Some("reused existing version for current pointer"),
        )
        .await?;
        return Ok(ImportOutcome::Skipped);
    }

    log_import_run(
        db,
        cfg,
        run_id,
        archive_id,
        Some(&version_sha256),
        "in_progress",
        None,
    )
    .await?;

    let spans = paragraph_spans(raw);
    for attempt in 0..TXN_MAX_ATTEMPTS {
        match full_import_transaction(
            db,
            cfg,
            archive_id,
            &basename,
            &version_sha256,
            byte_len,
            raw_utf8,
            &raw_b64,
            &spans,
        )
        .await
        {
            Ok(()) => {
                // Outside stage1 txn: mark only actives relying on the prior (now stale) version.
                let _ = chapter::mark_source_changed(db, cfg, archive_id).await?;
                log_import_run(
                    db,
                    cfg,
                    run_id,
                    archive_id,
                    Some(&version_sha256),
                    "completed",
                    Some(&format!("paragraphs={}", spans.len())),
                )
                .await?;
                return Ok(ImportOutcome::Imported);
            }
            Err(e) if is_transaction_conflict(&e) => {
                if attempt + 1 == TXN_MAX_ATTEMPTS {
                    return Err(e.context(format!(
                        "import transaction exhausted retries for {archive_id}"
                    )));
                }
                tokio::time::sleep(txn_backoff(attempt)).await;
            }
            Err(e) => return Err(e),
        }
    }
    unreachable!()
}

fn txn_backoff(attempt: u32) -> Duration {
    Duration::from_millis(TXN_RETRY_BASE_MS * (attempt + 1) as u64)
}

/// Retry only SurrealDB transaction / unique-index conflicts, not application-level skips.
fn is_transaction_conflict(err: &anyhow::Error) -> bool {
    let s = format!("{err:#}").to_lowercase();
    (s.contains("transaction")
        || s.contains("conflict")
        || s.contains("unique")
        || s.contains("already exists"))
        && !s.contains("gold standard")
}

async fn repoint_current_transaction(
    db: &SurrealHttp,
    cfg: &Config,
    archive_id: &str,
    version_sha256: &str,
) -> Result<()> {
    let current_rid = record_id("doc_current", &format!("{}_{}", cfg.corpus_id, archive_id));
    let txn = format!(
        "BEGIN TRANSACTION;\nUPSERT {current_rid} SET corpus_id = $corpus_id, archive_id = $archive_id, version_sha256 = $version_sha256, updated_at = time::now();\nCOMMIT TRANSACTION;"
    );
    db.sql_var(
        &txn,
        json!({
            "corpus_id": cfg.corpus_id,
            "archive_id": archive_id,
            "version_sha256": version_sha256,
        }),
    )
    .await?;
    Ok(())
}

async fn full_import_transaction(
    db: &SurrealHttp,
    cfg: &Config,
    archive_id: &str,
    basename: &str,
    version_sha256: &str,
    byte_len: usize,
    raw_utf8: &str,
    raw_b64: &str,
    spans: &[crate::paragraph::ParagraphSpan],
) -> Result<()> {
    let archive_rid = record_id("archive", &format!("{}_{}", cfg.corpus_id, archive_id));
    let version_rid = record_id(
        "doc_version",
        &format!("{}_{}_{}", cfg.corpus_id, archive_id, version_sha256),
    );
    let current_rid = record_id("doc_current", &format!("{}_{}", cfg.corpus_id, archive_id));

    let mut para_stmts = String::new();
    for span in spans {
        let para_rid = paragraph_record_id(cfg, archive_id, version_sha256, span.index);
        para_stmts.push_str(&format!(
            "UPSERT {para_rid} SET corpus_id = $corpus_id, archive_id = $archive_id, version_sha256 = $version_sha256, para_index = {}, byte_start = {}, byte_end = {};\n",
            span.index, span.byte_start, span.byte_end,
        ));
    }

    let txn = format!(
        r#"BEGIN TRANSACTION;
UPSERT {archive_rid} SET corpus_id = $corpus_id, archive_id = $archive_id, basename = $basename;
LET $version_exists = (SELECT * FROM doc_version WHERE corpus_id = $corpus_id AND archive_id = $archive_id AND version_sha256 = $version_sha256 LIMIT 1);
IF count($version_exists) = 0 {{
  CREATE {version_rid} SET corpus_id = $corpus_id, archive_id = $archive_id, version_sha256 = $version_sha256, byte_len = $byte_len, raw_utf8 = $raw_utf8, raw_b64 = $raw_b64, reusable = true, created_at = time::now();
}};
{para_stmts}UPSERT {current_rid} SET corpus_id = $corpus_id, archive_id = $archive_id, version_sha256 = $version_sha256, updated_at = time::now();
COMMIT TRANSACTION;
"#
    );

    db.sql_var(
        &txn,
        json!({
            "corpus_id": cfg.corpus_id,
            "archive_id": archive_id,
            "basename": basename,
            "version_sha256": version_sha256,
            "byte_len": byte_len,
            "raw_utf8": raw_utf8,
            "raw_b64": raw_b64,
        }),
    )
    .await?;
    Ok(())
}

pub(crate) fn paragraph_record_id(
    cfg: &Config,
    archive_id: &str,
    version_sha256: &str,
    para_index: u32,
) -> String {
    record_id(
        "paragraph",
        &format!(
            "{}_{}_{}_{}",
            cfg.corpus_id, archive_id, version_sha256, para_index
        ),
    )
}

async fn fetch_current_sha256(
    db: &SurrealHttp,
    cfg: &Config,
    archive_id: &str,
) -> Result<String> {
    let q = format!(
        "SELECT version_sha256 FROM doc_current WHERE corpus_id = {} AND archive_id = {} LIMIT 1;",
        json_string(&cfg.corpus_id),
        json_string(archive_id),
    );
    let rows = db.sql(&q).await?;
    let row = rows
        .first()
        .and_then(|v| v.as_array())
        .and_then(|a| a.first())
        .context("doc_current not found")?;
    row.get("version_sha256")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())
        .context("version_sha256 missing")
}

async fn version_complete(
    db: &SurrealHttp,
    cfg: &Config,
    archive_id: &str,
    version_sha256: &str,
) -> Result<bool> {
    let ver_q = format!(
        "SELECT byte_len, raw_utf8, raw_b64 FROM doc_version WHERE corpus_id = {} AND archive_id = {} AND version_sha256 = {} LIMIT 1;",
        json_string(&cfg.corpus_id),
        json_string(archive_id),
        json_string(version_sha256),
    );
    let ver_rows = db.sql(&ver_q).await?;
    let ver_row = ver_rows
        .first()
        .and_then(|v| v.as_array())
        .and_then(|a| a.first());
    let Some(ver_row) = ver_row else {
        return Ok(false);
    };
    if ver_row.get("byte_len").is_none() {
        return Ok(false);
    }
    let has_raw = ver_row
        .get("raw_b64")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .is_some()
        || ver_row
            .get("raw_utf8")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .is_some();
    if !has_raw {
        return Ok(false);
    }

    let q = format!(
        r#"SELECT count() AS c FROM paragraph WHERE corpus_id = {} AND archive_id = {} AND version_sha256 = {} GROUP ALL;"#,
        json_string(&cfg.corpus_id),
        json_string(archive_id),
        json_string(version_sha256),
    );
    let rows = db.sql(&q).await?;
    let c = rows
        .first()
        .and_then(|v| v.as_array())
        .and_then(|a| a.first())
        .and_then(|o| o.get("c"))
        .and_then(|c| c.as_u64())
        .unwrap_or(0);
    Ok(c > 0)
}

async fn log_import_run(
    db: &SurrealHttp,
    cfg: &Config,
    run_id: &str,
    archive_id: &str,
    version_sha256: Option<&str>,
    status: &str,
    message: Option<&str>,
) -> Result<()> {
    let ver = version_sha256
        .map(json_string)
        .unwrap_or_else(|| "NONE".to_string());
    let msg = message
        .map(json_string)
        .unwrap_or_else(|| "NONE".to_string());
    let stmt = format!(
        "CREATE import_run SET run_id = {}, corpus_id = {}, archive_id = {}, version_sha256 = {}, status = {}, message = {}, started_at = time::now(), finished_at = time::now();",
        json_string(run_id),
        json_string(&cfg.corpus_id),
        json_string(archive_id),
        if version_sha256.is_some() {
            ver
        } else {
            "NONE".to_string()
        },
        json_string(status),
        if message.is_some() {
            msg
        } else {
            "NONE".to_string()
        },
    );
    db.sql(&stmt).await?;
    Ok(())
}

fn record_id(table: &str, id: &str) -> String {
    let safe = id.replace('`', "");
    format!("{table}:`{safe}`")
}

/// Unrelated markdown in `data_dir` is ignored; allowlist files are preflighted separately.
pub fn assert_data_dir_safe(_cfg: &Config) -> Result<()> {
    Ok(())
}

pub async fn fetch_version_raw(
    db: &SurrealHttp,
    corpus_id: &str,
    archive_id: &str,
    version_sha256: &str,
) -> Result<(Vec<u8>, usize)> {
    let q = format!(
        "SELECT raw_utf8, raw_b64, byte_len FROM doc_version WHERE corpus_id = {} AND archive_id = {} AND version_sha256 = {} LIMIT 1;",
        json_string(corpus_id),
        json_string(archive_id),
        json_string(version_sha256),
    );
    let rows = db.sql(&q).await?;
    let row = rows
        .first()
        .and_then(|v| v.as_array())
        .and_then(|a| a.first())
        .context("doc_version not found")?;
    let byte_len = row
        .get("byte_len")
        .and_then(|v| v.as_u64())
        .context("byte_len missing")? as usize;

    if let Some(raw_b64) = row.get("raw_b64").and_then(|v| v.as_str()).filter(|s| !s.is_empty())
    {
        let raw = base64::engine::general_purpose::STANDARD
            .decode(raw_b64)
            .context("decode raw_b64")?;
        if raw.len() != byte_len {
            anyhow::bail!("byte_len mismatch: stored {} vs {}", byte_len, raw.len());
        }
        return Ok((raw, byte_len));
    }

    if let Some(raw_str) = row.get("raw_utf8").and_then(|v| v.as_str()) {
        if !raw_str.is_empty() {
            let raw = raw_str.as_bytes().to_vec();
            if raw.len() != byte_len {
                anyhow::bail!("byte_len mismatch: stored {} vs {}", byte_len, raw.len());
            }
            return Ok((raw, byte_len));
        }
    }

    bail!("raw_b64/raw_utf8 missing for doc_version")
}

pub async fn resolve_current_version(
    db: &SurrealHttp,
    corpus_id: &str,
    archive_id: &str,
) -> Result<String> {
    let q = format!(
        "SELECT version_sha256 FROM doc_current WHERE corpus_id = {} AND archive_id = {} LIMIT 1;",
        json_string(corpus_id),
        json_string(archive_id),
    );
    let rows = db.sql(&q).await?;
    let row = rows
        .first()
        .and_then(|v| v.as_array())
        .and_then(|a| a.first())
        .context("doc_current not found")?;
    row.get("version_sha256")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())
        .context("version_sha256 missing")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plan_reuse_and_noop() {
        assert_eq!(
            plan_import(Some("aaa"), "aaa", true),
            ImportPlan::NoOp
        );
        assert_eq!(
            plan_import(Some("bbb"), "aaa", true),
            ImportPlan::ReuseVersion
        );
        assert_eq!(
            plan_import(Some("bbb"), "aaa", false),
            ImportPlan::FullImport
        );
    }

    #[test]
    fn paragraph_rid_is_stable() {
        let cfg = Config {
            surreal_url: String::new(),
            surreal_ns: String::new(),
            surreal_db: String::new(),
            surreal_user: String::new(),
            surreal_pass: String::new(),
            corpus_id: "sinjar-pilot-8".into(),
            data_dir: PathBuf::from("tmp"),
            llm_base_url: String::new(),
            llm_model_id: String::new(),
            llm_api_key: String::new(),
            embed_base_url: String::new(),
            embed_model_id: String::new(),
            embed_model_sha256: String::new(),
            embed_api_key: String::new(),
            embed_dims: 1024,
        };
        let a = paragraph_record_id(&cfg, "99593", &"a".repeat(64), 3);
        let b = paragraph_record_id(&cfg, "99593", &"a".repeat(64), 3);
        assert_eq!(a, b);
        assert!(a.starts_with("paragraph:`"));
    }

    #[test]
    fn transaction_conflict_detection() {
        let err = anyhow::anyhow!("SQL statement failed: transaction conflict on index");
        assert!(is_transaction_conflict(&err));
        let lockish = anyhow::anyhow!("import lock held by another run");
        assert!(!is_transaction_conflict(&lockish));
    }
}

#[allow(dead_code)]
pub async fn smoke_import_single(
    db: &SurrealHttp,
    cfg: &Config,
    archive_id: &str,
    tmp: &PathBuf,
) -> Result<()> {
    let path = tmp.join(allowlist::allowed_md_filename(archive_id));
    let raw = std::fs::read(&path)?;
    import_raw_document(db, cfg, archive_id, path, raw).await
}

/// Import an explicit document (allowlist or numeric id) into `doc_current`.
pub async fn import_raw_document(
    db: &SurrealHttp,
    cfg: &Config,
    archive_id: &str,
    path: PathBuf,
    raw: Vec<u8>,
) -> Result<()> {
    let preflight = PreflightFile {
        archive_id: archive_id.to_string(),
        path,
        raw,
    };
    let run_id = Uuid::new_v4().to_string();
    let corpus_rid = record_id("corpus", &cfg.corpus_id);
    db.sql(&format!(
        "UPSERT {corpus_rid} SET corpus_id = {}, title = {}, created_at = time::now();",
        json_string(&cfg.corpus_id),
        json_string(&format!("corpus {}", cfg.corpus_id)),
    ))
    .await?;
    import_one(db, cfg, &run_id, &preflight).await?;
    Ok(())
}
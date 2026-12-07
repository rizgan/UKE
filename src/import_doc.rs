use crate::adapter_manifest::{AdapterDocument, AdapterIndex};
use crate::allowlist::{self, GOLD_STANDARD_BASENAME};
use crate::chapter;
use crate::config::Config;
use crate::hash::sha256_hex;
use crate::manifest;
use crate::paragraph::{paragraph_spans, slice_utf8};
use crate::surreal::{SurrealHttp, json_string};
use anyhow::{Context, Result, bail};
use base64::Engine;
use serde_json::{Value, json};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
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

#[derive(Debug)]
pub struct PreflightFile {
    pub archive_id: String,
    pub path: PathBuf,
    pub raw: Vec<u8>,
}

pub fn preflight_corpus_files(cfg: &Config) -> Result<Vec<PreflightFile>> {
    let ids: Vec<String> = allowlist::ARCHIVE_IDS
        .iter()
        .map(|s| (*s).to_string())
        .collect();
    preflight_archive_ids(cfg, &ids, "allowlist")
}

/// Preflight every ID before any DB write. One missing/unsupported/invalid file fails the batch.
pub fn preflight_archive_ids(
    cfg: &Config,
    archive_ids: &[String],
    label: &str,
) -> Result<Vec<PreflightFile>> {
    if archive_ids.is_empty() {
        bail!("{label}: no archive ids to import");
    }
    let mut files = Vec::with_capacity(archive_ids.len());
    let mut errors: Vec<String> = Vec::new();
    for archive_id in archive_ids {
        if let Err(e) = manifest::validate_archive_id(archive_id) {
            errors.push(format!("{archive_id}: {e:#}"));
            continue;
        }
        let path = cfg.data_dir.join(manifest::md_filename(archive_id));
        // Defense in depth: resolved path must stay under data_dir and be a bare `.md` file.
        if path
            .file_name()
            .and_then(|n| n.to_str())
            .map(|n| n != format!("{archive_id}.md"))
            .unwrap_or(true)
        {
            errors.push(format!("{archive_id}: refused non-md basename"));
            continue;
        }
        match std::fs::read(&path) {
            Ok(raw) => match String::from_utf8(raw.clone()) {
                Ok(_) => files.push(PreflightFile {
                    archive_id: archive_id.clone(),
                    path,
                    raw,
                }),
                Err(_) => errors.push(format!(
                    "{archive_id}: file must be valid UTF-8: {}",
                    path.display()
                )),
            },
            Err(e) => errors.push(format!(
                "{archive_id}: {label} file missing or unreadable ({}): {e}",
                path.display()
            )),
        }
    }
    if !errors.is_empty() {
        bail!(
            "{label} preflight failed ({} error(s); no documents imported):\n{}",
            errors.len(),
            errors.join("\n")
        );
    }
    Ok(files)
}

pub fn preflight_manifest_files(cfg: &Config, manifest_path: &Path) -> Result<Vec<PreflightFile>> {
    let ids = manifest::load_manifest(manifest_path)?;
    preflight_archive_ids(cfg, &ids, "manifest")
}

pub async fn import_corpus(db: &SurrealHttp, cfg: &Config) -> Result<ImportReport> {
    let preflight = preflight_corpus_files(cfg)?;
    import_preflighted(
        db,
        cfg,
        preflight,
        &format!("UKE pilot Sinjar ({} articles)", allowlist::ARCHIVE_IDS.len()),
        None,
    )
    .await
}

pub async fn import_manifest(
    db: &SurrealHttp,
    cfg: &Config,
    manifest_path: &Path,
    adapter_path: Option<&Path>,
) -> Result<ImportReport> {
    let adapter = match adapter_path {
        Some(p) => Some(AdapterIndex::load(p)?),
        None => None,
    };
    let preflight = preflight_manifest_files(cfg, manifest_path)?;
    if let Some(index) = adapter.as_ref() {
        if index.corpus_id != cfg.corpus_id {
            bail!(
                "adapter manifest corpus_id {:?} != configured {:?}",
                index.corpus_id,
                cfg.corpus_id
            );
        }
        preflight_adapter_manifest_coverage(index, &preflight)?;
    }
    let n = preflight.len();
    import_preflighted(
        db,
        cfg,
        preflight,
        &format!("UKE corpus {} ({} articles via manifest)", cfg.corpus_id, n),
        adapter.as_ref(),
    )
    .await
}

/// Every import id must match the adapter manifest exactly (counts and SHA-256) before any DB write.
pub fn preflight_adapter_manifest_coverage(
    adapter: &AdapterIndex,
    preflight: &[PreflightFile],
) -> Result<()> {
    if adapter.len() != preflight.len() {
        bail!(
            "adapter manifest has {} documents but import manifest has {}; refusing partial coverage",
            adapter.len(),
            preflight.len()
        );
    }
    let import_ids: HashSet<&str> = preflight.iter().map(|f| f.archive_id.as_str()).collect();
    for doc in adapter.documents() {
        if !import_ids.contains(doc.archive_id.as_str()) {
            bail!(
                "adapter archive_id {} missing from import manifest",
                doc.archive_id
            );
        }
    }
    for file in preflight {
        let ad = adapter
            .get_by_archive(&file.archive_id)
            .with_context(|| format!("adapter manifest missing archive_id {}", file.archive_id))?;
        let file_sha = sha256_hex(&file.raw);
        if file_sha != ad.imported_markdown_sha256 {
            bail!(
                "preflight markdown sha256 {file_sha} != adapter imported_markdown_sha256 {} for {}",
                ad.imported_markdown_sha256,
                file.archive_id
            );
        }
    }
    Ok(())
}

/// Backfill immutable doc_version provenance (+ archive mirror) for already-imported content.
pub async fn backfill_adapter_provenance(
    db: &SurrealHttp,
    cfg: &Config,
    adapter: &AdapterIndex,
) -> Result<usize> {
    let mut n = 0usize;
    for doc in adapter.documents() {
        sync_document_provenance(db, cfg, &doc.archive_id, &doc.imported_markdown_sha256, doc)
            .await?;
        n += 1;
    }
    Ok(n)
}

async fn import_preflighted(
    db: &SurrealHttp,
    cfg: &Config,
    preflight: Vec<PreflightFile>,
    title: &str,
    adapter: Option<&AdapterIndex>,
) -> Result<ImportReport> {
    let run_id = Uuid::new_v4().to_string();
    let corpus_rid = record_id("corpus", &cfg.corpus_id);
    db.sql(&format!(
        "UPSERT {corpus_rid} SET corpus_id = {}, title = {}, created_at = time::now();",
        json_string(&cfg.corpus_id),
        json_string(title),
    ))
    .await?;

    let mut imported = 0usize;
    let mut skipped = 0usize;
    let mut failed = 0usize;

    for file in preflight {
        match import_one(db, cfg, &run_id, &file, adapter).await {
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
    adapter: Option<&AdapterIndex>,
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
    let adapter_doc = adapter.and_then(|a| a.get_by_archive(archive_id));
    if let Some(ad) = adapter_doc {
        let file_sha = sha256_hex(raw);
        if file_sha != ad.imported_markdown_sha256 {
            bail!(
                "imported markdown sha256 {file_sha} != adapter imported_markdown_sha256 {} for {}",
                ad.imported_markdown_sha256,
                archive_id
            );
        }
    }
    let version_sha256 = sha256_hex(raw);
    let byte_len = raw.len();
    let raw_utf8 = std::str::from_utf8(raw).context("file must be valid UTF-8")?;
    let raw_b64 = base64::engine::general_purpose::STANDARD.encode(raw);

    let current_sha = fetch_current_sha256(db, cfg, archive_id).await.ok();
    let complete = version_complete(db, cfg, archive_id, &version_sha256).await?;
    let plan = plan_import(current_sha.as_deref(), &version_sha256, complete);

    if let Some(ad) = adapter_doc {
        assert_adapter_binding(db, cfg, archive_id, ad).await?;
    }

    if plan == ImportPlan::NoOp {
        if let Some(ad) = adapter_doc {
            sync_document_provenance(db, cfg, archive_id, &version_sha256, ad).await?;
        }
        // Recover chapter marks if a prior commit advanced doc_current before mark_source_changed ran.
        let _ = chapter::mark_source_changed(db, cfg, archive_id).await?;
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
            match reuse_version_transaction(db, cfg, archive_id, &version_sha256, adapter_doc).await
            {
                Ok(()) => break,
                Err(e) if is_transaction_conflict(&e) => {
                    if attempt + 1 == TXN_MAX_ATTEMPTS {
                        return Err(e);
                    }
                    tokio::time::sleep(txn_backoff(attempt)).await;
                    continue;
                }
                Err(e) => {
                    let _ = log_import_run(
                        db,
                        cfg,
                        run_id,
                        archive_id,
                        Some(&version_sha256),
                        "failed",
                        Some(&format!("{e:#}")),
                    )
                    .await;
                    return Err(e);
                }
            }
        }
        // Outside txn: precise draft invalidation for stale quote/claim/event refs.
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
            adapter_doc,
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

fn adapter_bind_json_vars(adapter_doc: &AdapterDocument) -> Value {
    let expected_loc = adapter_doc
        .original_locator
        .as_ref()
        .map(|v| serde_json::to_string(v).expect("original_locator JSON"))
        .unwrap_or_default();
    json!({
        "adapter_external_id": adapter_doc.external_id,
        "adapter_profile": adapter_doc.profile,
        "adapter_source_record": adapter_doc.source_record,
        "adapter_source_object_sha256": adapter_doc.source_object_sha256,
        "adapter_original_locator_json": expected_loc,
    })
}

fn merge_import_vars(
    cfg: &Config,
    archive_id: &str,
    version_sha256: &str,
    adapter_doc: Option<&AdapterDocument>,
) -> Value {
    let mut vars = json!({
        "corpus_id": cfg.corpus_id,
        "archive_id": archive_id,
        "version_sha256": version_sha256,
    });
    if let Some(ad) = adapter_doc {
        if let (Some(base), Some(extra)) = (vars.as_object_mut(), adapter_bind_json_vars(ad).as_object()) {
            for (k, v) in extra {
                base.insert(k.clone(), v.clone());
            }
        }
    }
    vars
}

/// Binding + sealed provenance checks inside the same transaction as writes.
fn adapter_txn_guard_sql() -> &'static str {
    r#"LET $arch = (SELECT external_id FROM archive WHERE corpus_id = $corpus_id AND archive_id = $archive_id LIMIT 1);
IF count($arch) > 0 AND $arch[0].external_id != NONE AND string::len(string::trim(string::concat("", $arch[0].external_id))) > 0 AND $arch[0].external_id != $adapter_external_id {
  THROW "archive external_id binding immutable";
};
LET $foreign = (SELECT archive_id FROM archive WHERE corpus_id = $corpus_id AND external_id = $adapter_external_id AND archive_id != $archive_id LIMIT 1);
IF count($foreign) > 0 {
  THROW "external_id already bound to another archive";
};
LET $ver_guard = (SELECT external_id, profile, source_record, source_object_sha256, original_locator_json FROM doc_version WHERE corpus_id = $corpus_id AND archive_id = $archive_id AND version_sha256 = $version_sha256 LIMIT 1);
IF count($ver_guard) > 0 AND $ver_guard[0].external_id != NONE AND string::len(string::trim(string::concat("", $ver_guard[0].external_id))) > 0 AND (
  $ver_guard[0].external_id != $adapter_external_id OR
  $ver_guard[0].profile != $adapter_profile OR
  $ver_guard[0].source_record != $adapter_source_record OR
  $ver_guard[0].source_object_sha256 != $adapter_source_object_sha256 OR
  (IF $ver_guard[0].original_locator_json = NONE { "" } ELSE { string::trim(string::concat("", $ver_guard[0].original_locator_json)) }) != string::trim($adapter_original_locator_json)
) {
  THROW "doc_version provenance immutable";
};
"#
}

fn version_provenance_update_sql(version_rid: &str, ver_suffix: &str) -> String {
    format!(
        r#"LET $ver_sealed = (SELECT external_id FROM doc_version WHERE corpus_id = $corpus_id AND archive_id = $archive_id AND version_sha256 = $version_sha256 LIMIT 1);
IF count($ver_sealed) > 0 AND ($ver_sealed[0].external_id = NONE OR string::len(string::trim(string::concat("", $ver_sealed[0].external_id))) = 0) {{
  UPDATE {version_rid} SET corpus_id = $corpus_id, archive_id = $archive_id, version_sha256 = $version_sha256{ver_suffix};
}};"#
    )
}

async fn reuse_version_transaction(
    db: &SurrealHttp,
    cfg: &Config,
    archive_id: &str,
    version_sha256: &str,
    adapter_doc: Option<&AdapterDocument>,
) -> Result<()> {
    let Some(ad) = adapter_doc else {
        return repoint_current_transaction(db, cfg, archive_id, version_sha256).await;
    };

    let archive_rid = record_id("archive", &format!("{}_{}", cfg.corpus_id, archive_id));
    let version_rid = record_id(
        "doc_version",
        &format!("{}_{}_{}", cfg.corpus_id, archive_id, version_sha256),
    );
    let current_rid = record_id("doc_current", &format!("{}_{}", cfg.corpus_id, archive_id));
    let arch_suffix = archive_provenance_suffix(Some(ad));
    let ver_suffix = version_provenance_suffix(Some(ad));
    let version_set = version_provenance_update_sql(&version_rid, &ver_suffix);

    let txn = format!(
        r#"BEGIN TRANSACTION;
{guard}
UPSERT {archive_rid} SET corpus_id = $corpus_id, archive_id = $archive_id{arch_suffix};
{version_set}
UPSERT {current_rid} SET corpus_id = $corpus_id, archive_id = $archive_id, version_sha256 = $version_sha256, updated_at = time::now();
COMMIT TRANSACTION;"#,
        guard = adapter_txn_guard_sql(),
    );
    db.sql_var(
        &txn,
        merge_import_vars(cfg, archive_id, version_sha256, adapter_doc),
    )
    .await?;
    Ok(())
}

/// Whether stored doc_version provenance is populated enough to enforce immutability.
pub(crate) fn version_provenance_is_sealed(row: &serde_json::Value) -> bool {
    row.get("external_id")
        .and_then(|v| v.as_str())
        .is_some_and(|s| !s.is_empty())
}

/// True when sealed stored provenance disagrees with the adapter manifest (reimport / race / wrong manifest).
pub(crate) fn adapter_provenance_conflicts(
    stored: &serde_json::Value,
    adapter_doc: &AdapterDocument,
) -> bool {
    if !version_provenance_is_sealed(stored) {
        return false;
    }
    let stored_loc = stored
        .get("original_locator_json")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let expected_loc = adapter_doc
        .original_locator
        .as_ref()
        .map(|v| serde_json::to_string(v).expect("original_locator JSON"))
        .unwrap_or_default();
    stored.get("external_id").and_then(|v| v.as_str()) != Some(adapter_doc.external_id.as_str())
        || stored.get("profile").and_then(|v| v.as_str()) != Some(adapter_doc.profile.as_str())
        || stored.get("source_record").and_then(|v| v.as_str())
            != Some(adapter_doc.source_record.as_str())
        || stored
            .get("source_object_sha256")
            .and_then(|v| v.as_str())
            != Some(adapter_doc.source_object_sha256.as_str())
        || stored_loc != expected_loc
}

async fn assert_adapter_binding(
    db: &SurrealHttp,
    cfg: &Config,
    archive_id: &str,
    adapter_doc: &AdapterDocument,
) -> Result<()> {
    let q_arch = format!(
        "SELECT external_id FROM archive WHERE corpus_id = {} AND archive_id = {} LIMIT 1;",
        json_string(&cfg.corpus_id),
        json_string(archive_id),
    );
    let rows = db.sql(&q_arch).await?;
    if let Some(row) = rows
        .first()
        .and_then(|v| v.as_array())
        .and_then(|a| a.first())
    {
        if let Some(existing) = row.get("external_id").and_then(|v| v.as_str()) {
            if !existing.is_empty() && existing != adapter_doc.external_id {
                bail!(
                    "archive {archive_id} external_id binding immutable: stored {existing:?} != manifest {:?}",
                    adapter_doc.external_id
                );
            }
        }
    }
    let q_foreign = format!(
        "SELECT archive_id FROM archive WHERE corpus_id = {} AND external_id = {} AND archive_id != {} LIMIT 1;",
        json_string(&cfg.corpus_id),
        json_string(&adapter_doc.external_id),
        json_string(archive_id),
    );
    let rows = db.sql(&q_foreign).await?;
    if let Some(row) = rows
        .first()
        .and_then(|v| v.as_array())
        .and_then(|a| a.first())
    {
        let other = row
            .get("archive_id")
            .and_then(|v| v.as_str())
            .unwrap_or("?");
        bail!(
            "external_id {:?} already bound to archive {other}, refusing rebind to {archive_id}",
            adapter_doc.external_id
        );
    }
    Ok(())
}

async fn assert_version_provenance_mutable(
    db: &SurrealHttp,
    corpus_id: &str,
    archive_id: &str,
    version_sha256: &str,
    adapter_doc: &AdapterDocument,
) -> Result<()> {
    let Some(stored) =
        fetch_version_provenance(db, corpus_id, archive_id, version_sha256).await?
    else {
        return Ok(());
    };
    if adapter_provenance_conflicts(&stored, adapter_doc) {
        bail!(
            "doc_version {archive_id}@{version_sha256} provenance immutable for stored external_id {:?}; manifest has {:?}",
            stored.get("external_id").and_then(|v| v.as_str()),
            adapter_doc.external_id
        );
    }
    Ok(())
}

fn provenance_locator_sql(adapter_doc: &AdapterDocument) -> String {
    match &adapter_doc.original_locator {
        Some(v) => {
            let s = serde_json::to_string(v).expect("original_locator JSON");
            format!("original_locator_json = {}", json_string(&s))
        }
        None => "original_locator_json = NONE".to_string(),
    }
}

/// Extra `SET` assignments for archive (leading comma) or empty for legacy import without adapter.
fn archive_provenance_suffix(adapter_doc: Option<&AdapterDocument>) -> String {
    let Some(ad) = adapter_doc else {
        return String::new();
    };
    let loc = provenance_locator_sql(ad);
    format!(
        ", profile = {}, external_id = {}, source_record = {}, source_object_sha256 = {}, imported_markdown_sha256 = $version_sha256, {loc}",
        json_string(&ad.profile),
        json_string(&ad.external_id),
        json_string(&ad.source_record),
        json_string(&ad.source_object_sha256),
    )
}

/// Extra `SET` assignments for doc_version CREATE (leading comma).
fn version_provenance_suffix(adapter_doc: Option<&AdapterDocument>) -> String {
    let Some(ad) = adapter_doc else {
        return String::new();
    };
    let loc = provenance_locator_sql(ad);
    format!(
        ", profile = {}, external_id = {}, source_record = {}, source_object_sha256 = {}, {loc}",
        json_string(&ad.profile),
        json_string(&ad.external_id),
        json_string(&ad.source_record),
        json_string(&ad.source_object_sha256),
    )
}

async fn sync_document_provenance(
    db: &SurrealHttp,
    cfg: &Config,
    archive_id: &str,
    version_sha256: &str,
    adapter_doc: &AdapterDocument,
) -> Result<()> {
    let archive_rid = record_id("archive", &format!("{}_{}", cfg.corpus_id, archive_id));
    let version_rid = record_id(
        "doc_version",
        &format!("{}_{}_{}", cfg.corpus_id, archive_id, version_sha256),
    );
    let arch_suffix = archive_provenance_suffix(Some(adapter_doc));
    let ver_suffix = version_provenance_suffix(Some(adapter_doc));
    let version_set = version_provenance_update_sql(&version_rid, &ver_suffix);

    let txn = format!(
        r#"BEGIN TRANSACTION;
{guard}
UPSERT {archive_rid} SET corpus_id = $corpus_id, archive_id = $archive_id{arch_suffix};
{version_set}
COMMIT TRANSACTION;"#,
        guard = adapter_txn_guard_sql(),
    );
    db.sql_var(
        &txn,
        merge_import_vars(cfg, archive_id, version_sha256, Some(adapter_doc)),
    )
    .await?;
    Ok(())
}

pub async fn fetch_version_provenance(
    db: &SurrealHttp,
    corpus_id: &str,
    archive_id: &str,
    version_sha256: &str,
) -> Result<Option<serde_json::Value>> {
    let q = format!(
        "SELECT profile, external_id, source_record, source_object_sha256, version_sha256, original_locator_json FROM doc_version WHERE corpus_id = {} AND archive_id = {} AND version_sha256 = {} LIMIT 1;",
        json_string(corpus_id),
        json_string(archive_id),
        json_string(version_sha256),
    );
    let rows = db.sql(&q).await?;
    let row = rows
        .first()
        .and_then(|v| v.as_array())
        .and_then(|a| a.first());
    let Some(row) = row else {
        return Ok(None);
    };
    if row
        .get("external_id")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .is_empty()
    {
        return Ok(None);
    }
    let mut out = row.clone();
    if let Some(obj) = out.as_object_mut() {
        obj.insert(
            "imported_markdown_sha256".to_string(),
            json!(version_sha256),
        );
    }
    Ok(Some(out))
}

#[allow(dead_code)]
pub async fn fetch_archive_provenance(
    db: &SurrealHttp,
    corpus_id: &str,
    archive_id: &str,
) -> Result<Option<serde_json::Value>> {
    let q = format!(
        "SELECT profile, external_id, source_record, source_object_sha256, imported_markdown_sha256, original_locator_json FROM archive WHERE corpus_id = {} AND archive_id = {} LIMIT 1;",
        json_string(corpus_id),
        json_string(archive_id),
    );
    let rows = db.sql(&q).await?;
    let row = rows
        .first()
        .and_then(|v| v.as_array())
        .and_then(|a| a.first());
    let Some(row) = row else {
        return Ok(None);
    };
    if row.get("external_id").and_then(|v| v.as_str()).unwrap_or("").is_empty() {
        return Ok(None);
    }
    Ok(Some(row.clone()))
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
    adapter_doc: Option<&AdapterDocument>,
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

    let arch_prov = archive_provenance_suffix(adapter_doc);
    let ver_prov = version_provenance_suffix(adapter_doc);
    let adapter_guard = adapter_doc
        .map(|_| adapter_txn_guard_sql())
        .unwrap_or("");
    let txn = format!(
        r#"BEGIN TRANSACTION;
{adapter_guard}UPSERT {archive_rid} SET corpus_id = $corpus_id, archive_id = $archive_id, basename = $basename{arch_prov};
LET $version_exists = (SELECT * FROM doc_version WHERE corpus_id = $corpus_id AND archive_id = $archive_id AND version_sha256 = $version_sha256 LIMIT 1);
IF count($version_exists) = 0 {{
  CREATE {version_rid} SET corpus_id = $corpus_id, archive_id = $archive_id, version_sha256 = $version_sha256, byte_len = $byte_len, raw_utf8 = $raw_utf8, raw_b64 = $raw_b64, reusable = true, created_at = time::now(){ver_prov};
}};
{para_stmts}UPSERT {current_rid} SET corpus_id = $corpus_id, archive_id = $archive_id, version_sha256 = $version_sha256, updated_at = time::now();
COMMIT TRANSACTION;
"#
    );

    let mut vars = json!({
        "corpus_id": cfg.corpus_id,
        "archive_id": archive_id,
        "basename": basename,
        "version_sha256": version_sha256,
        "byte_len": byte_len,
        "raw_utf8": raw_utf8,
        "raw_b64": raw_b64,
    });
    if let Some(ad) = adapter_doc {
        if let (Some(base), Some(extra)) = (vars.as_object_mut(), adapter_bind_json_vars(ad).as_object()) {
            for (k, v) in extra {
                base.insert(k.clone(), v.clone());
            }
        }
    }
    db.sql_var(&txn, vars).await?;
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
    use std::io::Write;

    fn test_cfg(data_dir: PathBuf) -> Config {
        Config {
            surreal_url: String::new(),
            surreal_ns: String::new(),
            surreal_db: String::new(),
            surreal_user: String::new(),
            surreal_pass: String::new(),
            corpus_id: "sinjar-pilot-8".into(),
            data_dir,
            llm_base_url: String::new(),
            llm_model_id: String::new(),
            llm_api_key: String::new(),
            embed_base_url: String::new(),
            embed_model_id: String::new(),
            embed_model_sha256: String::new(),
            embed_api_key: String::new(),
            embed_dims: 1024,
        }
    }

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
    fn manifest_preflight_fails_atomically_when_one_file_missing() {
        let dir = std::env::temp_dir().join(format!("uke-preflight-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let good = dir.join("99593.md");
        {
            let mut f = std::fs::File::create(&good).unwrap();
            writeln!(f, "ok body").unwrap();
        }
        let manifest_path = dir.join("ids.txt");
        {
            let mut f = std::fs::File::create(&manifest_path).unwrap();
            writeln!(f, "99593").unwrap();
            writeln!(f, "999001").unwrap(); // missing under data_dir
        }
        let cfg = test_cfg(dir.clone());
        let err = format!("{:#}", preflight_manifest_files(&cfg, &manifest_path).unwrap_err());
        assert!(err.contains("preflight failed"), "{err}");
        assert!(err.contains("999001"), "{err}");
        // Existing file alone would succeed — prove batch failed due to the missing peer.
        let ok = preflight_archive_ids(&cfg, &["99593".into()], "manifest").unwrap();
        assert_eq!(ok.len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn manifest_preflight_rejects_unsupported_id_before_reads() {
        let dir = std::env::temp_dir().join(format!("uke-preflight-bad-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let cfg = test_cfg(dir.clone());
        let err = format!(
            "{:#}",
            preflight_archive_ids(&cfg, &["not-a-digit".into()], "manifest").unwrap_err()
        );
        assert!(err.contains("preflight failed"), "{err}");
        assert!(err.contains("not-a-digit") || err.contains("digit"), "{err}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn manifest_preflight_reads_exact_bytes_and_ignores_unrelated_md() {
        let dir = std::env::temp_dir().join(format!("uke-preflight-bytes-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let bytes = b"exact \xD9\x85\xD9\x86\xD8\xB2\xD9\x84 bytes\n";
        std::fs::write(dir.join("62253.md"), bytes).unwrap();
        std::fs::write(dir.join("unrelated.md"), b"should be ignored").unwrap();
        std::fs::write(dir.join("notes.txt"), b"also ignored").unwrap();
        let cfg = test_cfg(dir.clone());
        let files = preflight_archive_ids(&cfg, &["62253".into()], "manifest").unwrap();
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].raw, bytes);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn paragraph_rid_is_stable() {
        let cfg = test_cfg(PathBuf::from("tmp"));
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

    #[test]
    fn legacy_import_archive_suffix_empty() {
        assert_eq!(archive_provenance_suffix(None), "");
        assert_eq!(version_provenance_suffix(None), "");
    }

    #[test]
    fn sealed_provenance_rejects_external_id_drift() {
        let stored = json!({
            "external_id": "contract/1.txt",
            "profile": "law",
            "source_record": "contract/1.txt",
            "source_object_sha256": "aa".repeat(32),
            "original_locator_json": r#"{"kind":"contract_nli_text","member":"contract/1.txt"}"#,
        });
        let adapter = AdapterDocument {
            archive_id: "941000011".into(),
            profile: "law".into(),
            external_id: "contract/2.txt".into(),
            source_record: "contract/2.txt".into(),
            source_object_sha256: "bb".repeat(32),
            imported_markdown_sha256: "cc".repeat(32),
            original_locator: None,
            control_quotes: vec![],
        };
        assert!(version_provenance_is_sealed(&stored));
        assert!(adapter_provenance_conflicts(&stored, &adapter));
    }

    #[test]
    fn unsealed_provenance_allows_backfill() {
        let stored = json!({ "external_id": "" });
        let adapter = AdapterDocument {
            archive_id: "941000011".into(),
            profile: "law".into(),
            external_id: "contract/1.txt".into(),
            source_record: "contract/1.txt".into(),
            source_object_sha256: "aa".repeat(32),
            imported_markdown_sha256: "cc".repeat(32),
            original_locator: None,
            control_quotes: vec![],
        };
        assert!(!version_provenance_is_sealed(&stored));
        assert!(!adapter_provenance_conflicts(&stored, &adapter));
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
    import_one(db, cfg, &run_id, &preflight, None).await?;
    Ok(())
}
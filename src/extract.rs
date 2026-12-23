//! Stage 3 — Rust orchestration of Python LangExtract against SurrealDB current docs.

use crate::allowlist;
use crate::config::Config;
use crate::hash::sha256_hex;
use crate::import_doc::{fetch_version_raw, resolve_current_version};
use crate::manifest;
use crate::paragraph::validate_utf8_quote_range;
use crate::quote::QuoteUri;
use crate::surreal::{SurrealHttp, json_string};
use anyhow::{Context, Result, anyhow, bail};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::thread::{self, JoinHandle};
use std::time::Duration;
use uuid::Uuid;

const TXN_MAX_ATTEMPTS: u32 = 6;
const TXN_RETRY_BASE_MS: u64 = 40;
// One budget per document, including all of its extraction chunks.
const WORKER_EXCHANGE_LIMIT: Duration = Duration::from_secs(15 * 60);
const WORKER_REAP_GRACE: Duration = Duration::from_secs(2);
const WORKER_POLL_INTERVAL: Duration = Duration::from_millis(20);

#[derive(Clone, Debug)]
pub struct ExtractOptions {
    /// Single archive filter (back-compat). Mutually exclusive with `archive_ids` / `all_current`.
    pub archive_id: Option<String>,
    /// Explicit list from `--manifest` (validated numeric ids).
    pub archive_ids: Option<Vec<String>>,
    /// Use every `doc_current` row for `UKE_CORPUS_ID`.
    pub all_current: bool,
    pub run_id: Option<String>,
    pub model_id: String,
    pub base_url: String,
    pub api_key: String,
    pub python: PathBuf,
    pub max_char_buffer: usize,
    pub profile: Option<String>,
}

#[derive(Debug, Default)]
pub struct ExtractReport {
    pub run_id: String,
    pub processed: usize,
    pub skipped: usize,
    pub failed: usize,
    pub candidates: usize,
}

#[derive(Debug, Deserialize)]
struct WorkerResponse {
    ok: bool,
    #[serde(default)]
    error: Option<String>,
    #[serde(default)]
    model_id: Option<String>,
    #[serde(default)]
    prompt_id: Option<String>,
    #[serde(default)]
    prompt_sha256: Option<String>,
    #[serde(default)]
    candidates: Vec<WorkerCandidate>,
    #[serde(default)]
    rejected: Vec<Value>,
}

#[derive(Debug, Deserialize, Serialize, Clone)]
struct AtomicClaim {
    profile: String,
    subject: String,
    relation: String,
    object: String,
    scope: String,
}

#[derive(Debug, Deserialize, Serialize, Clone)]
struct WorkerCandidate {
    byte_start: usize,
    byte_end: usize,
    statement_ar: String,
    atomic_claim: Option<AtomicClaim>,
    #[serde(default)]
    evidence_ar: Option<String>,
    #[serde(default)]
    speaker: Option<String>,
    #[serde(default)]
    polarity: String,
    #[serde(default)]
    modality: String,
    #[serde(default)]
    original_date: Option<String>,
    #[serde(default)]
    status: String,
}

pub fn default_python() -> PathBuf {
    if let Ok(p) = std::env::var("UKE_PYTHON") {
        return PathBuf::from(p);
    }
    let win = PathBuf::from(".venv/Scripts/python.exe");
    if win.exists() {
        return win;
    }
    let unix = PathBuf::from(".venv/bin/python");
    if unix.exists() {
        return unix;
    }
    PathBuf::from("python")
}

pub async fn extract_corpus(
    db: &SurrealHttp,
    cfg: &Config,
    opts: &ExtractOptions,
) -> Result<ExtractReport> {
    let archives = resolve_extract_archives(db, cfg, opts).await?;
    let run_id = opts
        .run_id
        .clone()
        .unwrap_or_else(|| Uuid::new_v4().to_string());

    // Resolve installed prompt once up front (including full-skip runs) so resume
    // compatibility is checked before any candidate writes.
    let installed = resolve_installed_prompt(&opts.python, opts.profile.as_deref())?;
    if opts.profile.is_some() {
        crate::schema::require_atomic_candidate_schema(db).await?;
        eprintln!(
            "extraction prompt_id={} prompt_sha256={}",
            installed.prompt_id, installed.prompt_sha256
        );
    }
    upsert_extraction_run(
        db,
        cfg,
        &run_id,
        &opts.model_id,
        &opts.base_url,
        "running",
        None,
        &installed.prompt_id,
        &installed.prompt_sha256,
        &installed.prompt_sha256_legacy,
    )
    .await?;

    let mut report = ExtractReport {
        run_id: run_id.clone(),
        ..Default::default()
    };
    let mut hard_fail: Option<String> = None;

    for archive_id in archives {
        match extract_one_doc(db, cfg, opts, &run_id, &archive_id, &installed).await {
            Ok(DocOutcome::Skipped) => report.skipped += 1,
            Ok(DocOutcome::Done { candidates }) => {
                report.processed += 1;
                report.candidates += candidates;
            }
            Err(e) => {
                report.failed += 1;
                eprintln!("extract {archive_id}: {e:#}");
                let msg = e.to_string();
                let _ = mark_extraction_doc(
                    db,
                    cfg,
                    &run_id,
                    &archive_id,
                    "",
                    "failed",
                    0,
                    0,
                    Some(&msg),
                )
                .await;
                // Material infrastructure failures (LLM down, worker crash) stop the batch.
                if is_material_failure(&e) {
                    hard_fail = Some(msg);
                    break;
                }
            }
        }
    }

    let status = if hard_fail.is_some() || report.failed > 0 {
        "failed"
    } else {
        "completed"
    };
    upsert_extraction_run(
        db,
        cfg,
        &run_id,
        &opts.model_id,
        &opts.base_url,
        status,
        hard_fail.as_deref(),
        &installed.prompt_id,
        &installed.prompt_sha256,
        &installed.prompt_sha256_legacy,
    )
    .await?;

    if let Some(msg) = hard_fail {
        bail!("extraction aborted: {msg}");
    }
    partial_failure_error(report.failed)?;
    Ok(report)
}

enum DocOutcome {
    Skipped,
    Done { candidates: usize },
}

async fn extract_one_doc(
    db: &SurrealHttp,
    cfg: &Config,
    opts: &ExtractOptions,
    run_id: &str,
    archive_id: &str,
    installed: &InstalledPrompt,
) -> Result<DocOutcome> {
    let version_sha = resolve_current_version(db, &cfg.corpus_id, archive_id)
        .await
        .with_context(|| format!("doc_current missing for {archive_id}"))?;

    if doc_already_done(db, cfg, run_id, archive_id, &version_sha).await? {
        return Ok(DocOutcome::Skipped);
    }

    let (raw, _byte_len) =
        fetch_version_raw(db, &cfg.corpus_id, archive_id, &version_sha).await?;
    let text = std::str::from_utf8(&raw).context("doc_version raw is not UTF-8")?;

    let worker = invoke_python_worker(opts, text).await?;
    if !worker.ok {
        bail!(
            "langextract worker failed: {}",
            worker.error.unwrap_or_else(|| "unknown".into())
        );
    }
    assert_worker_matches_installed(installed, &worker)?;

    let model_id = worker
        .model_id
        .clone()
        .unwrap_or_else(|| opts.model_id.clone());

    let mut validated = Vec::new();
    let mut atomic_ids = std::collections::HashSet::new();
    for cand in &worker.candidates {
        if cand
            .atomic_claim
            .as_ref()
            .map(|claim| claim.profile.as_str())
            != opts.profile.as_deref()
        {
            bail!("worker candidate profile does not match the requested profile");
        }
        match validate_candidate(&raw, cfg, archive_id, &version_sha, cand) {
            Ok(v) => {
                if v.atomic_claim.is_none()
                    || atomic_ids.insert(candidate_id_for(
                        run_id,
                        &cfg.corpus_id,
                        archive_id,
                        &version_sha,
                        cand,
                    ))
                {
                    validated.push(v);
                }
            }
            Err(e) => eprintln!("reject {archive_id} span: {e:#}"),
        }
    }
    let rejected_count = worker.rejected.len() + (worker.candidates.len() - validated.len());

    // Persist the installed (resolved) digest, not a post-hoc worker guess.
    persist_doc_transaction(
        db,
        cfg,
        run_id,
        archive_id,
        &version_sha,
        &model_id,
        &installed.prompt_id,
        &installed.prompt_sha256,
        &validated,
        rejected_count,
    )
    .await?;

    Ok(DocOutcome::Done {
        candidates: validated.len(),
    })
}

#[derive(Clone)]
struct ValidatedCandidate {
    byte_start: usize,
    byte_end: usize,
    quote_uri: String,
    statement_ar: String,
    atomic_claim: Option<AtomicClaim>,
    evidence_ar: Option<String>,
    speaker: Option<String>,
    polarity: String,
    modality: String,
    original_date: Option<String>,
}

fn validate_candidate(
    raw: &[u8],
    cfg: &Config,
    archive_id: &str,
    version_sha: &str,
    cand: &WorkerCandidate,
) -> Result<ValidatedCandidate> {
    validate_utf8_quote_range(raw, cand.byte_start, cand.byte_end)?;
    let slice = raw
        .get(cand.byte_start..cand.byte_end)
        .context("byte range OOB")?;
    let got = std::str::from_utf8(slice).context("slice utf8")?;
    if got != cand.statement_ar {
        bail!("statement_ar does not match exact UTF-8 bytes at claimed span");
    }
    if let Some(ev) = &cand.evidence_ar {
        if !ev.is_empty() {
            let full = std::str::from_utf8(raw).context("raw utf8")?;
            if !full.contains(ev.as_str()) {
                bail!("evidence_ar is not an exact substring of the document");
            }
        }
    }
    if let Some(claim) = &cand.atomic_claim {
        if [&claim.subject, &claim.relation, &claim.object]
            .iter()
            .any(|field| field.trim().is_empty())
        {
            bail!("atomic assertion lacks subject, relation or object");
        }
        if cand
            .evidence_ar
            .as_ref()
            .is_some_and(|evidence| !got.contains(evidence.as_str()))
        {
            bail!("atomic evidence is outside the supporting quotation");
        }
    }
    let uri = QuoteUri {
        corpus_id: cfg.corpus_id.clone(),
        archive_id: archive_id.to_string(),
        version_sha256: version_sha.to_string(),
        byte_start: cand.byte_start,
        byte_end: cand.byte_end,
    };
    uri.validate_against_version(raw.len(), version_sha)?;
    Ok(ValidatedCandidate {
        byte_start: cand.byte_start,
        byte_end: cand.byte_end,
        quote_uri: uri.to_string(),
        statement_ar: cand.statement_ar.clone(),
        atomic_claim: cand.atomic_claim.clone(),
        evidence_ar: cand.evidence_ar.clone().filter(|s| !s.is_empty()),
        speaker: cand.speaker.clone().filter(|s| !s.is_empty()),
        polarity: if cand.polarity.is_empty() {
            "unknown".into()
        } else {
            cand.polarity.clone()
        },
        modality: if cand.modality.is_empty() {
            "unknown".into()
        } else {
            cand.modality.clone()
        },
        original_date: cand.original_date.clone().filter(|s| !s.is_empty()),
    })
}

fn candidate_id_for(
    run_id: &str,
    corpus_id: &str,
    archive_id: &str,
    version_sha: &str,
    cand: &WorkerCandidate,
) -> String {
    if let Some(claim) = &cand.atomic_claim {
        let identity = json!([
            "uke-atomic-candidate-v1",
            run_id,
            corpus_id,
            archive_id,
            version_sha,
            cand.byte_start,
            cand.byte_end,
            claim,
            cand.speaker.as_deref().unwrap_or(""),
            if cand.polarity.is_empty() {
                "unknown"
            } else {
                &cand.polarity
            },
            if cand.modality.is_empty() {
                "unknown"
            } else {
                &cand.modality
            },
            cand.original_date.as_deref().unwrap_or(""),
        ]);
        return sha256_hex(identity.to_string().as_bytes());
    }
    let key = format!(
        "{run_id}|{corpus_id}|{archive_id}|{version_sha}|{}|{}|{}",
        cand.byte_start, cand.byte_end, cand.statement_ar
    );
    sha256_hex(key.as_bytes())
}

async fn invoke_python_worker(opts: &ExtractOptions, text: &str) -> Result<WorkerResponse> {
    let req = json!({
        "text": text,
        "model_id": opts.model_id,
        "base_url": opts.base_url,
        "api_key": opts.api_key,
        "max_char_buffer": opts.max_char_buffer,
        "profile": opts.profile,
    });
    let mut cmd = Command::new(&opts.python);
    cmd.arg("-m")
        .arg("uke_extract")
        .current_dir(python_root())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .env("PYTHONUTF8", "1")
        .env("PYTHONIOENCODING", "utf-8");

    let request = serde_json::to_vec(&req)?;
    let mut child = cmd.spawn().with_context(|| {
        format!(
            "failed to spawn {} -m uke_extract (create .venv / set UKE_PYTHON)",
            opts.python.display()
        )
    })?;
    let result = exchange_worker(&mut child, request, WORKER_EXCHANGE_LIMIT).await;
    if result.is_err() && !matches!(child.try_wait(), Ok(Some(_))) {
        // If the OS did not report exit in the grace period, keep reaping off
        // the batch path. Report the cleanup failure rather than waiting here.
        if let Err(error) = thread::Builder::new().spawn(move || {
            let _ = child.wait();
        }) {
            eprintln!("could not schedule python worker reap: {error}");
        }
    }
    let output = result?;
    let stdout = String::from_utf8_lossy(&output.stdout).to_string();
    let stderr = String::from_utf8_lossy(&output.stderr).to_string();
    if stdout.trim().is_empty() {
        bail!(
            "python worker produced no stdout (status={}): {stderr}",
            output.status
        );
    }
    let parsed: WorkerResponse = serde_json::from_str(stdout.trim()).with_context(|| {
        format!(
            "parse worker JSON failed; stderr={stderr}; stdout_prefix={}",
            stdout.chars().take(400).collect::<String>()
        )
    })?;
    if !parsed.ok && parsed.error.as_deref().is_some_and(|e| is_llm_transport_error(e)) {
        bail!(
            "LLM backend unreachable or failed: {}",
            parsed.error.unwrap_or_default()
        );
    }
    Ok(parsed)
}

async fn exchange_worker(child: &mut Child, request: Vec<u8>, limit: Duration) -> Result<Output> {
    let result = tokio::select! {
        biased;
        _ = tokio::time::sleep(limit) => Err(anyhow!("python worker exchange timed out after {limit:?}")),
        result = collect_worker_output(child, request) => result,
    };
    match result {
        Ok(output) => Ok(output),
        Err(error) => match stop_worker(child).await {
            Ok(()) => Err(error),
            Err(cleanup) => Err(cleanup.context(error)),
        },
    }
}

async fn collect_worker_output(child: &mut Child, request: Vec<u8>) -> Result<Output> {
    let mut stdin = child.stdin.take().context("worker stdin")?;
    // Use independent threads for blocking pipes. In particular, a pipe still
    // held open by another process must not block Tokio runtime shutdown.
    let write = thread::Builder::new()
        .spawn(move || {
            let result = stdin.write_all(&request);
            drop(stdin); // EOF is part of the one-shot request protocol.
            result
        })
        .context("start worker stdin writer")?;
    let stdout = read_worker_pipe(child.stdout.take().context("worker stdout")?)
        .context("start worker stdout reader")?;
    let stderr = read_worker_pipe(child.stderr.take().context("worker stderr")?)
        .context("start worker stderr reader")?;

    let status = loop {
        let status = child.try_wait().context("worker wait")?;
        if let (Some(status), true, true, true) = (
            status,
            write.is_finished(),
            stdout.is_finished(),
            stderr.is_finished(),
        ) {
            break status;
        }
        tokio::time::sleep(WORKER_POLL_INTERVAL).await;
    };
    finish_worker_io(write, "stdin")?;
    Ok(Output {
        status,
        stdout: finish_worker_io(stdout, "stdout")?,
        stderr: finish_worker_io(stderr, "stderr")?,
    })
}

fn finish_worker_io<T>(task: JoinHandle<io::Result<T>>, pipe: &str) -> Result<T> {
    task.join()
        .map_err(|_| anyhow!("worker {pipe} thread panicked"))?
        .with_context(|| format!("worker {pipe} I/O"))
}

fn read_worker_pipe(
    mut pipe: impl Read + Send + 'static,
) -> io::Result<JoinHandle<io::Result<Vec<u8>>>> {
    thread::Builder::new().spawn(move || {
        let mut bytes = Vec::new();
        pipe.read_to_end(&mut bytes)?;
        Ok(bytes)
    })
}

async fn stop_worker(child: &mut Child) -> Result<()> {
    if matches!(child.try_wait(), Ok(Some(_))) {
        return Ok(()); // Already reaped (e.g. inherited output pipe still open).
    }
    let kill = child.kill();
    // Even if kill raced with natural exit, still reap and confirm exit.
    match tokio::time::timeout(WORKER_REAP_GRACE, async {
        loop {
            if child.try_wait()?.is_some() {
                return Ok::<(), io::Error>(());
            }
            tokio::time::sleep(WORKER_POLL_INTERVAL).await;
        }
    })
    .await
    {
        Ok(status) => status.context("reap python worker"),
        Err(_) => {
            kill.context("kill python worker")?;
            bail!("python worker not reaped within {WORKER_REAP_GRACE:?} after kill");
        }
    }
}

fn python_root() -> PathBuf {
    // Prefer repo-local python/ package root (parent of uke_extract).
    let local = PathBuf::from("python");
    if local.join("uke_extract").exists() {
        return local;
    }
    PathBuf::from(".")
}

fn is_llm_transport_error(msg: &str) -> bool {
    let m = msg.to_ascii_lowercase();
    m.contains("connection")
        || m.contains("connect")
        || m.contains("timed out")
        || m.contains("timeout")
        || m.contains("10061")
        || m.contains("refused")
        || m.contains("api connection")
}

fn is_material_failure(err: &anyhow::Error) -> bool {
    let s = format!("{err:#}").to_ascii_lowercase();
    s.contains("llm backend")
        || s.contains("langextract worker failed")
        || s.contains("failed to spawn")
        || s.contains("python worker exchange timed out")
        || s.contains("python worker produced no stdout")
}

async fn persist_doc_transaction(
    db: &SurrealHttp,
    cfg: &Config,
    run_id: &str,
    archive_id: &str,
    version_sha: &str,
    model_id: &str,
    prompt_id: &str,
    prompt_sha256: &str,
    validated: &[ValidatedCandidate],
    rejected_count: usize,
) -> Result<()> {
    let mut attempt = 0u32;
    loop {
        attempt += 1;
        match persist_doc_once(
            db,
            cfg,
            run_id,
            archive_id,
            version_sha,
            model_id,
            prompt_id,
            prompt_sha256,
            validated,
            rejected_count,
        )
        .await
        {
            Ok(()) => return Ok(()),
            Err(e) if is_transaction_conflict(&e) && attempt < TXN_MAX_ATTEMPTS => {
                tokio::time::sleep(Duration::from_millis(TXN_RETRY_BASE_MS * u64::from(attempt)))
                    .await;
            }
            Err(e) => return Err(e),
        }
    }
}

async fn persist_doc_once(
    db: &SurrealHttp,
    cfg: &Config,
    run_id: &str,
    archive_id: &str,
    version_sha: &str,
    model_id: &str,
    prompt_id: &str,
    prompt_sha256: &str,
    validated: &[ValidatedCandidate],
    rejected_count: usize,
) -> Result<()> {
    let doc_rid = extraction_doc_rid(run_id, &cfg.corpus_id, archive_id, version_sha);
    let mut body = String::new();
    for cand in validated {
        let wid = WorkerCandidate {
            byte_start: cand.byte_start,
            byte_end: cand.byte_end,
            statement_ar: cand.statement_ar.clone(),
            atomic_claim: cand.atomic_claim.clone(),
            evidence_ar: cand.evidence_ar.clone(),
            speaker: cand.speaker.clone(),
            polarity: cand.polarity.clone(),
            modality: cand.modality.clone(),
            original_date: cand.original_date.clone(),
            status: "candidate".into(),
        };
        let cid = candidate_id_for(run_id, &cfg.corpus_id, archive_id, version_sha, &wid);
        let rid = format!("statement_candidate:`{cid}`");
        // Preserve non-candidate evidence status and original created_at on races/retries.
        body.push_str(&format!(
            "UPSERT {rid} SET \
                candidate_id = {}, \
                run_id = {}, \
                corpus_id = {}, \
                archive_id = {}, \
                version_sha256 = {}, \
                byte_start = {}, \
                byte_end = {}, \
                quote_uri = {}, \
                statement_ar = {}, \
                atomic_claim = {}, \
                evidence_ar = {}, \
                speaker = {}, \
                polarity = {}, \
                modality = {}, \
                original_date = {}, \
                model_id = {}, \
                prompt_id = {}, \
                prompt_sha256 = {}, \
                status = status OR 'candidate', \
                created_at = created_at OR time::now();\n",
            json_string(&cid),
            json_string(run_id),
            json_string(&cfg.corpus_id),
            json_string(archive_id),
            json_string(version_sha),
            cand.byte_start,
            cand.byte_end,
            json_string(&cand.quote_uri),
            json_string(&cand.statement_ar),
            cand.atomic_claim
                .as_ref()
                .map(|claim| json!(claim).to_string())
                .unwrap_or_else(|| "NONE".into()),
            opt_str(cand.evidence_ar.as_deref()),
            opt_str(cand.speaker.as_deref()),
            json_string(&cand.polarity),
            json_string(&cand.modality),
            opt_str(cand.original_date.as_deref()),
            json_string(model_id),
            json_string(prompt_id),
            json_string(prompt_sha256),
        ));
        let quote_key = QuoteUri {
            corpus_id: cfg.corpus_id.clone(),
            archive_id: archive_id.to_string(),
            version_sha256: version_sha.to_string(),
            byte_start: cand.byte_start,
            byte_end: cand.byte_end,
        }
        .record_key();
        let qrid = format!("quote:`{quote_key}`");
        body.push_str(&format!(
            "UPSERT {qrid} SET quote_uri = {}, corpus_id = {}, archive_id = {}, version_sha256 = {}, byte_start = {}, byte_end = {}, context_hint = {}, created_at = created_at OR time::now();\n",
            json_string(&cand.quote_uri),
            json_string(&cfg.corpus_id),
            json_string(archive_id),
            json_string(version_sha),
            cand.byte_start,
            cand.byte_end,
            json_string(&cand.statement_ar),
        ));
    }

    body.push_str(&format!(
        "UPSERT {doc_rid} SET \
            run_id = {}, corpus_id = {}, archive_id = {}, version_sha256 = {}, \
            status = 'completed', candidate_count = {}, rejected_count = {}, \
            message = NONE, started_at = started_at OR time::now(), finished_at = time::now();\n",
        json_string(run_id),
        json_string(&cfg.corpus_id),
        json_string(archive_id),
        json_string(version_sha),
        validated.len(),
        rejected_count,
    ));

    // Skip entire write if another worker already completed this (run, version) key.
    let stmts = format!(
        "BEGIN TRANSACTION;\n\
LET $done = (SELECT * FROM {doc_rid} WHERE status = 'completed');\n\
IF count($done) = 0 {{\n{body}}};\n\
COMMIT TRANSACTION;"
    );
    db.sql(&stmts).await?;
    Ok(())
}

fn opt_str(v: Option<&str>) -> String {
    match v {
        Some(s) => json_string(s),
        None => "NONE".to_string(),
    }
}

fn extraction_doc_rid(run_id: &str, corpus_id: &str, archive_id: &str, version_sha: &str) -> String {
    let key = sha256_hex(format!("{run_id}|{corpus_id}|{archive_id}|{version_sha}").as_bytes());
    format!("extraction_doc:`{key}`")
}

async fn doc_already_done(
    db: &SurrealHttp,
    cfg: &Config,
    run_id: &str,
    archive_id: &str,
    version_sha: &str,
) -> Result<bool> {
    let q = format!(
        "SELECT status FROM extraction_doc WHERE run_id = {} AND corpus_id = {} AND archive_id = {} AND version_sha256 = {} LIMIT 1;",
        json_string(run_id),
        json_string(&cfg.corpus_id),
        json_string(archive_id),
        json_string(version_sha),
    );
    let rows = db.sql(&q).await?;
    let status = rows
        .first()
        .and_then(|v| v.as_array())
        .and_then(|a| a.first())
        .and_then(|o| o.get("status"))
        .and_then(|s| s.as_str());
    Ok(status == Some("completed"))
}

async fn mark_extraction_doc(
    db: &SurrealHttp,
    cfg: &Config,
    run_id: &str,
    archive_id: &str,
    version_sha: &str,
    status: &str,
    candidate_count: usize,
    rejected_count: usize,
    message: Option<&str>,
) -> Result<()> {
    let ver = if version_sha.is_empty() {
        "unknown"
    } else {
        version_sha
    };
    let rid = extraction_doc_rid(run_id, &cfg.corpus_id, archive_id, ver);
    let stmt = format!(
        "UPSERT {rid} SET run_id = {}, corpus_id = {}, archive_id = {}, version_sha256 = {}, status = {}, candidate_count = {}, rejected_count = {}, message = {}, started_at = time::now(), finished_at = time::now();",
        json_string(run_id),
        json_string(&cfg.corpus_id),
        json_string(archive_id),
        json_string(ver),
        json_string(status),
        candidate_count,
        rejected_count,
        opt_str(message),
    );
    db.sql(&stmt).await?;
    Ok(())
}

#[derive(Debug, Clone)]
struct ExtractionRunRow {
    corpus_id: String,
    model_id: String,
    model_base_url: String,
    prompt_id: String,
    prompt_sha256: String,
}

fn assert_run_compatible(
    existing: &ExtractionRunRow,
    corpus_id: &str,
    model_id: &str,
    base_url: &str,
    prompt_id: &str,
    prompt_sha256: &str,
    prompt_sha256_legacy: &str,
) -> Result<()> {
    if existing.corpus_id != corpus_id {
        bail!(
            "run_id already bound to corpus_id={} (requested {})",
            existing.corpus_id,
            corpus_id
        );
    }
    if existing.model_id != model_id {
        bail!(
            "incompatible model_id for run: existing={} requested={}",
            existing.model_id,
            model_id
        );
    }
    if existing.model_base_url != base_url {
        bail!(
            "incompatible model_base_url for run: existing={} requested={}",
            existing.model_base_url,
            base_url
        );
    }
    if !existing.prompt_id.is_empty()
        && !prompt_id.is_empty()
        && existing.prompt_id != prompt_id
    {
        bail!(
            "incompatible prompt_id for run: existing={} requested={}",
            existing.prompt_id,
            prompt_id
        );
    }
    if !prompt_sha_compatible(
        &existing.prompt_sha256,
        prompt_sha256,
        prompt_sha256_legacy,
    ) {
        bail!(
            "incompatible prompt_sha256 for run: existing={} requested={} (legacy={})",
            existing.prompt_sha256,
            prompt_sha256,
            prompt_sha256_legacy
        );
    }
    Ok(())
}

fn merge_prompt_provenance(
    existing: Option<(&str, &str)>,
    prompt_id: &str,
    prompt_sha256: &str,
) -> (String, String) {
    // Preserve historically stored digests (incl. legacy) — no retroactive re-label.
    match existing {
        Some((epid, epsha)) if !epsha.is_empty() => (epid.to_string(), epsha.to_string()),
        Some((epid, _)) if !epid.is_empty() && prompt_id.is_empty() => {
            (epid.to_string(), prompt_sha256.to_string())
        }
        Some((epid, _)) if prompt_id.is_empty() => (epid.to_string(), prompt_sha256.to_string()),
        _ => (prompt_id.to_string(), prompt_sha256.to_string()),
    }
}

fn partial_failure_error(failed: usize) -> Result<()> {
    if failed > 0 {
        bail!("extract had {failed} failures");
    }
    Ok(())
}

async fn fetch_extraction_run(db: &SurrealHttp, run_id: &str) -> Result<Option<ExtractionRunRow>> {
    let q = format!(
        "SELECT corpus_id, model_id, model_base_url, prompt_id, prompt_sha256 FROM extraction_run WHERE run_id = {} LIMIT 1;",
        json_string(run_id)
    );
    let rows = db.sql(&q).await?;
    let Some(obj) = rows
        .first()
        .and_then(|v| v.as_array())
        .and_then(|a| a.first())
        .cloned()
    else {
        return Ok(None);
    };
    if obj.is_null() {
        return Ok(None);
    }
    Ok(Some(ExtractionRunRow {
        corpus_id: obj
            .get("corpus_id")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string(),
        model_id: obj
            .get("model_id")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string(),
        model_base_url: obj
            .get("model_base_url")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string(),
        prompt_id: obj
            .get("prompt_id")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string(),
        prompt_sha256: obj
            .get("prompt_sha256")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string(),
    }))
}

async fn upsert_extraction_run(
    db: &SurrealHttp,
    cfg: &Config,
    run_id: &str,
    model_id: &str,
    base_url: &str,
    status: &str,
    message: Option<&str>,
    prompt_id: &str,
    prompt_sha256: &str,
    prompt_sha256_legacy: &str,
) -> Result<()> {
    let rid = format!("extraction_run:`{}`", run_id.replace('`', ""));
    let finished = if status == "running" {
        "NONE".to_string()
    } else {
        "time::now()".to_string()
    };
    let existing = fetch_extraction_run(db, run_id).await?;
    if let Some(ref ex) = existing {
        assert_run_compatible(
            ex,
            &cfg.corpus_id,
            model_id,
            base_url,
            prompt_id,
            prompt_sha256,
            prompt_sha256_legacy,
        )?;
    }
    let (final_prompt_id, final_prompt_sha) = merge_prompt_provenance(
        existing
            .as_ref()
            .map(|e| (e.prompt_id.as_str(), e.prompt_sha256.as_str())),
        prompt_id,
        prompt_sha256,
    );

    let stmt = if existing.is_some() {
        // Resume / finish: never reset started_at; keep merged prompt provenance.
        format!(
            "UPDATE {rid} SET corpus_id = {}, model_id = {}, model_base_url = {}, prompt_id = {}, prompt_sha256 = {}, status = {}, message = {}, finished_at = {finished};",
            json_string(&cfg.corpus_id),
            json_string(model_id),
            json_string(base_url),
            json_string(&final_prompt_id),
            json_string(&final_prompt_sha),
            json_string(status),
            opt_str(message),
        )
    } else {
        format!(
            "CREATE {rid} SET run_id = {}, corpus_id = {}, model_id = {}, model_base_url = {}, prompt_id = {}, prompt_sha256 = {}, status = {}, message = {}, started_at = time::now(), finished_at = {finished};",
            json_string(run_id),
            json_string(&cfg.corpus_id),
            json_string(model_id),
            json_string(base_url),
            json_string(&final_prompt_id),
            json_string(&final_prompt_sha),
            json_string(status),
            opt_str(message),
        )
    };
    db.sql(&stmt).await?;
    Ok(())
}

fn resolve_archives(archive: Option<&str>) -> Result<Vec<String>> {
    match archive {
        None => Ok(allowlist::ARCHIVE_IDS
            .iter()
            .map(|s| (*s).to_string())
            .collect()),
        Some(id) => {
            if allowlist::is_allowed_archive_id(id) {
                return Ok(vec![id.to_string()]);
            }
            // Stage 7: explicit numeric ids beyond the eight.
            manifest::validate_archive_id(id).with_context(|| {
                format!("archive_id not on allowlist and not extensible numeric id: {id}")
            })?;
            Ok(vec![id.to_string()])
        }
    }
}

fn resolve_manifest_ids(ids: &[String]) -> Result<Vec<String>> {
    let mut out = Vec::with_capacity(ids.len());
    let mut seen = std::collections::HashSet::new();
    for id in ids {
        manifest::validate_archive_id(id)?;
        if seen.insert(id.clone()) {
            out.push(id.clone());
        }
    }
    if out.is_empty() {
        bail!("extract manifest produced no archive ids");
    }
    Ok(out)
}

async fn list_current_archive_ids(db: &SurrealHttp, cfg: &Config) -> Result<Vec<String>> {
    let q = format!(
        "SELECT archive_id FROM doc_current WHERE corpus_id = {} ORDER BY archive_id;",
        json_string(&cfg.corpus_id),
    );
    let rows = db.sql(&q).await?;
    let arr = rows
        .first()
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    let mut out = Vec::new();
    for row in arr {
        let id = row
            .get("archive_id")
            .and_then(|v| v.as_str())
            .context("doc_current.archive_id")?
            .to_string();
        manifest::validate_archive_id(&id)
            .with_context(|| format!("doc_current archive_id invalid for extract: {id}"))?;
        out.push(id);
    }
    if out.is_empty() {
        bail!(
            "doc_current is empty for corpus {} — import first (or omit --all-current)",
            cfg.corpus_id
        );
    }
    Ok(out)
}

async fn resolve_extract_archives(
    db: &SurrealHttp,
    cfg: &Config,
    opts: &ExtractOptions,
) -> Result<Vec<String>> {
    let scoped = opts.archive_id.is_some() || opts.archive_ids.is_some() || opts.all_current;
    if opts.all_current {
        if opts.archive_id.is_some() || opts.archive_ids.is_some() {
            bail!("extract: --all-current cannot combine with --archive/--manifest");
        }
        return list_current_archive_ids(db, cfg).await;
    }
    if let Some(ids) = opts.archive_ids.as_ref() {
        if opts.archive_id.is_some() {
            bail!("extract: --manifest cannot combine with --archive");
        }
        return resolve_manifest_ids(ids);
    }
    if !scoped {
        // Default remains the eight allowlisted IDs (back-compat).
        return resolve_archives(None);
    }
    resolve_archives(opts.archive_id.as_deref())
}

fn is_transaction_conflict(err: &anyhow::Error) -> bool {
    let s = format!("{err:#}").to_ascii_lowercase();
    s.contains("transaction conflict") || s.contains("conflict on index")
}

#[derive(Debug, Clone)]
struct InstalledPrompt {
    prompt_id: String,
    prompt_sha256: String,
    prompt_sha256_legacy: String,
}

/// Instruction-only digests already stored on real Stage-3 runs remain compatible with the
/// current instruction+examples digest; do not rewrite historical candidate rows.
fn prompt_sha_compatible(existing: &str, requested: &str, legacy: &str) -> bool {
    if existing.is_empty() || requested.is_empty() {
        return true;
    }
    if existing == requested {
        return true;
    }
    !legacy.is_empty() && (existing == legacy || requested == legacy)
}

fn assert_worker_matches_installed(
    installed: &InstalledPrompt,
    worker: &WorkerResponse,
) -> Result<()> {
    let wid = worker
        .prompt_id
        .as_deref()
        .filter(|s| !s.is_empty())
        .unwrap_or("uke-statement-v1");
    if wid != installed.prompt_id {
        bail!(
            "worker prompt_id mismatch: installed={} worker={}",
            installed.prompt_id,
            wid
        );
    }
    let wsha = worker.prompt_sha256.as_deref().unwrap_or("");
    if wsha.is_empty() {
        bail!("worker omitted prompt_sha256");
    }
    if wsha != installed.prompt_sha256
        && (installed.prompt_sha256_legacy.is_empty() || wsha != installed.prompt_sha256_legacy)
    {
        bail!(
            "worker prompt_sha256 mismatch: installed={} legacy={} worker={}",
            installed.prompt_sha256,
            installed.prompt_sha256_legacy,
            wsha
        );
    }
    Ok(())
}

fn resolve_installed_prompt(python: &Path, profile: Option<&str>) -> Result<InstalledPrompt> {
    let out = Command::new(python)
        .args([
            "-c",
            "from uke_extract.prompt import provenance, resolve_profile, profile_provenance; import json, sys; print(json.dumps(profile_provenance(resolve_profile(sys.argv[1])) if len(sys.argv) > 1 else provenance(), ensure_ascii=False))",
        ])
        .args(profile)
        .current_dir(python_root())
        .env("PYTHONUTF8", "1")
        .env("PYTHONIOENCODING", "utf-8")
        .output()
        .with_context(|| {
            format!(
                "failed to probe prompt provenance via {}",
                python.display()
            )
        })?;
    if !out.status.success() {
        bail!(
            "prompt provenance probe failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
    let stdout = String::from_utf8_lossy(&out.stdout);
    let meta: Value = serde_json::from_str(stdout.trim()).with_context(|| {
        format!(
            "parse prompt provenance JSON failed: {}",
            stdout.chars().take(400).collect::<String>()
        )
    })?;
    let prompt_id = meta
        .get("prompt_id")
        .and_then(|v| v.as_str())
        .unwrap_or("uke-statement-v1")
        .to_string();
    let prompt_sha256 = meta
        .get("prompt_sha256")
        .and_then(|v| v.as_str())
        .context("provenance missing prompt_sha256")?
        .to_string();
    let prompt_sha256_legacy = meta
        .get("prompt_sha256_legacy")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    if prompt_sha256.is_empty() {
        bail!("installed prompt_sha256 is empty");
    }
    Ok(InstalledPrompt {
        prompt_id,
        prompt_sha256,
        prompt_sha256_legacy,
    })
}

/// Unit-testable pure validation used by failure-mode tests.
#[cfg(test)]
pub fn validate_statement_bytes(
    raw: &[u8],
    byte_start: usize,
    byte_end: usize,
    statement_ar: &str,
) -> Result<()> {
    validate_utf8_quote_range(raw, byte_start, byte_end)?;
    let slice = &raw[byte_start..byte_end];
    let got = std::str::from_utf8(slice)?;
    if got != statement_ar {
        bail!("statement_ar does not match exact UTF-8 bytes at claimed span");
    }
    Ok(())
}

pub fn ensure_python_package(python: &Path) -> Result<()> {
    let probe = Command::new(python)
        .args(["-c", "import uke_extract, langextract; print('ok')"])
        .current_dir(python_root())
        .output()
        .context("probe python")?;
    if !probe.status.success() {
        bail!(
            "python env missing uke_extract/langextract: {}",
            String::from_utf8_lossy(&probe.stderr)
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;
    use crate::schema;
    use serde_json::Value;

    #[test]
    fn rejects_mismatched_statement_bytes() {
        let text = "قالت نورا إن الخطة جاهزة";
        let raw = text.as_bytes();
        let bad = "نص مختلف";
        let err = validate_statement_bytes(raw, 0, raw.len(), bad).unwrap_err();
        assert!(format!("{err}").contains("does not match"));
    }

    #[test]
    fn accepts_exact_arabic_span() {
        let prefix = "AAA ";
        let needle = "خطة لبناء 100 منزل";
        let mut raw = prefix.as_bytes().to_vec();
        let start = raw.len();
        raw.extend_from_slice(needle.as_bytes());
        let end = raw.len();
        validate_statement_bytes(&raw, start, end, needle).unwrap();
    }

    #[test]
    fn archive_default_is_eight() {
        let all = resolve_archives(None).unwrap();
        assert_eq!(all.len(), 8);
    }

    #[test]
    fn manifest_ids_validate_and_dedup() {
        let ids = resolve_manifest_ids(&[
            "99593".into(),
            "62253".into(),
            "99593".into(),
        ])
        .unwrap();
        assert_eq!(ids, vec!["99593", "62253"]);
        assert!(resolve_manifest_ids(&["../x".into()]).is_err());
        assert!(resolve_manifest_ids(&[]).is_err());
    }

    #[test]
    fn candidate_id_stable_for_run_version_span() {
        let cand = WorkerCandidate {
            byte_start: 10,
            byte_end: 20,
            statement_ar: "نص".into(),
            atomic_claim: None,
            evidence_ar: None,
            speaker: None,
            polarity: "neutral".into(),
            modality: "asserted".into(),
            original_date: None,
            status: "candidate".into(),
        };
        let a = candidate_id_for("run1", "c", "99593", &"a".repeat(64), &cand);
        let b = candidate_id_for("run1", "c", "99593", &"a".repeat(64), &cand);
        let c = candidate_id_for("run2", "c", "99593", &"a".repeat(64), &cand);
        assert_eq!(a, b);
        assert_ne!(a, c);
    }

    #[test]
    fn run_compat_rejects_scope_model_url_prompt_drift() {
        let existing = ExtractionRunRow {
            corpus_id: "corpus-a".into(),
            model_id: "uke-extract".into(),
            model_base_url: "http://127.0.0.1:28742/v1".into(),
            prompt_id: "uke-statement-v1".into(),
            prompt_sha256: "abc".into(),
        };
        assert!(assert_run_compatible(
            &existing,
            "corpus-b",
            "uke-extract",
            "http://127.0.0.1:28742/v1",
            "",
            "",
            ""
        )
        .unwrap_err()
        .to_string()
        .contains("corpus"));
        assert!(assert_run_compatible(
            &existing,
            "corpus-a",
            "other-model",
            "http://127.0.0.1:28742/v1",
            "",
            "",
            ""
        )
        .unwrap_err()
        .to_string()
        .contains("model_id"));
        assert!(assert_run_compatible(
            &existing,
            "corpus-a",
            "uke-extract",
            "http://127.0.0.1:29999/v1",
            "",
            "",
            ""
        )
        .unwrap_err()
        .to_string()
        .contains("model_base_url"));
        assert!(assert_run_compatible(
            &existing,
            "corpus-a",
            "uke-extract",
            "http://127.0.0.1:28742/v1",
            "uke-statement-v2",
            "abc",
            ""
        )
        .unwrap_err()
        .to_string()
        .contains("prompt"));
        assert!(assert_run_compatible(
            &existing,
            "corpus-a",
            "uke-extract",
            "http://127.0.0.1:28742/v1",
            "uke-statement-v1",
            "abc",
            ""
        )
        .is_ok());
        assert!(assert_run_compatible(
            &existing,
            "corpus-a",
            "uke-extract",
            "http://127.0.0.1:28742/v1",
            "",
            "",
            ""
        )
        .is_ok());
        let legacy_row = ExtractionRunRow {
            prompt_sha256: "c78c69b52fa0091aee5deca5007e1a0d1dfa953906a04773a6b030516d3d1d68"
                .into(),
            ..existing.clone()
        };
        assert!(assert_run_compatible(
            &legacy_row,
            "corpus-a",
            "uke-extract",
            "http://127.0.0.1:28742/v1",
            "uke-statement-v1",
            "newdigest",
            "c78c69b52fa0091aee5deca5007e1a0d1dfa953906a04773a6b030516d3d1d68"
        )
        .is_ok());
    }

    #[test]
    fn merge_prompt_preserves_on_empty_resume() {
        let (pid, psha) =
            merge_prompt_provenance(Some(("uke-statement-v1", "abc")), "", "");
        assert_eq!(pid, "uke-statement-v1");
        assert_eq!(psha, "abc");
        let (pid2, psha2) =
            merge_prompt_provenance(Some(("uke-statement-v1", "abc")), "uke-statement-v1", "abc");
        assert_eq!(pid2, "uke-statement-v1");
        assert_eq!(psha2, "abc");
        let (pid3, psha3) = merge_prompt_provenance(None, "uke-statement-v1", "abc");
        assert_eq!(pid3, "uke-statement-v1");
        assert_eq!(psha3, "abc");
    }

    async fn regress_db() -> Option<(SurrealHttp, Config)> {
        // Unique DB per test avoids parallel schema::apply_schema txn conflicts.
        let db_name = format!("extract_regress_{}", Uuid::new_v4().simple());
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
        if let Err(e) = schema::apply_schema(&db).await {
            panic!("extract_regress schema apply failed ({db_name}): {e:#}");
        }
        Some((db, cfg))
    }

    fn row_str(row: &Value, key: &str) -> String {
        row.get(key)
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string()
    }

    async fn fetch_run(db: &SurrealHttp, run_id: &str) -> Value {
        let q = format!(
            "SELECT * FROM extraction_run WHERE run_id = {} LIMIT 1;",
            json_string(run_id)
        );
        let rows = db.sql(&q).await.unwrap();
        rows.first()
            .and_then(|v| v.as_array())
            .and_then(|a| a.first())
            .cloned()
            .unwrap_or(Value::Null)
    }

    #[tokio::test]
    async fn surreal3_full_skip_preserves_prompt_and_started_at() {
        let Some((db, cfg)) = regress_db().await else {
            eprintln!("skip: Surreal unavailable");
            return;
        };
        let run_id = format!("regress-skip-{}", Uuid::new_v4());
        upsert_extraction_run(
            &db,
            &cfg,
            &run_id,
            "uke-extract",
            "http://127.0.0.1:28742/v1",
            "running",
            None,
            "uke-statement-v1",
            "deadbeef",
            "",
        )
        .await
        .unwrap();
        let first = fetch_run(&db, &run_id).await;
        let started = first.get("started_at").cloned().unwrap();
        tokio::time::sleep(Duration::from_millis(30)).await;
        // Full-skip finish: empty prompt fields must not wipe provenance / started_at.
        upsert_extraction_run(
            &db,
            &cfg,
            &run_id,
            "uke-extract",
            "http://127.0.0.1:28742/v1",
            "completed",
            None,
            "",
            "",
            "",
        )
        .await
        .unwrap();
        let second = fetch_run(&db, &run_id).await;
        assert_eq!(row_str(&second, "prompt_id"), "uke-statement-v1");
        assert_eq!(row_str(&second, "prompt_sha256"), "deadbeef");
        assert_eq!(second.get("started_at"), Some(&started));
        assert_eq!(row_str(&second, "status"), "completed");
    }

    #[tokio::test]
    async fn surreal3_rejects_incompatible_resume() {
        let Some((db, mut cfg)) = regress_db().await else {
            eprintln!("skip: Surreal unavailable");
            return;
        };
        let run_id = format!("regress-compat-{}", Uuid::new_v4());
        upsert_extraction_run(
            &db,
            &cfg,
            &run_id,
            "uke-extract",
            "http://127.0.0.1:28742/v1",
            "running",
            None,
            "uke-statement-v1",
            "deadbeef",
            "",
        )
        .await
        .unwrap();
        let err_model = upsert_extraction_run(
            &db,
            &cfg,
            &run_id,
            "other-model",
            "http://127.0.0.1:28742/v1",
            "running",
            None,
            "",
            "",
            "",
        )
        .await
        .unwrap_err();
        assert!(
            format!("{err_model:#}").contains("model_id"),
            "{err_model:#}"
        );
        let err_url = upsert_extraction_run(
            &db,
            &cfg,
            &run_id,
            "uke-extract",
            "http://127.0.0.1:29999/v1",
            "running",
            None,
            "",
            "",
            "",
        )
        .await
        .unwrap_err();
        assert!(
            format!("{err_url:#}").contains("model_base_url"),
            "{err_url:#}"
        );
        let err_prompt = upsert_extraction_run(
            &db,
            &cfg,
            &run_id,
            "uke-extract",
            "http://127.0.0.1:28742/v1",
            "running",
            None,
            "uke-statement-v2",
            "cafebabe",
            "",
        )
        .await
        .unwrap_err();
        assert!(
            format!("{err_prompt:#}").contains("prompt"),
            "{err_prompt:#}"
        );
        cfg.corpus_id = "other-corpus".into();
        let err_scope = upsert_extraction_run(
            &db,
            &cfg,
            &run_id,
            "uke-extract",
            "http://127.0.0.1:28742/v1",
            "running",
            None,
            "",
            "",
            "",
        )
        .await
        .unwrap_err();
        assert!(format!("{err_scope:#}").contains("corpus"), "{err_scope:#}");
    }

    #[tokio::test]
    async fn atomic_candidates_preserve_legacy_id_and_share_the_quote() {
        let Some((db, cfg)) = regress_db().await else {
            eprintln!("skip: Surreal unavailable");
            return;
        };
        db.sql("DEFINE INDEX statement_candidate_span ON TABLE statement_candidate FIELDS run_id, corpus_id, archive_id, version_sha256, byte_start, byte_end UNIQUE;").await.unwrap();
        assert!(schema::require_atomic_candidate_schema(&db).await.is_err());

        let text = "En 2024, la Ville pouvait ouvrir le pont aux piétons et devait le fermer aux camions de nuit.";
        let version = sha256_hex(text.as_bytes());
        let archive = "1";
        let legacy = WorkerCandidate {
            byte_start: 0,
            byte_end: text.len(),
            statement_ar: text.into(),
            atomic_claim: None,
            evidence_ar: None,
            speaker: None,
            polarity: "positive".into(),
            modality: "possible".into(),
            original_date: Some("2024".into()),
            status: "candidate".into(),
        };
        let legacy_id = candidate_id_for("legacy", &cfg.corpus_id, archive, &version, &legacy);
        let write_legacy =
            validate_candidate(text.as_bytes(), &cfg, archive, &version, &legacy).unwrap();
        persist_doc_once(
            &db,
            &cfg,
            "legacy",
            archive,
            &version,
            "uke-extract",
            "uke-statement-v1",
            "legacy",
            &[write_legacy],
            0,
        )
        .await
        .unwrap();
        let before = db.sql("SELECT * FROM statement_candidate;").await.unwrap();
        schema::enable_atomic_candidates(&db).await.unwrap();
        schema::apply_schema(&db).await.unwrap();
        schema::require_atomic_candidate_schema(&db).await.unwrap();
        assert_eq!(
            before,
            db.sql("SELECT * FROM statement_candidate;").await.unwrap()
        );

        let mut a = legacy.clone();
        a.atomic_claim = Some(AtomicClaim {
            profile: "law".into(),
            subject: "la Ville".into(),
            relation: "ouvrir".into(),
            object: "le pont".into(),
            scope: "aux piétons".into(),
        });
        let mut b = a.clone();
        let b_claim = b.atomic_claim.as_mut().unwrap();
        b_claim.relation = "fermer".into();
        b_claim.scope = "aux camions de nuit".into();
        b.modality = "necessary".into();
        let validated = [&a, &b].map(|candidate| {
            validate_candidate(text.as_bytes(), &cfg, archive, &version, candidate).unwrap()
        });
        let ids = [&a, &b].map(|candidate| {
            candidate_id_for("atomic", &cfg.corpus_id, archive, &version, candidate)
        });
        assert_ne!(ids[0], ids[1]);
        let mut scope_changed = a.clone();
        scope_changed.atomic_claim.as_mut().unwrap().scope = "aux piétons de nuit".into();
        assert_ne!(
            ids[0],
            candidate_id_for("atomic", &cfg.corpus_id, archive, &version, &scope_changed)
        );
        for batch in [
            &validated[..],
            &[validated[1].clone(), validated[0].clone()][..],
        ] {
            persist_doc_once(
                &db,
                &cfg,
                "atomic",
                archive,
                &version,
                "uke-extract",
                "uke-atomic-law-v1",
                "fixture",
                batch,
                0,
            )
            .await
            .unwrap();
        }
        let rows = db.sql("SELECT * FROM statement_candidate;").await.unwrap();
        let candidates = rows[0].as_array().unwrap();
        assert_eq!(candidates.len(), 3);
        let row = |id: &str| {
            candidates
                .iter()
                .find(|row| row["candidate_id"] == id)
                .unwrap()
        };
        assert_eq!(row(&legacy_id), &before[0][0]);
        assert_eq!(row(&ids[0])["quote_uri"], row(&ids[1])["quote_uri"]);
        assert_eq!(row(&ids[0])["modality"], "possible");
        assert_eq!(row(&ids[1])["modality"], "necessary");
        assert_eq!(row(&ids[1])["original_date"], "2024");
        assert_eq!(row(&ids[1])["atomic_claim"]["scope"], "aux camions de nuit");
    }

    #[tokio::test]
    async fn surreal3_concurrent_persist_does_not_clobber_completed_or_status() {
        let Some((db, cfg)) = regress_db().await else {
            eprintln!("skip: Surreal unavailable");
            return;
        };
        let run_id = format!("regress-race-{}", Uuid::new_v4());
        let archive_id = "99593";
        let version_sha = "a".repeat(64);
        let cand = ValidatedCandidate {
            byte_start: 0,
            byte_end: 3,
            quote_uri: format!(
                "uke://quote/{}/{}/{}/0/3",
                cfg.corpus_id, archive_id, version_sha
            ),
            statement_ar: "نص".into(),
            atomic_claim: None,
            evidence_ar: None,
            speaker: None,
            polarity: "unknown".into(),
            modality: "unknown".into(),
            original_date: None,
        };
        persist_doc_once(
            &db,
            &cfg,
            &run_id,
            archive_id,
            &version_sha,
            "uke-extract",
            "uke-statement-v1",
            "deadbeef",
            &[cand.clone()],
            0,
        )
        .await
        .unwrap();

        let cid = candidate_id_for(
            &run_id,
            &cfg.corpus_id,
            archive_id,
            &version_sha,
            &WorkerCandidate {
                byte_start: 0,
                byte_end: 3,
                statement_ar: "نص".into(),
                atomic_claim: None,
                evidence_ar: None,
                speaker: None,
                polarity: "unknown".into(),
                modality: "unknown".into(),
                original_date: None,
                status: "candidate".into(),
            },
        );
        let promote = format!(
            "UPDATE statement_candidate:`{cid}` SET status = 'accepted';"
        );
        db.sql(&promote).await.unwrap();

        // Second worker with same key must not overwrite completed doc counts or accepted status.
        let other = ValidatedCandidate {
            statement_ar: "نص".into(),
            atomic_claim: None,
            ..cand
        };
        persist_doc_once(
            &db,
            &cfg,
            &run_id,
            archive_id,
            &version_sha,
            "uke-extract",
            "uke-statement-v1",
            "deadbeef",
            &[other],
            9,
        )
        .await
        .unwrap();

        let doc_q = format!(
            "SELECT status, candidate_count, rejected_count FROM extraction_doc WHERE run_id = {} AND archive_id = {} AND version_sha256 = {} LIMIT 1;",
            json_string(&run_id),
            json_string(archive_id),
            json_string(&version_sha),
        );
        let doc = db
            .sql(&doc_q)
            .await
            .unwrap()
            .first()
            .and_then(|v| v.as_array())
            .and_then(|a| a.first())
            .cloned()
            .unwrap();
        assert_eq!(row_str(&doc, "status"), "completed");
        assert_eq!(doc.get("candidate_count").and_then(|v| v.as_u64()), Some(1));
        assert_eq!(doc.get("rejected_count").and_then(|v| v.as_u64()), Some(0));

        let cand_q = format!(
            "SELECT status FROM statement_candidate:`{cid}`;"
        );
        let st = db
            .sql(&cand_q)
            .await
            .unwrap()
            .first()
            .and_then(|v| v.as_array())
            .and_then(|a| a.first())
            .and_then(|o| o.get("status"))
            .and_then(|s| s.as_str())
            .unwrap_or("")
            .to_string();
        assert_eq!(st, "accepted");
    }

    fn python_worker_fixture(script: &str) -> std::process::Child {
        Command::new(default_python())
            .args(["-c", script])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("start controlled Python worker")
    }

    #[tokio::test]
    async fn worker_exchange_preserves_response_and_stderr() {
        let mut child = python_worker_fixture(
            "import json, sys\n\
             sys.stdout.buffer.write(b' ' * 1048576)\n\
             sys.stdout.buffer.flush()\n\
             sys.stderr.buffer.write(b'x' * 1048576)\n\
             sys.stderr.buffer.flush()\n\
             request = json.load(sys.stdin)\n\
             print(json.dumps({'ok': len(request['text']) == 1048576, 'model_id': request['model_id']}))",
        );
        let request =
            serde_json::to_vec(&json!({"model_id": "fixture", "text": "a".repeat(1 << 20)}))
                .unwrap();
        let output = exchange_worker(&mut child, request, Duration::from_secs(5))
            .await
            .unwrap();
        assert!(output.status.success());
        let response: WorkerResponse = serde_json::from_slice(&output.stdout).unwrap();
        assert!(response.ok);
        assert_eq!(response.model_id.as_deref(), Some("fixture"));
        assert_eq!(output.stderr, vec![b'x'; 1 << 20]);
    }

    #[tokio::test]
    async fn worker_exchange_timeout_is_material() {
        for (stage, script) in [
            ("stdin", "import time; time.sleep(5)"),
            (
                "stdout",
                "import os, sys, time; sys.stdin.buffer.read(); os.close(2); time.sleep(5)",
            ),
            (
                "stderr",
                "import os, sys, time; sys.stdin.buffer.read(); os.close(1); time.sleep(5)",
            ),
            (
                "exit",
                r#"import os, sys, time; sys.stdin.buffer.read(); print('{"ok": true}', flush=True); os.close(1); os.close(2); time.sleep(5)"#,
            ),
        ] {
            let mut child = python_worker_fixture(script);
            let started = std::time::Instant::now();
            let request = vec![b'x'; 1024 * 1024];
            let result = exchange_worker(&mut child, request, Duration::from_secs(1)).await;
            assert!(
                started.elapsed() < Duration::from_secs(4),
                "blocked on {stage}: {result:?}"
            );
            let error = result.unwrap_err();
            assert!(
                error.to_string().contains("timed out"),
                "{stage}: {error:#}"
            );
            // The caller must be able to observe exit immediately, without blocking.
            let status = child
                .try_wait()
                .unwrap()
                .expect("worker exited before return");
            assert!(!status.success(), "{stage}: worker was not killed");
            assert!(is_material_failure(&error), "{stage}: {error:#}");
        }
    }

    #[test]
    fn extract_report_partial_failures_are_errors() {
        // Contract: callers (CLI) must treat failed>0 as hard error; helper encodes that.
        assert!(partial_failure_error(2).is_err());
        assert!(partial_failure_error(0).is_ok());
    }

    #[test]
    fn installed_prompt_digest_includes_examples_not_instruction_only() {
        let python = default_python();
        if ensure_python_package(&python).is_err() {
            eprintln!("skip: python package unavailable");
            return;
        }
        let out = Command::new(&python)
            .args([
                "-c",
                "from uke_extract.prompt import prompt_sha256, PROMPT_DESCRIPTION, provenance\n\
import hashlib, json\n\
cur = prompt_sha256()\n\
legacy = hashlib.sha256(PROMPT_DESCRIPTION.encode('utf-8')).hexdigest()\n\
meta = provenance()\n\
print(cur)\n\
print(legacy)\n\
print(meta.get('prompt_sha256_legacy', ''))\n\
print(meta['prompt_id'])\n",
            ])
            .current_dir(python_root())
            .env("PYTHONUTF8", "1")
            .output()
            .expect("python provenance probe");
        assert!(
            out.status.success(),
            "stderr={}",
            String::from_utf8_lossy(&out.stderr)
        );
        let stdout = String::from_utf8_lossy(&out.stdout);
        let mut lines = stdout.lines().filter(|l| !l.trim().is_empty());
        let current = lines.next().expect("current sha");
        let instruction_only = lines.next().expect("legacy sha");
        let exported_legacy = lines.next().expect("exported legacy");
        let prompt_id = lines.next().expect("prompt id");
        assert_ne!(
            current, instruction_only,
            "prompt_sha256 must cover examples, not instruction text alone"
        );
        assert_eq!(exported_legacy, instruction_only);
        assert_eq!(prompt_id, "uke-statement-v1");
    }

    #[test]
    fn prompt_sha_compatible_allows_legacy_migration() {
        let current = "newdigest";
        let legacy = "c78c69b52fa0091aee5deca5007e1a0d1dfa953906a04773a6b030516d3d1d68";
        assert!(prompt_sha_compatible(legacy, current, legacy));
        assert!(prompt_sha_compatible(current, current, legacy));
        assert!(prompt_sha_compatible("", current, legacy));
        assert!(!prompt_sha_compatible("other", current, legacy));
    }

    #[test]
    fn worker_prompt_mismatch_rejected_before_persist() {
        let installed = InstalledPrompt {
            prompt_id: "uke-statement-v1".into(),
            prompt_sha256: "aaa".into(),
            prompt_sha256_legacy: "bbb".into(),
        };
        let bad = WorkerResponse {
            ok: true,
            error: None,
            model_id: Some("uke-extract".into()),
            prompt_id: Some("uke-statement-v1".into()),
            prompt_sha256: Some("ccc".into()),
            candidates: vec![],
            rejected: vec![],
        };
        let err = assert_worker_matches_installed(&installed, &bad).unwrap_err();
        assert!(
            format!("{err:#}").contains("prompt_sha256"),
            "{err:#}"
        );
        let good = WorkerResponse {
            prompt_sha256: Some("aaa".into()),
            ..bad
        };
        assert!(assert_worker_matches_installed(&installed, &good).is_ok());
        let legacy_ok = WorkerResponse {
            prompt_sha256: Some("bbb".into()),
            ..good
        };
        assert!(assert_worker_matches_installed(&installed, &legacy_ok).is_ok());
    }
}

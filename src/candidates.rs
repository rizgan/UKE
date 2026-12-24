//! Stage 3 — list/read statement candidates from SurrealDB.

use crate::config::Config;
use crate::surreal::{json_string, SurrealHttp};
use anyhow::{bail, Context, Result};
use serde_json::Value;

pub async fn list_candidates(
    db: &SurrealHttp,
    cfg: &Config,
    archive_id: Option<&str>,
    run_id: Option<&str>,
    status: &str,
    limit: usize,
    json_out: bool,
) -> Result<()> {
    let mut where_parts = vec![format!("corpus_id = {}", json_string(&cfg.corpus_id))];
    if let Some(a) = archive_id {
        where_parts.push(format!("archive_id = {}", json_string(a)));
    }
    if let Some(r) = run_id {
        where_parts.push(format!("run_id = {}", json_string(r)));
    }
    if !status.is_empty() && status != "all" {
        where_parts.push(format!("status = {}", json_string(status)));
    }
    let where_sql = where_parts.join(" AND ");
    let q = format!(
        "SELECT candidate_id, run_id, archive_id, version_sha256, byte_start, byte_end, quote_uri, speaker, polarity, modality, original_date, status, created_at, statement_ar, atomic_claim FROM statement_candidate WHERE {where_sql} ORDER BY created_at DESC LIMIT {limit};"
    );
    let rows = db.sql(&q).await?;
    let items = rows.first().cloned().unwrap_or(Value::Array(vec![]));
    if json_out {
        println!("{}", serde_json::to_string_pretty(&items)?);
    } else {
        let arr = items.as_array().cloned().unwrap_or_default();
        if arr.is_empty() {
            println!("(no candidates)");
            return Ok(());
        }
        for row in arr {
            let id = row
                .get("candidate_id")
                .and_then(|v| v.as_str())
                .unwrap_or("?");
            let arch = row
                .get("archive_id")
                .and_then(|v| v.as_str())
                .unwrap_or("?");
            let preview = row
                .get("statement_ar")
                .and_then(|v| v.as_str())
                .map(preview_chars)
                .unwrap_or_default();
            let uri = row.get("quote_uri").and_then(|v| v.as_str()).unwrap_or("");
            println!("{id}\t{arch}\t{preview}");
            println!("  {uri}");
        }
    }
    Ok(())
}

fn preview_chars(s: &str) -> String {
    let mut out: String = s.chars().take(120).collect();
    if s.chars().count() > 120 {
        out.push('…');
    }
    out
}

pub async fn read_candidate(
    db: &SurrealHttp,
    cfg: &Config,
    candidate_id: &str,
    json_out: bool,
) -> Result<()> {
    let q = format!(
        "SELECT * FROM statement_candidate WHERE candidate_id = {} AND corpus_id = {} LIMIT 1;",
        json_string(candidate_id),
        json_string(&cfg.corpus_id),
    );
    let rows = db.sql(&q).await?;
    let row = rows
        .first()
        .and_then(|v| v.as_array())
        .and_then(|a| a.first())
        .cloned()
        .context("candidate not found")?;
    if json_out {
        println!("{}", serde_json::to_string_pretty(&row)?);
    } else {
        println!(
            "candidate_id: {}",
            row.get("candidate_id")
                .and_then(|v| v.as_str())
                .unwrap_or("")
        );
        println!(
            "archive_id: {}",
            row.get("archive_id").and_then(|v| v.as_str()).unwrap_or("")
        );
        println!(
            "quote_uri: {}",
            row.get("quote_uri").and_then(|v| v.as_str()).unwrap_or("")
        );
        println!(
            "speaker: {}",
            row.get("speaker").and_then(|v| v.as_str()).unwrap_or("-")
        );
        println!(
            "polarity/modality: {} / {}",
            row.get("polarity").and_then(|v| v.as_str()).unwrap_or("?"),
            row.get("modality").and_then(|v| v.as_str()).unwrap_or("?")
        );
        println!(
            "original_date: {}",
            row.get("original_date")
                .and_then(|v| v.as_str())
                .unwrap_or("-")
        );
        println!(
            "status: {}",
            row.get("status").and_then(|v| v.as_str()).unwrap_or("?")
        );
        println!("--- statement_ar ---");
        println!(
            "{}",
            row.get("statement_ar")
                .and_then(|v| v.as_str())
                .unwrap_or("")
        );
        if let Some(ev) = row.get("evidence_ar").and_then(|v| v.as_str()) {
            println!("--- evidence_ar ---");
            println!("{ev}");
        }
        println!("--- provenance ---");
        println!(
            "run_id={} model_id={} prompt_id={} prompt_sha256={}",
            row.get("run_id").and_then(|v| v.as_str()).unwrap_or(""),
            row.get("model_id").and_then(|v| v.as_str()).unwrap_or(""),
            row.get("prompt_id").and_then(|v| v.as_str()).unwrap_or(""),
            row.get("prompt_sha256")
                .and_then(|v| v.as_str())
                .unwrap_or(""),
        );
    }
    Ok(())
}

pub async fn require_candidate_id(candidate_id: &str) -> Result<()> {
    if candidate_id.trim().is_empty() {
        bail!("candidate_id required");
    }
    Ok(())
}

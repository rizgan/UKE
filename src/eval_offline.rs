//! Offline evaluation driver (stage 7).
//!
//! Questions and expected evidence live outside the index. This module retrieves
//! top-K hits and records quote URIs + timings. Coverage scoring is a pure
//! post-pass over expected ids/uris vs hit lists — it does not call the ranker.

use crate::aliases::AliasIndex;
use crate::config::Config;
use crate::embed_client::EmbedClient;
use crate::hybrid_search::{self, HybridSearchHit, SearchMode};
use crate::search::SearchFilters;
use crate::surreal::SurrealHttp;
use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::time::Instant;
use uuid::Uuid;

#[derive(Debug, Clone, Deserialize)]
pub struct EvalSet {
    /// Optional schema version for held-out sets (forward-compatible; unused by runner).
    #[serde(default)]
    #[allow(dead_code)]
    pub version: u32,
    pub questions: Vec<EvalQuestion>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct EvalQuestion {
    pub id: String,
    pub query: String,
    #[serde(default = "default_mode")]
    pub mode: String,
    #[serde(default = "default_lang")]
    pub lang: String,
    #[serde(default = "default_limit")]
    pub limit: usize,
    #[serde(default)]
    pub expected: EvalExpected,
}

fn default_mode() -> String {
    "lexical".into()
}
fn default_lang() -> String {
    "all".into()
}
fn default_limit() -> usize {
    5
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct EvalExpected {
    /// Archive ids that should appear somewhere in top-K.
    #[serde(default)]
    pub archive_ids: Vec<String>,
    /// Exact quote URIs that should appear in top-K.
    #[serde(default)]
    pub quote_uris: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct EvalHit {
    pub rank: usize,
    pub score: f64,
    pub archive_id: String,
    pub quote_uri: String,
    pub byte_start: usize,
    pub byte_end: usize,
    pub version_sha256: String,
    pub snippet: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct QuestionCoverage {
    pub archive_hit: Option<bool>,
    pub uri_hit: Option<bool>,
    pub hit_archives: Vec<String>,
    pub hit_quote_uris: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct EvalQuestionResult {
    pub id: String,
    pub query: String,
    pub mode: String,
    pub limit: usize,
    pub elapsed_ms: u128,
    pub hits: Vec<EvalHit>,
    pub coverage: QuestionCoverage,
    pub expected: EvalExpected,
}

#[derive(Debug, Clone, Serialize)]
pub struct EvalSummary {
    pub questions: usize,
    pub mean_elapsed_ms: f64,
    pub archive_hit_rate: Option<f64>,
    pub uri_hit_rate: Option<f64>,
    pub note: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct EvalReport {
    pub run_id: String,
    pub corpus_id: String,
    pub questions: Vec<EvalQuestionResult>,
    pub summary: EvalSummary,
}

pub fn load_eval_set(path: &Path) -> Result<EvalSet> {
    let text = std::fs::read_to_string(path)
        .with_context(|| format!("read eval set {}", path.display()))?;
    let set: EvalSet = if path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.eq_ignore_ascii_case("toml"))
        .unwrap_or(false)
    {
        toml::from_str(&text).context("parse eval set TOML")?
    } else {
        serde_json::from_str(&text).context("parse eval set JSON")?
    };
    if set.questions.is_empty() {
        bail!("eval set has no questions");
    }
    for q in &set.questions {
        if q.id.trim().is_empty() || q.query.trim().is_empty() {
            bail!("eval question id/query must be non-empty");
        }
        if q.limit == 0 || q.limit > 50 {
            bail!("eval question {} limit must be 1..=50", q.id);
        }
    }
    Ok(set)
}

/// Pure coverage: does not invoke retrieval or ranking.
pub fn score_coverage(expected: &EvalExpected, hits: &[EvalHit]) -> QuestionCoverage {
    let hit_archives: Vec<String> = {
        let mut v = Vec::new();
        for h in hits {
            if !v.iter().any(|a| a == &h.archive_id) {
                v.push(h.archive_id.clone());
            }
        }
        v
    };
    let hit_quote_uris: Vec<String> = hits.iter().map(|h| h.quote_uri.clone()).collect();

    let archive_hit = if expected.archive_ids.is_empty() {
        None
    } else {
        Some(
            expected
                .archive_ids
                .iter()
                .any(|want| hit_archives.iter().any(|got| got == want)),
        )
    };
    let uri_hit = if expected.quote_uris.is_empty() {
        None
    } else {
        Some(
            expected
                .quote_uris
                .iter()
                .any(|want| hit_quote_uris.iter().any(|got| got == want)),
        )
    };
    QuestionCoverage {
        archive_hit,
        uri_hit,
        hit_archives,
        hit_quote_uris,
    }
}

fn hits_from_hybrid(rows: &[HybridSearchHit]) -> Vec<EvalHit> {
    rows.iter()
        .map(|h| EvalHit {
            rank: h.rank,
            score: h.score,
            archive_id: h.archive_id.clone(),
            quote_uri: h.quote_uri.clone(),
            byte_start: h.byte_start,
            byte_end: h.byte_end,
            version_sha256: h.version_sha256.clone(),
            snippet: h.snippet.clone(),
        })
        .collect()
}

pub async fn run_eval(
    db: &SurrealHttp,
    cfg: &Config,
    set: &EvalSet,
    aliases: &AliasIndex,
) -> Result<EvalReport> {
    let run_id = Uuid::new_v4().to_string();
    let needs_embed = set.questions.iter().any(|q| {
        matches!(
            SearchMode::parse(&q.mode).unwrap_or(SearchMode::Lexical),
            SearchMode::Semantic | SearchMode::Hybrid
        )
    });
    let embed_client = if needs_embed {
        Some(EmbedClient::new(
            &cfg.embed_base_url,
            &cfg.embed_model_id,
            &cfg.embed_api_key,
            cfg.embed_dims,
        )?)
    } else {
        None
    };

    let mut results = Vec::with_capacity(set.questions.len());
    let mut archive_hits = 0usize;
    let mut archive_scored = 0usize;
    let mut uri_hits = 0usize;
    let mut uri_scored = 0usize;
    let mut total_ms = 0u128;

    for q in &set.questions {
        let mode = SearchMode::parse(&q.mode)?;
        let filters = SearchFilters {
            archive_id: None,
            language: Some(q.lang.clone()),
        };
        let started = Instant::now();
        let resp = hybrid_search::search_quiet(
            db,
            cfg,
            &q.query,
            q.limit,
            &filters,
            aliases,
            mode,
            embed_client.as_ref(),
            &cfg.embed_model_sha256,
            None,
            false,
        )
        .await
        .with_context(|| format!("eval search failed for question {}", q.id))?;
        let elapsed_ms = started.elapsed().as_millis();
        total_ms += elapsed_ms;
        let hits = hits_from_hybrid(&resp.hits);
        let coverage = score_coverage(&q.expected, &hits);
        if let Some(v) = coverage.archive_hit {
            archive_scored += 1;
            if v {
                archive_hits += 1;
            }
        }
        if let Some(v) = coverage.uri_hit {
            uri_scored += 1;
            if v {
                uri_hits += 1;
            }
        }
        results.push(EvalQuestionResult {
            id: q.id.clone(),
            query: q.query.clone(),
            mode: q.mode.clone(),
            limit: q.limit,
            elapsed_ms,
            hits,
            coverage,
            expected: q.expected.clone(),
        });
    }

    let n = results.len().max(1) as f64;
    let summary = EvalSummary {
        questions: results.len(),
        mean_elapsed_ms: (total_ms as f64) / n,
        archive_hit_rate: if archive_scored == 0 {
            None
        } else {
            Some((archive_hits as f64) / (archive_scored as f64))
        },
        uri_hit_rate: if uri_scored == 0 {
            None
        } else {
            Some((uri_hits as f64) / (uri_scored as f64))
        },
        note: "Rates are optional post-pass over expected fields held outside the index; not pilot acceptance metrics."
            .into(),
    };

    Ok(EvalReport {
        run_id,
        corpus_id: cfg.corpus_id.clone(),
        questions: results,
        summary,
    })
}

pub fn write_report(path: &Path, report: &EvalReport) -> Result<()> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)
                .with_context(|| format!("create eval report dir {}", parent.display()))?;
        }
    }
    let json = serde_json::to_string_pretty(report).context("serialize eval report")?;
    std::fs::write(path, json).with_context(|| format!("write eval report {}", path.display()))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coverage_archive_and_uri_independent_of_ranker() {
        let expected = EvalExpected {
            archive_ids: vec!["99593".into(), "62253".into()],
            quote_uris: vec!["uke://quote/c/99593/aaa/0/10".into()],
        };
        let hits = vec![
            EvalHit {
                rank: 1,
                score: 1.0,
                archive_id: "100369".into(),
                quote_uri: "uke://quote/c/100369/bbb/0/5".into(),
                byte_start: 0,
                byte_end: 5,
                version_sha256: "bbb".into(),
                snippet: "x".into(),
            },
            EvalHit {
                rank: 2,
                score: 0.5,
                archive_id: "99593".into(),
                quote_uri: "uke://quote/c/99593/aaa/0/10".into(),
                byte_start: 0,
                byte_end: 10,
                version_sha256: "aaa".into(),
                snippet: "y".into(),
            },
        ];
        let cov = score_coverage(&expected, &hits);
        assert_eq!(cov.archive_hit, Some(true));
        assert_eq!(cov.uri_hit, Some(true));
    }

    #[test]
    fn coverage_none_when_no_expectations() {
        let cov = score_coverage(&EvalExpected::default(), &[]);
        assert_eq!(cov.archive_hit, None);
        assert_eq!(cov.uri_hit, None);
    }

    #[test]
    fn load_eval_set_json_roundtrip() {
        let dir = std::env::temp_dir().join(format!("uke-eval-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("qs.json");
        std::fs::write(
            &path,
            r#"{
  "questions": [
    {
      "id": "q1",
      "query": "خطة",
      "limit": 5,
      "expected": { "archive_ids": ["99593"] }
    }
  ]
}"#,
        )
        .unwrap();
        let set = load_eval_set(&path).unwrap();
        assert_eq!(set.questions.len(), 1);
        assert_eq!(set.questions[0].expected.archive_ids, vec!["99593"]);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

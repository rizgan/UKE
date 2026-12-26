//! `search --follow-ups N`: multi-hop retrieval by supplemental queries.
//!
//! After the first search, an LLM sees the question and the best passages so far and proposes one
//! query for the missing link (or STOP); each query is searched with the same mode and reranking,
//! and the per-query lists are interleaved. The generator is the Python worker
//! `uke_reader.next_query` (local LLM first, capped cloud fallback). Any generator or search
//! failure ends the rounds and keeps the hits found so far.
//! MuSiQue/2Wiki/HotpotQA, 50 questions: R@5 60.5/71/95 -> 75/99/99 with two rounds
//! (docs/acceptance/multihop-retrieval-bench.md).

use crate::aliases::AliasIndex;
use crate::config::Config;
use crate::embed_client::EmbedClient;
use crate::hybrid_search::{self, HybridSearchHit, HybridSearchResponse, SearchMode};
use crate::search::SearchFilters;
use crate::surreal::SurrealHttp;
use anyhow::{ensure, Context, Result};
use serde_json::{json, Value};
use std::collections::HashSet;
use std::process::Stdio;
use std::time::Duration;
use tokio::{io::AsyncWriteExt, process::Command, time::timeout};

pub const MAX_FOLLOW_UPS: usize = 3;
/// Passages shown to the generator, as in the benchmark.
const SEEN_PASSAGES: usize = 6;
const PASSAGE_CHARS: usize = 1000;
/// Local attempt (30 s by default) plus cloud attempt (45 s) plus process start.
const WORKER_SECONDS: u64 = 120;

pub struct Searcher<'a> {
    pub db: &'a SurrealHttp,
    pub cfg: &'a Config,
    pub filters: &'a SearchFilters,
    pub aliases: &'a AliasIndex,
    pub mode: SearchMode,
    pub embed: Option<&'a EmbedClient>,
    pub rerank_pool: Option<usize>,
    pub collapse: bool,
}

impl Searcher<'_> {
    async fn run(&self, query: &str, limit: usize) -> Result<HybridSearchResponse> {
        hybrid_search::search_quiet(
            self.db,
            self.cfg,
            query,
            limit,
            self.filters,
            self.aliases,
            self.mode,
            self.embed,
            &self.cfg.embed_model_sha256,
            self.rerank_pool,
            self.collapse,
        )
        .await
    }
}

/// Returns the merged response and one step record per round
/// (`round`, `status`, `query`, `provider`, `cost_usd`, `error`).
pub async fn search(
    s: &Searcher<'_>,
    question: &str,
    limit: usize,
    rounds: usize,
) -> Result<(HybridSearchResponse, Vec<Value>)> {
    ensure!(
        rounds <= MAX_FOLLOW_UPS,
        "--follow-ups must be at most {MAX_FOLLOW_UPS}"
    );
    // Extra depth per list so that duplicates across lists do not leave the merge short.
    let depth = limit * 2;
    let first = s.run(question, depth).await?;
    let mode = first.mode.clone();
    let mut lists = vec![first.hits];
    let mut steps = Vec::new();
    for round in 1..=rounds {
        let seen: Vec<Value> = interleave(&lists)
            .iter()
            .take(SEEN_PASSAGES)
            .map(passage)
            .collect();
        let mut step = generate(question, &seen)
            .await
            .unwrap_or_else(|e| json!({"status": "unavailable", "error": format!("{e:#}")}));
        step["round"] = json!(round);
        let query = match (&step["status"], &step["query"]) {
            (Value::String(status), Value::String(q)) if status == "query" => Some(q.clone()),
            _ => None,
        };
        let Some(query) = query else {
            steps.push(step);
            break;
        };
        match s.run(&query, depth).await {
            Ok(resp) => {
                let hits = resp
                    .hits
                    .into_iter()
                    .map(|mut h| {
                        h.via = Some("follow_up");
                        h
                    })
                    .collect();
                lists.push(hits);
                steps.push(step);
            }
            Err(e) => {
                step["status"] = json!("search_error");
                step["error"] = json!(format!("{e:#}"));
                steps.push(step);
                break;
            }
        }
    }
    let mut hits = interleave(&lists);
    hits.truncate(limit);
    for (i, h) in hits.iter_mut().enumerate() {
        h.rank = i + 1;
    }
    let resp = HybridSearchResponse {
        query: question.to_string(),
        limit,
        mode,
        hits,
    };
    Ok((resp, steps))
}

/// Round-robin over the per-query lists, first occurrence of each paragraph wins.
fn interleave(lists: &[Vec<HybridSearchHit>]) -> Vec<HybridSearchHit> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    let longest = lists.iter().map(Vec::len).max().unwrap_or(0);
    for i in 0..longest {
        for list in lists {
            if let Some(h) = list.get(i) {
                if seen.insert(h.quote_uri.clone()) {
                    out.push(h.clone());
                }
            }
        }
    }
    out
}

/// A paragraph whose first line is a title (`title\ntext`, as in the benchmark corpora) is split.
fn passage(h: &HybridSearchHit) -> Value {
    let text: String = h.text.chars().take(PASSAGE_CHARS).collect();
    match text.split_once('\n') {
        Some((title, body)) if title.chars().count() <= 200 && !body.trim().is_empty() => {
            json!({"title": title.trim(), "text": body.trim()})
        }
        _ => json!({"title": "", "text": text.trim()}),
    }
}

async fn generate(question: &str, passages: &[Value]) -> Result<Value> {
    let mut child = Command::new(crate::extract::default_python())
        .args(["-m", "uke_reader.next_query"])
        .env("PYTHONPATH", std::env::current_dir()?.join("python"))
        .env("PYTHONIOENCODING", "utf-8")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .context("spawn uke_reader.next_query (create .venv / set UKE_PYTHON)")?;
    let input = serde_json::to_vec(&json!({"question": question, "passages": passages}))?;
    let output = timeout(Duration::from_secs(WORKER_SECONDS), async {
        child
            .stdin
            .take()
            .context("missing worker stdin")?
            .write_all(&input)
            .await?;
        child.wait_with_output().await.context("worker failed")
    })
    .await
    .context("follow-up worker timed out")??;
    ensure!(output.status.success(), "follow-up worker failed");
    Ok(serde_json::from_slice(&output.stdout)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hit(uri: &str) -> HybridSearchHit {
        HybridSearchHit {
            quote_uri: uri.into(),
            text: format!("Title {uri}\nBody {uri}"),
            ..Default::default()
        }
    }

    #[test]
    fn interleave_round_robin_dedupes_by_quote_uri() {
        let a = vec![hit("a1"), hit("a2"), hit("x")];
        let b = vec![hit("x"), hit("b2")];
        let uris: Vec<_> = interleave(&[a, b])
            .into_iter()
            .map(|h| h.quote_uri)
            .collect();
        assert_eq!(uris, ["a1", "x", "a2", "b2"]);
    }

    #[test]
    fn passage_splits_title_line_only_when_body_follows() {
        assert_eq!(
            passage(&hit("p")),
            json!({"title": "Title p", "text": "Body p"})
        );
        let plain = HybridSearchHit {
            text: "single paragraph".into(),
            ..Default::default()
        };
        assert_eq!(
            passage(&plain),
            json!({"title": "", "text": "single paragraph"})
        );
    }
}

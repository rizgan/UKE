use crate::{
    hybrid_search::HybridSearchHit, import_doc::fetch_version_raw, quote::QuoteUri,
    surreal::SurrealHttp,
};
use anyhow::{ensure, Context, Result};
use serde::Deserialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeSet, HashMap, HashSet};

const LIMIT: usize = 1600;
struct Passage {
    title: String,
    text: String,
    uri: String,
}

impl Passage {
    fn new(text: &str, uri: String) -> Self {
        let text = text.trim_end_matches('\n');
        let title = text
            .lines()
            .next()
            .and_then(|s| s.strip_prefix("# "))
            .unwrap_or("")
            .trim_end_matches(" #");
        Self {
            title: title.into(),
            text: text.into(),
            uri,
        }
    }
    fn body(&self) -> String {
        normalize(
            self.text
                .split_once('\n')
                .filter(|_| self.text.starts_with("# "))
                .map_or(self.text.as_str(), |(_, body)| body),
        )
    }
}

fn normalize(text: &str) -> String {
    text.to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

// Count exactly the reader's JSON representation, including its spaces and numeric IDs.
fn pack<'a>(
    rows: impl Iterator<Item = &'a Passage>,
    limit: usize,
    max: usize,
) -> (Vec<&'a Passage>, usize) {
    let mut selected = Vec::new();
    let mut encoded = String::new();
    let mut seen = HashSet::new();
    let mut size = 0;
    for row in rows {
        if !seen.insert(&row.uri) {
            continue;
        }
        let length = encoded.len();
        if length > 0 {
            encoded.push_str(", ");
        }
        encoded.push_str(&format!(
            "{{\"title\": {}, \"text\": {}, \"id\": {}}}",
            json!(row.title),
            json!(row.text),
            selected.len()
        ));
        let count = tiktoken_rs::o200k_base_singleton()
            .encode_ordinary(&format!("[{encoded}]"))
            .len();
        if count <= limit {
            selected.push(row);
            size = count;
            if selected.len() == max {
                break;
            }
        } else {
            encoded.truncate(length);
        }
    }
    (selected, size)
}

fn select(question: &str, ranked: &[Passage], document: &[Passage], anchor_count: usize) -> Value {
    let (anchors, _) = pack(ranked.iter(), 3000, anchor_count);
    let titles: Vec<_> = anchors.iter().map(|p| normalize(&p.title)).collect();
    let mentions = |body: &str, title: &str| {
        !title.is_empty() && format!(" {body} ").contains(&format!(" {title} "))
    };
    let anchor_bodies: Vec<_> = anchors.iter().map(|p| p.body()).collect();
    let query = normalize(question);
    let terms: HashSet<_> = query.split_whitespace().collect();
    let bodies: Vec<_> = document.iter().map(Passage::body).collect();
    let overlaps: Vec<BTreeSet<_>> = bodies
        .iter()
        .map(|b| b.split_whitespace().filter(|w| terms.contains(w)).collect())
        .collect();
    let mut freq = HashMap::new();
    for term in overlaps.iter().flatten() {
        *freq.entry(term).or_insert(0) += 1;
    }
    let mut scored: Vec<_> = document
        .iter()
        .enumerate()
        .map(|(i, p)| {
            let title = normalize(&p.title);
            let bridge =
                !titles.contains(&title) && anchor_bodies.iter().any(|b| mentions(b, &title));
            let reciprocal = titles
                .iter()
                .any(|t| t.contains(' ') && mentions(&bodies[i], t));
            let overlap: f64 = overlaps[i].iter().map(|w| 1.0 / (1 + freq[w]) as f64).sum();
            (p, bridge as usize + reciprocal as usize, overlap)
        })
        .collect();
    scored.sort_by(|a, b| b.1.cmp(&a.1).then(b.2.total_cmp(&a.2)));
    let (rows, tokens) = pack(
        anchors.into_iter().chain(scored.iter().map(|x| x.0)),
        LIMIT,
        usize::MAX,
    );
    json!({"token_limit":LIMIT, "tokens":tokens, "passages":rows.iter().enumerate().map(|(id,p)| json!({"id":id,"title":p.title,"text":p.text,"quote_uri":p.uri})).collect::<Vec<_>>()})
}

#[derive(Deserialize)]
struct Span {
    byte_start: usize,
    byte_end: usize,
}

pub async fn build(
    db: &SurrealHttp,
    corpus: &str,
    question: &str,
    hits: &[HybridSearchHit],
    lang: &str,
    anchor_count: usize,
) -> Result<Value> {
    let ranked: Vec<_> = hits
        .iter()
        .map(|h| Passage::new(&h.text, h.quote_uri.clone()))
        .collect();
    let mut document = Vec::new();
    // Paragraph language metadata is not available for expansion under a language filter.
    if let Some(first) = hits.first().filter(|_| lang == "all") {
        let rows = db.sql_var("SELECT byte_start, byte_end FROM paragraph WHERE corpus_id=$c AND archive_id=$a AND version_sha256=$v ORDER BY byte_start LIMIT 21;",json!({"c":corpus,"a":first.archive_id,"v":first.version_sha256})).await?;
        let spans: Vec<Span> =
            serde_json::from_value(rows.into_iter().next().context("missing paragraph rows")?)?;
        if !spans.is_empty() && spans.len() <= 20 {
            let (raw, _) =
                fetch_version_raw(db, corpus, &first.archive_id, &first.version_sha256).await?;
            ensure!(
                hex::encode(Sha256::digest(&raw)) == first.version_sha256,
                "document hash mismatch"
            );
            for span in spans {
                let text = std::str::from_utf8(
                    raw.get(span.byte_start..span.byte_end)
                        .context("invalid span")?,
                )?;
                let uri = QuoteUri {
                    corpus_id: corpus.into(),
                    archive_id: first.archive_id.clone(),
                    version_sha256: first.version_sha256.clone(),
                    byte_start: span.byte_start,
                    byte_end: span.byte_end,
                };
                document.push(Passage::new(text, uri.to_string()));
            }
        }
    }
    Ok(select(question, &ranked, &document, anchor_count))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn oversized_passage_does_not_hide_a_short_bridge_and_quotes_are_unique() {
        let anchors = [
            Passage::new(&"word ".repeat(4000), "long".into()),
            Passage::new("# Origin #\nSee River City.", "a".into()),
        ];
        let document = [
            Passage::new("Other", "b".into()),
            Passage::new("# River City #\nLocated in Ontario.", "c".into()),
            Passage::new("# Origin #\nSee River City.", "a".into()),
        ];
        let context = select("where", &anchors, &document, 6);
        let rows = context["passages"].as_array().unwrap();
        assert_eq!(
            rows.iter()
                .map(|p| p["quote_uri"].as_str().unwrap())
                .collect::<Vec<_>>(),
            ["a", "c", "b"]
        );
        assert!(context["tokens"].as_u64().unwrap() <= 1600);
        assert_eq!(rows[2]["id"], 2);
    }
}

use crate::{config::RerankConfig, markdown_score::paragraph_scorable_text};
use anyhow::{ensure, Context, Result};
use serde::Deserialize;
use serde_json::json;
use std::time::Duration;

#[derive(Deserialize)]
struct Answer {
    results: Vec<Score>,
}

#[derive(Deserialize)]
struct Score {
    index: usize,
    relevance_score: f64,
}

fn validate(results: Vec<Score>, count: usize) -> Result<Vec<f64>> {
    ensure!(
        results.len() == count,
        "reranker returned {} results for {count} documents",
        results.len()
    );
    let mut scores = vec![None; count];
    for Score {
        index,
        relevance_score,
    } in results
    {
        ensure!(
            index < count,
            "reranker index {index} out of range for {count} documents"
        );
        ensure!(
            relevance_score.is_finite(),
            "non-finite reranker score at index {index}"
        );
        ensure!(scores[index].is_none(), "repeated reranker index {index}");
        scores[index] = Some(relevance_score);
    }
    scores
        .into_iter()
        .enumerate()
        .map(|(i, s)| s.with_context(|| format!("missing reranker index {i}")))
        .collect()
}

pub(crate) fn scorable_title(bytes: &[u8]) -> String {
    let text = paragraph_scorable_text(bytes);
    let heading = text.trim();
    let title = heading.trim_start_matches('#').trim_start();
    // Optional closing heading marks must be separated by whitespace (keep "C#").
    let stripped = title.trim_end_matches('#');
    if heading.starts_with('#') && stripped.ends_with(char::is_whitespace) {
        stripped.trim_end().to_owned()
    } else {
        title.to_owned()
    }
}

fn rerank_text(title: &str, index: u32, paragraph: &str) -> String {
    let text = if index == 0 {
        scorable_title(paragraph.as_bytes())
    } else {
        let body = paragraph_scorable_text(paragraph.as_bytes());
        if title.is_empty() {
            body
        } else {
            format!("{title}\n\n{body}")
        }
    };
    text.chars().take(2000).collect()
}

pub async fn score<'a>(
    cfg: &RerankConfig,
    query: &str,
    paragraphs: impl Iterator<Item = (&'a str, u32, &'a str)>,
) -> Result<Vec<f64>> {
    let url = format!("{}/rerank", cfg.base_url.trim_end_matches('/'));
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(120))
        .build()
        .context("building reranker client")?;
    let documents: Vec<String> = paragraphs
        .map(|(title, index, paragraph)| rerank_text(title, index, paragraph))
        .collect();
    let mut scores = Vec::with_capacity(documents.len());
    for batch in documents.chunks(16) {
        let response = client
            .post(&url)
            .json(&json!({"model":cfg.model,"query":query,"documents":batch}))
            .send()
            .await
            .context("reranker request failed")?
            .error_for_status()
            .context("reranker HTTP error")?;
        let answer: Answer = response.json().await.context("invalid reranker response")?;
        scores.extend(validate(answer.results, batch.len())?);
    }
    Ok(scores)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::{
        io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
        net::TcpListener,
    };

    #[test]
    fn title_appears_once_and_counts_toward_unicode_limit() {
        assert_eq!(rerank_text("Автор", 0, "## [Автор](url) ##\r\n"), "Автор");
        assert_eq!(rerank_text("Автор", 1, "[Текст](url)"), "Автор\n\nТекст");
        assert_eq!(
            rerank_text("Автор", 2, &"Ж".repeat(2000)),
            format!("Автор\n\n{}", "Ж".repeat(1993))
        );
    }

    #[test]
    fn rejects_invalid_results() {
        let row = |index| Score {
            index,
            relevance_score: 1.,
        };
        assert!(validate(vec![row(0)], 2).is_err());
        assert!(validate(vec![row(0), row(0)], 2).is_err());
        assert!(validate(vec![row(0), row(2)], 2).is_err());
        assert!(validate(vec![row(0), row(1)], 1).is_err());
        for relevance_score in [f64::NAN, f64::INFINITY] {
            assert!(validate(
                vec![Score {
                    index: 0,
                    relevance_score
                }],
                1
            )
            .is_err());
        }
    }

    #[tokio::test]
    async fn batches_and_restores_document_order() -> Result<()> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let cfg = RerankConfig {
            base_url: format!("http://{}/v1/", listener.local_addr()?),
            model: "test".into(),
        };
        let server = tokio::spawn(async move {
            for (offset, count) in [(0, 16), (16, 16), (32, 1)] {
                let (stream, _) = listener.accept().await.unwrap();
                let mut stream = BufReader::new(stream);
                let mut headers = String::new();
                while !headers.ends_with("\r\n\r\n") {
                    assert!(stream.read_line(&mut headers).await.unwrap() > 0);
                }
                assert!(headers.starts_with("POST /v1/rerank "));
                let len = headers
                    .to_lowercase()
                    .lines()
                    .find_map(|line| line.strip_prefix("content-length: "))
                    .unwrap()
                    .parse()
                    .unwrap();
                let mut body = vec![0; len];
                stream.read_exact(&mut body).await.unwrap();
                let request: serde_json::Value = serde_json::from_slice(&body).unwrap();
                assert_eq!(request["model"], "test");
                assert_eq!(request["query"], "question");
                let docs = request["documents"].as_array().unwrap();
                assert_eq!(docs.len(), count);
                for (i, doc) in docs.iter().enumerate() {
                    let n = offset + i;
                    assert_eq!(
                        doc,
                        &if n == 0 {
                            "Ж".repeat(2000)
                        } else {
                            n.to_string()
                        }
                    );
                }
                let results: Vec<_> = (0..count)
                    .rev()
                    .map(|index| json!({"index":index,"relevance_score":offset+index}))
                    .collect();
                let body = json!({"results":results}).to_string();
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                stream.write_all(response.as_bytes()).await.unwrap();
            }
        });
        let mut inputs: Vec<_> = (0..33)
            .map(|i| format!("[{i}](https://example.org)"))
            .collect();
        inputs[0] = "Ж".repeat(2001);
        let scores = score(&cfg, "question", inputs.iter().map(|p| ("", 1, p.as_str()))).await?;
        server.await?;
        assert_eq!(scores, (0..33).map(f64::from).collect::<Vec<_>>());
        Ok(())
    }
}

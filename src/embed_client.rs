//! OpenAI-compatible embeddings client for local BGE-M3.
//! Never invents vectors on failure — errors propagate.

use anyhow::{bail, Context, Result};
use serde::Deserialize;
use serde_json::json;

pub const DEFAULT_EMBED_BASE_URL: &str = "http://127.0.0.1:28743/v1";
pub const DEFAULT_EMBED_MODEL: &str = "bge-m3";
pub const DEFAULT_EMBED_DIMS: usize = 1024;
/// Expected GGUF / model content fingerprint for BGE-M3 in this pilot.
pub const DEFAULT_EMBED_MODEL_SHA256: &str =
    "daec91ffb5dd0c27411bd71f29932917c49cf529a641d0168496c3a501e3062c";

#[derive(Clone, Debug)]
pub struct EmbedClient {
    client: reqwest::Client,
    base_url: String,
    model: String,
    api_key: String,
    expected_dims: usize,
}

#[derive(Debug, Deserialize)]
struct EmbeddingsResponse {
    data: Vec<EmbeddingItem>,
    #[serde(default)]
    model: Option<String>,
}

#[derive(Debug, Deserialize)]
struct EmbeddingItem {
    embedding: Vec<f32>,
    #[serde(default)]
    index: Option<usize>,
}

impl EmbedClient {
    pub fn new(base_url: &str, model: &str, api_key: &str, expected_dims: usize) -> Result<Self> {
        Ok(Self {
            client: reqwest::Client::builder()
                .timeout(std::time::Duration::from_secs(120))
                .build()?,
            base_url: base_url.trim_end_matches('/').to_string(),
            model: model.to_string(),
            api_key: api_key.to_string(),
            expected_dims,
        })
    }

    pub fn model(&self) -> &str {
        &self.model
    }

    pub fn expected_dims(&self) -> usize {
        self.expected_dims
    }

    /// Probe the endpoint: require configured model id and expected dims (1024 for BGE-M3).
    pub async fn validate_endpoint(&self) -> Result<()> {
        if self.expected_dims != DEFAULT_EMBED_DIMS {
            bail!(
                "misconfigured embedding dims: expected {DEFAULT_EMBED_DIMS}, got {}",
                self.expected_dims
            );
        }
        let probe = self
            .embed_texts(&[String::from("probe")])
            .await
            .context("embedding endpoint probe failed")?;
        if probe.len() != 1 || probe[0].len() != DEFAULT_EMBED_DIMS {
            bail!(
                "misconfigured embedding endpoint: expected 1x{DEFAULT_EMBED_DIMS} probe vector"
            );
        }
        Ok(())
    }

    fn assert_response_model(&self, returned: Option<&str>) -> Result<()> {
        let Some(returned) = returned.map(str::trim).filter(|s| !s.is_empty()) else {
            bail!(
                "misconfigured embedding endpoint: response omitted model id (expected {})",
                self.model
            );
        };
        let ok = returned == self.model
            || returned.ends_with(&format!("/{}", self.model))
            || returned.ends_with(&self.model);
        if !ok {
            bail!(
                "misconfigured embedding endpoint: returned model id {returned:?}, expected {}",
                self.model
            );
        }
        Ok(())
    }

    /// Embed a batch of texts. Empty input → empty output. Failures are not masked.
    pub async fn embed_texts(&self, texts: &[String]) -> Result<Vec<Vec<f32>>> {
        if texts.is_empty() {
            return Ok(Vec::new());
        }
        for (i, t) in texts.iter().enumerate() {
            if t.trim().is_empty() {
                bail!("embedding input[{i}] is empty");
            }
        }
        let url = format!("{}/embeddings", self.base_url);
        let body = json!({
            "model": self.model,
            "input": texts,
        });
        let resp = self
            .client
            .post(&url)
            .header("Authorization", format!("Bearer {}", self.api_key))
            .header("Content-Type", "application/json")
            .json(&body)
            .send()
            .await
            .with_context(|| format!("embeddings request to {url}"))?;
        let status = resp.status();
        let raw = resp.text().await.context("embeddings response body")?;
        if !status.is_success() {
            bail!("embeddings HTTP {status}: {raw}");
        }
        let parsed: EmbeddingsResponse =
            serde_json::from_str(&raw).context("parse embeddings JSON")?;
        self.assert_response_model(parsed.model.as_deref())?;
        if parsed.data.len() != texts.len() {
            bail!(
                "embeddings count mismatch: got {} vectors for {} inputs",
                parsed.data.len(),
                texts.len()
            );
        }
        // Restore order by index when provided.
        let mut ordered: Vec<Option<Vec<f32>>> = vec![None; texts.len()];
        for (fallback_i, item) in parsed.data.into_iter().enumerate() {
            let i = item.index.unwrap_or(fallback_i);
            if i >= texts.len() {
                bail!("embeddings index {i} out of range");
            }
            if item.embedding.len() != self.expected_dims {
                bail!(
                    "embedding dims {}: expected {}, got {}",
                    i,
                    self.expected_dims,
                    item.embedding.len()
                );
            }
            if item.embedding.iter().any(|x| !x.is_finite()) {
                bail!("embedding {i} contains non-finite values");
            }
            ordered[i] = Some(item.embedding);
        }
        let mut out = Vec::with_capacity(texts.len());
        for (i, slot) in ordered.into_iter().enumerate() {
            match slot {
                Some(v) => out.push(v),
                None => bail!("missing embedding for input[{i}]"),
            }
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_fingerprint_is_64_hex() {
        assert_eq!(DEFAULT_EMBED_MODEL_SHA256.len(), 64);
        assert!(DEFAULT_EMBED_MODEL_SHA256
            .chars()
            .all(|c| c.is_ascii_hexdigit()));
    }

    #[tokio::test]
    async fn live_endpoint_returns_1024_dims_or_skip() {
        let client = EmbedClient::new(
            DEFAULT_EMBED_BASE_URL,
            DEFAULT_EMBED_MODEL,
            "local",
            DEFAULT_EMBED_DIMS,
        )
        .unwrap();
        let texts = vec!["سنجار".to_string(), "Sinjar reconstruction".to_string()];
        match client.embed_texts(&texts).await {
            Ok(vecs) => {
                assert_eq!(vecs.len(), 2);
                assert_eq!(vecs[0].len(), 1024);
                assert_eq!(vecs[1].len(), 1024);
                // Distinct inputs should not produce identical vectors.
                assert_ne!(vecs[0], vecs[1]);
            }
            Err(e) => {
                let msg = format!("{e:#}");
                // Do not fake success; allow offline CI skip only when connection refused.
                if msg.contains("Connection refused")
                    || msg.contains("error sending request")
                    || msg.contains("timed out")
                {
                    eprintln!("skip live embed test: {msg}");
                } else {
                    panic!("unexpected embeddings failure: {msg}");
                }
            }
        }
    }

    #[tokio::test]
    async fn empty_batch_ok() {
        let client = EmbedClient::new(
            DEFAULT_EMBED_BASE_URL,
            DEFAULT_EMBED_MODEL,
            "local",
            DEFAULT_EMBED_DIMS,
        )
        .unwrap();
        let out = client.embed_texts(&[]).await.unwrap();
        assert!(out.is_empty());
    }

    #[test]
    fn assert_response_model_rejects_mismatch() {
        let client = EmbedClient::new(
            DEFAULT_EMBED_BASE_URL,
            DEFAULT_EMBED_MODEL,
            "local",
            DEFAULT_EMBED_DIMS,
        )
        .unwrap();
        assert!(client.assert_response_model(Some("bge-m3")).is_ok());
        assert!(client
            .assert_response_model(Some("totally-other-model"))
            .unwrap_err()
            .to_string()
            .contains("misconfigured"));
        assert!(client
            .assert_response_model(None)
            .unwrap_err()
            .to_string()
            .contains("omitted model"));
    }
}

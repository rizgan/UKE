use anyhow::{bail, Context, Result};
use std::env;
use std::path::PathBuf;

#[derive(Clone, Debug)]
pub struct Config {
    pub surreal_url: String,
    pub surreal_ns: String,
    pub surreal_db: String,
    pub surreal_user: String,
    pub surreal_pass: String,
    pub corpus_id: String,
    pub data_dir: PathBuf,
    pub llm_base_url: String,
    pub llm_model_id: String,
    pub llm_api_key: String,
    pub embed_base_url: String,
    pub embed_model_id: String,
    pub embed_model_sha256: String,
    pub embed_api_key: String,
    pub embed_dims: usize,
}

pub struct RerankConfig {
    pub base_url: String,
    pub model: String,
}

impl RerankConfig {
    pub fn from_env() -> Self {
        Self {
            base_url: env_var("UKE_RERANK_BASE_URL")
                .unwrap_or_else(|| "http://127.0.0.1:8889/v1".into()),
            model: env_var("UKE_RERANK_MODEL").unwrap_or_else(|| "bge-reranker-v2-m3".into()),
        }
    }
}

impl Config {
    pub fn load() -> Result<Self> {
        dotenv_optional();
        let surreal_url =
            env_var("UKE_SURREAL_URL").unwrap_or_else(|| "http://127.0.0.1:28741".to_string());
        let surreal_ns = env_var("UKE_SURREAL_NS").unwrap_or_else(|| "uke".to_string());
        let surreal_db = env_var("UKE_SURREAL_DB").unwrap_or_else(|| "pilot".to_string());
        let surreal_user = env_var("UKE_SURREAL_USER")
            .or_else(|| env_var("SURREAL_USER"))
            .unwrap_or_else(|| "root".to_string());
        let surreal_pass = env_var("UKE_SURREAL_PASS")
            .or_else(|| env_var("SURREAL_PASS"))
            .context("UKE_SURREAL_PASS or SURREAL_PASS must be set in .env")?;
        let corpus_id = env_var("UKE_CORPUS_ID").unwrap_or_else(|| "sinjar-pilot-8".to_string());
        let data_dir = env::var("UKE_DATA_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|_| PathBuf::from("tmp"));
        let llm_base_url =
            env_var("UKE_LLM_BASE_URL").unwrap_or_else(|| "http://127.0.0.1:28742/v1".to_string());
        let llm_model_id = env_var("UKE_LLM_MODEL").unwrap_or_else(|| "uke-extract".to_string());
        let llm_api_key = env_var("UKE_LLM_API_KEY").unwrap_or_else(|| "local".to_string());
        let embed_base_url = env_var("UKE_EMBED_BASE_URL")
            .unwrap_or_else(|| crate::embed_client::DEFAULT_EMBED_BASE_URL.to_string());
        let embed_model_id = env_var("UKE_EMBED_MODEL")
            .unwrap_or_else(|| crate::embed_client::DEFAULT_EMBED_MODEL.to_string());
        let embed_model_sha256 = env_var("UKE_EMBED_MODEL_SHA256")
            .unwrap_or_else(|| crate::embed_client::DEFAULT_EMBED_MODEL_SHA256.to_string());
        let embed_api_key = env_var("UKE_EMBED_API_KEY").unwrap_or_else(|| "local".to_string());
        let embed_dims = env_var("UKE_EMBED_DIMS")
            .and_then(|s| s.parse().ok())
            .unwrap_or(crate::embed_client::DEFAULT_EMBED_DIMS);
        Ok(Self {
            surreal_url,
            surreal_ns,
            surreal_db,
            surreal_user,
            surreal_pass,
            corpus_id,
            data_dir,
            llm_base_url,
            llm_model_id,
            llm_api_key,
            embed_base_url,
            embed_model_id,
            embed_model_sha256,
            embed_api_key,
            embed_dims,
        })
    }

    pub fn with_db(mut self, db: &str) -> Self {
        self.surreal_db = db.to_string();
        self
    }

    pub fn ensure_credentials_present(&self) -> Result<()> {
        if self.surreal_pass.is_empty() {
            bail!("SurrealDB password is empty");
        }
        Ok(())
    }
}

fn env_var(key: &str) -> Option<String> {
    env::var(key).ok().filter(|s| !s.is_empty())
}

/// Minimal `.env` loader (no extra dependency).
fn dotenv_optional() {
    let path = PathBuf::from(".env");
    if !path.exists() {
        return;
    }
    let Ok(content) = std::fs::read_to_string(&path) else {
        return;
    };
    for line in content.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        let key = k.trim();
        let mut val = v.trim().trim_matches('"').to_string();
        if env::var(key).is_ok() {
            continue;
        }
        if val.starts_with('\'') && val.ends_with('\'') && val.len() >= 2 {
            val = val[1..val.len() - 1].to_string();
        }
        unsafe {
            env::set_var(key, val);
        }
    }
}

use crate::config::Config;
use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Clone)]
pub struct SurrealHttp {
    client: reqwest::Client,
    cfg: Config,
}

#[derive(Debug, Deserialize)]
struct SqlResponseItem {
    result: Option<Value>,
    status: String,
    #[serde(default)]
    #[allow(dead_code)]
    time: Option<String>,
}

#[derive(Debug, Serialize)]
struct RpcRequest {
    id: i32,
    method: &'static str,
    params: Vec<Value>,
}

impl SurrealHttp {
    pub fn new(cfg: Config) -> Result<Self> {
        Ok(Self {
            client: reqwest::Client::builder()
                .timeout(std::time::Duration::from_secs(120))
                .build()?,
            cfg,
        })
    }

    #[allow(dead_code)]
    pub fn config(&self) -> &Config {
        &self.cfg
    }

    fn auth_header(&self) -> String {
        let token = base64::Engine::encode(
            &base64::engine::general_purpose::STANDARD,
            format!("{}:{}", self.cfg.surreal_user, self.cfg.surreal_pass),
        );
        format!("Basic {token}")
    }

    fn ns_db_headers(&self, req: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        req.header("Accept", "application/json")
            .header("Authorization", self.auth_header())
            .header("Surreal-NS", &self.cfg.surreal_ns)
            .header("Surreal-DB", &self.cfg.surreal_db)
    }

    pub async fn health(&self) -> Result<()> {
        let url = format!("{}/health", self.cfg.surreal_url.trim_end_matches('/'));
        let resp = self
            .client
            .get(&url)
            .send()
            .await
            .context("health request")?;
        if resp.status().is_success() {
            Ok(())
        } else {
            bail!("health check failed: {}", resp.status());
        }
    }

    pub async fn sql(&self, statements: &str) -> Result<Vec<Value>> {
        let url = format!("{}/sql", self.cfg.surreal_url.trim_end_matches('/'));
        let resp = self
            .ns_db_headers(self.client.post(&url))
            .header("Content-Type", "text/plain")
            .body(statements.to_string())
            .send()
            .await
            .context("sql request")?;

        let status = resp.status();
        let body = resp.text().await?;
        if !status.is_success() {
            bail!("SQL HTTP {status}: {body}");
        }
        parse_sql_response(&body)
    }

    /// Membership comes from `doc_current` for this corpus (not the importer allowlist).
    pub(crate) async fn fetch_current_versions(
        &self,
        corpus_id: &str,
        archive_filter: Option<&str>,
    ) -> Result<Vec<(String, String)>> {
        let q = format!(
            "SELECT archive_id, version_sha256 FROM doc_current WHERE corpus_id = {} ORDER BY archive_id;",
            json_string(corpus_id),
        );
        let rows = self.sql(&q).await?;
        let mut out = Vec::new();
        if let Some(arr) = rows.first().and_then(|v| v.as_array()) {
            for item in arr {
                let aid = item
                    .get("archive_id")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                let ver = item
                    .get("version_sha256")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                if aid.is_empty() || ver.is_empty() {
                    continue;
                }
                if let Some(want) = archive_filter {
                    if aid != want {
                        continue;
                    }
                }
                out.push((aid.to_string(), ver.to_string()));
            }
        }
        Ok(out)
    }

    pub async fn sql_var(&self, statements: &str, vars: Value) -> Result<Vec<Value>> {
        let params = vec![Value::String(statements.to_string()), vars];
        self.rpc_query(params).await
    }

    pub(crate) async fn rpc_query(&self, params: Vec<Value>) -> Result<Vec<Value>> {
        let url = format!("{}/rpc", self.cfg.surreal_url.trim_end_matches('/'));
        let payload = RpcRequest {
            id: 1,
            method: "query",
            params,
        };
        let resp = self
            .ns_db_headers(self.client.post(&url))
            .header("Content-Type", "application/json")
            .json(&payload)
            .send()
            .await
            .context("rpc request")?;

        let status = resp.status();
        let body = resp.text().await?;
        if !status.is_success() {
            bail!("RPC HTTP {status}: {body}");
        }
        let v: Value = serde_json::from_str(&body).context("parse rpc json")?;
        if let Some(err) = v.get("error") {
            bail!("RPC error: {err}");
        }
        let result = v.get("result").cloned().unwrap_or(Value::Null);
        if let Some(arr) = result.as_array() {
            for item in arr {
                if let Some(status) = item.get("status").and_then(|s| s.as_str()) {
                    if status != "OK" {
                        bail!("SQL statement failed: {item}");
                    }
                }
            }
            return Ok(arr
                .iter()
                .map(|item| item.get("result").cloned().unwrap_or(Value::Null))
                .collect());
        }
        Ok(vec![result])
    }

    pub async fn ensure_namespace_database(&self) -> Result<()> {
        let url = format!("{}/sql", self.cfg.surreal_url.trim_end_matches('/'));
        let ns = &self.cfg.surreal_ns;
        let db = &self.cfg.surreal_db;

        let resp_ns = self
            .client
            .post(&url)
            .header("Accept", "application/json")
            .header("Authorization", self.auth_header())
            .header("Content-Type", "text/plain")
            .body(format!("DEFINE NAMESPACE IF NOT EXISTS {ns};"))
            .send()
            .await?;
        let status_ns = resp_ns.status();
        let body_ns = resp_ns.text().await?;
        if !status_ns.is_success() {
            bail!("namespace bootstrap (ns): {status_ns} {body_ns}");
        }

        let resp_db = self
            .client
            .post(&url)
            .header("Accept", "application/json")
            .header("Authorization", self.auth_header())
            .header("Surreal-NS", ns)
            .header("Content-Type", "text/plain")
            .body(format!("DEFINE DATABASE IF NOT EXISTS {db};"))
            .send()
            .await?;
        let status_db = resp_db.status();
        let body_db = resp_db.text().await?;
        if !status_db.is_success() {
            bail!("namespace bootstrap (db): {status_db} {body_db}");
        }
        Ok(())
    }
}

fn parse_sql_response(body: &str) -> Result<Vec<Value>> {
    let items: Vec<SqlResponseItem> = serde_json::from_str(body).context("parse sql json")?;
    let mut out = Vec::new();
    for item in items {
        if item.status != "OK" {
            bail!("SQL statement failed: {:?}", item);
        }
        out.push(item.result.unwrap_or(Value::Null));
    }
    Ok(out)
}

pub fn json_string(s: &str) -> String {
    serde_json::to_string(s).unwrap_or_else(|_| "\"\"".to_string())
}
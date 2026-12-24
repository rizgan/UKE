use crate::config::Config;
use anyhow::{bail, Context, Result};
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

    /// Wait until the database answers its health check again, at most `limit`.
    pub async fn wait_healthy(&self, limit: std::time::Duration) -> bool {
        let started = std::time::Instant::now();
        loop {
            if self.health().await.is_ok() {
                return true;
            }
            if started.elapsed() >= limit {
                return false;
            }
            tokio::time::sleep(std::time::Duration::from_secs(2)).await;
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

/// The request did not reach the database or got no answer: refused, dropped or timed out
/// connection, as while the database restarts.
pub fn is_unreachable(error: &anyhow::Error) -> bool {
    error.chain().any(|cause| {
        cause
            .downcast_ref::<reqwest::Error>()
            .is_some_and(|e| e.is_connect() || e.is_request() || e.is_timeout())
    })
}

/// Run an operation that is safe to repeat again after the database comes back. A restart of
/// SurrealDB in the middle of an import lost 643 of 25 617 documents before this.
pub async fn retry_unreachable<T, F, Fut>(
    db: &SurrealHttp,
    wait: std::time::Duration,
    mut operation: F,
) -> Result<T>
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = Result<T>>,
{
    const ATTEMPTS: usize = 4;
    let mut attempt = 1;
    loop {
        match operation().await {
            Err(error) if attempt < ATTEMPTS && is_unreachable(&error) => {
                eprintln!("database unreachable, waiting for it (attempt {attempt}): {error:#}");
                db.wait_healthy(wait).await;
                attempt += 1;
            }
            result => return result,
        }
    }
}

/// SurrealQL expression reading free text bound by [`text_var`] under `name`.
///
/// SurrealDB reads a JSON-RPC string that starts like a record id as one and drops the rest:
/// `"word: word"` arrives as `word:word`, `"Viertens:Detaillierter Projektplan"` as
/// `Viertens:Detaillierter` (SurrealDB 3.2.4). Free text is therefore sent as base64 and read
/// in the query as `<string> encoding::base64::decode($name)`.
pub fn text_var(text: &str) -> Value {
    use base64::Engine as _;
    Value::String(base64::engine::general_purpose::STANDARD.encode(text.as_bytes()))
}
/// A database a test creates for itself; removed when the test ends, pass or fail.
/// Without it every run of the live tests left hundreds of databases in the shared server.
#[cfg(test)]
pub struct ScratchDb(pub SurrealHttp);

#[cfg(test)]
impl Drop for ScratchDb {
    fn drop(&mut self) {
        let cfg = self.0.cfg.clone();
        // Drop cannot await, and the test's runtime may be shutting down: use a thread and a
        // client of our own (pooled connections of the test's client belong to its runtime).
        let removed = std::thread::spawn(move || {
            let name = cfg.surreal_db.clone();
            let db = SurrealHttp::new(cfg)?;
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()?
                .block_on(db.sql(&format!("REMOVE DATABASE IF EXISTS `{name}`;")))
        })
        .join();
        match removed {
            Ok(Ok(_)) => {}
            Ok(Err(e)) => eprintln!(
                "scratch database {} not removed: {e:#}",
                self.0.cfg.surreal_db
            ),
            Err(_) => eprintln!(
                "scratch database {} not removed: panic",
                self.0.cfg.surreal_db
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn only_lost_connections_are_repeated() {
        let unreachable: anyhow::Error = reqwest::get("http://127.0.0.1:1/health")
            .await
            .map(|_| ())
            .context("rpc request")
            .unwrap_err();
        assert!(is_unreachable(&unreachable));
        assert!(!is_unreachable(&anyhow::anyhow!("SQL statement failed")));

        let Ok(mut cfg) = Config::load() else {
            eprintln!("skip: config");
            return;
        };
        cfg.surreal_url = "http://127.0.0.1:1".into();
        let db = SurrealHttp::new(cfg).unwrap();
        let zero = std::time::Duration::ZERO;
        let mut calls = 0;
        let result: Result<()> = retry_unreachable(&db, zero, || {
            calls += 1;
            let lost = calls < 3;
            async move {
                if lost {
                    reqwest::get("http://127.0.0.1:1/").await.map(|_| ())?;
                }
                Ok(())
            }
        })
        .await;
        assert!(result.is_ok());
        assert_eq!(calls, 3, "two lost connections, then success");

        let mut calls = 0;
        let result: Result<()> = retry_unreachable(&db, zero, || {
            calls += 1;
            async { Err(anyhow::anyhow!("SQL statement failed")) }
        })
        .await;
        assert!(result.is_err());
        assert_eq!(calls, 1, "a bad statement is not repeated");
    }

    /// Free text that SurrealDB would turn into a record id comes back unchanged.
    #[tokio::test]
    async fn free_text_survives_surreal_rpc() {
        let cfg = match Config::load() {
            Ok(c) => c.with_db("text_var_probe"),
            Err(e) => {
                eprintln!("skip: config ({e:#})");
                return;
            }
        };
        let Ok(db) = SurrealHttp::new(cfg) else {
            eprintln!("skip: surreal client");
            return;
        };
        if db.health().await.is_err() {
            eprintln!("skip: Surreal unavailable");
            return;
        }
        db.ensure_namespace_database().await.unwrap();
        for text in [
            "word: word",
            "Viertens:Detaillierter Projektplan",
            "x:1",
            "قال الشيخ: نعم",
            "Глава 7: касты",
            "a\"b\\c\n\tz ⟨⟩ `t`",
            "",
        ] {
            let q = format!("RETURN {};", "<string> encoding::base64::decode($t)");
            let rows = db
                .sql_var(&q, serde_json::json!({ "t": text_var(text) }))
                .await
                .unwrap();
            assert_eq!(rows[0], Value::String(text.to_string()), "{text:?}");
        }
        // What the expression protects against.
        let raw = db
            .sql_var("RETURN $t;", serde_json::json!({ "t": "word: word" }))
            .await
            .unwrap();
        assert_ne!(
            raw[0],
            Value::String("word: word".into()),
            "SurrealDB fixed the parsing"
        );
    }
}

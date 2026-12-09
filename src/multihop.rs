use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::process::Stdio;
use std::time::Duration;
use tokio::{io::AsyncWriteExt, process::Command, time::timeout};

pub async fn worker(action: &str, data: Value, seconds: u64) -> Result<Value> {
    let python = std::env::var_os("UKE_FOLLOWUP_PYTHON").context("follow-up disabled")?;
    let module_path = std::env::current_dir()?.join("python");
    let mut child = Command::new(python)
        .args(["-m", "uke_reader.followup", action])
        .env("PYTHONPATH", module_path)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()?;
    let result = timeout(Duration::from_secs(seconds), async {
        child
            .stdin
            .take()
            .context("missing worker stdin")?
            .write_all(&serde_json::to_vec(&data)?)
            .await?;
        child.wait_with_output().await.context("worker failed")
    })
    .await??;
    ensure!(result.status.success(), "worker failed");
    Ok(serde_json::from_slice(&result.stdout)?)
}

#[derive(Deserialize)]
struct Selection {
    status: String,
    refs: Vec<String>,
    tokens: u64,
}

pub fn install_selection(first: &Value, second: &Value, output: Value) -> Result<Option<Value>> {
    let selection: Selection = serde_json::from_value(output)?;
    if selection.status == "reservation_no_op" {
        return Ok(None);
    }
    ensure!(selection.status == "joint" && selection.tokens <= 1600);
    let mut pool = HashMap::new();
    for context in [first, second] {
        for row in context["passages"].as_array().context("missing passages")? {
            let uri = row["quote_uri"].as_str().context("missing quote URI")?;
            if let Some(previous) = pool.insert(uri, row) {
                let previous: &Value = previous;
                ensure!(previous["text"] == row["text"] && previous["title"] == row["title"]);
            }
        }
    }
    let mut refs = HashSet::new();
    let rows = selection
        .refs
        .iter()
        .enumerate()
        .map(|(id, uri)| {
            ensure!(refs.insert(uri), "duplicate selected quote URI");
            let mut row = (*pool.get(uri.as_str()).context("unknown quote URI")?).clone();
            row["id"] = json!(id);
            Ok(row)
        })
        .collect::<Result<Vec<_>>>()?;
    Ok(Some(
        json!({"token_limit": 1600, "tokens": selection.tokens, "passages": rows}),
    ))
}

//! Epoch 4.1 adapter manifest: stable (corpus, external_id) → numeric archive_id + source provenance.
use anyhow::{bail, Context, Result};
use serde::Deserialize;
use std::collections::HashMap;
use std::path::Path;

#[derive(Debug, Clone, Deserialize)]
pub struct AdapterManifest {
    pub schema: String,
    pub corpus_id: String,
    pub documents: Vec<AdapterDocument>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct AdapterDocument {
    pub archive_id: String,
    pub profile: String,
    pub external_id: String,
    pub source_record: String,
    pub source_object_sha256: String,
    /// SHA-256 of the UTF-8 markdown bytes imported under UKE_DATA_DIR.
    pub imported_markdown_sha256: String,
    /// JSON object describing how to reopen the upstream original, or null when derivative-only.
    #[serde(default)]
    pub original_locator: Option<serde_json::Value>,
    #[serde(default)]
    pub control_quotes: Vec<ControlQuote>,
}

#[derive(Debug, Clone, Deserialize)]
#[allow(dead_code)]
pub struct ControlQuote {
    pub label: String,
    pub byte_start: usize,
    pub byte_end: usize,
    /// SHA-256 of the UTF-8 excerpt bytes (hex).
    pub excerpt_sha256: String,
}

#[derive(Debug, Clone)]
pub struct AdapterIndex {
    pub corpus_id: String,
    by_archive: HashMap<String, AdapterDocument>,
    by_external: HashMap<(String, String), String>,
}

impl AdapterIndex {
    pub fn load(path: &Path) -> Result<Self> {
        let text = std::fs::read_to_string(path)
            .with_context(|| format!("read adapter manifest {}", path.display()))?;
        let manifest: AdapterManifest =
            serde_json::from_str(&text).with_context(|| "parse adapter manifest JSON")?;
        Self::from_manifest(manifest)
    }

    pub fn from_manifest(manifest: AdapterManifest) -> Result<Self> {
        if manifest.schema != "uke.epoch4.adapter_manifest.v1" {
            bail!("unsupported adapter manifest schema: {:?}", manifest.schema);
        }
        if manifest.documents.is_empty() {
            bail!("adapter manifest contains no documents");
        }
        let mut by_archive = HashMap::new();
        let mut by_external = HashMap::new();
        for doc in manifest.documents {
            crate::manifest::validate_archive_id(&doc.archive_id)
                .with_context(|| format!("archive_id for external {}", doc.external_id))?;
            if doc.external_id.trim().is_empty() {
                bail!("external_id must not be empty (archive {})", doc.archive_id);
            }
            if doc.source_record.trim().is_empty() {
                bail!(
                    "source_record must not be empty (archive {})",
                    doc.archive_id
                );
            }
            for (label, digest) in [
                ("source_object_sha256", &doc.source_object_sha256),
                ("imported_markdown_sha256", &doc.imported_markdown_sha256),
            ] {
                if digest.len() != 64 || !digest.chars().all(|c| c.is_ascii_hexdigit()) {
                    bail!("{label} must be 64 hex chars (archive {})", doc.archive_id);
                }
            }
            if by_archive.contains_key(&doc.archive_id) {
                bail!(
                    "duplicate archive_id in adapter manifest: {}",
                    doc.archive_id
                );
            }
            let ext_key = (manifest.corpus_id.clone(), doc.external_id.clone());
            if by_external.contains_key(&ext_key) {
                bail!(
                    "duplicate external_id in adapter manifest: {}",
                    doc.external_id
                );
            }
            by_external.insert(ext_key, doc.archive_id.clone());
            by_archive.insert(doc.archive_id.clone(), doc);
        }
        Ok(Self {
            corpus_id: manifest.corpus_id,
            by_archive,
            by_external,
        })
    }

    pub fn len(&self) -> usize {
        self.by_archive.len()
    }

    pub fn get_by_archive(&self, archive_id: &str) -> Option<&AdapterDocument> {
        self.by_archive.get(archive_id)
    }

    pub fn resolve_external(&self, corpus_id: &str, external_id: &str) -> Option<&AdapterDocument> {
        self.by_external
            .get(&(corpus_id.to_string(), external_id.to_string()))
            .and_then(|aid| self.by_archive.get(aid))
    }

    pub fn documents(&self) -> impl Iterator<Item = &AdapterDocument> {
        self.by_archive.values()
    }
}

/// True when the locator describes derivative-visible text, not a byte-reopenable upstream original.
pub fn original_locator_is_derivative(loc: &serde_json::Value) -> bool {
    if loc
        .get("note")
        .and_then(|v| v.as_str())
        .is_some_and(|s| s.to_ascii_lowercase().contains("derivative"))
    {
        return true;
    }
    match loc.get("kind").and_then(|v| v.as_str()) {
        Some("history_html_visible_text") => true,
        Some(k) if k.contains("derivative") => true,
        _ => false,
    }
}

/// `available` | `derivative` | `missing` for open_quote (not `unregistered`).
pub fn original_locator_status_for_provenance(prov: &serde_json::Value) -> &'static str {
    let Some(loc_str) = prov
        .get("original_locator_json")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
    else {
        return "missing";
    };
    let Ok(loc) = serde_json::from_str::<serde_json::Value>(loc_str) else {
        return "missing";
    };
    if original_locator_is_derivative(&loc) {
        "derivative"
    } else {
        "available"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_minimal_manifest_and_resolves_external() {
        let raw = r#"{
          "schema": "uke.epoch4.adapter_manifest.v1",
          "corpus_id": "epoch4-pilot-41",
          "documents": [{
            "archive_id": "941000001",
            "profile": "history",
            "external_id": "history/lincoln3.txt",
            "source_record": "history/lincoln3.txt",
            "source_object_sha256": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            "imported_markdown_sha256": "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
            "original_locator": {"kind": "lines", "file": "lincoln3.txt"},
            "control_quotes": []
          }]
        }"#;
        let m: AdapterManifest = serde_json::from_str(raw).unwrap();
        let idx = AdapterIndex::from_manifest(m).unwrap();
        assert_eq!(idx.len(), 1);
        let doc = idx
            .resolve_external("epoch4-pilot-41", "history/lincoln3.txt")
            .unwrap();
        assert_eq!(doc.archive_id, "941000001");
    }

    #[test]
    fn rejects_wrong_schema() {
        let raw = r#"{"schema":"other","corpus_id":"c","documents":[]}"#;
        let m: AdapterManifest = serde_json::from_str(raw).unwrap();
        assert!(AdapterIndex::from_manifest(m).is_err());
    }

    #[test]
    fn derivative_html_locator_not_available() {
        let loc = serde_json::json!({
            "kind": "history_html_visible_text",
            "member": "history/amendments.html",
            "note": "derivative_only; reopen via frozen epoch4-primary HTML member"
        });
        assert!(original_locator_is_derivative(&loc));
        let prov = serde_json::json!({
            "external_id": "history/amendments.html",
            "original_locator_json": loc.to_string(),
        });
        assert_eq!(original_locator_status_for_provenance(&prov), "derivative");
    }
}

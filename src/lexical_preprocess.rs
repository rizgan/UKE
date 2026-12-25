//! Query-independent lexical preprocess snapshot + durable cache.
//!
//! Speeds repeated CLI / long-lived MCP searches on an unchanged corpus by
//! reusing BM25 doc stats, statement analysis, and paragraph metadata without
//! changing ranking semantics or quote evidence.
//!
//! Durable cache roots (best-effort, shared immutable snapshots):
//! - `UKE_LEXICAL_CACHE_DIR` when set (explicit override)
//! - else `target/uke-lexical-cache` when that project path is usable
//! - else memory-only (never writes under `Config.data_dir` / external archives)
//!
//! Disable with `UKE_LEXICAL_CACHE=0`. Concurrent writers use exclusive `.lock`
//! ownership and UUID temp files; non-owners do not delete a peer's lock.

use crate::aliases::AliasIndex;
use crate::bm25::{Bm25Index, IndexedDoc};
use crate::config::Config;
use crate::hash::sha256_hex;
use crate::markdown_score::{
    classify_paragraph_role, paragraph_has_substantive_body, paragraph_scorable_text,
    role_term_weight, ParagraphRole,
};
use crate::normalize::{detect_source_lang, language_matches_filter, tokenize};
use crate::statement_retrieval::{
    analyze_statement_with_context, ArticleAliasContext, StatementAnalysis,
};
use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

/// Bump when preprocess / BM25 inputs change in a way that must invalidate caches.
pub const LEXICAL_PREPROCESS_ALGO_VERSION: u32 = 3;

const CACHE_FILE_MAGIC: &str = "uke-lexical-preprocess-v1";

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct CachedParagraphRow {
    pub archive_id: String,
    pub para_index: u32,
    pub byte_start: usize,
    pub byte_end: usize,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
struct CachedIndexedDoc {
    doc_id: String,
    length: f64,
    term_freqs: Vec<(String, f64)>,
    substantive_body: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
struct SnapshotFile {
    magic: String,
    algo_version: u32,
    cache_key: String,
    docs: Vec<CachedIndexedDoc>,
    rows: Vec<(String, CachedParagraphRow, String)>,
    doc_roles: Vec<(String, String)>,
    doc_phrase_concepts: Vec<(String, Vec<String>)>,
    statements: Vec<(String, StatementAnalysis)>,
    doc_langs: Vec<(String, String)>,
}

/// In-memory query-independent lexical state for one corpus view.
#[derive(Clone, Debug)]
pub struct LexicalPreprocess {
    pub index: Bm25Index,
    pub rows: Vec<(String, CachedParagraphRow, String)>,
    pub doc_roles: HashMap<String, ParagraphRole>,
    pub doc_phrase_concepts: HashMap<String, Vec<String>>,
    pub statement_by_id: HashMap<String, StatementAnalysis>,
    pub doc_langs: HashMap<String, String>,
    pub speaker_postings: HashMap<String, Vec<usize>>,
}

// Speakers inherited from context can qualify even without a lexical match.
fn speaker_postings(
    rows: &[(String, CachedParagraphRow, String)],
    statements: &HashMap<String, StatementAnalysis>,
) -> HashMap<String, Vec<usize>> {
    let mut postings: HashMap<String, Vec<usize>> = HashMap::new();
    for (i, (id, _, _)) in rows.iter().enumerate() {
        if let Some(statement) = statements.get(id).filter(|s| s.attribution.is_some()) {
            for speaker in &statement.speaker_subjects {
                postings.entry(speaker.clone()).or_default().push(i);
            }
        }
    }
    postings
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LexicalCacheKeyParts {
    pub algo_version: u32,
    pub surreal_url: String,
    pub surreal_ns: String,
    pub surreal_db: String,
    pub corpus_id: String,
    pub lang_filter: String,
    pub archive_filter: Option<String>,
    pub active_versions: Vec<(String, String)>,
    pub aliases_fingerprint: String,
}

impl LexicalCacheKeyParts {
    pub fn fingerprint(&self) -> String {
        format!("{}-{}", self.scope(), self.digest(self.algo_version))
    }

    /// One snapshot is kept per scope: a database, corpus and view (language and archive
    /// filters), so switching between `--lang` values does not rebuild every time.
    fn scope(&self) -> String {
        let archive = self.archive_filter.clone().unwrap_or_default();
        let identity = [
            &self.surreal_url,
            &self.surreal_ns,
            &self.surreal_db,
            &self.corpus_id,
            &self.lang_filter,
            &archive,
        ];
        sha256_hex(&serde_json::to_vec(&identity).expect("serialize cache identity"))
    }

    fn digest(&self, version: u32) -> String {
        let mut payload = String::new();
        payload.push_str(&format!("algo={version}\n"));
        payload.push_str(&format!("url={}\n", self.surreal_url));
        payload.push_str(&format!("ns={}\n", self.surreal_ns));
        payload.push_str(&format!("db={}\n", self.surreal_db));
        payload.push_str(&format!("corpus={}\n", self.corpus_id));
        payload.push_str(&format!("lang={}\n", self.lang_filter));
        payload.push_str(&format!(
            "archive={}\n",
            self.archive_filter.as_deref().unwrap_or("")
        ));
        payload.push_str(&format!("aliases={}\n", self.aliases_fingerprint));
        for (aid, sha) in &self.active_versions {
            payload.push_str(&format!("{aid}:{sha}\n"));
        }
        sha256_hex(payload.as_bytes())
    }
}

#[cfg(test)]
pub fn aliases_content_fingerprint(toml_text: &str) -> String {
    sha256_hex(toml_text.as_bytes())
}

pub fn cache_enabled() -> bool {
    match std::env::var("UKE_LEXICAL_CACHE") {
        Ok(v) => {
            let t = v.trim().to_ascii_lowercase();
            !(t == "0" || t == "false" || t == "off" || t == "no")
        }
        Err(_) => true,
    }
}

/// Choose durable cache root. Explicit override wins; otherwise project `target/`.
/// `project_target_ok` is false when the default target path cannot be used.
/// `data_dir` is accepted only so call sites stay explicit; it is never used as a write root.
pub fn durable_cache_dir_choice(
    override_dir: Option<PathBuf>,
    project_target_ok: bool,
    _data_dir: &Path,
) -> Option<PathBuf> {
    if let Some(p) = override_dir {
        if !p.as_os_str().is_empty() {
            return Some(p);
        }
    }
    if project_target_ok {
        return Some(PathBuf::from("target").join("uke-lexical-cache"));
    }
    None
}

/// Durable cache directory: `UKE_LEXICAL_CACHE_DIR`, else `target/uke-lexical-cache`.
/// Returns `None` for memory-only when the default target is unavailable.
/// Never implicitly writes under `cfg.data_dir` (may be an external archive tree).
pub fn resolve_cache_dir(cfg: &Config) -> Option<PathBuf> {
    let override_dir = std::env::var("UKE_LEXICAL_CACHE_DIR")
        .ok()
        .map(PathBuf::from)
        .filter(|p| !p.as_os_str().is_empty());
    let target = PathBuf::from("target").join("uke-lexical-cache");
    let project_target_ok = PathBuf::from("target").is_dir() || fs::create_dir_all(&target).is_ok();
    durable_cache_dir_choice(override_dir, project_target_ok, &cfg.data_dir)
}

/// The last preprocess built in this process, under its cache key.
type ProcessCache = Mutex<Option<(String, Arc<LexicalPreprocess>)>>;

fn process_cache() -> &'static ProcessCache {
    static CACHE: OnceLock<ProcessCache> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(None))
}

#[cfg(test)]
pub fn clear_process_cache() {
    if let Ok(mut guard) = process_cache().lock() {
        *guard = None;
    }
}

pub fn role_to_str(role: ParagraphRole) -> &'static str {
    match role {
        ParagraphRole::Body => "body",
        ParagraphRole::Heading => "heading",
        ParagraphRole::Caption => "caption",
        ParagraphRole::AttributionLead => "attribution_lead",
        ParagraphRole::MetadataOnly => "metadata_only",
    }
}

pub fn role_from_str(s: &str) -> Result<ParagraphRole> {
    Ok(match s {
        "body" => ParagraphRole::Body,
        "heading" => ParagraphRole::Heading,
        "caption" => ParagraphRole::Caption,
        "attribution_lead" => ParagraphRole::AttributionLead,
        "metadata_only" => ParagraphRole::MetadataOnly,
        other => bail!("unknown paragraph role in cache: {other}"),
    })
}

fn indexed_to_cached(doc: &IndexedDoc) -> CachedIndexedDoc {
    let mut term_freqs: Vec<(String, f64)> = doc
        .term_freqs
        .iter()
        .map(|(k, v)| (k.clone(), *v))
        .collect();
    term_freqs.sort_by(|a, b| a.0.cmp(&b.0));
    CachedIndexedDoc {
        doc_id: doc.doc_id.clone(),
        length: doc.length,
        term_freqs,
        substantive_body: doc.substantive_body,
    }
}

fn indexed_from_cached(doc: CachedIndexedDoc) -> IndexedDoc {
    IndexedDoc {
        doc_id: doc.doc_id,
        length: doc.length,
        term_freqs: doc.term_freqs.into_iter().collect(),
        substantive_body: doc.substantive_body,
    }
}

impl LexicalPreprocess {
    fn to_snapshot_file(&self, cache_key: &str) -> SnapshotFile {
        let mut docs: Vec<_> = self.index.docs().iter().map(indexed_to_cached).collect();
        docs.sort_by(|a, b| a.doc_id.cmp(&b.doc_id));
        let mut doc_roles: Vec<_> = self
            .doc_roles
            .iter()
            .map(|(k, v)| (k.clone(), role_to_str(*v).to_string()))
            .collect();
        doc_roles.sort_by(|a, b| a.0.cmp(&b.0));
        let mut doc_phrase_concepts: Vec<_> = self
            .doc_phrase_concepts
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        doc_phrase_concepts.sort_by(|a, b| a.0.cmp(&b.0));
        let mut statements: Vec<_> = self
            .statement_by_id
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        statements.sort_by(|a, b| a.0.cmp(&b.0));
        let mut doc_langs: Vec<_> = self
            .doc_langs
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        doc_langs.sort_by(|a, b| a.0.cmp(&b.0));
        let mut rows = self.rows.clone();
        rows.sort_by(|a, b| a.0.cmp(&b.0));
        SnapshotFile {
            magic: CACHE_FILE_MAGIC.to_string(),
            algo_version: LEXICAL_PREPROCESS_ALGO_VERSION,
            cache_key: cache_key.to_string(),
            docs,
            rows,
            doc_roles,
            doc_phrase_concepts,
            statements,
            doc_langs,
        }
    }

    fn from_snapshot_file(file: SnapshotFile, expected_key: &str) -> Result<Self> {
        if file.magic != CACHE_FILE_MAGIC {
            bail!("lexical cache magic mismatch");
        }
        if file.algo_version != LEXICAL_PREPROCESS_ALGO_VERSION {
            bail!("lexical cache algo version mismatch");
        }
        if file.cache_key != expected_key {
            bail!("lexical cache key mismatch");
        }
        let mut doc_roles = HashMap::new();
        for (id, role) in file.doc_roles {
            doc_roles.insert(id, role_from_str(&role)?);
        }
        // Docs and rows are both sorted by doc_id on disk. Postings address both by position.
        if !file
            .docs
            .iter()
            .map(|d| &d.doc_id)
            .eq(file.rows.iter().map(|r| &r.0))
        {
            bail!("lexical cache row mismatch");
        }
        let statement_by_id = file.statements.into_iter().collect();
        Ok(Self {
            speaker_postings: speaker_postings(&file.rows, &statement_by_id),
            index: Bm25Index::build(file.docs.into_iter().map(indexed_from_cached).collect()),
            rows: file.rows,
            doc_roles,
            doc_phrase_concepts: file.doc_phrase_concepts.into_iter().collect(),
            statement_by_id,
            doc_langs: file.doc_langs.into_iter().collect(),
        })
    }
}

/// Build preprocess from already-loaded paragraph bytes (order must be archive_id, para_index).
pub fn build_preprocess(
    paras: &[(CachedParagraphRow, String, Vec<u8>)],
    aliases: &AliasIndex,
    lang_filter: &str,
) -> Result<LexicalPreprocess> {
    let mut indexed = Vec::new();
    let mut doc_roles: HashMap<String, ParagraphRole> = HashMap::new();
    let mut doc_phrase_concepts: HashMap<String, Vec<String>> = HashMap::new();
    let mut statement_by_id = HashMap::new();
    let mut doc_langs: HashMap<String, String> = HashMap::new();
    let mut rows: Vec<(String, CachedParagraphRow, String)> = Vec::new();
    let mut article_contexts: HashMap<String, ArticleAliasContext> = HashMap::new();

    for (row, version_sha256, para_bytes) in paras {
        let scorable = paragraph_scorable_text(para_bytes);
        let span_lang = detect_source_lang(&scorable);
        if !language_matches_filter(span_lang, lang_filter) {
            continue;
        }
        let role = classify_paragraph_role(para_bytes);
        let term_w = role_term_weight(role);
        let ctx = article_contexts.entry(row.archive_id.clone()).or_default();
        let statement = analyze_statement_with_context(&scorable, aliases, ctx);
        let raw_terms = tokenize(&scorable);
        let phrase_keys = aliases.phrase_keys_in_tokens(&raw_terms);
        let terms = aliases.enrich_token_terms(&raw_terms);
        let mut tf = HashMap::new();
        let mut len = 0.0_f64;
        for t in &terms {
            *tf.entry(t.clone()).or_insert(0.0) += term_w;
            len += term_w;
        }
        for pk in &phrase_keys {
            *tf.entry(pk.clone()).or_insert(0.0) += term_w;
            len += term_w;
        }
        let doc_id = format!("{}:{}", row.archive_id, row.para_index);
        let substantive = paragraph_has_substantive_body(para_bytes) || role == ParagraphRole::Body;
        indexed.push(IndexedDoc {
            doc_id: doc_id.clone(),
            length: len.max(1.0),
            term_freqs: tf,
            substantive_body: substantive,
        });
        doc_roles.insert(doc_id.clone(), role);
        doc_phrase_concepts.insert(doc_id.clone(), phrase_keys);
        statement_by_id.insert(doc_id.clone(), statement);
        doc_langs.insert(doc_id.clone(), span_lang.to_string());
        rows.push((doc_id, row.clone(), version_sha256.clone()));
    }

    Ok(LexicalPreprocess {
        speaker_postings: speaker_postings(&rows, &statement_by_id),
        index: Bm25Index::build(indexed),
        rows,
        doc_roles,
        doc_phrase_concepts,
        statement_by_id,
        doc_langs,
    })
}

pub fn cache_path_for_key(dir: &Path, key_hex: &str) -> PathBuf {
    dir.join(format!("{key_hex}.json"))
}

// V1 had no scope in its filename. Check the first two serialized fields only,
// without reading the potentially hundreds of megabytes of document data.
fn is_v1_snapshot(path: &Path) -> bool {
    let Ok(file) = fs::File::open(path) else {
        return false;
    };
    let mut header = Vec::new();
    if file.take(256).read_to_end(&mut header).is_err() {
        return false;
    }
    if let Some((end, _)) = header
        .iter()
        .enumerate()
        .filter(|(_, b)| **b == b',')
        .nth(1)
    {
        header.truncate(end);
        header.push(b'}');
    }
    serde_json::from_slice::<serde_json::Value>(&header)
        .is_ok_and(|v| v["magic"] == CACHE_FILE_MAGIC && v["algo_version"] == 1)
}

fn prune_snapshots(dir: &Path, key: &LexicalCacheKeyParts, current: &Path) {
    let prefix = format!("{}-", key.scope());
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(stem) = name.to_str().and_then(|s| s.strip_suffix(".json")) else {
            continue;
        };
        let scoped = stem.strip_prefix(&prefix);
        let digest = scoped.unwrap_or(stem);
        if digest.len() == 64
            && digest.bytes().all(|b| b.is_ascii_hexdigit())
            && entry.path() != current
            && entry.file_type().is_ok_and(|t| t.is_file())
            && (scoped.is_some() || is_v1_snapshot(&entry.path()))
        {
            let _ = fs::remove_file(entry.path());
        }
    }
}

fn store_snapshot(
    dir: &Path,
    key: &LexicalCacheKeyParts,
    prep: &LexicalPreprocess,
) -> Result<PathBuf> {
    let cache_key = &key.fingerprint();
    fs::create_dir_all(dir)
        .with_context(|| format!("create lexical cache dir {}", dir.display()))?;
    let path = cache_path_for_key(dir, cache_key);
    // UUID temp names so concurrent same-key writers never clobber each other's temps.
    let tmp = dir.join(format!("{cache_key}.{}.tmp", uuid::Uuid::new_v4()));
    let file = prep.to_snapshot_file(cache_key);
    let bytes = serde_json::to_vec(&file).context("serialize lexical preprocess snapshot")?;
    {
        let mut f = fs::File::create(&tmp).with_context(|| format!("create {}", tmp.display()))?;
        f.write_all(&bytes)?;
        f.sync_all()?;
    }
    // Windows-safe replace: close writer, remove destination, then rename.
    // Shared immutable cache: identical payloads; last successful rename wins.
    if path.exists() {
        let _ = fs::remove_file(&path);
    }
    match fs::rename(&tmp, &path) {
        Ok(()) => {
            prune_snapshots(dir, key, &path);
            Ok(path)
        }
        Err(e) => {
            let _ = fs::remove_file(&tmp);
            Err(e).with_context(|| format!("rename cache into {}", path.display()))
        }
    }
}

pub fn load_snapshot(dir: &Path, cache_key: &str) -> Result<Option<LexicalPreprocess>> {
    let path = cache_path_for_key(dir, cache_key);
    // Treat missing / mid-replace / unreadable files as miss (Windows rename races).
    let bytes = match fs::read(&path) {
        Ok(b) => b,
        Err(_) => return Ok(None),
    };
    let file: SnapshotFile = match serde_json::from_slice(&bytes) {
        Ok(f) => f,
        Err(_) => return Ok(None),
    };
    if file.cache_key != cache_key || file.algo_version != LEXICAL_PREPROCESS_ALGO_VERSION {
        let _ = fs::remove_file(&path);
        return Ok(None);
    }
    match LexicalPreprocess::from_snapshot_file(file, cache_key) {
        Ok(prep) => Ok(Some(prep)),
        Err(_) => Ok(None),
    }
}

/// Try process-memory then durable file cache. `None` means caller must rebuild.
pub fn try_get_cached(
    cfg: &Config,
    key: &LexicalCacheKeyParts,
) -> Result<Option<Arc<LexicalPreprocess>>> {
    if !cache_enabled() {
        return Ok(None);
    }
    let key_hex = key.fingerprint();
    if let Ok(guard) = process_cache().lock() {
        if let Some((k, prep)) = guard.as_ref() {
            if k == &key_hex {
                return Ok(Some(Arc::clone(prep)));
            }
        }
    }

    let Some(dir) = resolve_cache_dir(cfg) else {
        return Ok(None);
    };
    // Wait briefly if another process is writing this key.
    let lock_path = dir.join(format!("{key_hex}.lock"));
    for _ in 0..40 {
        if !lock_path.exists() {
            break;
        }
        if let Some(prep) = load_snapshot(&dir, &key_hex)? {
            let arc = remember_cached(&key_hex, prep);
            return Ok(Some(arc));
        }
        std::thread::sleep(Duration::from_millis(50));
    }

    if let Some(prep) = load_snapshot(&dir, &key_hex)? {
        let arc = remember_cached(&key_hex, prep);
        return Ok(Some(arc));
    }
    Ok(None)
}

fn remember_cached(key_hex: &str, prep: LexicalPreprocess) -> Arc<LexicalPreprocess> {
    let arc = Arc::new(prep);
    if let Ok(mut guard) = process_cache().lock() {
        *guard = Some((key_hex.to_string(), Arc::clone(&arc)));
    }
    arc
}

/// Persist snapshot (atomic replace) and update process cache. Safe under concurrent readers.
///
/// Best-effort shared immutable durable cache: only the `create_new` lock owner writes and
/// removes the lock. Contending callers keep process-memory cache and skip durable write.
pub fn put_cached(
    cfg: &Config,
    key: &LexicalCacheKeyParts,
    prep: LexicalPreprocess,
) -> Result<Arc<LexicalPreprocess>> {
    let key_hex = key.fingerprint();
    if cache_enabled() {
        if let Some(dir) = resolve_cache_dir(cfg) {
            let _ = fs::create_dir_all(&dir);
            let lock_path = dir.join(format!("{key_hex}.lock"));
            match fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&lock_path)
            {
                Ok(lock) => {
                    let _ = store_snapshot(&dir, key, &prep);
                    // Close handle before remove — required for reliable delete on Windows.
                    drop(lock);
                    let _ = fs::remove_file(&lock_path);
                }
                Err(_) => {
                    // Another owner holds the lock; do not remove it or race the write.
                }
            }
        }
    }
    Ok(remember_cached(&key_hex, prep))
}

/// Process + durable file cache. Returns preprocess and whether it was a cache hit.
#[cfg(test)]
pub fn get_or_build_cached<F>(
    cfg: &Config,
    key: &LexicalCacheKeyParts,
    build: F,
) -> Result<(Arc<LexicalPreprocess>, bool)>
where
    F: FnOnce() -> Result<LexicalPreprocess>,
{
    if let Some(prep) = try_get_cached(cfg, key)? {
        return Ok((prep, true));
    }
    let prep = build()?;
    let arc = put_cached(cfg, key, prep)?;
    Ok((arc, false))
}

pub fn make_key(
    cfg: &Config,
    lang_filter: &str,
    archive_filter: Option<&str>,
    active_versions: &[(String, String)],
    aliases_fingerprint: &str,
) -> LexicalCacheKeyParts {
    let mut active_versions = active_versions.to_vec();
    active_versions.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    LexicalCacheKeyParts {
        algo_version: LEXICAL_PREPROCESS_ALGO_VERSION,
        surreal_url: cfg.surreal_url.clone(),
        surreal_ns: cfg.surreal_ns.clone(),
        surreal_db: cfg.surreal_db.clone(),
        corpus_id: cfg.corpus_id.clone(),
        lang_filter: lang_filter.to_string(),
        archive_filter: archive_filter.map(|s| s.to_string()),
        active_versions,
        aliases_fingerprint: aliases_fingerprint.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::normalize::tokenize;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Mutex as StdMutex;
    use std::time::Instant;

    fn cache_test_lock() -> std::sync::MutexGuard<'static, ()> {
        static LOCK: OnceLock<StdMutex<()>> = OnceLock::new();
        LOCK.get_or_init(|| StdMutex::new(()))
            .lock()
            .unwrap_or_else(|e| e.into_inner())
    }

    fn sample_cfg() -> Config {
        Config {
            surreal_url: "http://127.0.0.1:28741".into(),
            surreal_ns: "uke".into(),
            surreal_db: "pilot".into(),
            surreal_user: "root".into(),
            surreal_pass: "x".into(),
            corpus_id: "cache-test".into(),
            data_dir: PathBuf::from("tmp"),
            llm_base_url: "http://127.0.0.1:28742/v1".into(),
            llm_model_id: "uke-extract".into(),
            llm_api_key: "local".into(),
            embed_base_url: "http://127.0.0.1:28743/v1".into(),
            embed_model_id: "bge-m3".into(),
            embed_model_sha256: "abc".into(),
            embed_api_key: "local".into(),
            embed_dims: 8,
        }
    }

    fn invented_aliases() -> AliasIndex {
        AliasIndex::from_toml(
            r#"
[[phrase_group]]
id = "person.nadia"
variants = ["نادية مراد", "Надия Мурад"]

[[group]]
id = "place.sinjar"
variants = ["سنجار", "Синджар", "Sinjar"]
"#,
        )
        .unwrap()
    }

    type SyntheticCorpus = (
        HashMap<String, Vec<u8>>,
        Vec<(CachedParagraphRow, String, Vec<u8>)>,
    );

    fn synthetic_corpus(n_docs: usize, paras_per: usize) -> SyntheticCorpus {
        let mut raw_by_archive = HashMap::new();
        let mut paras = Vec::new();
        for d in 0..n_docs {
            let aid = format!("{:05}", 90000 + d);
            let mut body = String::new();
            for p in 0..paras_per {
                let chunk = format!(
                    "## Heading {p}\n\nنادية مراد قالت إن إعادة النازحين إلى سنجار ضرورية. Paragraph {p} doc {d} Синджар.\n\n"
                );
                let start = body.len();
                body.push_str(&chunk);
                let end = body.len();
                let para_bytes = chunk.into_bytes();
                paras.push((
                    CachedParagraphRow {
                        archive_id: aid.clone(),
                        para_index: p as u32,
                        byte_start: start,
                        byte_end: end,
                    },
                    format!("sha{d}"),
                    para_bytes,
                ));
            }
            raw_by_archive.insert(aid, body.into_bytes());
        }
        (raw_by_archive, paras)
    }

    #[test]
    fn cache_key_changes_when_active_sha_list_changes() {
        let cfg = sample_cfg();
        let a = make_key(
            &cfg,
            "all",
            None,
            &[("1".into(), "aaa".into())],
            "aliases-fp",
        );
        let b = make_key(
            &cfg,
            "all",
            None,
            &[("1".into(), "bbb".into())],
            "aliases-fp",
        );
        assert_ne!(a.fingerprint(), b.fingerprint());
    }

    #[test]
    fn cache_key_isolates_corpus_and_db_namespace() {
        let mut cfg = sample_cfg();
        let a = make_key(&cfg, "all", None, &[], "fp");
        cfg.corpus_id = "other".into();
        let b = make_key(&cfg, "all", None, &[], "fp");
        cfg.corpus_id = "cache-test".into();
        cfg.surreal_db = "otherdb".into();
        let c = make_key(&cfg, "all", None, &[], "fp");
        assert_ne!(a.fingerprint(), b.fingerprint());
        assert_ne!(a.fingerprint(), c.fingerprint());
    }

    #[test]
    fn replacement_prunes_same_view_and_obsolete_v1_snapshots() {
        let dir = std::env::temp_dir().join(format!("uke-prune-{}", uuid::Uuid::new_v4()));
        let mut cfg = sample_cfg();
        let prep = build_preprocess(&[], &invented_aliases(), "all").unwrap();
        let key = make_key(&cfg, "all", None, &[], "current");
        let old = store_snapshot(&dir, &make_key(&cfg, "all", None, &[], "old"), &prep).unwrap();
        let other_lang =
            store_snapshot(&dir, &make_key(&cfg, "ru", None, &[], "old"), &prep).unwrap();
        let legacy = cache_path_for_key(&dir, &key.digest(1));
        let other_view = make_key(&cfg, "ar", Some("previous"), &[], "older-aliases");
        let legacy_other = cache_path_for_key(&dir, &other_view.digest(1));
        let unrelated = cache_path_for_key(&dir, &"a".repeat(64));
        let newer = cache_path_for_key(&dir, &"b".repeat(64));
        let lock = old.with_extension("lock");
        fs::write(&lock, b"").unwrap();
        cfg.corpus_id.push('2');
        let other_corpus =
            store_snapshot(&dir, &make_key(&cfg, "all", None, &[], "current"), &prep).unwrap();
        cfg = sample_cfg();
        cfg.surreal_db.push('2');
        let other_db =
            store_snapshot(&dir, &make_key(&cfg, "all", None, &[], "current"), &prep).unwrap();
        assert!(old.exists());
        for path in [&legacy, &legacy_other] {
            let mut file = prep.to_snapshot_file(path.file_stem().unwrap().to_str().unwrap());
            file.algo_version = 1;
            file.doc_langs.push(("x".repeat(512), "ar".into()));
            fs::write(path, serde_json::to_vec(&file).unwrap()).unwrap();
        }
        fs::write(&unrelated, br#"{"magic":"other","algo_version":1}"#).unwrap();
        fs::write(
            &newer,
            serde_json::to_vec(&prep.to_snapshot_file("newer")).unwrap(),
        )
        .unwrap();
        let current = store_snapshot(&dir, &key, &prep).unwrap();
        assert!(!old.exists() && !legacy.exists() && !legacy_other.exists());
        assert!(unrelated.exists() && newer.exists());
        assert!(current.exists() && lock.exists() && other_db.exists() && other_corpus.exists());
        assert!(other_lang.exists(), "another view keeps its snapshot");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn snapshot_roundtrip_preserves_bm25_scores_and_statements() {
        let aliases = invented_aliases();
        let (_, paras) = synthetic_corpus(2, 3);
        let prep = build_preprocess(&paras, &aliases, "all").unwrap();
        let key = "deadbeef".to_string();
        let file = prep.to_snapshot_file(&key);
        let restored = LexicalPreprocess::from_snapshot_file(file, &key).unwrap();
        assert_eq!(prep.index.docs().len(), restored.index.docs().len());
        let ia = &prep.index;
        let ib = &restored.index;
        let q = aliases.expand_query_tokens(
            &tokenize("نادية مراد سنجار")
                .into_iter()
                .map(|t| crate::normalize::normalize_token(&t))
                .filter(|t| !t.is_empty())
                .collect::<Vec<_>>(),
        );
        for (da, db) in ia.docs().iter().zip(ib.docs().iter()) {
            assert_eq!(da.doc_id, db.doc_id);
            let sa = ia.score_doc(da, &q);
            let sb = ib.score_doc(db, &q);
            assert!(
                (sa - sb).abs() < 1e-12,
                "score drift for {}: {sa} vs {sb}",
                da.doc_id
            );
            assert_eq!(
                prep.statement_by_id.get(&da.doc_id),
                restored.statement_by_id.get(&da.doc_id)
            );
        }
        assert_eq!(prep.rows, restored.rows);
        assert_eq!(prep.speaker_postings, restored.speaker_postings);
        let json = serde_json::to_value(prep.to_snapshot_file(&key)).unwrap();
        assert!(json.get("raw_docs").is_none());
    }

    #[test]
    fn durable_cache_hit_skips_rebuild() {
        let _guard = cache_test_lock();
        clear_process_cache();
        let dir = std::env::temp_dir().join(format!("uke-lex-cache-{}", uuid::Uuid::new_v4()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        std::env::set_var("UKE_LEXICAL_CACHE_DIR", &dir);
        std::env::set_var("UKE_LEXICAL_CACHE", "1");

        let cfg = sample_cfg();
        let aliases = invented_aliases();
        let fp = aliases_content_fingerprint("synthetic");
        let versions = vec![("90000".into(), "sha0".into())];
        let key = make_key(&cfg, "all", None, &versions, &fp);
        let (_, paras) = synthetic_corpus(1, 2);
        let builds = AtomicUsize::new(0);

        let (a, hit1) = get_or_build_cached(&cfg, &key, || {
            builds.fetch_add(1, Ordering::SeqCst);
            build_preprocess(&paras, &aliases, "all")
        })
        .unwrap();
        assert!(!hit1);
        clear_process_cache();
        let (b, hit2) = get_or_build_cached(&cfg, &key, || {
            builds.fetch_add(1, Ordering::SeqCst);
            bail!("should not rebuild on durable hit")
        })
        .unwrap();
        assert!(hit2);
        assert_eq!(builds.load(Ordering::SeqCst), 1);
        assert_eq!(a.index.docs().len(), b.index.docs().len());

        let _ = fs::remove_dir_all(&dir);
        std::env::remove_var("UKE_LEXICAL_CACHE_DIR");
        clear_process_cache();
    }

    #[test]
    fn cache_invalidates_on_alias_fingerprint_change() {
        let _guard = cache_test_lock();
        clear_process_cache();
        let dir = std::env::temp_dir().join(format!("uke-lex-cache-inv-{}", uuid::Uuid::new_v4()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        std::env::set_var("UKE_LEXICAL_CACHE_DIR", &dir);
        std::env::set_var("UKE_LEXICAL_CACHE", "1");

        let cfg = sample_cfg();
        let aliases = invented_aliases();
        let versions = vec![("90000".into(), "sha0".into())];
        let (_, paras) = synthetic_corpus(1, 1);
        let key1 = make_key(&cfg, "all", None, &versions, "fp-a");
        let key2 = make_key(&cfg, "all", None, &versions, "fp-b");
        assert_ne!(key1.fingerprint(), key2.fingerprint());

        let _ =
            get_or_build_cached(&cfg, &key1, || build_preprocess(&paras, &aliases, "all")).unwrap();
        clear_process_cache();
        let builds = AtomicUsize::new(0);
        let (_, hit) = get_or_build_cached(&cfg, &key2, || {
            builds.fetch_add(1, Ordering::SeqCst);
            build_preprocess(&paras, &aliases, "all")
        })
        .unwrap();
        assert!(!hit);
        assert_eq!(builds.load(Ordering::SeqCst), 1);

        let _ = fs::remove_dir_all(&dir);
        std::env::remove_var("UKE_LEXICAL_CACHE_DIR");
        clear_process_cache();
    }

    #[test]
    fn synthetic_repeat_lookup_is_much_faster_than_rebuild() {
        let _guard = cache_test_lock();
        clear_process_cache();
        let dir = std::env::temp_dir().join(format!("uke-lex-bench-{}", uuid::Uuid::new_v4()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        std::env::set_var("UKE_LEXICAL_CACHE_DIR", &dir);
        std::env::set_var("UKE_LEXICAL_CACHE", "1");

        let cfg = sample_cfg();
        let aliases = invented_aliases();
        let (_, paras) = synthetic_corpus(40, 8); // ~320 paras
        let key = make_key(
            &cfg,
            "all",
            None,
            &(0..40)
                .map(|d| (format!("{:05}", 90000 + d), format!("sha{d}")))
                .collect::<Vec<_>>(),
            "bench",
        );

        let t0 = Instant::now();
        let (prep, hit1) =
            get_or_build_cached(&cfg, &key, || build_preprocess(&paras, &aliases, "all")).unwrap();
        let build_ms = t0.elapsed().as_millis();
        assert!(!hit1);
        assert!(prep.index.docs().len() > 100);

        clear_process_cache(); // force durable file path
        let t1 = Instant::now();
        let (_, hit2) = get_or_build_cached(&cfg, &key, || bail!("no rebuild")).unwrap();
        let file_hit_ms = t1.elapsed().as_millis();
        assert!(hit2);

        let t2 = Instant::now();
        let (_, hit3) = get_or_build_cached(&cfg, &key, || bail!("no rebuild")).unwrap();
        let proc_hit_ms = t2.elapsed().as_millis();
        assert!(hit3);

        eprintln!(
            "synthetic bench: build={build_ms}ms file_hit={file_hit_ms}ms process_hit={proc_hit_ms}ms docs={}",
            prep.index.docs().len()
        );
        // File hit should beat a full rebuild; process hit should be near-instant.
        assert!(
            file_hit_ms * 3 < build_ms || build_ms < 50,
            "expected durable hit << rebuild (build={build_ms} file={file_hit_ms})"
        );
        assert!(proc_hit_ms <= file_hit_ms + 20);

        let _ = fs::remove_dir_all(&dir);
        std::env::remove_var("UKE_LEXICAL_CACHE_DIR");
        clear_process_cache();
    }

    #[test]
    fn process_cache_serves_second_lookup_without_file_reread_rebuild() {
        let _guard = cache_test_lock();
        clear_process_cache();
        let dir = std::env::temp_dir().join(format!("uke-lex-cache-proc-{}", uuid::Uuid::new_v4()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        std::env::set_var("UKE_LEXICAL_CACHE_DIR", &dir);
        std::env::set_var("UKE_LEXICAL_CACHE", "1");

        let cfg = sample_cfg();
        let aliases = invented_aliases();
        let key = make_key(
            &cfg,
            "all",
            None,
            &[("90000".into(), "sha0".into())],
            "proc",
        );
        let (_, paras) = synthetic_corpus(1, 1);
        let (_, hit1) =
            get_or_build_cached(&cfg, &key, || build_preprocess(&paras, &aliases, "all")).unwrap();
        assert!(!hit1);
        // Remove durable file; process cache should still hit.
        let path = cache_path_for_key(&dir, &key.fingerprint());
        let _ = fs::remove_file(&path);
        let (_, hit2) =
            get_or_build_cached(&cfg, &key, || bail!("process cache should hit")).unwrap();
        assert!(hit2);

        let _ = fs::remove_dir_all(&dir);
        std::env::remove_var("UKE_LEXICAL_CACHE_DIR");
        clear_process_cache();
    }

    #[test]
    fn put_cached_non_owner_does_not_remove_peer_lock() {
        let _guard = cache_test_lock();
        clear_process_cache();
        let dir = std::env::temp_dir().join(format!("uke-lex-lock-race-{}", uuid::Uuid::new_v4()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        std::env::set_var("UKE_LEXICAL_CACHE_DIR", &dir);
        std::env::set_var("UKE_LEXICAL_CACHE", "1");

        let cfg = sample_cfg();
        let aliases = invented_aliases();
        let (_, paras) = synthetic_corpus(1, 1);
        let key = make_key(
            &cfg,
            "all",
            None,
            &[("90000".into(), "sha0".into())],
            "lock-race",
        );
        let key_hex = key.fingerprint();
        let lock_path = dir.join(format!("{key_hex}.lock"));
        let peer_lock = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&lock_path)
            .expect("peer lock");

        let prep = build_preprocess(&paras, &aliases, "all").unwrap();
        let arc = put_cached(&cfg, &key, prep).unwrap();
        assert!(!arc.index.docs().is_empty());
        assert!(
            lock_path.exists(),
            "non-owner put_cached must not remove another writer's lock"
        );
        // Best-effort: skip durable write while peer holds the lock.
        assert!(
            !cache_path_for_key(&dir, &key_hex).exists(),
            "non-owner should not race a durable write under a held lock"
        );

        drop(peer_lock);
        let _ = fs::remove_dir_all(&dir);
        std::env::remove_var("UKE_LEXICAL_CACHE_DIR");
        clear_process_cache();
    }

    #[test]
    fn concurrent_same_key_puts_share_immutable_cache() {
        let _guard = cache_test_lock();
        clear_process_cache();
        let dir = std::env::temp_dir().join(format!("uke-lex-same-key-{}", uuid::Uuid::new_v4()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        std::env::set_var("UKE_LEXICAL_CACHE_DIR", &dir);
        std::env::set_var("UKE_LEXICAL_CACHE", "1");

        let cfg = sample_cfg();
        let aliases = invented_aliases();
        let (_, paras) = synthetic_corpus(1, 2);
        let key = make_key(
            &cfg,
            "all",
            None,
            &[("90000".into(), "sha0".into())],
            "same-key",
        );
        let prep = build_preprocess(&paras, &aliases, "all").unwrap();
        let key_hex = key.fingerprint();

        let mut handles = Vec::new();
        for _ in 0..8 {
            let cfg = cfg.clone();
            let key = key.clone();
            let prep = prep.clone();
            handles.push(std::thread::spawn(move || {
                put_cached(&cfg, &key, prep).unwrap()
            }));
        }
        for h in handles {
            let arc = h.join().expect("thread");
            assert!(!arc.index.docs().is_empty());
        }

        let lock_path = dir.join(format!("{key_hex}.lock"));
        assert!(!lock_path.exists(), "no leftover lock after competing puts");
        let loaded = load_snapshot(&dir, &key_hex).unwrap();
        assert!(
            loaded.is_some(),
            "shared immutable snapshot must remain readable"
        );
        assert_eq!(loaded.unwrap().index.docs().len(), prep.index.docs().len());

        let _ = fs::remove_dir_all(&dir);
        std::env::remove_var("UKE_LEXICAL_CACHE_DIR");
        clear_process_cache();
    }

    #[test]
    fn default_cache_path_never_writes_under_data_dir() {
        let _guard = cache_test_lock();
        clear_process_cache();
        std::env::remove_var("UKE_LEXICAL_CACHE_DIR");
        std::env::set_var("UKE_LEXICAL_CACHE", "1");

        let mut cfg = sample_cfg();
        let data = std::env::temp_dir().join(format!("uke-ext-archive-{}", uuid::Uuid::new_v4()));
        let _ = fs::remove_dir_all(&data);
        fs::create_dir_all(&data).unwrap();
        cfg.data_dir = data.clone();

        assert_eq!(
            durable_cache_dir_choice(None, false, &data),
            None,
            "unavailable project target must be memory-only, not data_dir"
        );
        assert_eq!(
            durable_cache_dir_choice(None, true, &data),
            Some(PathBuf::from("target").join("uke-lexical-cache"))
        );
        assert_eq!(
            durable_cache_dir_choice(Some(PathBuf::from("explicit-cache")), false, &data),
            Some(PathBuf::from("explicit-cache"))
        );

        let resolved = resolve_cache_dir(&cfg);
        if let Some(dir) = resolved.as_ref() {
            assert!(
                !dir.starts_with(&data),
                "default resolve must not point into source data_dir: {}",
                dir.display()
            );
        }

        let aliases = invented_aliases();
        let (_, paras) = synthetic_corpus(1, 1);
        let key = make_key(
            &cfg,
            "all",
            None,
            &[("90000".into(), "sha0".into())],
            "default-path",
        );
        let prep = build_preprocess(&paras, &aliases, "all").unwrap();
        let arc = put_cached(&cfg, &key, prep).unwrap();
        assert!(!arc.index.docs().is_empty());
        assert!(
            !data.join("uke-lexical-cache").exists(),
            "must never create cache dirs inside the source data_dir / external archive"
        );

        let _ = fs::remove_dir_all(&data);
        clear_process_cache();
    }
}

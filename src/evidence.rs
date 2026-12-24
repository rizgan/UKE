//! Evidence-backed events/dates and typed source dependence (stage 5).
//! Manual grounded curation is first-class; derivative reports are not counted as independent.

use crate::config::Config;
use crate::quote::QuoteUri;
use crate::surreal::{json_string, SurrealHttp};
use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceRelation {
    Cites,
    Reprints,
    DerivesFrom,
    IndependentUnknown,
    /// Curator-confirmed independent corroboration (not inferred from absence of links).
    IndependentConfirmed,
}

impl SourceRelation {
    pub fn parse(s: &str) -> Result<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "cites" => Ok(Self::Cites),
            "reprints" => Ok(Self::Reprints),
            "derives_from" | "derives-from" => Ok(Self::DerivesFrom),
            "independent_unknown" | "independent-unknown" => Ok(Self::IndependentUnknown),
            "independent_confirmed" | "independent-confirmed" | "independent" => {
                Ok(Self::IndependentConfirmed)
            }
            other => bail!(
                "source relation must be cites|reprints|derives_from|independent_unknown|independent_confirmed, got {other}"
            ),
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Cites => "cites",
            Self::Reprints => "reprints",
            Self::DerivesFrom => "derives_from",
            Self::IndependentUnknown => "independent_unknown",
            Self::IndependentConfirmed => "independent_confirmed",
        }
    }

    pub fn is_derivative(&self) -> bool {
        matches!(self, Self::Cites | Self::Reprints | Self::DerivesFrom)
    }
}

fn corpus_scoped_rid(table: &str, corpus_id: &str, id: &str) -> String {
    let safe_c = corpus_id.replace('`', "");
    let safe_id = id.replace('`', "");
    format!("{table}:`{safe_c}:{safe_id}`")
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActionStatus {
    Proposed,
    Completed,
    Reported,
}

impl ActionStatus {
    pub fn parse(s: &str) -> Result<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "proposed" => Ok(Self::Proposed),
            "completed" => Ok(Self::Completed),
            "reported" => Ok(Self::Reported),
            other => bail!("action_status must be proposed|completed|reported, got {other}"),
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Proposed => "proposed",
            Self::Completed => "completed",
            Self::Reported => "reported",
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SourceLinkRecord {
    pub link_id: String,
    pub corpus_id: String,
    pub from_archive_id: String,
    pub to_archive_id: String,
    pub relation: String,
    #[serde(default)]
    pub quote_uri: Option<String>,
    #[serde(default)]
    pub note: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct EventRecord {
    pub event_id: String,
    pub corpus_id: String,
    pub label: String,
    /// Exact event time string as written in the source (not normalized).
    pub event_time_as_written: String,
    /// Exact article/publication date as written, when distinct from the event.
    #[serde(default)]
    pub article_date_as_written: Option<String>,
    pub action_status: String,
    pub archive_id: String,
    pub version_sha256: String,
    pub byte_start: usize,
    pub byte_end: usize,
    pub quote_uri: String,
    #[serde(default)]
    pub note: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
struct SourceLinksFile {
    #[serde(default)]
    links: Vec<SourceLinkToml>,
}

#[derive(Clone, Debug, Deserialize)]
struct SourceLinkToml {
    link_id: String,
    from_archive_id: String,
    to_archive_id: String,
    relation: String,
    #[serde(default)]
    quote_uri: Option<String>,
    #[serde(default)]
    note: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
struct EventsFile {
    #[serde(default)]
    events: Vec<EventToml>,
}

#[derive(Clone, Debug, Deserialize)]
struct EventToml {
    event_id: String,
    label: String,
    event_time_as_written: String,
    #[serde(default)]
    article_date_as_written: Option<String>,
    action_status: String,
    archive_id: String,
    version_sha256: String,
    byte_start: usize,
    byte_end: usize,
    #[serde(default)]
    note: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct PerspectiveCluster {
    /// Curator-confirmed independent witnesses only.
    pub independent_archive_ids: Vec<String>,
    /// Unlinked or explicitly `independent_unknown` — not counted as corroboration.
    pub unknown_archive_ids: Vec<String>,
    pub derivative_archive_ids: Vec<String>,
    pub events: Vec<EventRecord>,
    pub links_used: Vec<SourceLinkRecord>,
}

pub fn default_source_links_path() -> PathBuf {
    std::env::var("UKE_SOURCE_LINKS_PATH")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("evidence/source_links.toml"))
}

pub fn default_events_path() -> PathBuf {
    std::env::var("UKE_EVENTS_PATH")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("evidence/events.toml"))
}

pub async fn load_source_links_file(db: &SurrealHttp, cfg: &Config, path: &Path) -> Result<usize> {
    let raw = std::fs::read_to_string(path)
        .with_context(|| format!("read source links {}", path.display()))?;
    let file: SourceLinksFile = toml::from_str(&raw).context("parse source_links.toml")?;
    let corpus_archives = fetch_corpus_archive_ids(db, cfg).await?;
    let mut parsed_links = Vec::with_capacity(file.links.len());
    for link in file.links {
        let rel = SourceRelation::parse(&link.relation)?;
        validate_source_link_membership(
            &corpus_archives,
            &link.from_archive_id,
            &link.to_archive_id,
        )?;
        let quote_uri = match &link.quote_uri {
            Some(uri) => {
                let parsed = QuoteUri::parse(uri).context("source link quote_uri")?;
                validate_source_link_quote(db, cfg, &rel, &link.from_archive_id, &parsed).await?;
                Some(uri.clone())
            }
            None => {
                if rel.is_derivative() {
                    bail!(
                        "derivative link {} requires grounded quote_uri in from_archive {}",
                        link.link_id,
                        link.from_archive_id
                    );
                }
                None
            }
        };
        parsed_links.push(SourceLinkRecord {
            link_id: link.link_id,
            corpus_id: cfg.corpus_id.clone(),
            from_archive_id: link.from_archive_id,
            to_archive_id: link.to_archive_id,
            relation: rel.as_str().to_string(),
            quote_uri,
            note: link.note,
        });
    }
    detect_derivative_cycles(&parsed_links)?;
    let mut n = 0usize;
    for rec in parsed_links {
        upsert_source_link(db, cfg, &rec).await?;
        n += 1;
    }
    Ok(n)
}

fn validate_source_link_membership(
    corpus_archives: &HashSet<String>,
    from_archive_id: &str,
    to_archive_id: &str,
) -> Result<()> {
    if !corpus_archives.contains(from_archive_id) {
        bail!("from_archive_id {from_archive_id} is not in selected corpus doc_current");
    }
    if !corpus_archives.contains(to_archive_id) {
        bail!("to_archive_id {to_archive_id} is not in selected corpus doc_current");
    }
    Ok(())
}

async fn validate_source_link_quote(
    db: &SurrealHttp,
    cfg: &Config,
    rel: &SourceRelation,
    from_archive_id: &str,
    uri: &QuoteUri,
) -> Result<()> {
    if uri.corpus_id != cfg.corpus_id {
        bail!(
            "source link quote_uri corpus {} does not match selected corpus {}",
            uri.corpus_id,
            cfg.corpus_id
        );
    }
    if rel.is_derivative() && uri.archive_id != from_archive_id {
        bail!(
            "derivative quote_uri archive {} must equal from_archive_id {from_archive_id}",
            uri.archive_id
        );
    }
    let (raw, byte_len) = crate::import_doc::fetch_version_raw(
        db,
        &uri.corpus_id,
        &uri.archive_id,
        &uri.version_sha256,
    )
    .await
    .with_context(|| {
        format!(
            "source link quote version missing: {}/{}",
            uri.archive_id, uri.version_sha256
        )
    })?;
    uri.validate_against_version(byte_len, &uri.version_sha256)?;
    crate::paragraph::validate_utf8_quote_range(&raw, uri.byte_start, uri.byte_end)?;
    Ok(())
}

/// Conservatively reject cyclic derivative chains (A→B→…→A).
pub fn detect_derivative_cycles(links: &[SourceLinkRecord]) -> Result<()> {
    let mut adj: HashMap<String, Vec<String>> = HashMap::new();
    for link in links {
        let Ok(rel) = SourceRelation::parse(&link.relation) else {
            continue;
        };
        if !rel.is_derivative() {
            continue;
        }
        adj.entry(link.from_archive_id.clone())
            .or_default()
            .push(link.to_archive_id.clone());
    }
    let nodes: Vec<String> = adj.keys().cloned().collect();
    for start in nodes {
        let mut stack = vec![start.clone()];
        let mut seen = HashSet::new();
        while let Some(cur) = stack.pop() {
            if !seen.insert(cur.clone()) {
                continue;
            }
            if let Some(nexts) = adj.get(&cur) {
                for n in nexts {
                    if n == &start {
                        bail!(
                            "derivative source-link cycle involving archive {start}; resolve conservatively before load"
                        );
                    }
                    stack.push(n.clone());
                }
            }
        }
    }
    Ok(())
}

async fn fetch_corpus_archive_ids(db: &SurrealHttp, cfg: &Config) -> Result<HashSet<String>> {
    let q = format!(
        "SELECT archive_id FROM doc_current WHERE corpus_id = {};",
        json_string(&cfg.corpus_id),
    );
    let rows = db.sql(&q).await?;
    let mut out = HashSet::new();
    if let Some(arr) = rows.first().and_then(|v| v.as_array()) {
        for item in arr {
            if let Some(aid) = item.get("archive_id").and_then(|v| v.as_str()) {
                if !aid.is_empty() {
                    out.insert(aid.to_string());
                }
            }
        }
    }
    Ok(out)
}

pub async fn load_events_file(db: &SurrealHttp, cfg: &Config, path: &Path) -> Result<usize> {
    let raw =
        std::fs::read_to_string(path).with_context(|| format!("read events {}", path.display()))?;
    let file: EventsFile = toml::from_str(&raw).context("parse events.toml")?;
    let corpus_archives = fetch_corpus_archive_ids(db, cfg).await?;
    let mut n = 0usize;
    for ev in file.events {
        let status = ActionStatus::parse(&ev.action_status)?;
        if !corpus_archives.contains(&ev.archive_id) {
            bail!(
                "event {} archive_id {} is not in selected corpus doc_current",
                ev.event_id,
                ev.archive_id
            );
        }
        let uri = QuoteUri {
            corpus_id: cfg.corpus_id.clone(),
            archive_id: ev.archive_id.clone(),
            version_sha256: ev.version_sha256.clone(),
            byte_start: ev.byte_start,
            byte_end: ev.byte_end,
        };
        let (raw_doc, byte_len) = crate::import_doc::fetch_version_raw(
            db,
            &cfg.corpus_id,
            &ev.archive_id,
            &ev.version_sha256,
        )
        .await
        .with_context(|| {
            format!(
                "event {} version missing: {}/{}",
                ev.event_id, ev.archive_id, ev.version_sha256
            )
        })?;
        uri.validate_against_version(byte_len, &ev.version_sha256)?;
        crate::paragraph::validate_utf8_quote_range(&raw_doc, ev.byte_start, ev.byte_end)?;
        let cited = crate::paragraph::slice_utf8(&raw_doc, ev.byte_start, ev.byte_end)?;
        let full = String::from_utf8_lossy(&raw_doc);
        validate_event_times_in_source(
            &ev.event_time_as_written,
            ev.article_date_as_written.as_deref(),
            &cited,
            &full,
        )?;
        upsert_event(
            db,
            cfg,
            &EventRecord {
                event_id: ev.event_id,
                corpus_id: cfg.corpus_id.clone(),
                label: ev.label,
                event_time_as_written: ev.event_time_as_written,
                article_date_as_written: ev.article_date_as_written,
                action_status: status.as_str().to_string(),
                archive_id: ev.archive_id,
                version_sha256: ev.version_sha256,
                byte_start: ev.byte_start,
                byte_end: ev.byte_end,
                quote_uri: uri.to_string(),
                note: ev.note,
            },
        )
        .await?;
        n += 1;
    }
    Ok(n)
}

/// Event time must appear in the cited span; article date (if set) in the cited original.
pub fn validate_event_times_in_source(
    event_time_as_written: &str,
    article_date_as_written: Option<&str>,
    cited_span: &str,
    full_original: &str,
) -> Result<()> {
    if event_time_as_written.trim().is_empty() {
        bail!("event_time_as_written must be non-empty");
    }
    if !cited_span.contains(event_time_as_written) && !full_original.contains(event_time_as_written)
    {
        bail!("event_time_as_written not found in cited original");
    }
    if let Some(ad) = article_date_as_written {
        if !ad.trim().is_empty() && !full_original.contains(ad) {
            bail!("article_date_as_written not found in cited original");
        }
    }
    Ok(())
}

pub async fn upsert_source_link(
    db: &SurrealHttp,
    cfg: &Config,
    link: &SourceLinkRecord,
) -> Result<()> {
    let _ = cfg;
    let rid = corpus_scoped_rid("source_link", &link.corpus_id, &link.link_id);
    let quote_sql = match &link.quote_uri {
        Some(u) => format!("quote_uri = {},", json_string(u)),
        None => "quote_uri = NONE,".to_string(),
    };
    let note_sql = match &link.note {
        Some(n) => format!("note = {},", json_string(n)),
        None => "note = NONE,".to_string(),
    };
    let q = format!(
        "UPSERT {rid} SET \
            link_id = {}, \
            corpus_id = {}, \
            from_archive_id = {}, \
            to_archive_id = {}, \
            relation = {}, \
            {quote_sql} \
            {note_sql} \
            updated_at = time::now();",
        json_string(&link.link_id),
        json_string(&link.corpus_id),
        json_string(&link.from_archive_id),
        json_string(&link.to_archive_id),
        json_string(&link.relation),
    );
    db.sql(&q).await?;
    Ok(())
}

pub async fn upsert_event(db: &SurrealHttp, cfg: &Config, ev: &EventRecord) -> Result<()> {
    let _ = cfg;
    let rid = corpus_scoped_rid("event_fact", &ev.corpus_id, &ev.event_id);
    let article_sql = match &ev.article_date_as_written {
        Some(d) => format!("article_date_as_written = {},", json_string(d)),
        None => "article_date_as_written = NONE,".to_string(),
    };
    let note_sql = match &ev.note {
        Some(n) => format!("note = {},", json_string(n)),
        None => "note = NONE,".to_string(),
    };
    let q = format!(
        "UPSERT {rid} SET \
            event_id = {}, \
            corpus_id = {}, \
            label = {}, \
            event_time_as_written = {}, \
            {article_sql} \
            action_status = {}, \
            archive_id = {}, \
            version_sha256 = {}, \
            byte_start = {}, \
            byte_end = {}, \
            quote_uri = {}, \
            {note_sql} \
            updated_at = time::now();",
        json_string(&ev.event_id),
        json_string(&ev.corpus_id),
        json_string(&ev.label),
        json_string(&ev.event_time_as_written),
        json_string(&ev.action_status),
        json_string(&ev.archive_id),
        json_string(&ev.version_sha256),
        ev.byte_start,
        ev.byte_end,
        json_string(&ev.quote_uri),
    );
    db.sql(&q).await?;
    Ok(())
}

pub async fn list_source_links(
    db: &SurrealHttp,
    cfg: &Config,
    json_out: bool,
) -> Result<Vec<SourceLinkRecord>> {
    let out = fetch_source_links(db, cfg).await?;
    if json_out {
        println!("{}", serde_json::to_string_pretty(&out)?);
    } else {
        for l in &out {
            println!(
                "{}: {} -[{}]-> {}{}",
                l.link_id,
                l.from_archive_id,
                l.relation,
                l.to_archive_id,
                l.note
                    .as_ref()
                    .map(|n| format!(" — {n}"))
                    .unwrap_or_default()
            );
        }
        if out.is_empty() {
            println!("(no source links)");
        }
    }
    Ok(out)
}

pub async fn fetch_source_links(db: &SurrealHttp, cfg: &Config) -> Result<Vec<SourceLinkRecord>> {
    let q = format!(
        "SELECT link_id, corpus_id, from_archive_id, to_archive_id, relation, quote_uri, note \
         FROM source_link WHERE corpus_id = {} ORDER BY link_id;",
        json_string(&cfg.corpus_id),
    );
    let rows = db.sql(&q).await?;
    let mut out = Vec::new();
    if let Some(arr) = rows.first().and_then(|v| v.as_array()) {
        for item in arr {
            out.push(SourceLinkRecord {
                link_id: str_field(item, "link_id"),
                corpus_id: str_field(item, "corpus_id"),
                from_archive_id: str_field(item, "from_archive_id"),
                to_archive_id: str_field(item, "to_archive_id"),
                relation: str_field(item, "relation"),
                quote_uri: opt_str(item, "quote_uri"),
                note: opt_str(item, "note"),
            });
        }
    }
    Ok(out)
}

pub async fn list_events(
    db: &SurrealHttp,
    cfg: &Config,
    archive: Option<&str>,
    json_out: bool,
) -> Result<Vec<EventRecord>> {
    let out = fetch_events(db, cfg, archive).await?;
    if json_out {
        println!("{}", serde_json::to_string_pretty(&out)?);
    } else {
        for e in &out {
            println!(
                "{} [{}] status={} event_time={:?} article_date={:?}",
                e.event_id,
                e.archive_id,
                e.action_status,
                e.event_time_as_written,
                e.article_date_as_written
            );
            println!("  {}", e.label);
            println!("  {}", e.quote_uri);
        }
        if out.is_empty() {
            println!("(no events)");
        }
    }
    Ok(out)
}

pub async fn fetch_events(
    db: &SurrealHttp,
    cfg: &Config,
    archive: Option<&str>,
) -> Result<Vec<EventRecord>> {
    let mut q = format!(
        "SELECT event_id, corpus_id, label, event_time_as_written, article_date_as_written, \
         action_status, archive_id, version_sha256, byte_start, byte_end, quote_uri, note \
         FROM event_fact WHERE corpus_id = {}",
        json_string(&cfg.corpus_id),
    );
    if let Some(a) = archive {
        q.push_str(&format!(" AND archive_id = {}", json_string(a)));
    }
    q.push_str(" ORDER BY event_id;");
    let rows = db.sql(&q).await?;
    let mut out = Vec::new();
    if let Some(arr) = rows.first().and_then(|v| v.as_array()) {
        for item in arr {
            out.push(EventRecord {
                event_id: str_field(item, "event_id"),
                corpus_id: str_field(item, "corpus_id"),
                label: str_field(item, "label"),
                event_time_as_written: str_field(item, "event_time_as_written"),
                article_date_as_written: opt_str(item, "article_date_as_written"),
                action_status: str_field(item, "action_status"),
                archive_id: str_field(item, "archive_id"),
                version_sha256: str_field(item, "version_sha256"),
                byte_start: item.get("byte_start").and_then(|v| v.as_u64()).unwrap_or(0) as usize,
                byte_end: item.get("byte_end").and_then(|v| v.as_u64()).unwrap_or(0) as usize,
                quote_uri: str_field(item, "quote_uri"),
                note: opt_str(item, "note"),
            });
        }
    }
    Ok(out)
}

pub async fn open_event(
    db: &SurrealHttp,
    cfg: &Config,
    event_id: &str,
    margin: usize,
) -> Result<()> {
    let q = format!(
        "SELECT * FROM event_fact WHERE corpus_id = {} AND event_id = {} LIMIT 1;",
        json_string(&cfg.corpus_id),
        json_string(event_id),
    );
    let rows = db.sql(&q).await?;
    let item = rows
        .first()
        .and_then(|v| v.as_array())
        .and_then(|a| a.first())
        .context("event not found")?;
    let uri_s = str_field(item, "quote_uri");
    let parsed = QuoteUri::parse(&uri_s)?;
    let (raw, byte_len) = crate::import_doc::fetch_version_raw(
        db,
        &parsed.corpus_id,
        &parsed.archive_id,
        &parsed.version_sha256,
    )
    .await?;
    parsed.validate_against_version(byte_len, &parsed.version_sha256)?;
    let text = crate::paragraph::slice_utf8(&raw, parsed.byte_start, parsed.byte_end)?;
    println!("event_id={}", str_field(item, "event_id"));
    println!("label={}", str_field(item, "label"));
    println!(
        "event_time_as_written={}",
        str_field(item, "event_time_as_written")
    );
    if let Some(ad) = opt_str(item, "article_date_as_written") {
        println!("article_date_as_written={ad}");
    }
    println!("action_status={}", str_field(item, "action_status"));
    println!("{uri_s}");
    println!("---");
    println!("{text}");
    let _ = margin;
    Ok(())
}

/// Compare perspectives for a label/topic: independent sources only; derivatives listed separately.
/// Pure value API for MCP / programmatic callers (no stdout).
pub async fn compare_perspectives_value(
    db: &SurrealHttp,
    cfg: &Config,
    topic: &str,
) -> Result<PerspectiveCluster> {
    let events = fetch_events(db, cfg, None).await?;
    let topic_l = topic.to_lowercase();
    let matched: Vec<EventRecord> = events
        .into_iter()
        .filter(|e| {
            e.label.to_lowercase().contains(&topic_l)
                || e.event_id.to_lowercase().contains(&topic_l)
                || e.note
                    .as_deref()
                    .map(|n| n.to_lowercase().contains(&topic_l))
                    .unwrap_or(false)
        })
        .collect();
    let links = fetch_source_links(db, cfg).await?;
    Ok(cluster_perspectives(&matched, &links))
}

/// CLI wrapper: compute perspectives then print human/JSON to stdout.
pub async fn compare_perspectives(
    db: &SurrealHttp,
    cfg: &Config,
    topic: &str,
    json_out: bool,
) -> Result<PerspectiveCluster> {
    let cluster = compare_perspectives_value(db, cfg, topic).await?;
    if json_out {
        println!("{}", serde_json::to_string_pretty(&cluster)?);
    } else {
        println!(
            "confirmed independent sources: {}",
            cluster.independent_archive_ids.join(", ")
        );
        println!(
            "unknown independence: {}",
            cluster.unknown_archive_ids.join(", ")
        );
        println!(
            "derivative sources (not counted independent): {}",
            cluster.derivative_archive_ids.join(", ")
        );
        for e in &cluster.events {
            println!(
                "- {} [{}] {} @ {} ({})",
                e.event_id, e.archive_id, e.action_status, e.event_time_as_written, e.label
            );
        }
    }
    Ok(cluster)
}

/// Pure clustering: unlinked ≠ independent; confirmed only via curated evidence.
pub fn cluster_perspectives(
    events: &[EventRecord],
    links: &[SourceLinkRecord],
) -> PerspectiveCluster {
    let archives: HashSet<String> = events.iter().map(|e| e.archive_id.clone()).collect();
    let mut derivative: HashSet<String> = HashSet::new();
    let mut confirmed: HashSet<String> = HashSet::new();
    let mut used = Vec::new();

    // Direct + nested derivative edges (from_archive of each hop). Cycles rejected at load.
    let mut adj: HashMap<String, Vec<String>> = HashMap::new();
    for link in links {
        let Ok(rel) = SourceRelation::parse(&link.relation) else {
            continue;
        };
        let touches =
            archives.contains(&link.from_archive_id) || archives.contains(&link.to_archive_id);
        if !touches {
            continue;
        }
        used.push(link.clone());
        match rel {
            SourceRelation::Cites | SourceRelation::Reprints | SourceRelation::DerivesFrom => {
                derivative.insert(link.from_archive_id.clone());
                adj.entry(link.from_archive_id.clone())
                    .or_default()
                    .push(link.to_archive_id.clone());
            }
            SourceRelation::IndependentConfirmed => {
                if archives.contains(&link.from_archive_id) {
                    confirmed.insert(link.from_archive_id.clone());
                }
                if archives.contains(&link.to_archive_id) {
                    confirmed.insert(link.to_archive_id.clone());
                }
            }
            SourceRelation::IndependentUnknown => {}
        }
    }

    // Conservatively mark every node that can reach a derivative chain (nested hops).
    let mut changed = true;
    while changed {
        changed = false;
        for (from, tos) in &adj {
            if !archives.contains(from) || derivative.contains(from) {
                continue;
            }
            if tos
                .iter()
                .any(|t| derivative.contains(t) || archives.contains(t))
            {
                // from derives from something in the cluster → derivative
                derivative.insert(from.clone());
                changed = true;
            }
        }
    }

    confirmed.retain(|a| !derivative.contains(a));

    let mut independent: Vec<String> = confirmed.into_iter().collect();
    independent.sort();
    let mut unknown: Vec<String> = archives
        .iter()
        .filter(|a| !derivative.contains(*a) && !independent.contains(a))
        .cloned()
        .collect();
    unknown.sort();
    let mut derivative_list: Vec<String> = derivative.into_iter().collect();
    derivative_list.sort();
    PerspectiveCluster {
        independent_archive_ids: independent,
        unknown_archive_ids: unknown,
        derivative_archive_ids: derivative_list,
        events: events.to_vec(),
        links_used: used,
    }
}

fn str_field(v: &serde_json::Value, key: &str) -> String {
    v.get(key)
        .and_then(|x| x.as_str())
        .unwrap_or("")
        .to_string()
}

fn opt_str(v: &serde_json::Value, key: &str) -> Option<String> {
    v.get(key)
        .and_then(|x| x.as_str())
        .map(|s| s.to_string())
        .filter(|s| !s.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ev(id: &str, archive: &str) -> EventRecord {
        EventRecord {
            event_id: id.into(),
            corpus_id: "c".into(),
            label: "housing plan".into(),
            event_time_as_written: "2023".into(),
            article_date_as_written: Some("15 آذار 2024".into()),
            action_status: "proposed".into(),
            archive_id: archive.into(),
            version_sha256: "v".into(),
            byte_start: 0,
            byte_end: 1,
            quote_uri: format!("uke://quote/c/{archive}/v/0/1"),
            note: None,
        }
    }

    #[test]
    fn derivative_reprint_is_not_independent() {
        let events = vec![ev("e1", "99593"), ev("e2", "62253")];
        let links = vec![SourceLinkRecord {
            link_id: "l1".into(),
            corpus_id: "c".into(),
            from_archive_id: "62253".into(),
            to_archive_id: "99593".into(),
            relation: "reprints".into(),
            quote_uri: None,
            note: Some("wire reprint".into()),
        }];
        let c = cluster_perspectives(&events, &links);
        // Unlinked target stays unknown — not auto-independent.
        assert!(c.independent_archive_ids.is_empty());
        assert_eq!(c.unknown_archive_ids, vec!["99593"]);
        assert_eq!(c.derivative_archive_ids, vec!["62253"]);
    }

    #[test]
    fn independent_unknown_is_not_corroboration() {
        let events = vec![ev("e1", "99593"), ev("e2", "100369")];
        let links = vec![SourceLinkRecord {
            link_id: "l2".into(),
            corpus_id: "c".into(),
            from_archive_id: "99593".into(),
            to_archive_id: "100369".into(),
            relation: "independent_unknown".into(),
            quote_uri: None,
            note: None,
        }];
        let c = cluster_perspectives(&events, &links);
        assert!(c.independent_archive_ids.is_empty());
        assert_eq!(c.unknown_archive_ids, vec!["100369", "99593"]);
        assert!(c.derivative_archive_ids.is_empty());
    }

    #[test]
    fn confirmed_independent_only_on_curated_evidence() {
        let events = vec![ev("e1", "99593"), ev("e2", "100369"), ev("e3", "900001")];
        let links = vec![SourceLinkRecord {
            link_id: "l3".into(),
            corpus_id: "c".into(),
            from_archive_id: "99593".into(),
            to_archive_id: "100369".into(),
            relation: "independent_confirmed".into(),
            quote_uri: None,
            note: None,
        }];
        let c = cluster_perspectives(&events, &links);
        assert_eq!(c.independent_archive_ids, vec!["100369", "99593"]);
        assert_eq!(c.unknown_archive_ids, vec!["900001"]);
    }

    #[test]
    fn foreign_archives_rejected_by_membership_helper() {
        let mut corpus = HashSet::new();
        corpus.insert("99593".into());
        assert!(validate_source_link_membership(&corpus, "99593", "900001")
            .unwrap_err()
            .to_string()
            .contains("to_archive_id"));
    }

    #[test]
    fn derivative_cycle_rejected() {
        let links = vec![
            SourceLinkRecord {
                link_id: "a".into(),
                corpus_id: "c".into(),
                from_archive_id: "1".into(),
                to_archive_id: "2".into(),
                relation: "cites".into(),
                quote_uri: None,
                note: None,
            },
            SourceLinkRecord {
                link_id: "b".into(),
                corpus_id: "c".into(),
                from_archive_id: "2".into(),
                to_archive_id: "1".into(),
                relation: "derives_from".into(),
                quote_uri: None,
                note: None,
            },
        ];
        assert!(detect_derivative_cycles(&links)
            .unwrap_err()
            .to_string()
            .contains("cycle"));
    }

    #[test]
    fn event_times_must_appear_in_source() {
        validate_event_times_in_source(
            "2023",
            Some("15 آذار 2024"),
            "in 2023 plan",
            "15 آذار 2024 rest",
        )
        .unwrap();
        assert!(
            validate_event_times_in_source("2099", None, "in 2023", "in 2023")
                .unwrap_err()
                .to_string()
                .contains("event_time")
        );
    }

    #[test]
    fn corpus_scoped_record_ids_differ_by_corpus() {
        assert_ne!(
            corpus_scoped_rid("source_link", "c1", "l1"),
            corpus_scoped_rid("source_link", "c2", "l1")
        );
    }

    #[test]
    fn distinguishes_article_date_from_event_time() {
        let e = ev("e1", "99593");
        assert_ne!(
            e.event_time_as_written,
            e.article_date_as_written.clone().unwrap()
        );
        assert_eq!(
            ActionStatus::parse("proposed").unwrap().as_str(),
            "proposed"
        );
        assert_eq!(
            ActionStatus::parse("completed").unwrap().as_str(),
            "completed"
        );
    }

    #[test]
    fn relation_parse() {
        assert!(SourceRelation::parse("cites").unwrap().is_derivative());
        assert!(!SourceRelation::parse("independent_unknown")
            .unwrap()
            .is_derivative());
        assert_eq!(
            SourceRelation::parse("independent").unwrap(),
            SourceRelation::IndependentConfirmed
        );
    }
}

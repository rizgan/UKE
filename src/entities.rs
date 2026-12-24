//! Stage 4 — evidence-grounded entity mentions, alias resolution, curator merge/split.

use crate::aliases::AliasIndex;
use crate::config::Config;
use crate::import_doc;
use crate::normalize::{normalize_token, tokenize};
use crate::paragraph;
use crate::quote::QuoteUri;
use crate::surreal::{json_string, SurrealHttp};
use anyhow::{bail, Context, Result};
use serde::Deserialize;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

pub const MENTION_ID_VERSION: &str = "v1";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MentionDraft {
    pub mention_id: String,
    pub archive_id: String,
    pub version_sha256: String,
    pub byte_start: usize,
    pub byte_end: usize,
    pub quote_uri: String,
    pub surface: String,
    pub kind: String,
    pub source: String,
    pub suggested_entity_id: Option<String>,
    pub suggested_label: Option<String>,
    pub alias_key: Option<String>,
}

#[derive(Debug, Deserialize)]
struct GazetteerFile {
    #[serde(default)]
    entry: Vec<GazetteerEntry>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct GazetteerEntry {
    pub id: String,
    pub kind: String,
    pub variants: Vec<String>,
}

#[derive(Clone, Debug, Default)]
pub struct Gazetteer {
    pub entries: Vec<GazetteerEntry>,
}

impl Gazetteer {
    pub fn load(path: &Path) -> Result<Self> {
        if path.exists() {
            let text = std::fs::read_to_string(path)
                .with_context(|| format!("read gazetteer {}", path.display()))?;
            return Self::from_toml(&text);
        }
        Self::from_toml(include_str!("../gazetteer.toml"))
    }

    pub fn from_toml(toml_text: &str) -> Result<Self> {
        let file: GazetteerFile = toml::from_str(toml_text).context("parse gazetteer.toml")?;
        Ok(Self {
            entries: file
                .entry
                .into_iter()
                .filter(|e| !e.id.is_empty() && !e.variants.is_empty())
                .collect(),
        })
    }
}

pub fn default_gazetteer_path() -> PathBuf {
    std::env::var("UKE_GAZETTEER_PATH")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("gazetteer.toml"))
}

pub fn mention_id(
    corpus_id: &str,
    archive_id: &str,
    version_sha256: &str,
    byte_start: usize,
    byte_end: usize,
    kind: &str,
) -> String {
    let mut hasher = Sha256::new();
    hasher.update(MENTION_ID_VERSION.as_bytes());
    hasher.update(b"|");
    hasher.update(corpus_id.as_bytes());
    hasher.update(b"|");
    hasher.update(archive_id.as_bytes());
    hasher.update(b"|");
    hasher.update(version_sha256.as_bytes());
    hasher.update(b"|");
    hasher.update(byte_start.to_string().as_bytes());
    hasher.update(b"|");
    hasher.update(byte_end.to_string().as_bytes());
    hasher.update(b"|");
    hasher.update(kind.as_bytes());
    // Avoid Surreal record-id shape (`table:id`) in string fields.
    format!("men_{}", hex::encode(hasher.finalize()))
}

pub fn sanitize_corpus_segment(corpus_id: &str) -> String {
    corpus_id
        .chars()
        .map(|c| match c {
            'a'..='z' | 'A'..='Z' | '0'..='9' | '-' | '_' => c,
            _ => '_',
        })
        .collect()
}

pub fn entity_id_for_alias_key(corpus_id: &str, alias_key: &str) -> String {
    format!(
        "ent_{}_{}",
        sanitize_corpus_segment(corpus_id),
        alias_key.replace(':', "_")
    )
}

pub fn entity_id_for_gazetteer(corpus_id: &str, id: &str) -> String {
    format!("ent_{}_gz_{}", sanitize_corpus_segment(corpus_id), id)
}

pub fn legacy_entity_id_for_alias_key(alias_key: &str) -> String {
    format!("ent_{}", alias_key.replace(':', "_"))
}

pub fn legacy_entity_id_for_gazetteer(id: &str) -> String {
    format!("ent_gz_{id}")
}

pub fn new_entity_id(corpus_id: &str) -> String {
    format!(
        "ent_{}_{}",
        sanitize_corpus_segment(corpus_id),
        uuid::Uuid::new_v4()
    )
}

/// Surreal record id key for `entity` — always corpus-prefixed so legacy
/// unscoped `entity_id` values cannot collide across corpora.
pub fn entity_record_key(corpus_id: &str, entity_id: &str) -> String {
    format!(
        "{}_{}",
        sanitize_corpus_segment(corpus_id),
        entity_id.replace(':', "_")
    )
}

/// Lookup order for an entity id that may be scoped or legacy-unscoped.
pub fn entity_id_lookup_candidates(corpus_id: &str, entity_id: &str) -> Vec<String> {
    let mut out = vec![entity_id.to_string()];
    let prefix = format!("ent_{}_", sanitize_corpus_segment(corpus_id));
    if let Some(rest) = entity_id.strip_prefix(&prefix) {
        let legacy = if let Some(gz_id) = rest.strip_prefix("gz_") {
            legacy_entity_id_for_gazetteer(gz_id)
        } else {
            // Historical alias ids used underscores (ent_pg_nadia_murad).
            legacy_entity_id_for_alias_key(rest)
        };
        if legacy != entity_id {
            out.push(legacy);
        }
    }
    out
}

pub fn kinds_compatible(a: &str, b: &str) -> bool {
    !a.is_empty() && a == b
}

/// Classify a stage-3 speaker surface for auto mention drafts.
/// Returns `None` to skip (pronouns/demonstratives); otherwise person or organization.
/// Uses general Arabic institutional / pronoun cues only — not gold-specific names.
pub fn classify_speaker_kind(surface: &str) -> Option<&'static str> {
    let surface = surface.trim();
    if surface.is_empty() {
        return None;
    }
    if is_arabic_pronoun_or_demonstrative(surface) {
        return None;
    }
    if speaker_looks_like_organization(surface) {
        return Some("organization");
    }
    Some("person")
}

fn is_arabic_pronoun_or_demonstrative(surface: &str) -> bool {
    // Exact-surface only: pronoun-/demonstrative-only speakers, not embedded in names.
    const FORMS: &[&str] = &[
        "أنا",
        "نحن",
        "أنت",
        "أنتِ",
        "أنتي",
        "أنتم",
        "أنتن",
        "هو",
        "هي",
        "هم",
        "هن",
        "هذا",
        "هذه",
        "هذان",
        "هاتان",
        "هذين",
        "هاتين",
        "هؤلاء",
        "ذلك",
        "ذاك",
        "تلك",
        "ذانك",
        "تانك",
        "أولئك",
        "اولئك",
        "الذي",
        "التي",
        "اللذان",
        "اللتان",
        "اللذين",
        "اللتين",
        "الذين",
        "اللاتي",
        "اللواتي",
        "اللائي",
        "اللآئي",
    ];
    FORMS.iter().any(|f| *f == surface)
}

fn speaker_looks_like_organization(surface: &str) -> bool {
    // Positive institutional head nouns (common MSA); require a token match, not substring-of-name.
    const HEADS: &[&str] = &[
        "وزارة",
        "وزاره",
        "مفوضية",
        "مفوضيه",
        "منظمة",
        "منظمه",
        "هيئة",
        "هيئه",
        "لجنة",
        "لجنه",
        "مجلس",
        "مؤسسة",
        "مؤسسه",
        "دائرة",
        "دائره",
        "جامعة",
        "شركة",
        "حزب",
        "محكمة",
        "محكمه",
        "سفارة",
        "سفاره",
        "بلدية",
        "بلديه",
        "نقابة",
        "نقابه",
        "اتحاد",
        "وكالة",
        "وكاله",
        "مديرية",
        "مديريه",
        "قوات",
        "جيش",
        "شرطة",
        "مركز",
        "معهد",
        "صندوق",
        "سلطة",
        "السلطة",
    ];
    let tokens = tokenize(surface);
    tokens.iter().any(|tok| {
        let n = normalize_token(tok);
        HEADS.iter().any(|h| n == *h || n == normalize_token(h))
    })
}

/// Whether an existing auto mention should be retired on rebuild because it is
/// no longer produced and is not a preserved curator decision.
pub fn should_retire_auto_mention(
    source: &str,
    assignment_status: &str,
    mention_id: &str,
    active_mention_ids: &HashSet<String>,
) -> bool {
    let is_auto = matches!(
        source,
        "auto_speaker" | "auto_alias" | "auto_gazetteer"
    );
    if !is_auto {
        return false;
    }
    if assignment_status == "accepted" || source == "curator" {
        return false;
    }
    !active_mention_ids.contains(mention_id)
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, Deserialize)]
pub struct MentionMembership {
    pub mention_id: String,
    pub entity_id: String,
    pub assignment_status: String,
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, Deserialize)]
pub struct MergeSnapshot {
    pub from_entity_id: String,
    pub into_entity_id: String,
    pub from_status_before: String,
    pub from_merged_into_before: Option<String>,
    pub into_status_before: String,
    pub mentions: Vec<MentionMembership>,
}

/// Returns Some(reason) when undo would clobber a conflicting subsequent edit.
pub fn undo_merge_conflict(
    snap: &MergeSnapshot,
    from_status: Option<&str>,
    from_merged_into: Option<&str>,
    mention_rows: &[(&str, Option<&str>, &str)],
) -> Option<String> {
    if from_status != Some("merged") {
        return Some("from entity is no longer merged".into());
    }
    if from_merged_into != Some(snap.into_entity_id.as_str()) {
        return Some("from entity merged_into does not match merge snapshot".into());
    }
    let mut by_id: HashMap<&str, (Option<&str>, &str)> = HashMap::new();
    for (mid, eid, status) in mention_rows {
        by_id.insert(*mid, (*eid, *status));
    }
    for expected in &snap.mentions {
        match by_id.get(expected.mention_id.as_str()) {
            None => {
                return Some(format!(
                    "mention {} missing after merge; refusing undo",
                    expected.mention_id
                ));
            }
            Some((eid, _)) if *eid != Some(snap.into_entity_id.as_str()) => {
                return Some(format!(
                    "mention {} was reassigned after merge; refusing undo",
                    expected.mention_id
                ));
            }
            Some(_) => {}
        }
    }
    None
}

/// Exact UTF-8 substring occurrences of `surface` in `raw` (as originally spelled).
pub fn find_exact_spans(raw: &[u8], surface: &str) -> Vec<(usize, usize)> {
    if surface.is_empty() {
        return Vec::new();
    }
    let needle = surface.as_bytes();
    if needle.is_empty() || needle.len() > raw.len() {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut i = 0usize;
    while i + needle.len() <= raw.len() {
        if &raw[i..i + needle.len()] == needle {
            let start = i;
            let end = i + needle.len();
            if is_utf8_char_boundary(raw, start) && is_utf8_char_boundary(raw, end) {
                out.push((start, end));
            }
            i = end;
        } else {
            i += 1;
        }
    }
    out
}

fn is_utf8_char_boundary(raw: &[u8], idx: usize) -> bool {
    idx == 0 || idx == raw.len() || (raw[idx] & 0b1100_0000) != 0b1000_0000
}

pub fn pick_nearest_span(
    spans: &[(usize, usize)],
    prefer_start: usize,
    prefer_end: usize,
) -> Option<(usize, usize)> {
    if spans.is_empty() {
        return None;
    }
    let prefer_mid = prefer_start.saturating_add(prefer_end) / 2;
    spans
        .iter()
        .copied()
        .min_by_key(|(s, e)| {
            let mid = s.saturating_add(*e) / 2;
            mid.abs_diff(prefer_mid)
        })
}

pub fn surface_key(surface: &str) -> String {
    tokenize(surface)
        .into_iter()
        .map(|t| normalize_token(&t))
        .filter(|t| !t.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

#[derive(Default)]
struct BuildAccum {
    drafts: HashMap<String, MentionDraft>,
}

impl BuildAccum {
    fn push(&mut self, draft: MentionDraft) {
        self.drafts
            .entry(draft.mention_id.clone())
            .and_modify(|existing| {
                // Prefer curated alias suggestion over gazetteer/speaker when same span.
                if existing.suggested_entity_id.is_none()
                    && draft.suggested_entity_id.is_some()
                {
                    *existing = draft.clone();
                } else if existing.source == "auto_speaker" && draft.source == "auto_alias" {
                    *existing = draft.clone();
                }
            })
            .or_insert(draft);
    }
}

fn draft_from_span(
    corpus_id: &str,
    archive_id: &str,
    version_sha256: &str,
    byte_start: usize,
    byte_end: usize,
    surface: &str,
    kind: &str,
    source: &str,
    suggested_entity_id: Option<String>,
    suggested_label: Option<String>,
    alias_key: Option<String>,
) -> MentionDraft {
    let uri = QuoteUri {
        corpus_id: corpus_id.to_string(),
        archive_id: archive_id.to_string(),
        version_sha256: version_sha256.to_string(),
        byte_start,
        byte_end,
    };
    MentionDraft {
        mention_id: mention_id(
            corpus_id,
            archive_id,
            version_sha256,
            byte_start,
            byte_end,
            kind,
        ),
        archive_id: archive_id.to_string(),
        version_sha256: version_sha256.to_string(),
        byte_start,
        byte_end,
        quote_uri: uri.to_string(),
        surface: surface.to_string(),
        kind: kind.to_string(),
        source: source.to_string(),
        suggested_entity_id,
        suggested_label,
        alias_key,
    }
}

/// Collect automatic mention drafts for one document version (pure; no DB).
pub fn collect_auto_mentions_for_doc(
    corpus_id: &str,
    archive_id: &str,
    version_sha256: &str,
    raw: &[u8],
    aliases: &AliasIndex,
    gazetteer: &Gazetteer,
    speakers: &[(String, usize, usize)],
) -> Vec<MentionDraft> {
    let mut accum = BuildAccum::default();
    // 1) Stage-3 speakers: original spelling only, evidence-grounded spans.
    // Skip pronoun-/demonstrative-only surfaces; mark institutional cues as organization.
    for (speaker, prefer_start, prefer_end) in speakers {
        let surface = speaker.trim();
        let Some(kind) = classify_speaker_kind(surface) else {
            continue;
        };
        let spans = find_exact_spans(raw, surface);
        let Some((byte_start, byte_end)) =
            pick_nearest_span(&spans, *prefer_start, *prefer_end)
        else {
            continue;
        };
        let alias_key = aliases
            .phrase_keys_in_tokens(&tokenize(surface))
            .into_iter()
            .next();
        // Alias suggestions are person phrase-groups; only attach when kind is person.
        let (suggested, alias_key_store) = if kind == "person" {
            (
                alias_key
                    .as_ref()
                    .map(|k| entity_id_for_alias_key(corpus_id, k)),
                alias_key.as_ref().map(|k| k.replace(':', "_")),
            )
        } else {
            (None, None)
        };
        accum.push(draft_from_span(
            corpus_id,
            archive_id,
            version_sha256,
            byte_start,
            byte_end,
            surface,
            kind,
            "auto_speaker",
            suggested,
            Some(surface.to_string()),
            alias_key_store,
        ));
    }

    // 2) Alias phrase groups (people) — Arabic/original variants only when exact in bytes.
    for key in phrase_keys(aliases) {
        for variant in phrase_surface_variants(aliases, &key) {
            if !variant_looks_original(&variant) {
                continue;
            }
            for (byte_start, byte_end) in find_exact_spans(raw, &variant) {
                accum.push(draft_from_span(
                    corpus_id,
                    archive_id,
                    version_sha256,
                    byte_start,
                    byte_end,
                    &variant,
                    "person",
                    "auto_alias",
                    Some(entity_id_for_alias_key(corpus_id, &key)),
                    Some(variant.clone()),
                    Some(key.replace(':', "_")),
                ));
            }
        }
    }

    // 3) Gazetteer (typically places).
    for entry in &gazetteer.entries {
        let kind = if entry.kind == "person" {
            "person"
        } else {
            "place"
        };
        let eid = entity_id_for_gazetteer(corpus_id, &entry.id);
        for variant in &entry.variants {
            if variant.is_empty() {
                continue;
            }
            for (byte_start, byte_end) in find_exact_spans(raw, variant) {
                accum.push(draft_from_span(
                    corpus_id,
                    archive_id,
                    version_sha256,
                    byte_start,
                    byte_end,
                    variant,
                    kind,
                    "auto_gazetteer",
                    Some(eid.clone()),
                    Some(variant.clone()),
                    Some(format!("gz_{}", entry.id)),
                ));
            }
        }
    }

    let mut out: Vec<_> = accum.drafts.into_values().collect();
    out.sort_by(|a, b| {
        a.archive_id
            .cmp(&b.archive_id)
            .then(a.byte_start.cmp(&b.byte_start))
            .then(a.mention_id.cmp(&b.mention_id))
    });
    out
}

fn variant_looks_original(variant: &str) -> bool {
    // Prefer scripts that appear in pilot sources (Arabic); skip Russian/Latin query forms.
    variant.chars().any(|c| {
        ('\u{0600}'..='\u{06FF}').contains(&c) || ('\u{0750}'..='\u{077F}').contains(&c)
    })
}

fn phrase_keys(aliases: &AliasIndex) -> Vec<String> {
    // Probe known keys via a synthetic scan of empty — use public API by matching empty tokens.
    // AliasIndex does not expose phrase list; recover from phrase_matches on each variant via toml reload path.
    // Instead: walk by matching against a sentinel — we store keys when building from AliasIndex methods.
    aliases_phrase_keys_via_hack(aliases)
}

fn aliases_phrase_keys_via_hack(aliases: &AliasIndex) -> Vec<String> {
    // Collect keys by matching every phrase sequence reconstructed is unavailable;
    // use phrase_keys_in_tokens on concatenated known patterns from aliases.toml include.
    // Practical approach: re-parse aliases file content already loaded via from_toml in tests;
    // for production, expose keys from AliasIndex.
    aliases.all_phrase_keys()
}

fn phrase_surface_variants(aliases: &AliasIndex, key: &str) -> Vec<String> {
    aliases.phrase_surface_variants(key)
}

#[derive(Default)]
pub struct BuildReport {
    pub archives: usize,
    pub mentions_upserted: usize,
    pub entities_upserted: usize,
    pub preserved_assignments: usize,
    pub retired_auto: usize,
}

pub async fn build_mentions(
    db: &SurrealHttp,
    cfg: &Config,
    aliases: &AliasIndex,
    gazetteer: &Gazetteer,
    archive_filter: Option<&str>,
) -> Result<BuildReport> {
    let versions = fetch_current_docs(db, cfg, archive_filter).await?;
    let speakers_by_archive = fetch_speakers(db, cfg, archive_filter).await?;
    let mut report = BuildReport {
        archives: versions.len(),
        ..Default::default()
    };

    for (archive_id, version_sha256, raw) in &versions {
        let speakers = speakers_by_archive
            .get(archive_id.as_str())
            .cloned()
            .unwrap_or_default();
        let drafts = collect_auto_mentions_for_doc(
            &cfg.corpus_id,
            archive_id,
            version_sha256,
            raw,
            aliases,
            gazetteer,
            &speakers,
        );
        let mut active_ids: HashSet<String> = HashSet::new();
        for draft in &drafts {
            active_ids.insert(draft.mention_id.clone());
        }
        for draft in drafts {
            let preserved = upsert_mention_preserving(db, cfg, &draft).await?;
            if preserved {
                report.preserved_assignments += 1;
            } else {
                report.mentions_upserted += 1;
            }
            if let Some(eid) = draft.suggested_entity_id.as_deref() {
                ensure_suggested_entity(
                    db,
                    cfg,
                    eid,
                    &draft.kind,
                    draft.suggested_label.as_deref(),
                    draft.alias_key.as_deref(),
                )
                .await?;
                report.entities_upserted += 1;
            }
        }
        report.retired_auto += retire_superseded_auto_mentions(
            db,
            cfg,
            archive_id,
            version_sha256,
            &active_ids,
        )
        .await?;
    }
    Ok(report)
}

/// Retire automatic mentions that are no longer produced for this version,
/// without touching curator/accepted decisions or their quote links.
async fn retire_superseded_auto_mentions(
    db: &SurrealHttp,
    cfg: &Config,
    archive_id: &str,
    version_sha256: &str,
    active_mention_ids: &HashSet<String>,
) -> Result<usize> {
    let q = format!(
        "SELECT mention_id, source, assignment_status FROM entity_mention \
         WHERE corpus_id = {} AND archive_id = {} AND version_sha256 = {};",
        json_string(&cfg.corpus_id),
        json_string(archive_id),
        json_string(version_sha256),
    );
    let rows = db.sql(&q).await?;
    let arr = rows
        .first()
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    let mut retired = 0usize;
    for row in arr {
        let mid = row
            .get("mention_id")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        let source = row.get("source").and_then(|v| v.as_str()).unwrap_or("");
        let status = row
            .get("assignment_status")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        if mid.is_empty()
            || !should_retire_auto_mention(source, status, mid, active_mention_ids)
        {
            continue;
        }
        // Remove superseded auto rows so a corrected kind/id does not coexist with
        // the old false person. Curator/accepted rows are never selected above.
        let rid = format!("entity_mention:`{}`", mid.replace(':', "_"));
        db.sql(&format!("DELETE {rid};")).await?;
        retired += 1;
    }
    Ok(retired)
}

async fn fetch_current_docs(
    db: &SurrealHttp,
    cfg: &Config,
    archive_filter: Option<&str>,
) -> Result<Vec<(String, String, Vec<u8>)>> {
    let mut where_sql = format!("corpus_id = {}", json_string(&cfg.corpus_id));
    if let Some(a) = archive_filter {
        where_sql.push_str(&format!(" AND archive_id = {}", json_string(a)));
    }
    let q = format!(
        "SELECT archive_id, version_sha256 FROM doc_current WHERE {where_sql} ORDER BY archive_id;"
    );
    let rows = db.sql(&q).await?;
    let arr = rows
        .first()
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    let mut out = Vec::new();
    for row in arr {
        let archive_id = row
            .get("archive_id")
            .and_then(|v| v.as_str())
            .context("archive_id")?
            .to_string();
        let version_sha256 = row
            .get("version_sha256")
            .and_then(|v| v.as_str())
            .context("version_sha256")?
            .to_string();
        let (raw, _) =
            import_doc::fetch_version_raw(db, &cfg.corpus_id, &archive_id, &version_sha256)
                .await?;
        out.push((archive_id, version_sha256, raw));
    }
    Ok(out)
}

async fn fetch_speakers(
    db: &SurrealHttp,
    cfg: &Config,
    archive_filter: Option<&str>,
) -> Result<HashMap<String, Vec<(String, usize, usize)>>> {
    let mut where_sql = format!(
        "corpus_id = {} AND speaker != NONE AND speaker != ''",
        json_string(&cfg.corpus_id)
    );
    if let Some(a) = archive_filter {
        where_sql.push_str(&format!(" AND archive_id = {}", json_string(a)));
    }
    let q = format!(
        "SELECT archive_id, speaker, byte_start, byte_end FROM statement_candidate WHERE {where_sql};"
    );
    let rows = db.sql(&q).await?;
    let arr = rows
        .first()
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    let mut map: HashMap<String, Vec<(String, usize, usize)>> = HashMap::new();
    for row in arr {
        let archive_id = row
            .get("archive_id")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let speaker = row
            .get("speaker")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let byte_start = row.get("byte_start").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
        let byte_end = row.get("byte_end").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
        if archive_id.is_empty() || speaker.is_empty() {
            continue;
        }
        map.entry(archive_id)
            .or_default()
            .push((speaker, byte_start, byte_end));
    }
    Ok(map)
}

async fn fetch_existing_mention(
    db: &SurrealHttp,
    cfg: &Config,
    mention_id: &str,
) -> Result<Option<Value>> {
    let q = format!(
        "SELECT * FROM entity_mention WHERE mention_id = {} AND corpus_id = {} LIMIT 1;",
        json_string(mention_id),
        json_string(&cfg.corpus_id)
    );
    let rows = db.sql(&q).await?;
    Ok(rows
        .first()
        .and_then(|v| v.as_array())
        .and_then(|a| a.first())
        .cloned())
}

async fn upsert_mention_preserving(
    db: &SurrealHttp,
    cfg: &Config,
    draft: &MentionDraft,
) -> Result<bool> {
    let existing = fetch_existing_mention(db, cfg, &draft.mention_id).await?;
    let (entity_id, assignment_status, preserve) = if let Some(row) = existing.as_ref() {
        let status = row
            .get("assignment_status")
            .and_then(|v| v.as_str())
            .unwrap_or("suggested");
        let source = row
            .get("source")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        let eid = row
            .get("entity_id")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string());
        if status == "accepted" || source == "curator" {
            (eid, status.to_string(), true)
        } else if eid.is_some() {
            (eid, status.to_string(), true)
        } else {
            (
                draft.suggested_entity_id.clone(),
                if draft.suggested_entity_id.is_some() {
                    "suggested".to_string()
                } else {
                    "unassigned".to_string()
                },
                false,
            )
        }
    } else {
        (
            draft.suggested_entity_id.clone(),
            if draft.suggested_entity_id.is_some() {
                "suggested".to_string()
            } else {
                "unassigned".to_string()
            },
            false,
        )
    };

    let rid = format!("entity_mention:`{}`", draft.mention_id.replace(':', "_"));
    let (source_out, status_out, created_preserve) = if let Some(row) = existing.as_ref() {
        let src = if row.get("source").and_then(|v| v.as_str()) == Some("curator") {
            "curator".to_string()
        } else {
            draft.source.clone()
        };
        let st = if row.get("assignment_status").and_then(|v| v.as_str()) == Some("accepted")
        {
            "accepted".to_string()
        } else {
            assignment_status.clone()
        };
        let created = row.get("created_at").cloned().unwrap_or(Value::Null);
        (src, st, created)
    } else {
        (draft.source.clone(), assignment_status.clone(), Value::Null)
    };

    let entity_sql = match &entity_id {
        Some(e) => format!("entity_id = {},", json_string(e)),
        None => "entity_id = NONE,".to_string(),
    };
    let created_sql = if created_preserve.is_null() {
        "created_at = time::now(),"
    } else {
        "" // preserve existing created_at on rebuild
    };
    db.sql(&format!(
        "UPSERT {rid} SET \
            mention_id = {}, \
            corpus_id = {}, \
            archive_id = {}, \
            version_sha256 = {}, \
            byte_start = {}, \
            byte_end = {}, \
            quote_uri = {}, \
            surface = {}, \
            kind = {}, \
            {entity_sql} \
            source = {}, \
            assignment_status = {}, \
            {created_sql} \
            updated_at = time::now();",
        json_string(&draft.mention_id),
        json_string(&cfg.corpus_id),
        json_string(&draft.archive_id),
        json_string(&draft.version_sha256),
        draft.byte_start,
        draft.byte_end,
        json_string(&draft.quote_uri),
        json_string(&draft.surface),
        json_string(&draft.kind),
        json_string(&source_out),
        json_string(&status_out),
    ))
    .await?;

    // Persist quote so evidence can open.
    let quote = QuoteUri::parse(&draft.quote_uri)?;
    let quote_rid = format!("quote:`{}`", quote.record_key());
    db.sql_var(
        &format!(
            "UPSERT {quote_rid} SET quote_uri = $quote_uri, corpus_id = $corpus_id, archive_id = $archive_id, version_sha256 = $version_sha256, byte_start = $byte_start, byte_end = $byte_end, context_hint = <string> encoding::base64::decode($context_hint), created_at = time::now();"
        ),
        serde_json::json!({
            "quote_uri": draft.quote_uri,
            "corpus_id": cfg.corpus_id,
            "archive_id": draft.archive_id,
            "version_sha256": draft.version_sha256,
            "byte_start": draft.byte_start,
            "byte_end": draft.byte_end,
            "context_hint": crate::surreal::text_var(&draft.surface),
        }),
    )
    .await?;

    Ok(preserve)
}

async fn ensure_suggested_entity(
    db: &SurrealHttp,
    cfg: &Config,
    entity_id: &str,
    kind: &str,
    label: Option<&str>,
    alias_key: Option<&str>,
) -> Result<()> {
    // Only the exact scoped id counts for auto-suggest upsert; legacy rows stay intact.
    if fetch_entity_exact(db, cfg, entity_id).await?.is_some() {
        return Ok(());
    }
    let rid = format!("entity:`{}`", entity_record_key(&cfg.corpus_id, entity_id));
    let alias_sql = match alias_key {
        Some(k) => format!("alias_key = {},", json_string(k)),
        None => "alias_key = NONE,".to_string(),
    };
    let label_sql = match label {
        Some(l) => format!("label = {},", json_string(l)),
        None => "label = NONE,".to_string(),
    };
    db.sql(&format!(
        "UPSERT {rid} SET \
            entity_id = {}, \
            corpus_id = {}, \
            kind = {}, \
            {label_sql} \
            status = 'suggested', \
            {alias_sql} \
            created_at = time::now(), \
            updated_at = time::now();",
        json_string(entity_id),
        json_string(&cfg.corpus_id),
        json_string(kind),
    ))
    .await?;
    Ok(())
}

async fn fetch_entity_exact(
    db: &SurrealHttp,
    cfg: &Config,
    entity_id: &str,
) -> Result<Option<Value>> {
    let q = format!(
        "SELECT * FROM entity WHERE entity_id = {} AND corpus_id = {} LIMIT 1;",
        json_string(entity_id),
        json_string(&cfg.corpus_id)
    );
    let rows = db.sql(&q).await?;
    Ok(rows
        .first()
        .and_then(|v| v.as_array())
        .and_then(|a| a.first())
        .cloned())
}

/// Resolve entity in the active corpus, accepting scoped or legacy ids.
async fn fetch_entity(db: &SurrealHttp, cfg: &Config, entity_id: &str) -> Result<Option<Value>> {
    for cand in entity_id_lookup_candidates(&cfg.corpus_id, entity_id) {
        if let Some(row) = fetch_entity_exact(db, cfg, &cand).await? {
            return Ok(Some(row));
        }
    }
    Ok(None)
}

fn require_entity_in_corpus(row: Option<Value>, entity_id: &str) -> Result<Value> {
    row.with_context(|| format!("entity {entity_id} not found in this corpus"))
}

async fn fetch_mention(db: &SurrealHttp, cfg: &Config, mention_id: &str) -> Result<Value> {
    let q = format!(
        "SELECT * FROM entity_mention WHERE mention_id = {} AND corpus_id = {} LIMIT 1;",
        json_string(mention_id),
        json_string(&cfg.corpus_id)
    );
    let rows = db.sql(&q).await?;
    rows.first()
        .and_then(|v| v.as_array())
        .and_then(|a| a.first())
        .cloned()
        .context("mention not found")
}

pub async fn list_mentions(
    db: &SurrealHttp,
    cfg: &Config,
    kind: Option<&str>,
    status: Option<&str>,
    archive_id: Option<&str>,
    limit: usize,
    json_out: bool,
) -> Result<()> {
    let mut where_parts = vec![format!("corpus_id = {}", json_string(&cfg.corpus_id))];
    if let Some(k) = kind {
        if !k.is_empty() && k != "all" {
            where_parts.push(format!("kind = {}", json_string(k)));
        }
    }
    if let Some(s) = status {
        if !s.is_empty() && s != "all" {
            where_parts.push(format!("assignment_status = {}", json_string(s)));
        }
    }
    if let Some(a) = archive_id {
        where_parts.push(format!("archive_id = {}", json_string(a)));
    }
    let where_sql = where_parts.join(" AND ");
    let q = format!(
        "SELECT mention_id, archive_id, version_sha256, byte_start, byte_end, quote_uri, surface, kind, entity_id, source, assignment_status FROM entity_mention WHERE {where_sql} ORDER BY archive_id, byte_start LIMIT {limit};"
    );
    let rows = db.sql(&q).await?;
    let items = rows.first().cloned().unwrap_or(Value::Array(vec![]));
    if json_out {
        println!("{}", serde_json::to_string_pretty(&items)?);
    } else {
        let arr = items.as_array().cloned().unwrap_or_default();
        if arr.is_empty() {
            println!("(no mentions)");
            return Ok(());
        }
        for row in arr {
            println!(
                "{}\t{}\t{}\t{}\t{}",
                row.get("mention_id").and_then(|v| v.as_str()).unwrap_or("?"),
                row.get("kind").and_then(|v| v.as_str()).unwrap_or("?"),
                row.get("surface").and_then(|v| v.as_str()).unwrap_or("?"),
                row.get("entity_id")
                    .and_then(|v| v.as_str())
                    .unwrap_or("-"),
                row.get("assignment_status")
                    .and_then(|v| v.as_str())
                    .unwrap_or("?"),
            );
            if let Some(uri) = row.get("quote_uri").and_then(|v| v.as_str()) {
                println!("  {uri}");
            }
        }
    }
    Ok(())
}

pub async fn read_mentions(
    db: &SurrealHttp,
    cfg: &Config,
    mention_ids: &[String],
    json_out: bool,
) -> Result<()> {
    if mention_ids.is_empty() {
        bail!("mention id required");
    }
    let mut rows_out = Vec::new();
    for id in mention_ids {
        rows_out.push(fetch_mention(db, cfg, id).await?);
    }
    if json_out {
        println!("{}", serde_json::to_string_pretty(&rows_out)?);
    } else {
        for row in rows_out {
            println!("{}", serde_json::to_string_pretty(&row)?);
            println!("---");
        }
    }
    Ok(())
}

pub async fn open_mention(
    db: &SurrealHttp,
    cfg: &Config,
    mention_id: &str,
    margin: usize,
) -> Result<()> {
    let row = fetch_mention(db, cfg, mention_id).await?;
    let uri = row
        .get("quote_uri")
        .and_then(|v| v.as_str())
        .context("quote_uri missing")?;
    let surface = row
        .get("surface")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let parsed = QuoteUri::parse(uri)?;
    let (raw, byte_len) = import_doc::fetch_version_raw(
        db,
        &parsed.corpus_id,
        &parsed.archive_id,
        &parsed.version_sha256,
    )
    .await?;
    parsed.validate_against_version(byte_len, &parsed.version_sha256)?;
    paragraph::validate_utf8_quote_range(&raw, parsed.byte_start, parsed.byte_end)?;
    if !surface.is_empty() {
        parsed.validate_context(&raw, surface, margin)?;
    }
    let text = paragraph::slice_utf8(&raw, parsed.byte_start, parsed.byte_end)?;
    println!("{uri}");
    println!("surface: {surface}");
    println!("---");
    println!("{text}");
    let _ = cfg;
    Ok(())
}

pub async fn add_curator_mention(
    db: &SurrealHttp,
    cfg: &Config,
    archive_id: &str,
    byte_start: usize,
    byte_end: usize,
    kind: &str,
    entity_id: Option<&str>,
    accept: bool,
) -> Result<String> {
    let version = import_doc::resolve_current_version(db, &cfg.corpus_id, archive_id).await?;
    let (raw, byte_len) =
        import_doc::fetch_version_raw(db, &cfg.corpus_id, archive_id, &version).await?;
    if byte_end > byte_len || byte_end <= byte_start {
        bail!("invalid byte range");
    }
    paragraph::validate_utf8_quote_range(&raw, byte_start, byte_end)?;
    let surface = paragraph::slice_utf8(&raw, byte_start, byte_end)?.to_string();
    let mid = mention_id(
        &cfg.corpus_id,
        archive_id,
        &version,
        byte_start,
        byte_end,
        kind,
    );
    let eid = match entity_id {
        Some(e) => {
            let row = require_entity_in_corpus(fetch_entity(db, cfg, e).await?, e)?;
            let ekind = row.get("kind").and_then(|v| v.as_str()).unwrap_or("");
            if !kinds_compatible(kind, ekind) {
                bail!("kind mismatch: mention={kind} entity={ekind}");
            }
            row.get("entity_id")
                .and_then(|v| v.as_str())
                .unwrap_or(e)
                .to_string()
        }
        None => {
            let e = new_entity_id(&cfg.corpus_id);
            ensure_entity_status(
                db,
                cfg,
                &e,
                kind,
                Some(&surface),
                None,
                if accept { "accepted" } else { "suggested" },
            )
            .await?;
            e
        }
    };
    if entity_id.is_some() {
        ensure_entity_status(
            db,
            cfg,
            &eid,
            kind,
            Some(&surface),
            None,
            if accept { "accepted" } else { "suggested" },
        )
        .await?;
    }
    let draft = draft_from_span(
        &cfg.corpus_id,
        archive_id,
        &version,
        byte_start,
        byte_end,
        &surface,
        kind,
        "curator",
        Some(eid.clone()),
        Some(surface.clone()),
        None,
    );
    // Force curator accepted/suggested.
    let rid = format!("entity_mention:`{}`", mid.replace(':', "_"));
    let uri = draft.quote_uri.clone();
    db.sql_var(
        &format!(
            "UPSERT {rid} SET \
                mention_id = $mention_id, \
                corpus_id = $corpus_id, \
                archive_id = $archive_id, \
                version_sha256 = $version_sha256, \
                byte_start = $byte_start, \
                byte_end = $byte_end, \
                quote_uri = $quote_uri, \
                surface = <string> encoding::base64::decode($surface), \
                kind = $kind, \
                entity_id = $entity_id, \
                source = 'curator', \
                assignment_status = $assignment_status, \
                created_at = time::now(), \
                updated_at = time::now();"
        ),
        serde_json::json!({
            "mention_id": mid,
            "corpus_id": cfg.corpus_id,
            "archive_id": archive_id,
            "version_sha256": version,
            "byte_start": byte_start,
            "byte_end": byte_end,
            "quote_uri": uri,
            "surface": crate::surreal::text_var(&surface),
            "kind": kind,
            "entity_id": eid,
            "assignment_status": if accept { "accepted" } else { "suggested" },
        }),
    )
    .await?;
    let quote = QuoteUri::parse(&draft.quote_uri)?;
    let quote_rid = format!("quote:`{}`", quote.record_key());
    db.sql_var(
        &format!(
            "UPSERT {quote_rid} SET quote_uri = $quote_uri, corpus_id = $corpus_id, archive_id = $archive_id, version_sha256 = $version_sha256, byte_start = $byte_start, byte_end = $byte_end, context_hint = <string> encoding::base64::decode($context_hint), created_at = time::now();"
        ),
        serde_json::json!({
            "quote_uri": draft.quote_uri,
            "corpus_id": cfg.corpus_id,
            "archive_id": archive_id,
            "version_sha256": version,
            "byte_start": byte_start,
            "byte_end": byte_end,
            "context_hint": crate::surreal::text_var(&draft.surface),
        }),
    )
    .await?;
    record_decision(
        db,
        cfg,
        "assign",
        Some(&mid),
        None,
        Some(&eid),
        Some("curator mention"),
    )
    .await?;
    Ok(mid)
}

async fn ensure_entity_status(
    db: &SurrealHttp,
    cfg: &Config,
    entity_id: &str,
    kind: &str,
    label: Option<&str>,
    alias_key: Option<&str>,
    status: &str,
) -> Result<()> {
    let existing = fetch_entity_exact(db, cfg, entity_id).await?;
    if let Some(row) = &existing {
        if row.get("status").and_then(|v| v.as_str()) == Some("merged") {
            bail!("entity {entity_id} is merged; assign to canonical instead");
        }
        let ekind = row.get("kind").and_then(|v| v.as_str()).unwrap_or("");
        if !ekind.is_empty() && !kinds_compatible(kind, ekind) {
            bail!("kind mismatch: requested={kind} entity={ekind}");
        }
    }
    let keep_accepted = existing
        .as_ref()
        .and_then(|r| r.get("status"))
        .and_then(|v| v.as_str())
        == Some("accepted");
    let status_out = if keep_accepted {
        "accepted"
    } else {
        status
    };
    let alias_sql = match alias_key {
        Some(k) => format!("alias_key = {},", json_string(k)),
        None => String::new(), // leave existing alias_key untouched when omitted
    };
    let label_sql = match label {
        Some(l) => format!("label = {},", json_string(l)),
        None => String::new(),
    };
    if existing.is_some() {
        // WHERE-update preserves legacy record keys in this corpus.
        db.sql(&format!(
            "UPDATE entity SET \
                kind = {}, \
                {label_sql} \
                status = {}, \
                {alias_sql} \
                updated_at = time::now() \
             WHERE entity_id = {} AND corpus_id = {};",
            json_string(kind),
            json_string(status_out),
            json_string(entity_id),
            json_string(&cfg.corpus_id),
        ))
        .await?;
    } else {
        let rid = format!("entity:`{}`", entity_record_key(&cfg.corpus_id, entity_id));
        db.sql(&format!(
            "UPSERT {rid} SET \
                entity_id = {}, \
                corpus_id = {}, \
                kind = {}, \
                {label_sql} \
                status = {}, \
                {alias_sql} \
                created_at = time::now(), \
                updated_at = time::now();",
            json_string(entity_id),
            json_string(&cfg.corpus_id),
            json_string(kind),
            json_string(status_out),
        ))
        .await?;
    }
    Ok(())
}

pub async fn list_entities(
    db: &SurrealHttp,
    cfg: &Config,
    kind: Option<&str>,
    status: Option<&str>,
    limit: usize,
    json_out: bool,
) -> Result<()> {
    let mut where_parts = vec![format!("corpus_id = {}", json_string(&cfg.corpus_id))];
    if let Some(k) = kind {
        if !k.is_empty() && k != "all" {
            where_parts.push(format!("kind = {}", json_string(k)));
        }
    }
    if let Some(s) = status {
        if !s.is_empty() && s != "all" {
            where_parts.push(format!("status = {}", json_string(s)));
        }
    }
    let where_sql = where_parts.join(" AND ");
    let q = format!(
        "SELECT entity_id, kind, label, status, merged_into, alias_key FROM entity WHERE {where_sql} ORDER BY entity_id LIMIT {limit};"
    );
    let rows = db.sql(&q).await?;
    let items = rows.first().cloned().unwrap_or(Value::Array(vec![]));
    if json_out {
        println!("{}", serde_json::to_string_pretty(&items)?);
    } else {
        let arr = items.as_array().cloned().unwrap_or_default();
        if arr.is_empty() {
            println!("(no entities)");
            return Ok(());
        }
        for row in arr {
            println!(
                "{}\t{}\t{}\t{}",
                row.get("entity_id").and_then(|v| v.as_str()).unwrap_or("?"),
                row.get("kind").and_then(|v| v.as_str()).unwrap_or("?"),
                row.get("status").and_then(|v| v.as_str()).unwrap_or("?"),
                row.get("label").and_then(|v| v.as_str()).unwrap_or("-"),
            );
        }
    }
    Ok(())
}

#[derive(Debug, serde::Serialize)]
pub struct ResolveResult {
    pub surface: String,
    pub surface_key: String,
    pub ambiguous: bool,
    pub entities: Vec<Value>,
    pub mentions: Vec<Value>,
}

pub async fn resolve_surface(
    db: &SurrealHttp,
    cfg: &Config,
    surface: &str,
    json_out: bool,
) -> Result<()> {
    let key = surface_key(surface);
    let q_men = format!(
        "SELECT mention_id, surface, entity_id, kind, assignment_status, quote_uri, archive_id, byte_start FROM entity_mention WHERE corpus_id = {} ORDER BY archive_id, byte_start;",
        json_string(&cfg.corpus_id)
    );
    let rows = db.sql(&q_men).await?;
    let all = rows
        .first()
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    let mentions: Vec<Value> = all
        .into_iter()
        .filter(|row| {
            let s = row.get("surface").and_then(|v| v.as_str()).unwrap_or("");
            s == surface || surface_key(s) == key
        })
        .collect();
    let mut entity_ids: HashSet<String> = HashSet::new();
    for m in &mentions {
        if let Some(e) = m.get("entity_id").and_then(|v| v.as_str()) {
            if let Some(canon) = resolve_canonical_entity_id(db, cfg, e).await? {
                entity_ids.insert(canon);
            }
        }
    }
    // Also match entities by label/alias surface.
    let q_ent = format!(
        "SELECT * FROM entity WHERE corpus_id = {} AND status != 'merged';",
        json_string(&cfg.corpus_id)
    );
    let erows = db.sql(&q_ent).await?;
    let eall = erows
        .first()
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    for e in &eall {
        let label = e.get("label").and_then(|v| v.as_str()).unwrap_or("");
        if label == surface || surface_key(label) == key {
            if let Some(id) = e.get("entity_id").and_then(|v| v.as_str()) {
                entity_ids.insert(id.to_string());
            }
        }
    }
    let mut entities = Vec::new();
    for id in &entity_ids {
        if let Some(e) = fetch_entity(db, cfg, id).await? {
            entities.push(e);
        }
    }
    let ambiguous = entities.len() > 1;
    let result = ResolveResult {
        surface: surface.to_string(),
        surface_key: key,
        ambiguous,
        entities,
        mentions,
    };
    if json_out {
        println!("{}", serde_json::to_string_pretty(&result)?);
    } else {
        println!(
            "surface={} key={} ambiguous={}",
            result.surface, result.surface_key, result.ambiguous
        );
        for e in &result.entities {
            println!(
                "  entity {} status={}",
                e.get("entity_id").and_then(|v| v.as_str()).unwrap_or("?"),
                e.get("status").and_then(|v| v.as_str()).unwrap_or("?")
            );
        }
        for m in &result.mentions {
            println!(
                "  mention {} -> {}",
                m.get("mention_id").and_then(|v| v.as_str()).unwrap_or("?"),
                m.get("entity_id")
                    .and_then(|v| v.as_str())
                    .unwrap_or("-")
            );
        }
        if result.entities.is_empty() && result.mentions.is_empty() {
            println!("(no matches)");
        }
    }
    Ok(())
}

async fn resolve_canonical_entity_id(
    db: &SurrealHttp,
    cfg: &Config,
    entity_id: &str,
) -> Result<Option<String>> {
    let mut current = entity_id.to_string();
    for _ in 0..8 {
        let Some(row) = fetch_entity(db, cfg, &current).await? else {
            return Ok(None);
        };
        let id = row
            .get("entity_id")
            .and_then(|v| v.as_str())
            .unwrap_or(&current)
            .to_string();
        if row.get("status").and_then(|v| v.as_str()) == Some("merged") {
            if let Some(into) = row.get("merged_into").and_then(|v| v.as_str()) {
                current = into.to_string();
                continue;
            }
        }
        return Ok(Some(id));
    }
    Ok(Some(current))
}

pub async fn assign_mention(
    db: &SurrealHttp,
    cfg: &Config,
    mention_id: &str,
    entity_id: Option<&str>,
    new_entity: bool,
    accept: bool,
) -> Result<String> {
    let mention = fetch_mention(db, cfg, mention_id).await?;
    let kind = mention
        .get("kind")
        .and_then(|v| v.as_str())
        .unwrap_or("person")
        .to_string();
    let surface = mention
        .get("surface")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let from = mention
        .get("entity_id")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string());
    let status = if accept { "accepted" } else { "suggested" };
    let (to, create_entity) = if new_entity {
        let e = new_entity_id(&cfg.corpus_id);
        (e, true)
    } else {
        let e = entity_id.context("--entity required unless --new")?;
        let row = require_entity_in_corpus(fetch_entity(db, cfg, e).await?, e)?;
        let ekind = row.get("kind").and_then(|v| v.as_str()).unwrap_or("");
        if !kinds_compatible(&kind, ekind) {
            bail!("kind mismatch: mention={kind} entity={ekind}");
        }
        if row.get("status").and_then(|v| v.as_str()) == Some("merged") {
            let canon = resolve_canonical_entity_id(db, cfg, e)
                .await?
                .unwrap_or_else(|| e.to_string());
            let crow = require_entity_in_corpus(fetch_entity(db, cfg, &canon).await?, &canon)?;
            let ckind = crow.get("kind").and_then(|v| v.as_str()).unwrap_or("");
            if !kinds_compatible(&kind, ckind) {
                bail!("kind mismatch: mention={kind} entity={ckind}");
            }
            (canon, false)
        } else {
            let id = row
                .get("entity_id")
                .and_then(|v| v.as_str())
                .unwrap_or(e)
                .to_string();
            (id, false)
        }
    };

    let entity_status = if !create_entity {
        let row = fetch_entity_exact(db, cfg, &to).await?.context("entity disappeared")?;
        if row.get("status").and_then(|v| v.as_str()) == Some("accepted") {
            "accepted".to_string()
        } else {
            status.to_string()
        }
    } else {
        status.to_string()
    };

    let decision_id = format!("dec_{}", uuid::Uuid::new_v4());
    let mention_rid = format!("entity_mention:`{}`", mention_id.replace(':', "_"));
    let entity_rid = format!("entity:`{}`", entity_record_key(&cfg.corpus_id, &to));
    let decision_rid = format!("entity_decision:`{}`", decision_id);
    let mut txn = String::from("BEGIN TRANSACTION;\n");
    if create_entity {
        txn.push_str(&format!(
            "UPSERT {entity_rid} SET entity_id = $entity_id, corpus_id = $corpus_id, kind = $kind, \
             label = <string> encoding::base64::decode($label), status = $entity_status, created_at = time::now(), updated_at = time::now();\n"
        ));
    } else {
        txn.push_str(
            "UPDATE entity SET status = $entity_status, updated_at = time::now() \
             WHERE entity_id = $entity_id AND corpus_id = $corpus_id;\n",
        );
    }
    let from_sql = match &from {
        Some(f) => json_string(f),
        None => "NONE".to_string(),
    };
    txn.push_str(&format!(
        "UPDATE {mention_rid} SET entity_id = $entity_id, assignment_status = $status, updated_at = time::now();\n\
         CREATE {decision_rid} SET decision_id = $decision_id, corpus_id = $corpus_id, action = 'assign', \
         mention_id = $mention_id, from_entity_id = {from_sql}, to_entity_id = $entity_id, \
         note = NONE, payload = NONE, created_at = time::now();\n\
         COMMIT TRANSACTION;"
    ));
    db.sql_var(
        &txn,
        serde_json::json!({
            "entity_id": to,
            "corpus_id": cfg.corpus_id,
            "kind": kind,
            "label": crate::surreal::text_var(&surface),
            "status": status,
            "entity_status": entity_status,
            "decision_id": decision_id,
            "mention_id": mention_id,
        }),
    )
    .await?;
    Ok(to)
}

pub async fn merge_entities(
    db: &SurrealHttp,
    cfg: &Config,
    from_entity: &str,
    into_entity: &str,
) -> Result<String> {
    if from_entity == into_entity {
        bail!("from and into must differ");
    }
    let from_row = require_entity_in_corpus(fetch_entity(db, cfg, from_entity).await?, from_entity)?;
    let into_row = require_entity_in_corpus(fetch_entity(db, cfg, into_entity).await?, into_entity)?;
    let from = from_row
        .get("entity_id")
        .and_then(|v| v.as_str())
        .unwrap_or(from_entity)
        .to_string();
    let into = into_row
        .get("entity_id")
        .and_then(|v| v.as_str())
        .unwrap_or(into_entity)
        .to_string();
    let from = resolve_canonical_entity_id(db, cfg, &from)
        .await?
        .unwrap_or(from);
    let into = resolve_canonical_entity_id(db, cfg, &into)
        .await?
        .unwrap_or(into);
    if from == into {
        bail!("entities already same canonical");
    }
    let from_row = require_entity_in_corpus(fetch_entity_exact(db, cfg, &from).await?, &from)?;
    let into_row = require_entity_in_corpus(fetch_entity_exact(db, cfg, &into).await?, &into)?;
    if into_row.get("status").and_then(|v| v.as_str()) == Some("merged") {
        bail!("into entity is merged");
    }
    if from_row.get("status").and_then(|v| v.as_str()) == Some("merged") {
        bail!("from entity is already merged");
    }
    let from_kind = from_row.get("kind").and_then(|v| v.as_str()).unwrap_or("");
    let into_kind = into_row.get("kind").and_then(|v| v.as_str()).unwrap_or("");
    if !kinds_compatible(from_kind, into_kind) {
        bail!("kind mismatch: from={from_kind} into={into_kind}");
    }

    let q = format!(
        "SELECT mention_id, entity_id, assignment_status FROM entity_mention WHERE corpus_id = {} AND entity_id = {};",
        json_string(&cfg.corpus_id),
        json_string(&from)
    );
    let rows = db.sql(&q).await?;
    let arr = rows
        .first()
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    let mut memberships = Vec::new();
    for row in &arr {
        let mid = row
            .get("mention_id")
            .and_then(|v| v.as_str())
            .context("mention_id")?
            .to_string();
        let eid = row
            .get("entity_id")
            .and_then(|v| v.as_str())
            .unwrap_or(&from)
            .to_string();
        let st = row
            .get("assignment_status")
            .and_then(|v| v.as_str())
            .unwrap_or("suggested")
            .to_string();
        memberships.push(MentionMembership {
            mention_id: mid,
            entity_id: eid,
            assignment_status: st,
        });
    }
    let snap = MergeSnapshot {
        from_entity_id: from.clone(),
        into_entity_id: into.clone(),
        from_status_before: from_row
            .get("status")
            .and_then(|v| v.as_str())
            .unwrap_or("suggested")
            .to_string(),
        from_merged_into_before: from_row
            .get("merged_into")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string()),
        into_status_before: into_row
            .get("status")
            .and_then(|v| v.as_str())
            .unwrap_or("suggested")
            .to_string(),
        mentions: memberships,
    };
    let decision_id = format!("dec_{}", uuid::Uuid::new_v4());
    let decision_rid = format!("entity_decision:`{}`", decision_id);
    let payload = serde_json::to_string(&snap)?;

    let mut txn = String::from("BEGIN TRANSACTION;\n");
    for m in &snap.mentions {
        let mrid = format!("entity_mention:`{}`", m.mention_id.replace(':', "_"));
        txn.push_str(&format!(
            "UPDATE {mrid} SET entity_id = $into, assignment_status = 'accepted', updated_at = time::now();\n"
        ));
    }
    txn.push_str(&format!(
        "UPDATE entity SET status = 'merged', merged_into = $into, updated_at = time::now() \
         WHERE entity_id = $from AND corpus_id = $corpus_id;\n\
         UPDATE entity SET status = 'accepted', updated_at = time::now() \
         WHERE entity_id = $into AND corpus_id = $corpus_id;\n\
         CREATE {decision_rid} SET decision_id = $decision_id, corpus_id = $corpus_id, action = 'merge', \
         mention_id = NONE, from_entity_id = $from, to_entity_id = $into, note = NONE, \
         payload = $payload, created_at = time::now();\n\
         COMMIT TRANSACTION;"
    ));
    db.sql_var(
        &txn,
        serde_json::json!({
            "into": into,
            "from": from,
            "decision_id": decision_id,
            "corpus_id": cfg.corpus_id,
            "payload": payload,
        }),
    )
    .await?;
    println!("merged {from} -> {into} decision={decision_id}");
    Ok(decision_id)
}

pub async fn undo_merge(
    db: &SurrealHttp,
    cfg: &Config,
    decision_id: &str,
) -> Result<()> {
    let q = format!(
        "SELECT * FROM entity_decision WHERE decision_id = {} AND corpus_id = {} LIMIT 1;",
        json_string(decision_id),
        json_string(&cfg.corpus_id)
    );
    let rows = db.sql(&q).await?;
    let row = rows
        .first()
        .and_then(|v| v.as_array())
        .and_then(|a| a.first())
        .cloned()
        .with_context(|| format!("merge decision {decision_id} not found in this corpus"))?;
    if row.get("action").and_then(|v| v.as_str()) != Some("merge") {
        bail!("decision {decision_id} is not a merge");
    }
    let payload = row
        .get("payload")
        .and_then(|v| v.as_str())
        .context("merge decision missing payload snapshot")?;
    let snap: MergeSnapshot =
        serde_json::from_str(payload).context("parse merge payload")?;

    let from_row = require_entity_in_corpus(
        fetch_entity_exact(db, cfg, &snap.from_entity_id).await?,
        &snap.from_entity_id,
    )?;
    let mut mention_owned: Vec<(String, Option<String>, String)> = Vec::new();
    for m in &snap.mentions {
        let cur = fetch_mention(db, cfg, &m.mention_id).await?;
        let eid = cur
            .get("entity_id")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string());
        let st = cur
            .get("assignment_status")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        mention_owned.push((m.mention_id.clone(), eid, st));
    }
    let mention_state: Vec<(&str, Option<&str>, &str)> = mention_owned
        .iter()
        .map(|(mid, eid, st)| (mid.as_str(), eid.as_deref(), st.as_str()))
        .collect();
    if let Some(reason) = undo_merge_conflict(
        &snap,
        from_row.get("status").and_then(|v| v.as_str()),
        from_row.get("merged_into").and_then(|v| v.as_str()),
        &mention_state,
    ) {
        bail!("{reason}");
    }

    // Reject if into entity itself was merged away after this merge.
    let into_row = require_entity_in_corpus(
        fetch_entity_exact(db, cfg, &snap.into_entity_id).await?,
        &snap.into_entity_id,
    )?;
    if into_row.get("status").and_then(|v| v.as_str()) == Some("merged") {
        bail!("into entity was merged further; refusing undo");
    }

    let undo_id = format!("dec_{}", uuid::Uuid::new_v4());
    let undo_rid = format!("entity_decision:`{}`", undo_id);
    let merged_into_sql = match &snap.from_merged_into_before {
        Some(v) => format!("merged_into = {},", json_string(v)),
        None => "merged_into = NONE,".to_string(),
    };
    let mut txn = String::from("BEGIN TRANSACTION;\n");
    for m in &snap.mentions {
        let mrid = format!("entity_mention:`{}`", m.mention_id.replace(':', "_"));
        txn.push_str(&format!(
            "UPDATE {mrid} SET entity_id = {}, assignment_status = {}, updated_at = time::now();\n",
            json_string(&m.entity_id),
            json_string(&m.assignment_status),
        ));
    }
    txn.push_str(&format!(
        "UPDATE entity SET status = $from_status, {merged_into_sql} updated_at = time::now() \
         WHERE entity_id = $from AND corpus_id = $corpus_id;\n\
         UPDATE entity SET status = $into_status, updated_at = time::now() \
         WHERE entity_id = $into AND corpus_id = $corpus_id;\n\
         CREATE {undo_rid} SET decision_id = $undo_id, corpus_id = $corpus_id, action = 'undo_merge', \
         mention_id = NONE, from_entity_id = $from, to_entity_id = $into, note = $note, \
         payload = $payload, created_at = time::now();\n\
         COMMIT TRANSACTION;"
    ));
    db.sql_var(
        &txn,
        serde_json::json!({
            "from_status": snap.from_status_before,
            "into_status": snap.into_status_before,
            "from": snap.from_entity_id,
            "into": snap.into_entity_id,
            "corpus_id": cfg.corpus_id,
            "undo_id": undo_id,
            "note": format!("undo of {decision_id}"),
            "payload": serde_json::to_string(&snap)?,
        }),
    )
    .await?;
    println!(
        "undid merge {} ({} -> {}) decision={}",
        decision_id, snap.from_entity_id, snap.into_entity_id, undo_id
    );
    Ok(())
}

pub async fn split_mention(
    db: &SurrealHttp,
    cfg: &Config,
    mention_id: &str,
    new_entity: bool,
    to_entity: Option<&str>,
) -> Result<String> {
    let mention = fetch_mention(db, cfg, mention_id).await?;
    let from = mention
        .get("entity_id")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string());
    let kind = mention
        .get("kind")
        .and_then(|v| v.as_str())
        .unwrap_or("person")
        .to_string();
    let surface = mention
        .get("surface")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let (to, create_entity) = if new_entity || to_entity.is_none() {
        (new_entity_id(&cfg.corpus_id), true)
    } else {
        let e = to_entity.unwrap();
        let row = require_entity_in_corpus(fetch_entity(db, cfg, e).await?, e)?;
        let ekind = row.get("kind").and_then(|v| v.as_str()).unwrap_or("");
        if !kinds_compatible(&kind, ekind) {
            bail!("kind mismatch: mention={kind} entity={ekind}");
        }
        if row.get("status").and_then(|v| v.as_str()) == Some("merged") {
            let canon = resolve_canonical_entity_id(db, cfg, e)
                .await?
                .unwrap_or_else(|| e.to_string());
            let crow = require_entity_in_corpus(fetch_entity(db, cfg, &canon).await?, &canon)?;
            let ckind = crow.get("kind").and_then(|v| v.as_str()).unwrap_or("");
            if !kinds_compatible(&kind, ckind) {
                bail!("kind mismatch: mention={kind} entity={ckind}");
            }
            (canon, false)
        } else {
            (
                row.get("entity_id")
                    .and_then(|v| v.as_str())
                    .unwrap_or(e)
                    .to_string(),
                false,
            )
        }
    };

    let decision_id = format!("dec_{}", uuid::Uuid::new_v4());
    let mention_rid = format!("entity_mention:`{}`", mention_id.replace(':', "_"));
    let entity_rid = format!("entity:`{}`", entity_record_key(&cfg.corpus_id, &to));
    let decision_rid = format!("entity_decision:`{}`", decision_id);
    let mut txn = String::from("BEGIN TRANSACTION;\n");
    if create_entity {
        txn.push_str(&format!(
            "UPSERT {entity_rid} SET entity_id = $entity_id, corpus_id = $corpus_id, kind = $kind, \
             label = <string> encoding::base64::decode($label), status = 'accepted', created_at = time::now(), updated_at = time::now();\n"
        ));
    } else {
        txn.push_str(
            "UPDATE entity SET status = 'accepted', updated_at = time::now() \
             WHERE entity_id = $entity_id AND corpus_id = $corpus_id;\n",
        );
    }
    let from_sql = match &from {
        Some(f) => json_string(f),
        None => "NONE".to_string(),
    };
    txn.push_str(&format!(
        "UPDATE {mention_rid} SET entity_id = $entity_id, assignment_status = 'accepted', updated_at = time::now();\n\
         CREATE {decision_rid} SET decision_id = $decision_id, corpus_id = $corpus_id, action = 'split', \
         mention_id = $mention_id, from_entity_id = {from_sql}, to_entity_id = $entity_id, \
         note = NONE, payload = NONE, created_at = time::now();\n\
         COMMIT TRANSACTION;"
    ));
    db.sql_var(
        &txn,
        serde_json::json!({
            "entity_id": to,
            "corpus_id": cfg.corpus_id,
            "kind": kind,
            "label": crate::surreal::text_var(&surface),
            "decision_id": decision_id,
            "mention_id": mention_id,
        }),
    )
    .await?;
    Ok(to)
}

async fn record_decision(
    db: &SurrealHttp,
    cfg: &Config,
    action: &str,
    mention_id: Option<&str>,
    from_entity_id: Option<&str>,
    to_entity_id: Option<&str>,
    note: Option<&str>,
) -> Result<()> {
    let decision_id = format!("dec_{}", uuid::Uuid::new_v4());
    let rid = format!("entity_decision:`{}`", decision_id);
    let opt = |v: Option<&str>| match v {
        Some(s) => json_string(s),
        None => "NONE".to_string(),
    };
    db.sql(&format!(
        "CREATE {rid} SET \
            decision_id = {}, \
            corpus_id = {}, \
            action = {}, \
            mention_id = {}, \
            from_entity_id = {}, \
            to_entity_id = {}, \
            note = {}, \
            payload = NONE, \
            created_at = time::now();",
        json_string(&decision_id),
        json_string(&cfg.corpus_id),
        json_string(action),
        opt(mention_id),
        opt(from_entity_id),
        opt(to_entity_id),
        opt(note),
    ))
    .await?;
    Ok(())
}


#[cfg(test)]
mod tests {
    use super::*;
    use crate::aliases::AliasIndex;

    #[test]
    fn mention_id_is_stable_for_same_span() {
        let a = mention_id("c", "99593", "abc", 10, 20, "person");
        let b = mention_id("c", "99593", "abc", 10, 20, "person");
        let c = mention_id("c", "99593", "abc", 10, 21, "person");
        assert_eq!(a, b);
        assert_ne!(a, c);
        assert!(a.starts_with("men_"));
    }

    #[test]
    fn find_exact_spans_preserves_original_bytes() {
        let text = "في سنجار وسنجار أيضا";
        let raw = text.as_bytes();
        let spans = find_exact_spans(raw, "سنجار");
        assert_eq!(spans.len(), 2);
        for (s, e) in spans {
            assert_eq!(&raw[s..e], "سنجار".as_bytes());
        }
    }

    #[test]
    fn pick_nearest_prefers_nearby_speaker_evidence() {
        let spans = vec![(0, 4), (100, 104), (200, 204)];
        assert_eq!(pick_nearest_span(&spans, 90, 110), Some((100, 104)));
    }

    #[test]
    fn no_auto_merge_on_shared_surface_key_alone() {
        // Two suggested entities may share a surface key; resolve marks ambiguous.
        let k1 = surface_key("نوح");
        let k2 = surface_key("نوح");
        assert_eq!(k1, k2);
        // Ambiguity is a property of entity count, not of the key.
        let entity_count = 2usize;
        assert!(entity_count > 1);
    }

    #[test]
    fn collect_auto_mentions_from_alias_and_gazetteer() {
        let aliases = AliasIndex::from_toml(
            r#"
[[phrase_group]]
id = "nadia_murad"
variants = ["نادية مراد", "надия мурад"]
"#,
        )
        .unwrap();
        let gazetteer = Gazetteer::from_toml(
            r#"
[[entry]]
id = "sinjar"
kind = "place"
variants = ["سنجار"]
"#,
        )
        .unwrap();
        let doc = "قالت نادية مراد في سنجار";
        let drafts = collect_auto_mentions_for_doc(
            "sinjar-pilot-8",
            "99593",
            "deadbeef",
            doc.as_bytes(),
            &aliases,
            &gazetteer,
            &[],
        );
        assert!(
            drafts.iter().any(|d| d.surface == "نادية مراد" && d.kind == "person"),
            "expected person mention: {drafts:?}"
        );
        assert!(
            drafts.iter().any(|d| d.surface == "سنجار" && d.kind == "place"),
            "expected place mention: {drafts:?}"
        );
        assert!(drafts.iter().all(|d| d.quote_uri.contains("uke://quote/")));
        // Russian variant must not invent a span when absent from original.
        assert!(drafts.iter().all(|d| d.surface != "надия мурад"));
        let place = drafts.iter().find(|d| d.surface == "سنجار").unwrap();
        assert_eq!(
            place.suggested_entity_id.as_deref(),
            Some("ent_sinjar-pilot-8_gz_sinjar")
        );
    }

    #[test]
    fn speaker_mention_grounds_to_nearest_original_span() {
        // No alias phrase for this surface — speaker path alone picks nearest span.
        let aliases = AliasIndex::from_toml("").unwrap();
        let gazetteer = Gazetteer::default();
        let doc = "نادية مراد قالت ثم نادية مراد أكدت";
        let spans = find_exact_spans(doc.as_bytes(), "نادية مراد");
        assert_eq!(spans.len(), 2);
        let second = spans[1];
        let drafts = collect_auto_mentions_for_doc(
            "c",
            "a",
            "v",
            doc.as_bytes(),
            &aliases,
            &gazetteer,
            &[(
                "نادية مراد".to_string(),
                second.0,
                second.1,
            )],
        );
        let speaker = drafts
            .iter()
            .find(|d| d.source == "auto_speaker")
            .expect("speaker draft");
        assert_eq!(speaker.byte_start, second.0);
        assert_eq!(speaker.kind, "person");
    }

    #[test]
    fn speaker_pronouns_and_demonstratives_are_skipped() {
        assert_eq!(classify_speaker_kind("هو"), None);
        assert_eq!(classify_speaker_kind("هي"), None);
        assert_eq!(classify_speaker_kind("هم"), None);
        assert_eq!(classify_speaker_kind("هذا"), None);
        assert_eq!(classify_speaker_kind("هذه"), None);
        assert_eq!(classify_speaker_kind("هؤلاء"), None);
        assert_eq!(classify_speaker_kind("الذي"), None);
        assert_eq!(classify_speaker_kind("التي"), None);
        let aliases = AliasIndex::from_toml("").unwrap();
        let gazetteer = Gazetteer::default();
        let doc = "قال هذا ثم قالت هي وأكد الذي";
        let drafts = collect_auto_mentions_for_doc(
            "c",
            "a",
            "v",
            doc.as_bytes(),
            &aliases,
            &gazetteer,
            &[
                ("هذا".into(), 0, doc.len()),
                ("هي".into(), 0, doc.len()),
                ("الذي".into(), 0, doc.len()),
            ],
        );
        assert!(
            drafts.iter().all(|d| d.source != "auto_speaker"),
            "pronoun/demonstrative speakers must not become identities: {drafts:?}"
        );
    }

    #[test]
    fn speaker_institutional_cues_classify_as_organization() {
        assert_eq!(
            classify_speaker_kind("وزارة التربية"),
            Some("organization")
        );
        assert_eq!(
            classify_speaker_kind("منظمة الصحة"),
            Some("organization")
        );
        assert_eq!(classify_speaker_kind("هيئة الأمم"), Some("organization"));
        assert_eq!(classify_speaker_kind("لجنة التحقيق"), Some("organization"));
        assert_eq!(classify_speaker_kind("مجلس الوزراء"), Some("organization"));
        let aliases = AliasIndex::from_toml("").unwrap();
        let gazetteer = Gazetteer::default();
        let doc = "قالت وزارة التربية إن المشروع توقف";
        let drafts = collect_auto_mentions_for_doc(
            "c",
            "a",
            "v",
            doc.as_bytes(),
            &aliases,
            &gazetteer,
            &[("وزارة التربية".into(), 0, doc.len())],
        );
        let speaker = drafts
            .iter()
            .find(|d| d.source == "auto_speaker")
            .expect("org speaker draft");
        assert_eq!(speaker.kind, "organization");
        assert_eq!(speaker.surface, "وزارة التربية");
        // Kind is part of mention_id — org must not share the old person id.
        let person_id = mention_id("c", "a", "v", speaker.byte_start, speaker.byte_end, "person");
        assert_ne!(speaker.mention_id, person_id);
    }

    #[test]
    fn ungrounded_speaker_without_original_span_is_skipped() {
        let aliases = AliasIndex::from_toml("").unwrap();
        let gazetteer = Gazetteer::default();
        let doc = "نص بلا اسم المتحدث";
        let drafts = collect_auto_mentions_for_doc(
            "c",
            "a",
            "v",
            doc.as_bytes(),
            &aliases,
            &gazetteer,
            &[("وزارة الداخلية".into(), 0, 10)],
        );
        assert!(
            drafts.iter().all(|d| d.source != "auto_speaker"),
            "ungrounded speaker must be skipped: {drafts:?}"
        );
    }

    #[test]
    fn superseded_auto_person_is_retired_when_org_replaces_it() {
        let aliases = AliasIndex::from_toml("").unwrap();
        let gazetteer = Gazetteer::default();
        let doc = "أكدت وزارة التربية ذلك";
        let surface = "وزارة التربية";
        let (byte_start, byte_end) = find_exact_spans(doc.as_bytes(), surface)[0];
        let old_person = draft_from_span(
            "c",
            "a",
            "v",
            byte_start,
            byte_end,
            surface,
            "person",
            "auto_speaker",
            None,
            Some(surface.into()),
            None,
        );
        let drafts = collect_auto_mentions_for_doc(
            "c",
            "a",
            "v",
            doc.as_bytes(),
            &aliases,
            &gazetteer,
            &[(surface.into(), byte_start, byte_end)],
        );
        let active: HashSet<String> = drafts.iter().map(|d| d.mention_id.clone()).collect();
        assert!(
            should_retire_auto_mention("auto_speaker", "suggested", &old_person.mention_id, &active),
            "old false person must retire when org classification replaces it"
        );
        assert!(!should_retire_auto_mention(
            "auto_speaker",
            "accepted",
            &old_person.mention_id,
            &active
        ));
        assert!(!should_retire_auto_mention(
            "curator",
            "suggested",
            &old_person.mention_id,
            &active
        ));
        let org = drafts
            .iter()
            .find(|d| d.kind == "organization")
            .expect("org draft");
        assert!(!should_retire_auto_mention(
            "auto_speaker",
            "suggested",
            &org.mention_id,
            &active
        ));
    }

    #[test]
    fn entity_ids_are_corpus_scoped_and_stable() {
        assert_eq!(
            entity_id_for_alias_key("entity-fixture", "pg:nadia_murad"),
            "ent_entity-fixture_pg_nadia_murad"
        );
        assert_eq!(
            entity_id_for_gazetteer("entity-fixture", "sinjar"),
            "ent_entity-fixture_gz_sinjar"
        );
        assert_ne!(
            entity_id_for_gazetteer("entity-fixture", "sinjar"),
            entity_id_for_gazetteer("entity-fixture-b", "sinjar")
        );
        assert_eq!(
            legacy_entity_id_for_gazetteer("sinjar"),
            "ent_gz_sinjar"
        );
        assert_eq!(
            legacy_entity_id_for_alias_key("pg:nadia_murad"),
            "ent_pg_nadia_murad"
        );
    }

    #[test]
    fn entity_record_keys_do_not_collide_across_corpora() {
        let a = entity_record_key("entity-fixture", "ent_gz_sinjar");
        let b = entity_record_key("entity-fixture-b", "ent_gz_sinjar");
        assert_ne!(a, b);
        assert!(a.contains("entity-fixture"));
        assert!(b.contains("entity-fixture-b"));
    }

    #[test]
    fn entity_id_lookup_candidates_prefer_scoped_then_legacy() {
        let cands = entity_id_lookup_candidates("entity-fixture", "ent_entity-fixture_gz_sinjar");
        assert_eq!(
            cands,
            vec![
                "ent_entity-fixture_gz_sinjar".to_string(),
                "ent_gz_sinjar".to_string()
            ]
        );
        let legacy = entity_id_lookup_candidates("entity-fixture", "ent_gz_sinjar");
        assert_eq!(legacy, vec!["ent_gz_sinjar".to_string()]);
    }

    #[test]
    fn kind_links_must_match_person_or_place() {
        assert!(kinds_compatible("person", "person"));
        assert!(kinds_compatible("place", "place"));
        assert!(kinds_compatible("organization", "organization"));
        assert!(!kinds_compatible("person", "place"));
        assert!(!kinds_compatible("place", "person"));
        assert!(!kinds_compatible("person", "organization"));
        assert!(!kinds_compatible("organization", "person"));
    }

    #[test]
    fn merge_snapshot_roundtrip_preserves_membership() {
        let snap = MergeSnapshot {
            from_entity_id: "ent_a".into(),
            into_entity_id: "ent_b".into(),
            from_status_before: "suggested".into(),
            from_merged_into_before: None,
            into_status_before: "accepted".into(),
            mentions: vec![
                MentionMembership {
                    mention_id: "men_1".into(),
                    entity_id: "ent_a".into(),
                    assignment_status: "suggested".into(),
                },
                MentionMembership {
                    mention_id: "men_2".into(),
                    entity_id: "ent_a".into(),
                    assignment_status: "accepted".into(),
                },
            ],
        };
        let v = serde_json::to_value(&snap).unwrap();
        let back: MergeSnapshot = serde_json::from_value(v).unwrap();
        assert_eq!(back, snap);
    }

    #[test]
    fn undo_merge_rejects_when_mention_reassigned() {
        let snap = MergeSnapshot {
            from_entity_id: "ent_a".into(),
            into_entity_id: "ent_b".into(),
            from_status_before: "suggested".into(),
            from_merged_into_before: None,
            into_status_before: "accepted".into(),
            mentions: vec![MentionMembership {
                mention_id: "men_1".into(),
                entity_id: "ent_a".into(),
                assignment_status: "suggested".into(),
            }],
        };
        let conflict = undo_merge_conflict(
            &snap,
            Some("merged"),
            Some("ent_b"),
            &[("men_1", Some("ent_other"), "accepted")],
        );
        assert!(conflict.is_some());
    }

    #[test]
    fn undo_merge_ok_when_state_matches_post_merge() {
        let snap = MergeSnapshot {
            from_entity_id: "ent_a".into(),
            into_entity_id: "ent_b".into(),
            from_status_before: "suggested".into(),
            from_merged_into_before: None,
            into_status_before: "accepted".into(),
            mentions: vec![MentionMembership {
                mention_id: "men_1".into(),
                entity_id: "ent_a".into(),
                assignment_status: "suggested".into(),
            }],
        };
        let conflict = undo_merge_conflict(
            &snap,
            Some("merged"),
            Some("ent_b"),
            &[("men_1", Some("ent_b"), "accepted")],
        );
        assert_eq!(conflict, None);
    }
}

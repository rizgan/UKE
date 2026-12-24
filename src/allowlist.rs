//! Explicit pilot corpus allowlist — numeric basenames only.

pub const GOLD_STANDARD_BASENAME: &str = "Эталон-Синджар.md";

/// Sorted numeric archive IDs (basename without `.md`).
pub const ARCHIVE_IDS: &[&str] = &[
    "100369", "103204", "112548", "120396", "132742", "134012", "62253", "99593",
];

pub fn is_allowed_archive_id(archive_id: &str) -> bool {
    ARCHIVE_IDS.binary_search(&archive_id).is_ok()
}

#[cfg(test)]
pub fn allowed_md_filename(archive_id: &str) -> String {
    format!("{archive_id}.md")
}

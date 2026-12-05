//! Explicit numeric archive-ID manifests for scalable MD-only import/extract (stage 7).
//!
//! Default corpus selection remains the eight allowlisted IDs; a manifest is opt-in.

use anyhow::{bail, Context, Result};
use std::collections::HashSet;
use std::path::Path;

/// Reject path separators, controls, empty, and non-digit archive IDs.
pub fn validate_archive_id(id: &str) -> Result<()> {
    if id.is_empty() {
        bail!("archive id must not be empty");
    }
    if id.chars().any(|c| c.is_control()) {
        bail!("archive id must not contain control characters: {id:?}");
    }
    if id.contains('/') || id.contains('\\') || id.contains("..") {
        bail!("archive id must not contain path separators or '..': {id:?}");
    }
    if !id.chars().all(|c| c.is_ascii_digit()) {
        bail!("archive id must be all-ASCII digits (unsupported id): {id:?}");
    }
    Ok(())
}

/// Parse a manifest: one archive id per line; `#` starts a comment; blanks ignored.
/// Deduplicates while preserving first-seen order.
pub fn parse_manifest_text(text: &str) -> Result<Vec<String>> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for (lineno, raw_line) in text.lines().enumerate() {
        let line_no = lineno + 1;
        let without_comment = raw_line
            .split('#')
            .next()
            .unwrap_or("")
            .trim();
        if without_comment.is_empty() {
            continue;
        }
        // Reject whitespace-separated multi-token lines (ambiguous / unsafe).
        if without_comment.split_whitespace().count() != 1 {
            bail!("manifest line {line_no}: expected a single archive id, got {without_comment:?}");
        }
        let id = without_comment.to_string();
        validate_archive_id(&id).with_context(|| format!("manifest line {line_no}"))?;
        if seen.insert(id.clone()) {
            out.push(id);
        }
    }
    if out.is_empty() {
        bail!("manifest contains no archive ids");
    }
    Ok(out)
}

pub fn load_manifest(path: &Path) -> Result<Vec<String>> {
    let text = std::fs::read_to_string(path)
        .with_context(|| format!("read manifest {}", path.display()))?;
    parse_manifest_text(&text).with_context(|| format!("parse manifest {}", path.display()))
}

pub fn md_filename(archive_id: &str) -> String {
    format!("{archive_id}.md")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn accepts_numeric_ids_dedup_preserves_order() {
        let ids = parse_manifest_text(
            "# pilot extension\n99593\n100369\n99593\n  62253  # trailing comment\n",
        )
        .unwrap();
        assert_eq!(ids, vec!["99593", "100369", "62253"]);
    }

    #[test]
    fn rejects_path_separator_ids() {
        for sample in ["../99593\n", "foo/bar\n", "99593\\evil\n"] {
            let err = format!("{:#}", parse_manifest_text(sample).unwrap_err());
            assert!(
                err.contains("path") || err.contains("digit") || err.contains("unsupported"),
                "{err}"
            );
        }
    }

    #[test]
    fn rejects_control_and_non_digit() {
        assert!(validate_archive_id("99\u{0001}593").is_err());
        assert!(validate_archive_id("Эталон").is_err());
        assert!(validate_archive_id("99593.md").is_err());
        assert!(validate_archive_id("").is_err());
    }

    #[test]
    fn empty_manifest_errors() {
        assert!(parse_manifest_text("# only comments\n\n").is_err());
    }

    #[test]
    fn load_manifest_roundtrip_tmpfile() {
        let dir = std::env::temp_dir().join(format!("uke-manifest-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("ids.txt");
        {
            let mut f = std::fs::File::create(&path).unwrap();
            writeln!(f, "112548").unwrap();
            writeln!(f, "134012").unwrap();
        }
        let ids = load_manifest(&path).unwrap();
        assert_eq!(ids, vec!["112548", "134012"]);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

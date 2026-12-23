use crate::paragraph::{floor_utf8_boundary, ceil_utf8_boundary, slice_utf8};
use anyhow::{Context, Result, bail};
use std::fmt;

/// Normalize whitespace and keep at most 12 words and 120 characters for display.
pub(crate) fn quote_context(text: &str) -> String {
    let flat = text
        .split_whitespace()
        .take(12)
        .collect::<Vec<_>>()
        .join(" ");
    if flat.chars().count() > 120 {
        flat.chars().take(120).collect()
    } else {
        flat
    }
}

/// Version-qualified durable quote URI.
/// `uke://quote/{corpus_id}/{archive_id}/{version_sha256}/{byte_start}/{byte_end}`
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QuoteUri {
    pub corpus_id: String,
    pub archive_id: String,
    pub version_sha256: String,
    pub byte_start: usize,
    pub byte_end: usize,
}

impl QuoteUri {
    pub const PREFIX: &'static str = "uke://quote/";

    pub fn parse(raw: &str) -> Result<Self> {
        let rest = raw
            .strip_prefix(Self::PREFIX)
            .context("URI must start with uke://quote/")?;
        let parts: Vec<&str> = rest.split('/').collect();
        if parts.len() != 5 {
            bail!("expected 5 path segments after uke://quote/");
        }
        let byte_start: usize = parts[3].parse().context("byte_start")?;
        let byte_end: usize = parts[4].parse().context("byte_end")?;
        if byte_end <= byte_start {
            bail!("byte_end must be greater than byte_start");
        }
        Ok(Self {
            corpus_id: parts[0].to_string(),
            archive_id: parts[1].to_string(),
            version_sha256: parts[2].to_string(),
            byte_start,
            byte_end,
        })
    }

    pub fn parse_in_corpus(raw: &str, corpus: &str) -> Result<Self> {
        let uri = Self::parse(raw)?;
        if uri.corpus_id != corpus {
            bail!("quote is outside the configured corpus");
        }
        Ok(uri)
    }

    pub fn to_string(&self) -> String {
        format!(
            "{}{}/{}/{}/{}/{}",
            Self::PREFIX,
            url_encode_segment(&self.corpus_id),
            url_encode_segment(&self.archive_id),
            self.version_sha256,
            self.byte_start,
            self.byte_end
        )
    }

    pub fn validate_against_version(
        &self,
        version_len: usize,
        version_sha256: &str,
    ) -> Result<()> {
        if self.version_sha256 != version_sha256 {
            bail!("URI version does not match document version");
        }
        if self.byte_end > version_len {
            bail!("quote byte_end exceeds document length ({version_len})");
        }
        Ok(())
    }

    /// Ensure `context` appears in the file slice expanded by `margin` bytes (UTF-8 safe window).
    pub fn validate_context(
        &self,
        raw: &[u8],
        context: &str,
        margin: usize,
    ) -> Result<()> {
        self.validate_against_version(raw.len(), &self.version_sha256)?;
        let expanded_start = floor_utf8_boundary(raw, self.byte_start.saturating_sub(margin));
        let expanded_end =
            ceil_utf8_boundary(raw, (self.byte_end + margin).min(raw.len()));
        let window = slice_utf8(raw, expanded_start, expanded_end)?;
        if !window.contains(context) {
            bail!("context string not found within quote boundaries (with margin)");
        }
        Ok(())
    }

    pub fn record_key(&self) -> String {
        use sha2::{Digest, Sha256};
        let mut hasher = Sha256::new();
        hasher.update(self.to_string().as_bytes());
        hex::encode(hasher.finalize())
    }
}

impl fmt::Display for QuoteUri {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.to_string())
    }
}

fn url_encode_segment(s: &str) -> String {
    s.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.' {
                c.to_string()
            } else {
                format!("%{:02X}", c as u32)
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hash::sha256_hex;
    use crate::paragraph::{paragraph_spans, validate_utf8_quote_range};
    use std::path::PathBuf;

    #[test]
    fn quote_context_limits_words_and_unicode_characters() {
        assert_eq!(quote_context(" \t\n"), "");
        assert_eq!(quote_context("one\t two\nthree"), "one two three");
        assert_eq!(
            quote_context("1 2 3 4 5 6 7 8 9 10 11 12 13"),
            "1 2 3 4 5 6 7 8 9 10 11 12"
        );
        assert_eq!(quote_context(&"я".repeat(120)), "я".repeat(120));
        assert_eq!(quote_context(&"я".repeat(121)), "я".repeat(120));
    }

    #[test]
    fn roundtrip_parse() {
        let u = QuoteUri {
            corpus_id: "sinjar-pilot-8".into(),
            archive_id: "99593".into(),
            version_sha256: "a".repeat(64),
            byte_start: 10,
            byte_end: 200,
        };
        let s = u.to_string();
        let p = QuoteUri::parse(&s).unwrap();
        assert_eq!(p.archive_id, "99593");
    }

    #[test]
    fn arabic_99593_quote_context_default_margin() {
        let path = PathBuf::from("tmp/99593.md");
        if !path.exists() {
            return;
        }
        let raw = std::fs::read(&path).expect("99593.md");
        let context = "خطة لبناء 100 منزل في سنجار";
        let needle = context.as_bytes();
        let idx = raw
            .windows(needle.len())
            .position(|w| w == needle)
            .expect("Arabic phrase in fixture");
        let byte_start = idx;
        let byte_end = idx + needle.len();
        validate_utf8_quote_range(&raw, byte_start, byte_end).unwrap();
        let ver = sha256_hex(&raw);
        let uri = QuoteUri {
            corpus_id: "sinjar-pilot-8".into(),
            archive_id: "99593".into(),
            version_sha256: ver,
            byte_start,
            byte_end,
        };
        uri.validate_context(&raw, context, 64).unwrap();
        let selection = slice_utf8(&raw, byte_start, byte_end).unwrap();
        assert_eq!(selection, context);
        let spans = paragraph_spans(&raw);
        let para = crate::paragraph::containing_paragraph(&spans, byte_start, byte_end)
            .expect("paragraph");
        let para_text = slice_utf8(&raw, para.byte_start, para.byte_end).unwrap();
        assert!(para_text.contains(context));
        assert_eq!(uri.record_key(), QuoteUri::parse(&uri.to_string()).unwrap().record_key());
    }
}
use anyhow::{bail, Result};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParagraphSpan {
    pub index: u32,
    pub byte_start: usize,
    pub byte_end: usize,
}

/// Split document into paragraph byte spans (inclusive start, exclusive end).
/// Preserves CRLF and all bytes; empty lines separate paragraphs.
pub fn paragraph_spans(bytes: &[u8]) -> Vec<ParagraphSpan> {
    let mut spans = Vec::new();
    let mut para_start: Option<usize> = None;
    let mut i = 0usize;
    let mut at_paragraph_break = true;

    while i < bytes.len() {
        let line_start = i;
        let (line_end_content, line_end_with_eol) = next_line_bounds(bytes, i);
        let line_empty = bytes[line_start..line_end_content]
            .iter()
            .all(|b| b.is_ascii_whitespace());

        if line_empty {
            if let Some(start) = para_start.take() {
                let end = line_start;
                if end > start {
                    spans.push(ParagraphSpan {
                        index: spans.len() as u32,
                        byte_start: start,
                        byte_end: end,
                    });
                }
            }
            at_paragraph_break = true;
            i = line_end_with_eol;
            continue;
        }

        if at_paragraph_break || para_start.is_none() {
            para_start = Some(line_start);
            at_paragraph_break = false;
        }
        i = line_end_with_eol;
    }

    if let Some(start) = para_start {
        let end = bytes.len();
        if end > start {
            spans.push(ParagraphSpan {
                index: spans.len() as u32,
                byte_start: start,
                byte_end: end,
            });
        }
    }

    spans
}

fn next_line_bounds(bytes: &[u8], mut i: usize) -> (usize, usize) {
    let content_start = i;
    while i < bytes.len() && bytes[i] != b'\n' && bytes[i] != b'\r' {
        i += 1;
    }
    let content_end = i;
    if i + 1 < bytes.len() && bytes[i] == b'\r' && bytes[i + 1] == b'\n' {
        i += 2;
    } else if i < bytes.len() && (bytes[i] == b'\n' || bytes[i] == b'\r') {
        i += 1;
    }
    (content_end, i.max(content_start))
}

/// Largest index <= `pos` that is a UTF-8 code-point boundary (0 is always valid).
pub fn floor_utf8_boundary(bytes: &[u8], pos: usize) -> usize {
    let mut p = pos.min(bytes.len());
    while p > 0 && bytes[p] & 0b1100_0000 == 0b1000_0000 {
        p -= 1;
    }
    p
}

/// Smallest index >= `pos` that is a UTF-8 code-point boundary.
pub fn ceil_utf8_boundary(bytes: &[u8], pos: usize) -> usize {
    let mut p = pos.min(bytes.len());
    while p < bytes.len() && bytes[p] & 0b1100_0000 == 0b1000_0000 {
        p += 1;
    }
    p
}

/// Snap start/end to valid UTF-8 boundaries; end remains exclusive.
pub fn snap_utf8_range(bytes: &[u8], start: usize, end: usize) -> (usize, usize) {
    let s = floor_utf8_boundary(bytes, start);
    let e = ceil_utf8_boundary(bytes, end.max(s));
    (s, e.min(bytes.len()))
}

pub fn containing_paragraph<'a>(
    spans: &'a [ParagraphSpan],
    byte_start: usize,
    byte_end: usize,
) -> Option<&'a ParagraphSpan> {
    spans
        .iter()
        .find(|p| p.byte_start <= byte_start && byte_end <= p.byte_end)
}

pub fn slice_utf8(bytes: &[u8], start: usize, end: usize) -> Result<String> {
    let (s, e) = snap_utf8_range(bytes, start, end);
    if e <= s {
        bail!("byte range collapses after UTF-8 boundary snap");
    }
    let sub = bytes
        .get(s..e)
        .ok_or_else(|| anyhow::anyhow!("byte range out of bounds"))?;
    Ok(String::from_utf8(sub.to_vec())?)
}

pub fn validate_utf8_quote_range(bytes: &[u8], start: usize, end: usize) -> Result<()> {
    if end > bytes.len() || end <= start {
        bail!("quote byte range out of bounds");
    }
    if floor_utf8_boundary(bytes, start) != start || ceil_utf8_boundary(bytes, end) != end {
        bail!("quote byte_start/byte_end must align with UTF-8 code point boundaries");
    }
    slice_utf8(bytes, start, end)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crlf_paragraphs() {
        let raw = b"# title\r\n\r\nfirst para\r\nline2\r\n\r\nsecond";
        let spans = paragraph_spans(raw);
        assert_eq!(spans.len(), 3);
        assert!(spans[1].byte_end > spans[1].byte_start);
        let t1 = slice_utf8(raw, spans[1].byte_start, spans[1].byte_end).unwrap();
        assert!(t1.contains("first para"));
    }

    #[test]
    fn utf8_margin_snap_arabic() {
        let phrase = "خطة لبناء 100 منزل في سنجار";
        let mut raw = b"prefix ".to_vec();
        let phrase_bytes = phrase.as_bytes();
        let start = raw.len();
        raw.extend_from_slice(phrase_bytes);
        let end = raw.len();
        raw.extend_from_slice(b" suffix");
        let (ws, we) = snap_utf8_range(&raw, start + 1, end - 1);
        let window = slice_utf8(&raw, ws, we).unwrap();
        assert!(window.contains('خ'));
    }
}

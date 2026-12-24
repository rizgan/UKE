//! Extract scorable plain text from markdown paragraph bytes (ignores image/link URLs).
//! Structural lines (headings, captions, attribution leads) contribute weaker BM25 mass.

/// Build scorable text from a raw UTF-8 paragraph slice.
/// Hard markdown line breaks (`  ` before EOL) become a single space for scoring.
pub fn paragraph_scorable_text(paragraph_bytes: &[u8]) -> String {
    let s = match std::str::from_utf8(paragraph_bytes) {
        Ok(t) => t,
        Err(_) => return String::new(),
    };
    let mut out = String::with_capacity(s.len());
    let chars: Vec<char> = s.chars().collect();
    let mut i = 0usize;
    while i < chars.len() {
        // Markdown image ![alt](url)
        if i + 1 < chars.len() && chars[i] == '!' && chars[i + 1] == '[' {
            if let Some(end) = skip_markdown_link(&chars, i + 1) {
                i = end;
                continue;
            }
        }
        // Markdown link [text](url) — keep visible text
        if chars[i] == '[' {
            if let Some((text, end)) = parse_markdown_link_text(&chars, i) {
                emit_with_hard_breaks(&mut out, &text);
                i = end;
                continue;
            }
        }
        // Raw <img ...> or ![](...)
        if chars[i] == '<' {
            if let Some(end) = skip_html_tag(&chars, i) {
                i = end;
                continue;
            }
        }
        // Bare http(s) URL
        if starts_http(&chars, i) {
            if let Some(end) = skip_url(&chars, i) {
                i = end;
                continue;
            }
        }

        if is_hard_break_at(&chars, i) {
            out.push(' ');
            i = skip_eol(&chars, i);
            continue;
        }

        out.push(chars[i]);
        i += 1;
    }
    out
}

fn emit_with_hard_breaks(out: &mut String, text: &str) {
    let chars: Vec<char> = text.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        if is_hard_break_at(&chars, i) {
            out.push(' ');
            i = skip_eol(&chars, i);
        } else {
            out.push(chars[i]);
            i += 1;
        }
    }
}

fn is_hard_break_at(chars: &[char], i: usize) -> bool {
    if i + 2 >= chars.len() {
        return false;
    }
    if chars[i] != ' ' || chars[i + 1] != ' ' {
        return false;
    }
    matches!(chars.get(i + 2), Some('\n' | '\r'))
}

fn skip_eol(chars: &[char], i: usize) -> usize {
    let mut p = i;
    while p < chars.len() && chars[p] == ' ' {
        p += 1;
    }
    if p < chars.len() && chars[p] == '\r' {
        p += 1;
    }
    if p < chars.len() && chars[p] == '\n' {
        p += 1;
    }
    p
}

fn skip_markdown_link(chars: &[char], start_bracket: usize) -> Option<usize> {
    let (text, after_text) = parse_bracket_content(chars, start_bracket)?;
    let _ = text;
    if chars.get(after_text) != Some(&'(') {
        return None;
    }
    parse_paren_url(chars, after_text + 1)
}

fn parse_markdown_link_text(chars: &[char], start: usize) -> Option<(String, usize)> {
    let (text, after_text) = parse_bracket_content(chars, start)?;
    if chars.get(after_text) != Some(&'(') {
        return None;
    }
    let url_end = parse_paren_url(chars, after_text + 1)?;
    Some((text, url_end))
}

fn parse_bracket_content(chars: &[char], start: usize) -> Option<(String, usize)> {
    if chars.get(start) != Some(&'[') {
        return None;
    }
    let mut depth = 0usize;
    let mut text = String::new();
    let mut i = start;
    while i < chars.len() {
        match chars[i] {
            '[' => {
                if depth == 0 {
                    i += 1;
                    depth = 1;
                    continue;
                }
                text.push('[');
            }
            ']' => {
                if depth == 1 {
                    return Some((text, i + 1));
                }
                text.push(']');
            }
            c => text.push(c),
        }
        i += 1;
    }
    None
}

fn parse_paren_url(chars: &[char], start: usize) -> Option<usize> {
    if chars.get(start.saturating_sub(1)) == Some(&'(') || chars.get(start) == Some(&'(') {
        let open = if chars.get(start) == Some(&'(') {
            start + 1
        } else {
            start
        };
        let mut i = open;
        while i < chars.len() {
            if chars[i] == ')' {
                return Some(i + 1);
            }
            i += 1;
        }
    }
    None
}

fn skip_html_tag(chars: &[char], start: usize) -> Option<usize> {
    if chars.get(start) != Some(&'<') {
        return None;
    }
    let mut i = start + 1;
    while i < chars.len() {
        if chars[i] == '>' {
            return Some(i + 1);
        }
        i += 1;
    }
    None
}

fn starts_http(chars: &[char], i: usize) -> bool {
    let tail: String = chars[i..].iter().take(8).collect();
    tail.starts_with("http://") || tail.starts_with("https:/")
}

fn skip_url(chars: &[char], start: usize) -> Option<usize> {
    if !starts_http(chars, start) {
        return None;
    }
    let mut i = start;
    while i < chars.len() && !chars[i].is_whitespace() && chars[i] != ')' && chars[i] != ']' {
        i += 1;
    }
    Some(i)
}

/// Paragraph role for down-weighting non-body matches in ranking.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ParagraphRole {
    Body,
    Heading,
    Caption,
    AttributionLead,
    MetadataOnly,
}

pub fn classify_paragraph_role(paragraph_bytes: &[u8]) -> ParagraphRole {
    let s = match std::str::from_utf8(paragraph_bytes) {
        Ok(t) => t.trim(),
        Err(_) => return ParagraphRole::MetadataOnly,
    };
    if s.is_empty() {
        return ParagraphRole::MetadataOnly;
    }
    if s.starts_with('#') {
        return ParagraphRole::Heading;
    }
    let scorable = paragraph_scorable_text(paragraph_bytes);
    let flat: String = scorable
        .lines()
        .map(|l| l.trim())
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    let word_count = flat.split_whitespace().count();
    if word_count == 0 {
        return ParagraphRole::MetadataOnly;
    }
    let chars = flat.chars().count();
    if word_count <= 6 && chars < 80 && looks_like_caption(&flat) {
        return ParagraphRole::Caption;
    }
    if looks_like_attribution_lead(&flat) {
        return ParagraphRole::AttributionLead;
    }
    if word_count <= 3 && chars < 40 && !flat.chars().any(|c| c.is_ascii_digit()) {
        return ParagraphRole::MetadataOnly;
    }
    ParagraphRole::Body
}

fn looks_like_caption(s: &str) -> bool {
    let lower: String = s.chars().flat_map(char::to_lowercase).collect();
    lower.contains("مصدر")
        || lower.contains("صورة")
        || lower.contains("photo")
        || lower.contains("image")
        || s.contains("![")
}

fn looks_like_attribution_lead(s: &str) -> bool {
    let t = s.trim();
    let words: Vec<&str> = t.split_whitespace().collect();
    if words.len() > 18 {
        return false;
    }
    let patterns = [
        "قال",
        "أضاف",
        "وأوضح",
        "وفي تصريح",
        "وفي مقابلة",
        "حسب",
        "وفقا",
        "according to",
        "said in an interview",
    ];
    patterns.iter().any(|p| t.contains(p))
        && !t.contains('"')
        && !t.contains('«')
        && words.len() < 14
}

/// Multiplier applied to each token's term weight when indexing a paragraph.
pub fn role_term_weight(role: ParagraphRole) -> f64 {
    match role {
        ParagraphRole::Body => 1.0,
        ParagraphRole::Heading => 0.35,
        ParagraphRole::Caption => 0.4,
        ParagraphRole::AttributionLead => 0.55,
        ParagraphRole::MetadataOnly => 0.2,
    }
}

pub fn paragraph_has_substantive_body(paragraph_bytes: &[u8]) -> bool {
    classify_paragraph_role(paragraph_bytes) == ParagraphRole::Body
        && paragraph_scorable_text(paragraph_bytes)
            .split_whitespace()
            .count()
            >= 8
}

/// Snippet for humans: collapse hard breaks to spaces, trim long lines.
pub fn display_snippet(paragraph_bytes: &[u8], max_chars: usize) -> String {
    let scorable = paragraph_scorable_text(paragraph_bytes);
    let flat: String = scorable
        .lines()
        .map(|l| l.trim())
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    if flat.chars().count() <= max_chars {
        flat
    } else {
        flat.chars().take(max_chars).collect::<String>() + "…"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_image_keeps_body() {
        let raw = b"hello ![alt](https://example.com/x.jpg) world";
        let s = paragraph_scorable_text(raw);
        assert!(!s.contains("http"));
        assert!(s.contains("hello"));
        assert!(s.contains("world"));
    }

    #[test]
    fn link_keeps_anchor_text() {
        let raw = b"[visible](https://x.test/foo)";
        let s = paragraph_scorable_text(raw);
        assert_eq!(s.trim(), "visible");
    }

    #[test]
    fn hard_break_becomes_space() {
        let raw = "line one  \nline two".as_bytes();
        let s = paragraph_scorable_text(raw);
        assert!(s.contains("line one line two") || s.contains("line one  line two") == false);
        assert!(!s.contains("line one  \n"));
    }

    #[test]
    fn heading_role_invented() {
        let raw = b"## Invented locale name only";
        assert_eq!(classify_paragraph_role(raw), ParagraphRole::Heading);
        assert!(role_term_weight(ParagraphRole::Heading) < role_term_weight(ParagraphRole::Body));
    }

    #[test]
    fn body_outranks_heading_weight_invented() {
        let body = b"This invented paragraph has enough running text about the topic to count as body content for scoring.";
        assert_eq!(classify_paragraph_role(body), ParagraphRole::Body);
    }

    #[test]
    fn attribution_lead_invented() {
        let raw = "وفي تصريح قال المسؤول invent".as_bytes();
        assert_eq!(classify_paragraph_role(raw), ParagraphRole::AttributionLead);
    }
}

//! Conservative fuzzy and morphological matching for alias-sized tokens (Cyrillic, Arabic clitics).
//! Used only against known alias forms — no open-vocabulary fuzzy search.

use crate::normalize::{is_arabic_letter_char, normalize_token};

/// Maximum Levenshtein distance allowed for a pair of equal-length class tokens.
pub fn max_edit_distance(len: usize) -> u32 {
    match len {
        0..=3 => 0,
        4..=6 => 1,
        7..=10 => 1,
        _ => 2,
    }
}

pub fn is_cyrillic_token(s: &str) -> bool {
    s.chars().any(|c| ('\u{0400}'..='\u{04FF}').contains(&c))
}

fn levenshtein_bounded(a: &str, b: &str, max: u32) -> Option<u32> {
    if a == b {
        return Some(0);
    }
    let a_len = a.chars().count();
    let b_len = b.chars().count();
    if a_len == 0 || b_len == 0 {
        let d = a_len.max(b_len) as u32;
        return if d <= max { Some(d) } else { None };
    }
    if (a_len as i32 - b_len as i32).unsigned_abs() > max {
        return None;
    }

    let a_chars: Vec<char> = a.chars().collect();
    let b_chars: Vec<char> = b.chars().collect();
    let mut prev: Vec<u32> = (0..=b_len as u32).collect();
    let mut cur = vec![0u32; b_len + 1];

    for (i, &ac) in a_chars.iter().enumerate() {
        cur[0] = (i as u32) + 1;
        let mut row_min = cur[0];
        for (j, &bc) in b_chars.iter().enumerate() {
            let cost = if ac == bc { 0 } else { 1 };
            cur[j + 1] = (prev[j + 1] + 1)
                .min(cur[j] + 1)
                .min(prev[j] + cost);
            row_min = row_min.min(cur[j + 1]);
        }
        if row_min > max {
            return None;
        }
        std::mem::swap(&mut prev, &mut cur);
    }
    let d = prev[b_len];
    if d <= max { Some(d) } else { None }
}

/// True when two tokens are close enough for transliteration / spelling drift (Cyrillic only).
pub fn cyrillic_spelling_match(candidate: &str, alias_form: &str) -> bool {
    if candidate == alias_form {
        return true;
    }
    if !is_cyrillic_token(candidate) || !is_cyrillic_token(alias_form) {
        return false;
    }
    let c_len = candidate.chars().count();
    let a_len = alias_form.chars().count();
    let min_len = c_len.min(a_len);
    if min_len < 4 {
        return false;
    }
    let max = max_edit_distance(min_len);
    if max == 0 {
        return false;
    }
    levenshtein_bounded(candidate, alias_form, max).is_some()
}

/// Conservative Russian-ish suffix stripping for case inflection (stem length ≥ 4 graphemes).
pub fn cyrillic_morph_variants(token: &str) -> Vec<String> {
    if !is_cyrillic_token(token) {
        return Vec::new();
    }
    let mut out = Vec::new();
    let suffixes: &[&str] = &[
        "ами", "ями", "ого", "его", "ому", "ему", "ией", "ией", "иях", "ьях", "ах", "ях", "ом",
        "ем", "ой", "ей", "ую", "юю", "ые", "ие", "ых", "их", "ам", "ям", "ов", "ев", "ёв", "а",
        "у", "е", "ы", "и", "о", "я", "ю", "ь",
    ];
    for suf in suffixes {
        if let Some(stem) = token.strip_suffix(suf) {
            if stem.chars().count() >= 4 && is_cyrillic_token(stem) {
                let s = stem.to_string();
                if !out.contains(&s) {
                    out.push(s);
                }
            }
        }
    }
    out
}

/// Arabic: detach leading clitics (و ف ب ل ك) and optional ال on the remainder.
pub fn arabic_clitic_strips(token: &str) -> Vec<String> {
    if !token.chars().any(is_arabic_letter_char) {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut push = |s: String| {
        if !s.is_empty() && !out.contains(&s) {
            out.push(s);
        }
    };

    push(token.to_string());

    let clitics = ['و', 'ف', 'ب', 'ل', 'ك'];
    for &cl in &clitics {
        if let Some(rest) = token.strip_prefix(cl) {
            if rest.chars().count() >= 2 {
                push(rest.to_string());
            }
            if let Some(after_al) = rest.strip_prefix("ال") {
                if after_al.chars().count() >= 2 {
                    push(after_al.to_string());
                }
            }
        }
    }

    if let Some(rest) = token.strip_prefix("ال") {
        if rest.chars().count() >= 2 {
            push(rest.to_string());
        }
        for &cl in &['و', 'ف', 'ب', 'ل', 'ك'] {
            if let Some(r2) = rest.strip_prefix(cl) {
                if r2.chars().count() >= 2 {
                    push(r2.to_string());
                }
            }
        }
    }

    let chars: Vec<char> = token.chars().collect();
    if chars.len() >= 4 && chars[0] == 'ب' && chars[1] == 'ا' && chars[2] == 'ل' {
        let rest: String = chars[3..].iter().collect();
        if rest.chars().count() >= 2 {
            push(rest);
        }
    }
    if chars.len() >= 3 && chars[0] == 'و' && chars[1] == 'ا' && chars[2] == 'ل' {
        let rest: String = chars[3..].iter().collect();
        if rest.chars().count() >= 2 {
            push(rest);
        }
    }

    out.sort();
    out.dedup();
    out
}

/// All normalized match keys to try for a single token before alias lookup.
pub fn match_surface_forms(token: &str) -> Vec<String> {
    let n = normalize_token(token);
    if n.is_empty() {
        return Vec::new();
    }
    let mut forms = vec![n.clone()];
    for v in cyrillic_morph_variants(&n) {
        forms.push(normalize_token(&v));
    }
    for v in arabic_clitic_strips(&n) {
        forms.push(normalize_token(&v));
    }
    forms.sort();
    forms.dedup();
    forms
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cyrillic_inflection_stem_invented() {
        let city = normalize_token("Ктулхове");
        let stems = cyrillic_morph_variants(&city);
        let bare = normalize_token("Ктулхов");
        assert!(
            stems.iter().any(|s| s == &bare),
            "stems={stems:?} city={city}"
        );
    }

    #[test]
    fn cyrillic_translit_one_edit_invented() {
        assert!(cyrillic_spelling_match(
            &normalize_token("Зорька"),
            &normalize_token("Зорка")
        ));
        assert!(!cyrillic_spelling_match(
            &normalize_token("оз"),
            &normalize_token("на")
        ));
    }

    #[test]
    fn arabic_wa_al_strip_invented() {
        let forms = match_surface_forms("ونزلة");
        let core = normalize_token("نزلة");
        assert!(forms.iter().any(|f| f == &core), "{forms:?}");
    }

    #[test]
    fn arabic_bil_prefix_invented() {
        let forms = match_surface_forms("بالحديقة");
        let core = normalize_token("حديقة");
        assert!(forms.iter().any(|f| f == &core), "{forms:?}");
    }

    #[test]
    fn bounded_distance_rejects_long_gap() {
        assert!(levenshtein_bounded("abcdefgh", "xyzuvwgh", 2).is_none());
    }
}
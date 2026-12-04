/// Token normalization for lexical search (Arabic, Cyrillic/Latin, numerals).

const ARABIC_INDIC: [char; 10] = ['٠', '١', '٢', '٣', '٤', '٥', '٦', '٧', '٨', '٩'];
const EXTENDED_ARABIC_INDIC: [char; 10] = ['۰', '۱', '۲', '۳', '۴', '۵', '۶', '۷', '۸', '۹'];

pub fn normalize_numerals_in_token(token: &str) -> String {
    token
        .chars()
        .map(|c| {
            if let Some(i) = ARABIC_INDIC.iter().position(|&d| d == c) {
                char::from_digit(i as u32, 10).unwrap()
            } else if let Some(i) = EXTENDED_ARABIC_INDIC.iter().position(|&d| d == c) {
                char::from_digit(i as u32, 10).unwrap()
            } else {
                c
            }
        })
        .collect()
}

pub fn normalize_arabic_letters(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if is_arabic_tashkeel(c) {
            continue;
        }
        if c == '\u{0640}' {
            continue; // tatweel
        }
        let mapped = match c {
            '\u{0622}' | '\u{0623}' | '\u{0625}' | '\u{0671}' => '\u{0627}', // آأإٱ -> ا
            '\u{0629}' => '\u{0647}', // ة -> ه (search folding)
            '\u{0649}' => '\u{064A}', // ى -> ي
            '\u{06CC}' => '\u{064A}', // ی Farsi yeh
            '\u{06A9}' => '\u{0643}', // ک -> ك
            _ => c,
        };
        out.push(mapped);
    }
    out
}

fn is_arabic_tashkeel(c: char) -> bool {
    matches!(
        c,
        '\u{064B}'
            | '\u{064C}'
            | '\u{064D}'
            | '\u{064E}'
            | '\u{064F}'
            | '\u{0650}'
            | '\u{0651}'
            | '\u{0652}'
            | '\u{0653}'
            | '\u{0654}'
            | '\u{0655}'
            | '\u{0656}'
            | '\u{0657}'
            | '\u{0658}'
            | '\u{0659}'
            | '\u{065A}'
            | '\u{065B}'
            | '\u{065C}'
            | '\u{065D}'
            | '\u{065E}'
            | '\u{065F}'
    )
}

fn fold_case(c: char) -> char {
    match c {
        'А'..='Я' => char::from_u32(c as u32 + 0x20).unwrap_or(c),
        'Ё' => 'ё',
        _ if c.is_ascii() => c.to_ascii_lowercase(),
        _ => c.to_lowercase().next().unwrap_or(c),
    }
}

pub fn normalize_token(raw: &str) -> String {
    let lower: String = raw.chars().map(fold_case).collect();
    let digits = normalize_numerals_in_token(&lower);
    normalize_arabic_letters(&digits)
}

/// Split query or scorable text into normalized tokens (min length 2 for non-numeric).
pub fn tokenize(text: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    for c in text.chars() {
        if is_token_char(c) {
            current.push(c);
        } else if !current.is_empty() {
            push_token(&mut tokens, &current);
            current.clear();
        }
    }
    if !current.is_empty() {
        push_token(&mut tokens, &current);
    }
    tokens
}

fn push_token(out: &mut Vec<String>, raw: &str) {
    let n = normalize_token(raw);
    if n.is_empty() {
        return;
    }
    let keep = n.chars().any(|c| c.is_ascii_digit())
        || n.chars().count() >= 2
        || n.chars().any(is_arabic_script_letter_or_digit);
    if keep {
        out.push(n);
    }
}

/// Arabic block letter (excludes punctuation such as ٪ ، ؟).
pub fn is_arabic_letter_char(c: char) -> bool {
    (('\u{0600}'..='\u{06FF}').contains(&c) || ('\u{0750}'..='\u{077F}').contains(&c))
        && c.is_alphabetic()
}

/// Arabic block letter or decimal digit (excludes punctuation such as ٪ ، ؟).
fn is_arabic_script_letter_or_digit(c: char) -> bool {
    (('\u{0600}'..='\u{06FF}').contains(&c) || ('\u{0750}'..='\u{077F}').contains(&c))
        && (is_arabic_letter_char(c) || c.is_numeric())
}

fn is_token_char(c: char) -> bool {
    if c == '_' {
        return true;
    }
    if is_arabic_tashkeel(c) || c == '\u{0640}' {
        return true;
    }
    if ('\u{0600}'..='\u{06FF}').contains(&c) || ('\u{0750}'..='\u{077F}').contains(&c) {
        return is_arabic_script_letter_or_digit(c);
    }
    c.is_alphanumeric()
}

fn is_cyrillic_letter(c: char) -> bool {
    matches!(c, '\u{0400}'..='\u{04FF}' | '\u{0500}'..='\u{052F}')
}

/// Detect source language from scorable paragraph text (Arabic vs Cyrillic).
/// Falls back to `"und"` when neither script dominates.
pub fn detect_source_lang(text: &str) -> &'static str {
    let mut ar = 0usize;
    let mut ru = 0usize;
    for c in text.chars() {
        if is_arabic_letter_char(c) {
            ar += 1;
        } else if is_cyrillic_letter(c) {
            ru += 1;
        }
    }
    match (ar, ru) {
        (0, 0) => "und",
        (a, r) if a > r => "ar",
        (a, r) if r > a => "ru",
        _ => "und",
    }
}

/// True when a hit/span language should be kept under `--lang` (ar|ru|all).
pub fn language_matches_filter(span_lang: &str, filter: &str) -> bool {
    match filter {
        "all" => true,
        "ar" | "ru" => span_lang == filter,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arabic_numerals_western() {
        assert_eq!(normalize_token("٥٠"), "50");
        assert_eq!(normalize_token("۱٠۰"), "100");
    }

    #[test]
    fn arabic_alef_fold() {
        assert_eq!(normalize_token("أهالي"), normalize_token("اهالي"));
    }

    #[test]
    fn cyrillic_case() {
        assert_eq!(normalize_token("Синджар"), normalize_token("синджар"));
    }

    #[test]
    fn arabic_punctuation_delimits_like_ascii() {
        let ar_percent = tokenize("٧٣٪");
        let en_percent = tokenize("73%");
        assert_eq!(ar_percent, en_percent);
        assert_eq!(ar_percent, vec!["73".to_string()]);

        let ar_comma = tokenize("ألف،باء");
        let ascii_comma = tokenize("ألف,باء");
        assert_eq!(ar_comma, ascii_comma);
        assert_eq!(ar_comma.len(), 2);

        assert_eq!(tokenize("ماذا؟"), tokenize("ماذا?"));
        assert_eq!(tokenize("ماذا؟"), vec![normalize_token("ماذا")]);
    }

    #[test]
    fn arabic_diacritics_and_tatweel_stay_in_word_token() {
        assert_eq!(
            tokenize("كِتــاب"),
            vec![normalize_token("كِتــاب")]
        );
    }

    #[test]
    fn detect_source_lang_ar_ru_und() {
        assert_eq!(detect_source_lang("سنجار وإعادة الإعمار"), "ar");
        assert_eq!(detect_source_lang("Синджар и восстановление"), "ru");
        assert_eq!(detect_source_lang("Sinjar 100 homes"), "und");
        assert_eq!(
            detect_source_lang("إعادة الإعمار في سنجار بالكامل"),
            "ar"
        );
        assert_eq!(detect_source_lang("Восстановление Синджара"), "ru");
        assert!(language_matches_filter("ru", "ru"));
        assert!(!language_matches_filter("ar", "ru"));
        assert!(language_matches_filter("und", "all"));
        assert!(!language_matches_filter("und", "ar"));
    }
}
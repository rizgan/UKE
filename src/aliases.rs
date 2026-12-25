use anyhow::{Context, Result};
use serde::Deserialize;
use std::collections::HashMap;
use std::path::Path;

use crate::lexical_match::{cyrillic_spelling_match, match_surface_forms};
use crate::normalize::{normalize_token, tokenize};

#[derive(Debug, Deserialize)]
struct AliasFile {
    #[serde(default)]
    group: Vec<AliasGroup>,
    #[serde(default)]
    phrase_group: Vec<PhraseGroup>,
}

#[derive(Debug, Deserialize)]
struct AliasGroup {
    #[allow(dead_code)]
    id: Option<String>,
    variants: Vec<String>,
}

#[derive(Debug, Deserialize)]
struct PhraseGroup {
    id: Option<String>,
    variants: Vec<String>,
}

#[derive(Clone)]
struct PhraseEntry {
    key: String,
    sequences: Vec<Vec<String>>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PhraseMatch {
    pub key: String,
    pub start: usize,
    pub end: usize,
    pub tokens: Vec<String>,
}

#[derive(Clone, Default)]
pub struct AliasIndex {
    /// normalized variant token -> canonical normalized form
    canonical: HashMap<String, String>,
    /// Cyrillic alias surface forms (length ≥ 4) for bounded spelling match
    cyrillic_alias_forms: Vec<String>,
    phrases: Vec<PhraseEntry>,
    /// Original TOML surface strings per phrase key (for evidence-grounded mentions).
    phrase_surfaces: HashMap<String, Vec<String>>,
    max_phrase_len: usize,
    /// SHA-256 of the TOML source used to build this index (cache invalidation).
    content_fingerprint: String,
}

impl AliasIndex {
    pub fn content_fingerprint(&self) -> &str {
        &self.content_fingerprint
    }

    pub fn load(path: &Path) -> Result<Self> {
        if path.exists() {
            let text = std::fs::read_to_string(path)
                .with_context(|| format!("read aliases {}", path.display()))?;
            return Self::from_toml(&text);
        }
        Self::from_toml(include_str!("../aliases.toml"))
    }

    pub fn from_toml(toml_text: &str) -> Result<Self> {
        let content_fingerprint = crate::hash::sha256_hex(toml_text.as_bytes());
        let file: AliasFile = toml::from_str(toml_text).context("parse aliases.toml")?;
        let mut canonical = HashMap::new();
        for group in file.group {
            if group.variants.is_empty() {
                continue;
            }
            let norms: Vec<String> = group
                .variants
                .iter()
                .map(|v| normalize_token(v))
                .filter(|s| !s.is_empty())
                .collect();
            if norms.is_empty() {
                continue;
            }
            let canon = norms[0].clone();
            for n in norms {
                canonical.insert(n, canon.clone());
            }
        }

        let mut phrases = Vec::new();
        let mut phrase_surfaces: HashMap<String, Vec<String>> = HashMap::new();
        let mut max_phrase_len = 0usize;
        for (idx, group) in file.phrase_group.into_iter().enumerate() {
            if group.variants.is_empty() {
                continue;
            }
            let id = group.id.unwrap_or_else(|| format!("phrase_{idx}"));
            let key = phrase_key(&id);
            let mut sequences = Vec::new();
            let mut surfaces = Vec::new();
            for variant in &group.variants {
                if !variant.trim().is_empty() && !surfaces.iter().any(|s| s == variant) {
                    surfaces.push(variant.clone());
                }
                let seq: Vec<String> = tokenize(variant);
                for expanded in equivalent_local_phrase_sequences(&seq) {
                    if expanded.len() < 2 {
                        continue;
                    }
                    max_phrase_len = max_phrase_len.max(expanded.len());
                    if !sequences.iter().any(|s| s == &expanded) {
                        sequences.push(expanded);
                    }
                }
            }
            if sequences.is_empty() {
                continue;
            }
            phrase_surfaces.insert(key.clone(), surfaces);
            phrases.push(PhraseEntry { key, sequences });
        }

        let cyrillic_alias_forms: Vec<String> = canonical
            .keys()
            .filter(|k| {
                k.chars().count() >= 4 && k.chars().any(|c| ('\u{0400}'..='\u{04FF}').contains(&c))
            })
            .cloned()
            .collect();

        Ok(Self {
            canonical,
            cyrillic_alias_forms,
            phrases,
            phrase_surfaces,
            max_phrase_len,
            content_fingerprint,
        })
    }

    pub fn canonicalize_token(&self, token: &str) -> String {
        let n = normalize_token(token);
        self.canonical.get(&n).cloned().unwrap_or(n)
    }

    /// The canonical forms a document or query token stands for (exact, morph, spelling).
    ///
    /// A group is one index term, its canonical form: indexing and querying every variant
    /// counted the concept once per variant. With 18 variants of «Yezidi», any paragraph
    /// mentioning Yezidis outscored one with the rare word the question was about.
    fn resolve_alias_terms(&self, raw_normalized: &str) -> Vec<String> {
        let mut canons: Vec<String> = Vec::new();
        for form in match_surface_forms(raw_normalized) {
            if let Some(canon) = self.canonical.get(&form) {
                canons.push(canon.clone());
            }
        }
        if canons.is_empty() {
            if let Some(canon) = self.canonical.get(raw_normalized) {
                canons.push(canon.clone());
            } else {
                for alias_form in &self.cyrillic_alias_forms {
                    if cyrillic_spelling_match(raw_normalized, alias_form) {
                        if let Some(canon) = self.canonical.get(alias_form) {
                            canons.push(canon.clone());
                        }
                    }
                }
            }
        }
        canons.sort();
        canons.dedup();
        canons
    }

    pub fn phrase_keys_in_tokens(&self, tokens: &[String]) -> Vec<String> {
        let mut found = Vec::new();
        for m in self.phrase_matches_in_tokens(tokens) {
            if !found.contains(&m.key) {
                found.push(m.key);
            }
        }
        found
    }

    pub fn phrase_matches_in_tokens(&self, tokens: &[String]) -> Vec<PhraseMatch> {
        if self.phrases.is_empty() || tokens.is_empty() {
            return Vec::new();
        }
        // Surface forms are computed once per token, not once per compared phrase: this loop
        // runs for every paragraph of the corpus when the lexical index is built.
        let forms: Vec<Vec<String>> = tokens.iter().map(|t| match_surface_forms(t)).collect();
        let token_matches = |j: usize, alias_t: &String| {
            tokens[j] == *alias_t
                || forms[j].contains(alias_t)
                || cyrillic_spelling_match(&tokens[j], alias_t)
        };
        let mut found = Vec::new();
        for i in 0..tokens.len() {
            let max_l = self.max_phrase_len.min(tokens.len() - i);
            for len in (2..=max_l).rev() {
                for phrase in &self.phrases {
                    let matched = phrase.sequences.iter().any(|seq| {
                        seq.len() == len
                            && seq
                                .iter()
                                .enumerate()
                                .all(|(k, alias_t)| token_matches(i + k, alias_t))
                    });
                    if matched {
                        found.push(PhraseMatch {
                            key: phrase.key.clone(),
                            start: i,
                            end: i + len,
                            tokens: tokens[i..i + len].to_vec(),
                        });
                        break;
                    }
                }
            }
        }
        found
    }

    pub fn phrase_sequences_for_key(&self, key: &str) -> Vec<Vec<String>> {
        self.phrases
            .iter()
            .find(|p| p.key == key)
            .map(|p| p.sequences.clone())
            .unwrap_or_default()
    }

    /// All phrase group keys (`pg:…`) in load order.
    pub fn all_phrase_keys(&self) -> Vec<String> {
        self.phrases.iter().map(|p| p.key.clone()).collect()
    }

    /// Original surface variants for a phrase key (from TOML), not only token sequences.
    pub fn phrase_surface_variants(&self, key: &str) -> Vec<String> {
        self.phrase_surfaces.get(key).cloned().unwrap_or_default()
    }

    fn append_phrase_expansion(&self, out: &mut Vec<String>, keys: &[String]) {
        for key in keys {
            out.push(key.clone());
            if let Some(phrase) = self.phrases.iter().find(|p| p.key == *key) {
                for seq in &phrase.sequences {
                    for t in seq {
                        out.push(self.canonicalize_token(t));
                    }
                }
            }
        }
    }

    /// Document terms: phrase match on normalized tokens, then per-token aliases.
    pub fn enrich_token_terms(&self, tokens: &[String]) -> Vec<String> {
        let phrase_keys = self.phrase_keys_in_tokens(tokens);
        let mut out: Vec<String> = tokens.iter().map(|t| self.canonicalize_token(t)).collect();
        for t in tokens {
            out.extend(self.resolve_alias_terms(t));
        }
        self.append_phrase_expansion(&mut out, &phrase_keys);
        out
    }

    pub fn expand_query_tokens(&self, tokens: &[String]) -> Vec<String> {
        let phrase_keys = self.phrase_keys_in_tokens(tokens);
        let canon: Vec<String> = tokens.iter().map(|t| self.canonicalize_token(t)).collect();
        let mut out = canon;
        for t in tokens {
            let aliased = self.resolve_alias_terms(t);
            if aliased.is_empty() {
                // Clitic and inflection forms of an ordinary word.
                out.extend(match_surface_forms(t));
            }
            out.extend(aliased);
        }
        self.append_phrase_expansion(&mut out, &phrase_keys);
        out.sort();
        out.dedup();
        out
    }
}

fn phrase_key(id: &str) -> String {
    format!("pg:{id}")
}

fn equivalent_local_phrase_sequences(seq: &[String]) -> Vec<Vec<String>> {
    if seq.len() < 2 {
        return Vec::new();
    }
    let mut out = vec![seq.to_vec()];
    for i in 0..seq.len() - 1 {
        if seq[i] == "عبد" && seq[i + 1].starts_with("ال") {
            let mut joined = seq.to_vec();
            joined.splice(i..=i + 1, [format!("{}{}", seq[i], seq[i + 1])]);
            if !out.contains(&joined) {
                out.push(joined);
            }
        }
        if let Some(rest) = seq[i].strip_prefix("عبدال") {
            if !rest.is_empty() {
                let mut split = seq.to_vec();
                split.splice(i..=i, ["عبد".to_string(), format!("ال{rest}")]);
                if !out.contains(&split) {
                    out.push(split);
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sinjar_russian_alias() {
        let idx = AliasIndex::from_toml(include_str!("../aliases.toml")).unwrap();
        let c = idx.canonicalize_token("Синджар");
        assert_eq!(c, normalize_token("سنجار"));
    }

    #[test]
    fn numeral_token_canonicalizes() {
        let idx = AliasIndex::from_toml(include_str!("../aliases.toml")).unwrap();
        let t = normalize_token("100");
        assert_eq!(idx.canonicalize_token(&t), t);
    }

    #[test]
    fn phrase_nadia_murad_boundary() {
        let idx = AliasIndex::from_toml(include_str!("../aliases.toml")).unwrap();
        let doc = tokenize("الناشطة الايزيدية نادية مراد");
        let keys = idx.phrase_keys_in_tokens(&doc);
        assert!(
            keys.iter().any(|k| k == "pg:nadia_murad"),
            "expected pg:nadia_murad, got {keys:?}"
        );
    }

    #[test]
    fn phrase_russian_query_expands_to_arabic_tokens() {
        let idx = AliasIndex::from_toml(include_str!("../aliases.toml")).unwrap();
        let q = tokenize("Надия Мурад");
        let keys = idx.phrase_keys_in_tokens(&q);
        assert!(
            keys.iter().any(|k| k == "pg:nadia_murad"),
            "tokens={q:?} keys={keys:?}"
        );
        let expanded = idx.expand_query_tokens(&q);
        let ar = normalize_token("نادية");
        let ar2 = normalize_token("مراد");
        assert!(expanded.contains(&ar) && expanded.contains(&ar2));
    }

    #[test]
    fn invented_cyrillic_inflection_resolves_inline_alias() {
        let toml = r#"
[[group]]
variants = ["\u041a\u0442\u0443\u043b\u0445\u043e\u0432", "\u0643\u062a\u0644\u0647\u0648\u0641"]

[[phrase_group]]
id = "invented_hero"
variants = ["\u0437\u043e\u0440\u043a\u0430 \u0444\u0435\u044f\u043b", "\u0632\u0648\u0631\u0643\u0627 \u0641\u064a\u0627\u0644"]
"#;
        let idx = AliasIndex::from_toml(toml).unwrap();
        let inflected_place =
            tokenize("\u{041a}\u{0442}\u{0443}\u{043b}\u{0445}\u{043e}\u{0432}\u{0435}");
        let place_terms = idx.enrich_token_terms(&inflected_place);
        // The inflected Russian form and an Arabic query meet in one term, the group's.
        let group = idx.canonicalize_token(&normalize_token("كتلهوف"));
        assert_eq!(group, idx.canonicalize_token(&normalize_token("Ктулхов")));
        assert!(place_terms.contains(&group), "place_terms={place_terms:?}");
        let query = idx.expand_query_tokens(&tokenize("كتلهوف"));
        assert!(query.contains(&group), "query={query:?}");
        let doc = tokenize("وصلت زوركا فيال اليوم");
        let keys = idx.phrase_keys_in_tokens(&doc);
        assert!(keys.iter().any(|k| k == "pg:invented_hero"), "{keys:?}");
    }

    #[test]
    fn a_group_is_one_term_however_many_variants_it_has() {
        let idx = AliasIndex::from_toml(include_str!("../aliases.toml")).unwrap();
        let query = idx.expand_query_tokens(&tokenize("الإيزيديين"));
        let doc = idx.enrich_token_terms(&tokenize("الايزيديين"));
        let shared: std::collections::BTreeSet<_> =
            query.iter().filter(|t| doc.contains(t)).collect();
        assert_eq!(shared.len(), 1, "query={query:?} doc={doc:?}");
        let russian = idx.expand_query_tokens(&tokenize("езиды"));
        assert!(russian.iter().any(|t| shared.contains(t)), "{russian:?}");
    }

    #[test]
    fn single_token_first_name_not_linked_to_surname_group() {
        let idx = AliasIndex::from_toml(include_str!("../aliases.toml")).unwrap();
        let muhammad = normalize_token("محمد");
        let sudani = normalize_token("السوداني");
        assert_ne!(idx.canonicalize_token(&muhammad), sudani);
    }

    #[test]
    fn arabic_compound_surname_equivalents_match_phrase() {
        let toml = r#"
[[phrase_group]]
id = "invented_person"
variants = ["ليلى عبد الحميد"]
"#;
        let idx = AliasIndex::from_toml(toml).unwrap();
        let joined = tokenize("ليلى عبدالحميد");
        let split = tokenize("ليلى عبد الحميد");
        assert!(idx
            .phrase_keys_in_tokens(&joined)
            .iter()
            .any(|k| k == "pg:invented_person"));
        assert!(idx
            .phrase_keys_in_tokens(&split)
            .iter()
            .any(|k| k == "pg:invented_person"));
    }
}

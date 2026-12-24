//! Coverage-aware diversification over BM25 scores (sources and concepts).

use crate::bm25::IndexedDoc;
use crate::markdown_score::ParagraphRole;
use crate::statement_retrieval::{RetrievalSlate, StatementAnalysis};
use std::collections::{HashMap, HashSet};

#[derive(Clone, Debug)]
pub struct RankCandidate {
    pub doc_id: String,
    pub archive_id: String,
    pub bm25: f64,
    pub rank_score: f64,
    pub statement_slate: RetrievalSlate,
    pub matched_term_count: usize,
    pub concepts: Vec<String>,
    pub role: ParagraphRole,
    pub substantive_body: bool,
    pub strong_evidence: bool,
    pub statement: StatementAnalysis,
}

/// Query concept keys for coverage (phrase `pg:*` plus normalized non-alias tokens).
pub fn query_concepts(query_terms: &[String], raw_query_tokens: &[String]) -> Vec<String> {
    let mut out: Vec<String> = query_terms
        .iter()
        .filter(|t| t.starts_with("pg:"))
        .cloned()
        .collect();
    for t in raw_query_tokens {
        if t.chars().any(|c| c.is_ascii_digit()) {
            out.push(format!("num:{t}"));
        } else if t.chars().count() >= 4 && !t.starts_with("pg:") {
            out.push(format!("tok:{t}"));
        }
    }
    out.sort();
    out.dedup();
    out
}

pub fn document_concepts(doc: &IndexedDoc, phrase_keys: &[String]) -> Vec<String> {
    let mut out = phrase_keys.to_vec();
    for term in doc.term_freqs.keys() {
        if term.starts_with("pg:") && !out.contains(term) {
            out.push(term.clone());
        }
    }
    out.sort();
    out.dedup();
    out
}

fn archive_has_substantive_hit(candidates: &[RankCandidate]) -> HashSet<String> {
    candidates
        .iter()
        .filter(|c| c.substantive_body)
        .map(|c| c.archive_id.clone())
        .collect()
}

fn is_pure_structural(role: ParagraphRole) -> bool {
    matches!(
        role,
        ParagraphRole::Heading | ParagraphRole::Caption | ParagraphRole::MetadataOnly
    )
}

fn has_subject_evidence(candidate: &RankCandidate) -> bool {
    candidate.statement_slate.subject_matches > 0
}

/// Drop structural-only paragraphs when the same source already has a substantive matcher.
pub fn filter_structural_when_body_exists(candidates: Vec<RankCandidate>) -> Vec<RankCandidate> {
    let with_body = archive_has_substantive_hit(&candidates);
    candidates
        .into_iter()
        .filter(|c| {
            if !is_pure_structural(c.role) {
                return true;
            }
            !with_body.contains(&c.archive_id)
        })
        .collect()
}

/// Greedy diversified ranking; returns doc_ids in order. No padding below relevance floor.
pub fn diversify_rank(
    candidates: &[RankCandidate],
    limit: usize,
    total_concepts: usize,
) -> Vec<String> {
    if candidates.is_empty() || limit == 0 {
        return Vec::new();
    }
    let max_rank_score = candidates
        .iter()
        .map(|c| c.rank_score)
        .fold(0.0_f64, f64::max);
    if max_rank_score <= 0.0 && !candidates.iter().any(has_subject_evidence) {
        return Vec::new();
    }
    let floor = (max_rank_score > 0.0).then_some(max_rank_score * 0.12);

    let mut selected: Vec<String> = Vec::new();
    let mut archive_pick_count: HashMap<String, usize> = HashMap::new();
    let mut covered_concepts: HashSet<String> = HashSet::new();

    let mut remaining: Vec<usize> = (0..candidates.len()).collect();

    while selected.len() < limit && !remaining.is_empty() {
        let mut best_idx: Option<usize> = None;
        let mut best_adj = 0.0_f64;
        let mut best_slate = RetrievalSlate::default();

        for &i in &remaining {
            let c = &candidates[i];
            if floor.is_some_and(|floor| {
                c.rank_score < floor && !c.strong_evidence && !has_subject_evidence(c)
            }) {
                continue;
            }

            let arch_n = *archive_pick_count.get(&c.archive_id).unwrap_or(&0);
            let archive_factor = 0.72_f64.powi(arch_n as i32);

            let mut concept_factor = 1.0_f64;
            if total_concepts > 1 {
                let novel: usize = c
                    .concepts
                    .iter()
                    .filter(|k| !covered_concepts.contains(*k))
                    .count();
                if novel == 0 && !c.strong_evidence {
                    concept_factor = 0.7;
                } else if novel > 0 {
                    concept_factor = 1.0 + 0.08 * novel as f64;
                }
            }

            let body_factor = if c.substantive_body { 1.0 } else { 0.85 };

            let adj = c.rank_score * archive_factor * concept_factor * body_factor;
            let should_pick = match best_idx {
                None => true,
                Some(best) => {
                    c.statement_slate > best_slate
                        || (c.statement_slate == best_slate
                            && (adj > best_adj || (adj == best_adj && i < best)))
                }
            };
            if should_pick {
                best_slate = c.statement_slate;
                best_adj = adj;
                best_idx = Some(i);
            }
        }

        let Some(pick) = best_idx else {
            break;
        };

        let c = &candidates[pick];
        selected.push(c.doc_id.clone());
        *archive_pick_count.entry(c.archive_id.clone()).or_insert(0) += 1;
        for k in &c.concepts {
            covered_concepts.insert(k.clone());
        }
        remaining.retain(|&x| x != pick);
    }

    selected
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bm25::IndexedDoc;
    use std::collections::HashMap;

    fn cand(
        id: &str,
        arch: &str,
        score: f64,
        concepts: &[&str],
        role: ParagraphRole,
    ) -> RankCandidate {
        RankCandidate {
            doc_id: id.to_string(),
            archive_id: arch.to_string(),
            bm25: score,
            rank_score: score,
            statement_slate: RetrievalSlate::default(),
            matched_term_count: concepts.len(),
            concepts: concepts.iter().map(|s| (*s).to_string()).collect(),
            role,
            substantive_body: role == ParagraphRole::Body,
            strong_evidence: false,
            statement: StatementAnalysis::default(),
        }
    }

    fn cand_with_slate(
        id: &str,
        arch: &str,
        score: f64,
        concepts: &[&str],
        slate: RetrievalSlate,
    ) -> RankCandidate {
        let mut candidate = cand(id, arch, score, concepts, ParagraphRole::Body);
        candidate.statement_slate = slate;
        candidate
    }

    #[test]
    fn diversifies_across_invented_sources() {
        let candidates = vec![
            cand("a1", "srcA", 10.0, &["pg:x"], ParagraphRole::Body),
            cand("a2", "srcA", 9.5, &["pg:x"], ParagraphRole::Body),
            cand("b1", "srcB", 8.0, &["pg:y"], ParagraphRole::Body),
        ];
        let order = diversify_rank(&candidates, 2, 2);
        assert_eq!(order.len(), 2);
        assert!(order.contains(&"a1".to_string()));
        assert!(order.contains(&"b1".to_string()));
    }

    #[test]
    fn drops_heading_when_body_same_archive() {
        let candidates = vec![
            cand("h", "srcA", 5.0, &["tok:place"], ParagraphRole::Heading),
            cand("b", "srcA", 4.0, &["tok:place"], ParagraphRole::Body),
        ];
        let filtered = filter_structural_when_body_exists(candidates);
        assert!(filtered.iter().any(|c| c.doc_id == "b"));
        assert!(!filtered.iter().any(|c| c.doc_id == "h"));
    }

    #[test]
    fn strong_numeric_not_required_for_floor() {
        let mut c = cand("n", "srcZ", 1.0, &["num:77"], ParagraphRole::Body);
        c.strong_evidence = true;
        c.bm25 = 1.0;
        let max_other = 20.0;
        let floor = max_other * 0.12;
        assert!(c.bm25 < floor);
        let order = diversify_rank(&[c], 1, 1);
        assert_eq!(order, vec!["n"]);
    }

    #[test]
    fn subject_evidence_survives_floor_against_high_bm25_filler() {
        let filler = cand_with_slate(
            "filler",
            "srcA",
            12.0,
            &["pg:amira_haddad"],
            RetrievalSlate {
                tier: 1,
                subject_matches: 0,
                content_matches: 0,
                intent_family_matches: 0,
                mention_matches: 1,
            },
        );
        let grounded = cand_with_slate(
            "grounded",
            "srcB",
            0.0,
            &["pg:amira_haddad", "tok:necessity"],
            RetrievalSlate {
                tier: 3,
                subject_matches: 1,
                content_matches: 1,
                intent_family_matches: 0,
                mention_matches: 0,
            },
        );
        let order = diversify_rank(&[grounded, filler], 1, 2);
        assert_eq!(order, vec!["grounded"]);
    }

    #[test]
    fn all_zero_scores_keep_subject_evidence_in_stable_order() {
        let first = cand_with_slate(
            "a",
            "srcA",
            0.0,
            &["pg:amira_haddad"],
            RetrievalSlate {
                tier: 2,
                subject_matches: 1,
                content_matches: 0,
                intent_family_matches: 0,
                mention_matches: 0,
            },
        );
        let second = cand_with_slate(
            "b",
            "srcB",
            0.0,
            &["pg:rana_yusuf"],
            RetrievalSlate {
                tier: 2,
                subject_matches: 1,
                content_matches: 0,
                intent_family_matches: 0,
                mention_matches: 0,
            },
        );
        let order = diversify_rank(&[first, second], 2, 2);
        assert_eq!(order, vec!["a", "b"]);
    }

    #[test]
    fn document_concepts_collects_phrase_keys() {
        let mut tf = HashMap::new();
        tf.insert("pg:invented".to_string(), 1.0);
        let doc = IndexedDoc {
            doc_id: "d".to_string(),
            length: 1.0,
            term_freqs: tf,
            substantive_body: true,
        };
        let c = document_concepts(&doc, &[]);
        assert!(c.contains(&"pg:invented".to_string()));
    }
}

use std::collections::HashMap;

/// Okapi BM25-style scoring with fixed parameters for stable ranking.
const K1: f64 = 1.2;
const B: f64 = 0.75;

#[derive(Clone, Debug)]
pub struct IndexedDoc {
    pub doc_id: String,
    /// Weighted token length (sum of term weights), ≥ 1
    pub length: f64,
    pub term_freqs: HashMap<String, f64>,
    /// True when paragraph is substantive body (used to drop metadata-only duplicates).
    pub substantive_body: bool,
}

pub struct Bm25Index {
    docs: Vec<IndexedDoc>,
    avgdl: f64,
    df: HashMap<String, u32>,
    n_docs: usize,
}

impl Bm25Index {
    pub fn build(docs: Vec<IndexedDoc>) -> Self {
        let n_docs = docs.len();
        let total_len: f64 = docs.iter().map(|d| d.length).sum();
        let avgdl = if n_docs == 0 {
            0.0
        } else {
            total_len / n_docs as f64
        };
        let mut df: HashMap<String, u32> = HashMap::new();
        for doc in &docs {
            for term in doc.term_freqs.keys() {
                *df.entry(term.clone()).or_insert(0) += 1;
            }
        }
        Self {
            docs,
            avgdl,
            df,
            n_docs,
        }
    }

    fn idf(&self, term: &str) -> f64 {
        let n = self.n_docs as f64;
        let df = *self.df.get(term).unwrap_or(&0) as f64;
        if n <= 0.0 {
            return 0.0;
        }
        ((n - df + 0.5) / (df + 0.5) + 1.0).ln()
    }

    pub fn score_doc(&self, doc: &IndexedDoc, query_terms: &[String]) -> f64 {
        if query_terms.is_empty() || doc.length <= 0.0 {
            return 0.0;
        }
        let dl = doc.length;
        let mut score = 0.0;
        for term in query_terms {
            let tf = *doc.term_freqs.get(term).unwrap_or(&0.0);
            if tf == 0.0 {
                continue;
            }
            let idf = self.idf(term);
            let denom = tf + K1 * (1.0 - B + B * dl / self.avgdl.max(1.0));
            score += idf * (tf * (K1 + 1.0)) / denom;
        }
        score
    }

    /// Distinct query terms matched with positive TF (for coverage-aware reranking).
    pub fn matched_query_terms(&self, doc: &IndexedDoc, query_terms: &[String]) -> usize {
        let mut seen = std::collections::HashSet::new();
        for term in query_terms {
            if *doc.term_freqs.get(term).unwrap_or(&0.0) > 0.0 {
                seen.insert(term.as_str());
            }
        }
        seen.len()
    }

    pub fn docs(&self) -> &[IndexedDoc] {
        &self.docs
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn doc(id: &str, terms: &[(&str, f64)]) -> IndexedDoc {
        let mut tf = HashMap::new();
        let mut len = 0.0;
        for (t, c) in terms {
            tf.insert((*t).to_string(), *c);
            len += *c;
        }
        IndexedDoc {
            doc_id: id.to_string(),
            length: len.max(1.0),
            term_freqs: tf,
            substantive_body: true,
        }
    }

    #[test]
    fn stable_tie_break_by_doc_id() {
        let index = Bm25Index::build(vec![
            doc("a", &[("x", 2.0)]),
            doc("b", &[("x", 2.0)]),
        ]);
        let q = vec!["x".to_string()];
        let sa = index.score_doc(&index.docs[0], &q);
        let sb = index.score_doc(&index.docs[1], &q);
        assert!((sa - sb).abs() < 1e-9);
    }

    #[test]
    fn prefers_more_matches() {
        let index = Bm25Index::build(vec![
            doc("a", &[("foo", 1.0)]),
            doc("b", &[("foo", 1.0), ("bar", 1.0)]),
        ]);
        let q = vec!["foo".to_string(), "bar".to_string()];
        let sa = index.score_doc(&index.docs[0], &q);
        let sb = index.score_doc(&index.docs[1], &q);
        assert!(sb > sa);
    }
}
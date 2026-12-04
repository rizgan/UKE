//! Vector helpers: encode/decode, cosine, RRF fusion (transparent).

use anyhow::{bail, Result};
use base64::Engine;
use serde::Serialize;

/// Little-endian f32 blob → base64 for durable Surreal storage.
pub fn encode_vector_b64(v: &[f32]) -> String {
    let mut bytes = Vec::with_capacity(v.len() * 4);
    for x in v {
        bytes.extend_from_slice(&x.to_le_bytes());
    }
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

pub fn decode_vector_b64(s: &str, expected_dims: usize) -> Result<Vec<f32>> {
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(s.trim())
        .map_err(|e| anyhow::anyhow!("vector_b64 decode: {e}"))?;
    if bytes.len() % 4 != 0 {
        bail!("vector_b64 length {} not divisible by 4", bytes.len());
    }
    let n = bytes.len() / 4;
    if n != expected_dims {
        bail!("vector dims {n}, expected {expected_dims}");
    }
    let mut out = Vec::with_capacity(n);
    for chunk in bytes.chunks_exact(4) {
        let arr: [u8; 4] = chunk.try_into().unwrap();
        out.push(f32::from_le_bytes(arr));
    }
    Ok(out)
}

pub fn l2_normalize(v: &mut [f32]) {
    let mut sum = 0.0_f64;
    for x in v.iter() {
        sum += (*x as f64) * (*x as f64);
    }
    let norm = sum.sqrt();
    if norm <= 1e-12 {
        return;
    }
    for x in v.iter_mut() {
        *x = ((*x as f64) / norm) as f32;
    }
}

pub fn cosine_similarity(a: &[f32], b: &[f32]) -> f64 {
    if a.len() != b.len() || a.is_empty() {
        return 0.0;
    }
    let mut dot = 0.0_f64;
    let mut na = 0.0_f64;
    let mut nb = 0.0_f64;
    for i in 0..a.len() {
        let x = a[i] as f64;
        let y = b[i] as f64;
        dot += x * y;
        na += x * x;
        nb += y * y;
    }
    let denom = na.sqrt() * nb.sqrt();
    if denom <= 1e-12 {
        0.0
    } else {
        dot / denom
    }
}

/// Durable key components for one embedding span.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize)]
pub struct EmbeddingKey {
    pub corpus_id: String,
    pub archive_id: String,
    pub version_sha256: String,
    pub byte_start: usize,
    pub byte_end: usize,
    pub model_id: String,
    pub model_sha256: String,
}

impl EmbeddingKey {
    pub fn record_id(&self) -> String {
        format!(
            "emb:{}:{}:{}:{}:{}:{}:{}",
            sanitize(&self.corpus_id),
            sanitize(&self.archive_id),
            &self.version_sha256[..16.min(self.version_sha256.len())],
            self.byte_start,
            self.byte_end,
            sanitize(&self.model_id),
            &self.model_sha256[..16.min(self.model_sha256.len())],
        )
    }
}

fn sanitize(s: &str) -> String {
    s.chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' })
        .collect()
}

/// Reciprocal Rank Fusion over ranked id lists. Transparent per-list ranks returned.
#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct FusionHit {
    pub doc_id: String,
    pub fused_score: f64,
    pub lexical_rank: Option<usize>,
    pub semantic_rank: Option<usize>,
    pub lexical_score: Option<f64>,
    pub semantic_score: Option<f64>,
}

pub fn reciprocal_rank_fusion(
    lexical: &[(String, f64)],
    semantic: &[(String, f64)],
    k: f64,
    limit: usize,
) -> Vec<FusionHit> {
    use std::collections::HashMap;
    let mut map: HashMap<String, FusionHit> = HashMap::new();
    for (rank, (id, score)) in lexical.iter().enumerate() {
        let e = map.entry(id.clone()).or_insert(FusionHit {
            doc_id: id.clone(),
            fused_score: 0.0,
            lexical_rank: None,
            semantic_rank: None,
            lexical_score: None,
            semantic_score: None,
        });
        e.lexical_rank = Some(rank + 1);
        e.lexical_score = Some(*score);
        e.fused_score += 1.0 / (k + (rank as f64) + 1.0);
    }
    for (rank, (id, score)) in semantic.iter().enumerate() {
        let e = map.entry(id.clone()).or_insert(FusionHit {
            doc_id: id.clone(),
            fused_score: 0.0,
            lexical_rank: None,
            semantic_rank: None,
            lexical_score: None,
            semantic_score: None,
        });
        e.semantic_rank = Some(rank + 1);
        e.semantic_score = Some(*score);
        e.fused_score += 1.0 / (k + (rank as f64) + 1.0);
    }
    let mut hits: Vec<FusionHit> = map.into_values().collect();
    hits.sort_by(|a, b| {
        b.fused_score
            .partial_cmp(&a.fused_score)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.doc_id.cmp(&b.doc_id))
    });
    hits.truncate(limit);
    hits
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vector_roundtrip_preserves_values() {
        let v = vec![0.5_f32, -0.25, 1.0, 0.0];
        let b64 = encode_vector_b64(&v);
        let back = decode_vector_b64(&b64, 4).unwrap();
        assert_eq!(v, back);
    }

    #[test]
    fn decode_rejects_wrong_dims() {
        let b64 = encode_vector_b64(&[1.0, 2.0]);
        assert!(decode_vector_b64(&b64, 3).is_err());
    }

    #[test]
    fn cosine_identical_is_one() {
        let a = vec![1.0_f32, 0.0, 0.0];
        assert!((cosine_similarity(&a, &a) - 1.0).abs() < 1e-6);
    }

    #[test]
    fn cosine_orthogonal_near_zero() {
        let a = vec![1.0_f32, 0.0];
        let b = vec![0.0_f32, 1.0];
        assert!(cosine_similarity(&a, &b).abs() < 1e-6);
    }

    #[test]
    fn rrf_prefers_items_high_in_both_lists() {
        let lex = vec![
            ("a".into(), 10.0),
            ("b".into(), 9.0),
            ("c".into(), 8.0),
        ];
        let sem = vec![
            ("c".into(), 0.9),
            ("a".into(), 0.8),
            ("d".into(), 0.7),
        ];
        let hits = reciprocal_rank_fusion(&lex, &sem, 60.0, 3);
        assert_eq!(hits[0].doc_id, "a");
        assert_eq!(hits[0].lexical_rank, Some(1));
        assert_eq!(hits[0].semantic_rank, Some(2));
        assert!(hits.iter().any(|h| h.doc_id == "c"));
        // Transparent fusion fields present
        let c = hits.iter().find(|h| h.doc_id == "c").unwrap();
        assert_eq!(c.lexical_rank, Some(3));
        assert_eq!(c.semantic_rank, Some(1));
    }

    #[test]
    fn embedding_key_stable() {
        let k = EmbeddingKey {
            corpus_id: "sinjar-pilot-8".into(),
            archive_id: "99593".into(),
            version_sha256: "abcd".repeat(8),
            byte_start: 10,
            byte_end: 20,
            model_id: "bge-m3".into(),
            model_sha256: crate::embed_client::DEFAULT_EMBED_MODEL_SHA256.into(),
        };
        let id = k.record_id();
        assert!(id.contains("99593"));
        assert!(id.contains("bge-m3"));
    }
}

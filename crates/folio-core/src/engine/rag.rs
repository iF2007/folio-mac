use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;

use jieba_rs::Jieba;
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::core::db::{DbError, DbHandle, EmbeddingRecord, SearchHit};

/// Lazy-initialized `jieba-rs` tokenizer so app cold start pays zero dictionary load cost.
static JIEBA: OnceLock<Jieba> = OnceLock::new();

pub fn tokenize_for_fts(text: &str) -> String {
    let jieba = JIEBA.get_or_init(Jieba::new);
    jieba
        .cut_for_search(text, true)
        .into_iter()
        .map(|tok| tok.word.trim())
        .filter(|t| !t.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

#[derive(Debug, Error)]
pub enum RagError {
    #[error("数据库错误: {0}")]
    Db(#[from] DbError),
    #[error("向量语义空间不匹配：当前查询 ({query_model}, dim={query_dim}, v{query_version}) 与索引 ({index_model}, dim={index_dim}, v{index_version}) 不一致")]
    SpaceMismatch {
        query_model: String,
        query_dim: u32,
        query_version: u32,
        index_model: String,
        index_dim: u32,
        index_version: u32,
    },
    #[error("向量维度无效: {0}")]
    InvalidDimension(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EmbeddingSpace {
    pub model_id: String,
    pub dim: u32,
    pub space_version: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CitationCandidate {
    pub ref_id: u32,
    pub block_id: String,
    pub book_id: String,
    pub page_idx: u32,
    pub snippet: String,
    pub bbox_json: String,
    pub score: f32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CitationValidationResult {
    pub sanitized_text: String,
    pub valid_refs: Vec<u32>,
    pub invalid_refs: Vec<u32>,
}

/// Hard-validate `[n]` citation markers so no hallucinated or out-of-range citation
/// links ever reach the reader UI, while preserving code spans, math spans, and
/// variable indexing brackets (`arr[0]`, `dp[1]`).
pub fn validate_citations(text: &str, allowed_ids: &HashSet<u32>) -> CitationValidationResult {
    let mut sanitized = String::with_capacity(text.len());
    let mut valid_refs = Vec::new();
    let mut invalid_refs = Vec::new();
    let mut seen_valid = HashSet::new();
    let mut seen_invalid = HashSet::new();

    let protected = compute_protected_ranges(text);
    let mut prot_idx = 0usize;

    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        while prot_idx < protected.len() && protected[prot_idx].1 <= i {
            prot_idx += 1;
        }
        if prot_idx < protected.len() && i >= protected[prot_idx].0 && i < protected[prot_idx].1 {
            let end = protected[prot_idx].1;
            sanitized.push_str(&text[i..end]);
            i = end;
            continue;
        }
        if bytes[i] == b'[' && !is_code_index_prefix(bytes, i) {
            let mut j = i + 1;
            while j < bytes.len() && bytes[j].is_ascii_digit() {
                j += 1;
            }
            if j > i + 1 && j < bytes.len() && bytes[j] == b']' {
                let num_str = &text[i + 1..j];
                if let Ok(id) = num_str.parse::<u32>() {
                    if allowed_ids.contains(&id) {
                        sanitized.push_str(&text[i..=j]);
                        if seen_valid.insert(id) {
                            valid_refs.push(id);
                        }
                    } else if seen_invalid.insert(id) {
                        invalid_refs.push(id);
                    }
                    i = j + 1;
                    continue;
                }
            }
        }
        let ch = text[i..].chars().next().unwrap();
        sanitized.push(ch);
        i += ch.len_utf8();
    }

    CitationValidationResult {
        sanitized_text: sanitized,
        valid_refs,
        invalid_refs,
    }
}

fn is_code_index_prefix(bytes: &[u8], bracket_pos: usize) -> bool {
    if bracket_pos == 0 {
        return false;
    }
    let prev = bytes[bracket_pos - 1];
    if !(prev.is_ascii_alphanumeric() || prev == b'_') {
        return false;
    }
    let mut start = bracket_pos - 1;
    while start > 0 && (bytes[start - 1].is_ascii_alphanumeric() || bytes[start - 1] == b'_') {
        start -= 1;
    }
    let ident = &bytes[start..bracket_pos];
    // Preserve lowercase code identifiers (`arr[0]`, `dp[1]`, `vec_a[2]`) and mixed/numeric
    // names (`myArr[1]`, `v2[0]`), while still stripping TitleCase prose like `Theorem[99]`.
    ident[0].is_ascii_lowercase()
        || ident[0] == b'_'
        || ident.iter().any(|&b| b == b'_' || b.is_ascii_digit())
}

fn compute_protected_ranges(text: &str) -> Vec<(usize, usize)> {
    let bytes = text.as_bytes();
    let mut ranges = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        // Fenced code blocks: ``` ... ``` (or EOF)
        if bytes[i] == b'`' && text[i..].starts_with("```") {
            let start = i;
            let after_open = i + 3;
            if let Some(rel) = text[after_open..].find("```") {
                let end = after_open + rel + 3;
                ranges.push((start, end));
                i = end;
                continue;
            }
            ranges.push((start, bytes.len()));
            break;
        }
        // Inline code spans: matching run of backticks
        if bytes[i] == b'`' {
            let start = i;
            let mut ticks = 0;
            while i + ticks < bytes.len() && bytes[i + ticks] == b'`' {
                ticks += 1;
            }
            let needle = &text[start..start + ticks];
            let mut search = start + ticks;
            let mut matched_end = None;
            while let Some(rel) = text[search..].find(needle) {
                let pos = search + rel;
                let before_ok = pos == 0 || bytes[pos - 1] != b'`';
                let after_ok = pos + ticks >= bytes.len() || bytes[pos + ticks] != b'`';
                if before_ok && after_ok {
                    matched_end = Some(pos + ticks);
                    break;
                }
                search = pos + 1;
            }
            if let Some(end) = matched_end {
                ranges.push((start, end));
                i = end;
                continue;
            }
            i = start + ticks;
            continue;
        }
        // Escaped delimiters stay literal
        if bytes[i] == b'\\' && i + 1 < bytes.len() {
            match bytes[i + 1] {
                b'$' => {
                    i += 2;
                    continue;
                }
                b'[' => {
                    if let Some(rel) = text[i + 2..].find("\\]") {
                        let end = i + 2 + rel + 2;
                        ranges.push((i, end));
                        i = end;
                        continue;
                    }
                }
                b'(' => {
                    if let Some(rel) = text[i + 2..].find("\\)") {
                        let end = i + 2 + rel + 2;
                        ranges.push((i, end));
                        i = end;
                        continue;
                    }
                }
                _ => {}
            }
        }
        // Display math: $$ ... $$
        if bytes[i] == b'$' && i + 1 < bytes.len() && bytes[i + 1] == b'$' {
            if let Some(rel) = text[i + 2..].find("$$") {
                let end = i + 2 + rel + 2;
                ranges.push((i, end));
                i = end;
                continue;
            }
        }
        // Inline math: $ ... $
        if bytes[i] == b'$' && i + 1 < bytes.len() && !bytes[i + 1].is_ascii_whitespace() {
            let mut j = i + 1;
            let mut end_opt = None;
            while j < bytes.len() && bytes[j] != b'\n' {
                if bytes[j] == b'\\' {
                    j += 2;
                    continue;
                }
                if bytes[j] == b'$' {
                    if j > i + 1 && !bytes[j - 1].is_ascii_whitespace() {
                        end_opt = Some(j + 1);
                    }
                    break;
                }
                j += 1;
            }
            if let Some(end) = end_opt {
                ranges.push((i, end));
                i = end;
                continue;
            }
        }
        i += text[i..].chars().next().map(|c| c.len_utf8()).unwrap_or(1);
    }
    ranges
}

/// Encode an `f32` vector into compact little-endian IEEE 754 `f16` bytes + sign-bit binary blob.
pub fn encode_vector_f16_and_binary(vec: &[f32]) -> (Vec<u8>, Vec<u8>) {
    let mut f16_blob = Vec::with_capacity(vec.len() * 2);
    let bin_len = vec.len().div_ceil(8);
    let mut bin_blob = vec![0u8; bin_len];
    for (i, &v) in vec.iter().enumerate() {
        let bits = f32_to_f16_bits(v);
        f16_blob.extend_from_slice(&bits.to_le_bytes());
        if v >= 0.0 {
            bin_blob[i / 8] |= 1 << (i % 8);
        }
    }
    (f16_blob, bin_blob)
}

/// Compute Hamming distance between two equal-length binary sign-bit vectors via XOR + POPCNT.
#[inline]
pub fn binary_hamming_distance(a: &[u8], b: &[u8]) -> u32 {
    a.iter()
        .zip(b.iter())
        .map(|(x, y)| (x ^ y).count_ones())
        .sum()
}

/// Exact cosine similarity between a query `f32` vector and a stored little-endian `f16` blob.
pub fn cosine_f32_f16(query: &[f32], f16_blob: &[u8]) -> f32 {
    if query.is_empty() || f16_blob.len() != query.len() * 2 {
        return 0.0;
    }
    let mut dot = 0.0_f32;
    let mut norm_q = 0.0_f32;
    let mut norm_d = 0.0_f32;
    for (i, &q) in query.iter().enumerate() {
        let bits = u16::from_le_bytes([f16_blob[i * 2], f16_blob[i * 2 + 1]]);
        let d = f16_bits_to_f32(bits);
        dot += q * d;
        norm_q += q * q;
        norm_d += d * d;
    }
    let denom = (norm_q * norm_d).sqrt();
    if denom <= 1e-8 {
        0.0
    } else {
        dot / denom
    }
}

/// Two-stage exact vector search:
/// 1. Binary XOR+POPCNT coarse filter to `coarse_k` candidates.
/// 2. Exact `f16` cosine re-scoring to `top_k`.
pub fn search_vectors_two_stage(
    query: &[f32],
    entries: &[(EmbeddingRecord, String, u32)],
    expected_space: &EmbeddingSpace,
    coarse_k: usize,
    top_k: usize,
) -> Result<Vec<SearchHit>, RagError> {
    if query.len() as u32 != expected_space.dim {
        return Err(RagError::InvalidDimension(format!(
            "查询向量维度 {} != 期望 {}",
            query.len(),
            expected_space.dim
        )));
    }
    if entries.is_empty() {
        return Ok(Vec::new());
    }
    for (rec, _, _) in entries {
        if rec.embedding_model_id != expected_space.model_id
            || rec.dim != expected_space.dim
            || rec.space_version != expected_space.space_version
        {
            return Err(RagError::SpaceMismatch {
                query_model: expected_space.model_id.clone(),
                query_dim: expected_space.dim,
                query_version: expected_space.space_version,
                index_model: rec.embedding_model_id.clone(),
                index_dim: rec.dim,
                index_version: rec.space_version,
            });
        }
    }

    let (_, q_bin) = encode_vector_f16_and_binary(query);
    let mut coarse: Vec<(u32, usize)> = entries
        .iter()
        .enumerate()
        .map(|(i, (rec, _, _))| (binary_hamming_distance(&q_bin, &rec.bin_blob), i))
        .collect();
    let keep = coarse_k.max(top_k).min(coarse.len());
    coarse.select_nth_unstable_by_key(keep.saturating_sub(1), |(d, _)| *d);
    coarse.truncate(keep);

    let mut exact: Vec<SearchHit> = coarse
        .into_iter()
        .map(|(_, i)| {
            let (rec, book_id, page_idx) = &entries[i];
            let sim = cosine_f32_f16(query, &rec.f16_blob) as f64;
            SearchHit {
                block_id: rec.block_id.clone(),
                book_id: book_id.clone(),
                page_idx: *page_idx,
                score: sim,
            }
        })
        .collect();
    exact.sort_by(|a, b| b.score.total_cmp(&a.score));
    exact.truncate(top_k);
    Ok(exact)
}

/// Reciprocal Rank Fusion (`k = 60.0`) merging BM25, trigram, and optional vector hits.
pub fn reciprocal_rank_fusion(lists: &[Vec<SearchHit>], top_k: usize) -> Vec<SearchHit> {
    const K: f64 = 60.0;
    let mut scores: HashMap<String, (SearchHit, f64)> = HashMap::new();
    for list in lists {
        for (rank, hit) in list.iter().enumerate() {
            let contrib = 1.0 / (K + rank as f64 + 1.0);
            scores
                .entry(hit.block_id.clone())
                .and_modify(|(_, s)| *s += contrib)
                .or_insert_with(|| (hit.clone(), contrib));
        }
    }
    let mut merged: Vec<SearchHit> = scores
        .into_values()
        .map(|(mut h, s)| {
            h.score = s;
            h
        })
        .collect();
    merged.sort_by(|a, b| b.score.total_cmp(&a.score));
    merged.truncate(top_k);
    merged
}

/// Execute tri-signal hybrid retrieval (FTS5 jieba + trigram + optional vector space scan).
pub async fn hybrid_retrieve(
    db: &DbHandle,
    book_id: Option<String>,
    query: &str,
    query_embedding: Option<(&[f32], &EmbeddingSpace)>,
    top_k: usize,
) -> Result<Vec<CitationCandidate>, RagError> {
    let fts_query = sanitize_fts_query(&tokenize_for_fts(query));
    let mut lists = Vec::new();
    if !fts_query.is_empty() {
        let fts_hits = db
            .search_blocks_fts(book_id.clone(), fts_query, top_k * 3)
            .await?;
        lists.push(fts_hits);
    }

    let trimmed = query.trim();
    if trimmed.chars().count() >= 3 {
        let tri_q = format!("\"{}\"", trimmed.replace('"', ""));
        let tri_hits = db
            .search_blocks_trigram(book_id.clone(), tri_q, top_k * 3)
            .await?;
        lists.push(tri_hits);
    }

    if let Some((q_vec, space)) = query_embedding {
        let entries = db
            .list_embeddings_for_book_space(
                book_id,
                space.model_id.clone(),
                space.dim,
                space.space_version,
            )
            .await?;
        if !entries.is_empty() {
            let vec_hits = search_vectors_two_stage(q_vec, &entries, space, top_k * 8, top_k * 3)?;
            lists.push(vec_hits);
        }
    }

    let fused = reciprocal_rank_fusion(&lists, top_k);
    let ids: Vec<String> = fused.iter().map(|h| h.block_id.clone()).collect();
    let rows = db.get_blocks_by_ids(ids).await?;
    let by_id: HashMap<String, _> = rows.into_iter().map(|r| (r.id.clone(), r)).collect();

    let mut out = Vec::new();
    for (idx, hit) in fused.into_iter().enumerate() {
        if let Some(row) = by_id.get(&hit.block_id) {
            out.push(CitationCandidate {
                ref_id: (idx + 1) as u32,
                block_id: row.id.clone(),
                book_id: row.book_id.clone(),
                page_idx: row.page_idx,
                snippet: row.text.chars().take(400).collect(),
                bbox_json: row.bbox_json.clone(),
                score: hit.score as f32,
            });
        }
    }
    Ok(out)
}

fn sanitize_fts_query(tokenized: &str) -> String {
    tokenized
        .split_whitespace()
        .filter(|t| t.chars().any(|c| c.is_alphanumeric()))
        .map(|t| format!("\"{}\"", t.replace('"', "")))
        .collect::<Vec<_>>()
        .join(" OR ")
}

/// Compact IEEE 754 `f32` -> `f16` bit conversion (zero external deps).
#[inline]
pub fn f32_to_f16_bits(val: f32) -> u16 {
    let bits = val.to_bits();
    let sign = ((bits >> 16) & 0x8000) as u16;
    let exp = ((bits >> 23) & 0xff) as i32 - 127 + 15;
    let mant = bits & 0x007f_ffff;
    if exp <= 0 {
        if exp < -10 {
            return sign;
        }
        let m = (mant | 0x0080_0000) >> (1 - exp);
        sign | ((m + 0x1000) >> 13) as u16
    } else if exp >= 31 {
        if exp == 143 && mant != 0 {
            sign | 0x7e00
        } else {
            sign | 0x7c00
        }
    } else {
        let exp_bits = (exp as u16) << 10;
        let mant_rounded = ((mant + 0x1000) >> 13) as u16;
        let combined = exp_bits + mant_rounded;
        if combined >= 0x7c00 {
            sign | 0x7c00
        } else {
            sign | combined
        }
    }
}

/// Compact IEEE 754 `f16` -> `f32` bit conversion (zero external deps).
#[inline]
pub fn f16_bits_to_f32(bits: u16) -> f32 {
    let sign = ((bits & 0x8000) as u32) << 16;
    let exp = ((bits >> 10) & 0x1f) as i32;
    let mant = (bits & 0x03ff) as u32;
    if exp == 0 {
        if mant == 0 {
            return f32::from_bits(sign);
        }
        let mut e = -1_i32;
        let mut m = mant;
        while (m & 0x0400) == 0 {
            m <<= 1;
            e -= 1;
        }
        m &= 0x03ff;
        let f_exp = ((127 - 15 + 1 + e) as u32) << 23;
        f32::from_bits(sign | f_exp | (m << 13))
    } else if exp == 31 {
        f32::from_bits(sign | 0x7f80_0000 | (mant << 13))
    } else {
        let f_exp = ((exp - 15 + 127) as u32) << 23;
        f32::from_bits(sign | f_exp | (mant << 13))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn f16_round_trip_and_two_stage_search() {
        for x in [-1.5_f32, -0.0, 0.0, 0.125, 0.5, 1.0, 3.25] {
            let decoded = f16_bits_to_f32(f32_to_f16_bits(x));
            assert!((decoded - x).abs() < 1e-3, "x={x}, decoded={decoded}");
        }

        let space = EmbeddingSpace {
            model_id: "embeddinggemma-2".into(),
            dim: 4,
            space_version: 1,
        };
        let (f1, b1) = encode_vector_f16_and_binary(&[1.0, 0.0, 0.0, 0.0]);
        let (f2, b2) = encode_vector_f16_and_binary(&[0.0, 1.0, 0.0, 0.0]);
        let entries = vec![
            (
                EmbeddingRecord {
                    block_id: "blk1".into(),
                    embedding_model_id: "embeddinggemma-2".into(),
                    dim: 4,
                    space_version: 1,
                    f16_blob: f1,
                    bin_blob: b1,
                },
                "bk1".into(),
                0,
            ),
            (
                EmbeddingRecord {
                    block_id: "blk2".into(),
                    embedding_model_id: "embeddinggemma-2".into(),
                    dim: 4,
                    space_version: 1,
                    f16_blob: f2,
                    bin_blob: b2,
                },
                "bk1".into(),
                1,
            ),
        ];

        let hits =
            search_vectors_two_stage(&[0.95, 0.05, 0.0, 0.0], &entries, &space, 2, 1).unwrap();
        assert_eq!(hits[0].block_id, "blk1");

        let wrong_space = EmbeddingSpace {
            model_id: "qwen3-embedding-0.6b".into(),
            dim: 4,
            space_version: 1,
        };
        assert!(matches!(
            search_vectors_two_stage(&[1.0, 0.0, 0.0, 0.0], &entries, &wrong_space, 2, 1),
            Err(RagError::SpaceMismatch { .. })
        ));
    }

    #[test]
    fn validate_citations_strips_out_of_range_refs() {
        let allowed: HashSet<u32> = [1, 3].into_iter().collect();
        let res = validate_citations("结论如前所述[1]，另见[2]与[3]以及[99]。", &allowed);
        assert_eq!(res.sanitized_text, "结论如前所述[1]，另见与[3]以及。");
        assert_eq!(res.valid_refs, vec![1, 3]);
        assert_eq!(res.invalid_refs, vec![2, 99]);
    }

    #[test]
    fn validate_citations_preserves_code_math_and_index_brackets() {
        let allowed: HashSet<u32> = [1].into_iter().collect();
        let text = concat!(
            "读取 arr[0] 和 dp[1] 以及 vec_a[2]，参考 `nums[9]` 与公式 $a[2]+b[5]$，",
            "还有 $$c[8]$$ 和 ```rs\nlet v = x[7];\n```，但 Theorem[9] 与结论[2] 与见 [4] 须剥离[1]。"
        );
        let res = validate_citations(text, &allowed);
        assert!(res.sanitized_text.contains("arr[0]"));
        assert!(res.sanitized_text.contains("dp[1]"));
        assert!(res.sanitized_text.contains("vec_a[2]"));
        assert!(res.sanitized_text.contains("`nums[9]`"));
        assert!(res.sanitized_text.contains("$a[2]+b[5]$"));
        assert!(res.sanitized_text.contains("$$c[8]$$"));
        assert!(res.sanitized_text.contains("x[7]"));
        assert!(!res.sanitized_text.contains("Theorem[9]"));
        assert!(!res.sanitized_text.contains("结论[2]"));
        assert!(!res.sanitized_text.contains("[4]"));
        assert!(res.sanitized_text.contains("须剥离[1]。"));
        assert_eq!(res.valid_refs, vec![1]);
        assert_eq!(res.invalid_refs, vec![9, 2, 4]);
    }

    #[test]
    fn f32_to_f16_bits_carries_exponent_and_overflows_to_inf() {
        // exp_f16=15 (unbiased 0), mant=0x007f_f800 -> rounds up across mantissa into 2.0 (0x4000)
        let almost_two = f32::from_bits((127_u32 << 23) | 0x007f_f800);
        assert_eq!(f32_to_f16_bits(almost_two), 0x4000);
        assert_eq!(f16_bits_to_f32(f32_to_f16_bits(almost_two)), 2.0);

        // Max normal f16 is 65504.0 (0x7bff); 65536.0 or 65520.0 overflows to +inf (0x7c00)
        let overflow_pos = f32::from_bits(((127 + 15) << 23) | 0x007f_f000);
        assert_eq!(f32_to_f16_bits(overflow_pos), 0x7c00);
        assert_eq!(f32_to_f16_bits(-overflow_pos), 0xfc00);
        assert_eq!(f32_to_f16_bits(65504.0), 0x7bff);
        assert_eq!(f32_to_f16_bits(f32::NAN) & 0x7c00, 0x7c00);
        assert_ne!(f32_to_f16_bits(f32::NAN) & 0x03ff, 0);
    }

    #[test]
    fn jieba_tokenizes_chinese_text_lazily() {
        let tok = tokenize_for_fts("深度学习与注意力机制优化");
        assert!(tok.contains("深度") && tok.contains("注意力"));
    }
}

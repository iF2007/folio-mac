use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;

use jieba_rs::Jieba;
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::core::db::{
    get_blocks_by_ids_conn, get_embedding_f16_by_ids_conn, list_embedding_bins_conn,
    query_fts_conn, DbError, DbHandle, EmbeddingRecord, SearchHit,
};

/// Lazy-initialized `jieba-rs` tokenizer so app cold start pays zero dictionary load cost.
static JIEBA: OnceLock<Jieba> = OnceLock::new();
/// Lazy-initialized 256 KiB IEEE 754 `f16 -> f32` lookup table (L2-cache resident).
static F16_LUT: OnceLock<Box<[f32; 65_536]>> = OnceLock::new();

#[inline]
fn f16_lut() -> &'static [f32; 65_536] {
    F16_LUT.get_or_init(|| {
        let mut table = Box::new([0.0_f32; 65_536]);
        for (bits, slot) in table.iter_mut().enumerate() {
            *slot = f16_bits_to_f32(bits as u16);
        }
        table
    })
}

pub fn tokenize_for_fts(text: &str) -> String {
    let jieba = JIEBA.get_or_init(Jieba::new);
    let mut out = String::with_capacity(text.len() + text.len() / 2);
    for tok in jieba.cut_for_search(text, true) {
        let w = tok.word.trim();
        if !w.is_empty() {
            if !out.is_empty() {
                out.push(' ');
            }
            out.push_str(w);
        }
    }
    out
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

fn is_code_index_prefix(bytes: &[u8], pos: usize) -> bool {
    let is_ident = |b: u8| b.is_ascii_alphanumeric() || b == b'_';
    if pos == 0 || !is_ident(bytes[pos - 1]) {
        return false;
    }
    let mut start = pos - 1;
    while start > 0 && is_ident(bytes[start - 1]) {
        start -= 1;
    }
    let ident = &bytes[start..pos];
    // Keep lowercase/underscore/mixed/numeric identifiers (`arr[0]`, `myArr[1]`, `v2[0]`).
    ident[0].is_ascii_lowercase()
        || ident[0] == b'_'
        || ident.iter().any(|&b| b == b'_' || b.is_ascii_digit())
}

fn find_delim_end(text: &str, i: usize, open_len: usize, close: &str) -> Option<usize> {
    text[i + open_len..]
        .find(close)
        .map(|r| i + open_len + r + close.len())
}

fn compute_protected_ranges(text: &str) -> Vec<(usize, usize)> {
    let bytes = text.as_bytes();
    let (mut ranges, mut i) = (Vec::new(), 0);
    while i < bytes.len() {
        if bytes[i] == b'`' && text[i..].starts_with("```") {
            let end = find_delim_end(text, i, 3, "```").unwrap_or(bytes.len());
            ranges.push((i, end));
            i = end;
            continue;
        }
        if bytes[i] == b'`' {
            let ticks = bytes[i..].iter().take_while(|&&b| b == b'`').count();
            let needle = &text[i..i + ticks];
            let mut search = i + ticks;
            let matched = loop {
                let Some(rel) = text[search..].find(needle) else {
                    break None;
                };
                let pos = search + rel;
                if (pos == 0 || bytes[pos - 1] != b'`') && bytes.get(pos + ticks) != Some(&b'`') {
                    break Some(pos + ticks);
                }
                search = pos + 1;
            };
            if let Some(end) = matched {
                ranges.push((i, end));
                i = end;
            } else {
                i += ticks;
            }
            continue;
        }
        let delim = match (bytes[i], bytes.get(i + 1).copied()) {
            (b'\\', Some(b'$')) => {
                i += 2;
                continue;
            }
            (b'\\', Some(b'[')) => find_delim_end(text, i, 2, "\\]"),
            (b'\\', Some(b'(')) => find_delim_end(text, i, 2, "\\)"),
            (b'$', Some(b'$')) => find_delim_end(text, i, 2, "$$"),
            (b'$', Some(n)) if !n.is_ascii_whitespace() => {
                let mut j = i + 1;
                let mut end = None;
                while j < bytes.len() && bytes[j] != b'\n' {
                    if bytes[j] == b'\\' {
                        j += 2;
                        continue;
                    }
                    if bytes[j] == b'$' {
                        if j > i + 1 && !bytes[j - 1].is_ascii_whitespace() {
                            end = Some(j + 1);
                        }
                        break;
                    }
                    j += 1;
                }
                end
            }
            _ => None,
        };
        if let Some(end) = delim {
            ranges.push((i, end));
            i = end;
            continue;
        }
        i += text[i..].chars().next().map_or(1, char::len_utf8);
    }
    ranges
}

/// Encode an `f32` vector into little-endian IEEE 754 `f16` bytes + sign-bit binary blob.
pub fn encode_vector_f16_and_binary(vec: &[f32]) -> (Vec<u8>, Vec<u8>) {
    let mut f16_blob = Vec::with_capacity(vec.len() * 2);
    let mut bin_blob = vec![0u8; vec.len().div_ceil(8)];
    for (i, &v) in vec.iter().enumerate() {
        f16_blob.extend_from_slice(&f32_to_f16_bits(v).to_le_bytes());
        if v >= 0.0 {
            bin_blob[i / 8] |= 1 << (i % 8);
        }
    }
    (f16_blob, bin_blob)
}

#[inline]
fn encode_binary_sign_bits(vec: &[f32]) -> Vec<u8> {
    let mut out = vec![0u8; vec.len().div_ceil(8)];
    for (byte, chunk) in out.iter_mut().zip(vec.chunks(8)) {
        *byte = chunk
            .iter()
            .enumerate()
            .fold(0u8, |acc, (b, &v)| acc | (u8::from(v >= 0.0) << b));
    }
    out
}

/// Compute Hamming distance between two sign-bit vectors via 64-bit XOR + POPCNT.
#[inline]
pub fn binary_hamming_distance(a: &[u8], b: &[u8]) -> u32 {
    let n = a.len().min(b.len());
    let (ac, ar) = a[..n].as_chunks::<8>();
    let (bc, br) = b[..n].as_chunks::<8>();
    ac.iter()
        .zip(bc.iter())
        .map(|(xa, xb)| (u64::from_ne_bytes(*xa) ^ u64::from_ne_bytes(*xb)).count_ones())
        .sum::<u32>()
        + ar.iter()
            .zip(br.iter())
            .map(|(xa, xb)| (xa ^ xb).count_ones())
            .sum::<u32>()
}

#[inline]
fn prepare_query_for_cosine(query: &[f32]) -> Option<(Cow<'_, [f32]>, f64)> {
    if query.is_empty() {
        return None;
    }
    let (mut max_abs, mut norm_q) = (0.0_f32, 0.0_f64);
    for &q in query {
        if !q.is_finite() {
            return None;
        }
        max_abs = max_abs.max(q.abs());
        norm_q += f64::from(q) * f64::from(q);
    }
    if max_abs == 0.0 || !norm_q.is_finite() || norm_q <= 0.0 {
        return None;
    }
    if (1e-15_f32..=1e15_f32).contains(&max_abs) {
        return (norm_q > 1e-16).then_some((Cow::Borrowed(query), norm_q));
    }
    let inv = 1.0_f64 / f64::from(max_abs);
    let mut scaled_norm = 0.0_f64;
    let scaled: Vec<f32> = query
        .iter()
        .map(|&q| {
            let s = (f64::from(q) * inv) as f32;
            scaled_norm += f64::from(s) * f64::from(s);
            s
        })
        .collect();
    (scaled_norm.is_finite() && scaled_norm > 1e-16).then_some((Cow::Owned(scaled), scaled_norm))
}

#[inline]
fn cosine_f32_f16_with_norm_q(
    query: &[f32],
    norm_q: f64,
    f16_blob: &[u8],
    lut: &[f32; 65_536],
) -> f32 {
    if query.is_empty()
        || f16_blob.len() != query.len() * 2
        || !(norm_q.is_finite() && norm_q > 1e-16)
    {
        return 0.0;
    }
    let (mut dot0, mut dot1, mut dot2, mut dot3) = (0.0_f32, 0.0_f32, 0.0_f32, 0.0_f32);
    let (mut nd0, mut nd1, mut nd2, mut nd3) = (0.0_f32, 0.0_f32, 0.0_f32, 0.0_f32);
    let (q_chunks, q_rem) = query.as_chunks::<4>();
    let (b_chunks, b_rem) = f16_blob.as_chunks::<8>();
    for (qc, bc) in q_chunks.iter().zip(b_chunks.iter()) {
        let d0 = lut[u16::from_le_bytes([bc[0], bc[1]]) as usize];
        let d1 = lut[u16::from_le_bytes([bc[2], bc[3]]) as usize];
        let d2 = lut[u16::from_le_bytes([bc[4], bc[5]]) as usize];
        let d3 = lut[u16::from_le_bytes([bc[6], bc[7]]) as usize];
        dot0 += qc[0] * d0;
        dot1 += qc[1] * d1;
        dot2 += qc[2] * d2;
        dot3 += qc[3] * d3;
        nd0 += d0 * d0;
        nd1 += d1 * d1;
        nd2 += d2 * d2;
        nd3 += d3 * d3;
    }
    let (mut dot, mut norm_d) = ((dot0 + dot1) + (dot2 + dot3), (nd0 + nd1) + (nd2 + nd3));
    for (&q, pair) in q_rem.iter().zip(b_rem.as_chunks::<2>().0) {
        let d = lut[u16::from_le_bytes(*pair) as usize];
        dot += q * d;
        norm_d += d * d;
    }
    let denom = (norm_q * f64::from(norm_d)).sqrt();
    if !(denom.is_finite() && denom > 1e-8) {
        return 0.0;
    }
    let score = f64::from(dot) / denom;
    if score.is_finite() {
        score as f32
    } else {
        0.0
    }
}

pub fn cosine_f32_f16(query: &[f32], f16_blob: &[u8]) -> f32 {
    prepare_query_for_cosine(query).map_or(0.0, |(p, n)| {
        cosine_f32_f16_with_norm_q(&p, n, f16_blob, f16_lut())
    })
}

fn check_query_dim(len: usize, expected: u32) -> Result<(), RagError> {
    (len as u32 == expected)
        .then_some(())
        .ok_or_else(|| RagError::InvalidDimension(format!("查询向量维度 {len} != 期望 {expected}")))
}

fn select_coarse_indices(coarse: &mut Vec<(u32, u32)>, keep: usize) {
    let keep = keep.min(coarse.len());
    if keep > 0 && keep < coarse.len() {
        coarse.select_nth_unstable_by_key(keep - 1, |&(d, _)| d);
    }
    coarse.truncate(keep);
}

fn sort_truncate_hits(hits: &mut Vec<SearchHit>, top_k: usize) {
    hits.sort_by(|a, b| b.score.total_cmp(&a.score));
    hits.truncate(top_k);
}

/// Two-stage exact vector search: binary XOR+POPCNT coarse filter, then exact `f16` cosine.
pub fn search_vectors_two_stage(
    query: &[f32],
    entries: &[(EmbeddingRecord, String, u32)],
    expected_space: &EmbeddingSpace,
    coarse_k: usize,
    top_k: usize,
) -> Result<Vec<SearchHit>, RagError> {
    check_query_dim(query.len(), expected_space.dim)?;
    if entries.is_empty() || query.iter().any(|q| !q.is_finite()) {
        return Ok(Vec::new());
    }
    let q_bin = encode_binary_sign_bits(query);
    let mut coarse: Vec<(u32, u32)> = Vec::with_capacity(entries.len());
    for (i, (rec, _, _)) in entries.iter().enumerate() {
        if rec.dim != expected_space.dim
            || rec.space_version != expected_space.space_version
            || rec.embedding_model_id != expected_space.model_id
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
        coarse.push((binary_hamming_distance(&q_bin, &rec.bin_blob), i as u32));
    }
    select_coarse_indices(&mut coarse, coarse_k.max(top_k));
    let Some((prepared, norm_q)) = prepare_query_for_cosine(query) else {
        return Ok(Vec::new());
    };
    let lut = f16_lut();
    let mut exact: Vec<SearchHit> = coarse
        .into_iter()
        .map(|(_, i)| {
            let (rec, book_id, page_idx) = &entries[i as usize];
            SearchHit {
                block_id: rec.block_id.clone(),
                book_id: book_id.clone(),
                page_idx: *page_idx,
                score: cosine_f32_f16_with_norm_q(&prepared, norm_q, &rec.f16_blob, lut) as f64,
            }
        })
        .collect();
    sort_truncate_hits(&mut exact, top_k);
    Ok(exact)
}

/// Reciprocal Rank Fusion (`k = 60.0`) merging BM25, trigram, and optional vector hits.
pub fn reciprocal_rank_fusion(lists: &[Vec<SearchHit>], top_k: usize) -> Vec<SearchHit> {
    let mut scores: HashMap<String, (SearchHit, f64)> = HashMap::new();
    for list in lists {
        for (rank, hit) in list.iter().enumerate() {
            let contrib = 1.0 / (60.0 + rank as f64 + 1.0);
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
    sort_truncate_hits(&mut merged, top_k);
    merged
}

/// Tri-signal hybrid retrieval (FTS5 jieba + trigram + optional two-stage vector scan)
/// inside a single DB actor round-trip with binary-first vector loading.
pub async fn hybrid_retrieve(
    db: &DbHandle,
    book_id: Option<String>,
    query: &str,
    query_embedding: Option<(&[f32], &EmbeddingSpace)>,
    top_k: usize,
) -> Result<Vec<CitationCandidate>, RagError> {
    if let Some((q_vec, space)) = query_embedding {
        check_query_dim(q_vec.len(), space.dim)?;
    }
    let fts_query = sanitize_fts_query(&tokenize_for_fts(query));
    let trimmed = query.trim();
    let tri_query =
        (trimmed.chars().count() >= 3).then(|| format!("\"{}\"", trimmed.replace('"', "")));
    let emb_plan = query_embedding.and_then(|(q_vec, space)| {
        let (prepared, norm_q) = prepare_query_for_cosine(q_vec)?;
        let q_bin = encode_binary_sign_bits(&prepared);
        Some((prepared.into_owned(), q_bin, norm_q, space.clone()))
    });

    Ok(db
        .call(move |conn| {
            let mut lists = Vec::with_capacity(3);
            for (is_fts, q) in [
                (true, Some(fts_query).filter(|s| !s.is_empty())),
                (false, tri_query),
            ] {
                if let Some(q) = q {
                    lists.push(query_fts_conn(
                        conn,
                        is_fts,
                        book_id.as_deref(),
                        &q,
                        top_k * 3,
                    )?);
                }
            }
            if let Some((q_vec, q_bin, norm_q, space)) = emb_plan {
                let bins = list_embedding_bins_conn(
                    conn,
                    book_id.as_deref(),
                    &space.model_id,
                    space.dim,
                    space.space_version,
                )?;
                if !bins.is_empty() {
                    let vec_top_k = top_k * 3;
                    let mut coarse: Vec<(u32, u32)> = bins
                        .iter()
                        .enumerate()
                        .map(|(i, (_, b, _, _))| (binary_hamming_distance(&q_bin, b), i as u32))
                        .collect();
                    select_coarse_indices(&mut coarse, (top_k * 8).max(vec_top_k));
                    let ids: Vec<&str> = coarse
                        .iter()
                        .map(|&(_, i)| bins[i as usize].0.as_str())
                        .collect();
                    let f16_map = get_embedding_f16_by_ids_conn(
                        conn,
                        &ids,
                        &space.model_id,
                        space.dim,
                        space.space_version,
                    )?;
                    let lut = f16_lut();
                    let mut vec_hits: Vec<SearchHit> = coarse
                        .into_iter()
                        .filter_map(|(_, i)| {
                            let (ref blk, _, ref bid, page_idx) = bins[i as usize];
                            let blob = f16_map.get(blk)?;
                            Some(SearchHit {
                                block_id: blk.clone(),
                                book_id: bid.clone(),
                                page_idx,
                                score: cosine_f32_f16_with_norm_q(&q_vec, norm_q, blob, lut) as f64,
                            })
                        })
                        .collect();
                    sort_truncate_hits(&mut vec_hits, vec_top_k);
                    lists.push(vec_hits);
                }
            }
            let fused = reciprocal_rank_fusion(&lists, top_k);
            let ids: Vec<String> = fused.iter().map(|h| h.block_id.clone()).collect();
            let mut by_id: HashMap<String, _> = get_blocks_by_ids_conn(conn, &ids)?
                .into_iter()
                .map(|r| (r.id.clone(), r))
                .collect();
            Ok(fused
                .into_iter()
                .enumerate()
                .filter_map(|(idx, hit)| {
                    let r = by_id.remove(&hit.block_id)?;
                    Some(CitationCandidate {
                        ref_id: (idx + 1) as u32,
                        block_id: r.id,
                        book_id: r.book_id,
                        page_idx: r.page_idx,
                        snippet: r.text.chars().take(400).collect(),
                        bbox_json: r.bbox_json,
                        score: hit.score as f32,
                    })
                })
                .collect())
        })
        .await?)
}

fn sanitize_fts_query(tokenized: &str) -> String {
    tokenized
        .split_whitespace()
        .filter(|t| t.chars().any(|c| c.is_alphanumeric()))
        .map(|t| format!("\"{}\"", t.replace('"', "")))
        .collect::<Vec<_>>()
        .join(" OR ")
}

/// Compact IEEE 754 `f32` -> `f16` bit conversion.
#[inline]
pub fn f32_to_f16_bits(val: f32) -> u16 {
    let bits = val.to_bits();
    let (sign, exp, mant) = (
        ((bits >> 16) & 0x8000) as u16,
        ((bits >> 23) & 0xff) as i32 - 127 + 15,
        bits & 0x007f_ffff,
    );
    if exp <= 0 {
        if exp < -10 {
            return sign;
        }
        sign | ((((mant | 0x0080_0000) >> (1 - exp)) + 0x1000) >> 13) as u16
    } else if exp >= 31 {
        sign | if exp == 143 && mant != 0 {
            0x7e00
        } else {
            0x7c00
        }
    } else {
        let combined = ((exp as u16) << 10) + ((mant + 0x1000) >> 13) as u16;
        sign | combined.min(0x7c00)
    }
}

/// Compact IEEE 754 `f16` -> `f32` bit conversion.
#[inline]
pub fn f16_bits_to_f32(bits: u16) -> f32 {
    let (sign, exp, mut mant) = (
        ((bits & 0x8000) as u32) << 16,
        ((bits >> 10) & 0x1f) as i32,
        (bits & 0x03ff) as u32,
    );
    if exp == 0 {
        if mant == 0 {
            return f32::from_bits(sign);
        }
        let mut e = -1_i32;
        while (mant & 0x0400) == 0 {
            mant <<= 1;
            e -= 1;
        }
        f32::from_bits(sign | (((127 - 15 + 1 + e) as u32) << 23) | ((mant & 0x03ff) << 13))
    } else if exp == 31 {
        f32::from_bits(sign | 0x7f80_0000 | (mant << 13))
    } else {
        f32::from_bits(sign | (((exp - 15 + 127) as u32) << 23) | (mant << 13))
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

    #[test]
    fn cosine_and_vector_search_resist_nan_inf_large_vectors_and_corrupt_f16() {
        let space = EmbeddingSpace {
            model_id: "embeddinggemma-2".into(),
            dim: 4,
            space_version: 1,
        };
        let (f_good, b_good) = encode_vector_f16_and_binary(&[1.0, 1.0, 0.0, 0.0]);
        let (f_ortho, b_ortho) = encode_vector_f16_and_binary(&[0.0, 0.0, 1.0, 1.0]);
        // Corrupt stored f16 vectors containing NaN (0x7e00) and +Inf (0x7c00)
        let f_nan: Vec<u8> = [0x7e00_u16, 0x3c00, 0x0000, 0x0000]
            .iter()
            .flat_map(|b| b.to_le_bytes())
            .collect();
        let f_inf: Vec<u8> = [0x7c00_u16, 0x3c00, 0x0000, 0x0000]
            .iter()
            .flat_map(|b| b.to_le_bytes())
            .collect();

        let entries = vec![
            (
                EmbeddingRecord {
                    block_id: "blk_nan".into(),
                    embedding_model_id: space.model_id.clone(),
                    dim: 4,
                    space_version: 1,
                    f16_blob: f_nan.clone(),
                    bin_blob: b_good.clone(),
                },
                "bk1".into(),
                0,
            ),
            (
                EmbeddingRecord {
                    block_id: "blk_inf".into(),
                    embedding_model_id: space.model_id.clone(),
                    dim: 4,
                    space_version: 1,
                    f16_blob: f_inf.clone(),
                    bin_blob: b_good.clone(),
                },
                "bk1".into(),
                1,
            ),
            (
                EmbeddingRecord {
                    block_id: "blk_good".into(),
                    embedding_model_id: space.model_id.clone(),
                    dim: 4,
                    space_version: 1,
                    f16_blob: f_good.clone(),
                    bin_blob: b_good,
                },
                "bk1".into(),
                2,
            ),
            (
                EmbeddingRecord {
                    block_id: "blk_ortho".into(),
                    embedding_model_id: space.model_id.clone(),
                    dim: 4,
                    space_version: 1,
                    f16_blob: f_ortho,
                    bin_blob: b_ortho,
                },
                "bk1".into(),
                3,
            ),
        ];

        // 1. Query with NaN or Inf must return empty vector hits and 0.0 cosine
        assert_eq!(cosine_f32_f16(&[f32::NAN, 1.0, 0.0, 0.0], &f_good), 0.0);
        assert_eq!(
            cosine_f32_f16(&[f32::INFINITY, 1.0, 0.0, 0.0], &f_good),
            0.0
        );
        assert!(
            search_vectors_two_stage(&[f32::NAN, 1.0, 0.0, 0.0], &entries, &space, 4, 2)
                .unwrap()
                .is_empty()
        );
        assert!(
            search_vectors_two_stage(&[f32::INFINITY, 0.0, 0.0, 0.0], &entries, &space, 4, 2)
                .unwrap()
                .is_empty()
        );

        // 2. Large finite query [1e20, 1e20, 0, 0] must NOT overflow f32 or lose Top-1
        let large_q = [1e20_f32, 1e20, 0.0, 0.0];
        let sim = cosine_f32_f16(&large_q, &f_good);
        assert!(sim.is_finite() && (sim - 1.0).abs() < 1e-3, "sim={sim}");
        let hits = search_vectors_two_stage(&large_q, &entries, &space, 4, 4).unwrap();
        assert_eq!(hits[0].block_id, "blk_good");
        assert!(hits.iter().all(|h| h.score.is_finite()));

        // 3. Corrupt stored f16 NaN/Inf vectors score 0.0 and never hijack Top-1
        assert_eq!(cosine_f32_f16(&[1.0, 1.0, 0.0, 0.0], &f_nan), 0.0);
        assert_eq!(cosine_f32_f16(&[1.0, 1.0, 0.0, 0.0], &f_inf), 0.0);
        let hits_normal =
            search_vectors_two_stage(&[1.0, 1.0, 0.0, 0.0], &entries, &space, 4, 4).unwrap();
        assert_eq!(hits_normal[0].block_id, "blk_good");
        assert!(hits_normal.iter().all(|h| h.score.is_finite()));
    }

    #[tokio::test]
    async fn hybrid_retrieve_ignores_non_finite_query_embedding_without_nan_scores() {
        use crate::core::db::{BookRecord, ParsedBlockRow};
        let db = DbHandle::open_in_memory().unwrap();
        db.upsert_book(BookRecord {
            id: "bk_nan".into(),
            title: "Nan Test".into(),
            authors_json: "[]".into(),
            file_path: "/tmp/nan.pdf".into(),
            file_sha256: "e".repeat(64),
            file_format: "pdf".into(),
            page_count: 1,
            last_page_idx: 0,
            parse_tier: "standard".into(),
            parse_mode: "auto".into(),
            engine_id: None,
            added_at: 1,
            updated_at: 1,
        })
        .await
        .unwrap();
        db.replace_page_blocks(
            "bk_nan".into(),
            0,
            vec![ParsedBlockRow {
                id: "b1".into(),
                book_id: "bk_nan".into(),
                page_idx: 0,
                block_index: 0,
                block_type: "text".into(),
                bbox_json: "{}".into(),
                text: "注意力机制优化".into(),
                tokenized_text: tokenize_for_fts("注意力机制优化"),
                content_html: None,
                latex: None,
                image_path: None,
                level: None,
                rotation_deg: 0.0,
            }],
        )
        .await
        .unwrap();
        let (f16_blob, bin_blob) = encode_vector_f16_and_binary(&[1.0, 0.0, 0.0, 0.0]);
        db.put_embeddings(vec![EmbeddingRecord {
            block_id: "b1".into(),
            embedding_model_id: "m".into(),
            dim: 4,
            space_version: 1,
            f16_blob,
            bin_blob,
        }])
        .await
        .unwrap();
        let space = EmbeddingSpace {
            model_id: "m".into(),
            dim: 4,
            space_version: 1,
        };
        let nan_q = [f32::NAN, 0.0, 0.0, 0.0];
        let hits = hybrid_retrieve(
            &db,
            Some("bk_nan".into()),
            "nonexistent_token_xyz",
            Some((&nan_q, &space)),
            5,
        )
        .await
        .unwrap();
        assert!(hits.is_empty());

        let inf_q = [f32::INFINITY, 0.0, 0.0, 0.0];
        let fts_hits = hybrid_retrieve(
            &db,
            Some("bk_nan".into()),
            "注意力机制",
            Some((&inf_q, &space)),
            5,
        )
        .await
        .unwrap();
        assert!(!fts_hits.is_empty());
        assert!(fts_hits.iter().all(|h| h.score.is_finite()));
    }
}

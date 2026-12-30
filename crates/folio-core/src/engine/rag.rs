use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::core::db::{
    get_embedding_f16_by_ids_conn, list_embedding_bins_conn, query_fts_conn, query_in_chunks,
    DbError, DbHandle, EmbeddingRecord, SearchHit,
};

/// Lazy-initialized 256 KiB IEEE 754 `f16 -> f32` lookup table (L2-cache resident).
static F16_LUT: OnceLock<Box<[f32; 65_536]>> = OnceLock::new();
const CITATION_CHARS: usize = 400;

#[inline]
fn f16_lut() -> &'static [f32; 65_536] {
    F16_LUT.get_or_init(|| {
        let mut t = Box::new([0.0_f32; 65_536]);
        for (bits, slot) in t.iter_mut().enumerate() {
            *slot = f16_bits_to_f32(bits as u16);
        }
        t
    })
}

#[inline]
fn is_cjk(c: char) -> bool {
    matches!(c as u32, 0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xF900..=0xFAFF | 0x20000..=0x2EBEF)
}

fn push_tok(out: &mut String, tok: &str) {
    if !tok.is_empty() {
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(tok);
    }
}

fn push_word_with_subgrams(out: &mut String, word: &str) {
    let w = word.trim();
    if w.is_empty() {
        return;
    }
    if w.chars().all(is_cjk) {
        let chars: Vec<_> = w.char_indices().collect();
        if chars.len() >= 3 {
            for win in chars.windows(2) {
                push_tok(out, &w[win[0].0..win[1].0 + win[1].1.len_utf8()]);
            }
        }
    }
    push_tok(out, w);
}

#[cfg(target_os = "macos")]
fn tokenize_native_macos(text: &str) -> Option<String> {
    type Ptr = *const std::ffi::c_void;
    #[repr(C)]
    #[derive(Clone, Copy)]
    struct CfRange {
        location: isize,
        length: isize,
    }
    struct CfGuard(Ptr);
    impl Drop for CfGuard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe { CFRelease(self.0) };
            }
        }
    }
    #[link(name = "CoreFoundation", kind = "framework")]
    extern "C" {
        fn CFStringCreateWithBytes(a: Ptr, b: *const u8, n: isize, enc: u32, ext: u8) -> Ptr;
        fn CFStringGetLength(s: Ptr) -> isize;
        fn CFStringTokenizerCreate(a: Ptr, s: Ptr, r: CfRange, o: usize, l: Ptr) -> Ptr;
        fn CFStringTokenizerAdvanceToNextToken(t: Ptr) -> usize;
        fn CFStringTokenizerGetCurrentTokenRange(t: Ptr) -> CfRange;
        fn CFRelease(cf: Ptr);
    }
    let cf_str = CfGuard(unsafe {
        CFStringCreateWithBytes(
            std::ptr::null(),
            text.as_ptr(),
            text.len() as isize,
            0x0800_0100,
            0,
        )
    });
    if cf_str.0.is_null() {
        return None;
    }
    let range = CfRange {
        location: 0,
        length: unsafe { CFStringGetLength(cf_str.0) },
    };
    let tok = CfGuard(unsafe {
        CFStringTokenizerCreate(std::ptr::null(), cf_str.0, range, 0, std::ptr::null())
    });
    if tok.0.is_null() {
        return None;
    }
    let (mut out, mut chars, mut cur_u16) = (
        String::with_capacity(text.len() * 3 / 2),
        text.char_indices().peekable(),
        0usize,
    );
    let advance = |target: usize,
                   it: &mut std::iter::Peekable<std::str::CharIndices<'_>>,
                   pos: &mut usize| {
        while *pos < target {
            match it.next() {
                Some((_, ch)) => *pos += ch.len_utf16(),
                None => return text.len(),
            }
        }
        it.peek().map_or(text.len(), |&(b, _)| b)
    };
    while unsafe { CFStringTokenizerAdvanceToNextToken(tok.0) } != 0 {
        let r = unsafe { CFStringTokenizerGetCurrentTokenRange(tok.0) };
        if r.location >= 0 && r.length > 0 {
            let (s, e) = (
                advance(r.location as usize, &mut chars, &mut cur_u16),
                advance((r.location + r.length) as usize, &mut chars, &mut cur_u16),
            );
            if let Some(word) = text.get(s..e) {
                push_word_with_subgrams(&mut out, word);
            }
        }
    }
    Some(out)
}

#[cfg(not(target_os = "macos"))]
fn tokenize_fallback(text: &str) -> String {
    let (mut out, mut ascii_start, mut prev_cjk) =
        (String::with_capacity(text.len() * 3 / 2), None, None);
    for (i, ch) in text.char_indices() {
        if ch.is_ascii_alphanumeric() || ch == '_' {
            ascii_start.get_or_insert(i);
            prev_cjk = None;
            continue;
        }
        if let Some(s) = ascii_start.take() {
            push_tok(&mut out, &text[s..i]);
        }
        if is_cjk(ch) {
            let end = i + ch.len_utf8();
            if let Some(ps) = prev_cjk {
                push_tok(&mut out, &text[ps..end]);
            }
            push_tok(&mut out, &text[i..end]);
            prev_cjk = Some(i);
        } else {
            prev_cjk = None;
        }
    }
    if let Some(s) = ascii_start {
        push_tok(&mut out, &text[s..]);
    }
    out
}

pub fn tokenize_for_fts(text: &str) -> String {
    if text.is_empty() {
        return String::new();
    }
    #[cfg(target_os = "macos")]
    {
        tokenize_native_macos(text)
            .unwrap_or_else(|| text.split_whitespace().collect::<Vec<_>>().join(" "))
    }
    #[cfg(not(target_os = "macos"))]
    {
        tokenize_fallback(text)
    }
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

/// Hard-validate `[n]` citations while preserving code, math, and index brackets (`arr[0]`).
pub fn validate_citations(text: &str, allowed_ids: &HashSet<u32>) -> CitationValidationResult {
    let (mut sanitized, mut valid_refs, mut invalid_refs) =
        (String::with_capacity(text.len()), Vec::new(), Vec::new());
    let (mut seen_valid, mut seen_invalid) = (HashSet::new(), HashSet::new());
    let protected = compute_protected_ranges(text);
    let (bytes, mut prot_idx, mut i) = (text.as_bytes(), 0usize, 0usize);
    while i < bytes.len() {
        while protected.get(prot_idx).is_some_and(|p| p.1 <= i) {
            prot_idx += 1;
        }
        if let Some(&(_, end)) = protected.get(prot_idx).filter(|p| i >= p.0) {
            sanitized.push_str(&text[i..end]);
            i = end;
            continue;
        }
        if bytes[i] == b'[' && !is_code_index_prefix(bytes, i) {
            let mut j = i + 1;
            while j < bytes.len() && bytes[j].is_ascii_digit() {
                j += 1;
            }
            if j > i + 1 && bytes.get(j) == Some(&b']') {
                if let Ok(id) = text[i + 1..j].parse::<u32>() {
                    if allowed_ids.contains(&id) {
                        sanitized.push_str(&text[i..=j]);
                        if seen_valid.insert(id) {
                            valid_refs.push(id)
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
    let (bytes, mut ranges, mut i) = (text.as_bytes(), Vec::new(), 0);
    while i < bytes.len() {
        if text[i..].starts_with("```") {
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
            match matched {
                Some(end) => {
                    ranges.push((i, end));
                    i = end;
                }
                None => i += ticks,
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
                let (mut j, mut end) = (i + 1, None);
                while j < bytes.len() && bytes[j] != b'\n' {
                    if bytes[j] == b'\\' {
                        j += 2;
                        continue;
                    }
                    if bytes[j] == b'$' {
                        end = (j > i + 1 && !bytes[j - 1].is_ascii_whitespace()).then_some(j + 1);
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
    let f16_blob: Vec<u8> = vec
        .iter()
        .flat_map(|&v| f32_to_f16_bits(v).to_le_bytes())
        .collect();
    (f16_blob, encode_binary_sign_bits(vec))
}

#[inline]
fn encode_binary_sign_bits(vec: &[f32]) -> Vec<u8> {
    vec.chunks(8)
        .map(|chunk| {
            chunk
                .iter()
                .enumerate()
                .fold(0u8, |acc, (b, &v)| acc | (u8::from(v >= 0.0) << b))
        })
        .collect()
}

/// Compute Hamming distance between two sign-bit vectors via 64-bit XOR + POPCNT.
#[inline]
pub fn binary_hamming_distance(a: &[u8], b: &[u8]) -> u32 {
    let n = a.len().min(b.len());
    let ((ac, ar), (bc, br)) = (a[..n].as_chunks::<8>(), b[..n].as_chunks::<8>());
    ac.iter()
        .zip(bc)
        .map(|(x, y)| (u64::from_ne_bytes(*x) ^ u64::from_ne_bytes(*y)).count_ones())
        .sum::<u32>()
        + ar.iter()
            .zip(br)
            .map(|(x, y)| (x ^ y).count_ones())
            .sum::<u32>()
}

#[inline]
fn prepare_query_for_cosine(query: &[f32]) -> Option<(Cow<'_, [f32]>, f64)> {
    if query.is_empty() || query.iter().any(|q| !q.is_finite()) {
        return None;
    }
    let max_abs = query.iter().fold(0.0_f32, |m, &q| m.max(q.abs()));
    if max_abs == 0.0 {
        return None;
    }
    let norm = |s: &[f32]| s.iter().map(|&q| f64::from(q) * f64::from(q)).sum::<f64>();
    if (1e-15_f32..=1e15_f32).contains(&max_abs) {
        let n = norm(query);
        return (n.is_finite() && n > 1e-16).then_some((Cow::Borrowed(query), n));
    }
    let inv = 1.0_f64 / f64::from(max_abs);
    let scaled: Vec<f32> = query.iter().map(|&q| (f64::from(q) * inv) as f32).collect();
    let n = norm(&scaled);
    (n.is_finite() && n > 1e-16).then_some((Cow::Owned(scaled), n))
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
    let (mut dot, mut nd) = ([0.0_f32; 4], [0.0_f32; 4]);
    let ((q_chunks, q_rem), (b_chunks, b_rem)) =
        (query.as_chunks::<4>(), f16_blob.as_chunks::<8>());
    for (qc, bc) in q_chunks.iter().zip(b_chunks) {
        for k in 0..4 {
            let d = lut[u16::from_le_bytes([bc[k * 2], bc[k * 2 + 1]]) as usize];
            dot[k] += qc[k] * d;
            nd[k] += d * d;
        }
    }
    let (mut dot_s, mut nd_s) = (
        (dot[0] + dot[1]) + (dot[2] + dot[3]),
        (nd[0] + nd[1]) + (nd[2] + nd[3]),
    );
    for (&q, pair) in q_rem.iter().zip(b_rem.as_chunks::<2>().0) {
        let d = lut[u16::from_le_bytes(*pair) as usize];
        dot_s += q * d;
        nd_s += d * d;
    }
    let denom = (norm_q * f64::from(nd_s)).sqrt();
    let score = if denom.is_finite() && denom > 1e-8 {
        f64::from(dot_s) / denom
    } else {
        0.0
    };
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

fn score_coarse_exact<'a>(
    q_vec: &[f32],
    norm_q: f64,
    coarse: Vec<(u32, u32)>,
    top_k: usize,
    mut fetch: impl FnMut(u32) -> Option<(String, String, u32, &'a [u8])>,
) -> Vec<SearchHit> {
    let lut = f16_lut();
    let mut hits: Vec<_> = coarse
        .into_iter()
        .filter_map(|(_, i)| {
            let (block_id, book_id, page_idx, f16) = fetch(i)?;
            Some(SearchHit {
                block_id,
                book_id,
                page_idx,
                score: cosine_f32_f16_with_norm_q(q_vec, norm_q, f16, lut) as f64,
            })
        })
        .collect();
    sort_truncate_hits(&mut hits, top_k);
    hits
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
    let mut coarse = Vec::with_capacity(entries.len());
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
    Ok(score_coarse_exact(&prepared, norm_q, coarse, top_k, |i| {
        let (rec, book_id, page_idx) = &entries[i as usize];
        Some((
            rec.block_id.clone(),
            book_id.clone(),
            *page_idx,
            &rec.f16_blob,
        ))
    }))
}

/// Reciprocal Rank Fusion (`k = 60.0`) merging BM25, trigram, and optional vector hits.
pub fn reciprocal_rank_fusion(lists: &[Vec<SearchHit>], top_k: usize) -> Vec<SearchHit> {
    let mut scores: HashMap<String, (SearchHit, f64)> = HashMap::new();
    for list in lists {
        for (rank, hit) in list.iter().enumerate() {
            let c = 1.0 / (61.0 + rank as f64);
            scores
                .entry(hit.block_id.clone())
                .and_modify(|(_, s)| *s += c)
                .or_insert_with(|| (hit.clone(), c));
        }
    }
    let mut merged: Vec<_> = scores
        .into_values()
        .map(|(mut h, s)| {
            h.score = s;
            h
        })
        .collect();
    sort_truncate_hits(&mut merged, top_k);
    merged
}

/// Tri-signal hybrid retrieval inside a single DB read round-trip (binary-first vector scan).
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
    let tokenized_query = tokenize_for_fts(query);
    let fts_query = sanitize_fts_query(&tokenized_query);
    let trimmed = query.trim();
    let tri_query =
        (trimmed.chars().count() >= 3).then(|| format!("\"{}\"", trimmed.replace('"', "")));
    let emb_plan = query_embedding.and_then(|(q_vec, space)| {
        let (p, n) = prepare_query_for_cosine(q_vec)?;
        Some((
            p.clone().into_owned(),
            encode_binary_sign_bits(&p),
            n,
            space.clone(),
        ))
    });
    let (fused, rows) = db
        .call_read_snapshot(move |conn| {
            let mut lists = Vec::with_capacity(3);
            for (is_fts, q) in [
                (true, (!fts_query.is_empty()).then_some(fts_query.as_str())),
                (false, tri_query.as_deref()),
            ] {
                if let Some(q) = q {
                    lists.push(query_fts_conn(
                        conn,
                        is_fts,
                        book_id.as_deref(),
                        q,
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
                    let mut coarse: Vec<_> = bins
                        .iter()
                        .enumerate()
                        .map(|(i, (_, b, _, _))| (binary_hamming_distance(&q_bin, b), i as u32))
                        .collect();
                    select_coarse_indices(&mut coarse, (top_k * 8).max(top_k * 3));
                    let ids: Vec<_> = coarse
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
                    lists.push(score_coarse_exact(&q_vec, norm_q, coarse, top_k * 3, |i| {
                        let (ref blk, _, ref bid, page_idx) = bins[i as usize];
                        Some((
                            blk.clone(),
                            bid.clone(),
                            page_idx,
                            f16_map.get(blk)?.as_slice(),
                        ))
                    }));
                }
            }
            let fused = reciprocal_rank_fusion(&lists, top_k);
            let ids: Vec<_> = fused.iter().map(|h| h.block_id.as_str()).collect();
            let rows = query_in_chunks(
                conn,
                "SELECT id, book_id, page_idx, text, bbox_json,
                    CASE WHEN ?1 != '' AND length(text) > ?2 THEN (
                        SELECT snippet(blocks_fts, 3, char(30), char(31), '', 16)
                        FROM blocks_fts WHERE rowid = blocks.rowid AND blocks_fts MATCH ?1
                    ) END
                 FROM blocks WHERE id IN (",
                &ids,
                &[&fts_query, &(CITATION_CHARS as i64)],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        (
                            r.get(1)?,
                            r.get(2)?,
                            r.get(3)?,
                            r.get(4)?,
                            r.get::<_, Option<String>>(5)?,
                        ),
                    ))
                },
            )?;
            Ok((fused, rows))
        })
        .await?;
    let phrase = trimmed.replace('"', "").to_lowercase();
    let words = tokenized_query.to_lowercase();
    let mut terms: Vec<_> = words
        .split_whitespace()
        .filter(|s| s.chars().any(char::is_alphanumeric))
        .collect();
    terms.sort_by_key(|term| std::cmp::Reverse(term.len()));
    let mut by_id: HashMap<_, _> = rows.into_iter().collect();
    Ok(fused
        .into_iter()
        .enumerate()
        .filter_map(|(idx, hit)| {
            let (book_id, page_idx, text, bbox_json, fts_matches) = by_id.remove(&hit.block_id)?;
            Some(CitationCandidate {
                ref_id: (idx + 1) as u32,
                block_id: hit.block_id,
                book_id,
                page_idx,
                snippet: citation_snippet(text, &phrase, &terms, fts_matches.as_deref()),
                bbox_json,
                score: hit.score as f32,
            })
        })
        .collect())
}

fn citation_snippet(
    text: String,
    phrase: &str,
    terms: &[&str],
    fts_matches: Option<&str>,
) -> String {
    if text.chars().nth(CITATION_CHARS).is_none() {
        return text;
    }
    let folded = text.to_lowercase();
    let find = |term: &str| {
        folded
            .find(term)
            .map(|offset| (offset, term.chars().count()))
    };
    let hit = (!phrase.is_empty())
        .then(|| find(phrase))
        .flatten()
        .or_else(|| {
            // FTS may match an accent-folded term. Its markers retain the original spelling.
            fts_matches
                .unwrap_or_default()
                .split(char::from(30))
                .skip(1)
                .filter_map(|part| part.split_once(char::from(31)))
                .find_map(|(term, _)| find(&term.to_lowercase()))
        })
        .or_else(|| terms.iter().find_map(|term| find(term)));
    let start = hit.map_or(0, |(offset, match_len)| {
        // Lowercasing can expand characters, so map the offset back to the original.
        let mut bytes = 0;
        let match_start = text
            .chars()
            .take_while(|ch| {
                bytes += ch.to_lowercase().map(char::len_utf8).sum::<usize>();
                bytes <= offset
            })
            .count();
        match_start.saturating_sub(CITATION_CHARS.saturating_sub(match_len) / 2)
    });
    text.chars().skip(start).take(CITATION_CHARS).collect()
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
            sign
        } else {
            sign | ((((mant | 0x0080_0000) >> (1 - exp)) + 0x1000) >> 13) as u16
        }
    } else if exp >= 31 {
        sign | if exp == 143 && mant != 0 {
            0x7e00
        } else {
            0x7c00
        }
    } else {
        sign | (((exp as u16) << 10) + ((mant + 0x1000) >> 13) as u16).min(0x7c00)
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
        let mut e = 0_i32;
        while (mant & 0x0400) == 0 {
            mant <<= 1;
            e -= 1;
        }
        f32::from_bits(sign | (((113 + e) as u32) << 23) | ((mant & 0x03ff) << 13))
    } else if exp == 31 {
        f32::from_bits(sign | 0x7f80_0000 | (mant << 13))
    } else {
        f32::from_bits(sign | (((exp + 112) as u32) << 23) | (mant << 13))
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
        assert_eq!(f16_bits_to_f32(0x0001), 2_f32.powi(-24));
        assert_eq!(f16_bits_to_f32(0x83ff), -1023.0 * 2_f32.powi(-24));
        assert_eq!(f16_bits_to_f32(0x0400), 2_f32.powi(-14));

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
        let chapter = format!(
            "章首 {} 注意力机制优化 Café {} FINALTOKEN",
            "序".repeat(500),
            "后".repeat(500)
        );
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
                tokenized_text: format!("{} Café", tokenize_for_fts(&chapter)),
                text: chapter,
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
        assert!(fts_hits[0].snippet.contains("注意力机制"));
        assert!(fts_hits[0].snippet.chars().count() <= 400);
        let last = hybrid_retrieve(
            &db,
            Some("bk_nan".into()),
            "find finaltoken please",
            None,
            5,
        )
        .await
        .unwrap();
        assert!(last[0].snippet.ends_with("FINALTOKEN"));
        assert!(last[0].snippet.chars().count() <= 400);
        let accent = hybrid_retrieve(&db, Some("bk_nan".into()), "cafe", None, 5)
            .await
            .unwrap();
        assert!(accent[0].snippet.contains("Café"));
    }
}

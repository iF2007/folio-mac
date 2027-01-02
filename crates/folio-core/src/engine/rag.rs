use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::core::db::{query_fts_conn, query_in_chunks, DbError, DbHandle, SearchHit};

const CITATION_CHARS: usize = 400;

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

#[cfg(target_os = "macos")]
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

fn sort_truncate_hits(hits: &mut Vec<SearchHit>, top_k: usize) {
    hits.sort_by(|a, b| b.score.total_cmp(&a.score));
    hits.truncate(top_k);
}

/// Reciprocal Rank Fusion (`k = 60.0`) merging BM25 and trigram hits.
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

/// Dual-signal hybrid retrieval (FTS5 BM25 + trigram) inside a single DB read round-trip.
pub async fn hybrid_retrieve(
    db: &DbHandle,
    book_id: Option<String>,
    query: &str,
    top_k: usize,
) -> Result<Vec<CitationCandidate>, RagError> {
    let tokenized_query = tokenize_for_fts(query);
    let fts_query = sanitize_fts_query(&tokenized_query);
    let trimmed = query.trim();
    let tri_query =
        (trimmed.chars().count() >= 3).then(|| format!("\"{}\"", trimmed.replace('"', "")));
    let (fused, rows) = db
        .call_read_snapshot(move |conn| {
            let mut lists = Vec::with_capacity(2);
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

#[cfg(test)]
mod tests {
    use super::*;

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
    fn jieba_tokenizes_chinese_text_lazily() {
        let tok = tokenize_for_fts("深度学习与注意力机制优化");
        #[cfg(target_os = "macos")]
        assert!(tok.contains("深度") && tok.contains("注意力"));
        #[cfg(not(target_os = "macos"))]
        assert!(tok.contains("深度") && tok.contains("注意") && tok.contains("意力"));
    }

    #[tokio::test]
    async fn hybrid_retrieve_returns_bounded_citation_snippets() {
        use crate::core::db::{BookRecord, ParsedBlockRow};
        let db = DbHandle::open_in_memory().unwrap();
        let chapter = format!(
            "章首 {} 注意力机制优化 Café {} FINALTOKEN",
            "序".repeat(500),
            "后".repeat(500)
        );
        db.upsert_book(BookRecord {
            id: "bk_snip".into(),
            title: "Snippet Test".into(),
            authors_json: "[]".into(),
            file_path: "/tmp/snip.pdf".into(),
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
        db.replace_book_blocks_batch(
            "bk_snip".into(),
            vec![(
                0,
                vec![ParsedBlockRow {
                    id: "b1".into(),
                    book_id: "bk_snip".into(),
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
            )],
        )
        .await
        .unwrap();

        let empty = hybrid_retrieve(&db, Some("bk_snip".into()), "nonexistent_token_xyz", 5)
            .await
            .unwrap();
        assert!(empty.is_empty());

        let fts_hits = hybrid_retrieve(&db, Some("bk_snip".into()), "注意力机制", 5)
            .await
            .unwrap();
        assert!(!fts_hits.is_empty());
        assert!(fts_hits.iter().all(|h| h.score.is_finite()));
        assert!(fts_hits[0].snippet.contains("注意力机制"));
        assert!(fts_hits[0].snippet.chars().count() <= 400);
        let last = hybrid_retrieve(&db, Some("bk_snip".into()), "find finaltoken please", 5)
            .await
            .unwrap();
        assert!(last[0].snippet.ends_with("FINALTOKEN"));
        assert!(last[0].snippet.chars().count() <= 400);
        let accent = hybrid_retrieve(&db, Some("bk_snip".into()), "cafe", 5)
            .await
            .unwrap();
        assert!(accent[0].snippet.contains("Café"));
    }
}

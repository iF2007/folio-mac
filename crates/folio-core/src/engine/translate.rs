use std::collections::HashMap;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use thiserror::Error;
use tokio_util::sync::CancellationToken;
use url::Url;

use crate::core::db::{unix_now_ms, DbError, DbHandle, TranslationCacheRecord};
use crate::core::http::{HttpClient, HttpError};
use crate::providers::llm::{ChatMessage, ChatRequest, ChatRole, LlmError, LlmGateway};

pub const GOOGLE_TRANSLATE_FREE_BASE_URL: &str =
    "https://translate.googleapis.com/translate_a/single";
pub const GOOGLE_TRANSLATE_FREE_MODEL_ID: &str = "google-translate-free";
pub const GOOGLE_TRANSLATE_MAX_ENCODED_QUERY_BYTES: usize = 1_400;

/// Supported translation target language codes shared across Rust & TypeScript.
pub const SUPPORTED_TRANSLATION_TARGET_LANGS: [&str; 10] = [
    "auto", "zh-CN", "zh-TW", "en", "ja", "ko", "fr", "de", "es", "ru",
];

#[derive(Debug, Error)]
pub enum ShieldError {
    #[error("公式占位符数量不一致：期望 {expected}，实际 {actual}")]
    CountMismatch { expected: usize, actual: usize },
    #[error("缺少公式占位符: {token}")]
    MissingPlaceholder { token: String },
    #[error("公式占位符重复: {token}")]
    DuplicatePlaceholder { token: String },
}

#[derive(Debug, Error)]
pub enum TranslateError {
    #[error("数据库错误: {0}")]
    Db(#[from] DbError),
    #[error("模型调用失败: {0}")]
    Llm(#[from] LlmError),
    #[error("HTTP 请求失败: {0}")]
    Http(#[from] HttpError),
    #[error("{0}")]
    GoogleFree(String),
    #[error("翻译请求已取消")]
    Canceled,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TranslateBlockInput {
    pub block_id: String,
    pub page_idx: u32,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TranslateBlockResult {
    pub block_id: String,
    pub source_text: String,
    pub translated_text: String,
    pub from_cache: bool,
    pub shield_fallback: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detected_source_lang: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved_target_lang: Option<String>,
}

/// Deterministic Unicode script heuristic for initial source-language detection.
///
/// Returns one of `"ja"`, `"ko"`, `"zh"`, `"ru"`, or `"en"`.
pub fn detect_language_hint(text: &str) -> &'static str {
    let mut cjk_ideographs = 0usize;
    let mut kana = 0usize;
    let mut hangul = 0usize;
    let mut cyrillic = 0usize;

    for ch in text.chars() {
        let cp = ch as u32;
        if (0x3040..=0x309F).contains(&cp)
            || (0x30A0..=0x30FF).contains(&cp)
            || (0x31F0..=0x31FF).contains(&cp)
        {
            kana += 1;
        } else if (0xAC00..=0xD7AF).contains(&cp)
            || (0x1100..=0x11FF).contains(&cp)
            || (0x3130..=0x318F).contains(&cp)
        {
            hangul += 1;
        } else if (0x4E00..=0x9FFF).contains(&cp)
            || (0x3400..=0x4DBF).contains(&cp)
            || (0xF900..=0xFAFF).contains(&cp)
        {
            cjk_ideographs += 1;
        } else if (0x0400..=0x04FF).contains(&cp) {
            cyrillic += 1;
        }
    }

    if kana > 0 {
        "ja"
    } else if hangul > 0 {
        "ko"
    } else if cjk_ideographs > 0 {
        "zh"
    } else if cyrillic > 0 {
        "ru"
    } else {
        "en"
    }
}

fn is_zh_lang_code(code: &str) -> bool {
    let lower = code.trim().to_ascii_lowercase();
    lower == "zh" || lower.starts_with("zh-") || lower.starts_with("zh_")
}

fn normalize_explicit_target_lang(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.eq_ignore_ascii_case("zh") || trimmed.eq_ignore_ascii_case("zh-cn") {
        "zh-CN".to_string()
    } else if trimmed.eq_ignore_ascii_case("zh-tw") || trimmed.eq_ignore_ascii_case("zh-hk") {
        "zh-TW".to_string()
    } else {
        trimmed.to_string()
    }
}

/// Resolve the concrete translation target language code.
///
/// When `requested_target` is empty or `"auto"`, implements default zh↔en bidirectional
/// routing: Chinese source → `"en"`, non-Chinese source → `"zh-CN"`.
pub fn resolve_target_lang(
    source_text: &str,
    detected_source: Option<&str>,
    requested_target: &str,
) -> String {
    let req = requested_target.trim();
    if req.is_empty() || req.eq_ignore_ascii_case("auto") {
        let src = detected_source
            .map(str::trim)
            .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("auto"))
            .unwrap_or_else(|| detect_language_hint(source_text));
        if is_zh_lang_code(src) {
            "en".to_string()
        } else {
            "zh-CN".to_string()
        }
    } else {
        normalize_explicit_target_lang(req)
    }
}

fn shield_latex_with_delimiters(input: &str, open: &str, close: &str) -> (String, Vec<String>) {
    let mut out = String::with_capacity(input.len());
    let mut slots = Vec::new();
    let bytes = input.as_bytes();
    let mut i = 0;

    while i < bytes.len() {
        // Escaped dollar `\$` stays literal.
        if bytes[i] == b'\\' && i + 1 < bytes.len() && bytes[i + 1] == b'$' {
            out.push_str("\\$");
            i += 2;
            continue;
        }
        // Display math: $$ ... $$
        if bytes[i] == b'$' && i + 1 < bytes.len() && bytes[i + 1] == b'$' {
            if let Some(end_rel) = input[i + 2..].find("$$") {
                let end = i + 2 + end_rel + 2;
                let token = format!("{open}{}{close}", slots.len());
                slots.push(input[i..end].to_string());
                out.push_str(&token);
                i = end;
                continue;
            }
        }
        // Display math: \[ ... \]
        if bytes[i] == b'\\' && i + 1 < bytes.len() && bytes[i + 1] == b'[' {
            if let Some(end_rel) = input[i + 2..].find("\\]") {
                let end = i + 2 + end_rel + 2;
                let token = format!("{open}{}{close}", slots.len());
                slots.push(input[i..end].to_string());
                out.push_str(&token);
                i = end;
                continue;
            }
        }
        // Inline math: \( ... \)
        if bytes[i] == b'\\' && i + 1 < bytes.len() && bytes[i + 1] == b'(' {
            if let Some(end_rel) = input[i + 2..].find("\\)") {
                let end = i + 2 + end_rel + 2;
                let token = format!("{open}{}{close}", slots.len());
                slots.push(input[i..end].to_string());
                out.push_str(&token);
                i = end;
                continue;
            }
        }
        // Inline math: $ ... $ (single line, non-empty, not preceded by escape, not currency range)
        if bytes[i] == b'$' {
            if let Some(end) = find_closing_single_dollar(input, i + 1) {
                let span = &input[i..=end];
                if span.len() > 2
                    && !span.contains('\n')
                    && !looks_like_currency_span(input, i, end)
                {
                    let token = format!("{open}{}{close}", slots.len());
                    slots.push(span.to_string());
                    out.push_str(&token);
                    i = end + 1;
                    continue;
                }
            }
        }

        let ch = input[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }

    (out, slots)
}

/// Replace LaTeX math spans (`$$...$$`, `\[...\]`, `\(...\)`, `$...$`) with stable
/// `⟪M{i}⟫` placeholder tokens so translators never corrupt formulas.
pub fn shield_latex(input: &str) -> (String, Vec<String>) {
    shield_latex_with_delimiters(input, "⟪M", "⟫")
}

/// Replace LaTeX math spans with Google-Translate-safe ASCII tokens `[[FM{i}]]`.
pub fn shield_latex_google(input: &str) -> (String, Vec<String>) {
    shield_latex_with_delimiters(input, "[[FM", "]]")
}

fn is_open_bracket(ch: char) -> bool {
    matches!(ch, '[' | '【' | '［')
}

fn is_close_bracket(ch: char) -> bool {
    matches!(ch, ']' | '】' | '］')
}

/// Parse one Google-safe placeholder starting at byte offset `start` in `text`,
/// tolerating whitespace, fullwidth brackets (`【【FM0】】`, `［［FM 0］］`),
/// and case variations (`fm0`) introduced by machine translation.
///
/// Returns `Some((end_byte_offset, slot_index))`.
fn match_google_placeholder_at(text: &str, start: usize) -> Option<(usize, usize)> {
    let mut chars = text[start..].char_indices().peekable();
    // First open bracket
    let (_, c1) = chars.next()?;
    if !is_open_bracket(c1) {
        return None;
    }
    while chars.peek().is_some_and(|(_, c)| c.is_whitespace()) {
        chars.next();
    }
    // Second open bracket
    let (_, c2) = chars.next()?;
    if !is_open_bracket(c2) {
        return None;
    }
    while chars.peek().is_some_and(|(_, c)| c.is_whitespace()) {
        chars.next();
    }
    // 'F' / 'f'
    let (_, cf) = chars.next()?;
    if !matches!(cf, 'F' | 'f') {
        return None;
    }
    while chars.peek().is_some_and(|(_, c)| c.is_whitespace()) {
        chars.next();
    }
    // 'M' / 'm'
    let (_, cm) = chars.next()?;
    if !matches!(cm, 'M' | 'm') {
        return None;
    }
    while chars.peek().is_some_and(|(_, c)| c.is_whitespace()) {
        chars.next();
    }
    // Digits (ASCII or fullwidth ０-９)
    let mut digits = String::new();
    while let Some(&(_, cd)) = chars.peek() {
        if cd.is_ascii_digit() {
            digits.push(cd);
            chars.next();
        } else if ('０'..='９').contains(&cd) {
            let ascii = (b'0' + (cd as u32 - '０' as u32) as u8) as char;
            digits.push(ascii);
            chars.next();
        } else {
            break;
        }
    }
    if digits.is_empty() {
        return None;
    }
    let idx = digits.parse::<usize>().ok()?;
    while chars.peek().is_some_and(|(_, c)| c.is_whitespace()) {
        chars.next();
    }
    // First close bracket
    let (_, r1) = chars.next()?;
    if !is_close_bracket(r1) {
        return None;
    }
    while chars.peek().is_some_and(|(_, c)| c.is_whitespace()) {
        chars.next();
    }
    // Second close bracket
    let (r2_off, r2) = chars.next()?;
    if !is_close_bracket(r2) {
        return None;
    }
    let end = start + r2_off + r2.len_utf8();
    Some((end, idx))
}

/// Strictly verify 1-to-1 preservation of all `[[FM{i}]]` placeholders (tolerating
/// spacing/fullwidth bracket mangling) and restore original LaTeX in a single scan.
pub fn restore_latex_google(translated: &str, slots: &[String]) -> Result<String, ShieldError> {
    if slots.is_empty() {
        return Ok(translated.to_string());
    }

    let mut counts: HashMap<usize, usize> = HashMap::new();
    let mut spans: Vec<(usize, usize, usize)> = Vec::with_capacity(slots.len());
    let mut offset = 0usize;

    while offset < translated.len() {
        let ch = translated[offset..].chars().next().unwrap();
        if is_open_bracket(ch) {
            if let Some((end, idx)) = match_google_placeholder_at(translated, offset) {
                *counts.entry(idx).or_insert(0) += 1;
                spans.push((offset, end, idx));
                offset = end;
                continue;
            }
        }
        offset += ch.len_utf8();
    }

    let total_found: usize = counts.values().sum();
    if total_found != slots.len() {
        return Err(ShieldError::CountMismatch {
            expected: slots.len(),
            actual: total_found,
        });
    }

    for idx in 0..slots.len() {
        let token = format!("[[FM{idx}]]");
        match counts.get(&idx).copied().unwrap_or(0) {
            0 => return Err(ShieldError::MissingPlaceholder { token }),
            1 => {}
            _ => return Err(ShieldError::DuplicatePlaceholder { token }),
        }
    }

    let mut restored = String::with_capacity(translated.len());
    let mut last = 0usize;
    for (start, end, idx) in spans {
        restored.push_str(&translated[last..start]);
        restored.push_str(&slots[idx]);
        last = end;
    }
    restored.push_str(&translated[last..]);

    Ok(restored)
}

fn looks_like_currency_span(input: &str, start_dollar: usize, end_dollar: usize) -> bool {
    let inner = &input[start_dollar + 1..end_dollar];
    let bytes = input.as_bytes();
    // If immediately followed by a digit (e.g. `$5-$10`, `$5~$10`, `$10/$20`), treat as currency range.
    if end_dollar + 1 < bytes.len() && bytes[end_dollar + 1].is_ascii_digit() {
        return true;
    }
    let starts_digit = inner.chars().next().is_some_and(|c| c.is_ascii_digit());
    let has_math_syntax = inner.chars().any(|c| {
        matches!(
            c,
            '\\' | '=' | '+' | '*' | '^' | '_' | '{' | '}' | '(' | ')'
        )
    });
    if starts_digit && !has_math_syntax {
        let ends_range_sep = inner
            .chars()
            .last()
            .is_some_and(|c| matches!(c, '-' | '–' | '—' | '~' | '/'));
        let only_numeric_currency = inner.chars().all(|c| {
            c.is_ascii_digit() || matches!(c, '.' | ',' | '-' | '–' | '—' | '~' | '/' | ' ')
        });
        if ends_range_sep || only_numeric_currency {
            return true;
        }
    }
    false
}

fn find_closing_single_dollar(input: &str, start: usize) -> Option<usize> {
    let bytes = input.as_bytes();
    if start >= bytes.len() || bytes[start].is_ascii_whitespace() {
        return None;
    }
    let mut j = start;
    while j < bytes.len() {
        if bytes[j] == b'\\' {
            j += 2;
            continue;
        }
        if bytes[j] == b'$' {
            if j > start && !bytes[j - 1].is_ascii_whitespace() {
                return Some(j);
            }
            return None;
        }
        if bytes[j] == b'\n' {
            return None;
        }
        j += 1;
    }
    None
}

/// Strictly verify 1-to-1 preservation of all `⟪M{i}⟫` placeholders and restore original LaTeX
/// in a single scan so placeholder-like text inside restored formulas is never re-expanded.
pub fn restore_latex(translated: &str, slots: &[String]) -> Result<String, ShieldError> {
    if slots.is_empty() {
        return Ok(translated.to_string());
    }

    let mut counts: HashMap<usize, usize> = HashMap::new();
    let mut spans: Vec<(usize, usize, usize)> = Vec::with_capacity(slots.len());
    let mut offset = 0_usize;
    let open_len = "⟪M".len();
    let close_len = '⟫'.len_utf8();

    while let Some(rel_start) = translated[offset..].find("⟪M") {
        let start = offset + rel_start;
        let after_open = start + open_len;
        let Some(rel_end) = translated[after_open..].find('⟫') else {
            break;
        };
        let end = after_open + rel_end + close_len;
        if let Ok(idx) = translated[after_open..after_open + rel_end].parse::<usize>() {
            *counts.entry(idx).or_insert(0) += 1;
            spans.push((start, end, idx));
        }
        offset = end;
    }

    let total_found: usize = counts.values().sum();
    if total_found != slots.len() {
        return Err(ShieldError::CountMismatch {
            expected: slots.len(),
            actual: total_found,
        });
    }

    for idx in 0..slots.len() {
        let token = format!("⟪M{idx}⟫");
        match counts.get(&idx).copied().unwrap_or(0) {
            0 => return Err(ShieldError::MissingPlaceholder { token }),
            1 => {}
            _ => return Err(ShieldError::DuplicatePlaceholder { token }),
        }
    }

    let mut restored = String::with_capacity(translated.len());
    let mut last = 0_usize;
    for (start, end, idx) in spans {
        restored.push_str(&translated[last..start]);
        restored.push_str(&slots[idx]);
        last = end;
    }
    restored.push_str(&translated[last..]);

    Ok(restored)
}

/// Compute stable cache key covering source text, model, language pair, and glossary hash.
pub fn translation_cache_key(
    source_text: &str,
    model_id: &str,
    source_lang: &str,
    target_lang: &str,
    glossary_hash: &str,
) -> String {
    let mut hasher = Sha256::new();
    hasher.update(source_text.as_bytes());
    hasher.update(b"\0");
    hasher.update(model_id.as_bytes());
    hasher.update(b"\0");
    hasher.update(source_lang.as_bytes());
    hasher.update(b"\0");
    hasher.update(target_lang.as_bytes());
    hasher.update(b"\0");
    hasher.update(glossary_hash.as_bytes());
    hex::encode(hasher.finalize())
}

/// Percent-encoded byte length of `text` as a URL query parameter value (`application/x-www-form-urlencoded`).
pub fn encoded_query_value_len(text: &str) -> usize {
    let mut len = 0usize;
    for b in text.as_bytes() {
        if b.is_ascii_alphanumeric() || matches!(*b, b'-' | b'_' | b'.' | b'~' | b' ') {
            len += 1;
        } else {
            len += 3;
        }
    }
    len
}

/// If `rest[..split_at]` ends inside a `[[FM\d+]]` Google-safe LaTeX placeholder token
/// (or a partial opening prefix like `[`, `[[`, `[[F`, `[[FM`, `[[FM0`, `[[FM0]`),
/// move `split_at` back to the start of that token so placeholders are never cut in half
/// across HTTP chunks.
fn adjust_split_for_google_placeholder(rest: &str, split_at: usize) -> usize {
    if split_at == 0 || split_at >= rest.len() {
        return split_at;
    }
    let prefix = &rest[..split_at];

    // Case 1: `prefix` contains an unclosed `[[FM` whose closing `]]` occurs after `split_at`
    // (or right at `split_at` with only the first `]` inside `prefix`).
    if let Some(open_pos) = prefix.rfind("[[FM") {
        let after_open_in_prefix = &prefix[open_pos + 4..];
        let closed_in_prefix = after_open_in_prefix.contains("]]");
        if !closed_in_prefix {
            let after_open_full = &rest[open_pos + 4..];
            let digits_end = after_open_full
                .bytes()
                .take_while(|b| b.is_ascii_digit())
                .count();
            if digits_end > 0 && after_open_full[digits_end..].starts_with("]]") {
                let token_end = open_pos + 4 + digits_end + 2;
                if token_end > split_at && open_pos > 0 {
                    return open_pos;
                }
            }
        }
    }

    // Case 2: `split_at` lands inside the 4-byte prefix `[[FM` itself (`[` / `[[` / `[[F`).
    for lead in ["[[F", "[[", "["] {
        if let Some(stripped) = prefix.strip_suffix(lead) {
            let open_pos = stripped.len();
            if let Some(after_open_full) = rest[open_pos..].strip_prefix("[[FM") {
                let digits_end = after_open_full
                    .bytes()
                    .take_while(|b| b.is_ascii_digit())
                    .count();
                if digits_end > 0 && after_open_full[digits_end..].starts_with("]]") && open_pos > 0
                {
                    return open_pos;
                }
            }
        }
    }

    split_at
}

/// Split `text` into chunks whose percent-encoded query value length is strictly
/// `<= max_encoded_bytes`, preferring line breaks and sentence punctuation boundaries
/// and never splitting inside `[[FM{i}]]` LaTeX placeholders.
pub fn chunk_text_for_google_query(text: &str, max_encoded_bytes: usize) -> Vec<String> {
    if text.is_empty() {
        return Vec::new();
    }
    let limit = max_encoded_bytes.max(12);
    if encoded_query_value_len(text) <= limit {
        return vec![text.to_string()];
    }

    let mut chunks = Vec::new();
    let mut rest = text;
    while !rest.is_empty() {
        if encoded_query_value_len(rest) <= limit {
            chunks.push(rest.to_string());
            break;
        }
        // Find the largest valid UTF-8 prefix whose encoded query length <= limit.
        let mut acc = 0usize;
        let mut max_end = 0usize;
        for (idx, ch) in rest.char_indices() {
            let ch_len = encoded_query_value_len(ch.encode_utf8(&mut [0u8; 4]));
            if acc + ch_len > limit {
                break;
            }
            acc += ch_len;
            max_end = idx + ch.len_utf8();
        }
        if max_end == 0 {
            let ch = rest.chars().next().unwrap();
            max_end = ch.len_utf8();
        }
        let window = &rest[..max_end];
        let min_preferred = max_end / 3;
        // Prefer splitting cleanly on newline, Chinese/Latin sentence end, semicolon, or whitespace.
        let raw_split_at = window
            .rfind('\n')
            .map(|p| p + 1)
            .filter(|&p| p >= min_preferred)
            .or_else(|| {
                window
                    .rfind('。')
                    .map(|p| p + '。'.len_utf8())
                    .filter(|&p| p >= min_preferred)
            })
            .or_else(|| {
                window
                    .rfind(". ")
                    .map(|p| p + 2)
                    .filter(|&p| p >= min_preferred)
            })
            .or_else(|| {
                window
                    .rfind("; ")
                    .map(|p| p + 2)
                    .filter(|&p| p >= min_preferred)
            })
            .or_else(|| {
                window
                    .rfind(' ')
                    .map(|p| p + 1)
                    .filter(|&p| p >= min_preferred)
            })
            .unwrap_or(max_end);

        let split_at = adjust_split_for_google_placeholder(rest, raw_split_at);
        chunks.push(rest[..split_at].to_string());
        rest = &rest[split_at..];
    }

    chunks
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GoogleFreeTranslation {
    pub translated_text: String,
    pub detected_source_lang: Option<String>,
    pub resolved_target_lang: String,
}

fn parse_google_free_single_response(
    raw: &str,
) -> Result<(String, Option<String>), TranslateError> {
    let val: serde_json::Value = serde_json::from_str(raw).map_err(|_| {
        TranslateError::GoogleFree(
            "Google 翻译返回非预期内容（可能触发风控或需要代理），请检查网络与代理设置。".into(),
        )
    })?;
    let Some(root) = val.as_array() else {
        return Err(TranslateError::GoogleFree(
            "Google 翻译返回非预期内容（可能触发风控或需要代理），请检查网络与代理设置。".into(),
        ));
    };
    let Some(segments) = root.first().and_then(|v| v.as_array()) else {
        return Err(TranslateError::GoogleFree(
            "Google 翻译响应缺少译文分段，请稍后重试。".into(),
        ));
    };
    let mut out = String::new();
    for seg in segments {
        if let Some(piece) = seg
            .as_array()
            .and_then(|a| a.first())
            .and_then(|v| v.as_str())
        {
            out.push_str(piece);
        }
    }
    let detected = root
        .get(2)
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    if out.is_empty() {
        return Err(TranslateError::GoogleFree(
            "Google 翻译返回空译文，请稍后重试。".into(),
        ));
    }
    Ok((out, detected))
}

async fn call_google_free_chunk(
    http: &HttpClient,
    base_url: &str,
    sl: &str,
    tl: &str,
    chunk: &str,
    cancel: &CancellationToken,
) -> Result<(String, Option<String>), TranslateError> {
    if cancel.is_cancelled() {
        return Err(TranslateError::Canceled);
    }
    let url = Url::parse_with_params(
        base_url,
        &[
            ("client", "gtx"),
            ("sl", sl),
            ("tl", tl),
            ("dt", "t"),
            ("q", chunk),
        ],
    )
    .map_err(|e| TranslateError::GoogleFree(format!("Google 翻译接口地址无效: {e}")))?;

    let req = http
        .request(reqwest::Method::GET, url.as_str())?
        .timeout(Duration::from_secs(20));

    let resp = tokio::select! {
        _ = cancel.cancelled() => return Err(TranslateError::Canceled),
        res = req.send() => res?,
    };
    let status = resp.status();
    let body = resp
        .text()
        .await
        .map_err(|e| TranslateError::GoogleFree(format!("读取 Google 翻译响应失败: {e}")))?;

    if status.as_u16() == 429 {
        return Err(TranslateError::GoogleFree(
            "Google 翻译请求过于频繁（HTTP 429），请稍后重试或切换代理节点。".into(),
        ));
    }
    if !status.is_success() {
        return Err(TranslateError::GoogleFree(format!(
            "Google 翻译服务异常（HTTP {}），请检查网络或代理设置。",
            status.as_u16()
        )));
    }
    parse_google_free_single_response(&body)
}

fn same_lang_family(detected: &str, target: &str) -> bool {
    let d = detected.trim().to_ascii_lowercase();
    let t = target.trim().to_ascii_lowercase();
    if d == t {
        return true;
    }
    let d_root = d.split(['-', '_']).next().unwrap_or("");
    let t_root = t.split(['-', '_']).next().unwrap_or("");
    !d_root.is_empty() && d_root == t_root
}

/// Translate text using the keyless Google Translate `gtx` endpoint via [`HttpClient`].
///
/// Resolves `(sl, tl)` on the full block first, chunks strictly within
/// [`GOOGLE_TRANSLATE_MAX_ENCODED_QUERY_BYTES`] (1400 bytes percent-encoded),
/// performs a second-pass auto-target correction when `requested_target == "auto"`
/// and Google's detected `resp[2]` language matches the initial target family, and
/// ensures all chunks share one consistent target language.
pub async fn translate_via_google_free(
    http: &HttpClient,
    base_url: &str,
    source_text: &str,
    source_lang: &str,
    requested_target: &str,
    cancel: CancellationToken,
) -> Result<GoogleFreeTranslation, TranslateError> {
    let effective_base = base_url.trim();
    let base = if effective_base.is_empty() {
        GOOGLE_TRANSLATE_FREE_BASE_URL
    } else {
        effective_base
    };
    let sl = if source_lang.trim().is_empty() || source_lang.trim().eq_ignore_ascii_case("auto") {
        "auto"
    } else {
        source_lang.trim()
    };
    let is_auto_target =
        requested_target.trim().is_empty() || requested_target.trim().eq_ignore_ascii_case("auto");
    let mut tl = resolve_target_lang(source_text, None, requested_target);

    let chunks = chunk_text_for_google_query(source_text, GOOGLE_TRANSLATE_MAX_ENCODED_QUERY_BYTES);
    if chunks.is_empty() {
        return Ok(GoogleFreeTranslation {
            translated_text: String::new(),
            detected_source_lang: None,
            resolved_target_lang: tl,
        });
    }

    let (first_out, detected) =
        call_google_free_chunk(http, base, sl, &tl, &chunks[0], &cancel).await?;

    let mut translated_parts = Vec::with_capacity(chunks.len());
    if is_auto_target {
        if let Some(ref det) = detected {
            if same_lang_family(det, &tl) {
                let corrected_tl = resolve_target_lang(source_text, Some(det), "auto");
                if corrected_tl != tl {
                    tl = corrected_tl;
                    let (retranslated_first, _) =
                        call_google_free_chunk(http, base, sl, &tl, &chunks[0], &cancel).await?;
                    translated_parts.push(retranslated_first);
                } else {
                    translated_parts.push(first_out);
                }
            } else {
                translated_parts.push(first_out);
            }
        } else {
            translated_parts.push(first_out);
        }
    } else {
        translated_parts.push(first_out);
    }

    for chunk in &chunks[1..] {
        let (part, _) = call_google_free_chunk(http, base, sl, &tl, chunk, &cancel).await?;
        translated_parts.push(part);
    }

    Ok(GoogleFreeTranslation {
        translated_text: translated_parts.concat(),
        detected_source_lang: detected,
        resolved_target_lang: tl,
    })
}

/// Translate a batch of blocks using the keyless Google Translate engine with SQLite
/// hash caching and Google-safe LaTeX shielding (`[[FM{i}]]`).
#[allow(clippy::too_many_arguments)]
pub async fn translate_blocks_google_free_cached(
    db: &DbHandle,
    http: &HttpClient,
    base_url: &str,
    book_id: Option<&str>,
    source_lang: &str,
    target_lang: &str,
    glossary_hash: &str,
    latex_shield: bool,
    blocks: Vec<TranslateBlockInput>,
    cancel: CancellationToken,
) -> Result<Vec<TranslateBlockResult>, TranslateError> {
    let normalized_source =
        if source_lang.trim().is_empty() || source_lang.trim().eq_ignore_ascii_case("auto") {
            "auto"
        } else {
            source_lang.trim()
        };
    let normalized_req_target =
        if target_lang.trim().is_empty() || target_lang.trim().eq_ignore_ascii_case("auto") {
            "auto".to_string()
        } else {
            normalize_explicit_target_lang(target_lang)
        };

    let mut results = Vec::with_capacity(blocks.len());
    for blk in blocks {
        if cancel.is_cancelled() {
            return Err(TranslateError::Canceled);
        }
        let trimmed = blk.text.trim();
        if trimmed.is_empty() {
            results.push(TranslateBlockResult {
                block_id: blk.block_id,
                source_text: blk.text,
                translated_text: String::new(),
                from_cache: true,
                shield_fallback: false,
                detected_source_lang: None,
                resolved_target_lang: None,
            });
            continue;
        }

        let cache_key = translation_cache_key(
            trimmed,
            GOOGLE_TRANSLATE_FREE_MODEL_ID,
            normalized_source,
            &normalized_req_target,
            glossary_hash,
        );
        if let Some(hit) = db.get_translation(cache_key.clone()).await? {
            if !hit.shield_fallback {
                let detected_hint = (!hit.source_lang.is_empty() && hit.source_lang != "auto")
                    .then(|| hit.source_lang.clone());
                let resolved_tl = (!hit.target_lang.is_empty()).then(|| hit.target_lang.clone());
                results.push(TranslateBlockResult {
                    block_id: blk.block_id,
                    source_text: blk.text,
                    translated_text: hit.translated_text,
                    from_cache: true,
                    shield_fallback: false,
                    detected_source_lang: detected_hint,
                    resolved_target_lang: resolved_tl,
                });
                continue;
            }
        }

        let (payload_text, slots) = if latex_shield {
            shield_latex_google(trimmed)
        } else {
            (trimmed.to_string(), Vec::new())
        };

        let tr = translate_via_google_free(
            http,
            base_url,
            &payload_text,
            normalized_source,
            &normalized_req_target,
            cancel.clone(),
        )
        .await?;

        let (final_text, shield_fallback) = if latex_shield {
            match restore_latex_google(tr.translated_text.trim(), &slots) {
                Ok(ok) => (ok, false),
                Err(_) => (trimmed.to_string(), true),
            }
        } else {
            (tr.translated_text.trim().to_string(), false)
        };

        if !shield_fallback && !final_text.trim().is_empty() {
            db.put_translation(TranslationCacheRecord {
                cache_key,
                book_id: book_id.map(str::to_string),
                page_idx: Some(blk.page_idx),
                block_id: Some(blk.block_id.clone()),
                model_id: GOOGLE_TRANSLATE_FREE_MODEL_ID.to_string(),
                source_lang: tr
                    .detected_source_lang
                    .clone()
                    .unwrap_or_else(|| normalized_source.to_string()),
                target_lang: tr.resolved_target_lang.clone(),
                glossary_hash: glossary_hash.to_string(),
                source_text: trimmed.to_string(),
                translated_text: final_text.clone(),
                shield_fallback: false,
                updated_at: unix_now_ms(),
            })
            .await?;
        }

        results.push(TranslateBlockResult {
            block_id: blk.block_id,
            source_text: blk.text,
            translated_text: final_text,
            from_cache: false,
            shield_fallback,
            detected_source_lang: tr.detected_source_lang,
            resolved_target_lang: Some(tr.resolved_target_lang),
        });
    }
    Ok(results)
}

/// Translate a batch of blocks using SQLite hash caching and LaTeX placeholder protection.
#[allow(clippy::too_many_arguments)]
pub async fn translate_blocks_cached(
    db: &DbHandle,
    gateway: &dyn LlmGateway,
    http: &HttpClient,
    book_id: Option<&str>,
    model_id: &str,
    source_lang: &str,
    target_lang: &str,
    glossary_hash: &str,
    latex_shield: bool,
    blocks: Vec<TranslateBlockInput>,
    cancel: CancellationToken,
) -> Result<Vec<TranslateBlockResult>, TranslateError> {
    let mut results = Vec::with_capacity(blocks.len());
    let src_is_auto =
        source_lang.trim().is_empty() || source_lang.trim().eq_ignore_ascii_case("auto");
    for blk in blocks {
        let trimmed = blk.text.trim();
        if trimmed.is_empty() {
            results.push(TranslateBlockResult {
                block_id: blk.block_id,
                source_text: blk.text,
                translated_text: String::new(),
                from_cache: true,
                shield_fallback: false,
                detected_source_lang: None,
                resolved_target_lang: None,
            });
            continue;
        }
        let detected_hint = if src_is_auto {
            Some(detect_language_hint(trimmed).to_string())
        } else {
            None
        };
        let resolved_target = resolve_target_lang(trimmed, detected_hint.as_deref(), target_lang);
        let cache_key = translation_cache_key(
            trimmed,
            model_id,
            source_lang,
            &resolved_target,
            glossary_hash,
        );
        if let Some(hit) = db.get_translation(cache_key.clone()).await? {
            if !hit.shield_fallback {
                results.push(TranslateBlockResult {
                    block_id: blk.block_id,
                    source_text: blk.text,
                    translated_text: hit.translated_text,
                    from_cache: true,
                    shield_fallback: false,
                    detected_source_lang: detected_hint,
                    resolved_target_lang: Some(resolved_target),
                });
                continue;
            }
        }

        let (payload_text, slots) = if latex_shield {
            shield_latex(trimmed)
        } else {
            (trimmed.to_string(), Vec::new())
        };
        let prompt = if src_is_auto {
            format!(
                "自动识别以下学术段落的原始语言并翻译为 {resolved_target}。保留所有 ⟪M0⟫、⟪M1⟫ 等占位符原样不改，仅输出译文：\n\n{payload_text}"
            )
        } else {
            format!(
                "将以下学术段落从 {source_lang} 翻译为 {resolved_target}。保留所有 ⟪M0⟫、⟪M1⟫ 等占位符原样不改，仅输出译文：\n\n{payload_text}"
            )
        };
        let resp = gateway
            .complete(
                ChatRequest::simple(model_id, vec![ChatMessage::text(ChatRole::User, prompt)]),
                http,
                cancel.clone(),
            )
            .await?;

        let (final_text, shield_fallback) = if latex_shield {
            match restore_latex(resp.content.trim(), &slots) {
                Ok(ok) => (ok, false),
                Err(_) => (trimmed.to_string(), true),
            }
        } else {
            (resp.content.trim().to_string(), false)
        };

        if !shield_fallback {
            db.put_translation(TranslationCacheRecord {
                cache_key,
                book_id: book_id.map(str::to_string),
                page_idx: Some(blk.page_idx),
                block_id: Some(blk.block_id.clone()),
                model_id: model_id.to_string(),
                source_lang: source_lang.to_string(),
                target_lang: resolved_target.clone(),
                glossary_hash: glossary_hash.to_string(),
                source_text: trimmed.to_string(),
                translated_text: final_text.clone(),
                shield_fallback: false,
                updated_at: unix_now_ms(),
            })
            .await?;
        }

        results.push(TranslateBlockResult {
            block_id: blk.block_id,
            source_text: blk.text,
            translated_text: final_text,
            from_cache: false,
            shield_fallback,
            detected_source_lang: detected_hint,
            resolved_target_lang: Some(resolved_target),
        });
    }
    Ok(results)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shield_and_restore_latex_round_trip() {
        let src =
            r"能量方程 $E=mc^2$ 与矩阵 $$\begin{bmatrix}1&0\\0&1\end{bmatrix}$$ 以及 \(a+b\)。";
        let (shielded, slots) = shield_latex(src);
        assert_eq!(slots.len(), 3);
        assert!(
            shielded.contains("⟪M0⟫") && shielded.contains("⟪M1⟫") && shielded.contains("⟪M2⟫")
        );
        assert!(!shielded.contains("mc^2"));

        let simulated = shielded
            .replace("能量方程", "Energy equation")
            .replace("与矩阵", "and matrix")
            .replace("以及", "and");
        let restored = restore_latex(&simulated, &slots).unwrap();
        assert!(restored.contains("$E=mc^2$"));
        assert!(restored.contains(r"$$\begin{bmatrix}1&0\\0&1\end{bmatrix}$$"));
        assert!(restored.contains(r"\(a+b\)"));
    }

    #[test]
    fn restore_latex_detects_missing_or_duplicate_tokens() {
        let slots = vec!["$x$".to_string(), "$y$".to_string()];
        assert!(matches!(
            restore_latex("only ⟪M0⟫ here", &slots),
            Err(ShieldError::CountMismatch { .. })
        ));
        assert!(matches!(
            restore_latex("⟪M0⟫ and ⟪M0⟫", &slots),
            Err(ShieldError::DuplicatePlaceholder { .. })
        ));
    }

    #[test]
    fn cache_key_incorporates_glossary_and_model() {
        let k1 = translation_cache_key("hello", "m1", "en", "zh", "g1");
        let k2 = translation_cache_key("hello", "m1", "en", "zh", "g2");
        let k3 = translation_cache_key("hello", "m2", "en", "zh", "g1");
        assert_ne!(k1, k2);
        assert_ne!(k1, k3);
    }

    #[test]
    fn shield_latex_ignores_plain_currency_amounts_and_ranges() {
        let src =
            "Price is $5 and $10, range $5-$10 or $5.50–$12.00, while $x + y$ and $a-b$ are math.";
        let (shielded, slots) = shield_latex(src);
        assert_eq!(slots, vec!["$x + y$", "$a-b$"]);
        assert!(shielded.contains("$5 and $10"));
        assert!(shielded.contains("$5-$10"));
        assert!(shielded.contains("$5.50–$12.00"));
        assert!(shielded.contains("⟪M0⟫"));
        assert!(shielded.contains("⟪M1⟫"));
    }

    #[test]
    fn restore_latex_single_pass_prevents_placeholder_pollution() {
        let slots = vec!["$f(⟪M1⟫)$".to_string(), "$y$".to_string()];
        let restored = restore_latex("译文 ⟪M0⟫ 与 ⟪M1⟫", &slots).unwrap();
        assert_eq!(restored, "译文 $f(⟪M1⟫)$ 与 $y$");
    }

    #[tokio::test]
    async fn translate_blocks_cached_does_not_cache_shield_fallback() {
        use crate::providers::llm::{ChatResponse, StreamEvent};
        use async_trait::async_trait;
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
        use std::sync::Arc;

        struct BadThenGoodGateway {
            calls: AtomicUsize,
        }

        #[async_trait]
        impl LlmGateway for BadThenGoodGateway {
            fn provider_id(&self) -> &str {
                "mock"
            }

            async fn complete(
                &self,
                _req: ChatRequest,
                _http: &HttpClient,
                _cancel: CancellationToken,
            ) -> Result<ChatResponse, LlmError> {
                let n = self.calls.fetch_add(1, Ordering::SeqCst);
                let content = if n == 0 {
                    // Drops placeholder ⟪M0⟫ -> triggers shield_fallback
                    "丢失占位符的译文".to_string()
                } else {
                    "正确的译文 ⟪M0⟫".to_string()
                };
                Ok(ChatResponse {
                    content,
                    reasoning_content: None,
                    model: "mock-model".to_string(),
                    prompt_tokens: None,
                    completion_tokens: None,
                })
            }

            async fn stream_chat(
                &self,
                req: ChatRequest,
                http: &HttpClient,
                _tx: tokio::sync::mpsc::Sender<StreamEvent>,
                cancel: CancellationToken,
            ) -> Result<ChatResponse, LlmError> {
                self.complete(req, http, cancel).await
            }

            async fn list_models(&self, _http: &HttpClient) -> Result<Vec<String>, LlmError> {
                Ok(vec!["mock-model".to_string()])
            }

            async fn embed(
                &self,
                _model: &str,
                _inputs: &[String],
                _http: &HttpClient,
            ) -> Result<Vec<Vec<f32>>, LlmError> {
                Ok(Vec::new())
            }

            async fn rerank(
                &self,
                _model: &str,
                _query: &str,
                _documents: &[String],
                _top_n: usize,
                _http: &HttpClient,
            ) -> Result<Vec<crate::providers::llm::RerankItem>, LlmError> {
                Ok(Vec::new())
            }
        }

        let db = DbHandle::open_in_memory().unwrap();
        let http = HttpClient::new(Arc::new(AtomicBool::new(true))).unwrap();
        let gw = BadThenGoodGateway {
            calls: AtomicUsize::new(0),
        };
        let input = vec![TranslateBlockInput {
            block_id: "b1".into(),
            page_idx: 0,
            text: "Energy is $E=mc^2$".into(),
        }];

        // First call falls back and must NOT poison cache.
        let r1 = translate_blocks_cached(
            &db,
            &gw,
            &http,
            None,
            "mock-model",
            "en",
            "zh",
            "",
            true,
            input.clone(),
            CancellationToken::new(),
        )
        .await
        .unwrap();
        assert!(r1[0].shield_fallback);
        assert!(!r1[0].from_cache);
        assert_eq!(r1[0].translated_text, "Energy is $E=mc^2$");

        // Second call hits gateway again and caches the valid translation.
        let r2 = translate_blocks_cached(
            &db,
            &gw,
            &http,
            None,
            "mock-model",
            "en",
            "zh",
            "",
            true,
            input.clone(),
            CancellationToken::new(),
        )
        .await
        .unwrap();
        assert!(!r2[0].shield_fallback);
        assert!(!r2[0].from_cache);
        assert_eq!(r2[0].translated_text, "正确的译文 $E=mc^2$");
        assert_eq!(gw.calls.load(Ordering::SeqCst), 2);

        // Third call serves from cache.
        let r3 = translate_blocks_cached(
            &db,
            &gw,
            &http,
            None,
            "mock-model",
            "en",
            "zh",
            "",
            true,
            input,
            CancellationToken::new(),
        )
        .await
        .unwrap();
        assert!(r3[0].from_cache);
        assert_eq!(r3[0].translated_text, "正确的译文 $E=mc^2$");
        assert_eq!(gw.calls.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn translate_blocks_cached_skips_legacy_poisoned_shield_fallback_rows() {
        use crate::providers::llm::{ChatResponse, StreamEvent};
        use async_trait::async_trait;
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
        use std::sync::Arc;

        struct GoodGateway {
            calls: AtomicUsize,
        }

        #[async_trait]
        impl LlmGateway for GoodGateway {
            fn provider_id(&self) -> &str {
                "mock"
            }

            async fn complete(
                &self,
                _req: ChatRequest,
                _http: &HttpClient,
                _cancel: CancellationToken,
            ) -> Result<ChatResponse, LlmError> {
                self.calls.fetch_add(1, Ordering::SeqCst);
                Ok(ChatResponse {
                    content: "修复后的译文 ⟪M0⟫".to_string(),
                    reasoning_content: None,
                    model: "mock-model".to_string(),
                    prompt_tokens: None,
                    completion_tokens: None,
                })
            }

            async fn stream_chat(
                &self,
                req: ChatRequest,
                http: &HttpClient,
                _tx: tokio::sync::mpsc::Sender<StreamEvent>,
                cancel: CancellationToken,
            ) -> Result<ChatResponse, LlmError> {
                self.complete(req, http, cancel).await
            }

            async fn list_models(&self, _http: &HttpClient) -> Result<Vec<String>, LlmError> {
                Ok(vec!["mock-model".to_string()])
            }

            async fn embed(
                &self,
                _model: &str,
                _inputs: &[String],
                _http: &HttpClient,
            ) -> Result<Vec<Vec<f32>>, LlmError> {
                Ok(Vec::new())
            }

            async fn rerank(
                &self,
                _model: &str,
                _query: &str,
                _documents: &[String],
                _top_n: usize,
                _http: &HttpClient,
            ) -> Result<Vec<crate::providers::llm::RerankItem>, LlmError> {
                Ok(Vec::new())
            }
        }

        let db = DbHandle::open_in_memory().unwrap();
        let src = "Formula $x+y=z$";
        let key = translation_cache_key(src, "mock-model", "en", "zh-CN", "");
        // Seed legacy poisoned row where `shield_fallback == true`.
        db.put_translation(TranslationCacheRecord {
            cache_key: key.clone(),
            book_id: None,
            page_idx: Some(0),
            block_id: Some("b_legacy".into()),
            model_id: "mock-model".into(),
            source_lang: "en".into(),
            target_lang: "zh-CN".into(),
            glossary_hash: "".into(),
            source_text: src.into(),
            translated_text: src.into(),
            shield_fallback: true,
            updated_at: 1,
        })
        .await
        .unwrap();

        let http = HttpClient::new(Arc::new(AtomicBool::new(true))).unwrap();
        let gw = GoodGateway {
            calls: AtomicUsize::new(0),
        };
        let res = translate_blocks_cached(
            &db,
            &gw,
            &http,
            None,
            "mock-model",
            "en",
            "zh",
            "",
            true,
            vec![TranslateBlockInput {
                block_id: "b_legacy".into(),
                page_idx: 0,
                text: src.into(),
            }],
            CancellationToken::new(),
        )
        .await
        .unwrap();

        assert_eq!(gw.calls.load(Ordering::SeqCst), 1);
        assert!(!res[0].from_cache);
        assert!(!res[0].shield_fallback);
        assert_eq!(res[0].translated_text, "修复后的译文 $x+y=z$");

        // Poisoned row is now healed in DB with `shield_fallback == false`.
        let cached = db.get_translation(key).await.unwrap().unwrap();
        assert!(!cached.shield_fallback);
        assert_eq!(cached.translated_text, "修复后的译文 $x+y=z$");
    }
}

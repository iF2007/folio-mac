use std::collections::HashMap;
use std::time::Duration;

use reqwest::header::CONTENT_TYPE;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use thiserror::Error;
use tokio_util::sync::CancellationToken;
use url::Url;

use crate::core::db::{unix_now_ms, DbError, DbHandle, TranslationCacheRecord};
use crate::core::http::{HttpClient, HttpError};
use crate::providers::llm::{ChatMessage, ChatRequest, ChatRole, LlmError, LlmGateway};

pub const GOOGLE_TRANSLATE_FREE_ENDPOINT: &str =
    "https://translate.googleapis.com/translate_a/single";
pub const GOOGLE_TRANSLATE_FREE_MODEL_ID: &str = "google-gtx";
const MAX_GOOGLE_CHUNK_CHARS: usize = 1500;
const GOOGLE_REQUEST_TIMEOUT: Duration = Duration::from_secs(20);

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
    #[error("翻译请求已取消")]
    Canceled,
    #[error("{0}")]
    GoogleFree(String),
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

/// Replace LaTeX math spans (`$$...$$`, `\[...\]`, `\(...\)`, `$...$`) with stable
/// `⟪M{i}⟫` placeholder tokens so translators never corrupt formulas.
pub fn shield_latex(input: &str) -> (String, Vec<String>) {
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
                let token = format!("⟪M{}⟫", slots.len());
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
                let token = format!("⟪M{}⟫", slots.len());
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
                let token = format!("⟪M{}⟫", slots.len());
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
                    let token = format!("⟪M{}⟫", slots.len());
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

/// Gently restore minor whitespace or case perturbations introduced by NMT engines
/// around shielded math placeholders (e.g. `⟪ M0 ⟫`, `⟪m1⟫`) back into canonical `⟪M{i}⟫`.
pub fn normalize_latex_placeholders(translated: &str) -> String {
    if !translated.contains('⟪') {
        return translated.to_string();
    }
    let mut out = String::with_capacity(translated.len());
    let mut offset = 0_usize;
    let bytes = translated.as_bytes();
    let open_len = '⟪'.len_utf8();
    let close_len = '⟫'.len_utf8();

    while offset < bytes.len() {
        let rest = &translated[offset..];
        let Some(rel_open) = rest.find('⟪') else {
            out.push_str(rest);
            break;
        };
        out.push_str(&rest[..rel_open]);
        let start = offset + rel_open;
        let mut cursor = start + open_len;

        // Skip optional whitespace after `⟪`
        while let Some(ch) = translated[cursor..].chars().next() {
            if ch.is_whitespace() {
                cursor += ch.len_utf8();
            } else {
                break;
            }
        }
        // Expect `M` or `m`
        let has_m = matches!(translated[cursor..].chars().next(), Some('M' | 'm'));
        if !has_m {
            out.push('⟪');
            offset = start + open_len;
            continue;
        }
        cursor += 1;

        // Skip optional whitespace after `M`
        while let Some(ch) = translated[cursor..].chars().next() {
            if ch.is_whitespace() {
                cursor += ch.len_utf8();
            } else {
                break;
            }
        }

        // Collect 1+ ASCII digits
        let digits_start = cursor;
        while cursor < bytes.len() && bytes[cursor].is_ascii_digit() {
            cursor += 1;
        }
        let digits_end = cursor;
        if digits_end == digits_start {
            out.push('⟪');
            offset = start + open_len;
            continue;
        }

        // Skip optional whitespace before `⟫`
        while let Some(ch) = translated[cursor..].chars().next() {
            if ch.is_whitespace() {
                cursor += ch.len_utf8();
            } else {
                break;
            }
        }

        if translated[cursor..].starts_with('⟫') {
            out.push_str("⟪M");
            out.push_str(&translated[digits_start..digits_end]);
            out.push('⟫');
            offset = cursor + close_len;
        } else {
            out.push('⟪');
            offset = start + open_len;
        }
    }
    out
}

/// Normalize BCP-47 / shorthand language codes for Google Translate (`zh` -> `zh-CN`,
/// `zh-hant` -> `zh-TW`, empty -> `auto`).
pub fn normalize_google_lang(code: &str) -> String {
    let trimmed = code.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("auto") {
        return "auto".to_string();
    }
    let cleaned = trimmed.replace('_', "-");
    let lower = cleaned.to_ascii_lowercase();
    match lower.as_str() {
        "zh" | "zh-cn" | "zh-hans" | "zh-sg" => "zh-CN".to_string(),
        "zh-tw" | "zh-hant" | "zh-hk" | "zh-mo" => "zh-TW".to_string(),
        _ => {
            let mut parts = cleaned
                .split('-')
                .filter(|seg| !seg.is_empty() && seg.chars().all(|c| c.is_ascii_alphanumeric()));
            let Some(first) = parts.next() else {
                return "auto".to_string();
            };
            let mut out = first.to_ascii_lowercase();
            for seg in parts {
                out.push('-');
                if seg.len() == 2 && seg.chars().all(|c| c.is_ascii_alphabetic()) {
                    out.push_str(&seg.to_ascii_uppercase());
                } else if seg.len() == 4 && seg.chars().all(|c| c.is_ascii_alphabetic()) {
                    let mut chars = seg.chars();
                    if let Some(c0) = chars.next() {
                        out.push(c0.to_ascii_uppercase());
                        out.push_str(&chars.as_str().to_ascii_lowercase());
                    }
                } else {
                    out.push_str(&seg.to_ascii_lowercase());
                }
            }
            out
        }
    }
}

fn strip_math_placeholders_for_lang_detect(text: &str) -> String {
    let normalized = normalize_latex_placeholders(text);
    let mut out = String::with_capacity(normalized.len());
    let mut offset = 0_usize;
    let open_len = "⟪M".len();
    let close_len = '⟫'.len_utf8();
    while offset < normalized.len() {
        let rest = &normalized[offset..];
        let Some(rel) = rest.find("⟪M") else {
            out.push_str(rest);
            break;
        };
        out.push_str(&rest[..rel]);
        let after_open = offset + rel + open_len;
        let Some(rel_end) = normalized[after_open..].find('⟫') else {
            out.push_str(&normalized[offset + rel..]);
            break;
        };
        let inner = &normalized[after_open..after_open + rel_end];
        if !inner.is_empty() && inner.bytes().all(|b| b.is_ascii_digit()) {
            out.push(' ');
            offset = after_open + rel_end + close_len;
        } else {
            out.push_str("⟪M");
            offset = after_open;
        }
    }
    out
}

/// Fast local language hint used before the initial Google GTX call (and for LLM `auto`
/// prompts). Strips `⟪M{i}⟫` placeholders first so math slots never skew script counts.
pub fn detect_primary_language_hint(text: &str) -> &'static str {
    let stripped = strip_math_placeholders_for_lang_detect(text);
    let mut kana = 0_usize;
    let mut hangul = 0_usize;
    let mut cjk = 0_usize;
    let mut latin = 0_usize;

    for ch in stripped.chars() {
        match ch {
            '\u{3040}'..='\u{30FF}' | '\u{FF66}'..='\u{FF9F}' => kana += 1,
            '\u{AC00}'..='\u{D7AF}' | '\u{1100}'..='\u{11FF}' | '\u{3130}'..='\u{318F}' => {
                hangul += 1;
            }
            '\u{4E00}'..='\u{9FFF}' | '\u{3400}'..='\u{4DBF}' | '\u{F900}'..='\u{FAFF}' => {
                cjk += 1;
            }
            c if c.is_ascii_alphabetic() || ('\u{00C0}'..='\u{024F}').contains(&c) => latin += 1,
            _ => {}
        }
    }

    if kana > 0 && (kana + cjk) * 2 >= latin && kana >= hangul {
        "ja"
    } else if hangul > 0 && hangul * 2 >= cjk + latin {
        "ko"
    } else if cjk > 0 && cjk * 4 >= latin {
        "zh-CN"
    } else if latin > 0 {
        "en"
    } else {
        "auto"
    }
}

/// Default `auto` translation direction: Chinese -> English; English or any other
/// detected language -> Simplified Chinese (`zh-CN`).
pub fn resolve_auto_target_lang(detected_source: &str) -> &'static str {
    let lower = detected_source.trim().to_ascii_lowercase();
    if lower.starts_with("zh") {
        "en"
    } else {
        "zh-CN"
    }
}

fn human_readable_lang_name(code: &str) -> &str {
    match code {
        "zh-CN" | "zh" => "简体中文",
        "zh-TW" => "繁体中文",
        "en" => "英文",
        "ja" => "日文",
        "ko" => "韩文",
        "fr" => "法文",
        "de" => "德文",
        "es" => "西班牙文",
        "ru" => "俄文",
        other => other,
    }
}

fn find_placeholder_spans(text: &str) -> Vec<(usize, usize)> {
    let mut spans = Vec::new();
    let mut offset = 0_usize;
    let open_len = "⟪M".len();
    let close_len = '⟫'.len_utf8();
    while let Some(rel) = text[offset..].find("⟪M") {
        let start = offset + rel;
        let after_open = start + open_len;
        let Some(rel_end) = text[after_open..].find('⟫') else {
            break;
        };
        let inner = &text[after_open..after_open + rel_end];
        let end = after_open + rel_end + close_len;
        if !inner.is_empty() && inner.bytes().all(|b| b.is_ascii_digit()) {
            spans.push((start, end));
            offset = end;
        } else {
            offset = after_open;
        }
    }
    spans
}

fn inside_any_span(spans: &[(usize, usize)], pos: usize) -> Option<(usize, usize)> {
    spans
        .iter()
        .copied()
        .find(|&(start, end)| pos > start && pos < end)
}

/// Split long text into chunks bounded by `max_chars` (paragraphs -> newlines ->
/// sentence punctuation -> whitespace) while guaranteeing no `⟪M{i}⟫` math placeholder
/// is ever cut across chunk boundaries.
pub fn split_text_for_google(text: &str, max_chars: usize) -> Vec<String> {
    let max_chars = max_chars.max(1);
    if text.chars().count() <= max_chars {
        return vec![text.to_string()];
    }

    let spans = find_placeholder_spans(text);
    let mut chunks = Vec::new();
    let mut start = 0_usize;

    while start < text.len() {
        let rem = &text[start..];
        if rem.chars().count() <= max_chars {
            chunks.push(rem.to_string());
            break;
        }

        let mut limit = start;
        for (count, (rel_idx, ch)) in rem.char_indices().enumerate() {
            if count == max_chars {
                limit = start + rel_idx;
                break;
            }
            limit = start + rel_idx + ch.len_utf8();
        }

        // Never allow `limit` to fall inside a `⟪M{i}⟫` placeholder.
        if let Some((ps, pe)) = inside_any_span(&spans, limit) {
            if ps > start {
                limit = ps;
            } else {
                // Chunk starts on an oversized placeholder itself: keep it intact.
                chunks.push(text[start..pe].to_string());
                start = pe;
                continue;
            }
        }

        let window = &text[start..limit];
        let mut chosen: Option<usize> = None;

        // 1. Paragraph break `\n\n`
        if let Some(pos) = window.rfind("\n\n") {
            let cut = start + pos + 2;
            if cut > start && inside_any_span(&spans, cut).is_none() {
                chosen = Some(cut);
            }
        }

        // 2. Single newline `\n`
        if chosen.is_none() {
            if let Some(pos) = window.rfind('\n') {
                let cut = start + pos + 1;
                if cut > start && inside_any_span(&spans, cut).is_none() {
                    chosen = Some(cut);
                }
            }
        }

        // 3. Sentence-ending punctuation
        if chosen.is_none() {
            for (rel_idx, ch) in window.char_indices().rev() {
                if matches!(ch, '。' | '！' | '？' | '.' | '!' | '?' | ';' | '；') {
                    let cut = start + rel_idx + ch.len_utf8();
                    if cut > start && inside_any_span(&spans, cut).is_none() {
                        chosen = Some(cut);
                        break;
                    }
                }
            }
        }

        // 4. Whitespace boundary
        if chosen.is_none() {
            for (rel_idx, ch) in window.char_indices().rev() {
                if ch.is_whitespace() {
                    let cut = start + rel_idx + ch.len_utf8();
                    if cut > start && inside_any_span(&spans, cut).is_none() {
                        chosen = Some(cut);
                        break;
                    }
                }
            }
        }

        let cut = chosen.unwrap_or(limit);
        let cut = if cut <= start {
            let first_len = text[start..].chars().next().map_or(1, char::len_utf8);
            start + first_len
        } else {
            cut
        };
        chunks.push(text[start..cut].to_string());
        start = cut;
    }

    chunks
}

/// Parse Google Translate `translate_a/single` JSON array response.
/// Joins all `root[0][*][0]` translated segments and extracts detected source language
/// from `root[2]` (falling back to `root[8][0][0]`).
pub fn parse_google_translate_response(
    raw: &str,
) -> Result<(String, Option<String>), TranslateError> {
    let val: serde_json::Value = serde_json::from_str(raw).map_err(|_| {
        TranslateError::GoogleFree(
            "Google 翻译返回了无效响应（非 JSON 数据），可能触发风控或服务暂不可用。".into(),
        )
    })?;
    let root = val.as_array().ok_or_else(|| {
        TranslateError::GoogleFree("Google 翻译返回了非数组 JSON 响应，无法解析译文。".into())
    })?;
    let segments = root.first().and_then(|v| v.as_array()).ok_or_else(|| {
        TranslateError::GoogleFree("Google 翻译响应缺少译文分段数组（root[0]）。".into())
    })?;

    let mut translated = String::new();
    for seg in segments {
        if let Some(piece) = seg.get(0).and_then(|v| v.as_str()) {
            translated.push_str(piece);
        }
    }

    let detected_raw = root
        .get(2)
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            root.get(8)
                .and_then(|v| v.get(0))
                .and_then(|v| v.get(0))
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
        });

    let detected = detected_raw.and_then(|raw_lang| {
        let norm = normalize_google_lang(raw_lang);
        (norm != "auto").then_some(norm)
    });

    Ok((translated, detected))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GoogleTranslateOutcome {
    pub translated_text: String,
    pub detected_source_lang: String,
    pub resolved_target_lang: String,
}

/// API-key-free Google Translate (`client=gtx`) client routed strictly through [`HttpClient`]
/// so the global offline lock and redirect policy always apply.
#[derive(Debug, Clone)]
pub struct GoogleTranslateFreeClient {
    pub endpoint: String,
}

impl GoogleTranslateFreeClient {
    pub fn new(base_url_override: Option<&str>) -> Self {
        let endpoint = base_url_override
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(GOOGLE_TRANSLATE_FREE_ENDPOINT)
            .to_string();
        Self { endpoint }
    }

    fn build_request_url(&self, sl: &str, tl: &str) -> Result<Url, TranslateError> {
        let mut url = Url::parse(&self.endpoint)
            .map_err(|e| TranslateError::GoogleFree(format!("Google 翻译接口地址无效: {e}")))?;
        let existing: Vec<(String, String)> = url
            .query_pairs()
            .filter(|(k, _)| !matches!(k.as_ref(), "client" | "sl" | "tl" | "dt"))
            .map(|(k, v)| (k.into_owned(), v.into_owned()))
            .collect();
        {
            let mut pairs = url.query_pairs_mut();
            pairs.clear();
            for (k, v) in existing {
                pairs.append_pair(&k, &v);
            }
            pairs.append_pair("client", "gtx");
            pairs.append_pair("sl", sl);
            pairs.append_pair("tl", tl);
            pairs.append_pair("dt", "t");
        }
        Ok(url)
    }

    pub async fn translate_chunk(
        &self,
        http: &HttpClient,
        text: &str,
        sl: &str,
        tl: &str,
        cancel: CancellationToken,
    ) -> Result<(String, Option<String>), TranslateError> {
        if cancel.is_cancelled() {
            return Err(TranslateError::Canceled);
        }
        let url = self.build_request_url(sl, tl)?;
        let form_body = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("q", text)
            .finish();

        let builder = http
            .request(reqwest::Method::POST, url.as_str())?
            .header(
                CONTENT_TYPE,
                reqwest::header::HeaderValue::from_static(
                    "application/x-www-form-urlencoded;charset=UTF-8",
                ),
            )
            .timeout(GOOGLE_REQUEST_TIMEOUT)
            .body(form_body);

        let resp = tokio::select! {
            _ = cancel.cancelled() => return Err(TranslateError::Canceled),
            res = builder.send() => res?,
        };

        let status = resp.status();
        let body = tokio::select! {
            _ = cancel.cancelled() => return Err(TranslateError::Canceled),
            res = resp.text() => res.map_err(|e| TranslateError::GoogleFree(format!("读取 Google 翻译响应失败: {e}")))?,
        };

        if status.as_u16() == 429 {
            return Err(TranslateError::GoogleFree(
                "Google 翻译请求过于频繁（429），请稍后重试。".into(),
            ));
        }
        if !status.is_success() {
            return Err(TranslateError::GoogleFree(format!(
                "Google 翻译接口返回异常状态（HTTP {}）。",
                status.as_u16()
            )));
        }

        let (translated, detected) = parse_google_translate_response(&body)?;
        if !text.trim().is_empty() && translated.trim().is_empty() {
            return Err(TranslateError::GoogleFree(
                "Google 翻译返回了空译文，请稍后重试。".into(),
            ));
        }
        Ok((translated, detected))
    }

    async fn translate_chunks(
        &self,
        http: &HttpClient,
        chunks: &[String],
        sl: &str,
        tl: &str,
        cancel: CancellationToken,
    ) -> Result<(String, Option<String>), TranslateError> {
        let mut combined = String::new();
        let mut first_detected: Option<String> = None;

        for chunk in chunks {
            let trimmed_start = chunk.trim_start();
            let leading = &chunk[..chunk.len() - trimmed_start.len()];
            let core = trimmed_start.trim_end();
            let trailing = &trimmed_start[core.len()..];

            if core.is_empty() {
                combined.push_str(chunk);
                continue;
            }
            let (piece, detected) = self
                .translate_chunk(http, core, sl, tl, cancel.clone())
                .await?;
            if first_detected.is_none() {
                first_detected = detected;
            }
            combined.push_str(leading);
            combined.push_str(&piece);
            combined.push_str(trailing);
        }

        Ok((combined, first_detected))
    }

    /// Translate full text with automatic language detection, default zh<->en auto-target
    /// resolution, and one-shot boundary correction when Google's detected source language
    /// disagrees with the initial local script hint.
    pub async fn translate_text(
        &self,
        http: &HttpClient,
        text: &str,
        source_lang: &str,
        target_lang: &str,
        cancel: CancellationToken,
    ) -> Result<GoogleTranslateOutcome, TranslateError> {
        let norm_sl = normalize_google_lang(source_lang);
        let norm_tl = normalize_google_lang(target_lang);
        let chunks = split_text_for_google(text, MAX_GOOGLE_CHUNK_CHARS);

        if norm_tl == "auto" {
            let hint = if norm_sl != "auto" {
                norm_sl.as_str()
            } else {
                detect_primary_language_hint(text)
            };
            let initial_tl = resolve_auto_target_lang(hint);
            let req_sl = if norm_sl == "auto" {
                "auto"
            } else {
                norm_sl.as_str()
            };

            let (first_text, first_detected) = self
                .translate_chunks(http, &chunks, req_sl, initial_tl, cancel.clone())
                .await?;

            if norm_sl == "auto" {
                if let Some(ref detected_lang) = first_detected {
                    let corrected_tl = resolve_auto_target_lang(detected_lang);
                    if corrected_tl != initial_tl {
                        let (second_text, second_detected) = self
                            .translate_chunks(http, &chunks, "auto", corrected_tl, cancel)
                            .await?;
                        let final_detected =
                            second_detected.unwrap_or_else(|| detected_lang.clone());
                        return Ok(GoogleTranslateOutcome {
                            translated_text: second_text,
                            detected_source_lang: final_detected,
                            resolved_target_lang: corrected_tl.to_string(),
                        });
                    }
                }
            }

            let final_detected = first_detected.unwrap_or_else(|| hint.to_string());
            Ok(GoogleTranslateOutcome {
                translated_text: first_text,
                detected_source_lang: final_detected,
                resolved_target_lang: initial_tl.to_string(),
            })
        } else {
            let (translated_text, detected) = self
                .translate_chunks(http, &chunks, &norm_sl, &norm_tl, cancel)
                .await?;
            let final_detected = detected.unwrap_or_else(|| {
                if norm_sl != "auto" {
                    norm_sl.clone()
                } else {
                    detect_primary_language_hint(text).to_string()
                }
            });
            Ok(GoogleTranslateOutcome {
                translated_text,
                detected_source_lang: final_detected,
                resolved_target_lang: norm_tl,
            })
        }
    }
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

fn non_auto_lang_option(lang: &str) -> Option<String> {
    let trimmed = lang.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("auto") {
        None
    } else {
        Some(trimmed.to_string())
    }
}

/// Translate a batch of blocks via API-key-free Google Translate (`client=gtx`),
/// backed by SQLite hash caching (zero-migration language direction restoration)
/// and LaTeX placeholder protection.
#[allow(clippy::too_many_arguments)]
pub async fn translate_blocks_with_google_free_cached(
    db: &DbHandle,
    client: &GoogleTranslateFreeClient,
    http: &HttpClient,
    book_id: Option<&str>,
    source_lang: &str,
    target_lang: &str,
    glossary_hash: &str,
    latex_shield: bool,
    blocks: Vec<TranslateBlockInput>,
    cancel: CancellationToken,
) -> Result<Vec<TranslateBlockResult>, TranslateError> {
    let norm_req_sl = normalize_google_lang(source_lang);
    let norm_req_tl = normalize_google_lang(target_lang);
    let mut results = Vec::with_capacity(blocks.len());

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

        let cache_key = translation_cache_key(
            trimmed,
            GOOGLE_TRANSLATE_FREE_MODEL_ID,
            &norm_req_sl,
            &norm_req_tl,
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
                    detected_source_lang: non_auto_lang_option(&hit.source_lang),
                    resolved_target_lang: non_auto_lang_option(&hit.target_lang),
                });
                continue;
            }
        }

        let (payload_text, slots) = if latex_shield {
            shield_latex(trimmed)
        } else {
            (trimmed.to_string(), Vec::new())
        };

        let outcome = client
            .translate_text(
                http,
                &payload_text,
                &norm_req_sl,
                &norm_req_tl,
                cancel.clone(),
            )
            .await?;

        let (final_text, shield_fallback) = if latex_shield {
            let normalized = normalize_latex_placeholders(outcome.translated_text.trim());
            match restore_latex(&normalized, &slots) {
                Ok(ok) => (ok, false),
                Err(_) => (trimmed.to_string(), true),
            }
        } else {
            (outcome.translated_text.trim().to_string(), false)
        };

        let stored_source = outcome.detected_source_lang.clone();
        let stored_target = outcome.resolved_target_lang.clone();

        if !shield_fallback {
            db.put_translation(TranslationCacheRecord {
                cache_key,
                book_id: book_id.map(str::to_string),
                page_idx: Some(blk.page_idx),
                block_id: Some(blk.block_id.clone()),
                model_id: GOOGLE_TRANSLATE_FREE_MODEL_ID.to_string(),
                source_lang: stored_source.clone(),
                target_lang: stored_target.clone(),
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
            detected_source_lang: non_auto_lang_option(&stored_source),
            resolved_target_lang: non_auto_lang_option(&stored_target),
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
    let key_sl = {
        let t = source_lang.trim();
        if t.is_empty() {
            "auto"
        } else {
            t
        }
    };
    let key_tl = {
        let t = target_lang.trim();
        if t.is_empty() {
            "auto"
        } else {
            t
        }
    };
    let norm_req_sl = normalize_google_lang(key_sl);
    let norm_req_tl = normalize_google_lang(key_tl);

    let mut results = Vec::with_capacity(blocks.len());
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
        let cache_key = translation_cache_key(trimmed, model_id, key_sl, key_tl, glossary_hash);
        if let Some(hit) = db.get_translation(cache_key.clone()).await? {
            if !hit.shield_fallback {
                results.push(TranslateBlockResult {
                    block_id: blk.block_id,
                    source_text: blk.text,
                    translated_text: hit.translated_text,
                    from_cache: true,
                    shield_fallback: false,
                    detected_source_lang: non_auto_lang_option(&hit.source_lang),
                    resolved_target_lang: non_auto_lang_option(&hit.target_lang),
                });
                continue;
            }
        }

        let (payload_text, slots) = if latex_shield {
            shield_latex(trimmed)
        } else {
            (trimmed.to_string(), Vec::new())
        };

        let resolved_source = if norm_req_sl == "auto" {
            detect_primary_language_hint(&payload_text).to_string()
        } else {
            norm_req_sl.clone()
        };
        let resolved_target = if norm_req_tl == "auto" {
            resolve_auto_target_lang(&resolved_source).to_string()
        } else {
            norm_req_tl.clone()
        };

        let target_label = human_readable_lang_name(&resolved_target);
        let prompt = if resolved_source == "auto" {
            format!(
                "将以下学术段落翻译为 {target_label}。保留所有 ⟪M0⟫、⟪M1⟫ 等占位符原样不改，仅输出译文：\n\n{payload_text}"
            )
        } else {
            let source_label = human_readable_lang_name(&resolved_source);
            format!(
                "将以下学术段落从 {source_label} 翻译为 {target_label}。保留所有 ⟪M0⟫、⟪M1⟫ 等占位符原样不改，仅输出译文：\n\n{payload_text}"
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
            let normalized = normalize_latex_placeholders(resp.content.trim());
            match restore_latex(&normalized, &slots) {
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
                source_lang: resolved_source.clone(),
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
            detected_source_lang: non_auto_lang_option(&resolved_source),
            resolved_target_lang: non_auto_lang_option(&resolved_target),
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
        let key = translation_cache_key(src, "mock-model", "en", "zh", "");
        // Seed legacy poisoned row where `shield_fallback == true`.
        db.put_translation(TranslationCacheRecord {
            cache_key: key.clone(),
            book_id: None,
            page_idx: Some(0),
            block_id: Some("b_legacy".into()),
            model_id: "mock-model".into(),
            source_lang: "en".into(),
            target_lang: "zh".into(),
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

    #[test]
    fn language_normalization_detection_placeholder_normalization_and_chunking() {
        // normalize_google_lang
        assert_eq!(normalize_google_lang(""), "auto");
        assert_eq!(normalize_google_lang("AUTO"), "auto");
        assert_eq!(normalize_google_lang("zh"), "zh-CN");
        assert_eq!(normalize_google_lang("zh_hans"), "zh-CN");
        assert_eq!(normalize_google_lang("zh-Hant"), "zh-TW");
        assert_eq!(normalize_google_lang("EN"), "en");
        assert_eq!(normalize_google_lang("ja"), "ja");
        assert_eq!(normalize_google_lang("pt_br"), "pt-BR");

        // detect_primary_language_hint ignores ⟪M0⟫ placeholders
        assert_eq!(
            detect_primary_language_hint("能量方程 ⟪M0⟫ 在 Transformer 中成立。"),
            "zh-CN"
        );
        assert_eq!(
            detect_primary_language_hint("Attention mechanism with ⟪M0⟫ and ⟪M1⟫."),
            "en"
        );
        assert_eq!(
            detect_primary_language_hint("量子力学の基本方程式 ⟪M0⟫。"),
            "ja"
        );
        assert_eq!(detect_primary_language_hint("자연어 처리 모델 ⟪M0⟫."), "ko");

        // resolve_auto_target_lang
        assert_eq!(resolve_auto_target_lang("zh-CN"), "en");
        assert_eq!(resolve_auto_target_lang("zh-TW"), "en");
        assert_eq!(resolve_auto_target_lang("en"), "zh-CN");
        assert_eq!(resolve_auto_target_lang("ja"), "zh-CN");
        assert_eq!(resolve_auto_target_lang("fr"), "zh-CN");

        // normalize_latex_placeholders
        assert_eq!(
            normalize_latex_placeholders("公式 ⟪ M0 ⟫ 与 ⟪m 1⟫ 以及 ⟪  M2 ⟫，保留 ⟪非占位⟫"),
            "公式 ⟪M0⟫ 与 ⟪M1⟫ 以及 ⟪M2⟫，保留 ⟪非占位⟫"
        );

        // split_text_for_google never cuts inside `⟪M{i}⟫`
        let long_text = format!(
            "{}⟪M0⟫{}⟪M12⟫{}",
            "A".repeat(45),
            "B".repeat(45),
            "C".repeat(45)
        );
        let chunks = split_text_for_google(&long_text, 48);
        assert!(chunks.len() >= 3);
        assert_eq!(chunks.concat(), long_text);
        for chunk in &chunks {
            assert_eq!(
                chunk.matches('⟪').count(),
                chunk.matches('⟫').count(),
                "chunk split placeholder: {chunk:?}"
            );
        }

        // parse_google_translate_response multi-sentence join + detected fallback
        let multi =
            r#"[[["Hello ","你好 ",null,null,1],["world.","世界。",null,null,1]],null,"zh-CN"]"#;
        let (txt, det) = parse_google_translate_response(multi).unwrap();
        assert_eq!(txt, "Hello world.");
        assert_eq!(det.as_deref(), Some("zh-CN"));

        let fallback_det =
            r#"[[["Bonjour","Hello"]],null,null,null,null,null,null,null,[["en"],null,[1]]]"#;
        let (txt2, det2) = parse_google_translate_response(fallback_det).unwrap();
        assert_eq!(txt2, "Bonjour");
        assert_eq!(det2.as_deref(), Some("en"));

        assert!(parse_google_translate_response("<html>captcha</html>").is_err());
        assert!(parse_google_translate_response(r#"{"error":"bad"}"#).is_err());
    }

    #[tokio::test]
    async fn google_translate_free_handles_auto_zh_en_explicit_targets_shield_cache_and_offline_lock(
    ) {
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
        use std::sync::Arc;
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let hits = Arc::new(AtomicUsize::new(0));
        let hits_bg = Arc::clone(&hits);

        tokio::spawn(async move {
            while let Ok((mut sock, _)) = listener.accept().await {
                hits_bg.fetch_add(1, Ordering::SeqCst);
                let mut raw = Vec::new();
                let mut buf = [0u8; 4096];
                // Read headers and full Content-Length body.
                let mut header_end: Option<usize> = None;
                let mut content_len: usize = 0;
                loop {
                    let n = sock.read(&mut buf).await.unwrap_or(0);
                    if n == 0 {
                        break;
                    }
                    raw.extend_from_slice(&buf[..n]);
                    if header_end.is_none() {
                        if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                            header_end = Some(pos + 4);
                            let head = String::from_utf8_lossy(&raw[..pos]);
                            for line in head.lines() {
                                if let Some((k, v)) = line.split_once(':') {
                                    if k.trim().eq_ignore_ascii_case("content-length") {
                                        content_len = v.trim().parse().unwrap_or(0);
                                    }
                                }
                            }
                        }
                    }
                    if let Some(end) = header_end {
                        if raw.len() >= end + content_len {
                            break;
                        }
                    }
                }
                let head_end = header_end.unwrap_or(raw.len());
                let head_str = String::from_utf8_lossy(&raw[..head_end]);
                let first_line = head_str.lines().next().unwrap_or("");
                let path_query = first_line.split_whitespace().nth(1).unwrap_or("/");
                let parsed_url = Url::parse(&format!("http://localhost{path_query}")).unwrap();
                let tl = parsed_url
                    .query_pairs()
                    .find(|(k, _)| k == "tl")
                    .map(|(_, v)| v.into_owned())
                    .unwrap_or_default();

                let body_bytes = &raw[head_end..];
                let q = url::form_urlencoded::parse(body_bytes)
                    .find(|(k, _)| k == "q")
                    .map(|(_, v)| v.into_owned())
                    .unwrap_or_default();

                let (status_line, resp_body) = if q.contains("__429__") {
                    ("HTTP/1.1 429 Too Many Requests", "rate limit".to_string())
                } else if q.contains("__HTML__") {
                    ("HTTP/1.1 200 OK", "<html>blocked</html>".to_string())
                } else if q.contains("__MIXED_IS_ZH__") {
                    // Simulate mixed text that local hint thinks is English, while Google detects zh-CN.
                    let out = if tl == "en" {
                        "Mixed text translated to English."
                    } else {
                        "混合文本保留原样"
                    };
                    (
                        "HTTP/1.1 200 OK",
                        serde_json::json!([[[out, q, null, null, 1]], null, "zh-CN"]).to_string(),
                    )
                } else if q.contains("你好") {
                    let out = match tl.as_str() {
                        "en" => q
                            .replace("你好世界", "Hello world")
                            .replace("⟪M0⟫", "⟪ M0 ⟫"),
                        "ja" => q
                            .replace("你好世界", "こんにちは世界")
                            .replace("⟪M0⟫", "⟪ m0 ⟫"),
                        "fr" => q.replace("你好世界", "Bonjour le monde"),
                        _ => format!("[{tl}] {q}"),
                    };
                    (
                        "HTTP/1.1 200 OK",
                        serde_json::json!([[[out, q, null, null, 1]], null, "zh-CN"]).to_string(),
                    )
                } else {
                    let out = match tl.as_str() {
                        "zh-CN" => q.replace("Hello world", "你好世界"),
                        "ja" => q.replace("Hello world", "ハローワールド"),
                        "fr" => q.replace("Hello world", "Bonjour le monde"),
                        _ => format!("[{tl}] {q}"),
                    };
                    (
                        "HTTP/1.1 200 OK",
                        serde_json::json!([[[out, q, null, null, 1]], null, "en"]).to_string(),
                    )
                };

                let resp = format!(
                    "{status_line}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{resp_body}",
                    resp_body.len()
                );
                let _ = sock.write_all(resp.as_bytes()).await;
            }
        });

        let db = DbHandle::open_in_memory().unwrap();
        let http = HttpClient::new(Arc::new(AtomicBool::new(false))).unwrap();
        let endpoint = format!("http://{addr}/translate_a/single");
        let client = GoogleTranslateFreeClient::new(Some(&endpoint));

        // 1. Auto Chinese -> English + gentle `⟪ M0 ⟫` placeholder restoration
        let zh_block = vec![TranslateBlockInput {
            block_id: "b_zh".into(),
            page_idx: 0,
            text: "你好世界 $E=mc^2$".into(),
        }];
        let r_zh = translate_blocks_with_google_free_cached(
            &db,
            &client,
            &http,
            Some("bk_1"),
            "auto",
            "auto",
            "",
            true,
            zh_block.clone(),
            CancellationToken::new(),
        )
        .await
        .unwrap();
        assert_eq!(r_zh[0].translated_text, "Hello world $E=mc^2$");
        assert!(!r_zh[0].from_cache);
        assert!(!r_zh[0].shield_fallback);
        assert_eq!(r_zh[0].detected_source_lang.as_deref(), Some("zh-CN"));
        assert_eq!(r_zh[0].resolved_target_lang.as_deref(), Some("en"));

        // 2. Second request hits SQLite cache AND restores detected/resolved languages
        let hits_before_cache = hits.load(Ordering::SeqCst);
        let r_zh_cached = translate_blocks_with_google_free_cached(
            &db,
            &client,
            &http,
            Some("bk_1"),
            "auto",
            "auto",
            "",
            true,
            zh_block.clone(),
            CancellationToken::new(),
        )
        .await
        .unwrap();
        assert!(r_zh_cached[0].from_cache);
        assert_eq!(r_zh_cached[0].translated_text, "Hello world $E=mc^2$");
        assert_eq!(
            r_zh_cached[0].detected_source_lang.as_deref(),
            Some("zh-CN")
        );
        assert_eq!(r_zh_cached[0].resolved_target_lang.as_deref(), Some("en"));
        assert_eq!(hits.load(Ordering::SeqCst), hits_before_cache);

        // 3. Explicit target language (`ja`, `fr`) isolates cache key and outputs target lang
        let r_ja = translate_blocks_with_google_free_cached(
            &db,
            &client,
            &http,
            Some("bk_1"),
            "auto",
            "ja",
            "",
            true,
            zh_block,
            CancellationToken::new(),
        )
        .await
        .unwrap();
        assert!(!r_ja[0].from_cache);
        assert!(!r_ja[0].shield_fallback);
        assert_eq!(r_ja[0].translated_text, "こんにちは世界 $E=mc^2$");
        assert_eq!(r_ja[0].detected_source_lang.as_deref(), Some("zh-CN"));
        assert_eq!(r_ja[0].resolved_target_lang.as_deref(), Some("ja"));

        // 4. Auto English -> Simplified Chinese
        let r_en = translate_blocks_with_google_free_cached(
            &db,
            &client,
            &http,
            Some("bk_1"),
            "auto",
            "auto",
            "",
            true,
            vec![TranslateBlockInput {
                block_id: "b_en".into(),
                page_idx: 0,
                text: "Hello world".into(),
            }],
            CancellationToken::new(),
        )
        .await
        .unwrap();
        assert_eq!(r_en[0].translated_text, "你好世界");
        assert_eq!(r_en[0].detected_source_lang.as_deref(), Some("en"));
        assert_eq!(r_en[0].resolved_target_lang.as_deref(), Some("zh-CN"));

        // 5. Mixed-text boundary correction when Google detects zh-CN despite Latin majority
        let hits_before_mix = hits.load(Ordering::SeqCst);
        let mixed = client
            .translate_text(
                &http,
                "Mostly latin tokens __MIXED_IS_ZH__",
                "auto",
                "auto",
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(mixed.detected_source_lang, "zh-CN");
        assert_eq!(mixed.resolved_target_lang, "en");
        assert_eq!(mixed.translated_text, "Mixed text translated to English.");
        assert_eq!(hits.load(Ordering::SeqCst), hits_before_mix + 2);

        // 6. 429 and HTML error responses produce clear errors
        let err429 = client
            .translate_text(&http, "__429__", "auto", "en", CancellationToken::new())
            .await
            .unwrap_err();
        assert!(err429.to_string().contains("429"));
        let err_html = client
            .translate_text(&http, "__HTML__", "auto", "en", CancellationToken::new())
            .await
            .unwrap_err();
        assert!(err_html.to_string().contains("非 JSON"));

        // 7. Strict offline lock blocks default public Google Translate endpoint
        let locked_http = HttpClient::new(Arc::new(AtomicBool::new(true))).unwrap();
        let public_client = GoogleTranslateFreeClient::new(None);
        let locked_err = public_client
            .translate_text(
                &locked_http,
                "Hello world",
                "auto",
                "auto",
                CancellationToken::new(),
            )
            .await
            .unwrap_err();
        assert!(matches!(
            locked_err,
            TranslateError::Http(HttpError::BlockedByOfflineLock { ref host })
                if host == "translate.googleapis.com"
        ));
    }

    #[tokio::test]
    async fn llm_translate_blocks_cached_resolves_auto_before_prompt_and_restores_langs_from_cache()
    {
        use crate::providers::llm::{ChatResponse, StreamEvent};
        use async_trait::async_trait;
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::sync::{Arc, Mutex};

        struct CapturePromptGateway {
            prompts: Arc<Mutex<Vec<String>>>,
        }

        #[async_trait]
        impl LlmGateway for CapturePromptGateway {
            fn provider_id(&self) -> &str {
                "mock"
            }

            async fn complete(
                &self,
                req: ChatRequest,
                _http: &HttpClient,
                _cancel: CancellationToken,
            ) -> Result<ChatResponse, LlmError> {
                let prompt = req.messages[0].joined_text();
                self.prompts.lock().unwrap().push(prompt);
                Ok(ChatResponse {
                    content: "Translated output".to_string(),
                    reasoning_content: None,
                    model: "mock-llm".to_string(),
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
                Ok(vec!["mock-llm".to_string()])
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
        let prompts = Arc::new(Mutex::new(Vec::new()));
        let gw = CapturePromptGateway {
            prompts: Arc::clone(&prompts),
        };
        let input = vec![TranslateBlockInput {
            block_id: "b_auto".into(),
            page_idx: 0,
            text: "深度神经网络在学术文献解析中的应用。".into(),
        }];

        let r1 = translate_blocks_cached(
            &db,
            &gw,
            &http,
            None,
            "mock-llm",
            "auto",
            "auto",
            "",
            true,
            input.clone(),
            CancellationToken::new(),
        )
        .await
        .unwrap();
        assert_eq!(r1[0].detected_source_lang.as_deref(), Some("zh-CN"));
        assert_eq!(r1[0].resolved_target_lang.as_deref(), Some("en"));
        let sent_prompt = prompts.lock().unwrap()[0].clone();
        assert!(
            !sent_prompt.contains("auto"),
            "prompt leaked auto: {sent_prompt}"
        );
        assert!(
            sent_prompt.contains("英文"),
            "prompt missing target lang: {sent_prompt}"
        );

        // Second call hits cache and preserves resolved language direction.
        let r2 = translate_blocks_cached(
            &db,
            &gw,
            &http,
            None,
            "mock-llm",
            "auto",
            "auto",
            "",
            true,
            input,
            CancellationToken::new(),
        )
        .await
        .unwrap();
        assert!(r2[0].from_cache);
        assert_eq!(r2[0].detected_source_lang.as_deref(), Some("zh-CN"));
        assert_eq!(r2[0].resolved_target_lang.as_deref(), Some("en"));
        assert_eq!(prompts.lock().unwrap().len(), 1);
        let _ = Ordering::SeqCst;
    }
}

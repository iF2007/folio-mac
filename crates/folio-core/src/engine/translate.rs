use std::collections::HashMap;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use thiserror::Error;
use tokio_util::sync::CancellationToken;
use url::Url;

use crate::core::db::{unix_now_ms, DbError, DbHandle, TranslationCacheRecord};
use crate::core::http::{redact_reqwest_error, HttpClient, HttpError};
use crate::providers::llm::{ChatMessage, ChatRequest, ChatRole, LlmError, LlmGateway};

pub const GOOGLE_TRANSLATE_FREE_BASE_URL: &str =
    "https://translate.googleapis.com/translate_a/single";
pub const GOOGLE_TRANSLATE_FREE_MODEL_ID: &str = "google-translate-free";
pub const GOOGLE_TRANSLATE_MAX_ENCODED_QUERY_BYTES: usize = 1_400;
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

pub fn detect_language_hint(text: &str) -> &'static str {
    let (mut cjk, mut kana, mut hangul, mut cyr) = (0usize, 0usize, 0usize, 0usize);
    for cp in text.chars().map(|c| c as u32) {
        if matches!(cp, 0x3040..=0x309F | 0x30A0..=0x30FF | 0x31F0..=0x31FF) {
            kana += 1;
        } else if matches!(cp, 0xAC00..=0xD7AF | 0x1100..=0x11FF | 0x3130..=0x318F) {
            hangul += 1;
        } else if matches!(cp, 0x4E00..=0x9FFF | 0x3400..=0x4DBF | 0xF900..=0xFAFF) {
            cjk += 1;
        } else if (0x0400..=0x04FF).contains(&cp) {
            cyr += 1;
        }
    }
    if kana > 0 {
        "ja"
    } else if hangul > 0 {
        "ko"
    } else if cjk > 0 {
        "zh"
    } else if cyr > 0 {
        "ru"
    } else {
        "en"
    }
}

fn is_auto(s: &str) -> bool {
    let t = s.trim();
    t.is_empty() || t.eq_ignore_ascii_case("auto")
}
fn is_zh_lang_code(code: &str) -> bool {
    let l = code.trim().to_ascii_lowercase();
    l == "zh" || l.starts_with("zh-") || l.starts_with("zh_")
}
fn normalize_explicit_target_lang(raw: &str) -> String {
    let t = raw.trim();
    if t.eq_ignore_ascii_case("zh") || t.eq_ignore_ascii_case("zh-cn") {
        "zh-CN".into()
    } else if t.eq_ignore_ascii_case("zh-tw") || t.eq_ignore_ascii_case("zh-hk") {
        "zh-TW".into()
    } else {
        t.into()
    }
}

pub fn resolve_target_lang(
    source_text: &str,
    detected_source: Option<&str>,
    requested_target: &str,
) -> String {
    if is_auto(requested_target) {
        let src = detected_source
            .map(str::trim)
            .filter(|s| !is_auto(s))
            .unwrap_or_else(|| detect_language_hint(source_text));
        if is_zh_lang_code(src) {
            "en".into()
        } else {
            "zh-CN".into()
        }
    } else {
        normalize_explicit_target_lang(requested_target)
    }
}

fn shield_latex_with(input: &str, open: &str, close: &str) -> (String, Vec<String>) {
    let (mut out, mut slots, mut i) = (String::with_capacity(input.len()), Vec::new(), 0);
    'outer: while i < input.len() {
        let rest = &input[i..];
        if rest.starts_with("\\$") {
            out.push_str("\\$");
            i += 2;
            continue;
        }
        for (sd, ed) in [("$$", "$$"), ("\\[", "\\]"), ("\\(", "\\)")] {
            if let Some(end_rel) = rest.strip_prefix(sd).and_then(|a| a.find(ed)) {
                let end = i + sd.len() + end_rel + ed.len();
                out.push_str(&format!("{open}{}{close}", slots.len()));
                slots.push(input[i..end].into());
                i = end;
                continue 'outer;
            }
        }
        if rest.starts_with('$') {
            if let Some(end) = find_closing_single_dollar(input, i + 1) {
                let span = &input[i..=end];
                if span.len() > 2
                    && !span.contains('\n')
                    && !looks_like_currency_span(input, i, end)
                {
                    out.push_str(&format!("{open}{}{close}", slots.len()));
                    slots.push(span.into());
                    i = end + 1;
                    continue;
                }
            }
        }
        let ch = rest.chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    (out, slots)
}

pub fn shield_latex(input: &str) -> (String, Vec<String>) {
    shield_latex_with(input, "⟪M", "⟫")
}
pub fn shield_latex_google(input: &str) -> (String, Vec<String>) {
    shield_latex_with(input, "[[FM", "]]")
}

fn is_open_bracket(ch: char) -> bool {
    matches!(ch, '[' | '【' | '［')
}
fn is_close_bracket(ch: char) -> bool {
    matches!(ch, ']' | '】' | '］')
}

fn match_google_placeholder_at(text: &str, start: usize) -> Option<(usize, usize)> {
    let mut chars = text[start..].char_indices().peekable();
    let skip_ws = |it: &mut std::iter::Peekable<std::str::CharIndices<'_>>| {
        while it.peek().is_some_and(|(_, c)| c.is_whitespace()) {
            it.next();
        }
    };
    let take = |it: &mut std::iter::Peekable<std::str::CharIndices<'_>>, p: fn(char) -> bool| {
        skip_ws(it);
        let (o, c) = it.next()?;
        p(c).then_some((o, c))
    };
    if !is_open_bracket(chars.next()?.1) {
        return None;
    }
    take(&mut chars, is_open_bracket)?;
    take(&mut chars, |c| matches!(c, 'F' | 'f'))?;
    take(&mut chars, |c| matches!(c, 'M' | 'm'))?;
    skip_ws(&mut chars);
    let mut digits = String::new();
    while let Some(&(_, cd)) = chars.peek() {
        if cd.is_ascii_digit() {
            digits.push(cd);
        } else if ('０'..='９').contains(&cd) {
            digits.push((b'0' + (cd as u32 - '０' as u32) as u8) as char);
        } else {
            break;
        }
        chars.next();
    }
    let idx = digits.parse::<usize>().ok()?;
    take(&mut chars, is_close_bracket)?;
    let (r2_off, r2) = take(&mut chars, is_close_bracket)?;
    Some((start + r2_off + r2.len_utf8(), idx))
}

fn restore_placeholders(
    translated: &str,
    slots: &[String],
    spans: Vec<(usize, usize, usize)>,
    fmt_tok: impl Fn(usize) -> String,
) -> Result<String, ShieldError> {
    let mut counts: HashMap<usize, usize> = HashMap::new();
    for &(_, _, idx) in &spans {
        *counts.entry(idx).or_insert(0) += 1;
    }
    let actual: usize = counts.values().sum();
    if actual != slots.len() {
        return Err(ShieldError::CountMismatch {
            expected: slots.len(),
            actual,
        });
    }
    for idx in 0..slots.len() {
        match counts.get(&idx).copied().unwrap_or(0) {
            0 => {
                return Err(ShieldError::MissingPlaceholder {
                    token: fmt_tok(idx),
                })
            }
            1 => {}
            _ => {
                return Err(ShieldError::DuplicatePlaceholder {
                    token: fmt_tok(idx),
                })
            }
        }
    }
    let (mut out, mut last) = (String::with_capacity(translated.len()), 0);
    for (s, e, idx) in spans {
        out.push_str(&translated[last..s]);
        out.push_str(&slots[idx]);
        last = e;
    }
    out.push_str(&translated[last..]);
    Ok(out)
}

pub fn restore_latex_google(translated: &str, slots: &[String]) -> Result<String, ShieldError> {
    if slots.is_empty() {
        return Ok(translated.into());
    }
    let (mut spans, mut off) = (Vec::with_capacity(slots.len()), 0);
    while off < translated.len() {
        let ch = translated[off..].chars().next().unwrap();
        if is_open_bracket(ch) {
            if let Some((end, idx)) = match_google_placeholder_at(translated, off) {
                spans.push((off, end, idx));
                off = end;
                continue;
            }
        }
        off += ch.len_utf8();
    }
    restore_placeholders(translated, slots, spans, |i| format!("[[FM{i}]]"))
}

pub fn restore_latex(translated: &str, slots: &[String]) -> Result<String, ShieldError> {
    if slots.is_empty() {
        return Ok(translated.into());
    }
    let (mut spans, mut off, open_len, close_len) = (
        Vec::with_capacity(slots.len()),
        0,
        "⟪M".len(),
        '⟫'.len_utf8(),
    );
    while let Some(rel) = translated[off..].find("⟪M") {
        let start = off + rel;
        let after = start + open_len;
        let Some(re) = translated[after..].find('⟫') else {
            break;
        };
        let end = after + re + close_len;
        if let Ok(idx) = translated[after..after + re].parse::<usize>() {
            spans.push((start, end, idx));
        }
        off = end;
    }
    restore_placeholders(translated, slots, spans, |i| format!("⟪M{i}⟫"))
}

fn looks_like_currency_span(input: &str, start: usize, end: usize) -> bool {
    if input
        .as_bytes()
        .get(end + 1)
        .is_some_and(|b| b.is_ascii_digit())
    {
        return true;
    }
    let inner = &input[start + 1..end];
    let has_math = inner.chars().any(|c| {
        matches!(
            c,
            '\\' | '=' | '+' | '*' | '^' | '_' | '{' | '}' | '(' | ')'
        )
    });
    inner.chars().next().is_some_and(|c| c.is_ascii_digit())
        && !has_math
        && (inner
            .chars()
            .last()
            .is_some_and(|c| matches!(c, '-' | '–' | '—' | '~' | '/'))
            || inner.chars().all(|c| {
                c.is_ascii_digit() || matches!(c, '.' | ',' | '-' | '–' | '—' | '~' | '/' | ' ')
            }))
}

fn find_closing_single_dollar(input: &str, start: usize) -> Option<usize> {
    let b = input.as_bytes();
    if start >= b.len() || b[start].is_ascii_whitespace() {
        return None;
    }
    let mut j = start;
    while j < b.len() {
        if b[j] == b'\\' {
            j += 2;
            continue;
        }
        if b[j] == b'$' {
            return (j > start && !b[j - 1].is_ascii_whitespace()).then_some(j);
        }
        if b[j] == b'\n' {
            return None;
        }
        j += 1;
    }
    None
}

pub fn translation_cache_key(
    source_text: &str,
    model_id: &str,
    source_lang: &str,
    target_lang: &str,
    glossary_hash: &str,
) -> String {
    hash_translation_parts(&[
        source_text,
        model_id,
        source_lang,
        target_lang,
        glossary_hash,
    ])
}

fn hash_translation_parts(parts: &[&str]) -> String {
    let mut h = Sha256::new();
    for (i, part) in parts.iter().enumerate() {
        if i > 0 {
            h.update(b"\0");
        }
        h.update(part.as_bytes());
    }
    hex::encode(h.finalize())
}

pub fn encoded_query_value_len(text: &str) -> usize {
    text.bytes()
        .map(|b| {
            if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~' | b' ') {
                1
            } else {
                3
            }
        })
        .sum()
}

fn adjust_split_for_google_placeholder(rest: &str, split_at: usize) -> usize {
    if split_at == 0 || split_at >= rest.len() {
        return split_at;
    }
    let prefix = &rest[..split_at];
    let back_to = |open_pos: usize| {
        let after = &rest[open_pos + 4..];
        let digits = after.bytes().take_while(|b| b.is_ascii_digit()).count();
        (open_pos > 0
            && digits > 0
            && after[digits..].starts_with("]]")
            && open_pos + 4 + digits + 2 > split_at)
            .then_some(open_pos)
    };
    if let Some(op) = prefix
        .rfind("[[FM")
        .filter(|&op| !prefix[op + 4..].contains("]]"))
    {
        if let Some(p) = back_to(op) {
            return p;
        }
    }
    for lead in ["[[F", "[[", "["] {
        if let Some(op) = prefix
            .strip_suffix(lead)
            .map(str::len)
            .filter(|&op| rest[op..].starts_with("[[FM"))
        {
            if let Some(p) = back_to(op) {
                return p;
            }
        }
    }
    split_at
}

pub fn chunk_text_for_google_query(text: &str, max_encoded_bytes: usize) -> Vec<String> {
    if text.is_empty() {
        return Vec::new();
    }
    let limit = max_encoded_bytes.max(12);
    let (mut chunks, mut rest) = (Vec::new(), text);
    while !rest.is_empty() {
        if encoded_query_value_len(rest) <= limit {
            chunks.push(rest.into());
            break;
        }
        let (mut acc, mut max_end) = (0usize, 0usize);
        for (idx, ch) in rest.char_indices() {
            let l = encoded_query_value_len(ch.encode_utf8(&mut [0u8; 4]));
            if acc + l > limit {
                break;
            }
            acc += l;
            max_end = idx + ch.len_utf8();
        }
        if max_end == 0 {
            max_end = rest.chars().next().unwrap().len_utf8();
        }
        let (window, min_pref) = (&rest[..max_end], max_end / 3);
        let raw = ["\n", "。", ". ", "; ", " "]
            .iter()
            .find_map(|s| {
                window
                    .rfind(s)
                    .map(|p| p + s.len())
                    .filter(|&p| p >= min_pref)
            })
            .unwrap_or(max_end);
        let split_at = adjust_split_for_google_placeholder(rest, raw);
        chunks.push(rest[..split_at].into());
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
    let bad = || {
        TranslateError::GoogleFree(
            "Google 翻译返回非预期内容（可能触发风控或需要代理），请检查网络与代理设置。".into(),
        )
    };
    let val: serde_json::Value = serde_json::from_str(raw).map_err(|_| bad())?;
    let root = val.as_array().ok_or_else(bad)?;
    let segments = root.first().and_then(|v| v.as_array()).ok_or_else(|| {
        TranslateError::GoogleFree("Google 翻译响应缺少译文分段，请稍后重试。".into())
    })?;
    let out: String = segments
        .iter()
        .filter_map(|s| s.as_array()?.first()?.as_str())
        .collect();
    if out.is_empty() {
        return Err(TranslateError::GoogleFree(
            "Google 翻译返回空译文，请稍后重试。".into(),
        ));
    }
    let detected = root
        .get(2)
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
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
    let resp = tokio::select! { _ = cancel.cancelled() => return Err(TranslateError::Canceled), res = req.send() => res? };
    let status = resp.status();
    let body = resp.text().await.map_err(|e| {
        TranslateError::GoogleFree(format!(
            "读取 Google 翻译响应失败: {}",
            redact_reqwest_error(e)
        ))
    })?;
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
    let (d, t) = (
        detected.trim().to_ascii_lowercase(),
        target.trim().to_ascii_lowercase(),
    );
    let dr = d.split(['-', '_']).next().unwrap_or("");
    d == t || (!dr.is_empty() && dr == t.split(['-', '_']).next().unwrap_or(""))
}

fn google_free_base_url(base_url: &str) -> &str {
    let base = base_url.trim();
    if base.is_empty() {
        GOOGLE_TRANSLATE_FREE_BASE_URL
    } else {
        base
    }
}

pub async fn translate_via_google_free(
    http: &HttpClient,
    base_url: &str,
    source_text: &str,
    source_lang: &str,
    requested_target: &str,
    cancel: CancellationToken,
) -> Result<GoogleFreeTranslation, TranslateError> {
    let base = google_free_base_url(base_url);
    let sl = if is_auto(source_lang) {
        "auto"
    } else {
        source_lang.trim()
    };
    let mut tl = resolve_target_lang(source_text, None, requested_target);
    let chunks = chunk_text_for_google_query(source_text, GOOGLE_TRANSLATE_MAX_ENCODED_QUERY_BYTES);
    if chunks.is_empty() {
        return Ok(GoogleFreeTranslation {
            translated_text: String::new(),
            detected_source_lang: None,
            resolved_target_lang: tl,
        });
    }
    let (mut first_out, detected) =
        call_google_free_chunk(http, base, sl, &tl, &chunks[0], &cancel).await?;
    if is_auto(requested_target) {
        if let Some(det) = detected.as_deref().filter(|d| same_lang_family(d, &tl)) {
            let corrected = resolve_target_lang(source_text, Some(det), "auto");
            if corrected != tl {
                tl = corrected;
                (first_out, _) =
                    call_google_free_chunk(http, base, sl, &tl, &chunks[0], &cancel).await?;
            }
        }
    }
    let mut parts = Vec::with_capacity(chunks.len());
    parts.push(first_out);
    for chunk in &chunks[1..] {
        parts.push(
            call_google_free_chunk(http, base, sl, &tl, chunk, &cancel)
                .await?
                .0,
        );
    }
    Ok(GoogleFreeTranslation {
        translated_text: parts.concat(),
        detected_source_lang: detected,
        resolved_target_lang: tl,
    })
}

pub enum TranslationBackend<'a> {
    GoogleFree {
        base_url: &'a str,
    },
    Llm {
        gateway: &'a dyn LlmGateway,
        model_id: &'a str,
    },
}

fn block_res(
    blk: TranslateBlockInput,
    translated_text: String,
    from_cache: bool,
    shield_fallback: bool,
    detected_source_lang: Option<String>,
    resolved_target_lang: Option<String>,
) -> TranslateBlockResult {
    TranslateBlockResult {
        block_id: blk.block_id,
        source_text: blk.text,
        translated_text,
        from_cache,
        shield_fallback,
        detected_source_lang,
        resolved_target_lang,
    }
}

/// Translate blocks and cache successful results. A forced refresh skips cache reads.
#[allow(clippy::too_many_arguments)]
pub async fn translate_blocks_cached_with(
    db: &DbHandle,
    backend: TranslationBackend<'_>,
    http: &HttpClient,
    book_id: Option<&str>,
    source_lang: &str,
    target_lang: &str,
    glossary_hash: &str,
    latex_shield: bool,
    blocks: Vec<TranslateBlockInput>,
    cancel: CancellationToken,
    force: bool,
) -> Result<Vec<TranslateBlockResult>, TranslateError> {
    let (model_id, provider_id, endpoint) = match &backend {
        TranslationBackend::GoogleFree { base_url } => (
            GOOGLE_TRANSLATE_FREE_MODEL_ID,
            "google_translate",
            Url::parse(google_free_base_url(base_url)).ok(),
        ),
        TranslationBackend::Llm { gateway, model_id } => (
            *model_id,
            gateway.provider_id(),
            gateway.completion_endpoint(),
        ),
    };
    let endpoint = endpoint.as_ref().map_or("", Url::as_str);
    let shield_mode = if latex_shield { "latex" } else { "plain" };
    let is_g = matches!(backend, TranslationBackend::GoogleFree { .. });
    let src_is_auto = is_auto(source_lang);
    let source_lang = if is_g {
        if src_is_auto {
            "auto"
        } else {
            source_lang.trim()
        }
    } else {
        source_lang
    };
    let norm_target = is_g.then(|| {
        if is_auto(target_lang) {
            "auto".into()
        } else {
            normalize_explicit_target_lang(target_lang)
        }
    });
    let mut results = Vec::with_capacity(blocks.len());
    for blk in blocks {
        if cancel.is_cancelled() {
            return Err(TranslateError::Canceled);
        }
        let trimmed = blk.text.trim();
        if trimmed.is_empty() {
            results.push(block_res(blk, String::new(), true, false, None, None));
            continue;
        }
        let (k_tl, llm_det) = if let Some(target) = &norm_target {
            (target.clone(), None)
        } else {
            let det = src_is_auto.then(|| detect_language_hint(trimmed).to_string());
            (
                resolve_target_lang(trimmed, det.as_deref(), target_lang),
                det,
            )
        };
        let cache_key = hash_translation_parts(&[
            "translation-v2",
            provider_id,
            endpoint,
            model_id,
            shield_mode,
            trimmed,
            source_lang,
            &k_tl,
            glossary_hash,
        ]);
        let hit = if force {
            None
        } else {
            db.get_translation(cache_key.clone()).await?
        };
        if let Some(hit) = hit.filter(|h| !h.shield_fallback) {
            let (det, res_tl) = if is_g {
                (
                    (!hit.source_lang.is_empty() && hit.source_lang != "auto")
                        .then_some(hit.source_lang),
                    (!hit.target_lang.is_empty()).then_some(hit.target_lang),
                )
            } else {
                (llm_det, Some(k_tl))
            };
            results.push(block_res(
                blk,
                hit.translated_text,
                true,
                false,
                det,
                res_tl,
            ));
            continue;
        }
        let (payload, slots) = if !latex_shield {
            (trimmed.into(), vec![])
        } else if is_g {
            shield_latex_google(trimmed)
        } else {
            shield_latex(trimmed)
        };
        let (raw, store_src, det_out, res_tl) = match &backend {
            TranslationBackend::GoogleFree { base_url } => {
                let tr = translate_via_google_free(
                    http,
                    base_url,
                    &payload,
                    source_lang,
                    &k_tl,
                    cancel.clone(),
                )
                .await?;
                let src = tr
                    .detected_source_lang
                    .clone()
                    .unwrap_or_else(|| source_lang.into());
                (
                    tr.translated_text,
                    src,
                    tr.detected_source_lang,
                    tr.resolved_target_lang,
                )
            }
            TranslationBackend::Llm { gateway, .. } => {
                let prompt = if src_is_auto {
                    format!("自动识别以下学术段落的原始语言并翻译为 {k_tl}。保留所有 ⟪M0⟫、⟪M1⟫ 等占位符原样不改，仅输出译文：\n\n{payload}")
                } else {
                    format!("将以下学术段落从 {source_lang} 翻译为 {k_tl}。保留所有 ⟪M0⟫、⟪M1⟫ 等占位符原样不改，仅输出译文：\n\n{payload}")
                };
                let resp = gateway
                    .complete(
                        ChatRequest::simple(
                            model_id,
                            vec![ChatMessage::text(ChatRole::User, prompt)],
                        ),
                        http,
                        cancel.clone(),
                    )
                    .await?;
                (resp.content, source_lang.into(), llm_det, k_tl)
            }
        };
        let (final_text, fb) = if !latex_shield {
            (raw.trim().into(), false)
        } else {
            let r = if is_g {
                restore_latex_google(raw.trim(), &slots)
            } else {
                restore_latex(raw.trim(), &slots)
            };
            r.map_or_else(|_| (trimmed.into(), true), |ok| (ok, false))
        };
        if !fb && (!is_g || !final_text.trim().is_empty()) {
            db.put_translation(TranslationCacheRecord {
                cache_key,
                book_id: book_id.map(str::to_string),
                page_idx: Some(blk.page_idx),
                block_id: Some(blk.block_id.clone()),
                model_id: model_id.into(),
                source_lang: store_src,
                target_lang: res_tl.clone(),
                glossary_hash: glossary_hash.into(),
                source_text: trimmed.into(),
                translated_text: final_text.clone(),
                shield_fallback: false,
                updated_at: unix_now_ms(),
            })
            .await?;
        }
        results.push(block_res(blk, final_text, false, fb, det_out, Some(res_tl)));
    }
    Ok(results)
}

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
    translate_blocks_cached_with(
        db,
        TranslationBackend::GoogleFree { base_url },
        http,
        book_id,
        source_lang,
        target_lang,
        glossary_hash,
        latex_shield,
        blocks,
        cancel,
        false,
    )
    .await
}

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
    translate_blocks_cached_with(
        db,
        TranslationBackend::Llm { gateway, model_id },
        http,
        book_id,
        source_lang,
        target_lang,
        glossary_hash,
        latex_shield,
        blocks,
        cancel,
        false,
    )
    .await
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
        let run = || {
            translate_blocks_cached(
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
        };
        let res = run().await.unwrap();

        assert_eq!(gw.calls.load(Ordering::SeqCst), 1);
        assert!(!res[0].from_cache);
        assert!(!res[0].shield_fallback);
        assert_eq!(res[0].translated_text, "修复后的译文 $x+y=z$");

        let cached = run().await.unwrap();
        assert!(cached[0].from_cache);
        assert_eq!(cached[0].translated_text, "修复后的译文 $x+y=z$");
        assert_eq!(gw.calls.load(Ordering::SeqCst), 1);
        assert!(
            db.get_translation(key)
                .await
                .unwrap()
                .unwrap()
                .shield_fallback
        );
    }
}

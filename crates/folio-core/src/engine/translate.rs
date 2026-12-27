use std::collections::HashMap;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use thiserror::Error;
use tokio_util::sync::CancellationToken;

use crate::core::db::{unix_now_ms, DbError, DbHandle, TranslationCacheRecord};
use crate::core::http::HttpClient;
use crate::providers::llm::{ChatMessage, ChatRequest, ChatRole, LlmError, LlmGateway};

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
    for blk in blocks {
        let trimmed = blk.text.trim();
        if trimmed.is_empty() {
            results.push(TranslateBlockResult {
                block_id: blk.block_id,
                source_text: blk.text,
                translated_text: String::new(),
                from_cache: true,
                shield_fallback: false,
            });
            continue;
        }
        let cache_key =
            translation_cache_key(trimmed, model_id, source_lang, target_lang, glossary_hash);
        if let Some(hit) = db.get_translation(cache_key.clone()).await? {
            if !hit.shield_fallback {
                results.push(TranslateBlockResult {
                    block_id: blk.block_id,
                    source_text: blk.text,
                    translated_text: hit.translated_text,
                    from_cache: true,
                    shield_fallback: false,
                });
                continue;
            }
        }

        let (payload_text, slots) = if latex_shield {
            shield_latex(trimmed)
        } else {
            (trimmed.to_string(), Vec::new())
        };
        let prompt = format!(
            "将以下学术段落从 {source_lang} 翻译为 {target_lang}。保留所有 ⟪M0⟫、⟪M1⟫ 等占位符原样不改，仅输出译文：\n\n{payload_text}"
        );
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
                target_lang: target_lang.to_string(),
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
}

use std::collections::{BTreeMap, HashMap, HashSet};
use std::time::Duration;

use async_trait::async_trait;
use futures_util::StreamExt;
use reqwest::header::{HeaderMap, HeaderName, HeaderValue, AUTHORIZATION, CONTENT_TYPE};
use serde::{Deserialize, Serialize};
use thiserror::Error;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use url::Url;

use crate::core::http::{HttpClient, HttpError};
use crate::core::types::{
    BlockType, CustomGatewayProtocol, DocumentBlock, NormalizedRect, ParseMode, ParseTier,
    ParsedDocument, ParsedPage, ProviderOverride, ProviderProfile, ProviderProtocol,
};
use crate::providers::ocr::{DocumentParser, OcrError, OcrRequest};

#[derive(Debug, Error)]
pub enum LlmError {
    #[error("HTTP 请求失败: {0}")]
    Http(#[from] HttpError),
    #[error("网络请求失败: {0}")]
    Reqwest(String),
    #[error("接口地址无效: {0}")]
    InvalidUrl(String),
    #[error("模型返回空内容或错误载荷: {0}")]
    EmptyContent(String),
    #[error("响应解析失败: {0}")]
    Parse(String),
    #[error("不支持的思考参数: {0}")]
    UnsupportedThinkingConfig(String),
    #[error("请求已取消")]
    Canceled,
    #[error("服务端错误 ({status}): {body}")]
    ApiStatus { status: u16, body: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChatRole {
    System,
    User,
    Assistant,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ContentPart {
    Text { text: String },
    ImageBase64 { media_type: String, data: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChatMessage {
    pub role: ChatRole,
    pub content: Vec<ContentPart>,
}

impl ChatMessage {
    pub fn text(role: ChatRole, text: impl Into<String>) -> Self {
        Self {
            role,
            content: vec![ContentPart::Text { text: text.into() }],
        }
    }

    pub fn user_with_image(
        text: impl Into<String>,
        media_type: impl Into<String>,
        data: impl Into<String>,
    ) -> Self {
        Self {
            role: ChatRole::User,
            content: vec![
                ContentPart::Text { text: text.into() },
                ContentPart::ImageBase64 {
                    media_type: media_type.into(),
                    data: data.into(),
                },
            ],
        }
    }

    pub fn joined_text(&self) -> String {
        let mut out = String::new();
        for p in &self.content {
            if let ContentPart::Text { text } = p {
                if !out.is_empty() {
                    out.push('\n');
                }
                out.push_str(text);
            }
        }
        out
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThinkingMode {
    Default,
    Enabled,
    Disabled,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatRequest {
    pub model: String,
    pub messages: Vec<ChatMessage>,
    pub temperature: Option<f32>,
    pub max_tokens: Option<u32>,
    pub thinking: ThinkingMode,
    pub clear_thinking: Option<bool>,
    pub provider_pin: Option<String>,
    pub stream: bool,
}

impl ChatRequest {
    pub fn simple(model: impl Into<String>, messages: Vec<ChatMessage>) -> Self {
        Self {
            model: model.into(),
            messages,
            temperature: Some(0.2),
            max_tokens: None,
            thinking: ThinkingMode::Default,
            clear_thinking: None,
            provider_pin: None,
            stream: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChatResponse {
    pub content: String,
    pub reasoning_content: Option<String>,
    pub model: String,
    pub prompt_tokens: Option<u32>,
    pub completion_tokens: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum StreamEvent {
    Delta { text: String },
    ReasoningDelta { text: String },
    Done { finish_reason: Option<String> },
    Error { message: String },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RerankItem {
    pub index: usize,
    pub score: f32,
}

#[async_trait]
pub trait LlmGateway: Send + Sync {
    fn provider_id(&self) -> &str;
    async fn complete(
        &self,
        req: ChatRequest,
        http: &HttpClient,
        cancel: CancellationToken,
    ) -> Result<ChatResponse, LlmError>;
    async fn stream_chat(
        &self,
        req: ChatRequest,
        http: &HttpClient,
        tx: mpsc::Sender<StreamEvent>,
        cancel: CancellationToken,
    ) -> Result<ChatResponse, LlmError>;
    async fn list_models(&self, http: &HttpClient) -> Result<Vec<String>, LlmError>;
    async fn embed(
        &self,
        model: &str,
        inputs: &[String],
        http: &HttpClient,
    ) -> Result<Vec<Vec<f32>>, LlmError>;
    async fn rerank(
        &self,
        model: &str,
        query: &str,
        documents: &[String],
        top_n: usize,
        http: &HttpClient,
    ) -> Result<Vec<RerankItem>, LlmError>;
}

/// Detect GLM-5.3+ models that reject `thinking: { type: "disabled" }`.
pub fn is_glm_rejecting_thinking_disabled(provider: &ProviderProfile, model: &str) -> bool {
    if !provider.rejects_thinking_disabled {
        return false;
    }
    let lower = model.to_ascii_lowercase();
    let Some(idx) = lower.find("glm-") else {
        return false;
    };
    let rest = &lower[idx + 4..];
    let major_end = rest
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(rest.len());
    let Ok(major) = rest[..major_end].parse::<u32>() else {
        return false;
    };
    if major > 5 {
        return true;
    }
    if major < 5 {
        return false;
    }
    let after_major = &rest[major_end..];
    if let Some(minor_rest) = after_major.strip_prefix('.') {
        let minor_end = minor_rest
            .find(|c: char| !c.is_ascii_digit())
            .unwrap_or(minor_rest.len());
        if let Ok(minor) = minor_rest[..minor_end].parse::<u32>() {
            return minor >= 3;
        }
    }
    false
}

/// Build an OpenAI-compatible chat payload applying provider-specific quirks:
/// - GLM `clear_thinking` and `rejects_thinking_disabled` guard
/// - OpenRouter `provider.order` pinning
pub fn build_openai_chat_payload(
    provider: &ProviderProfile,
    req: &ChatRequest,
) -> Result<serde_json::Value, LlmError> {
    if req.thinking == ThinkingMode::Disabled
        && is_glm_rejecting_thinking_disabled(provider, &req.model)
    {
        return Err(LlmError::UnsupportedThinkingConfig(format!(
            "模型 {} 不接受 thinking.type=\"disabled\"，请改为 default/enabled 并按需开启 clear_thinking。",
            req.model
        )));
    }

    let messages: Vec<serde_json::Value> = req
        .messages
        .iter()
        .map(|m| {
            let role = match m.role {
                ChatRole::System => "system",
                ChatRole::User => "user",
                ChatRole::Assistant => "assistant",
            };
            let has_image = m
                .content
                .iter()
                .any(|p| matches!(p, ContentPart::ImageBase64 { .. }));
            let content = if has_image {
                let parts: Vec<serde_json::Value> = m
                    .content
                    .iter()
                    .map(|p| match p {
                        ContentPart::Text { text } => serde_json::json!({
                            "type": "text",
                            "text": text
                        }),
                        ContentPart::ImageBase64 { media_type, data } => serde_json::json!({
                            "type": "image_url",
                            "image_url": { "url": format!("data:{media_type};base64,{data}") }
                        }),
                    })
                    .collect();
                serde_json::Value::Array(parts)
            } else {
                serde_json::Value::String(m.joined_text())
            };
            serde_json::json!({ "role": role, "content": content })
        })
        .collect();

    let mut body = serde_json::json!({
        "model": req.model,
        "messages": messages,
        "stream": req.stream,
    });
    if let Some(temp) = req.temperature {
        body["temperature"] = serde_json::json!(temp);
    }
    if let Some(max_tok) = req.max_tokens {
        body["max_tokens"] = serde_json::json!(max_tok);
    }

    if provider.supports_clear_thinking {
        let clear = req.clear_thinking.unwrap_or(true);
        let t_type = match req.thinking {
            ThinkingMode::Enabled => "enabled",
            ThinkingMode::Disabled => "disabled",
            ThinkingMode::Default => "enabled",
        };
        body["thinking"] = serde_json::json!({
            "type": t_type,
            "clear_thinking": clear,
        });
    } else if req.thinking == ThinkingMode::Disabled {
        body["thinking"] = serde_json::json!({ "type": "disabled" });
    } else if req.thinking == ThinkingMode::Enabled {
        body["thinking"] = serde_json::json!({ "type": "enabled" });
    }

    if provider.supports_provider_pin {
        if let Some(pin) = req
            .provider_pin
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let order: Vec<&str> = pin
                .split(',')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .collect();
            if !order.is_empty() {
                body["provider"] = serde_json::json!({
                    "order": order,
                    "allow_fallbacks": false,
                });
            }
        }
    }

    Ok(body)
}

/// Forbidden hop-by-hop or framing HTTP headers that callers must not override.
const FORBIDDEN_CUSTOM_HEADERS: [&str; 4] =
    ["host", "content-length", "transfer-encoding", "connection"];

/// Validate user-configured custom HTTP headers before persisting or sending.
///
/// Rejects empty header names, CRLF/NUL control characters, forbidden framing/hop-by-hop
/// headers (`host`, `content-length`, `transfer-encoding`, `connection`), invalid HTTP
/// header names/values, and case-insensitive duplicate header names.
pub fn validate_custom_headers(headers: &BTreeMap<String, String>) -> Result<(), LlmError> {
    let mut seen_lower: HashSet<String> = HashSet::with_capacity(headers.len());
    for (raw_name, raw_val) in headers {
        let name = raw_name.trim();
        if name.is_empty() {
            return Err(LlmError::Parse("自定义请求头名称不能为空。".into()));
        }
        if name.chars().any(|c| matches!(c, '\r' | '\n' | '\0'))
            || raw_val.chars().any(|c| matches!(c, '\r' | '\n' | '\0'))
        {
            return Err(LlmError::Parse(format!(
                "自定义请求头 `{name}` 包含非法换行或控制字符。"
            )));
        }
        let lower = name.to_ascii_lowercase();
        if FORBIDDEN_CUSTOM_HEADERS.contains(&lower.as_str()) {
            return Err(LlmError::Parse(format!(
                "不允许覆盖受保护的 HTTP 请求头 `{name}`。"
            )));
        }
        if !seen_lower.insert(lower) {
            return Err(LlmError::Parse(format!(
                "自定义请求头 `{name}` 存在大小写重复，请合并为一项。"
            )));
        }
        HeaderName::from_bytes(name.as_bytes())
            .map_err(|_| LlmError::Parse(format!("自定义请求头名称 `{name}` 格式无效。")))?;
        HeaderValue::from_str(raw_val)
            .map_err(|_| LlmError::Parse(format!("自定义请求头 `{name}` 的值包含无效字符。")))?;
    }
    Ok(())
}

/// Recursively merge `extra_body` JSON object into `base` JSON object, always pinning
/// `base["stream"] = Value::Bool(stream)` afterwards so caller streaming mode cannot be flipped.
pub fn merge_extra_body(
    base: &mut serde_json::Value,
    extra: &serde_json::Map<String, serde_json::Value>,
    stream: bool,
) {
    fn merge_objects(
        dst: &mut serde_json::Map<String, serde_json::Value>,
        src: &serde_json::Map<String, serde_json::Value>,
    ) {
        for (k, v) in src {
            match (dst.get_mut(k), v) {
                (
                    Some(serde_json::Value::Object(dst_child)),
                    serde_json::Value::Object(src_child),
                ) => {
                    merge_objects(dst_child, src_child);
                }
                _ => {
                    dst.insert(k.clone(), v.clone());
                }
            }
        }
    }

    if let Some(base_obj) = base.as_object_mut() {
        merge_objects(base_obj, extra);
        base_obj.insert("stream".to_string(), serde_json::Value::Bool(stream));
    }
}

/// Options used to construct an [`LlmGateway`] with provider overrides (protocol, custom headers, extra body).
#[derive(Debug, Clone, Default)]
pub struct LlmGatewayOptions {
    pub base_url_override: Option<String>,
    pub gateway_protocol: CustomGatewayProtocol,
    pub custom_headers: BTreeMap<String, String>,
    pub extra_body: Option<serde_json::Map<String, serde_json::Value>>,
}

impl LlmGatewayOptions {
    pub fn from_override(ov: Option<&ProviderOverride>) -> Self {
        match ov {
            Some(o) => Self {
                base_url_override: o.base_url.clone(),
                gateway_protocol: o.gateway_protocol.unwrap_or_default(),
                custom_headers: o.custom_headers.clone(),
                extra_body: o.extra_body.clone(),
            },
            None => Self::default(),
        }
    }
}

/// Build an OpenAI Responses API payload (`POST {base_url}/responses`).
///
/// Never emits Chat Completions `thinking.type` (invalid on `/responses`).
/// Reasoning parameters can be supplied via `extra_body` (e.g. `{"reasoning":{"effort":"low"}}`).
pub fn build_openai_responses_payload(
    req: &ChatRequest,
    extra_body: Option<&serde_json::Map<String, serde_json::Value>>,
) -> serde_json::Value {
    let mut system_parts = Vec::new();
    let mut input_items = Vec::new();

    for m in &req.messages {
        match m.role {
            ChatRole::System => {
                let text = m.joined_text();
                if !text.trim().is_empty() {
                    system_parts.push(text);
                }
            }
            ChatRole::User => {
                let parts: Vec<serde_json::Value> = m
                    .content
                    .iter()
                    .map(|p| match p {
                        ContentPart::Text { text } => serde_json::json!({
                            "type": "input_text",
                            "text": text,
                        }),
                        ContentPart::ImageBase64 { media_type, data } => serde_json::json!({
                            "type": "input_image",
                            "image_url": format!("data:{media_type};base64,{data}"),
                        }),
                    })
                    .collect();
                input_items.push(serde_json::json!({
                    "role": "user",
                    "content": parts,
                }));
            }
            ChatRole::Assistant => {
                input_items.push(serde_json::json!({
                    "role": "assistant",
                    "content": [{
                        "type": "output_text",
                        "text": m.joined_text(),
                    }],
                }));
            }
        }
    }

    let mut body = serde_json::json!({
        "model": req.model,
        "input": input_items,
        "stream": req.stream,
    });
    if !system_parts.is_empty() {
        body["instructions"] = serde_json::Value::String(system_parts.join("\n\n"));
    }
    if let Some(temp) = req.temperature {
        body["temperature"] = serde_json::json!(temp);
    }
    if let Some(max_tok) = req.max_tokens {
        body["max_output_tokens"] = serde_json::json!(max_tok);
    }
    if let Some(extra) = extra_body {
        merge_extra_body(&mut body, extra, req.stream);
    }
    body
}

/// Parse a non-streaming OpenAI Responses API JSON payload into [`ChatResponse`].
pub fn parse_openai_responses_response(
    text: &str,
    fallback_model: &str,
) -> Result<ChatResponse, LlmError> {
    let val: serde_json::Value =
        serde_json::from_str(text).map_err(|e| LlmError::Parse(e.to_string()))?;

    if let Some(err_val) = val.get("error").filter(|v| !v.is_null()) {
        let msg = err_val
            .get("message")
            .and_then(|v| v.as_str())
            .or_else(|| err_val.as_str())
            .unwrap_or("Responses 接口返回错误。");
        return Err(LlmError::EmptyContent(msg.to_string()));
    }

    let status = val.get("status").and_then(|v| v.as_str());
    if status == Some("failed") {
        let msg = val
            .get("error")
            .and_then(|e| e.get("message"))
            .and_then(|m| m.as_str())
            .unwrap_or("Responses 请求执行失败（status=failed）。");
        return Err(LlmError::EmptyContent(msg.to_string()));
    }

    let mut content = String::new();
    let mut reasoning = String::new();

    if let Some(top_text) = val
        .get("output_text")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
    {
        content.push_str(top_text);
    }

    if let Some(output_arr) = val.get("output").and_then(|v| v.as_array()) {
        let need_content = content.is_empty();
        for item in output_arr {
            let item_type = item.get("type").and_then(|v| v.as_str()).unwrap_or("");
            if item_type == "reasoning" {
                if let Some(summary_arr) = item.get("summary").and_then(|v| v.as_array()) {
                    for s in summary_arr {
                        if let Some(t) = s.get("text").and_then(|v| v.as_str()) {
                            reasoning.push_str(t);
                        }
                    }
                }
                if let Some(content_arr) = item.get("content").and_then(|v| v.as_array()) {
                    for c in content_arr {
                        if let Some(t) = c.get("text").and_then(|v| v.as_str()) {
                            reasoning.push_str(t);
                        }
                    }
                }
                continue;
            }
            if need_content {
                if let Some(parts) = item.get("content").and_then(|v| v.as_array()) {
                    for part in parts {
                        let ptype = part.get("type").and_then(|v| v.as_str()).unwrap_or("");
                        if ptype == "output_text" || ptype == "text" {
                            if let Some(t) = part.get("text").and_then(|v| v.as_str()) {
                                content.push_str(t);
                            }
                        }
                    }
                }
            }
        }
    }

    if content.is_empty() {
        if status == Some("incomplete") {
            let reason = val
                .get("incomplete_details")
                .and_then(|d| d.get("reason"))
                .and_then(|r| r.as_str())
                .unwrap_or("unknown");
            return Err(LlmError::EmptyContent(format!(
                "Responses 响应未完成且无文本内容（reason={reason}）。"
            )));
        }
        return Err(LlmError::EmptyContent(
            "Responses 响应未返回有效文本内容。".into(),
        ));
    }

    let model = val
        .get("model")
        .and_then(|v| v.as_str())
        .unwrap_or(fallback_model)
        .to_string();
    let usage = val.get("usage");
    let prompt_tokens = usage
        .and_then(|u| u.get("input_tokens"))
        .and_then(|v| v.as_u64())
        .map(|n| n as u32);
    let completion_tokens = usage
        .and_then(|u| u.get("output_tokens"))
        .and_then(|v| v.as_u64())
        .map(|n| n as u32);

    Ok(ChatResponse {
        content,
        reasoning_content: (!reasoning.is_empty()).then_some(reasoning),
        model,
        prompt_tokens,
        completion_tokens,
    })
}

/// OpenAI-compatible HTTP/SSE driver covering CN/US providers plus local `oMLX`,
/// `llama.cpp`, `mlx-lm`, `Ollama`, and `custom_local` (Chat Completions & Responses).
pub struct OpenAiCompatDriver {
    pub profile: ProviderProfile,
    pub api_key: Option<String>,
    pub base_url_override: Option<String>,
    pub gateway_protocol: CustomGatewayProtocol,
    pub extra_headers: HashMap<String, String>,
    pub extra_body: Option<serde_json::Map<String, serde_json::Value>>,
}

impl OpenAiCompatDriver {
    pub fn new(profile: ProviderProfile, api_key: Option<String>) -> Self {
        Self {
            profile,
            api_key,
            base_url_override: None,
            gateway_protocol: CustomGatewayProtocol::ChatCompletions,
            extra_headers: HashMap::new(),
            extra_body: None,
        }
    }

    pub fn effective_base_url(&self) -> String {
        let mut base = self
            .base_url_override
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(&self.profile.base_url)
            .trim()
            .trim_end_matches('/')
            .to_string();

        // Normalize pasted full endpoint URLs so `/chat/completions`, `/responses`, and `/models`
        // never duplicate suffixes.
        let lower = base.to_ascii_lowercase();
        for suffix in ["/chat/completions", "/responses"] {
            if lower.ends_with(suffix) {
                let new_len = base.len() - suffix.len();
                base.truncate(new_len);
                base = base.trim_end_matches('/').to_string();
                break;
            }
        }
        base
    }

    fn endpoint(&self, path: &str) -> Result<Url, LlmError> {
        let base = self.effective_base_url();
        let full = format!("{base}/{}", path.trim_start_matches('/'));
        Url::parse(&full).map_err(|e| LlmError::InvalidUrl(format!("{full}: {e}")))
    }

    fn headers(&self) -> Result<HeaderMap, LlmError> {
        let mut h = HeaderMap::new();
        h.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
        if let Some(key) = self
            .api_key
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let val = HeaderValue::from_str(&format!("Bearer {key}"))
                .map_err(|_| LlmError::Parse("API Key 包含无效 HTTP 请求头字符。".into()))?;
            h.insert(AUTHORIZATION, val);
        }
        if !self.extra_headers.is_empty() {
            let ordered: BTreeMap<String, String> = self
                .extra_headers
                .iter()
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect();
            validate_custom_headers(&ordered)?;
            for (k, v) in &ordered {
                let name = HeaderName::from_bytes(k.trim().as_bytes())
                    .map_err(|_| LlmError::Parse(format!("自定义请求头名称 `{k}` 格式无效。")))?;
                let val = HeaderValue::from_str(v).map_err(|_| {
                    LlmError::Parse(format!("自定义请求头 `{k}` 的值包含无效字符。"))
                })?;
                h.insert(name, val);
            }
        }
        Ok(h)
    }

    fn build_request_url_and_payload(
        &self,
        req: &ChatRequest,
    ) -> Result<(Url, serde_json::Value), LlmError> {
        match self.gateway_protocol {
            CustomGatewayProtocol::ChatCompletions => {
                let url = self.endpoint("chat/completions")?;
                let mut payload = build_openai_chat_payload(&self.profile, req)?;
                if let Some(extra) = self.extra_body.as_ref() {
                    merge_extra_body(&mut payload, extra, req.stream);
                }
                Ok((url, payload))
            }
            CustomGatewayProtocol::Responses => {
                let url = self.endpoint("responses")?;
                let payload = build_openai_responses_payload(req, self.extra_body.as_ref());
                Ok((url, payload))
            }
        }
    }
}

/// Shared SSE byte-line framer preserving multi-byte UTF-8 across chunks and flushing
/// trailing `data:` lines that lack a final `\n` before EOF.
struct SseLineReader<S> {
    stream: S,
    buf: Vec<u8>,
    eof: bool,
}

impl<S, B, E> SseLineReader<S>
where
    S: futures_util::Stream<Item = Result<B, E>> + Unpin,
    B: AsRef<[u8]>,
    E: std::fmt::Display,
{
    fn new(stream: S) -> Self {
        Self {
            stream,
            buf: Vec::new(),
            eof: false,
        }
    }

    async fn next_data_line(
        &mut self,
        cancel: &CancellationToken,
    ) -> Result<Option<String>, LlmError> {
        loop {
            if let Some(pos) = self.buf.iter().position(|&b| b == b'\n') {
                let raw_line: Vec<u8> = self.buf.drain(..=pos).collect();
                let line = String::from_utf8_lossy(&raw_line).trim().to_string();
                if let Some(data) = line.strip_prefix("data:") {
                    return Ok(Some(data.trim().to_string()));
                }
                continue;
            }
            if self.eof {
                if !self.buf.is_empty() {
                    let raw_line = std::mem::take(&mut self.buf);
                    let line = String::from_utf8_lossy(&raw_line).trim().to_string();
                    if let Some(data) = line.strip_prefix("data:") {
                        return Ok(Some(data.trim().to_string()));
                    }
                }
                return Ok(None);
            }
            let next_chunk = tokio::select! {
                _ = cancel.cancelled() => return Err(LlmError::Canceled),
                c = self.stream.next() => c,
            };
            match next_chunk {
                Some(Ok(chunk)) => self.buf.extend_from_slice(chunk.as_ref()),
                Some(Err(e)) => return Err(LlmError::Reqwest(e.to_string())),
                None => self.eof = true,
            }
        }
    }
}

#[async_trait]
impl LlmGateway for OpenAiCompatDriver {
    fn provider_id(&self) -> &str {
        &self.profile.id
    }

    async fn complete(
        &self,
        mut req: ChatRequest,
        http: &HttpClient,
        cancel: CancellationToken,
    ) -> Result<ChatResponse, LlmError> {
        req.stream = false;
        let (url, payload) = self.build_request_url_and_payload(&req)?;

        let builder = http
            .request(reqwest::Method::POST, url.as_str())?
            .headers(self.headers()?)
            .timeout(Duration::from_secs(120))
            .json(&payload);

        let resp = tokio::select! {
            _ = cancel.cancelled() => return Err(LlmError::Canceled),
            res = builder.send() => res?,
        };
        let status = resp.status();
        let text = resp
            .text()
            .await
            .map_err(|e| LlmError::Reqwest(e.to_string()))?;
        if !status.is_success() {
            return Err(LlmError::ApiStatus {
                status: status.as_u16(),
                body: truncate_err(&text),
            });
        }
        match self.gateway_protocol {
            CustomGatewayProtocol::ChatCompletions => parse_openai_chat_response(&text, &req.model),
            CustomGatewayProtocol::Responses => parse_openai_responses_response(&text, &req.model),
        }
    }

    async fn stream_chat(
        &self,
        mut req: ChatRequest,
        http: &HttpClient,
        tx: mpsc::Sender<StreamEvent>,
        cancel: CancellationToken,
    ) -> Result<ChatResponse, LlmError> {
        req.stream = true;
        let (url, payload) = self.build_request_url_and_payload(&req)?;

        let builder = http
            .request(reqwest::Method::POST, url.as_str())?
            .headers(self.headers()?)
            .timeout(Duration::from_secs(180))
            .json(&payload);

        let resp = tokio::select! {
            _ = cancel.cancelled() => return Err(LlmError::Canceled),
            res = builder.send() => res?,
        };
        let status = resp.status();
        if !status.is_success() {
            let body = resp.text().await.unwrap_or_default();
            let err = LlmError::ApiStatus {
                status: status.as_u16(),
                body: truncate_err(&body),
            };
            let _ = tx
                .send(StreamEvent::Error {
                    message: err.to_string(),
                })
                .await;
            return Err(err);
        }

        let mut reader = SseLineReader::new(resp.bytes_stream());
        let mut full_content = String::new();
        let mut full_reasoning = String::new();
        let mut finish_reason: Option<String> = None;
        let mut prompt_tokens: Option<u32> = None;
        let mut completion_tokens: Option<u32> = None;
        let mut sent_done = false;

        match self.gateway_protocol {
            CustomGatewayProtocol::ChatCompletions => {
                while let Some(data) = reader.next_data_line(&cancel).await? {
                    if data == "[DONE]" {
                        let _ = tx
                            .send(StreamEvent::Done {
                                finish_reason: finish_reason.clone(),
                            })
                            .await;
                        sent_done = true;
                        break;
                    }
                    let Ok(val) = serde_json::from_str::<serde_json::Value>(&data) else {
                        continue;
                    };
                    if let Some(err_msg) = val
                        .get("error")
                        .and_then(|e| e.get("message"))
                        .and_then(|m| m.as_str())
                    {
                        let _ = tx
                            .send(StreamEvent::Error {
                                message: err_msg.to_string(),
                            })
                            .await;
                        return Err(LlmError::EmptyContent(err_msg.to_string()));
                    }
                    let choice = &val["choices"][0];
                    if let Some(fr) = choice.get("finish_reason").and_then(|v| v.as_str()) {
                        finish_reason = Some(fr.to_string());
                    }
                    let delta = &choice["delta"];
                    if let Some(r) = delta.get("reasoning_content").and_then(|v| v.as_str()) {
                        if !r.is_empty() {
                            full_reasoning.push_str(r);
                            let _ = tx
                                .send(StreamEvent::ReasoningDelta {
                                    text: r.to_string(),
                                })
                                .await;
                        }
                    }
                    if let Some(c) = delta.get("content").and_then(|v| v.as_str()) {
                        if !c.is_empty() {
                            full_content.push_str(c);
                            let _ = tx
                                .send(StreamEvent::Delta {
                                    text: c.to_string(),
                                })
                                .await;
                        }
                    }
                }
            }
            CustomGatewayProtocol::Responses => {
                while let Some(data) = reader.next_data_line(&cancel).await? {
                    if data == "[DONE]" {
                        let _ = tx
                            .send(StreamEvent::Done {
                                finish_reason: finish_reason.clone(),
                            })
                            .await;
                        sent_done = true;
                        break;
                    }
                    let Ok(val) = serde_json::from_str::<serde_json::Value>(&data) else {
                        continue;
                    };
                    let ev_type = val.get("type").and_then(|v| v.as_str()).unwrap_or("");
                    if ev_type == "response.failed"
                        || ev_type == "error"
                        || val.get("error").is_some_and(|e| !e.is_null())
                    {
                        let err_msg = val
                            .get("error")
                            .and_then(|e| {
                                e.get("message")
                                    .and_then(|m| m.as_str())
                                    .or_else(|| e.as_str())
                            })
                            .or_else(|| {
                                val.get("response")
                                    .and_then(|r| r.get("error"))
                                    .and_then(|e| e.get("message"))
                                    .and_then(|m| m.as_str())
                            })
                            .or_else(|| val.get("message").and_then(|m| m.as_str()))
                            .unwrap_or("Responses 流式响应返回错误。");
                        let _ = tx
                            .send(StreamEvent::Error {
                                message: err_msg.to_string(),
                            })
                            .await;
                        return Err(LlmError::EmptyContent(err_msg.to_string()));
                    }
                    match ev_type {
                        "response.output_text.delta" => {
                            if let Some(delta) = val.get("delta").and_then(|v| v.as_str()) {
                                if !delta.is_empty() {
                                    full_content.push_str(delta);
                                    let _ = tx
                                        .send(StreamEvent::Delta {
                                            text: delta.to_string(),
                                        })
                                        .await;
                                }
                            }
                        }
                        "response.reasoning_summary_text.delta"
                        | "response.reasoning_text.delta" => {
                            if let Some(delta) = val.get("delta").and_then(|v| v.as_str()) {
                                if !delta.is_empty() {
                                    full_reasoning.push_str(delta);
                                    let _ = tx
                                        .send(StreamEvent::ReasoningDelta {
                                            text: delta.to_string(),
                                        })
                                        .await;
                                }
                            }
                        }
                        "response.output_text.done" => {
                            if full_content.is_empty() {
                                if let Some(text) = val
                                    .get("text")
                                    .and_then(|v| v.as_str())
                                    .filter(|s| !s.is_empty())
                                {
                                    full_content.push_str(text);
                                    let _ = tx
                                        .send(StreamEvent::Delta {
                                            text: text.to_string(),
                                        })
                                        .await;
                                }
                            }
                        }
                        "response.completed" => {
                            if let Some(resp_obj) = val.get("response") {
                                if let Some(usage) = resp_obj.get("usage") {
                                    prompt_tokens = usage
                                        .get("input_tokens")
                                        .and_then(|v| v.as_u64())
                                        .map(|n| n as u32);
                                    completion_tokens = usage
                                        .get("output_tokens")
                                        .and_then(|v| v.as_u64())
                                        .map(|n| n as u32);
                                }
                                if full_content.is_empty() {
                                    if let Ok(parsed) = parse_openai_responses_response(
                                        &resp_obj.to_string(),
                                        &req.model,
                                    ) {
                                        if let Some(r) = parsed.reasoning_content {
                                            if full_reasoning.is_empty() {
                                                full_reasoning = r;
                                            }
                                        }
                                        full_content.push_str(&parsed.content);
                                        let _ = tx
                                            .send(StreamEvent::Delta {
                                                text: parsed.content,
                                            })
                                            .await;
                                    }
                                }
                            }
                            finish_reason = Some("completed".to_string());
                            let _ = tx
                                .send(StreamEvent::Done {
                                    finish_reason: finish_reason.clone(),
                                })
                                .await;
                            sent_done = true;
                            break;
                        }
                        _ => {}
                    }
                }
            }
        }

        if full_content.is_empty() {
            return Err(LlmError::EmptyContent(
                "流式响应未返回有效文本内容。".into(),
            ));
        }
        if !sent_done {
            let _ = tx.send(StreamEvent::Done { finish_reason }).await;
        }
        Ok(ChatResponse {
            content: full_content,
            reasoning_content: (!full_reasoning.is_empty()).then_some(full_reasoning),
            model: req.model,
            prompt_tokens,
            completion_tokens,
        })
    }

    async fn list_models(&self, http: &HttpClient) -> Result<Vec<String>, LlmError> {
        let url = self.endpoint("models")?;
        let resp = http
            .request(reqwest::Method::GET, url.as_str())?
            .headers(self.headers()?)
            .timeout(Duration::from_secs(20))
            .send()
            .await?;
        let status = resp.status();
        let text = resp
            .text()
            .await
            .map_err(|e| LlmError::Reqwest(e.to_string()))?;
        if !status.is_success() {
            return Err(LlmError::ApiStatus {
                status: status.as_u16(),
                body: truncate_err(&text),
            });
        }
        parse_openai_models_response(&text)
    }

    async fn embed(
        &self,
        model: &str,
        inputs: &[String],
        http: &HttpClient,
    ) -> Result<Vec<Vec<f32>>, LlmError> {
        if inputs.is_empty() {
            return Ok(Vec::new());
        }
        let url = self.endpoint("embeddings")?;
        let payload = serde_json::json!({
            "model": model,
            "input": inputs,
        });
        let resp = http
            .request(reqwest::Method::POST, url.as_str())?
            .headers(self.headers()?)
            .timeout(Duration::from_secs(60))
            .json(&payload)
            .send()
            .await?;
        let status = resp.status();
        let text = resp
            .text()
            .await
            .map_err(|e| LlmError::Reqwest(e.to_string()))?;
        if !status.is_success() {
            return Err(LlmError::ApiStatus {
                status: status.as_u16(),
                body: truncate_err(&text),
            });
        }
        let val: serde_json::Value =
            serde_json::from_str(&text).map_err(|e| LlmError::Parse(e.to_string()))?;
        let arr = val
            .get("data")
            .and_then(|v| v.as_array())
            .ok_or_else(|| LlmError::Parse("缺少 data 数组".into()))?;
        if arr.len() != inputs.len() {
            return Err(LlmError::Parse(format!(
                "embeddings 返回数量 {} 与输入 {} 不一致",
                arr.len(),
                inputs.len()
            )));
        }
        let mut items: Vec<(usize, Vec<f32>)> = Vec::with_capacity(arr.len());
        let mut expected_dim: Option<usize> = None;
        for (i, item) in arr.iter().enumerate() {
            let idx = item
                .get("index")
                .and_then(|v| v.as_u64())
                .unwrap_or(i as u64) as usize;
            let emb_arr = item
                .get("embedding")
                .and_then(|v| v.as_array())
                .ok_or_else(|| LlmError::Parse("缺少 embedding 数组".into()))?;
            let mut vec_f32 = Vec::with_capacity(emb_arr.len());
            for x in emb_arr {
                let f = x
                    .as_f64()
                    .ok_or_else(|| LlmError::Parse("embedding 包含非数值元素".into()))?;
                if !f.is_finite() {
                    return Err(LlmError::Parse("embedding 包含非有限浮点数".into()));
                }
                vec_f32.push(f as f32);
            }
            if vec_f32.is_empty() {
                return Err(LlmError::Parse("embedding 向量为空".into()));
            }
            if let Some(dim) = expected_dim {
                if vec_f32.len() != dim {
                    return Err(LlmError::Parse(format!(
                        "embedding 维度不一致: {} != {dim}",
                        vec_f32.len()
                    )));
                }
            } else {
                expected_dim = Some(vec_f32.len());
            }
            items.push((idx, vec_f32));
        }
        items.sort_by_key(|(idx, _)| *idx);
        Ok(items.into_iter().map(|(_, v)| v).collect())
    }

    async fn rerank(
        &self,
        model: &str,
        query: &str,
        documents: &[String],
        top_n: usize,
        http: &HttpClient,
    ) -> Result<Vec<RerankItem>, LlmError> {
        if documents.is_empty() {
            return Ok(Vec::new());
        }
        let is_voyage = self.profile.id.contains("voyage");
        let is_dashscope =
            self.profile.id.contains("dashscope") || self.profile.id.contains("qwen");
        let has_override = self
            .base_url_override
            .as_deref()
            .is_some_and(|s| !s.trim().is_empty());

        let url = if has_override {
            if is_dashscope {
                let base = self.effective_base_url();
                let root = base.trim_end_matches("/compatible-mode/v1");
                let full = format!("{root}/compatible-api/v1/reranks");
                Url::parse(&full).map_err(|e| LlmError::InvalidUrl(e.to_string()))?
            } else {
                self.endpoint("rerank")?
            }
        } else if let Some(custom) = self.profile.rerank_url.as_deref().filter(|s| !s.is_empty()) {
            Url::parse(custom).map_err(|e| LlmError::InvalidUrl(e.to_string()))?
        } else if is_dashscope {
            let base = self.effective_base_url();
            let root = base.trim_end_matches("/compatible-mode/v1");
            let full = format!("{root}/compatible-api/v1/reranks");
            Url::parse(&full).map_err(|e| LlmError::InvalidUrl(e.to_string()))?
        } else {
            self.endpoint("rerank")?
        };

        let payload = if is_voyage {
            serde_json::json!({
                "model": model,
                "query": query,
                "documents": documents,
                "top_k": top_n,
            })
        } else {
            serde_json::json!({
                "model": model,
                "query": query,
                "documents": documents,
                "top_n": top_n,
            })
        };

        let resp = http
            .request(reqwest::Method::POST, url.as_str())?
            .headers(self.headers()?)
            .timeout(Duration::from_secs(30))
            .json(&payload)
            .send()
            .await?;
        let status = resp.status();
        let text = resp
            .text()
            .await
            .map_err(|e| LlmError::Reqwest(e.to_string()))?;
        if !status.is_success() {
            return Err(LlmError::ApiStatus {
                status: status.as_u16(),
                body: truncate_err(&text),
            });
        }
        parse_rerank_response(&text)
    }
}

/// Parse OpenAI-compatible `/models` payloads, supporting both standard `data[].id`
/// and alternate gateway `models[].id` / `models[].name` arrays while trimming,
/// dropping empty entries, and preserving order during deduplication.
pub fn parse_openai_models_response(text: &str) -> Result<Vec<String>, LlmError> {
    let val: serde_json::Value =
        serde_json::from_str(text).map_err(|e| LlmError::Parse(e.to_string()))?;
    let mut ids = Vec::new();
    let mut seen = HashSet::new();

    for key in ["data", "models"] {
        if let Some(arr) = val.get(key).and_then(|v| v.as_array()) {
            for item in arr {
                let raw = item
                    .get("id")
                    .and_then(|v| v.as_str())
                    .or_else(|| item.get("name").and_then(|v| v.as_str()))
                    .or_else(|| item.as_str());
                if let Some(id) = raw.map(str::trim).filter(|s| !s.is_empty()) {
                    if seen.insert(id.to_string()) {
                        ids.push(id.to_string());
                    }
                }
            }
        }
    }
    Ok(ids)
}

/// Parse OpenAI chat JSON while treating HTTP 200 `content: null` or embedded `error` as explicit errors (OpenRouter quirk).
pub fn parse_openai_chat_response(
    text: &str,
    fallback_model: &str,
) -> Result<ChatResponse, LlmError> {
    let val: serde_json::Value =
        serde_json::from_str(text).map_err(|e| LlmError::Parse(e.to_string()))?;
    if let Some(err) = val.get("error") {
        let msg = err
            .get("message")
            .and_then(|v| v.as_str())
            .unwrap_or("供应商返回错误对象");
        return Err(LlmError::EmptyContent(msg.to_string()));
    }
    let choice = val
        .get("choices")
        .and_then(|v| v.as_array())
        .and_then(|a| a.first())
        .ok_or_else(|| LlmError::EmptyContent("响应缺少 choices[0]".into()))?;
    let msg = &choice["message"];
    let content = match msg.get("content") {
        Some(serde_json::Value::String(s)) if !s.is_empty() => s.clone(),
        Some(serde_json::Value::Null) | None => {
            return Err(LlmError::EmptyContent(
                "响应 content 为 null（常见于上游限流或模型拒绝）".into(),
            ));
        }
        _ => return Err(LlmError::EmptyContent("响应 content 为空".into())),
    };
    let reasoning_content = msg
        .get("reasoning_content")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let model = val
        .get("model")
        .and_then(|v| v.as_str())
        .unwrap_or(fallback_model)
        .to_string();
    let prompt_tokens = val
        .get("usage")
        .and_then(|u| u.get("prompt_tokens"))
        .and_then(|v| v.as_u64())
        .map(|n| n as u32);
    let completion_tokens = val
        .get("usage")
        .and_then(|u| u.get("completion_tokens"))
        .and_then(|v| v.as_u64())
        .map(|n| n as u32);
    Ok(ChatResponse {
        content,
        reasoning_content,
        model,
        prompt_tokens,
        completion_tokens,
    })
}

/// Normalize SiliconFlow/Jina/Cohere (`results[].relevance_score`) and Voyage (`data[].relevance_score`).
pub fn parse_rerank_response(text: &str) -> Result<Vec<RerankItem>, LlmError> {
    let val: serde_json::Value =
        serde_json::from_str(text).map_err(|e| LlmError::Parse(e.to_string()))?;
    let arr = val
        .get("results")
        .or_else(|| val.get("data"))
        .and_then(|v| v.as_array())
        .ok_or_else(|| LlmError::Parse("rerank 响应缺少 results/data 数组".into()))?;
    let mut items = Vec::with_capacity(arr.len());
    for entry in arr {
        let index = entry
            .get("index")
            .and_then(|v| v.as_u64())
            .ok_or_else(|| LlmError::Parse("rerank 项缺少 index".into()))?
            as usize;
        let score = entry
            .get("relevance_score")
            .or_else(|| entry.get("score"))
            .and_then(|v| v.as_f64())
            .ok_or_else(|| LlmError::Parse("rerank 项缺少 score".into()))?
            as f32;
        items.push(RerankItem { index, score });
    }
    items.sort_by(|a, b| b.score.total_cmp(&a.score));
    Ok(items)
}

/// Native Anthropic Messages API driver (`/v1/messages`).
pub struct AnthropicDriver {
    pub profile: ProviderProfile,
    pub api_key: Option<String>,
    pub base_url_override: Option<String>,
}

impl AnthropicDriver {
    pub fn new(profile: ProviderProfile, api_key: Option<String>) -> Self {
        Self {
            profile,
            api_key,
            base_url_override: None,
        }
    }

    fn endpoint(&self, path: &str) -> Result<Url, LlmError> {
        let base = self
            .base_url_override
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(&self.profile.base_url)
            .trim()
            .trim_end_matches('/');
        let rel = path.trim_start_matches('/');
        let full = if base.ends_with("/v1") || rel.starts_with("v1/") {
            format!("{base}/{rel}")
        } else {
            format!("{base}/v1/{rel}")
        };
        Url::parse(&full).map_err(|e| LlmError::InvalidUrl(e.to_string()))
    }

    fn headers(&self) -> HeaderMap {
        let mut h = HeaderMap::new();
        h.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
        h.insert("anthropic-version", HeaderValue::from_static("2023-06-01"));
        if let Some(key) = self
            .api_key
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            if let Ok(val) = HeaderValue::from_str(key) {
                h.insert("x-api-key", val);
            }
        }
        h
    }

    fn build_payload(&self, req: &ChatRequest) -> serde_json::Value {
        let mut system_parts = Vec::new();
        let mut msgs = Vec::new();
        for m in &req.messages {
            match m.role {
                ChatRole::System => system_parts.push(m.joined_text()),
                ChatRole::User | ChatRole::Assistant => {
                    let role = if m.role == ChatRole::User {
                        "user"
                    } else {
                        "assistant"
                    };
                    let blocks: Vec<serde_json::Value> = m
                        .content
                        .iter()
                        .map(|p| match p {
                            ContentPart::Text { text } => {
                                serde_json::json!({ "type": "text", "text": text })
                            }
                            ContentPart::ImageBase64 { media_type, data } => serde_json::json!({
                                "type": "image",
                                "source": {
                                    "type": "base64",
                                    "media_type": media_type,
                                    "data": data,
                                }
                            }),
                        })
                        .collect();
                    msgs.push(serde_json::json!({ "role": role, "content": blocks }));
                }
            }
        }
        let mut max_tokens = req.max_tokens.unwrap_or(2048);
        if req.thinking == ThinkingMode::Enabled && max_tokens <= 1024 {
            max_tokens = 2048;
        }
        let mut body = serde_json::json!({
            "model": req.model,
            "max_tokens": max_tokens,
            "messages": msgs,
            "stream": req.stream,
        });
        if !system_parts.is_empty() {
            body["system"] = serde_json::Value::String(system_parts.join("\n\n"));
        }
        match req.thinking {
            ThinkingMode::Enabled => {
                let budget = (max_tokens / 2)
                    .clamp(1024, 8192)
                    .min(max_tokens.saturating_sub(1));
                body["thinking"] = serde_json::json!({
                    "type": "enabled",
                    "budget_tokens": budget,
                });
            }
            ThinkingMode::Disabled => {
                body["thinking"] = serde_json::json!({ "type": "disabled" });
                if let Some(t) = req.temperature {
                    body["temperature"] = serde_json::json!(t);
                }
            }
            ThinkingMode::Default => {
                if let Some(t) = req.temperature {
                    body["temperature"] = serde_json::json!(t);
                }
            }
        }
        body
    }
}

#[async_trait]
impl LlmGateway for AnthropicDriver {
    fn provider_id(&self) -> &str {
        &self.profile.id
    }

    async fn complete(
        &self,
        mut req: ChatRequest,
        http: &HttpClient,
        cancel: CancellationToken,
    ) -> Result<ChatResponse, LlmError> {
        req.stream = false;
        let url = self.endpoint("messages")?;
        let payload = self.build_payload(&req);
        let builder = http
            .request(reqwest::Method::POST, url.as_str())?
            .headers(self.headers())
            .timeout(Duration::from_secs(120))
            .json(&payload);
        let resp = tokio::select! {
            _ = cancel.cancelled() => return Err(LlmError::Canceled),
            res = builder.send() => res?,
        };
        let status = resp.status();
        let text = resp
            .text()
            .await
            .map_err(|e| LlmError::Reqwest(e.to_string()))?;
        if !status.is_success() {
            return Err(LlmError::ApiStatus {
                status: status.as_u16(),
                body: truncate_err(&text),
            });
        }
        let val: serde_json::Value =
            serde_json::from_str(&text).map_err(|e| LlmError::Parse(e.to_string()))?;
        let mut content = String::new();
        let mut reasoning = String::new();
        if let Some(arr) = val.get("content").and_then(|v| v.as_array()) {
            for b in arr {
                match b.get("type").and_then(|v| v.as_str()) {
                    Some("text") => {
                        if let Some(t) = b.get("text").and_then(|v| v.as_str()) {
                            content.push_str(t);
                        }
                    }
                    Some("thinking") => {
                        if let Some(t) = b.get("thinking").and_then(|v| v.as_str()) {
                            reasoning.push_str(t);
                        }
                    }
                    _ => {}
                }
            }
        }
        if content.is_empty() {
            return Err(LlmError::EmptyContent("Anthropic 响应未返回文本块".into()));
        }
        Ok(ChatResponse {
            content,
            reasoning_content: (!reasoning.is_empty()).then_some(reasoning),
            model: val
                .get("model")
                .and_then(|v| v.as_str())
                .unwrap_or(&req.model)
                .to_string(),
            prompt_tokens: val
                .get("usage")
                .and_then(|u| u.get("input_tokens"))
                .and_then(|v| v.as_u64())
                .map(|n| n as u32),
            completion_tokens: val
                .get("usage")
                .and_then(|u| u.get("output_tokens"))
                .and_then(|v| v.as_u64())
                .map(|n| n as u32),
        })
    }

    async fn stream_chat(
        &self,
        mut req: ChatRequest,
        http: &HttpClient,
        tx: mpsc::Sender<StreamEvent>,
        cancel: CancellationToken,
    ) -> Result<ChatResponse, LlmError> {
        req.stream = true;
        let url = self.endpoint("messages")?;
        let payload = self.build_payload(&req);
        let builder = http
            .request(reqwest::Method::POST, url.as_str())?
            .headers(self.headers())
            .timeout(Duration::from_secs(180))
            .json(&payload);
        let resp = tokio::select! {
            _ = cancel.cancelled() => return Err(LlmError::Canceled),
            res = builder.send() => res?,
        };
        let status = resp.status();
        if !status.is_success() {
            let body = resp.text().await.unwrap_or_default();
            let err = LlmError::ApiStatus {
                status: status.as_u16(),
                body: truncate_err(&body),
            };
            let _ = tx
                .send(StreamEvent::Error {
                    message: err.to_string(),
                })
                .await;
            return Err(err);
        }
        let mut reader = SseLineReader::new(resp.bytes_stream());
        let mut content = String::new();
        let mut reasoning = String::new();
        let mut sent_done = false;
        while let Some(data) = reader.next_data_line(&cancel).await? {
            let Ok(val) = serde_json::from_str::<serde_json::Value>(&data) else {
                continue;
            };
            match val.get("type").and_then(|v| v.as_str()) {
                Some("content_block_delta") => {
                    let delta = &val["delta"];
                    if let Some(t) = delta.get("text").and_then(|v| v.as_str()) {
                        content.push_str(t);
                        let _ = tx
                            .send(StreamEvent::Delta {
                                text: t.to_string(),
                            })
                            .await;
                    }
                    if let Some(t) = delta.get("thinking").and_then(|v| v.as_str()) {
                        reasoning.push_str(t);
                        let _ = tx
                            .send(StreamEvent::ReasoningDelta {
                                text: t.to_string(),
                            })
                            .await;
                    }
                }
                Some("message_stop") => {
                    let _ = tx
                        .send(StreamEvent::Done {
                            finish_reason: Some("end_turn".into()),
                        })
                        .await;
                    sent_done = true;
                    break;
                }
                Some("error") => {
                    let msg = val["error"]["message"]
                        .as_str()
                        .unwrap_or("Anthropic SSE 错误");
                    let _ = tx
                        .send(StreamEvent::Error {
                            message: msg.to_string(),
                        })
                        .await;
                    return Err(LlmError::EmptyContent(msg.to_string()));
                }
                _ => {}
            }
        }
        if content.is_empty() {
            return Err(LlmError::EmptyContent(
                "Anthropic 流式响应未返回文本内容".into(),
            ));
        }
        if !sent_done {
            let _ = tx
                .send(StreamEvent::Done {
                    finish_reason: None,
                })
                .await;
        }
        Ok(ChatResponse {
            content,
            reasoning_content: (!reasoning.is_empty()).then_some(reasoning),
            model: req.model,
            prompt_tokens: None,
            completion_tokens: None,
        })
    }

    async fn list_models(&self, http: &HttpClient) -> Result<Vec<String>, LlmError> {
        let url = self.endpoint("models")?;
        let resp = http
            .request(reqwest::Method::GET, url.as_str())?
            .headers(self.headers())
            .timeout(Duration::from_secs(20))
            .send()
            .await?;
        if !resp.status().is_success() {
            return Ok(self.profile.default_models.clone());
        }
        let text = resp
            .text()
            .await
            .map_err(|e| LlmError::Reqwest(e.to_string()))?;
        let val: serde_json::Value =
            serde_json::from_str(&text).map_err(|e| LlmError::Parse(e.to_string()))?;
        let models: Vec<String> = val
            .get("data")
            .and_then(|v| v.as_array())
            .map(|a| {
                a.iter()
                    .filter_map(|x| x.get("id").and_then(|s| s.as_str()).map(str::to_string))
                    .collect()
            })
            .unwrap_or_default();
        if models.is_empty() {
            Ok(self.profile.default_models.clone())
        } else {
            Ok(models)
        }
    }

    async fn embed(
        &self,
        _model: &str,
        _inputs: &[String],
        _http: &HttpClient,
    ) -> Result<Vec<Vec<f32>>, LlmError> {
        Err(LlmError::UnsupportedThinkingConfig(
            "Anthropic Messages API 不提供原生 embeddings 接口。".into(),
        ))
    }

    async fn rerank(
        &self,
        _model: &str,
        _query: &str,
        _documents: &[String],
        _top_n: usize,
        _http: &HttpClient,
    ) -> Result<Vec<RerankItem>, LlmError> {
        Err(LlmError::UnsupportedThinkingConfig(
            "Anthropic Messages API 不提供原生 rerank 接口。".into(),
        ))
    }
}

/// Construct the right `LlmGateway` driver from a `ProviderProfile`.
pub fn build_llm_gateway(
    profile: ProviderProfile,
    api_key: Option<String>,
    base_url_override: Option<String>,
) -> Box<dyn LlmGateway> {
    build_llm_gateway_with_options(
        profile,
        api_key,
        LlmGatewayOptions {
            base_url_override,
            ..LlmGatewayOptions::default()
        },
    )
}

/// Construct an [`LlmGateway`] with full provider override options (protocol, custom headers, extra body).
pub fn build_llm_gateway_with_options(
    profile: ProviderProfile,
    api_key: Option<String>,
    options: LlmGatewayOptions,
) -> Box<dyn LlmGateway> {
    match profile.protocol {
        ProviderProtocol::AnthropicMessages => Box::new(AnthropicDriver {
            profile,
            api_key,
            base_url_override: options.base_url_override,
        }),
        _ => Box::new(OpenAiCompatDriver {
            profile,
            api_key,
            base_url_override: options.base_url_override,
            gateway_protocol: options.gateway_protocol,
            extra_headers: options.custom_headers.into_iter().collect(),
            extra_body: options.extra_body,
        }),
    }
}

/// Zero-duplication OCR adapter reusing `LlmGateway` for `Qwen-VL-OCR`, `GLM-OCR`,
/// and any vision-capable local or cloud LLM.
pub struct VisionLlmOcrDriver {
    pub gateway: Box<dyn LlmGateway>,
    pub model: String,
    pub engine_id: String,
}

impl VisionLlmOcrDriver {
    pub fn new(
        gateway: Box<dyn LlmGateway>,
        model: impl Into<String>,
        engine_id: impl Into<String>,
    ) -> Self {
        Self {
            gateway,
            model: model.into(),
            engine_id: engine_id.into(),
        }
    }
}

#[async_trait]
impl DocumentParser for VisionLlmOcrDriver {
    fn id(&self) -> &str {
        &self.engine_id
    }

    async fn parse(
        &self,
        req: OcrRequest,
        http: &HttpClient,
        cancel: CancellationToken,
    ) -> Result<ParsedDocument, OcrError> {
        use base64::Engine as _;
        let encoded = base64::engine::general_purpose::STANDARD.encode(req.file_bytes.as_slice());
        let media_type = match req
            .file_name
            .rsplit('.')
            .next()
            .unwrap_or("png")
            .to_ascii_lowercase()
            .as_str()
        {
            "jpg" | "jpeg" => "image/jpeg",
            "webp" => "image/webp",
            _ => "image/png",
        };
        let prompt = "提取页面中的文字、标题、表格和 LaTeX 公式。输出 JSON 数组，每项包含 {\"type\":\"text|equation|table|paragraph_title\",\"bbox\":[x0,y0,x1,y1],\"text\":\"...\",\"latex\":null}，bbox 归一化到 [0,1] 左上角原点。仅输出 JSON。";
        let chat_req = ChatRequest::simple(
            &self.model,
            vec![ChatMessage::user_with_image(prompt, media_type, encoded)],
        );
        let resp = self
            .gateway
            .complete(chat_req, http, cancel)
            .await
            .map_err(|e| OcrError::RemoteApi {
                code: "vision_llm".into(),
                message: e.to_string(),
            })?;

        let blocks =
            parse_vision_ocr_blocks(&resp.content, req.page_range.as_deref().unwrap_or("0"));
        Ok(ParsedDocument {
            schema_version: "vision-llm-ocr-1.0".into(),
            doc_id: req.doc_id,
            tier: ParseTier::Standard,
            parse_mode: ParseMode::Ocr,
            engine_id: self.engine_id.clone(),
            pages: vec![ParsedPage {
                page_idx: 0,
                width_pt: None,
                height_pt: None,
                blocks,
            }],
        })
    }
}

fn parse_vision_ocr_blocks(raw: &str, _page_hint: &str) -> Vec<DocumentBlock> {
    let trimmed = raw
        .trim()
        .strip_prefix("```json")
        .or_else(|| raw.trim().strip_prefix("```"))
        .unwrap_or(raw.trim());
    let cleaned = trimmed.strip_suffix("```").unwrap_or(trimmed).trim();
    if let Ok(arr) = serde_json::from_str::<Vec<serde_json::Value>>(cleaned) {
        let mut blocks = Vec::new();
        for (i, item) in arr.iter().enumerate() {
            let text = item
                .get("text")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let latex = item
                .get("latex")
                .and_then(|v| v.as_str())
                .map(str::to_string);
            let btype = match item.get("type").and_then(|v| v.as_str()) {
                Some("equation") => BlockType::Equation,
                Some("table") => BlockType::Table,
                Some("paragraph_title") => BlockType::ParagraphTitle,
                Some("doc_title") => BlockType::DocTitle,
                _ => BlockType::Text,
            };
            let bbox = item
                .get("bbox")
                .and_then(|v| v.as_array())
                .filter(|a| a.len() == 4)
                .and_then(|a| {
                    NormalizedRect::clamped(
                        a[0].as_f64()? as f32,
                        a[1].as_f64()? as f32,
                        a[2].as_f64()? as f32,
                        a[3].as_f64()? as f32,
                    )
                    .ok()
                })
                .unwrap_or_else(|| NormalizedRect::new(0.05, 0.05, 0.95, 0.95).unwrap());
            if !text.is_empty() || latex.is_some() {
                blocks.push(DocumentBlock {
                    id: format!("vocr-0-{i}"),
                    page_idx: 0,
                    index: i as u32,
                    block_type: btype,
                    bbox,
                    content_html: None,
                    text,
                    latex,
                    image_path: None,
                    level: None,
                    rotation_deg: 0.0,
                    spans: Vec::new(),
                });
            }
        }
        if !blocks.is_empty() {
            return blocks;
        }
    }
    vec![DocumentBlock {
        id: "vocr-0-0".into(),
        page_idx: 0,
        index: 0,
        block_type: BlockType::Text,
        bbox: NormalizedRect::new(0.05, 0.05, 0.95, 0.95).unwrap(),
        content_html: None,
        text: raw.trim().to_string(),
        latex: None,
        image_path: None,
        level: None,
        rotation_deg: 0.0,
        spans: Vec::new(),
    }]
}

/// Wrapper applying user `ProviderOverride` defaults (`clear_thinking`, `provider_pin`)
/// to any `LlmGateway` request that leaves them unset.
pub struct OverrideLlmGateway {
    pub inner: Box<dyn LlmGateway>,
    pub clear_thinking: Option<bool>,
    pub provider_pin: Option<String>,
}

#[async_trait]
impl LlmGateway for OverrideLlmGateway {
    fn provider_id(&self) -> &str {
        self.inner.provider_id()
    }

    async fn complete(
        &self,
        mut req: ChatRequest,
        http: &HttpClient,
        cancel: CancellationToken,
    ) -> Result<ChatResponse, LlmError> {
        if req.clear_thinking.is_none() {
            req.clear_thinking = self.clear_thinking;
        }
        if req.provider_pin.is_none() {
            req.provider_pin = self.provider_pin.clone();
        }
        self.inner.complete(req, http, cancel).await
    }

    async fn stream_chat(
        &self,
        mut req: ChatRequest,
        http: &HttpClient,
        tx: mpsc::Sender<StreamEvent>,
        cancel: CancellationToken,
    ) -> Result<ChatResponse, LlmError> {
        if req.clear_thinking.is_none() {
            req.clear_thinking = self.clear_thinking;
        }
        if req.provider_pin.is_none() {
            req.provider_pin = self.provider_pin.clone();
        }
        self.inner.stream_chat(req, http, tx, cancel).await
    }

    async fn list_models(&self, http: &HttpClient) -> Result<Vec<String>, LlmError> {
        self.inner.list_models(http).await
    }

    async fn embed(
        &self,
        model: &str,
        inputs: &[String],
        http: &HttpClient,
    ) -> Result<Vec<Vec<f32>>, LlmError> {
        self.inner.embed(model, inputs, http).await
    }

    async fn rerank(
        &self,
        model: &str,
        query: &str,
        documents: &[String],
        top_n: usize,
        http: &HttpClient,
    ) -> Result<Vec<RerankItem>, LlmError> {
        self.inner
            .rerank(model, query, documents, top_n, http)
            .await
    }
}

fn truncate_err(s: &str) -> String {
    let mut chars = s.chars();
    let head: String = chars.by_ref().take(320).collect();
    if chars.next().is_some() {
        format!("{head}…")
    } else {
        head
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::presets::provider_presets;
    use std::sync::atomic::AtomicBool;
    use std::sync::Arc;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    async fn serve_http_once(content_type: &'static str, body: String) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 4096];
            let _ = sock.read(&mut buf).await;
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = sock.write_all(resp.as_bytes()).await;
        });
        format!("http://{addr}")
    }

    fn find_preset(id: &str) -> ProviderProfile {
        provider_presets().into_iter().find(|p| p.id == id).unwrap()
    }

    #[test]
    fn glm_guard_and_openrouter_pin_payload() {
        let glm = find_preset("zhipu_glm");
        let mut req = ChatRequest::simple("glm-5.3", vec![ChatMessage::text(ChatRole::User, "hi")]);
        req.thinking = ThinkingMode::Disabled;
        assert!(matches!(
            build_openai_chat_payload(&glm, &req),
            Err(LlmError::UnsupportedThinkingConfig(_))
        ));

        req.thinking = ThinkingMode::Enabled;
        req.clear_thinking = Some(true);
        let payload = build_openai_chat_payload(&glm, &req).unwrap();
        assert_eq!(payload["thinking"]["clear_thinking"], true);

        let openrouter = find_preset("openrouter");
        let mut r2 = ChatRequest::simple(
            "anthropic/claude-sonnet",
            vec![ChatMessage::text(ChatRole::User, "hi")],
        );
        r2.provider_pin = Some("Anthropic, Google".into());
        let p2 = build_openai_chat_payload(&openrouter, &r2).unwrap();
        assert_eq!(p2["provider"]["order"][0], "Anthropic");
        assert_eq!(p2["provider"]["allow_fallbacks"], false);
    }

    #[test]
    fn openrouter_null_content_returns_error() {
        let raw = r#"{"id":"x","choices":[{"message":{"role":"assistant","content":null}}]}"#;
        assert!(matches!(
            parse_openai_chat_response(raw, "test"),
            Err(LlmError::EmptyContent(_))
        ));
    }

    #[test]
    fn rerank_parses_both_results_and_data_schemas() {
        let jina =
            r#"{"results":[{"index":1,"relevance_score":0.9},{"index":0,"relevance_score":0.4}]}"#;
        let items = parse_rerank_response(jina).unwrap();
        assert_eq!(items[0].index, 1);

        let voyage =
            r#"{"data":[{"index":2,"relevance_score":0.88},{"index":0,"relevance_score":0.22}]}"#;
        let v_items = parse_rerank_response(voyage).unwrap();
        assert_eq!(v_items[0].index, 2);
    }

    #[tokio::test]
    async fn openai_stream_and_vision_ocr_driver_round_trip() {
        let sse = concat!(
            "data: {\"choices\":[{\"delta\":{\"reasoning_content\":\"想\"},\"finish_reason\":null}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"content\":\"你好\"},\"finish_reason\":null}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"content\":\"世界\"},\"finish_reason\":\"stop\"}]}\n\n",
            "data: [DONE]\n\n"
        )
        .to_string();
        let base = serve_http_once("text/event-stream", sse).await;
        let http = HttpClient::new(Arc::new(AtomicBool::new(true))).unwrap();
        let mut drv = OpenAiCompatDriver::new(find_preset("omlx"), None);
        drv.base_url_override = Some(base);
        let (tx, mut rx) = mpsc::channel(16);
        let resp = drv
            .stream_chat(
                ChatRequest::simple("local", vec![ChatMessage::text(ChatRole::User, "test")]),
                &http,
                tx,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(resp.content, "你好世界");
        assert_eq!(resp.reasoning_content.as_deref(), Some("想"));
        assert!(matches!(
            rx.recv().await,
            Some(StreamEvent::ReasoningDelta { .. })
        ));

        // VisionLlmOcrDriver reuses LlmGateway
        let ocr_json = r#"{"choices":[{"message":{"content":"[{\"type\":\"equation\",\"bbox\":[0.1,0.2,0.8,0.3],\"text\":\"E=mc^2\",\"latex\":\"E=mc^2\"}]"}}]}"#.to_string();
        let ocr_base = serve_http_once("application/json", ocr_json).await;
        let mut ocr_gw = OpenAiCompatDriver::new(find_preset("omlx"), None);
        ocr_gw.base_url_override = Some(ocr_base);
        let vision_ocr =
            VisionLlmOcrDriver::new(Box::new(ocr_gw), "qwen-vl-ocr", "vision_llm_test");
        let parsed = vision_ocr
            .parse(
                OcrRequest {
                    doc_id: "d1".into(),
                    file_name: "p.png".into(),
                    file_bytes: std::sync::Arc::new(vec![1, 2, 3]),
                    mime_type: "image/png".into(),
                    tier: ParseTier::Standard,
                    parse_mode: ParseMode::Ocr,
                    page_range: None,
                    dpi: None,
                    model_override: None,
                    version_override: None,
                },
                &http,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(parsed.pages[0].blocks[0].block_type, BlockType::Equation);
        assert_eq!(parsed.pages[0].blocks[0].latex.as_deref(), Some("E=mc^2"));
    }

    #[tokio::test]
    async fn anthropic_driver_complete_works() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let body = r#"{"model":"claude-sonnet","content":[{"type":"thinking","thinking":"step"},{"type":"text","text":"ok"}],"usage":{"input_tokens":5,"output_tokens":2}}"#;
        let server = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 4096];
            let n = sock.read(&mut buf).await.unwrap();
            let req = String::from_utf8_lossy(&buf[..n]);
            assert!(
                req.starts_with("POST /v1/messages HTTP/"),
                "expected POST /v1/messages, got: {}",
                req.lines().next().unwrap_or("")
            );
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = sock.write_all(resp.as_bytes()).await;
        });

        let http = HttpClient::new(Arc::new(AtomicBool::new(true))).unwrap();
        let mut drv = AnthropicDriver::new(find_preset("anthropic"), Some("test".into()));
        assert_eq!(
            drv.endpoint("messages").unwrap().as_str(),
            "https://api.anthropic.com/v1/messages"
        );
        assert_eq!(
            drv.endpoint("models").unwrap().as_str(),
            "https://api.anthropic.com/v1/models"
        );
        drv.base_url_override = Some(format!("http://{addr}/v1/"));
        assert_eq!(
            drv.endpoint("messages").unwrap().as_str(),
            format!("http://{addr}/v1/messages")
        );
        drv.base_url_override = Some(format!("http://{addr}"));
        let res = drv
            .complete(
                ChatRequest::simple(
                    "claude-sonnet",
                    vec![ChatMessage::text(ChatRole::User, "hi")],
                ),
                &http,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        server.await.unwrap();
        assert_eq!(res.content, "ok");
        assert_eq!(res.reasoning_content.as_deref(), Some("step"));
    }

    #[test]
    fn glm_guard_targets_only_glm_5_3_plus() {
        let glm = find_preset("zhipu_glm");
        assert!(is_glm_rejecting_thinking_disabled(&glm, "glm-5.3"));
        assert!(is_glm_rejecting_thinking_disabled(&glm, "glm-5.4-flash"));
        assert!(is_glm_rejecting_thinking_disabled(&glm, "zhipu/GLM-6-pro"));
        assert!(!is_glm_rejecting_thinking_disabled(&glm, "glm-5.2"));
        assert!(!is_glm_rejecting_thinking_disabled(&glm, "glm-4.5"));
        assert!(!is_glm_rejecting_thinking_disabled(&glm, "custom-llama-3"));
    }

    #[tokio::test]
    async fn rerank_honors_base_url_override_and_offline_lock_preserves_variant() {
        let body = r#"{"results":[{"index":0,"relevance_score":0.95}]}"#.to_string();
        let override_base = serve_http_once("application/json", body).await;
        // Offline lock ON proves request hits loopback override, NOT public siliconflow.cn rerank_url!
        let http = HttpClient::new(Arc::new(AtomicBool::new(true))).unwrap();
        let mut drv = OpenAiCompatDriver::new(find_preset("siliconflow"), Some("k".into()));
        drv.base_url_override = Some(override_base);
        let items = drv
            .rerank("BAAI/bge-reranker-v2-m3", "q", &["doc".into()], 1, &http)
            .await
            .unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].index, 0);

        // Without override, offline lock blocks remote host with typed HttpError::BlockedByOfflineLock.
        let remote_drv = OpenAiCompatDriver::new(find_preset("deepseek"), Some("k".into()));
        let err = remote_drv
            .complete(
                ChatRequest::simple(
                    "deepseek-v4-flash",
                    vec![ChatMessage::text(ChatRole::User, "hi")],
                ),
                &http,
                CancellationToken::new(),
            )
            .await
            .unwrap_err();
        assert!(matches!(
            err,
            LlmError::Http(HttpError::BlockedByOfflineLock { .. })
        ));
    }

    #[tokio::test]
    async fn sse_flushes_trailing_line_without_newline_and_emits_done_on_eof() {
        let sse = "data: {\"choices\":[{\"delta\":{\"content\":\"尾行\"}}]}".to_string();
        let base = serve_http_once("text/event-stream", sse).await;
        let http = HttpClient::new(Arc::new(AtomicBool::new(true))).unwrap();
        let mut drv = OpenAiCompatDriver::new(find_preset("omlx"), None);
        drv.base_url_override = Some(base);
        let (tx, mut rx) = mpsc::channel(8);
        let resp = drv
            .stream_chat(
                ChatRequest::simple("local", vec![ChatMessage::text(ChatRole::User, "test")]),
                &http,
                tx,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(resp.content, "尾行");
        assert!(matches!(rx.recv().await, Some(StreamEvent::Delta { ref text }) if text == "尾行"));
        assert!(matches!(rx.recv().await, Some(StreamEvent::Done { .. })));
    }

    #[tokio::test]
    async fn anthropic_stream_emits_error_on_non_2xx_and_forwards_thinking() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 4096];
            let n = sock.read(&mut buf).await.unwrap();
            let req = String::from_utf8_lossy(&buf[..n]);
            assert!(
                req.starts_with("POST /v1/messages HTTP/"),
                "expected POST /v1/messages, got: {}",
                req.lines().next().unwrap_or("")
            );
            assert!(req.contains("\"thinking\""));
            assert!(req.contains("budget_tokens"));
            let body = r#"{"error":{"message":"invalid key"}}"#;
            let resp = format!(
                "HTTP/1.1 401 Unauthorized\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = sock.write_all(resp.as_bytes()).await;
        });
        let http = HttpClient::new(Arc::new(AtomicBool::new(true))).unwrap();
        let mut drv = AnthropicDriver::new(find_preset("anthropic"), Some("bad".into()));
        drv.base_url_override = Some(format!("http://{addr}"));
        let (tx, mut rx) = mpsc::channel(8);
        let mut req = ChatRequest::simple(
            "claude-sonnet-4-5",
            vec![ChatMessage::text(ChatRole::User, "hi")],
        );
        req.thinking = ThinkingMode::Enabled;
        let err = drv
            .stream_chat(req, &http, tx, CancellationToken::new())
            .await
            .unwrap_err();
        assert!(matches!(err, LlmError::ApiStatus { status: 401, .. }));
        assert!(matches!(rx.recv().await, Some(StreamEvent::Error { .. })));
    }

    #[tokio::test]
    async fn embed_validates_non_numeric_and_dimension_mismatch() {
        let http = HttpClient::new(Arc::new(AtomicBool::new(true))).unwrap();
        let mut drv = OpenAiCompatDriver::new(find_preset("omlx"), None);

        drv.base_url_override = Some(
            serve_http_once(
                "application/json",
                r#"{"data":[{"index":0,"embedding":[0.1,"bad"]}]}"#.into(),
            )
            .await,
        );
        assert!(matches!(
            drv.embed("m", &["a".into()], &http).await,
            Err(LlmError::Parse(_))
        ));

        drv.base_url_override = Some(
            serve_http_once(
                "application/json",
                r#"{"data":[{"index":0,"embedding":[0.1,0.2]},{"index":1,"embedding":[0.3]}]}"#
                    .into(),
            )
            .await,
        );
        assert!(matches!(
            drv.embed("m", &["a".into(), "b".into()], &http).await,
            Err(LlmError::Parse(_))
        ));
    }

    #[tokio::test]
    async fn openai_list_models_parses_data_and_models_shapes_with_dedup() {
        let standard =
            r#"{"data":[{"id":"gpt-4o"},{"id":"  "},{"id":"gpt-4o"},{"id":"qwen3-32b"}]}"#;
        assert_eq!(
            parse_openai_models_response(standard).unwrap(),
            vec!["gpt-4o".to_string(), "qwen3-32b".to_string()]
        );

        let alt = r#"{"models":[{"id":"llama3.3"},{"name":"qwen2.5:14b"},{"name":"llama3.3"},{"id":""}]}"#;
        assert_eq!(
            parse_openai_models_response(alt).unwrap(),
            vec!["llama3.3".to_string(), "qwen2.5:14b".to_string()]
        );

        let mixed = r#"{"data":[{"id":"m1"}],"models":[{"id":"m1"},{"name":"m2"}]}"#;
        assert_eq!(
            parse_openai_models_response(mixed).unwrap(),
            vec!["m1".to_string(), "m2".to_string()]
        );

        assert!(matches!(
            parse_openai_models_response("<html>not json</html>"),
            Err(LlmError::Parse(_))
        ));

        let base = serve_http_once("application/json", alt.to_string()).await;
        let http = HttpClient::new(Arc::new(AtomicBool::new(true))).unwrap();
        let mut drv = OpenAiCompatDriver::new(find_preset("custom_local"), None);
        drv.base_url_override = Some(base);
        let listed = drv.list_models(&http).await.unwrap();
        assert_eq!(
            listed,
            vec!["llama3.3".to_string(), "qwen2.5:14b".to_string()]
        );
    }
}

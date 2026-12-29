use std::time::Duration;

use async_trait::async_trait;
use futures_util::StreamExt;
use reqwest::header::{HeaderMap, HeaderValue, AUTHORIZATION, CONTENT_TYPE};
use serde::{Deserialize, Serialize};
use thiserror::Error;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use url::Url;

use crate::core::http::{HttpClient, HttpError};
#[cfg(test)]
use crate::core::types::{BlockType, ParseMode, ParseTier};
use crate::core::types::{
    CustomGatewayProtocol, ProviderOverride, ProviderProfile, ProviderProtocol, ReasoningLevel,
};
use crate::providers::ocr::{
    DocumentParser, OcrError, OcrRequest, VlmOcrDriver, GENERIC_VISION_PROFILE,
};
use std::collections::BTreeMap;

const FORBIDDEN_CUSTOM_HEADERS: [&str; 8] = [
    "host",
    "content-length",
    "transfer-encoding",
    "connection",
    "te",
    "upgrade",
    "keep-alive",
    "proxy-connection",
];

#[derive(Debug, Error)]
pub enum LlmError {
    #[error("HTTP 请求失败: {0}")]
    Http(#[from] HttpError),
    #[error("网络请求失败: {0}")]
    Reqwest(String),
    #[error("接口地址无效: {0}")]
    InvalidUrl(String),
    #[error("网关配置无效: {0}")]
    InvalidConfig(String),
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

fn parse_custom_headers(
    headers: &BTreeMap<String, String>,
) -> Result<Vec<(reqwest::header::HeaderName, HeaderValue)>, LlmError> {
    let mut seen = std::collections::HashSet::with_capacity(headers.len());
    let mut out = Vec::with_capacity(headers.len());
    for (raw_name, raw_val) in headers {
        let name = raw_name.trim();
        if name.is_empty() {
            return Err(LlmError::InvalidConfig("自定义请求头名称不能为空。".into()));
        }
        if name.bytes().any(|b| !(0x21..0x7f).contains(&b)) {
            return Err(LlmError::InvalidConfig(format!(
                "自定义请求头名称包含非法字符: {name}"
            )));
        }
        let lower = name.to_ascii_lowercase();
        if FORBIDDEN_CUSTOM_HEADERS.contains(&lower.as_str()) {
            return Err(LlmError::InvalidConfig(format!(
                "出于安全与协议规范限制，禁止覆盖请求头 {name}。"
            )));
        }
        if !seen.insert(lower) {
            return Err(LlmError::InvalidConfig(format!(
                "存在大小写重复的自定义请求头: {name}"
            )));
        }
        let hn = reqwest::header::HeaderName::from_bytes(name.as_bytes())
            .map_err(|_| LlmError::InvalidConfig(format!("自定义请求头名称不合法: {name}")))?;
        if raw_val.contains('\r') || raw_val.contains('\n') {
            return Err(LlmError::InvalidConfig(format!(
                "自定义请求头 {name} 的值不能包含换行符。"
            )));
        }
        let hv = HeaderValue::from_str(raw_val).map_err(|_| {
            LlmError::InvalidConfig(format!("自定义请求头 {name} 的值包含非法字符。"))
        })?;
        out.push((hn, hv));
    }
    Ok(out)
}

/// Validate user-configured custom HTTP headers for a provider override.
pub fn validate_custom_headers(headers: &BTreeMap<String, String>) -> Result<(), LlmError> {
    parse_custom_headers(headers).map(|_| ())
}

/// Normalize a user-supplied base URL by trimming whitespace and trailing slashes,
/// and stripping a known trailing OpenAI endpoint suffix (`/chat/completions`,
/// `/responses`, `/models`) once without blindly injecting `/v1`.
pub fn normalize_openai_base_url(raw: &str) -> String {
    let trimmed = raw.trim().trim_end_matches('/');
    for suffix in ["/chat/completions", "/responses", "/models"] {
        if let Some(stripped) = trimmed.strip_suffix(suffix) {
            return stripped.trim_end_matches('/').to_string();
        }
    }
    trimmed.to_string()
}

/// Recursively merge `extra` keys into `target` (deep-merging JSON objects and
/// replacing scalars/arrays), keeping `stream` and non-empty `model` authoritative.
pub fn merge_extra_body(
    target: &mut serde_json::Value,
    extra: Option<&serde_json::Map<String, serde_json::Value>>,
    authoritative_model: &str,
    authoritative_stream: bool,
) {
    if let Some(extra_map) = extra {
        if let Some(dst_map) = target.as_object_mut() {
            deep_merge_json_map(dst_map, extra_map);
        }
    }
    if let Some(dst_map) = target.as_object_mut() {
        dst_map.insert(
            "stream".to_string(),
            serde_json::Value::Bool(authoritative_stream),
        );
        if !authoritative_model.trim().is_empty() {
            dst_map.insert(
                "model".to_string(),
                serde_json::Value::String(authoritative_model.to_string()),
            );
        }
    }
}

fn deep_merge_json_map(
    dst: &mut serde_json::Map<String, serde_json::Value>,
    src: &serde_json::Map<String, serde_json::Value>,
) {
    for (k, v) in src {
        match (dst.get_mut(k), v) {
            (Some(serde_json::Value::Object(dst_obj)), serde_json::Value::Object(src_obj)) => {
                deep_merge_json_map(dst_obj, src_obj);
            }
            _ => {
                dst.insert(k.clone(), v.clone());
            }
        }
    }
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_level: Option<ReasoningLevel>,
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
            reasoning_level: None,
            stream: false,
        }
    }
}

/// Resolve the effective [`ReasoningLevel`] combining per-request [`ThinkingMode`] with an
/// optional [`ProviderOverride`].
///
/// Strict invariant: returns `None` whenever `override_cfg.reasoning_level` is `None`,
/// guaranteeing zero wire payload injection for providers that do not configure a level.
pub fn resolve_effective_reasoning_level(
    thinking: ThinkingMode,
    override_cfg: Option<&ProviderOverride>,
) -> Option<ReasoningLevel> {
    let configured = override_cfg.and_then(|o| o.reasoning_level)?;
    Some(match thinking {
        ThinkingMode::Default => configured,
        ThinkingMode::Disabled => ReasoningLevel::Off,
        ThinkingMode::Enabled => {
            if configured == ReasoningLevel::Off {
                ReasoningLevel::High
            } else {
                configured
            }
        }
    })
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

pub fn is_glm_rejecting_thinking_disabled(provider: &ProviderProfile, model: &str) -> bool {
    if !provider.rejects_thinking_disabled {
        return false;
    }
    let lower = model.to_ascii_lowercase();
    let Some((_, rest)) = lower.split_once("glm-") else {
        return false;
    };
    let end = rest
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(rest.len());
    let Ok(major) = rest[..end].parse::<u32>() else {
        return false;
    };
    if major != 5 {
        return major > 5;
    }
    rest[end..]
        .strip_prefix('.')
        .and_then(|m| {
            let me = m.find(|c: char| !c.is_ascii_digit()).unwrap_or(m.len());
            m[..me].parse::<u32>().ok()
        })
        .is_some_and(|minor| minor >= 3)
}

fn content_part_json(
    part: &ContentPart,
    text_type: &str,
    img_type: &str,
    anthropic: bool,
) -> serde_json::Value {
    match part {
        ContentPart::Text { text } => serde_json::json!({ "type": text_type, "text": text }),
        ContentPart::ImageBase64 { media_type, data } if anthropic => serde_json::json!({
            "type": "image",
            "source": { "type": "base64", "media_type": media_type, "data": data },
        }),
        ContentPart::ImageBase64 { media_type, data } if img_type == "input_image" => {
            serde_json::json!({
                "type": img_type,
                "image_url": format!("data:{media_type};base64,{data}"),
            })
        }
        ContentPart::ImageBase64 { media_type, data } => serde_json::json!({
            "type": img_type,
            "image_url": { "url": format!("data:{media_type};base64,{data}") },
        }),
    }
}

fn role_str(role: &ChatRole) -> &'static str {
    match role {
        ChatRole::System => "system",
        ChatRole::User => "user",
        ChatRole::Assistant => "assistant",
    }
}

/// Build an OpenAI-compatible chat payload applying GLM guards and OpenRouter pinning.
pub fn build_openai_chat_payload(
    provider: &ProviderProfile,
    req: &ChatRequest,
) -> Result<serde_json::Value, LlmError> {
    if (req.thinking == ThinkingMode::Disabled || req.reasoning_level == Some(ReasoningLevel::Off))
        && is_glm_rejecting_thinking_disabled(provider, &req.model)
    {
        return Err(LlmError::UnsupportedThinkingConfig(format!(
            "模型 {} 不接受 thinking.type=\"disabled\"，请改为 default/enabled 并按需开启 clear_thinking。",
            req.model
        )));
    }
    let messages: Vec<_> = req
        .messages
        .iter()
        .map(|m| {
            let content = if m
                .content
                .iter()
                .any(|p| matches!(p, ContentPart::ImageBase64 { .. }))
            {
                serde_json::Value::Array(
                    m.content
                        .iter()
                        .map(|p| content_part_json(p, "text", "image_url", false))
                        .collect(),
                )
            } else {
                serde_json::Value::String(m.joined_text())
            };
            serde_json::json!({ "role": role_str(&m.role), "content": content })
        })
        .collect();
    let mut body =
        serde_json::json!({ "model": req.model, "messages": messages, "stream": req.stream });
    if let Some(t) = req.temperature {
        body["temperature"] = serde_json::json!(t);
    }
    if let Some(mt) = req.max_tokens {
        body["max_tokens"] = serde_json::json!(mt);
    }
    if provider.supports_clear_thinking {
        let t_type = if req.thinking == ThinkingMode::Disabled {
            "disabled"
        } else {
            "enabled"
        };
        body["thinking"] = serde_json::json!({ "type": t_type, "clear_thinking": req.clear_thinking.unwrap_or(true) });
    } else if req.reasoning_level.is_none() && req.thinking != ThinkingMode::Default {
        let t_type = if req.thinking == ThinkingMode::Disabled {
            "disabled"
        } else {
            "enabled"
        };
        body["thinking"] = serde_json::json!({ "type": t_type });
    }
    if let Some(level) = req.reasoning_level {
        body["reasoning_effort"] = serde_json::json!(level.as_effort_str());
        body["chat_template_kwargs"] =
            serde_json::json!({ "enable_thinking": level != ReasoningLevel::Off });
    }
    if provider.supports_provider_pin {
        let order: Vec<&str> = req
            .provider_pin
            .as_deref()
            .into_iter()
            .flat_map(|s| s.split(','))
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .collect();
        if !order.is_empty() {
            body["provider"] = serde_json::json!({ "order": order, "allow_fallbacks": false });
        }
    }
    Ok(body)
}

/// Build an OpenAI Responses API payload (`/responses`) keeping `stream` and `model` authoritative.
pub fn build_openai_responses_payload(
    req: &ChatRequest,
    extra_body: Option<&serde_json::Map<String, serde_json::Value>>,
) -> serde_json::Value {
    let (mut instructions, mut input) = (Vec::new(), Vec::new());
    for m in &req.messages {
        match m.role {
            ChatRole::System => {
                let text = m.joined_text();
                if !text.trim().is_empty() {
                    instructions.push(text);
                }
            }
            ChatRole::User => {
                let content: Vec<_> = m
                    .content
                    .iter()
                    .map(|p| content_part_json(p, "input_text", "input_image", false))
                    .collect();
                input.push(serde_json::json!({ "role": "user", "content": content }));
            }
            ChatRole::Assistant => {
                let content: Vec<_> = m
                    .content
                    .iter()
                    .filter_map(|p| match p {
                        ContentPart::Text { text } => {
                            Some(serde_json::json!({ "type": "output_text", "text": text }))
                        }
                        ContentPart::ImageBase64 { .. } => None,
                    })
                    .collect();
                input.push(serde_json::json!({ "role": "assistant", "content": content }));
            }
        }
    }
    let mut body = serde_json::json!({ "model": req.model, "input": input, "stream": req.stream });
    if !instructions.is_empty() {
        body["instructions"] = serde_json::Value::String(instructions.join("\n\n"));
    }
    if let Some(t) = req.temperature {
        body["temperature"] = serde_json::json!(t);
    }
    if let Some(mt) = req.max_tokens {
        body["max_output_tokens"] = serde_json::json!(mt);
    }
    if let Some(level) = req.reasoning_level {
        body["reasoning"] = serde_json::json!({ "effort": level.as_effort_str() });
    }
    merge_extra_body(&mut body, extra_body, &req.model, req.stream);
    body
}

fn build_headers(
    api_key: Option<&str>,
    extra: &BTreeMap<String, String>,
    anthropic: bool,
) -> Result<HeaderMap, LlmError> {
    let mut h = HeaderMap::new();
    h.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
    if anthropic {
        h.insert("anthropic-version", HeaderValue::from_static("2023-06-01"));
    }
    if let Some(key) = api_key.map(str::trim).filter(|s| !s.is_empty()) {
        let raw = if anthropic {
            key.to_string()
        } else {
            format!("Bearer {key}")
        };
        let val = HeaderValue::from_str(&raw)
            .map_err(|_| LlmError::InvalidConfig("API Key 包含非法请求头字符。".into()))?;
        if anthropic {
            h.insert("x-api-key", val);
        } else {
            h.insert(AUTHORIZATION, val);
        }
    }
    for (n, v) in parse_custom_headers(extra)? {
        h.insert(n, v);
    }
    Ok(h)
}

fn resolve_base<'a>(override_opt: Option<&'a str>, default_url: &'a str) -> &'a str {
    override_opt
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(default_url)
}

struct SseState {
    content: String,
    reasoning: String,
    finish_reason: Option<String>,
    sent_done: bool,
    model: String,
}

fn parse_json(text: &str) -> Result<serde_json::Value, LlmError> {
    serde_json::from_str(text).map_err(|e| LlmError::Parse(e.to_string()))
}

fn push_delta(evts: &mut Vec<StreamEvent>, full: &mut String, text: &str, reasoning: bool) {
    if text.is_empty() {
        return;
    }
    full.push_str(text);
    evts.push(if reasoning {
        StreamEvent::ReasoningDelta { text: text.into() }
    } else {
        StreamEvent::Delta { text: text.into() }
    });
}

fn parse_sse_frame(
    mode: u8,
    frame: SseFrame,
    st: &mut SseState,
) -> Result<Vec<StreamEvent>, LlmError> {
    let mut evts = Vec::new();
    if mode != 2 && frame.data == "[DONE]" {
        let fr = st
            .finish_reason
            .clone()
            .or_else(|| (mode == 1).then(|| "completed".into()));
        evts.push(StreamEvent::Done { finish_reason: fr });
        st.sent_done = true;
        return Ok(evts);
    }
    let Ok(val) = serde_json::from_str::<serde_json::Value>(&frame.data) else {
        return Ok(evts);
    };
    let err_msg = |fallback: &str| {
        val["error"]["message"]
            .as_str()
            .or_else(|| val["response"]["error"]["message"].as_str())
            .or_else(|| val["message"].as_str())
            .unwrap_or(fallback)
            .to_string()
    };
    match mode {
        0 => {
            if let Some(m) = val
                .get("error")
                .and_then(|e| e.get("message"))
                .and_then(|m| m.as_str())
            {
                return Err(LlmError::EmptyContent(m.into()));
            }
            let ch = &val["choices"][0];
            if let Some(fr) = ch["finish_reason"].as_str() {
                st.finish_reason = Some(fr.into());
            }
            if let Some(r) = ch["delta"]["reasoning_content"].as_str() {
                push_delta(&mut evts, &mut st.reasoning, r, true);
            }
            if let Some(c) = ch["delta"]["content"].as_str() {
                push_delta(&mut evts, &mut st.content, c, false);
            }
        }
        1 => match val
            .get("type")
            .and_then(|v| v.as_str())
            .or(frame.event.as_deref())
        {
            Some("response.output_text.delta") => {
                if let Some(d) = val["delta"].as_str() {
                    push_delta(&mut evts, &mut st.content, d, false);
                }
            }
            Some(
                "response.reasoning_summary_text.delta"
                | "response.reasoning_text.delta"
                | "response.reasoning.delta",
            ) => {
                if let Some(d) = val["delta"].as_str() {
                    push_delta(&mut evts, &mut st.reasoning, d, true);
                }
            }
            Some("response.output_text.done") if st.content.is_empty() => {
                if let Some(t) = val["text"].as_str() {
                    push_delta(&mut evts, &mut st.content, t, false);
                }
            }
            Some("response.completed") => {
                if let Some(ro) = val.get("response") {
                    if let Some(m) = ro["model"].as_str() {
                        st.model = m.into();
                    }
                    let (ft, fr) = extract_responses_text_and_reasoning(ro);
                    if st.content.is_empty() {
                        push_delta(&mut evts, &mut st.content, &ft, false);
                    }
                    if st.reasoning.is_empty() {
                        push_delta(&mut evts, &mut st.reasoning, &fr, true);
                    }
                }
                st.finish_reason = Some("completed".into());
                evts.push(StreamEvent::Done {
                    finish_reason: st.finish_reason.clone(),
                });
                st.sent_done = true;
            }
            Some("response.failed" | "error") => {
                return Err(LlmError::EmptyContent(err_msg("Responses 流式响应失败")));
            }
            _ => {}
        },
        _ => match val["type"].as_str() {
            Some("content_block_delta") => {
                if let Some(t) = val["delta"]["text"].as_str() {
                    push_delta(&mut evts, &mut st.content, t, false);
                }
                if let Some(t) = val["delta"]["thinking"].as_str() {
                    push_delta(&mut evts, &mut st.reasoning, t, true);
                }
            }
            Some("message_stop") => {
                evts.push(StreamEvent::Done {
                    finish_reason: Some("end_turn".into()),
                });
                st.sent_done = true;
            }
            Some("error") => {
                return Err(LlmError::EmptyContent(err_msg("Anthropic SSE 错误")));
            }
            _ => {}
        },
    }
    Ok(evts)
}

async fn run_sse_chat(
    http: &HttpClient,
    url: &Url,
    headers: HeaderMap,
    payload: &serde_json::Value,
    tx: &mpsc::Sender<StreamEvent>,
    cancel: &CancellationToken,
    spec: (String, &'static str, u8),
) -> Result<ChatResponse, LlmError> {
    let (model, empty_msg, mode) = spec;
    let resp = match send_checked_request(
        http,
        reqwest::Method::POST,
        url,
        headers,
        Duration::from_secs(180),
        Some(payload),
        Some(cancel),
    )
    .await
    {
        Ok(r) => r,
        Err(e @ LlmError::ApiStatus { .. }) => {
            let _ = tx
                .send(StreamEvent::Error {
                    message: e.to_string(),
                })
                .await;
            return Err(e);
        }
        Err(e) => return Err(e),
    };
    let mut reader = SseLineReader::new(resp.bytes_stream());
    let mut st = SseState {
        content: String::new(),
        reasoning: String::new(),
        finish_reason: None,
        sent_done: false,
        model,
    };
    while let Some(frame) = reader.next_frame(cancel).await? {
        let evts = match parse_sse_frame(mode, frame, &mut st) {
            Ok(e) => e,
            Err(e) => {
                let _ = tx
                    .send(StreamEvent::Error {
                        message: e.to_string(),
                    })
                    .await;
                return Err(e);
            }
        };
        for evt in evts {
            let _ = tx.send(evt).await;
        }
        if st.sent_done {
            break;
        }
    }
    if st.content.is_empty() {
        return Err(LlmError::EmptyContent(empty_msg.into()));
    }
    if !st.sent_done {
        let _ = tx
            .send(StreamEvent::Done {
                finish_reason: st.finish_reason,
            })
            .await;
    }
    Ok(ChatResponse {
        content: st.content,
        reasoning_content: (!st.reasoning.is_empty()).then_some(st.reasoning),
        model: st.model,
        prompt_tokens: None,
        completion_tokens: None,
    })
}

fn usage_token(val: &serde_json::Value, key: &str) -> Option<u32> {
    val["usage"][key].as_u64().map(|n| n as u32)
}

async fn send_checked_request(
    http: &HttpClient,
    method: reqwest::Method,
    url: &Url,
    headers: HeaderMap,
    timeout: Duration,
    payload: Option<&serde_json::Value>,
    cancel: Option<&CancellationToken>,
) -> Result<reqwest::Response, LlmError> {
    let mut builder = http
        .request(method, url.as_str())?
        .headers(headers)
        .timeout(timeout);
    if let Some(body) = payload {
        builder = builder.json(body);
    }
    let resp = match cancel {
        Some(tok) => tokio::select! {
            _ = tok.cancelled() => return Err(LlmError::Canceled),
            res = builder.send() => res?,
        },
        None => builder.send().await?,
    };
    if !resp.status().is_success() {
        let status = resp.status().as_u16();
        let body = resp.text().await.unwrap_or_default();
        return Err(LlmError::ApiStatus {
            status,
            body: truncate_err(&body),
        });
    }
    Ok(resp)
}

async fn send_json_text(
    http: &HttpClient,
    method: reqwest::Method,
    url: &Url,
    headers: HeaderMap,
    timeout: Duration,
    payload: Option<&serde_json::Value>,
    cancel: Option<&CancellationToken>,
) -> Result<String, LlmError> {
    send_checked_request(http, method, url, headers, timeout, payload, cancel)
        .await?
        .text()
        .await
        .map_err(|e| LlmError::Reqwest(e.to_string()))
}

fn parse_model_ids(text: &str) -> Result<Vec<String>, LlmError> {
    let val = parse_json(text)?;
    let mut seen = std::collections::HashSet::new();
    Ok(val
        .get("data")
        .or_else(|| val.get("models"))
        .and_then(|v| v.as_array())
        .into_iter()
        .flatten()
        .filter_map(|it| {
            it.get("id")
                .or_else(|| it.get("name"))
                .and_then(|v| v.as_str())
                .map(str::trim)
        })
        .filter(|s| !s.is_empty() && seen.insert((*s).to_string()))
        .map(str::to_string)
        .collect())
}

/// Extract text and optional reasoning text from a Responses API JSON object
/// (either a top-level non-streaming response or the nested `"response"` inside a
/// `response.completed` SSE frame).
fn extract_responses_text_and_reasoning(val: &serde_json::Value) -> (String, String) {
    let mut text = val
        .get("output_text")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_default();
    let mut reasoning = String::new();

    if let Some(output_arr) = val.get("output").and_then(|v| v.as_array()) {
        let collect_text = text.is_empty();
        for item in output_arr {
            if item.get("type").and_then(|v| v.as_str()) == Some("reasoning") {
                for key in ["summary", "content"] {
                    if let Some(arr) = item.get(key).and_then(|v| v.as_array()) {
                        for entry in arr {
                            if let Some(t) = entry.get("text").and_then(|v| v.as_str()) {
                                reasoning.push_str(t);
                            }
                        }
                    }
                }
                continue;
            }
            if collect_text {
                if let Some(content) = item.get("content").and_then(|v| v.as_array()) {
                    for part in content {
                        let part_type = part.get("type").and_then(|v| v.as_str()).unwrap_or("");
                        if matches!(part_type, "output_text" | "text") {
                            if let Some(t) = part.get("text").and_then(|v| v.as_str()) {
                                text.push_str(t);
                            }
                        }
                    }
                }
            }
        }
    }

    (text, reasoning)
}

/// Parse non-streaming OpenAI Responses API JSON (`output_text` or `output[].content[]`).
pub fn parse_openai_responses_response(
    text: &str,
    fallback_model: &str,
) -> Result<ChatResponse, LlmError> {
    let val: serde_json::Value =
        serde_json::from_str(text).map_err(|e| LlmError::Parse(e.to_string()))?;
    if let Some(err) = val.get("error").filter(|v| !v.is_null()) {
        let msg = err
            .get("message")
            .and_then(|v| v.as_str())
            .or_else(|| err.as_str())
            .unwrap_or("供应商返回错误对象");
        return Err(LlmError::EmptyContent(msg.to_string()));
    }
    if val.get("status").and_then(|v| v.as_str()) == Some("failed") {
        let msg = val
            .get("incomplete_details")
            .and_then(|d| d.get("reason"))
            .and_then(|v| v.as_str())
            .unwrap_or("Responses 请求执行失败");
        return Err(LlmError::EmptyContent(msg.to_string()));
    }

    let (content, reasoning) = extract_responses_text_and_reasoning(&val);
    if content.is_empty() {
        return Err(LlmError::EmptyContent(
            "Responses 响应未返回有效文本内容。".into(),
        ));
    }

    let model = val
        .get("model")
        .and_then(|v| v.as_str())
        .unwrap_or(fallback_model)
        .to_string();

    Ok(ChatResponse {
        content,
        reasoning_content: (!reasoning.is_empty()).then_some(reasoning),
        model,
        prompt_tokens: usage_token(&val, "input_tokens"),
        completion_tokens: usage_token(&val, "output_tokens"),
    })
}

/// OpenAI-compatible HTTP/SSE driver covering CN/US providers plus local `oMLX`,
/// `llama.cpp`, `mlx-lm`, `Ollama`, and `custom_local` (Chat Completions & Responses).
pub struct OpenAiCompatDriver {
    pub profile: ProviderProfile,
    pub api_key: Option<String>,
    pub base_url_override: Option<String>,
    pub api_protocol: CustomGatewayProtocol,
    pub extra_headers: BTreeMap<String, String>,
    pub extra_body: Option<serde_json::Map<String, serde_json::Value>>,
}

impl OpenAiCompatDriver {
    pub fn new(profile: ProviderProfile, api_key: Option<String>) -> Self {
        Self {
            profile,
            api_key,
            base_url_override: None,
            api_protocol: CustomGatewayProtocol::ChatCompletions,
            extra_headers: BTreeMap::new(),
            extra_body: None,
        }
    }

    pub fn effective_base_url(&self) -> String {
        normalize_openai_base_url(resolve_base(
            self.base_url_override.as_deref(),
            &self.profile.base_url,
        ))
    }

    fn endpoint(&self, path: &str) -> Result<Url, LlmError> {
        let full = format!(
            "{}/{}",
            self.effective_base_url(),
            path.trim_start_matches('/')
        );
        Url::parse(&full).map_err(|e| LlmError::InvalidUrl(format!("{full}: {e}")))
    }

    fn headers(&self) -> Result<HeaderMap, LlmError> {
        build_headers(self.api_key.as_deref(), &self.extra_headers, false)
    }

    fn build_request_url_and_payload(
        &self,
        req: &ChatRequest,
    ) -> Result<(Url, serde_json::Value), LlmError> {
        match self.api_protocol {
            CustomGatewayProtocol::ChatCompletions => {
                let mut body = build_openai_chat_payload(&self.profile, req)?;
                merge_extra_body(&mut body, self.extra_body.as_ref(), &req.model, req.stream);
                Ok((self.endpoint("chat/completions")?, body))
            }
            CustomGatewayProtocol::Responses => Ok((
                self.endpoint("responses")?,
                build_openai_responses_payload(req, self.extra_body.as_ref()),
            )),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct SseFrame {
    event: Option<String>,
    data: String,
}

/// Shared WHATWG-compliant SSE framer preserving multi-byte UTF-8 across chunks,
/// tracking per-frame `event:` headers, accumulating consecutive multi-line `data:`
/// fields joined with `\n`, ignoring `:` comments, and flushing trailing frames at EOF.
struct SseLineReader<S> {
    stream: S,
    buf: Vec<u8>,
    eof: bool,
    pending_event: Option<String>,
    pending_data: Vec<String>,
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
            pending_event: None,
            pending_data: Vec::new(),
        }
    }

    fn take_pending_frame(&mut self) -> Option<SseFrame> {
        if self.pending_data.is_empty() {
            self.pending_event = None;
            return None;
        }
        let data = std::mem::take(&mut self.pending_data).join("\n");
        let event = self.pending_event.take();
        Some(SseFrame { event, data })
    }

    fn process_line(&mut self, raw_line: &[u8]) -> Option<SseFrame> {
        let stripped = raw_line.strip_suffix(b"\n").unwrap_or(raw_line);
        let stripped = stripped.strip_suffix(b"\r").unwrap_or(stripped);
        let line = String::from_utf8_lossy(stripped);
        if line.is_empty() {
            return self.take_pending_frame();
        }
        if line.starts_with(':') {
            return None;
        }
        if let Some(evt) = line.strip_prefix("event:") {
            let trimmed = evt.trim();
            self.pending_event = (!trimmed.is_empty()).then(|| trimmed.to_string());
            return None;
        }
        if let Some(data) = line.strip_prefix("data:") {
            // WHATWG SSE spec strips at most one leading ASCII space after `data:`.
            let payload = data.strip_prefix(' ').unwrap_or(data);
            self.pending_data.push(payload.to_string());
            return None;
        }
        None
    }

    async fn next_frame(
        &mut self,
        cancel: &CancellationToken,
    ) -> Result<Option<SseFrame>, LlmError> {
        loop {
            if let Some(pos) = self.buf.iter().position(|&b| b == b'\n') {
                let raw_line: Vec<u8> = self.buf.drain(..=pos).collect();
                if let Some(frame) = self.process_line(&raw_line) {
                    return Ok(Some(frame));
                }
                continue;
            }
            if self.eof {
                if !self.buf.is_empty() {
                    let raw_line = std::mem::take(&mut self.buf);
                    if let Some(frame) = self.process_line(&raw_line) {
                        return Ok(Some(frame));
                    }
                }
                return Ok(self.take_pending_frame());
            }
            match tokio::select! {
                _ = cancel.cancelled() => return Err(LlmError::Canceled),
                c = self.stream.next() => c,
            } {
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
        let text = send_json_text(
            http,
            reqwest::Method::POST,
            &url,
            self.headers()?,
            Duration::from_secs(120),
            Some(&payload),
            Some(&cancel),
        )
        .await?;
        match self.api_protocol {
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
        let mode = u8::from(matches!(
            self.api_protocol,
            CustomGatewayProtocol::Responses
        ));
        run_sse_chat(
            http,
            &url,
            self.headers()?,
            &payload,
            &tx,
            &cancel,
            (req.model, "流式响应未返回有效文本内容。", mode),
        )
        .await
    }

    async fn list_models(&self, http: &HttpClient) -> Result<Vec<String>, LlmError> {
        let text = send_json_text(
            http,
            reqwest::Method::GET,
            &self.endpoint("models")?,
            self.headers()?,
            Duration::from_secs(20),
            None,
            None,
        )
        .await?;
        parse_model_ids(&text)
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
        let payload = serde_json::json!({ "model": model, "input": inputs });
        let text = send_json_text(
            http,
            reqwest::Method::POST,
            &self.endpoint("embeddings")?,
            self.headers()?,
            Duration::from_secs(60),
            Some(&payload),
            None,
        )
        .await?;
        let val = parse_json(&text)?;
        let arr = val["data"]
            .as_array()
            .ok_or_else(|| LlmError::Parse("缺少 data 数组".into()))?;
        if arr.len() != inputs.len() {
            return Err(LlmError::Parse(format!(
                "embeddings 返回数量 {} 与输入 {} 不一致",
                arr.len(),
                inputs.len()
            )));
        }
        let mut expected_dim = None;
        let mut items = Vec::with_capacity(arr.len());
        for (i, item) in arr.iter().enumerate() {
            let emb = item["embedding"]
                .as_array()
                .ok_or_else(|| LlmError::Parse("缺少 embedding 数组".into()))?;
            let vec_f32: Vec<f32> = emb
                .iter()
                .map(|x| {
                    let f = x
                        .as_f64()
                        .ok_or_else(|| LlmError::Parse("embedding 包含非数值元素".into()))?;
                    f.is_finite()
                        .then_some(f as f32)
                        .ok_or_else(|| LlmError::Parse("embedding 包含非有限浮点数".into()))
                })
                .collect::<Result<_, _>>()?;
            if vec_f32.is_empty() {
                return Err(LlmError::Parse("embedding 向量为空".into()));
            }
            if let Some(dim) = expected_dim.filter(|&d| vec_f32.len() != d) {
                return Err(LlmError::Parse(format!(
                    "embedding 维度不一致: {} != {dim}",
                    vec_f32.len()
                )));
            }
            expected_dim.get_or_insert(vec_f32.len());
            items.push((item["index"].as_u64().unwrap_or(i as u64) as usize, vec_f32));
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
        let has_ov = self
            .base_url_override
            .as_deref()
            .is_some_and(|s| !s.trim().is_empty());
        let url = if !has_ov
            && self
                .profile
                .rerank_url
                .as_deref()
                .is_some_and(|s| !s.is_empty())
        {
            Url::parse(self.profile.rerank_url.as_deref().unwrap())
                .map_err(|e| LlmError::InvalidUrl(e.to_string()))?
        } else if self.profile.id.contains("dashscope") || self.profile.id.contains("qwen") {
            let root = self.effective_base_url();
            Url::parse(&format!(
                "{}/compatible-api/v1/reranks",
                root.trim_end_matches("/compatible-mode/v1")
            ))
            .map_err(|e| LlmError::InvalidUrl(e.to_string()))?
        } else {
            self.endpoint("rerank")?
        };
        let top_key = if self.profile.id.contains("voyage") {
            "top_k"
        } else {
            "top_n"
        };
        let payload = serde_json::json!({ "model": model, "query": query, "documents": documents, top_key: top_n });
        let text = send_json_text(
            http,
            reqwest::Method::POST,
            &url,
            self.headers()?,
            Duration::from_secs(30),
            Some(&payload),
            None,
        )
        .await?;
        parse_rerank_response(&text)
    }
}

/// Parse OpenAI chat JSON; treats HTTP 200 `content: null` or embedded `error` as errors.
pub fn parse_openai_chat_response(
    text: &str,
    fallback_model: &str,
) -> Result<ChatResponse, LlmError> {
    let val = parse_json(text)?;
    if let Some(err) = val.get("error") {
        return Err(LlmError::EmptyContent(
            err["message"]
                .as_str()
                .unwrap_or("供应商返回错误对象")
                .into(),
        ));
    }
    let msg = &val["choices"]
        .as_array()
        .and_then(|a| a.first())
        .ok_or_else(|| LlmError::EmptyContent("响应缺少 choices[0]".into()))?["message"];
    let content = match msg.get("content") {
        Some(serde_json::Value::String(s)) if !s.is_empty() => s.clone(),
        Some(serde_json::Value::Null) | None => {
            return Err(LlmError::EmptyContent(
                "响应 content 为 null（常见于上游限流或模型拒绝）".into(),
            ))
        }
        _ => return Err(LlmError::EmptyContent("响应 content 为空".into())),
    };
    Ok(ChatResponse {
        content,
        reasoning_content: msg["reasoning_content"]
            .as_str()
            .filter(|s| !s.is_empty())
            .map(str::to_string),
        model: val["model"].as_str().unwrap_or(fallback_model).into(),
        prompt_tokens: usage_token(&val, "prompt_tokens"),
        completion_tokens: usage_token(&val, "completion_tokens"),
    })
}

/// Normalize SiliconFlow/Jina/Cohere (`results[]`) and Voyage (`data[]`) rerank JSON.
pub fn parse_rerank_response(text: &str) -> Result<Vec<RerankItem>, LlmError> {
    let val = parse_json(text)?;
    let arr = val
        .get("results")
        .or_else(|| val.get("data"))
        .and_then(|v| v.as_array())
        .ok_or_else(|| LlmError::Parse("rerank 响应缺少 results/data 数组".into()))?;
    let mut items: Vec<RerankItem> = arr
        .iter()
        .map(|e| {
            Ok(RerankItem {
                index: e["index"]
                    .as_u64()
                    .ok_or_else(|| LlmError::Parse("rerank 项缺少 index".into()))?
                    as usize,
                score: e
                    .get("relevance_score")
                    .or_else(|| e.get("score"))
                    .and_then(|v| v.as_f64())
                    .ok_or_else(|| LlmError::Parse("rerank 项缺少 score".into()))?
                    as f32,
            })
        })
        .collect::<Result<_, LlmError>>()?;
    items.sort_by(|a, b| b.score.total_cmp(&a.score));
    Ok(items)
}

/// Native Anthropic Messages API driver (`/v1/messages`).
pub struct AnthropicDriver {
    pub profile: ProviderProfile,
    pub api_key: Option<String>,
    pub base_url_override: Option<String>,
    pub extra_headers: BTreeMap<String, String>,
    pub extra_body: Option<serde_json::Map<String, serde_json::Value>>,
}

impl AnthropicDriver {
    pub fn new(profile: ProviderProfile, api_key: Option<String>) -> Self {
        Self {
            profile,
            api_key,
            base_url_override: None,
            extra_headers: BTreeMap::new(),
            extra_body: None,
        }
    }

    fn endpoint(&self, path: &str) -> Result<Url, LlmError> {
        let base = resolve_base(self.base_url_override.as_deref(), &self.profile.base_url)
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

    fn headers(&self) -> Result<HeaderMap, LlmError> {
        build_headers(self.api_key.as_deref(), &self.extra_headers, true)
    }

    fn build_payload(&self, req: &ChatRequest) -> serde_json::Value {
        let (mut system_parts, mut msgs) = (Vec::new(), Vec::new());
        for m in &req.messages {
            if m.role == ChatRole::System {
                system_parts.push(m.joined_text());
            } else {
                let blocks: Vec<_> = m
                    .content
                    .iter()
                    .map(|p| content_part_json(p, "text", "image", true))
                    .collect();
                msgs.push(serde_json::json!({ "role": role_str(&m.role), "content": blocks }));
            }
        }
        let mut max_tokens = req.max_tokens.unwrap_or(2048);
        if req.thinking == ThinkingMode::Enabled && max_tokens <= 1024 {
            max_tokens = 2048;
        }
        let mut body = serde_json::json!({ "model": req.model, "max_tokens": max_tokens, "messages": msgs, "stream": req.stream });
        if !system_parts.is_empty() {
            body["system"] = serde_json::Value::String(system_parts.join("\n\n"));
        }
        if req.thinking == ThinkingMode::Enabled {
            let budget = (max_tokens / 2)
                .clamp(1024, 8192)
                .min(max_tokens.saturating_sub(1));
            body["thinking"] = serde_json::json!({ "type": "enabled", "budget_tokens": budget });
        } else {
            if req.thinking == ThinkingMode::Disabled {
                body["thinking"] = serde_json::json!({ "type": "disabled" });
            }
            if let Some(t) = req.temperature {
                body["temperature"] = serde_json::json!(t);
            }
        }
        merge_extra_body(&mut body, self.extra_body.as_ref(), &req.model, req.stream);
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
        let payload = self.build_payload(&req);
        let text = send_json_text(
            http,
            reqwest::Method::POST,
            &self.endpoint("messages")?,
            self.headers()?,
            Duration::from_secs(120),
            Some(&payload),
            Some(&cancel),
        )
        .await?;
        let val = parse_json(&text)?;
        let (mut content, mut reasoning) = (String::new(), String::new());
        for b in val["content"].as_array().into_iter().flatten() {
            match b["type"].as_str() {
                Some("text") => content.push_str(b["text"].as_str().unwrap_or("")),
                Some("thinking") => reasoning.push_str(b["thinking"].as_str().unwrap_or("")),
                _ => {}
            }
        }
        if content.is_empty() {
            return Err(LlmError::EmptyContent("Anthropic 响应未返回文本块".into()));
        }
        Ok(ChatResponse {
            content,
            reasoning_content: (!reasoning.is_empty()).then_some(reasoning),
            model: val["model"].as_str().unwrap_or(&req.model).into(),
            prompt_tokens: usage_token(&val, "input_tokens"),
            completion_tokens: usage_token(&val, "output_tokens"),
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
        let payload = self.build_payload(&req);
        run_sse_chat(
            http,
            &self.endpoint("messages")?,
            self.headers()?,
            &payload,
            &tx,
            &cancel,
            (req.model, "Anthropic 流式响应未返回文本内容", 2),
        )
        .await
    }

    async fn list_models(&self, http: &HttpClient) -> Result<Vec<String>, LlmError> {
        match send_json_text(
            http,
            reqwest::Method::GET,
            &self.endpoint("models")?,
            self.headers()?,
            Duration::from_secs(20),
            None,
            None,
        )
        .await
        {
            Ok(text) => parse_model_ids(&text),
            Err(LlmError::ApiStatus { .. }) => Ok(self.profile.default_models.clone()),
            Err(e) => Err(e),
        }
        .map(|m| {
            if m.is_empty() {
                self.profile.default_models.clone()
            } else {
                m
            }
        })
    }

    async fn embed(
        &self,
        _: &str,
        _: &[String],
        _: &HttpClient,
    ) -> Result<Vec<Vec<f32>>, LlmError> {
        Err(LlmError::UnsupportedThinkingConfig(
            "Anthropic Messages API 不提供原生 embeddings 接口。".into(),
        ))
    }

    async fn rerank(
        &self,
        _: &str,
        _: &str,
        _: &[String],
        _: usize,
        _: &HttpClient,
    ) -> Result<Vec<RerankItem>, LlmError> {
        Err(LlmError::UnsupportedThinkingConfig(
            "Anthropic Messages API 不提供原生 rerank 接口。".into(),
        ))
    }
}

pub fn build_llm_gateway_with_override(
    profile: ProviderProfile,
    api_key: Option<String>,
    ov: Option<&ProviderOverride>,
) -> Box<dyn LlmGateway> {
    let base_url_override = ov
        .and_then(|o| o.base_url.clone())
        .filter(|s| !s.trim().is_empty());
    let extra_headers = ov.map(|o| o.custom_headers.clone()).unwrap_or_default();
    let extra_body = ov.and_then(|o| o.extra_body.clone());
    match profile.protocol {
        ProviderProtocol::AnthropicMessages => Box::new(AnthropicDriver {
            profile,
            api_key,
            base_url_override,
            extra_headers,
            extra_body,
        }),
        _ => Box::new(OpenAiCompatDriver {
            profile,
            api_key,
            base_url_override,
            api_protocol: ov
                .and_then(|o| o.api_protocol)
                .unwrap_or(CustomGatewayProtocol::ChatCompletions),
            extra_headers,
            extra_body,
        }),
    }
}

pub struct VisionLlmOcrDriver {
    inner: VlmOcrDriver,
}

impl VisionLlmOcrDriver {
    pub fn new(
        gateway: Box<dyn LlmGateway>,
        model: impl Into<String>,
        engine_id: impl Into<String>,
    ) -> Self {
        Self {
            inner: VlmOcrDriver::from_gateway(GENERIC_VISION_PROFILE, gateway, model, engine_id),
        }
    }
}

#[async_trait]
impl DocumentParser for VisionLlmOcrDriver {
    fn id(&self) -> &str {
        self.inner.id()
    }
    async fn parse(
        &self,
        req: OcrRequest,
        http: &HttpClient,
        cancel: CancellationToken,
    ) -> Result<crate::core::types::ParsedDocument, OcrError> {
        self.inner.parse(req, http, cancel).await
    }
}

pub struct OverrideLlmGateway {
    pub inner: Box<dyn LlmGateway>,
    pub clear_thinking: Option<bool>,
    pub provider_pin: Option<String>,
    pub reasoning_level: Option<ReasoningLevel>,
}

impl OverrideLlmGateway {
    fn apply_overrides(&self, req: &mut ChatRequest) {
        req.clear_thinking = req.clear_thinking.or(self.clear_thinking);
        if req.provider_pin.is_none() {
            req.provider_pin = self.provider_pin.clone();
        }
        if req.reasoning_level.is_none() {
            let ov = ProviderOverride {
                reasoning_level: self.reasoning_level,
                ..Default::default()
            };
            req.reasoning_level = resolve_effective_reasoning_level(req.thinking, Some(&ov));
        }
    }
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
        self.apply_overrides(&mut req);
        self.inner.complete(req, http, cancel).await
    }
    async fn stream_chat(
        &self,
        mut req: ChatRequest,
        http: &HttpClient,
        tx: mpsc::Sender<StreamEvent>,
        cancel: CancellationToken,
    ) -> Result<ChatResponse, LlmError> {
        self.apply_overrides(&mut req);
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
        docs: &[String],
        top_n: usize,
        http: &HttpClient,
    ) -> Result<Vec<RerankItem>, LlmError> {
        self.inner.rerank(model, query, docs, top_n, http).await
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
        // Offline lock ON proves request hits loopback override, NOT public dashscope rerank_url!
        let http = HttpClient::new(Arc::new(AtomicBool::new(true))).unwrap();
        let mut drv = OpenAiCompatDriver::new(find_preset("dashscope"), Some("k".into()));
        drv.base_url_override = Some(override_base);
        let items = drv
            .rerank("qwen3.7-text-rerank", "q", &["doc".into()], 1, &http)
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
    async fn sse_handles_multiline_data_frames_split_utf8_chunks_and_responses_errors() {
        // 1. Multi-line JSON `data:` frame + comment line for ChatCompletions
        let chat_sse = concat!(
            ": keep-alive comment\n",
            "data: {\"choices\":[{\"delta\":{\n",
            "data: \"content\":\"多行聊天\"\n",
            "data: },\"finish_reason\":\"stop\"}]}\n\n",
            "data: [DONE]\n\n"
        )
        .to_string();
        let chat_base = serve_http_once("text/event-stream", chat_sse).await;
        let http = HttpClient::new(Arc::new(AtomicBool::new(true))).unwrap();
        let mut chat_drv = OpenAiCompatDriver::new(find_preset("omlx"), None);
        chat_drv.base_url_override = Some(chat_base);
        let (tx1, mut rx1) = mpsc::channel(8);
        let r1 = chat_drv
            .stream_chat(
                ChatRequest::simple("local", vec![ChatMessage::text(ChatRole::User, "test")]),
                &http,
                tx1,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(r1.content, "多行聊天");
        assert!(
            matches!(rx1.recv().await, Some(StreamEvent::Delta { ref text }) if text == "多行聊天")
        );
        assert!(matches!(rx1.recv().await, Some(StreamEvent::Done { .. })));

        // 2. Multi-line JSON `data:` frames + completed fallback ReasoningDelta for Responses
        let resp_sse = concat!(
            ": ping\n",
            "event: response.output_text.delta\n",
            "data: {\n",
            "data:   \"delta\": \"多行响应\"\n",
            "data: }\n\n",
            "event: response.completed\n",
            "data: {\n",
            "data:   \"response\": {\n",
            "data:     \"model\": \"resp-ml\",\n",
            "data:     \"output\": [{\"type\":\"reasoning\",\"summary\":[{\"text\":\"补发思考\"}]}]\n",
            "data:   }\n",
            "data: }\n\n"
        )
        .to_string();
        let resp_base = serve_http_once("text/event-stream", resp_sse).await;
        let mut resp_drv = OpenAiCompatDriver::new(find_preset("custom_local"), None);
        resp_drv.api_protocol = CustomGatewayProtocol::Responses;
        resp_drv.base_url_override = Some(resp_base);
        let (tx2, mut rx2) = mpsc::channel(8);
        let r2 = resp_drv
            .stream_chat(
                ChatRequest::simple("resp-ml", vec![ChatMessage::text(ChatRole::User, "test")]),
                &http,
                tx2,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(r2.content, "多行响应");
        assert_eq!(r2.reasoning_content.as_deref(), Some("补发思考"));
        let mut evts2 = Vec::new();
        while let Ok(e) = rx2.try_recv() {
            evts2.push(e);
        }
        assert!(evts2
            .iter()
            .any(|e| matches!(e, StreamEvent::Delta { text } if text == "多行响应")));
        assert!(evts2
            .iter()
            .any(|e| matches!(e, StreamEvent::ReasoningDelta { text } if text == "补发思考")));
        assert!(evts2.iter().any(
            |e| matches!(e, StreamEvent::Done { finish_reason: Some(r) } if r == "completed")
        ));

        // 3. Multi-byte UTF-8 character (`你` = 0xE4 0xBD 0xA0) split across two TCP chunks
        let utf8_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let utf8_addr = utf8_listener.local_addr().unwrap();
        let utf8_srv = tokio::spawn(async move {
            let (mut sock, _) = utf8_listener.accept().await.unwrap();
            let mut buf = [0u8; 4096];
            let _ = sock.read(&mut buf).await;
            let frame = b"event: response.output_text.delta\ndata: {\"delta\":\"\xE4\xBD\xA0\xE5\xA5\xBD\"}\n\n";
            // Split right inside the 3-byte UTF-8 sequence of `你` (after 0xE4).
            let split_idx = frame.iter().position(|&b| b == 0xE4).unwrap() + 1;
            let hdr = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                frame.len()
            );
            sock.write_all(hdr.as_bytes()).await.unwrap();
            sock.write_all(&frame[..split_idx]).await.unwrap();
            sock.flush().await.unwrap();
            tokio::time::sleep(Duration::from_millis(20)).await;
            sock.write_all(&frame[split_idx..]).await.unwrap();
            sock.flush().await.unwrap();
        });
        let mut utf8_drv = OpenAiCompatDriver::new(find_preset("custom_local"), None);
        utf8_drv.api_protocol = CustomGatewayProtocol::Responses;
        utf8_drv.base_url_override = Some(format!("http://{utf8_addr}"));
        let (tx3, _rx3) = mpsc::channel(8);
        let r3 = utf8_drv
            .stream_chat(
                ChatRequest::simple("resp-utf8", vec![ChatMessage::text(ChatRole::User, "test")]),
                &http,
                tx3,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        utf8_srv.await.unwrap();
        assert_eq!(r3.content, "你好");

        // 4. Responses SSE `response.failed` / `error` frame emits StreamEvent::Error and returns Err
        let fail_sse = concat!(
            "event: response.failed\n",
            "data: {\"response\":{\"error\":{\"message\":\"upstream quota exceeded\"}}}\n\n"
        )
        .to_string();
        let fail_base = serve_http_once("text/event-stream", fail_sse).await;
        let mut fail_drv = OpenAiCompatDriver::new(find_preset("custom_local"), None);
        fail_drv.api_protocol = CustomGatewayProtocol::Responses;
        fail_drv.base_url_override = Some(fail_base);
        let (tx4, mut rx4) = mpsc::channel(8);
        let err = fail_drv
            .stream_chat(
                ChatRequest::simple("resp-fail", vec![ChatMessage::text(ChatRole::User, "test")]),
                &http,
                tx4,
                CancellationToken::new(),
            )
            .await
            .unwrap_err();
        assert!(matches!(err, LlmError::EmptyContent(ref m) if m.contains("quota exceeded")));
        assert!(matches!(
            rx4.recv().await,
            Some(StreamEvent::Error { ref message }) if message.contains("quota exceeded")
        ));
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

    #[test]
    fn resolve_effective_reasoning_level_matrix_and_zero_injection_invariant() {
        let levels = [
            None,
            Some(ReasoningLevel::Off),
            Some(ReasoningLevel::Low),
            Some(ReasoningLevel::Medium),
            Some(ReasoningLevel::High),
            Some(ReasoningLevel::Xhigh),
            Some(ReasoningLevel::Max),
        ];
        let modes = [
            ThinkingMode::Default,
            ThinkingMode::Disabled,
            ThinkingMode::Enabled,
        ];

        for mode in modes {
            // Strict invariant: unconfigured override ALWAYS resolves to None
            assert_eq!(resolve_effective_reasoning_level(mode, None), None);
            let empty_ov = ProviderOverride::default();
            assert_eq!(
                resolve_effective_reasoning_level(mode, Some(&empty_ov)),
                None
            );

            for configured in levels {
                let ov = ProviderOverride {
                    reasoning_level: configured,
                    ..ProviderOverride::default()
                };
                let got = resolve_effective_reasoning_level(mode, Some(&ov));
                let expected = match (mode, configured) {
                    (_, None) => None,
                    (ThinkingMode::Default, Some(l)) => Some(l),
                    (ThinkingMode::Disabled, Some(_)) => Some(ReasoningLevel::Off),
                    (ThinkingMode::Enabled, Some(ReasoningLevel::Off)) => {
                        Some(ReasoningLevel::High)
                    }
                    (ThinkingMode::Enabled, Some(l)) => Some(l),
                };
                assert_eq!(got, expected, "mode={mode:?}, configured={configured:?}");
            }
        }

        // Verify zero payload injection when reasoning_level is None
        let local = find_preset("custom_local");
        let base_req =
            ChatRequest::simple("qwen3-8b", vec![ChatMessage::text(ChatRole::User, "hi")]);
        let chat_none = build_openai_chat_payload(&local, &base_req).unwrap();
        assert!(chat_none.get("reasoning_effort").is_none());
        assert!(chat_none.get("chat_template_kwargs").is_none());
        let resp_none = build_openai_responses_payload(&base_req, None);
        assert!(resp_none.get("reasoning").is_none());

        // Verify Off and all active levels on both Chat Completions and Responses payloads
        for (level, effort, enable_thinking) in [
            (ReasoningLevel::Off, "none", false),
            (ReasoningLevel::Low, "low", true),
            (ReasoningLevel::Medium, "medium", true),
            (ReasoningLevel::High, "high", true),
            (ReasoningLevel::Xhigh, "xhigh", true),
            (ReasoningLevel::Max, "max", true),
        ] {
            let mut req = base_req.clone();
            req.reasoning_level = Some(level);
            req.thinking = if level == ReasoningLevel::Off {
                ThinkingMode::Disabled
            } else {
                ThinkingMode::Enabled
            };

            let chat_body = build_openai_chat_payload(&local, &req).unwrap();
            assert_eq!(chat_body["reasoning_effort"], effort);
            assert_eq!(
                chat_body["chat_template_kwargs"]["enable_thinking"],
                enable_thinking
            );
            assert!(
                chat_body.get("thinking").is_none(),
                "custom_local with reasoning_level should not emit duplicate top-level thinking"
            );

            let resp_body = build_openai_responses_payload(&req, None);
            assert_eq!(resp_body["reasoning"]["effort"], effort);
        }

        // GLM guard still rejects reasoning_level = Off on GLM-5.3+
        let glm = find_preset("zhipu_glm");
        let mut glm_req =
            ChatRequest::simple("glm-5.4", vec![ChatMessage::text(ChatRole::User, "hi")]);
        glm_req.reasoning_level = Some(ReasoningLevel::Off);
        assert!(matches!(
            build_openai_chat_payload(&glm, &glm_req),
            Err(LlmError::UnsupportedThinkingConfig(_))
        ));
    }

    #[tokio::test]
    async fn anthropic_driver_honors_custom_headers_and_extra_body() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let srv = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 8192];
            let n = sock.read(&mut buf).await.unwrap();
            let raw = String::from_utf8_lossy(&buf[..n]).to_string();
            let lower = raw.to_ascii_lowercase();
            assert!(lower.contains("x-gateway-tenant: team-alpha"), "{raw}");
            let (_, body_str) = raw.split_once("\r\n\r\n").unwrap();
            let parsed: serde_json::Value = serde_json::from_str(body_str).unwrap();
            assert_eq!(parsed["model"], "claude-sonnet-5-6");
            assert_eq!(parsed["stream"], false);
            assert_eq!(parsed["top_k"], 40);
            assert_eq!(parsed["metadata"]["user_id"], "u-1");

            let resp_body = r#"{"model":"claude-sonnet-5-6","content":[{"type":"text","text":"anthropic-gw-ok"}]}"#;
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{resp_body}",
                resp_body.len()
            );
            let _ = sock.write_all(resp.as_bytes()).await;
        });

        let mut custom_headers = BTreeMap::new();
        custom_headers.insert("X-Gateway-Tenant".into(), "team-alpha".into());
        let mut extra_body = serde_json::Map::new();
        extra_body.insert("top_k".into(), serde_json::json!(40));
        extra_body.insert("metadata".into(), serde_json::json!({"user_id": "u-1"}));
        // Authoritative fields must not be spoofed by extra_body
        extra_body.insert("model".into(), serde_json::json!("spoofed"));
        extra_body.insert("stream".into(), serde_json::json!(true));

        let ov = ProviderOverride {
            base_url: Some(format!("http://{addr}")),
            custom_headers,
            extra_body: Some(extra_body),
            ..ProviderOverride::default()
        };
        let gw = build_llm_gateway_with_override(
            find_preset("anthropic"),
            Some("sk-ant-test".into()),
            Some(&ov),
        );
        let http = HttpClient::new(Arc::new(AtomicBool::new(true))).unwrap();
        let res = gw
            .complete(
                ChatRequest::simple(
                    "claude-sonnet-5-6",
                    vec![ChatMessage::text(ChatRole::User, "hello")],
                ),
                &http,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        srv.await.unwrap();
        assert_eq!(res.content, "anthropic-gw-ok");
    }
}

use std::collections::{BTreeMap, HashSet};
use std::time::Duration;

use async_trait::async_trait;
use futures_util::StreamExt;
use reqwest::header::{HeaderMap, HeaderName, HeaderValue, AUTHORIZATION, CONTENT_TYPE};
use reqwest::Method;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use thiserror::Error;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use url::Url;

use crate::core::http::{redact_reqwest_error, HttpClient, HttpError};
#[cfg(test)]
use crate::core::types::{BlockType, ParseMode, ParseTier};
use crate::core::types::{
    CustomGatewayProtocol, ProviderOverride, ProviderProfile, ProviderProtocol, ReasoningLevel,
};
use crate::providers::ocr::{
    DocumentParser, OcrError, OcrRequest, VlmOcrDriver, GENERIC_VISION_PROFILE,
};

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
) -> Result<Vec<(HeaderName, HeaderValue)>, LlmError> {
    let (mut seen, mut out) = (
        HashSet::with_capacity(headers.len()),
        Vec::with_capacity(headers.len()),
    );
    let bad = LlmError::InvalidConfig;
    for (rn, rv) in headers {
        let (n, l) = (rn.trim(), rn.trim().to_ascii_lowercase());
        let err = if n.is_empty() {
            Some("自定义请求头名称不能为空。".into())
        } else if n.bytes().any(|b| !(0x21..0x7f).contains(&b)) {
            Some(format!("自定义请求头名称包含非法字符: {n}"))
        } else if FORBIDDEN_CUSTOM_HEADERS.contains(&l.as_str()) {
            Some(format!("出于安全与协议规范限制，禁止覆盖请求头 {n}。"))
        } else if !seen.insert(l) {
            Some(format!("存在大小写重复的自定义请求头: {n}"))
        } else if rv.contains(['\r', '\n']) {
            Some(format!("自定义请求头 {n} 的值不能包含换行符。"))
        } else {
            None
        };
        if let Some(m) = err {
            return Err(bad(m));
        }
        let hn = HeaderName::from_bytes(n.as_bytes())
            .map_err(|_| bad(format!("自定义请求头名称不合法: {n}")))?;
        let mut hv = HeaderValue::from_str(rv)
            .map_err(|_| bad(format!("自定义请求头 {n} 的值包含非法字符。")))?;
        hv.set_sensitive(true);
        out.push((hn, hv));
    }
    Ok(out)
}
pub fn validate_custom_headers(headers: &BTreeMap<String, String>) -> Result<(), LlmError> {
    parse_custom_headers(headers).map(|_| ())
}
pub fn normalize_openai_base_url(raw: &str) -> String {
    let t = raw.trim().trim_end_matches('/');
    ["/chat/completions", "/responses", "/models"]
        .into_iter()
        .find_map(|s| t.strip_suffix(s))
        .map_or(t, |s| s.trim_end_matches('/'))
        .into()
}
pub fn merge_extra_body(
    target: &mut Value,
    extra: Option<&Map<String, Value>>,
    model: &str,
    stream: bool,
) {
    let Some(dst) = target.as_object_mut() else {
        return;
    };
    if let Some(src) = extra {
        deep_merge(dst, src);
    }
    dst.insert("stream".into(), Value::Bool(stream));
    if !model.trim().is_empty() {
        dst.insert("model".into(), Value::String(model.into()));
    }
}
fn deep_merge(dst: &mut Map<String, Value>, src: &Map<String, Value>) {
    for (k, v) in src {
        match (dst.get_mut(k), v) {
            (Some(Value::Object(d)), Value::Object(s)) => deep_merge(d, s),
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
        self.content
            .iter()
            .filter_map(|p| match p {
                ContentPart::Text { text } => Some(text.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n")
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

/// Returns `None` whenever `ov.reasoning_level` is `None` (zero wire injection).
pub fn resolve_effective_reasoning_level(
    t: ThinkingMode,
    ov: Option<&ProviderOverride>,
) -> Option<ReasoningLevel> {
    let cfg = ov?.reasoning_level?;
    Some(match t {
        ThinkingMode::Default => cfg,
        ThinkingMode::Disabled => ReasoningLevel::Off,
        ThinkingMode::Enabled if cfg == ReasoningLevel::Off => ReasoningLevel::High,
        ThinkingMode::Enabled => cfg,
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
    /// Endpoint used by completions, for partitioning results by route.
    fn completion_endpoint(&self) -> Option<Url> {
        None
    }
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
    let lead = |s: &str| {
        s[..s.find(|c: char| !c.is_ascii_digit()).unwrap_or(s.len())]
            .parse::<u32>()
            .ok()
    };
    match lead(rest) {
        Some(5) => rest
            .split_once('.')
            .and_then(|(_, m)| lead(m))
            .is_some_and(|m| m >= 3),
        Some(maj) => maj > 5,
        None => false,
    }
}

fn part_json(p: &ContentPart, tt: &str, it: &str, ant: bool) -> Value {
    match p {
        ContentPart::Text { text } => json!({ "type": tt, "text": text }),
        ContentPart::ImageBase64 { media_type, data } if ant => {
            json!({ "type": "image", "source": { "type": "base64", "media_type": media_type, "data": data } })
        }
        ContentPart::ImageBase64 { media_type, data } if it == "input_image" => {
            json!({ "type": it, "image_url": format!("data:{media_type};base64,{data}") })
        }
        ContentPart::ImageBase64 { media_type, data } => {
            json!({ "type": it, "image_url": { "url": format!("data:{media_type};base64,{data}") } })
        }
    }
}
const fn role_str(r: &ChatRole) -> &'static str {
    match r {
        ChatRole::System => "system",
        ChatRole::User => "user",
        ChatRole::Assistant => "assistant",
    }
}
const fn think_ty(m: ThinkingMode) -> &'static str {
    if matches!(m, ThinkingMode::Disabled) {
        "disabled"
    } else {
        "enabled"
    }
}
fn opt_params(b: &mut Value, t: Option<f32>, mt: Option<u32>, mk: &str) {
    if let Some(v) = t {
        b["temperature"] = json!(v);
    }
    if let Some(v) = mt {
        b[mk] = json!(v);
    }
}

pub fn build_openai_chat_payload(
    p: &ProviderProfile,
    req: &ChatRequest,
) -> Result<Value, LlmError> {
    if (req.thinking == ThinkingMode::Disabled || req.reasoning_level == Some(ReasoningLevel::Off))
        && is_glm_rejecting_thinking_disabled(p, &req.model)
    {
        return Err(LlmError::UnsupportedThinkingConfig(format!("模型 {} 不接受 thinking.type=\"disabled\"，请改为 default/enabled 并按需开启 clear_thinking。", req.model)));
    }
    let msgs: Vec<_> = req
        .messages
        .iter()
        .map(|m| {
            let has_img = m
                .content
                .iter()
                .any(|x| matches!(x, ContentPart::ImageBase64 { .. }));
            let c = if has_img {
                Value::Array(
                    m.content
                        .iter()
                        .map(|x| part_json(x, "text", "image_url", false))
                        .collect(),
                )
            } else {
                Value::String(m.joined_text())
            };
            json!({ "role": role_str(&m.role), "content": c })
        })
        .collect();
    let mut b = json!({ "model": req.model, "messages": msgs, "stream": req.stream });
    opt_params(&mut b, req.temperature, req.max_tokens, "max_tokens");
    // Mutually exclusive: never emit `thinking` alongside `reasoning_effort` / `chat_template_kwargs`.
    if let Some(lvl) = req.reasoning_level {
        b["reasoning_effort"] = json!(lvl.as_effort_str());
        b["chat_template_kwargs"] = json!({ "enable_thinking": lvl != ReasoningLevel::Off });
    } else if p.supports_clear_thinking {
        b["thinking"] = json!({ "type": think_ty(req.thinking), "clear_thinking": req.clear_thinking.unwrap_or(true) });
    } else if req.thinking != ThinkingMode::Default {
        b["thinking"] = json!({ "type": think_ty(req.thinking) });
    }
    if p.supports_provider_pin {
        let order: Vec<&str> = req
            .provider_pin
            .as_deref()
            .into_iter()
            .flat_map(|s| s.split(','))
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .collect();
        if !order.is_empty() {
            b["provider"] = json!({ "order": order, "allow_fallbacks": false });
        }
    }
    Ok(b)
}

pub fn build_openai_responses_payload(
    req: &ChatRequest,
    extra: Option<&Map<String, Value>>,
) -> Value {
    let (mut sys, mut input) = (vec![], vec![]);
    for m in &req.messages {
        match m.role {
            ChatRole::System => { let t = m.joined_text(); if !t.trim().is_empty() { sys.push(t); } }
            ChatRole::User => input.push(json!({ "role": "user", "content": m.content.iter().map(|x| part_json(x, "input_text", "input_image", false)).collect::<Vec<_>>() })),
            ChatRole::Assistant => input.push(json!({ "role": "assistant", "content": m.content.iter().filter_map(|x| match x { ContentPart::Text { text } => Some(json!({ "type": "output_text", "text": text })), _ => None }).collect::<Vec<_>>() })),
        }
    }
    let mut b = json!({ "model": req.model, "input": input, "stream": req.stream });
    if !sys.is_empty() {
        b["instructions"] = Value::String(sys.join("\n\n"));
    }
    opt_params(&mut b, req.temperature, req.max_tokens, "max_output_tokens");
    if let Some(lvl) = req.reasoning_level {
        b["reasoning"] = json!({ "effort": lvl.as_effort_str() });
    }
    merge_extra_body(&mut b, extra, &req.model, req.stream);
    b
}

fn build_headers(
    key: Option<&str>,
    extra: &BTreeMap<String, String>,
    ant: bool,
) -> Result<HeaderMap, LlmError> {
    let mut h = HeaderMap::new();
    h.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
    if ant {
        h.insert("anthropic-version", HeaderValue::from_static("2023-06-01"));
    }
    if let Some(k) = key.map(str::trim).filter(|s| !s.is_empty()) {
        let (hn, v) = if ant {
            (HeaderName::from_static("x-api-key"), k.into())
        } else {
            (AUTHORIZATION, format!("Bearer {k}"))
        };
        h.insert(
            hn,
            HeaderValue::from_str(&v)
                .map_err(|_| LlmError::InvalidConfig("API Key 包含非法请求头字符。".into()))?,
        );
    }
    // Apply custom headers last so explicit gateway auth headers override defaults.
    for (n, v) in parse_custom_headers(extra)? {
        h.insert(n, v);
    }
    Ok(h)
}

fn resolve_base<'a>(ov: Option<&'a str>, def: &'a str) -> &'a str {
    ov.filter(|s| !s.trim().is_empty()).unwrap_or(def)
}
fn parse_json(t: &str) -> Result<Value, LlmError> {
    serde_json::from_str(t).map_err(|e| LlmError::Parse(e.to_string()))
}
fn parse_url(u: String) -> Result<Url, LlmError> {
    Url::parse(&u).map_err(|e| LlmError::InvalidUrl(e.to_string()))
}
fn check_err(v: &Value, skip_null: bool) -> Result<(), LlmError> {
    let e = if skip_null {
        v.get("error").filter(|x| !x.is_null())
    } else {
        v.get("error")
    };
    e.map_or(Ok(()), |x| {
        Err(LlmError::EmptyContent(
            x["message"]
                .as_str()
                .or_else(|| x.as_str())
                .unwrap_or("供应商返回错误对象")
                .into(),
        ))
    })
}
fn mk_resp(c: String, r: &str, v: &Value, fb: &str, pk: &str, ck: &str) -> ChatResponse {
    let u = &v["usage"];
    ChatResponse {
        content: c,
        reasoning_content: (!r.is_empty()).then(|| r.into()),
        model: v["model"].as_str().unwrap_or(fb).into(),
        prompt_tokens: u[pk].as_u64().map(|n| n as u32),
        completion_tokens: u[ck].as_u64().map(|n| n as u32),
    }
}
fn truncate_err(s: &str) -> String {
    let mut c = s.chars();
    let head: String = c.by_ref().take(320).collect();
    if c.next().is_some() {
        format!("{head}…")
    } else {
        head
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SseFrame {
    pub(crate) event: Option<String>,
    pub(crate) data: String,
}
pub(crate) fn strip_sse_data_prefix(line: &str) -> Option<&str> {
    line.strip_prefix("data:")
        .map(|data| data.strip_prefix(' ').unwrap_or(data))
}

pub(crate) enum SseReadError {
    Canceled,
    Stream(String),
}
impl From<SseReadError> for LlmError {
    fn from(e: SseReadError) -> Self {
        match e {
            SseReadError::Canceled => Self::Canceled,
            SseReadError::Stream(m) => Self::Reqwest(m),
        }
    }
}

/// WHATWG-compliant SSE framer preserving split UTF-8 chunks, `event:`, multi-line `data:`,
/// ignoring `:` comments, and flushing trailing frames at EOF. Shared by `llm` and `ocr::vlm`.
pub(crate) struct SseLineReader<S> {
    stream: S,
    buf: Vec<u8>,
    eof: bool,
    ev: Option<String>,
    data: Vec<String>,
}
impl<S: futures_util::Stream<Item = Result<B, reqwest::Error>> + Unpin, B: AsRef<[u8]>>
    SseLineReader<S>
{
    pub(crate) fn new(stream: S) -> Self {
        Self {
            stream,
            buf: vec![],
            eof: false,
            ev: None,
            data: vec![],
        }
    }
    fn take(&mut self) -> Option<SseFrame> {
        if self.data.is_empty() {
            self.ev = None;
            return None;
        }
        Some(SseFrame {
            event: self.ev.take(),
            data: std::mem::take(&mut self.data).join("\n"),
        })
    }
    fn line(&mut self, raw: &[u8]) -> Option<SseFrame> {
        let s = raw.strip_suffix(b"\n").unwrap_or(raw);
        let l = String::from_utf8_lossy(s.strip_suffix(b"\r").unwrap_or(s));
        if l.is_empty() {
            return self.take();
        }
        if let Some(e) = l.strip_prefix("event:") {
            let t = e.trim();
            self.ev = (!t.is_empty()).then(|| t.into());
        } else if let Some(d) = strip_sse_data_prefix(&l) {
            self.data.push(d.into());
        }
        None
    }
    pub(crate) async fn next_frame(
        &mut self,
        cancel: &CancellationToken,
    ) -> Result<Option<SseFrame>, SseReadError> {
        loop {
            if let Some(pos) = self.buf.iter().position(|&b| b == b'\n') {
                let raw: Vec<u8> = self.buf.drain(..=pos).collect();
                if let Some(f) = self.line(&raw) {
                    return Ok(Some(f));
                }
                continue;
            }
            if self.eof {
                if !self.buf.is_empty() {
                    let raw = std::mem::take(&mut self.buf);
                    if let Some(f) = self.line(&raw) {
                        return Ok(Some(f));
                    }
                }
                return Ok(self.take());
            }
            match tokio::select! { _ = cancel.cancelled() => return Err(SseReadError::Canceled), c = self.stream.next() => c }
            {
                Some(Ok(c)) => self.buf.extend_from_slice(c.as_ref()),
                Some(Err(e)) => return Err(SseReadError::Stream(redact_reqwest_error(e))),
                None => self.eof = true,
            }
        }
    }
}

struct SseState {
    content: String,
    reasoning: String,
    finish: Option<String>,
    done: bool,
    model: String,
}
impl SseState {
    fn push(&mut self, ev: &mut Vec<StreamEvent>, t: Option<&str>, r: bool) {
        let Some(s) = t.filter(|x| !x.is_empty()) else {
            return;
        };
        (if r {
            &mut self.reasoning
        } else {
            &mut self.content
        })
        .push_str(s);
        ev.push(if r {
            StreamEvent::ReasoningDelta { text: s.into() }
        } else {
            StreamEvent::Delta { text: s.into() }
        });
    }
    fn end(&mut self, ev: &mut Vec<StreamEvent>, fb: Option<&str>) {
        self.done = true;
        ev.push(StreamEvent::Done {
            finish_reason: self.finish.clone().or_else(|| fb.map(str::to_string)),
        });
    }
    fn parse(&mut self, mode: u8, frame: SseFrame) -> Result<Vec<StreamEvent>, LlmError> {
        let mut ev = vec![];
        if mode != 2 && frame.data == "[DONE]" {
            self.end(&mut ev, (mode == 1).then_some("completed"));
            return Ok(ev);
        }
        let Ok(v) = serde_json::from_str::<Value>(&frame.data) else {
            return Ok(ev);
        };
        let em = |fb: &str| {
            v["error"]["message"]
                .as_str()
                .or_else(|| v["response"]["error"]["message"].as_str())
                .or_else(|| v["message"].as_str())
                .unwrap_or(fb)
                .into()
        };
        match mode {
            0 => {
                if let Some(m) = v["error"]["message"].as_str() {
                    return Err(LlmError::EmptyContent(m.into()));
                }
                let ch = &v["choices"][0];
                if let Some(fr) = ch["finish_reason"].as_str() {
                    self.finish = Some(fr.into());
                }
                self.push(&mut ev, ch["delta"]["reasoning_content"].as_str(), true);
                self.push(&mut ev, ch["delta"]["content"].as_str(), false);
            }
            1 => match v["type"].as_str().or(frame.event.as_deref()) {
                Some("response.output_text.delta") => {
                    self.push(&mut ev, v["delta"].as_str(), false)
                }
                Some(
                    "response.reasoning_summary_text.delta"
                    | "response.reasoning_text.delta"
                    | "response.reasoning.delta",
                ) => self.push(&mut ev, v["delta"].as_str(), true),
                Some("response.output_text.done") if self.content.is_empty() => {
                    self.push(&mut ev, v["text"].as_str(), false)
                }
                Some("response.completed") => {
                    if let Some(ro) = v.get("response") {
                        if let Some(m) = ro["model"].as_str() {
                            self.model = m.into();
                        }
                        let (ft, fr) = extract_responses_text_and_reasoning(ro);
                        if self.content.is_empty() {
                            self.push(&mut ev, Some(&ft), false);
                        }
                        if self.reasoning.is_empty() {
                            self.push(&mut ev, Some(&fr), true);
                        }
                    }
                    self.finish = Some("completed".into());
                    self.end(&mut ev, None);
                }
                Some("response.failed" | "error") => {
                    return Err(LlmError::EmptyContent(em("Responses 流式响应失败")))
                }
                Some("response.incomplete") => return Err(incomplete_response(&v["response"])),
                _ => {}
            },
            _ => match v["type"].as_str() {
                Some("content_block_delta") => {
                    self.push(&mut ev, v["delta"]["text"].as_str(), false);
                    self.push(&mut ev, v["delta"]["thinking"].as_str(), true);
                }
                Some("message_stop") => {
                    self.finish = Some("end_turn".into());
                    self.end(&mut ev, None);
                }
                Some("error") => return Err(LlmError::EmptyContent(em("Anthropic SSE 错误"))),
                _ => {}
            },
        }
        Ok(ev)
    }
}

struct Call<'a> {
    http: &'a HttpClient,
    hdrs: HeaderMap,
    secs: u64,
    cancel: Option<&'a CancellationToken>,
}
impl<'a> Call<'a> {
    async fn send(self, url: &Url, body: Option<&Value>) -> Result<reqwest::Response, LlmError> {
        let m = if body.is_some() {
            Method::POST
        } else {
            Method::GET
        };
        let mut b = self
            .http
            .request(m, url.as_str())?
            .headers(self.hdrs)
            .timeout(Duration::from_secs(self.secs));
        if let Some(p) = body {
            b = b.json(p);
        }
        let r = match self.cancel {
            Some(t) => {
                tokio::select! { _ = t.cancelled() => return Err(LlmError::Canceled), x = b.send() => x? }
            }
            None => b.send().await?,
        };
        if !r.status().is_success() {
            return Err(LlmError::ApiStatus {
                status: r.status().as_u16(),
                body: truncate_err(&r.text().await.unwrap_or_default()),
            });
        }
        Ok(r)
    }
    async fn text(self, url: &Url, body: Option<&Value>) -> Result<String, LlmError> {
        self.send(url, body)
            .await?
            .text()
            .await
            .map_err(|e| LlmError::Reqwest(redact_reqwest_error(e)))
    }
}
async fn emit_err(tx: &mpsc::Sender<StreamEvent>, e: LlmError) -> LlmError {
    let _ = tx
        .send(StreamEvent::Error {
            message: e.to_string(),
        })
        .await;
    e
}
async fn sse_chat(
    call: Call<'_>,
    url: &Url,
    body: &Value,
    tx: &mpsc::Sender<StreamEvent>,
    cancel: &CancellationToken,
    meta: (String, &'static str, u8),
) -> Result<ChatResponse, LlmError> {
    let resp = match call.send(url, Some(body)).await {
        Ok(r) => r,
        Err(e @ LlmError::ApiStatus { .. }) => return Err(emit_err(tx, e).await),
        Err(e) => return Err(e),
    };
    let (mut rd, mut st) = (
        SseLineReader::new(resp.bytes_stream()),
        SseState {
            content: String::new(),
            reasoning: String::new(),
            finish: None,
            done: false,
            model: meta.0,
        },
    );
    while let Some(f) = rd.next_frame(cancel).await? {
        for e in match st.parse(meta.2, f) {
            Ok(l) => l,
            Err(e) => return Err(emit_err(tx, e).await),
        } {
            let _ = tx.send(e).await;
        }
        if st.done {
            break;
        }
    }
    if st.content.is_empty() {
        return Err(LlmError::EmptyContent(meta.1.into()));
    }
    if !st.done {
        let _ = tx
            .send(StreamEvent::Done {
                finish_reason: st.finish,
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

fn parse_model_ids(text: &str) -> Result<Vec<String>, LlmError> {
    let (v, mut seen) = (parse_json(text)?, HashSet::new());
    Ok(v.get("data")
        .or_else(|| v.get("models"))
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|it| {
            it.get("id")
                .or_else(|| it.get("name"))
                .and_then(Value::as_str)
                .map(str::trim)
        })
        .filter(|s| !s.is_empty() && seen.insert((*s).to_string()))
        .map(str::to_string)
        .collect())
}
fn extract_responses_text_and_reasoning(v: &Value) -> (String, String) {
    let aggregate_text = v["output_text"].as_str().filter(|s| !s.is_empty());
    let (mut txt, mut rsn) = (
        aggregate_text.unwrap_or_default().to_string(),
        String::new(),
    );
    for it in v["output"].as_array().into_iter().flatten() {
        if it["type"].as_str() == Some("reasoning") {
            for k in ["summary", "content"] {
                for e in it[k].as_array().into_iter().flatten() {
                    rsn.push_str(e["text"].as_str().unwrap_or(""));
                }
            }
        } else if aggregate_text.is_none() {
            for p in it["content"].as_array().into_iter().flatten() {
                if matches!(p["type"].as_str().unwrap_or(""), "output_text" | "text") {
                    txt.push_str(p["text"].as_str().unwrap_or(""));
                }
            }
        }
    }
    (txt, rsn)
}
fn incomplete_response(v: &Value) -> LlmError {
    let reason = v["incomplete_details"]["reason"]
        .as_str()
        .unwrap_or("未知原因");
    LlmError::EmptyContent(format!("Responses 响应未完成：{reason}"))
}
pub fn parse_openai_responses_response(text: &str, fb: &str) -> Result<ChatResponse, LlmError> {
    let v = parse_json(text)?;
    check_err(&v, true)?;
    let status = v["status"].as_str();
    if status == Some("incomplete") {
        return Err(incomplete_response(&v));
    }
    if status == Some("failed") {
        return Err(LlmError::EmptyContent(
            v["incomplete_details"]["reason"]
                .as_str()
                .unwrap_or("Responses 请求执行失败")
                .into(),
        ));
    }
    let (c, r) = extract_responses_text_and_reasoning(&v);
    if c.is_empty() {
        return Err(LlmError::EmptyContent(
            "Responses 响应未返回有效文本内容。".into(),
        ));
    }
    Ok(mk_resp(c, &r, &v, fb, "input_tokens", "output_tokens"))
}
pub fn parse_openai_chat_response(text: &str, fb: &str) -> Result<ChatResponse, LlmError> {
    let v = parse_json(text)?;
    check_err(&v, false)?;
    let msg = &v["choices"]
        .as_array()
        .and_then(|a| a.first())
        .ok_or_else(|| LlmError::EmptyContent("响应缺少 choices[0]".into()))?["message"];
    let c = match msg.get("content") {
        Some(Value::String(s)) if !s.is_empty() => s.clone(),
        Some(Value::Null) | None => {
            return Err(LlmError::EmptyContent(
                "响应 content 为 null（常见于上游限流或模型拒绝）".into(),
            ))
        }
        _ => return Err(LlmError::EmptyContent("响应 content 为空".into())),
    };
    Ok(mk_resp(
        c,
        msg["reasoning_content"].as_str().unwrap_or(""),
        &v,
        fb,
        "prompt_tokens",
        "completion_tokens",
    ))
}
pub fn parse_rerank_response(text: &str) -> Result<Vec<RerankItem>, LlmError> {
    let v = parse_json(text)?;
    let arr = v
        .get("results")
        .or_else(|| v.get("data"))
        .and_then(Value::as_array)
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
                    .and_then(Value::as_f64)
                    .ok_or_else(|| LlmError::Parse("rerank 项缺少 score".into()))?
                    as f32,
            })
        })
        .collect::<Result<_, LlmError>>()?;
    items.sort_by(|a, b| b.score.total_cmp(&a.score));
    Ok(items)
}

pub struct OpenAiCompatDriver {
    pub profile: ProviderProfile,
    pub api_key: Option<String>,
    pub base_url_override: Option<String>,
    pub api_protocol: CustomGatewayProtocol,
    pub extra_headers: BTreeMap<String, String>,
    pub extra_body: Option<Map<String, Value>>,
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
    fn endpoint(&self, p: &str) -> Result<Url, LlmError> {
        parse_url(format!(
            "{}/{}",
            self.effective_base_url(),
            p.trim_start_matches('/')
        ))
    }
    fn call<'a>(
        &self,
        http: &'a HttpClient,
        secs: u64,
        cancel: Option<&'a CancellationToken>,
    ) -> Result<Call<'a>, LlmError> {
        Ok(Call {
            http,
            hdrs: build_headers(self.api_key.as_deref(), &self.extra_headers, false)?,
            secs,
            cancel,
        })
    }
    fn completion_path(&self) -> &'static str {
        match self.api_protocol {
            CustomGatewayProtocol::ChatCompletions => "chat/completions",
            CustomGatewayProtocol::Responses => "responses",
        }
    }
    fn url_body(&self, req: &ChatRequest) -> Result<(Url, Value), LlmError> {
        let body = match self.api_protocol {
            CustomGatewayProtocol::ChatCompletions => {
                let mut b = build_openai_chat_payload(&self.profile, req)?;
                merge_extra_body(&mut b, self.extra_body.as_ref(), &req.model, req.stream);
                b
            }
            CustomGatewayProtocol::Responses => {
                build_openai_responses_payload(req, self.extra_body.as_ref())
            }
        };
        Ok((self.endpoint(self.completion_path())?, body))
    }
}
#[async_trait]
impl LlmGateway for OpenAiCompatDriver {
    fn provider_id(&self) -> &str {
        &self.profile.id
    }
    fn completion_endpoint(&self) -> Option<Url> {
        self.endpoint(self.completion_path()).ok()
    }
    async fn complete(
        &self,
        mut req: ChatRequest,
        http: &HttpClient,
        cancel: CancellationToken,
    ) -> Result<ChatResponse, LlmError> {
        req.stream = false;
        let ((u, b), c) = (self.url_body(&req)?, self.call(http, 120, Some(&cancel))?);
        let t = c.text(&u, Some(&b)).await?;
        match self.api_protocol {
            CustomGatewayProtocol::ChatCompletions => parse_openai_chat_response(&t, &req.model),
            CustomGatewayProtocol::Responses => parse_openai_responses_response(&t, &req.model),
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
        let ((u, b), c) = (self.url_body(&req)?, self.call(http, 180, Some(&cancel))?);
        let mode = u8::from(matches!(
            self.api_protocol,
            CustomGatewayProtocol::Responses
        ));
        sse_chat(
            c,
            &u,
            &b,
            &tx,
            &cancel,
            (req.model, "流式响应未返回有效文本内容。", mode),
        )
        .await
    }
    async fn list_models(&self, http: &HttpClient) -> Result<Vec<String>, LlmError> {
        let (u, c) = (self.endpoint("models")?, self.call(http, 20, None)?);
        parse_model_ids(&c.text(&u, None).await?)
    }
    async fn embed(
        &self,
        model: &str,
        inputs: &[String],
        http: &HttpClient,
    ) -> Result<Vec<Vec<f32>>, LlmError> {
        if inputs.is_empty() {
            return Ok(vec![]);
        }
        let (u, c, b) = (
            self.endpoint("embeddings")?,
            self.call(http, 60, None)?,
            json!({ "model": model, "input": inputs }),
        );
        let v = parse_json(&c.text(&u, Some(&b)).await?)?;
        let arr = v["data"]
            .as_array()
            .ok_or_else(|| LlmError::Parse("缺少 data 数组".into()))?;
        if arr.len() != inputs.len() {
            return Err(LlmError::Parse(format!(
                "embeddings 返回数量 {} 与输入 {} 不一致",
                arr.len(),
                inputs.len()
            )));
        }
        let (mut dim, mut items) = (None, Vec::with_capacity(arr.len()));
        for (i, it) in arr.iter().enumerate() {
            let vec: Vec<f32> = it["embedding"]
                .as_array()
                .ok_or_else(|| LlmError::Parse("缺少 embedding 数组".into()))?
                .iter()
                .map(|x| {
                    x.as_f64()
                        .filter(|f| f.is_finite())
                        .map(|f| f as f32)
                        .ok_or_else(|| LlmError::Parse("embedding 包含非数值或非有限浮点".into()))
                })
                .collect::<Result<_, _>>()?;
            if vec.is_empty() || dim.is_some_and(|d| vec.len() != d) {
                return Err(LlmError::Parse(format!(
                    "embedding 向量维度异常: {}",
                    vec.len()
                )));
            }
            dim.get_or_insert(vec.len());
            items.push((it["index"].as_u64().unwrap_or(i as u64) as usize, vec));
        }
        items.sort_by_key(|(idx, _)| *idx);
        Ok(items.into_iter().map(|(_, v)| v).collect())
    }
    async fn rerank(
        &self,
        model: &str,
        query: &str,
        docs: &[String],
        top_n: usize,
        http: &HttpClient,
    ) -> Result<Vec<RerankItem>, LlmError> {
        if docs.is_empty() {
            return Ok(vec![]);
        }
        let has_ov = self
            .base_url_override
            .as_deref()
            .is_some_and(|s| !s.trim().is_empty());
        let u = match (!has_ov)
            .then_some(self.profile.rerank_url.as_deref().filter(|s| !s.is_empty()))
            .flatten()
        {
            Some(x) => parse_url(x.into())?,
            None if self.profile.id.contains("dashscope") || self.profile.id.contains("qwen") => {
                parse_url(format!(
                    "{}/compatible-api/v1/reranks",
                    self.effective_base_url()
                        .trim_end_matches("/compatible-mode/v1")
                ))?
            }
            None => self.endpoint("rerank")?,
        };
        let tk = if self.profile.id.contains("voyage") {
            "top_k"
        } else {
            "top_n"
        };
        let (c, b) = (
            self.call(http, 30, None)?,
            json!({ "model": model, "query": query, "documents": docs, tk: top_n }),
        );
        parse_rerank_response(&c.text(&u, Some(&b)).await?)
    }
}

pub struct AnthropicDriver {
    pub profile: ProviderProfile,
    pub api_key: Option<String>,
    pub base_url_override: Option<String>,
    pub extra_headers: BTreeMap<String, String>,
    pub extra_body: Option<Map<String, Value>>,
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
    fn endpoint(&self, p: &str) -> Result<Url, LlmError> {
        let (base, rel) = (
            resolve_base(self.base_url_override.as_deref(), &self.profile.base_url)
                .trim()
                .trim_end_matches('/'),
            p.trim_start_matches('/'),
        );
        parse_url(if base.ends_with("/v1") || rel.starts_with("v1/") {
            format!("{base}/{rel}")
        } else {
            format!("{base}/v1/{rel}")
        })
    }
    fn call<'a>(
        &self,
        http: &'a HttpClient,
        secs: u64,
        cancel: Option<&'a CancellationToken>,
    ) -> Result<Call<'a>, LlmError> {
        Ok(Call {
            http,
            hdrs: build_headers(self.api_key.as_deref(), &self.extra_headers, true)?,
            secs,
            cancel,
        })
    }
    fn build_payload(&self, req: &ChatRequest) -> Value {
        let (mut sys, mut msgs) = (vec![], vec![]);
        for m in &req.messages {
            if m.role == ChatRole::System {
                sys.push(m.joined_text());
            } else {
                msgs.push(json!({ "role": role_str(&m.role), "content": m.content.iter().map(|p| part_json(p, "text", "image", true)).collect::<Vec<_>>() }));
            }
        }
        let mt = match (req.thinking, req.max_tokens.unwrap_or(2048)) {
            (ThinkingMode::Enabled, n) if n <= 1024 => 2048,
            (_, n) => n,
        };
        let mut b =
            json!({ "model": req.model, "max_tokens": mt, "messages": msgs, "stream": req.stream });
        if !sys.is_empty() {
            b["system"] = Value::String(sys.join("\n\n"));
        }
        if req.thinking == ThinkingMode::Enabled {
            b["thinking"] = json!({ "type": "enabled", "budget_tokens": (mt / 2).clamp(1024, 8192).min(mt.saturating_sub(1)) });
        } else {
            if req.thinking == ThinkingMode::Disabled {
                b["thinking"] = json!({ "type": "disabled" });
            }
            opt_params(&mut b, req.temperature, None, "");
        }
        merge_extra_body(&mut b, self.extra_body.as_ref(), &req.model, req.stream);
        b
    }
}
#[async_trait]
impl LlmGateway for AnthropicDriver {
    fn provider_id(&self) -> &str {
        &self.profile.id
    }
    fn completion_endpoint(&self) -> Option<Url> {
        self.endpoint("messages").ok()
    }
    async fn complete(
        &self,
        mut req: ChatRequest,
        http: &HttpClient,
        cancel: CancellationToken,
    ) -> Result<ChatResponse, LlmError> {
        req.stream = false;
        let (u, b, c) = (
            self.endpoint("messages")?,
            self.build_payload(&req),
            self.call(http, 120, Some(&cancel))?,
        );
        let v = parse_json(&c.text(&u, Some(&b)).await?)?;
        let (mut content, mut rsn) = (String::new(), String::new());
        for bl in v["content"].as_array().into_iter().flatten() {
            match bl["type"].as_str() {
                Some("text") => content.push_str(bl["text"].as_str().unwrap_or("")),
                Some("thinking") => rsn.push_str(bl["thinking"].as_str().unwrap_or("")),
                _ => {}
            }
        }
        if content.is_empty() {
            return Err(LlmError::EmptyContent("Anthropic 响应未返回文本块".into()));
        }
        Ok(mk_resp(
            content,
            &rsn,
            &v,
            &req.model,
            "input_tokens",
            "output_tokens",
        ))
    }
    async fn stream_chat(
        &self,
        mut req: ChatRequest,
        http: &HttpClient,
        tx: mpsc::Sender<StreamEvent>,
        cancel: CancellationToken,
    ) -> Result<ChatResponse, LlmError> {
        req.stream = true;
        let (u, b, c) = (
            self.endpoint("messages")?,
            self.build_payload(&req),
            self.call(http, 180, Some(&cancel))?,
        );
        sse_chat(
            c,
            &u,
            &b,
            &tx,
            &cancel,
            (req.model, "Anthropic 流式响应未返回文本内容", 2),
        )
        .await
    }
    async fn list_models(&self, http: &HttpClient) -> Result<Vec<String>, LlmError> {
        let (u, c) = (self.endpoint("models")?, self.call(http, 20, None)?);
        let m = match c.text(&u, None).await {
            Ok(t) => parse_model_ids(&t)?,
            // Some Messages-compatible gateways do not implement model listing.
            Err(LlmError::ApiStatus {
                status: 404 | 405, ..
            }) => vec![],
            Err(e) => return Err(e),
        };
        Ok(if m.is_empty() {
            self.profile.default_models.clone()
        } else {
            m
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
    let (extra_headers, extra_body) = (
        ov.map(|o| o.custom_headers.clone()).unwrap_or_default(),
        ov.and_then(|o| o.extra_body.clone()),
    );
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
        gw: Box<dyn LlmGateway>,
        model: impl Into<String>,
        engine_id: impl Into<String>,
    ) -> Self {
        Self {
            inner: VlmOcrDriver::from_gateway(GENERIC_VISION_PROFILE, gw, model, engine_id),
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
    fn apply(&self, req: &mut ChatRequest) {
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
    fn completion_endpoint(&self) -> Option<Url> {
        self.inner.completion_endpoint()
    }
    async fn complete(
        &self,
        mut r: ChatRequest,
        h: &HttpClient,
        c: CancellationToken,
    ) -> Result<ChatResponse, LlmError> {
        self.apply(&mut r);
        self.inner.complete(r, h, c).await
    }
    async fn stream_chat(
        &self,
        mut r: ChatRequest,
        h: &HttpClient,
        tx: mpsc::Sender<StreamEvent>,
        c: CancellationToken,
    ) -> Result<ChatResponse, LlmError> {
        self.apply(&mut r);
        self.inner.stream_chat(r, h, tx, c).await
    }
    async fn list_models(&self, h: &HttpClient) -> Result<Vec<String>, LlmError> {
        self.inner.list_models(h).await
    }
    async fn embed(
        &self,
        m: &str,
        i: &[String],
        h: &HttpClient,
    ) -> Result<Vec<Vec<f32>>, LlmError> {
        self.inner.embed(m, i, h).await
    }
    async fn rerank(
        &self,
        m: &str,
        q: &str,
        d: &[String],
        n: usize,
        h: &HttpClient,
    ) -> Result<Vec<RerankItem>, LlmError> {
        self.inner.rerank(m, q, d, n, h).await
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
        serve_http_once_with_status("200 OK", content_type, body).await
    }

    async fn serve_http_once_with_status(
        status: &'static str,
        content_type: &'static str,
        body: String,
    ) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 4096];
            let _ = sock.read(&mut buf).await;
            let resp = format!(
                "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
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

        // Mutually exclusive: when reasoning_level is set, `thinking` is omitted even with supports_clear_thinking.
        req.reasoning_level = Some(ReasoningLevel::High);
        let p_excl = build_openai_chat_payload(&glm, &req).unwrap();
        assert!(p_excl.get("thinking").is_none());
        assert_eq!(p_excl["reasoning_effort"], "high");

        // Explicit custom gateway auth headers override default Authorization / x-api-key.
        let mut custom = BTreeMap::new();
        custom.insert("Authorization".into(), "CustomToken override-99".into());
        custom.insert("X-API-Key".into(), "custom-key".into());
        let h_oa = build_headers(Some("real-key"), &custom, false).unwrap();
        assert_eq!(h_oa.get(AUTHORIZATION).unwrap(), "CustomToken override-99");
        let h_an = build_headers(Some("real-ant"), &custom, true).unwrap();
        assert_eq!(h_an.get("x-api-key").unwrap(), "custom-key");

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
    fn responses_uses_aggregate_text_once_and_rejects_incomplete_output() {
        let mut response = json!({
            "status": "completed",
            "output_text": "one two",
            "output": [
                {"type":"message","content":[{"type":"output_text","text":"one "}]},
                {"type":"message","content":[{"type":"output_text","text":"two"}]}
            ]
        });
        assert_eq!(
            parse_openai_responses_response(&response.to_string(), "mock-model")
                .unwrap()
                .content,
            "one two"
        );
        response["status"] = json!("incomplete");
        response["incomplete_details"] = json!({ "reason": "max_output_tokens" });
        assert!(matches!(
            parse_openai_responses_response(&response.to_string(), "mock-model"),
            Err(LlmError::EmptyContent(ref msg)) if msg.contains("max_output_tokens")
        ));
    }

    #[tokio::test]
    async fn responses_stream_does_not_complete_an_incomplete_reply() {
        let sse = concat!(
            "event: response.output_text.delta\n",
            "data: {\"delta\":\"partial\"}\n\n",
            "event: response.incomplete\n",
            "data: {\"response\":{\"incomplete_details\":{\"reason\":\"max_output_tokens\"}}}\n\n"
        );
        let mut drv = OpenAiCompatDriver::new(find_preset("custom_local"), None);
        drv.api_protocol = CustomGatewayProtocol::Responses;
        drv.base_url_override = Some(serve_http_once("text/event-stream", sse.into()).await);
        let http = HttpClient::new(Arc::new(AtomicBool::new(true))).unwrap();
        let (tx, mut rx) = mpsc::channel(8);
        let result = drv
            .stream_chat(
                ChatRequest::simple("mock-model", vec![ChatMessage::text(ChatRole::User, "hi")]),
                &http,
                tx,
                CancellationToken::new(),
            )
            .await;
        assert!(
            matches!(result, Err(LlmError::EmptyContent(ref msg)) if msg.contains("max_output_tokens"))
        );
        assert!(matches!(rx.try_recv(), Ok(StreamEvent::Delta { text }) if text == "partial"));
        assert!(
            matches!(rx.try_recv(), Ok(StreamEvent::Error { message }) if message.contains("max_output_tokens"))
        );
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn rerank_parses_both_results_and_data_schemas() {
        let jina =
            r#"{"results":[{"index":1,"relevance_score":0.9},{"index":0,"relevance_score":0.4}]}"#;
        assert_eq!(parse_rerank_response(jina).unwrap()[0].index, 1);

        let voyage =
            r#"{"data":[{"index":2,"relevance_score":0.88},{"index":0,"relevance_score":0.22}]}"#;
        assert_eq!(parse_rerank_response(voyage).unwrap()[0].index, 2);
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

    #[tokio::test]
    async fn anthropic_model_listing_reports_auth_and_server_errors() {
        let http = HttpClient::new(Arc::new(AtomicBool::new(true))).unwrap();
        let mut drv = AnthropicDriver::new(find_preset("anthropic"), Some("test".into()));
        assert!(!drv.profile.default_models.is_empty());
        for (code, status) in [
            (401, "401 Unauthorized"),
            (403, "403 Forbidden"),
            (503, "503 Service Unavailable"),
        ] {
            drv.base_url_override =
                Some(serve_http_once_with_status(status, "application/json", "{}".into()).await);
            assert!(matches!(
                drv.list_models(&http).await,
                Err(LlmError::ApiStatus { status, .. }) if status == code
            ));
        }
        drv.base_url_override = Some(
            serve_http_once_with_status("404 Not Found", "application/json", "{}".into()).await,
        );
        assert_eq!(
            drv.list_models(&http).await.unwrap(),
            drv.profile.default_models
        );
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
        let http = HttpClient::new(Arc::new(AtomicBool::new(true))).unwrap();
        let mut drv = OpenAiCompatDriver::new(find_preset("dashscope"), Some("k".into()));
        drv.base_url_override = Some(override_base);
        let items = drv
            .rerank("qwen3.7-text-rerank", "q", &["doc".into()], 1, &http)
            .await
            .unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].index, 0);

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

        let utf8_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let utf8_addr = utf8_listener.local_addr().unwrap();
        let utf8_srv = tokio::spawn(async move {
            let (mut sock, _) = utf8_listener.accept().await.unwrap();
            let mut buf = [0u8; 4096];
            let _ = sock.read(&mut buf).await;
            let frame = b"event: response.output_text.delta\ndata: {\"delta\":\"\xE4\xBD\xA0\xE5\xA5\xBD\"}\n\n";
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

        let local = find_preset("custom_local");
        let base_req =
            ChatRequest::simple("qwen3-8b", vec![ChatMessage::text(ChatRole::User, "hi")]);
        let chat_none = build_openai_chat_payload(&local, &base_req).unwrap();
        assert!(chat_none.get("reasoning_effort").is_none());
        assert!(chat_none.get("chat_template_kwargs").is_none());
        let resp_none = build_openai_responses_payload(&base_req, None);
        assert!(resp_none.get("reasoning").is_none());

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
            assert!(chat_body.get("thinking").is_none());

            let resp_body = build_openai_responses_payload(&req, None);
            assert_eq!(resp_body["reasoning"]["effort"], effort);
        }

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
            let parsed: Value = serde_json::from_str(body_str).unwrap();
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
        let mut extra_body = Map::new();
        extra_body.insert("top_k".into(), json!(40));
        extra_body.insert("metadata".into(), json!({"user_id": "u-1"}));
        extra_body.insert("model".into(), json!("spoofed"));
        extra_body.insert("stream".into(), json!(true));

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

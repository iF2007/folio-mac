//! Extensible multi-OCR provider module: shared contracts, HTTP/poll helpers, and submodules.

pub mod cloud_api;
pub mod mineru_driver;
pub mod postprocess;
pub mod vlm;

use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use futures_util::StreamExt;
use thiserror::Error;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;
use url::Url;

use crate::core::http::{HttpClient, HttpError, HttpRequest};
use crate::core::types::{
    BlockType, DocumentBlock, NormalizedRect, ParseMode, ParseTier, ParsedDocument,
};

pub use cloud_api::*;
pub use mineru_driver::*;
pub use postprocess::*;
pub use vlm::*;

pub const MAX_ZIP_ENTRIES: usize = 2_048;
pub const MAX_ZIP_ENTRY_BYTES: u64 = 32 * 1024 * 1024;
pub const MAX_ZIP_TOTAL_BYTES: u64 = 128 * 1024 * 1024;
pub const MAX_HTTP_JSON_BYTES: u64 = 64 * 1024 * 1024;
pub const MAX_HTTP_ZIP_BYTES: u64 = MAX_ZIP_TOTAL_BYTES;

#[derive(Debug, Error)]
pub enum OcrError {
    #[error("参数无效: {0}")]
    InvalidInput(String),
    #[error("服务端错误 ({code}): {message}")]
    RemoteApi { code: String, message: String },
    #[error("HTTP 状态异常: {status} ({body})")]
    HttpStatus { status: u16, body: String },
    #[error("任务被取消")]
    Canceled,
    #[error("任务超时: {0}")]
    Timeout(String),
    #[error("ZIP 解包失败: {0}")]
    Zip(String),
    #[error("JSON 解析失败: {0}")]
    Json(String),
    #[error("坐标归一化失败: {0}")]
    Bbox(String),
    #[error("网络错误: {0}")]
    Http(#[from] HttpError),
    #[error("响应读取失败: {0}")]
    Reqwest(#[from] reqwest::Error),
}

#[derive(Debug, Clone)]
pub struct OcrRequest {
    pub doc_id: String,
    pub file_name: String,
    pub file_bytes: Arc<Vec<u8>>,
    pub mime_type: String,
    pub tier: ParseTier,
    pub parse_mode: ParseMode,
    pub page_range: Option<String>,
    pub dpi: Option<u32>,
    pub model_override: Option<String>,
    pub version_override: Option<String>,
}

impl OcrRequest {
    pub fn pdf(doc_id: impl Into<String>, file_name: impl Into<String>, bytes: Vec<u8>) -> Self {
        Self {
            doc_id: doc_id.into(),
            file_name: file_name.into(),
            file_bytes: Arc::new(bytes),
            mime_type: "application/pdf".into(),
            tier: ParseTier::Standard,
            parse_mode: ParseMode::Auto,
            page_range: None,
            dpi: None,
            model_override: None,
            version_override: None,
        }
    }
}

#[async_trait]
pub trait DocumentParser: Send + Sync {
    fn id(&self) -> &str;
    async fn parse(
        &self,
        req: OcrRequest,
        http: &HttpClient,
        cancel: CancellationToken,
    ) -> Result<ParsedDocument, OcrError>;
}

pub(crate) fn same_origin(base: &str, target: &str) -> bool {
    matches!((Url::parse(base), Url::parse(target)), (Ok(b), Ok(t)) if crate::core::http::same_origin(&b, &t))
}

pub(crate) async fn send_cancellable_until(
    builder: HttpRequest,
    cancel: &CancellationToken,
    deadline: Instant,
    label: &str,
) -> Result<reqwest::Response, OcrError> {
    let rem = deadline
        .checked_duration_since(Instant::now())
        .filter(|d| !d.is_zero())
        .ok_or_else(|| OcrError::Timeout(label.into()))?;
    tokio::time::timeout_at(deadline, async {
        tokio::select! {
            _ = cancel.cancelled() => Err(OcrError::Canceled),
            res = builder.timeout(rem).send() => Ok(res?),
        }
    })
    .await
    .map_err(|_| OcrError::Timeout(label.into()))?
}

pub(crate) async fn read_bounded_body(
    resp: reqwest::Response,
    max_bytes: u64,
    cancel: &CancellationToken,
) -> Result<Vec<u8>, OcrError> {
    if resp.content_length().is_some_and(|cl| cl > max_bytes) {
        return Err(OcrError::InvalidInput(format!(
            "响应大小超过上限 ({max_bytes} 字节)"
        )));
    }
    let (mut stream, mut out) = (resp.bytes_stream(), Vec::new());
    while let Some(res) = tokio::select! {
        _ = cancel.cancelled() => return Err(OcrError::Canceled),
        next = stream.next() => next,
    } {
        let chunk = res?;
        if (out.len() as u64).saturating_add(chunk.len() as u64) > max_bytes {
            return Err(OcrError::InvalidInput(format!(
                "响应体超过上限 ({max_bytes} 字节)"
            )));
        }
        out.extend_from_slice(&chunk);
    }
    Ok(out)
}

pub(crate) async fn ensure_ok_or_err(
    resp: reqwest::Response,
    cancel: &CancellationToken,
    deadline: Instant,
) -> Result<reqwest::Response, OcrError> {
    let status = resp.status();
    if status.is_success() {
        return Ok(resp);
    }
    let body = tokio::time::timeout_at(deadline, read_bounded_body(resp, 64 * 1024, cancel))
        .await
        .ok()
        .and_then(Result::ok)
        .unwrap_or_default();
    Err(OcrError::HttpStatus {
        status: status.as_u16(),
        body: String::from_utf8_lossy(&body).into_owned(),
    })
}

pub(crate) async fn send_and_read_ok_until(
    builder: HttpRequest,
    max_bytes: u64,
    cancel: &CancellationToken,
    deadline: Instant,
    label: &str,
) -> Result<Vec<u8>, OcrError> {
    let resp = send_cancellable_until(builder, cancel, deadline, label).await?;
    let resp = ensure_ok_or_err(resp, cancel, deadline).await?;
    tokio::time::timeout_at(deadline, read_bounded_body(resp, max_bytes, cancel))
        .await
        .map_err(|_| OcrError::Timeout(label.into()))?
}

pub(crate) async fn send_json_until(
    builder: HttpRequest,
    cancel: &CancellationToken,
    deadline: Instant,
    label: &str,
) -> Result<serde_json::Value, OcrError> {
    let bytes =
        send_and_read_ok_until(builder, MAX_HTTP_JSON_BYTES, cancel, deadline, label).await?;
    serde_json::from_slice(&bytes).map_err(|e| OcrError::Json(e.to_string()))
}

pub(crate) enum PollOutcome<T> {
    Ready(T),
    Pending,
}

pub(crate) async fn poll_until_ready<T, Fut, CancelFut>(
    initial: Duration,
    max_interval: Duration,
    deadline: Instant,
    label: &str,
    cancel: &CancellationToken,
    mut step: impl FnMut() -> Fut,
    mut on_cancel: impl FnMut() -> CancelFut,
) -> Result<T, OcrError>
where
    Fut: Future<Output = Result<PollOutcome<T>, OcrError>>,
    CancelFut: Future<Output = ()>,
{
    let (cap, mut wait) = (max_interval.max(initial), initial);
    loop {
        if cancel.is_cancelled() {
            on_cancel().await;
            return Err(OcrError::Canceled);
        }
        if Instant::now() >= deadline {
            return Err(OcrError::Timeout(label.into()));
        }
        match step().await? {
            PollOutcome::Ready(val) => return Ok(val),
            PollOutcome::Pending => {
                tokio::select! {
                    _ = cancel.cancelled() => { on_cancel().await; return Err(OcrError::Canceled); }
                    _ = tokio::time::sleep(wait) => {}
                }
                wait = wait.saturating_mul(2).min(cap);
            }
        }
    }
}

pub(crate) fn parse_block_type(raw: &str) -> BlockType {
    use BlockType::*;
    match raw {
        "image" | "Image" | "figure" | "Figure" | "header_image" | "footer_image" | "seal" => Image,
        "table" | "Table" => Table,
        "chart" | "Chart" => Chart,
        "equation" | "Equation" | "display_formula" | "inline_formula" | "formula" | "Formula" => {
            Equation
        }
        "list" | "List" | "list_item" | "List Item" => List,
        "index" | "Index" => Index,
        "code" | "Code" | "algorithm" => Code,
        "ref_text" | "reference_content" => RefText,
        "header" | "pageHeader" | "Header" => Header,
        "footer" | "pageFooter" | "Footer" => Footer,
        "page_number" | "pageNumber" | "Page Number" | "number" => PageNumber,
        "aside_text" => AsideText,
        "page_footnote" | "footnote" | "Footnote" | "vision_footnote" => PageFootnote,
        "doc_title" | "title" | "Title" => DocTitle,
        "paragraph_title" | "heading" | "sectionHeading" | "Section Header" => ParagraphTitle,
        "image_body" => ImageBody,
        "image_caption" | "Caption" | "figure_title" => ImageCaption,
        "image_footnote" => ImageFootnote,
        "table_body" => TableBody,
        "table_caption" => TableCaption,
        "table_footnote" => TableFootnote,
        "chart_body" => ChartBody,
        "chart_caption" => ChartCaption,
        "chart_footnote" => ChartFootnote,
        "code_body" => CodeBody,
        "algorithm_body" => AlgorithmBody,
        "code_caption" => CodeCaption,
        "code_footnote" => CodeFootnote,
        _ => Text,
    }
}

pub(crate) fn strip_html_tags(html: &str) -> String {
    let (bytes, mut out, mut sp, mut i) =
        (html.as_bytes(), String::with_capacity(html.len()), false, 0);
    let push_ch = |out: &mut String, sp: &mut bool, ch: char| {
        if ch.is_whitespace() {
            *sp = true;
        } else {
            if *sp && !out.is_empty() {
                out.push(' ');
            }
            *sp = false;
            out.push(ch);
        }
    };
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'<'
            && bytes
                .get(i + 1)
                .is_some_and(|c| c.is_ascii_alphabetic() || matches!(c, b'/' | b'!' | b'?'))
        {
            if let Some(gt) = bytes[i + 1..].iter().position(|&c| c == b'>') {
                sp = true;
                i += gt + 2;
                continue;
            }
        }
        if b == b'&' {
            if let Some((ch, consumed)) = crate::core::decode_entity_at(&html[i + 1..]) {
                push_ch(&mut out, &mut sp, ch);
                i += 1 + consumed;
                continue;
            }
        }
        let ch = html[i..].chars().next().unwrap();
        push_ch(&mut out, &mut sp, ch);
        i += ch.len_utf8();
    }
    out
}

pub(crate) fn make_block(
    doc_id: &str,
    page_idx: u32,
    index: u32,
    block_type: BlockType,
    bbox: NormalizedRect,
    content: String,
    extract_rich: bool,
) -> DocumentBlock {
    let (content_html, latex, text) = if extract_rich && block_type == BlockType::Table {
        (Some(content.clone()), None, strip_html_tags(&content))
    } else if extract_rich && block_type == BlockType::Equation {
        (None, Some(content.clone()), content)
    } else {
        (None, None, content)
    };
    DocumentBlock {
        id: format!("{doc_id}-p{page_idx}-b{index}"),
        page_idx,
        index,
        block_type,
        bbox,
        content_html,
        text,
        latex,
        image_path: None,
        level: None,
        rotation_deg: 0.0,
        spans: Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strip_html_preserves_math_lt_and_decodes_entities() {
        let s = "<table><tr><td>a &lt; b &amp; c&nbsp;&quot;x&quot; &#39;y&#39;</td><td>if a < b then ok</td></tr></table>";
        assert_eq!(strip_html_tags(s), "a < b & c \"x\" 'y' if a < b then ok");
    }
}

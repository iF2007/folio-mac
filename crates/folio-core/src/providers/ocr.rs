use std::collections::{HashMap, HashSet};
use std::io::{Cursor, Read};
use std::path::Component;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use base64::Engine;
use futures_util::StreamExt;
use reqwest::Method;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use thiserror::Error;
use tokio_util::sync::CancellationToken;
use url::Url;
use zip::ZipArchive;

use crate::core::http::{HttpClient, HttpError};
use crate::core::types::{
    BlockType, DocumentBlock, InlineSpan, NormalizedRect, ParseMode, ParseTier, ParsedDocument,
    ParsedPage,
};

pub const MAX_ZIP_ENTRIES: usize = 2_048;
pub const MAX_ZIP_ENTRY_BYTES: u64 = 32 * 1024 * 1024; // 32 MiB per file
pub const MAX_ZIP_TOTAL_BYTES: u64 = 128 * 1024 * 1024; // 128 MiB per archive
pub const MAX_HTTP_JSON_BYTES: u64 = 64 * 1024 * 1024; // 64 MiB JSON response cap
pub const MAX_HTTP_ZIP_BYTES: u64 = MAX_ZIP_TOTAL_BYTES; // 128 MiB download cap
const MINERU_CANCEL_TIMEOUT: Duration = Duration::from_secs(4);

fn same_origin(base: &str, target: &str) -> bool {
    let (Ok(b), Ok(t)) = (Url::parse(base), Url::parse(target)) else {
        return false;
    };
    b.scheme().eq_ignore_ascii_case(t.scheme())
        && b.host_str().map(|h| h.to_ascii_lowercase())
            == t.host_str().map(|h| h.to_ascii_lowercase())
        && b.port_or_known_default() == t.port_or_known_default()
}

async fn send_cancellable(
    builder: crate::core::http::HttpRequest,
    cancel: &CancellationToken,
) -> Result<reqwest::Response, OcrError> {
    tokio::select! {
        _ = cancel.cancelled() => Err(OcrError::Canceled),
        res = builder.send() => Ok(res?),
    }
}

async fn send_cancellable_until(
    builder: crate::core::http::HttpRequest,
    cancel: &CancellationToken,
    deadline: tokio::time::Instant,
    timeout_label: &str,
) -> Result<reqwest::Response, OcrError> {
    let remaining = deadline
        .checked_duration_since(tokio::time::Instant::now())
        .filter(|d| !d.is_zero())
        .ok_or_else(|| OcrError::Timeout(timeout_label.to_string()))?;
    match tokio::time::timeout_at(
        deadline,
        send_cancellable(builder.timeout(remaining), cancel),
    )
    .await
    {
        Ok(res) => res,
        Err(_) => Err(OcrError::Timeout(timeout_label.to_string())),
    }
}

async fn send_and_read_ok_until(
    builder: crate::core::http::HttpRequest,
    max_bytes: u64,
    cancel: &CancellationToken,
    deadline: tokio::time::Instant,
    timeout_label: &str,
) -> Result<Vec<u8>, OcrError> {
    let resp = send_cancellable_until(builder, cancel, deadline, timeout_label).await?;
    match tokio::time::timeout_at(deadline, read_ok_bytes(resp, max_bytes, cancel)).await {
        Ok(res) => res,
        Err(_) => Err(OcrError::Timeout(timeout_label.to_string())),
    }
}

async fn read_ok_bytes(
    resp: reqwest::Response,
    max_bytes: u64,
    cancel: &CancellationToken,
) -> Result<Vec<u8>, OcrError> {
    let status = resp.status();
    if !status.is_success() {
        let err_bytes = read_bounded_body(resp, 64 * 1024, cancel)
            .await
            .unwrap_or_default();
        return Err(OcrError::HttpStatus {
            status: status.as_u16(),
            body: String::from_utf8_lossy(&err_bytes).into_owned(),
        });
    }
    read_bounded_body(resp, max_bytes, cancel).await
}

async fn read_bounded_body(
    resp: reqwest::Response,
    max_bytes: u64,
    cancel: &CancellationToken,
) -> Result<Vec<u8>, OcrError> {
    if let Some(cl) = resp.content_length() {
        if cl > max_bytes {
            return Err(OcrError::InvalidInput(format!(
                "响应大小 {cl} 字节超过上限 ({max_bytes} 字节)"
            )));
        }
    }
    let mut stream = resp.bytes_stream();
    let mut out = Vec::new();
    while let Some(chunk_res) = tokio::select! {
        _ = cancel.cancelled() => return Err(OcrError::Canceled),
        next = stream.next() => next,
    } {
        let chunk = chunk_res?;
        if (out.len() as u64).saturating_add(chunk.len() as u64) > max_bytes {
            return Err(OcrError::InvalidInput(format!(
                "响应体超过上限 ({max_bytes} 字节)"
            )));
        }
        out.extend_from_slice(&chunk);
    }
    Ok(out)
}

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
    pub fn pdf(
        doc_id: impl Into<String>,
        file_name: impl Into<String>,
        file_bytes: Vec<u8>,
    ) -> Self {
        Self {
            doc_id: doc_id.into(),
            file_name: file_name.into(),
            file_bytes: Arc::new(file_bytes),
            mime_type: "application/pdf".to_string(),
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

/// Extracted contents of a MinerU result ZIP bundle.
#[derive(Debug, Clone)]
pub struct ExtractedMinerUZip {
    pub middle_json: Vec<u8>,
    pub markdown: Option<String>,
    pub images: HashMap<String, Vec<u8>>,
}

/// Validate strict MinerU 4.5.6 `file_name` basename rule (no `/`, `\`, `:`, control chars, `.`, `..`, max 1024 chars).
pub fn validate_mineru_filename(file_name: &str) -> Result<(), OcrError> {
    if file_name.is_empty() || file_name == "." || file_name == ".." {
        return Err(OcrError::InvalidInput(format!("非法文件名: {file_name:?}")));
    }
    if file_name.chars().count() > 1024 {
        return Err(OcrError::InvalidInput(format!(
            "文件名长度超过 1024 字符上限: {}",
            file_name.chars().count()
        )));
    }
    if file_name
        .chars()
        .any(|c| c == '/' || c == '\\' || c == ':' || c.is_control())
    {
        return Err(OcrError::InvalidInput(format!(
            "文件名不得包含路径分隔符或控制字符: {file_name:?}"
        )));
    }
    Ok(())
}

fn validate_zip_entry_path(name: &str) -> Result<(), OcrError> {
    if name.is_empty() || name.starts_with('/') || name.contains('\\') || name.contains('\0') {
        return Err(OcrError::Zip(format!("检测到非法 ZIP 路径: {name}")));
    }
    for comp in std::path::Path::new(name).components() {
        match comp {
            Component::Normal(_) | Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(OcrError::Zip(format!("检测到 ZIP 路径穿越: {name}")));
            }
        }
    }
    Ok(())
}

/// Safely extract `middle_json.json`, optional `markdown.md`, and `images/*`
/// with strict zip-slip, symlink, root-path, and zip-bomb bounds.
pub fn extract_mineru_zip(zip_bytes: &[u8]) -> Result<ExtractedMinerUZip, OcrError> {
    let cursor = Cursor::new(zip_bytes);
    let mut archive = ZipArchive::new(cursor).map_err(|e| OcrError::Zip(e.to_string()))?;

    if archive.len() > MAX_ZIP_ENTRIES {
        return Err(OcrError::Zip(format!(
            "ZIP 条目数量超过上限 ({MAX_ZIP_ENTRIES})"
        )));
    }

    let mut middle_json: Option<Vec<u8>> = None;
    let mut markdown: Option<String> = None;
    let mut images: HashMap<String, Vec<u8>> = HashMap::new();
    let mut total_bytes: u64 = 0;

    for i in 0..archive.len() {
        let entry = archive
            .by_index(i)
            .map_err(|e| OcrError::Zip(e.to_string()))?;
        let name = entry
            .name()
            .map_err(|e| OcrError::Zip(e.to_string()))?
            .into_owned();
        validate_zip_entry_path(&name)?;
        if entry.is_symlink()
            || entry
                .unix_mode()
                .is_some_and(|mode| (mode & 0o170000) == 0o120000)
        {
            return Err(OcrError::Zip(format!("检测到非法 ZIP 符号链接: {name}")));
        }
        if entry.is_dir() {
            continue;
        }
        if entry.size() > MAX_ZIP_ENTRY_BYTES {
            return Err(OcrError::Zip(format!(
                "ZIP 单文件超过上限 ({MAX_ZIP_ENTRY_BYTES} 字节): {name}"
            )));
        }

        let mut buf = Vec::new();
        let mut limited = entry.take(MAX_ZIP_ENTRY_BYTES + 1);
        limited
            .read_to_end(&mut buf)
            .map_err(|e| OcrError::Zip(e.to_string()))?;
        if (buf.len() as u64) > MAX_ZIP_ENTRY_BYTES {
            return Err(OcrError::Zip(format!(
                "ZIP 解压字节超过上限 ({MAX_ZIP_ENTRY_BYTES} 字节): {name}"
            )));
        }
        total_bytes = total_bytes.saturating_add(buf.len() as u64);
        if total_bytes > MAX_ZIP_TOTAL_BYTES {
            return Err(OcrError::Zip(format!(
                "ZIP 总解压字节超过上限 ({MAX_ZIP_TOTAL_BYTES} 字节)"
            )));
        }

        let norm_name = name.strip_prefix("./").unwrap_or(&name);
        if norm_name == "middle_json.json" {
            if middle_json.is_some() {
                return Err(OcrError::Zip(
                    "ZIP 中包含重复的根目录 middle_json.json".into(),
                ));
            }
            middle_json = Some(buf);
        } else if norm_name == "markdown.md" {
            markdown = Some(String::from_utf8_lossy(&buf).into_owned());
        } else if norm_name.starts_with("images/") {
            images.insert(norm_name.to_string(), buf);
        }
    }

    let middle_json =
        middle_json.ok_or_else(|| OcrError::Zip("ZIP 中缺少 middle_json.json".into()))?;
    Ok(ExtractedMinerUZip {
        middle_json,
        markdown,
        images,
    })
}

fn parse_block_type(raw: &str) -> BlockType {
    match raw {
        "image" | "Image" | "figure" | "Figure" => BlockType::Image,
        "table" | "Table" => BlockType::Table,
        "chart" | "Chart" => BlockType::Chart,
        "text" | "Text" => BlockType::Text,
        "equation" | "Equation" | "display_formula" | "formula" | "Formula" => BlockType::Equation,
        "list" | "List" | "list_item" | "List Item" => BlockType::List,
        "index" | "Index" => BlockType::Index,
        "code" | "Code" => BlockType::Code,
        "ref_text" => BlockType::RefText,
        "header" | "pageHeader" | "Header" => BlockType::Header,
        "footer" | "pageFooter" | "Footer" => BlockType::Footer,
        "page_number" | "pageNumber" | "Page Number" => BlockType::PageNumber,
        "aside_text" => BlockType::AsideText,
        "page_footnote" | "footnote" | "Footnote" => BlockType::PageFootnote,
        "doc_title" | "title" | "Title" => BlockType::DocTitle,
        "paragraph_title" | "heading" | "sectionHeading" | "Section Header" => {
            BlockType::ParagraphTitle
        }
        "image_body" => BlockType::ImageBody,
        "image_caption" | "Caption" => BlockType::ImageCaption,
        "image_footnote" => BlockType::ImageFootnote,
        "table_body" => BlockType::TableBody,
        "table_caption" => BlockType::TableCaption,
        "table_footnote" => BlockType::TableFootnote,
        "chart_body" => BlockType::ChartBody,
        "chart_caption" => BlockType::ChartCaption,
        "chart_footnote" => BlockType::ChartFootnote,
        "code_body" => BlockType::CodeBody,
        "algorithm_body" => BlockType::AlgorithmBody,
        "code_caption" => BlockType::CodeCaption,
        "code_footnote" => BlockType::CodeFootnote,
        _ => BlockType::Text,
    }
}

fn append_extracted_text(text: &mut String, piece: &str, separate_block: bool) {
    if piece.is_empty() {
        return;
    }
    if separate_block && !text.is_empty() && !text.ends_with('\n') {
        text.push('\n');
    }
    text.push_str(piece);
}

struct NumCell(Option<f64>);

impl<'de> Deserialize<'de> for NumCell {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> serde::de::Visitor<'de> for V {
            type Value = NumCell;
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("number")
            }
            fn visit_f64<E: serde::de::Error>(self, v: f64) -> Result<Self::Value, E> {
                Ok(NumCell(Some(v)))
            }
            fn visit_i64<E: serde::de::Error>(self, v: i64) -> Result<Self::Value, E> {
                Ok(NumCell(Some(v as f64)))
            }
            fn visit_u64<E: serde::de::Error>(self, v: u64) -> Result<Self::Value, E> {
                Ok(NumCell(Some(v as f64)))
            }
            fn visit_str<E: serde::de::Error>(self, _: &str) -> Result<Self::Value, E> {
                Ok(NumCell(None))
            }
            fn visit_bool<E: serde::de::Error>(self, _: bool) -> Result<Self::Value, E> {
                Ok(NumCell(None))
            }
            fn visit_unit<E: serde::de::Error>(self) -> Result<Self::Value, E> {
                Ok(NumCell(None))
            }
            fn visit_none<E: serde::de::Error>(self) -> Result<Self::Value, E> {
                Ok(NumCell(None))
            }
        }
        deserializer.deserialize_any(V)
    }
}

#[derive(Debug)]
enum RawBbox {
    Valid([f64; 4]),
    BadLen(usize),
    Invalid,
}

impl<'de> Deserialize<'de> for RawBbox {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct BboxVisitor;
        impl<'de> serde::de::Visitor<'de> for BboxVisitor {
            type Value = RawBbox;
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("a 4-element numeric bbox array")
            }
            fn visit_seq<A: serde::de::SeqAccess<'de>>(
                self,
                mut seq: A,
            ) -> Result<Self::Value, A::Error> {
                let mut vals = [0.0_f64; 4];
                let mut count = 0usize;
                let mut invalid = false;
                while let Some(NumCell(opt)) = seq.next_element::<NumCell>()? {
                    match opt {
                        Some(f) if count < 4 => vals[count] = f,
                        Some(_) => {}
                        None => invalid = true,
                    }
                    count += 1;
                }
                if count != 4 {
                    Ok(RawBbox::BadLen(count))
                } else if invalid {
                    Ok(RawBbox::Invalid)
                } else {
                    Ok(RawBbox::Valid(vals))
                }
            }
            fn visit_unit<E: serde::de::Error>(self) -> Result<Self::Value, E> {
                Ok(RawBbox::Invalid)
            }
        }
        deserializer.deserialize_any(BboxVisitor)
    }
}

impl RawBbox {
    fn to_rect(&self) -> Result<NormalizedRect, OcrError> {
        match *self {
            RawBbox::Valid([x0, y0, x1, y1]) => {
                NormalizedRect::clamped(x0 as f32, y0 as f32, x1 as f32, y1 as f32)
                    .map_err(|e| OcrError::Bbox(e.to_string()))
            }
            RawBbox::BadLen(n) => Err(OcrError::Bbox(format!("bbox 长度异常: {n}"))),
            RawBbox::Invalid => Err(OcrError::Bbox("bbox 坐标非数字".into())),
        }
    }
}

fn deserialize_null_default<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    T: Default + Deserialize<'de>,
    D: serde::Deserializer<'de>,
{
    Ok(Option::<T>::deserialize(deserializer)?.unwrap_or_default())
}

enum RawContent {
    Text(String),
    Array(Vec<RawContentItem>),
    Other,
}

impl<'de> Deserialize<'de> for RawContent {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct ContentVisitor;
        impl<'de> serde::de::Visitor<'de> for ContentVisitor {
            type Value = RawContent;

            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("string, span/sub-block array, scalar, map, or null")
            }

            fn visit_str<E: serde::de::Error>(self, v: &str) -> Result<Self::Value, E> {
                Ok(RawContent::Text(v.to_string()))
            }

            fn visit_string<E: serde::de::Error>(self, v: String) -> Result<Self::Value, E> {
                Ok(RawContent::Text(v))
            }

            fn visit_seq<A: serde::de::SeqAccess<'de>>(
                self,
                mut seq: A,
            ) -> Result<Self::Value, A::Error> {
                let mut items = Vec::with_capacity(seq.size_hint().unwrap_or(0));
                while let Some(item) = seq.next_element::<RawContentItem>()? {
                    items.push(item);
                }
                Ok(RawContent::Array(items))
            }

            fn visit_bool<E: serde::de::Error>(self, _: bool) -> Result<Self::Value, E> {
                Ok(RawContent::Other)
            }

            fn visit_i64<E: serde::de::Error>(self, _: i64) -> Result<Self::Value, E> {
                Ok(RawContent::Other)
            }

            fn visit_u64<E: serde::de::Error>(self, _: u64) -> Result<Self::Value, E> {
                Ok(RawContent::Other)
            }

            fn visit_f64<E: serde::de::Error>(self, _: f64) -> Result<Self::Value, E> {
                Ok(RawContent::Other)
            }

            fn visit_unit<E: serde::de::Error>(self) -> Result<Self::Value, E> {
                Ok(RawContent::Other)
            }

            fn visit_none<E: serde::de::Error>(self) -> Result<Self::Value, E> {
                Ok(RawContent::Other)
            }

            fn visit_map<A: serde::de::MapAccess<'de>>(
                self,
                mut map: A,
            ) -> Result<Self::Value, A::Error> {
                while map
                    .next_entry::<serde::de::IgnoredAny, serde::de::IgnoredAny>()?
                    .is_some()
                {}
                Ok(RawContent::Other)
            }
        }
        deserializer.deserialize_any(ContentVisitor)
    }
}

#[derive(Deserialize)]
struct RawContentItem {
    #[serde(rename = "type", default)]
    kind: Option<String>,
    #[serde(default)]
    content: Option<RawContent>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    styles: Vec<String>,
    #[serde(default)]
    url: Option<String>,
    #[serde(default)]
    image_path: Option<String>,
    #[serde(default)]
    bbox: Option<RawBbox>,
}

#[derive(Deserialize)]
struct RawMiddleDoc {
    #[serde(default)]
    schema: Option<String>,
    #[serde(default)]
    schema_version: Option<String>,
    #[serde(default)]
    extensions: Option<RawMiddleExtensions>,
    #[serde(default)]
    pages: Option<Vec<RawMiddlePage>>,
}

#[derive(Deserialize)]
struct RawMiddleExtensions {
    #[serde(default)]
    mineru: Option<RawMinerUExt>,
    #[serde(default)]
    docvortex_layout: Option<RawLayoutExt>,
    #[serde(default)]
    mineru_source_transforms: Option<HashMap<String, Value>>,
}

#[derive(Deserialize)]
struct RawMinerUExt {
    #[serde(default)]
    effort: Option<String>,
    #[serde(default)]
    tier: Option<String>,
    #[serde(default)]
    parse_mode: Option<String>,
}

#[derive(Deserialize)]
struct RawLayoutExt {
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pages: Vec<RawLayoutPage>,
}

#[derive(Deserialize)]
struct RawLayoutPage {
    #[serde(default, deserialize_with = "deserialize_null_default")]
    page_idx: u32,
    #[serde(default)]
    width_pt: Option<f64>,
    #[serde(default)]
    height_pt: Option<f64>,
    #[serde(default)]
    image_rotations: Option<HashMap<String, Value>>,
}

#[derive(Deserialize)]
struct RawMiddlePage {
    #[serde(default, deserialize_with = "deserialize_null_default")]
    page_idx: u32,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    blocks: Vec<RawMiddleBlock>,
}

#[derive(Deserialize)]
struct RawMiddleBlock {
    #[serde(rename = "type", default)]
    kind: Option<String>,
    #[serde(default)]
    index: Option<u64>,
    #[serde(default)]
    bbox: Option<RawBbox>,
    #[serde(default)]
    level: Option<u64>,
    #[serde(default)]
    image_path: Option<String>,
    #[serde(default)]
    content: Option<RawContent>,
}

fn parse_raw_content_value(content: RawContent) -> (Vec<InlineSpan>, String) {
    match content {
        RawContent::Text(s) => (
            vec![InlineSpan::Text {
                content: s.clone(),
                styles: Vec::new(),
            }],
            s,
        ),
        RawContent::Array(arr) => parse_raw_spans(arr),
        RawContent::Other => (Vec::new(), String::new()),
    }
}

fn parse_raw_spans(arr: Vec<RawContentItem>) -> (Vec<InlineSpan>, String) {
    let mut spans = Vec::with_capacity(arr.len());
    let mut text = String::new();
    for item in arr {
        let ty = item.kind.as_deref().unwrap_or("text");
        match ty {
            "text" => match item.content {
                Some(RawContent::Text(content)) => {
                    text.push_str(&content);
                    spans.push(InlineSpan::Text {
                        content,
                        styles: item.styles,
                    });
                }
                Some(nested) => {
                    let (child_spans, child_txt) = parse_raw_content_value(nested);
                    append_extracted_text(&mut text, &child_txt, true);
                    spans.extend(child_spans);
                }
                None => {}
            },
            "equation_inline" => {
                let content = match item.content {
                    Some(RawContent::Text(s)) => s,
                    _ => String::new(),
                };
                text.push('$');
                text.push_str(&content);
                text.push('$');
                spans.push(InlineSpan::EquationInline { content });
            }
            "code_inline" => {
                let content = match item.content {
                    Some(RawContent::Text(s)) => s,
                    _ => String::new(),
                };
                text.push_str(&content);
                spans.push(InlineSpan::CodeInline { content });
            }
            "hyperlink" => {
                let url = item.url.unwrap_or_default();
                let (children, child_txt) = item
                    .content
                    .map(parse_raw_content_value)
                    .unwrap_or_default();
                text.push_str(&child_txt);
                spans.push(InlineSpan::Hyperlink {
                    url,
                    content: children,
                });
            }
            _ => {
                if let Some(nested) = item.content {
                    let (child_spans, child_txt) = parse_raw_content_value(nested);
                    append_extracted_text(&mut text, &child_txt, true);
                    spans.extend(child_spans);
                }
            }
        }
    }
    (spans, text)
}

/// Project a normalized `[0, 1]` bbox from MinerU's rectified page space back
/// onto the original display-oriented page image using a 3×3 row-major inverse
/// homography from `extensions.mineru_source_transforms["<page_idx>"]`.
///
/// Mirrors MinerU's `mineru/integrations/source_geometry.py:_source_bbox`:
/// returns `None` if any corner has `z <= 1e-6`, projects to a non-finite
/// coordinate, or collapses outside `[0, 1]`.
pub fn apply_source_transform_bbox(
    bbox: NormalizedRect,
    matrix: &[[f64; 3]; 3],
) -> Option<NormalizedRect> {
    let [[a, b, c], [d, e, f], [g, h, i]] = *matrix;
    let mut left = 1.0_f64;
    let mut top = 1.0_f64;
    let mut right = 0.0_f64;
    let mut bottom = 0.0_f64;

    for x in [f64::from(bbox.x0), f64::from(bbox.x1)] {
        for y in [f64::from(bbox.y0), f64::from(bbox.y1)] {
            let z = g * x + h * y + i;
            if z <= 1e-6 || !z.is_finite() {
                return None;
            }
            let u = (a * x + b * y + c) / z;
            let v = (d * x + e * y + f) / z;
            if !u.is_finite() || !v.is_finite() {
                return None;
            }
            left = left.min(u);
            top = top.min(v);
            right = right.max(u);
            bottom = bottom.max(v);
        }
    }

    let left = left.clamp(0.0, 1.0);
    let top = top.clamp(0.0, 1.0);
    let right = right.clamp(0.0, 1.0);
    let bottom = bottom.clamp(0.0, 1.0);
    if left < right && top < bottom {
        NormalizedRect::clamped(left as f32, top as f32, right as f32, bottom as f32).ok()
    } else {
        None
    }
}

fn parse_source_transforms(raw: Option<HashMap<String, Value>>) -> HashMap<u32, [[f64; 3]; 3]> {
    let mut out = HashMap::new();
    let Some(obj) = raw else {
        return out;
    };
    for (key, val) in obj {
        let Ok(page_idx) = key.parse::<u32>() else {
            continue;
        };
        let Some(rows) = val.as_array() else {
            continue;
        };
        if rows.len() != 3 {
            continue;
        }
        let mut mat = [[0.0_f64; 3]; 3];
        let mut valid = true;
        for (r, row_val) in rows.iter().enumerate() {
            let Some(cols) = row_val.as_array() else {
                valid = false;
                break;
            };
            if cols.len() != 3 {
                valid = false;
                break;
            }
            for (c, cell) in cols.iter().enumerate() {
                match cell.as_f64() {
                    Some(v) if v.is_finite() => mat[r][c] = v,
                    _ => {
                        valid = false;
                        break;
                    }
                }
            }
            if !valid {
                break;
            }
        }
        if valid {
            out.insert(page_idx, mat);
        }
    }
    out
}

/// Parse canonical `docvortex.middle 2.0` (`middle_json.json`) bytes via single-pass
/// typed `sonic-rs` SIMD deserialization followed by IR normalization.
///
/// Tolerates:
/// - omitted `extensions.docvortex_layout.pages[].image_rotations`
/// - empty `equation.content` on `flash` tier (preserves `image_path`!)
/// - HTML `<table>` both with and without `<tbody>`
/// - rectified pages carrying `extensions.mineru_source_transforms` (inverse-projected back to source coords)
pub fn parse_docvortex_middle_json(
    doc_id: &str,
    engine_id: &str,
    bytes: &[u8],
) -> Result<ParsedDocument, OcrError> {
    let root: RawMiddleDoc =
        sonic_rs::from_slice(bytes).map_err(|e| OcrError::Json(e.to_string()))?;

    let schema = root.schema.as_deref().unwrap_or("docvortex.middle");
    let schema_ver = root.schema_version.as_deref().unwrap_or("2.0");
    let is_v21 = schema_ver == "2.1";

    let (tier, parse_mode, layout_map, source_transforms) = match root.extensions {
        Some(ext) => {
            let (tier, parse_mode) = match ext.mineru {
                Some(m) => {
                    let tier = m
                        .effort
                        .as_deref()
                        .or(m.tier.as_deref())
                        .and_then(ParseTier::from_mineru_wire)
                        .unwrap_or(ParseTier::Standard);
                    let parse_mode = match m.parse_mode.as_deref() {
                        Some("txt") => ParseMode::Txt,
                        Some("ocr") => ParseMode::Ocr,
                        _ => ParseMode::Auto,
                    };
                    (tier, parse_mode)
                }
                None => (ParseTier::Standard, ParseMode::Auto),
            };
            type PageLayoutMeta = (Option<f32>, Option<f32>, HashMap<u32, f32>);
            let mut layout_map: HashMap<u32, PageLayoutMeta> = HashMap::new();
            if let Some(layout) = ext.docvortex_layout {
                for lp in layout.pages {
                    let mut rots = HashMap::new();
                    if let Some(rot_obj) = lp.image_rotations {
                        for (k, v) in rot_obj {
                            if let (Ok(idx), Some(deg)) = (k.parse::<u32>(), v.as_f64()) {
                                rots.insert(idx, deg as f32);
                            }
                        }
                    }
                    layout_map.insert(
                        lp.page_idx,
                        (
                            lp.width_pt.map(|x| x as f32),
                            lp.height_pt.map(|x| x as f32),
                            rots,
                        ),
                    );
                }
            }
            let source_transforms = parse_source_transforms(ext.mineru_source_transforms);
            (tier, parse_mode, layout_map, source_transforms)
        }
        None => (
            ParseTier::Standard,
            ParseMode::Auto,
            HashMap::new(),
            HashMap::new(),
        ),
    };

    let raw_pages = root
        .pages
        .ok_or_else(|| OcrError::Json("middle_json 缺少 pages 数组".into()))?;

    let mut pages = Vec::with_capacity(raw_pages.len());
    for raw_page in raw_pages {
        let page_idx = raw_page.page_idx;
        let layout_entry = layout_map.get(&page_idx);
        let width_pt = layout_entry.and_then(|e| e.0);
        let height_pt = layout_entry.and_then(|e| e.1);
        let rots = layout_entry.map(|e| &e.2);
        let page_transform = source_transforms.get(&page_idx);

        let mut blocks = Vec::with_capacity(raw_page.blocks.len());
        for (pos, rb) in raw_page.blocks.into_iter().enumerate() {
            let block_type = parse_block_type(rb.kind.as_deref().unwrap_or("text"));
            let index = rb.index.unwrap_or(pos as u64) as u32;
            let body_bbox = if is_v21 {
                visual_body_bbox(&rb.content)
            } else {
                None
            };
            let bbox_ref = body_bbox
                .or(rb.bbox.as_ref())
                .ok_or_else(|| OcrError::Bbox("block 缺少 bbox 字段".into()))?;
            let raw_bbox = bbox_ref.to_rect()?;
            let bbox = page_transform
                .and_then(|mat| apply_source_transform_bbox(raw_bbox, mat))
                .unwrap_or(raw_bbox);
            let level = rb.level.map(|l| l as u8);
            let rotation_deg = rots.and_then(|r| r.get(&index).copied()).unwrap_or(0.0);
            let mut image_path = rb.image_path;
            let mut content_html: Option<String> = None;
            let mut latex: Option<String> = None;
            let mut text = String::new();
            let mut spans = Vec::new();

            if let Some(content) = rb.content {
                match block_type {
                    BlockType::Equation => {
                        if let RawContent::Text(s) = content {
                            if !s.is_empty() {
                                latex = Some(s.clone());
                                text = s;
                            }
                        }
                    }
                    BlockType::Table | BlockType::Image | BlockType::Chart | BlockType::Code => {
                        match content {
                            RawContent::Array(sub_arr) => {
                                for sub in sub_arr {
                                    let sub_ty = sub.kind.as_deref().unwrap_or("");
                                    if matches!(
                                        sub_ty,
                                        "table_body"
                                            | "image_body"
                                            | "chart_body"
                                            | "code_body"
                                            | "algorithm_body"
                                    ) {
                                        if image_path.is_none() {
                                            image_path = sub.image_path;
                                        }
                                        if let Some(RawContent::Text(html)) = sub.content {
                                            if text.is_empty() {
                                                text = strip_html_tags(&html);
                                            }
                                            content_html = Some(html);
                                        }
                                    } else if let Some(sub_content) = sub.content {
                                        match sub_content {
                                            RawContent::Text(s) => {
                                                if !text.is_empty() {
                                                    text.push('\n');
                                                }
                                                text.push_str(&s);
                                            }
                                            RawContent::Array(sp) => {
                                                let (sub_spans, sub_txt) = parse_raw_spans(sp);
                                                spans.extend(sub_spans);
                                                if !sub_txt.is_empty() {
                                                    if !text.is_empty() {
                                                        text.push('\n');
                                                    }
                                                    text.push_str(&sub_txt);
                                                }
                                            }
                                            RawContent::Other => {}
                                        }
                                    }
                                }
                            }
                            RawContent::Text(s) => {
                                text = strip_html_tags(&s);
                                content_html = Some(s);
                            }
                            RawContent::Other => {}
                        }
                    }
                    _ => match content {
                        RawContent::Array(arr) => {
                            let (parsed_spans, joined) = parse_raw_spans(arr);
                            spans = parsed_spans;
                            text = joined;
                        }
                        RawContent::Text(s) => {
                            text = s;
                        }
                        RawContent::Other => {}
                    },
                }
            }

            blocks.push(DocumentBlock {
                id: format!("{doc_id}-p{page_idx}-b{index}"),
                page_idx,
                index,
                block_type,
                bbox,
                content_html,
                text,
                latex,
                image_path,
                level,
                rotation_deg,
                spans,
            });
        }

        pages.push(ParsedPage {
            page_idx,
            width_pt,
            height_pt,
            blocks,
        });
    }

    Ok(ParsedDocument {
        schema_version: format!("{schema} {schema_ver}"),
        doc_id: doc_id.to_string(),
        tier,
        parse_mode,
        engine_id: engine_id.to_string(),
        pages,
    })
}

/// Middle JSON 2.1 stores the body-plus-caption union on the parent block.
/// Folio overlays and crops keep the body box when the body carries its own bbox.
fn visual_body_bbox(content: &Option<RawContent>) -> Option<&RawBbox> {
    let Some(RawContent::Array(items)) = content else {
        return None;
    };
    for sub in items {
        let sub_ty = sub.kind.as_deref().unwrap_or("");
        if matches!(
            sub_ty,
            "table_body" | "image_body" | "chart_body" | "code_body" | "algorithm_body"
        ) {
            if let Some(bbox) = sub.bbox.as_ref() {
                return Some(bbox);
            }
        }
    }
    None
}

fn strip_html_tags(html: &str) -> String {
    let bytes = html.as_bytes();
    let mut out = String::with_capacity(bytes.len());
    let mut need_space = false;
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'<' {
            let next = bytes.get(i + 1).copied();
            let looks_like_tag =
                next.is_some_and(|c| c.is_ascii_alphabetic() || matches!(c, b'/' | b'!' | b'?'));
            if looks_like_tag {
                if let Some(gt_rel) = bytes[i + 1..].iter().position(|&c| c == b'>') {
                    need_space = true;
                    i += 1 + gt_rel + 1;
                    continue;
                }
            }
        }
        if b == b'&' {
            if let Some((ch, consumed)) = crate::core::decode_entity_at(&html[i + 1..]) {
                if ch.is_whitespace() {
                    need_space = true;
                } else {
                    if need_space && !out.is_empty() {
                        out.push(' ');
                    }
                    need_space = false;
                    out.push(ch);
                }
                i += 1 + consumed;
                continue;
            }
        }
        if b.is_ascii_whitespace() {
            need_space = true;
            i += 1;
            continue;
        }
        let ch = html[i..].chars().next().unwrap();
        if ch.is_whitespace() {
            need_space = true;
        } else {
            if need_space && !out.is_empty() {
                out.push(' ');
            }
            need_space = false;
            out.push(ch);
        }
        i += ch.len_utf8();
    }
    out
}

fn map_mineru_cloud_error(code: &str, msg: &str) -> OcrError {
    let detail = match code {
        "A0211" => "JWT 令牌无效或已过期",
        "-60002" => "不支持的文件格式",
        "-60005" => "文件大小超过 200 MB 上限",
        "-60006" => "文档页数超过服务端上限",
        _ => msg,
    };
    OcrError::RemoteApi {
        code: code.to_string(),
        message: detail.to_string(),
    }
}

/// MinerU driver supporting BOTH:
/// - **Local 4.5.6 JSON Tasks API** (`POST /v1/tasks` -> `PUT /uploads/{file_id}` -> poll -> ZIP)
/// - **Cloud `/api/v4` presigned batch API** (`POST /file-urls/batch` -> `PUT` -> poll -> `full_zip_url`)
#[derive(Debug, Clone)]
pub struct MinerUV1Driver {
    pub driver_id: String,
    pub base_url: String,
    pub api_key: Option<String>,
    pub cloud_mode: bool,
    pub poll_interval: Duration,
    pub timeout: Duration,
}

impl MinerUV1Driver {
    pub fn local(base_url: impl Into<String>, api_key: Option<String>) -> Self {
        Self {
            driver_id: "mineru_local".to_string(),
            base_url: base_url.into().trim_end_matches('/').to_string(),
            api_key,
            cloud_mode: false,
            poll_interval: Duration::from_millis(150),
            timeout: Duration::from_secs(300),
        }
    }

    pub fn cloud(api_key: impl Into<String>) -> Self {
        Self {
            driver_id: "mineru_cloud".to_string(),
            base_url: "https://mineru.net/api/v4".to_string(),
            api_key: Some(api_key.into()),
            cloud_mode: true,
            poll_interval: Duration::from_millis(500),
            timeout: Duration::from_secs(600),
        }
    }

    fn apply_auth(&self, req: crate::core::http::HttpRequest) -> crate::core::http::HttpRequest {
        if let Some(key) = &self.api_key {
            if !key.trim().is_empty() {
                return req.bearer_auth(key.trim());
            }
        }
        req
    }

    fn apply_auth_if_same_origin(
        &self,
        target_url: &str,
        req: crate::core::http::HttpRequest,
    ) -> crate::core::http::HttpRequest {
        if same_origin(&self.base_url, target_url) {
            self.apply_auth(req)
        } else {
            req
        }
    }

    /// Cancel a running local MinerU 4.5.6 task via `POST /v1/tasks/{task_id}/cancel`
    /// under a strict bounded timeout so a stuck local server never deadlocks the queue.
    pub async fn cancel_task(&self, task_id: &str, http: &HttpClient) -> Result<(), OcrError> {
        let url = format!("{}/tasks/{task_id}/cancel", self.base_url);
        let deadline = tokio::time::Instant::now() + MINERU_CANCEL_TIMEOUT;
        send_and_read_ok_until(
            self.apply_auth(http.request(Method::POST, &url)?),
            MAX_HTTP_JSON_BYTES,
            &CancellationToken::new(),
            deadline,
            &format!("cancel {task_id}"),
        )
        .await?;
        Ok(())
    }

    /// Parse a document and retain the raw extracted ZIP bundle (`middle_json`, `markdown`, `images/*`)
    /// so callers can persist cropped formula/table assets and raw snapshots cleanly.
    pub async fn parse_with_assets(
        &self,
        req: OcrRequest,
        http: &HttpClient,
        cancel: CancellationToken,
    ) -> Result<(ParsedDocument, ExtractedMinerUZip), OcrError> {
        if self.cloud_mode {
            self.parse_cloud(req, http, cancel).await
        } else {
            self.parse_local(req, http, cancel).await
        }
    }

    async fn parse_local(
        &self,
        req: OcrRequest,
        http: &HttpClient,
        cancel: CancellationToken,
    ) -> Result<(ParsedDocument, ExtractedMinerUZip), OcrError> {
        validate_mineru_filename(&req.file_name)?;
        let tier_str = req.tier.mineru_tier();
        let mode_str = match req.parse_mode {
            ParseMode::Auto => "auto",
            ParseMode::Txt => "txt",
            ParseMode::Ocr => "ocr",
        };

        // Step 1: POST /v1/tasks (strict JSON, NO query params)
        if req.file_bytes.is_empty() {
            return Err(OcrError::InvalidInput("输入文件内容为空".into()));
        }
        let create_url = format!("{}/tasks", self.base_url);
        let is_pdf = req.mime_type.eq_ignore_ascii_case("application/pdf")
            || req.file_name.to_ascii_lowercase().ends_with(".pdf");
        let page_range = if is_pdf {
            req.page_range.clone().unwrap_or_default()
        } else {
            String::new()
        };
        let mut file_entry = json!({
            "file_name": req.file_name,
            "bytes": req.file_bytes.len(),
        });
        let mut create_body = json!({
            "tier": tier_str,
            "ocr_mode": mode_str,
            "output_formats": ["default"],
            "files": []
        });
        if !page_range.is_empty() {
            create_body["page_range"] = json!(page_range.clone());
            file_entry["page_range"] = json!(page_range);
        }
        create_body["files"] = json!([file_entry]);

        let deadline = tokio::time::Instant::now() + self.timeout;
        let created_bytes = send_and_read_ok_until(
            self.apply_auth(http.request(Method::POST, &create_url)?.json(&create_body)),
            MAX_HTTP_JSON_BYTES,
            &cancel,
            deadline,
            &req.doc_id,
        )
        .await?;
        let created: Value =
            serde_json::from_slice(&created_bytes).map_err(|e| OcrError::Json(e.to_string()))?;
        let task_id = created
            .get("task_id")
            .and_then(|v| v.as_str())
            .ok_or_else(|| OcrError::Json("POST /v1/tasks 缺少 task_id".into()))?
            .to_string();
        let file_entry = created
            .get("files")
            .and_then(|v| v.as_array())
            .and_then(|a| a.first())
            .ok_or_else(|| OcrError::Json("POST /v1/tasks 缺少 files[0]".into()))?;
        let file_id = file_entry
            .get("file_id")
            .and_then(|v| v.as_str())
            .ok_or_else(|| OcrError::Json("files[0] 缺少 file_id".into()))?
            .to_string();
        let upload_url = file_entry
            .get("upload")
            .and_then(|u| u.get("url"))
            .and_then(|v| v.as_str())
            .map(str::to_string)
            .unwrap_or_else(|| format!("{}/tasks/{task_id}/uploads/{file_id}", self.base_url));

        // Step 2: PUT raw binary bytes to upload URL (only forward Authorization on same origin)
        let put_req = self.apply_auth_if_same_origin(
            &upload_url,
            http.request(Method::PUT, &upload_url)?
                .try_header("Content-Type", "application/octet-stream")?
                .body(req.file_bytes.as_ref().clone()),
        );
        send_and_read_ok_until(put_req, MAX_HTTP_JSON_BYTES, &cancel, deadline, &task_id).await?;

        // Step 3: Poll GET /v1/tasks/{task_id}
        let poll_url = format!("{}/tasks/{task_id}", self.base_url);
        let result_url = loop {
            if cancel.is_cancelled() {
                let _ = self.cancel_task(&task_id, http).await;
                return Err(OcrError::Canceled);
            }
            if tokio::time::Instant::now() >= deadline {
                return Err(OcrError::Timeout(task_id));
            }
            let poll_bytes = send_and_read_ok_until(
                self.apply_auth(http.request(Method::GET, &poll_url)?),
                MAX_HTTP_JSON_BYTES,
                &cancel,
                deadline,
                &task_id,
            )
            .await?;
            let detail: Value =
                serde_json::from_slice(&poll_bytes).map_err(|e| OcrError::Json(e.to_string()))?;
            let status = detail.get("status").and_then(|v| v.as_str()).unwrap_or("");
            match status {
                "completed" | "partial" => {
                    let ru = detail
                        .get("files")
                        .and_then(|v| v.as_array())
                        .and_then(|a| a.first())
                        .and_then(|f| f.get("result_url"))
                        .and_then(|v| v.as_str())
                        .map(|s| {
                            if s.starts_with("http://") || s.starts_with("https://") {
                                s.to_string()
                            } else {
                                let origin =
                                    self.base_url.strip_suffix("/v1").unwrap_or(&self.base_url);
                                format!("{origin}{s}")
                            }
                        })
                        .unwrap_or_else(|| format!("{}/files/{file_id}/content", self.base_url));
                    break ru;
                }
                "failed" => {
                    let msg = detail
                        .get("files")
                        .and_then(|v| v.as_array())
                        .and_then(|a| a.first())
                        .and_then(|f| f.get("error"))
                        .and_then(|e| e.get("message"))
                        .and_then(|v| v.as_str())
                        .unwrap_or("MinerU 本地解析失败");
                    return Err(OcrError::RemoteApi {
                        code: "failed".into(),
                        message: msg.to_string(),
                    });
                }
                "canceled" => return Err(OcrError::Canceled),
                _ => {
                    tokio::select! {
                        _ = cancel.cancelled() => {
                            let _ = self.cancel_task(&task_id, http).await;
                            return Err(OcrError::Canceled);
                        }
                        _ = tokio::time::sleep(self.poll_interval) => {}
                    }
                }
            }
        };

        // Step 4: GET /v1/files/{file_id}/content ZIP -> bounded download -> extract
        let zip_bytes = send_and_read_ok_until(
            self.apply_auth_if_same_origin(&result_url, http.request(Method::GET, &result_url)?),
            MAX_HTTP_ZIP_BYTES,
            &cancel,
            deadline,
            &task_id,
        )
        .await?;
        let extracted = extract_mineru_zip(&zip_bytes)?;
        let doc =
            parse_docvortex_middle_json(&req.doc_id, &self.driver_id, &extracted.middle_json)?;
        Ok((doc, extracted))
    }

    async fn parse_cloud(
        &self,
        req: OcrRequest,
        http: &HttpClient,
        cancel: CancellationToken,
    ) -> Result<(ParsedDocument, ExtractedMinerUZip), OcrError> {
        let model_version = req
            .model_override
            .clone()
            .unwrap_or_else(|| "vlm".to_string());
        let batch_url = format!("{}/file-urls/batch", self.base_url);
        let body = json!({
            "model_version": model_version,
            "enable_formula": true,
            "enable_table": true,
            "files": [{
                "name": req.file_name,
                "is_ocr": req.parse_mode == ParseMode::Ocr,
                "page_ranges": req.page_range
            }]
        });

        let deadline = tokio::time::Instant::now() + self.timeout;
        let batch_bytes = send_and_read_ok_until(
            self.apply_auth(http.request(Method::POST, &batch_url)?.json(&body)),
            MAX_HTTP_JSON_BYTES,
            &cancel,
            deadline,
            &req.doc_id,
        )
        .await?;
        let val: Value =
            serde_json::from_slice(&batch_bytes).map_err(|e| OcrError::Json(e.to_string()))?;
        let code_str = val
            .get("code")
            .map(|c| {
                if let Some(s) = c.as_str() {
                    s.to_string()
                } else {
                    c.to_string()
                }
            })
            .unwrap_or_default();
        if code_str != "0" {
            let msg = val
                .get("msg")
                .and_then(|v| v.as_str())
                .unwrap_or("云端错误");
            return Err(map_mineru_cloud_error(&code_str, msg));
        }

        let batch_id = val
            .get("data")
            .and_then(|d| d.get("batch_id"))
            .and_then(|v| v.as_str())
            .ok_or_else(|| OcrError::Json("缺少 data.batch_id".into()))?
            .to_string();
        // Issue #4264: correlate strictly by array index 0
        let presigned_url = val
            .get("data")
            .and_then(|d| d.get("file_urls"))
            .and_then(|u| u.as_array())
            .and_then(|a| a.first())
            .and_then(|v| v.as_str())
            .ok_or_else(|| OcrError::Json("缺少 data.file_urls[0]".into()))?
            .to_string();

        // Presigned PUT MUST omit Authorization header
        send_and_read_ok_until(
            http.request(Method::PUT, &presigned_url)?
                .body(req.file_bytes.as_ref().clone()),
            MAX_HTTP_JSON_BYTES,
            &cancel,
            deadline,
            &batch_id,
        )
        .await?;

        let poll_url = format!("{}/extract-results/batch/{batch_id}", self.base_url);
        let zip_url = loop {
            if cancel.is_cancelled() {
                return Err(OcrError::Canceled);
            }
            if tokio::time::Instant::now() >= deadline {
                return Err(OcrError::Timeout(batch_id));
            }
            let poll_bytes = send_and_read_ok_until(
                self.apply_auth(http.request(Method::GET, &poll_url)?),
                MAX_HTTP_JSON_BYTES,
                &cancel,
                deadline,
                &batch_id,
            )
            .await?;
            let pv: Value =
                serde_json::from_slice(&poll_bytes).map_err(|e| OcrError::Json(e.to_string()))?;
            let entry = pv
                .get("data")
                .and_then(|d| d.get("extract_result"))
                .and_then(|a| a.as_array())
                .and_then(|a| a.first())
                .ok_or_else(|| OcrError::Json("缺少 extract_result[0]".into()))?;
            let state = entry.get("state").and_then(|v| v.as_str()).unwrap_or("");
            match state {
                "done" => {
                    let url = entry
                        .get("full_zip_url")
                        .and_then(|v| v.as_str())
                        .ok_or_else(|| OcrError::Json("done 状态缺少 full_zip_url".into()))?
                        .to_string();
                    break url;
                }
                "failed" => {
                    let msg = entry
                        .get("err_msg")
                        .and_then(|v| v.as_str())
                        .unwrap_or("MinerU Cloud 解析失败");
                    return Err(OcrError::RemoteApi {
                        code: "failed".into(),
                        message: msg.to_string(),
                    });
                }
                _ => {
                    tokio::select! {
                        _ = cancel.cancelled() => return Err(OcrError::Canceled),
                        _ = tokio::time::sleep(self.poll_interval) => {}
                    }
                }
            }
        };

        let zip_bytes = send_and_read_ok_until(
            http.request(Method::GET, &zip_url)?,
            MAX_HTTP_ZIP_BYTES,
            &cancel,
            deadline,
            &batch_id,
        )
        .await?;
        let extracted = extract_mineru_zip(&zip_bytes)?;
        let doc =
            parse_docvortex_middle_json(&req.doc_id, &self.driver_id, &extracted.middle_json)?;
        Ok((doc, extracted))
    }
}

#[async_trait]
impl DocumentParser for MinerUV1Driver {
    fn id(&self) -> &str {
        &self.driver_id
    }

    async fn parse(
        &self,
        req: OcrRequest,
        http: &HttpClient,
        cancel: CancellationToken,
    ) -> Result<ParsedDocument, OcrError> {
        let (doc, _) = self.parse_with_assets(req, http, cancel).await?;
        Ok(doc)
    }
}

// =============================================================================
// StructuredDocApiDriver — Unified parameterized cloud OCR driver
// =============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StructuredOcrKind {
    PaddleOcrVl,
    TextInXParse,
    LlamaParseV2,
    MistralOcr41,
    Reducto,
    AzureDocIntelV4,
}

#[derive(Debug, Clone)]
pub struct StructuredDocApiDriver {
    pub driver_id: String,
    pub kind: StructuredOcrKind,
    pub base_url: String,
    pub api_key: Option<String>,
    /// Used by TextIn xParse (`x-ti-app-id`).
    pub app_id: Option<String>,
    pub poll_interval: Duration,
    pub timeout: Duration,
}

impl StructuredDocApiDriver {
    pub fn new(
        kind: StructuredOcrKind,
        base_url: impl Into<String>,
        api_key: Option<String>,
        app_id: Option<String>,
    ) -> Self {
        let driver_id = match kind {
            StructuredOcrKind::PaddleOcrVl => "paddleocr_vl",
            StructuredOcrKind::TextInXParse => "textin",
            StructuredOcrKind::LlamaParseV2 => "llamaparse",
            StructuredOcrKind::MistralOcr41 => "mistral",
            StructuredOcrKind::Reducto => "reducto",
            StructuredOcrKind::AzureDocIntelV4 => "azure_doc_intel",
        }
        .to_string();
        Self {
            driver_id,
            kind,
            base_url: base_url.into().trim_end_matches('/').to_string(),
            api_key,
            app_id,
            poll_interval: Duration::from_millis(400),
            timeout: Duration::from_secs(300),
        }
    }
}

/// Validate TextIn xParse DPI (`72 | 144 | 216` only; anything else causes error `40427`).
pub fn validate_textin_dpi(dpi: u32) -> Result<u32, OcrError> {
    if matches!(dpi, 72 | 144 | 216) {
        Ok(dpi)
    } else {
        Err(OcrError::InvalidInput(format!(
            "TextIn DPI 仅支持 72 / 144 / 216，收到 {dpi}"
        )))
    }
}

/// Validate LlamaParse v2 `tier` requires `version`.
pub fn validate_llamaparse_tier_version(
    tier: Option<&str>,
    version: Option<&str>,
) -> Result<(), OcrError> {
    if tier.is_some_and(|t| !t.trim().is_empty()) && !version.is_some_and(|v| !v.trim().is_empty())
    {
        return Err(OcrError::InvalidInput(
            "LlamaParse v2 指定 tier 时必须同时提供 version".into(),
        ));
    }
    Ok(())
}

/// Guard against empty model names and bare `"mistral-ocr-4"` alias (case-insensitive)
/// which fails on `api.us.mistral.ai`.
pub fn validate_mistral_ocr_model(model: &str) -> Result<String, OcrError> {
    let trimmed = model.trim();
    if trimmed.is_empty() {
        return Err(OcrError::InvalidInput(
            "Mistral OCR 模型名称不能为空".into(),
        ));
    }
    if trimmed.eq_ignore_ascii_case("mistral-ocr-4") {
        return Err(OcrError::InvalidInput(
            "美国区不支持 mistral-ocr-4 别名，请使用 mistral-ocr-4-1 或 mistral-ocr-latest".into(),
        ));
    }
    Ok(trimmed.to_string())
}

fn aabb_from_flat_points(pts: &[f64], w: f64, h: f64) -> Result<NormalizedRect, OcrError> {
    if pts.len() < 4 || !pts.len().is_multiple_of(2) || w <= 0.0 || h <= 0.0 {
        return Err(OcrError::Bbox("无效多边形或页面尺寸".into()));
    }
    let (mut min_x, mut min_y) = (f64::INFINITY, f64::INFINITY);
    let (mut max_x, mut max_y) = (f64::NEG_INFINITY, f64::NEG_INFINITY);
    for pair in pts.as_chunks::<2>().0 {
        min_x = min_x.min(pair[0]);
        max_x = max_x.max(pair[0]);
        min_y = min_y.min(pair[1]);
        max_y = max_y.max(pair[1]);
    }
    NormalizedRect::clamped(
        (min_x / w) as f32,
        (min_y / h) as f32,
        (max_x / w) as f32,
        (max_y / h) as f32,
    )
    .map_err(|e| OcrError::Bbox(e.to_string()))
}

/// Normalize LlamaParse v2 `{x, y, w, h, r?}` PDF-point bbox by rotating corners
/// clockwise around the box center BEFORE dividing by non-square `(page_width, page_height)`.
pub fn normalize_llamaparse_bbox(
    x: f64,
    y: f64,
    w: f64,
    h: f64,
    r_deg: f64,
    page_w: f64,
    page_h: f64,
) -> Result<NormalizedRect, OcrError> {
    if page_w <= 0.0 || page_h <= 0.0 {
        return Err(OcrError::Bbox("LlamaParse 页面尺寸无效".into()));
    }
    let cx = x + w * 0.5;
    let cy = y + h * 0.5;
    let rad = r_deg.to_radians();
    let (sin_r, cos_r) = rad.sin_cos();

    let corners = [(x, y), (x + w, y), (x + w, y + h), (x, y + h)];
    let mut flat = Vec::with_capacity(8);
    for (px, py) in corners {
        let dx = px - cx;
        let dy = py - cy;
        let rx = cx + dx * cos_r - dy * sin_r;
        let ry = cy + dx * sin_r + dy * cos_r;
        flat.push(rx);
        flat.push(ry);
    }
    aabb_from_flat_points(&flat, page_w, page_h)
}

fn make_simple_block(
    doc_id: &str,
    page_idx: u32,
    index: u32,
    block_type: BlockType,
    bbox: NormalizedRect,
    content: String,
    strip_table_html: bool,
) -> DocumentBlock {
    let content_html =
        (strip_table_html && block_type == BlockType::Table).then(|| content.clone());
    let latex = (strip_table_html && block_type == BlockType::Equation).then(|| content.clone());
    let text = if strip_table_html && block_type == BlockType::Table {
        strip_html_tags(&content)
    } else {
        content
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

/// Normalize PaddleOCR-VL 1.8 self-hosted `/layout-parsing` JSON response.
pub fn normalize_paddleocr_vl(doc_id: &str, json_bytes: &[u8]) -> Result<ParsedDocument, OcrError> {
    let root: Value =
        serde_json::from_slice(json_bytes).map_err(|e| OcrError::Json(e.to_string()))?;
    let results = root
        .get("result")
        .and_then(|r| r.get("layoutParsingResults"))
        .and_then(|a| a.as_array())
        .ok_or_else(|| OcrError::Json("PaddleOCR-VL 缺少 result.layoutParsingResults".into()))?;

    let mut pages = Vec::with_capacity(results.len());
    for (idx, item) in results.iter().enumerate() {
        let pruned = item
            .get("prunedResult")
            .ok_or_else(|| OcrError::Json("缺少 prunedResult".into()))?;
        let w = pruned.get("width").and_then(|v| v.as_f64()).unwrap_or(1.0);
        let h = pruned.get("height").and_then(|v| v.as_f64()).unwrap_or(1.0);
        let mut blocks = Vec::new();
        if let Some(list) = pruned.get("parsing_res_list").and_then(|v| v.as_array()) {
            for (bi, b) in list.iter().enumerate() {
                let coords: Vec<f64> = b
                    .get("block_bbox")
                    .and_then(|v| v.as_array())
                    .map(|a| a.iter().filter_map(|x| x.as_f64()).collect())
                    .unwrap_or_default();
                let bbox = aabb_from_flat_points(&coords, w, h)?;
                let label = b
                    .get("block_label")
                    .and_then(|v| v.as_str())
                    .unwrap_or("text");
                let bt = parse_block_type(label);
                let content = b
                    .get("block_content")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                blocks.push(make_simple_block(
                    doc_id, idx as u32, bi as u32, bt, bbox, content, true,
                ));
            }
        }
        pages.push(ParsedPage {
            page_idx: idx as u32,
            width_pt: Some(w as f32),
            height_pt: Some(h as f32),
            blocks,
        });
    }

    Ok(ParsedDocument {
        schema_version: "paddleocr_vl 1.8".into(),
        doc_id: doc_id.into(),
        tier: ParseTier::Standard,
        parse_mode: ParseMode::Ocr,
        engine_id: "paddleocr_vl".into(),
        pages,
    })
}

/// Normalize TextIn xParse JSON response (supports both integer pixel quads and normalized v3 float quads).
pub fn normalize_textin_xparse(
    doc_id: &str,
    json_bytes: &[u8],
) -> Result<ParsedDocument, OcrError> {
    let root: Value =
        serde_json::from_slice(json_bytes).map_err(|e| OcrError::Json(e.to_string()))?;
    let result = root
        .get("result")
        .ok_or_else(|| OcrError::Json("TextIn 缺少 result".into()))?;

    let mut page_dims: HashMap<u32, (f64, f64)> = HashMap::new();
    if let Some(pages) = result.get("pages").and_then(|v| v.as_array()) {
        for p in pages {
            let pid = p.get("page_id").and_then(|v| v.as_u64()).unwrap_or(1) as u32;
            let w = p.get("width").and_then(|v| v.as_f64()).unwrap_or(1.0);
            let h = p.get("height").and_then(|v| v.as_f64()).unwrap_or(1.0);
            page_dims.insert(pid, (w, h));
        }
    }

    let mut grouped: HashMap<u32, Vec<DocumentBlock>> = HashMap::new();
    if let Some(details) = result.get("detail").and_then(|v| v.as_array()) {
        for (idx, d) in details.iter().enumerate() {
            let page_id_1based = d.get("page_id").and_then(|v| v.as_u64()).unwrap_or(1) as u32;
            let page_idx = page_id_1based.saturating_sub(1);
            let raw_pos = d
                .get("position")
                .or_else(|| d.get("coordinates"))
                .and_then(|v| v.as_array());
            let has_float_token = raw_pos.is_some_and(|arr| arr.iter().any(|v| v.is_f64()));
            let pos: Vec<f64> = raw_pos
                .map(|a| a.iter().filter_map(|x| x.as_f64()).collect())
                .unwrap_or_default();
            // Integer pixel quads (even `[0,0,1,0,1,1,0,1]`) stay in pixel space;
            // normalized v3 float quads (including slight overshoot like `1.01`) use `[0,1]` clamping.
            let is_normalized = has_float_token
                && !pos.is_empty()
                && pos
                    .iter()
                    .all(|&v| v.is_finite() && (-0.5..=1.5).contains(&v));
            let bbox = if is_normalized {
                aabb_from_flat_points(&pos, 1.0, 1.0)?
            } else {
                let (w, h) = page_dims
                    .get(&page_id_1based)
                    .copied()
                    .unwrap_or((1.0, 1.0));
                aabb_from_flat_points(&pos, w, h)?
            };
            let outline = d
                .get("outline_level")
                .and_then(|v| v.as_i64())
                .unwrap_or(-1);
            let bt = if outline == 1 {
                BlockType::DocTitle
            } else if outline > 1 {
                BlockType::ParagraphTitle
            } else {
                BlockType::Text
            };
            let text = d
                .get("text")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let block_idx = d
                .get("paragraph_id")
                .and_then(|v| v.as_u64())
                .unwrap_or(idx as u64) as u32;
            grouped.entry(page_idx).or_default().push(DocumentBlock {
                id: format!("{doc_id}-p{page_idx}-b{block_idx}"),
                page_idx,
                index: block_idx,
                block_type: bt,
                bbox,
                content_html: None,
                text,
                latex: None,
                image_path: None,
                level: (outline > 0).then_some(outline as u8),
                rotation_deg: 0.0,
                spans: Vec::new(),
            });
        }
    }

    let mut page_keys: Vec<u32> = grouped.keys().copied().collect();
    page_keys.sort();
    let pages = page_keys
        .into_iter()
        .map(|page_idx| {
            let (w, h) = page_dims
                .get(&(page_idx + 1))
                .map(|(w, h)| (Some(*w as f32), Some(*h as f32)))
                .unwrap_or((None, None));
            ParsedPage {
                page_idx,
                width_pt: w,
                height_pt: h,
                blocks: grouped.remove(&page_idx).unwrap_or_default(),
            }
        })
        .collect();

    Ok(ParsedDocument {
        schema_version: "textin_xparse v1".into(),
        doc_id: doc_id.into(),
        tier: ParseTier::Standard,
        parse_mode: ParseMode::Auto,
        engine_id: "textin".into(),
        pages,
    })
}

/// Normalize LlamaParse v2 `GET /api/v2/parse/{job_id}?expand=items` response.
pub fn normalize_llamaparse_v2(
    doc_id: &str,
    json_bytes: &[u8],
) -> Result<ParsedDocument, OcrError> {
    let root: Value =
        serde_json::from_slice(json_bytes).map_err(|e| OcrError::Json(e.to_string()))?;
    // Critical: status lives under `.job.status` on GET!
    if let Some(status) = root
        .get("job")
        .and_then(|j| j.get("status"))
        .and_then(|v| v.as_str())
    {
        if matches!(status, "FAILED" | "ERROR" | "CANCELLED") {
            return Err(OcrError::RemoteApi {
                code: status.into(),
                message: "LlamaParse v2 任务失败".into(),
            });
        }
    }

    let raw_pages = root
        .get("items")
        .and_then(|i| i.get("pages"))
        .and_then(|p| p.as_array())
        .ok_or_else(|| OcrError::Json("LlamaParse v2 缺少 items.pages".into()))?;

    let mut pages = Vec::with_capacity(raw_pages.len());
    for (pi, p) in raw_pages.iter().enumerate() {
        let page_idx = p
            .get("page_number")
            .and_then(|v| v.as_u64())
            .map(|n| n.saturating_sub(1) as u32)
            .unwrap_or(pi as u32);
        let pw = p
            .get("page_width")
            .and_then(|v| v.as_f64())
            .unwrap_or(612.0);
        let ph = p
            .get("page_height")
            .and_then(|v| v.as_f64())
            .unwrap_or(792.0);

        let mut blocks = Vec::new();
        if let Some(items) = p.get("items").and_then(|v| v.as_array()) {
            for (bi, it) in items.iter().enumerate() {
                let b = it
                    .get("bBox")
                    .ok_or_else(|| OcrError::Bbox("LlamaParse item 缺少 bBox".into()))?;
                let x = b.get("x").and_then(|v| v.as_f64()).unwrap_or(0.0);
                let y = b.get("y").and_then(|v| v.as_f64()).unwrap_or(0.0);
                let w = b.get("w").and_then(|v| v.as_f64()).unwrap_or(0.0);
                let h = b.get("h").and_then(|v| v.as_f64()).unwrap_or(0.0);
                let r = b.get("r").and_then(|v| v.as_f64()).unwrap_or(0.0);
                let bbox = normalize_llamaparse_bbox(x, y, w, h, r, pw, ph)?;
                let bt =
                    parse_block_type(it.get("type").and_then(|v| v.as_str()).unwrap_or("text"));
                let text = it
                    .get("value")
                    .or_else(|| it.get("md"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let level = it.get("lvl").and_then(|v| v.as_u64()).map(|l| l as u8);
                blocks.push(DocumentBlock {
                    id: format!("{doc_id}-p{page_idx}-b{bi}"),
                    page_idx,
                    index: bi as u32,
                    block_type: bt,
                    bbox,
                    content_html: None,
                    text,
                    latex: None,
                    image_path: None,
                    level,
                    rotation_deg: r as f32,
                    spans: Vec::new(),
                });
            }
        }
        pages.push(ParsedPage {
            page_idx,
            width_pt: Some(pw as f32),
            height_pt: Some(ph as f32),
            blocks,
        });
    }

    Ok(ParsedDocument {
        schema_version: "llamaparse v2".into(),
        doc_id: doc_id.into(),
        tier: ParseTier::Standard,
        parse_mode: ParseMode::Auto,
        engine_id: "llamaparse".into(),
        pages,
    })
}

/// Normalize Mistral OCR 4.1 `/v1/ocr` JSON response (0-based pages, screenshot pixels).
pub fn normalize_mistral_ocr_4_1(
    doc_id: &str,
    json_bytes: &[u8],
) -> Result<ParsedDocument, OcrError> {
    let root: Value =
        serde_json::from_slice(json_bytes).map_err(|e| OcrError::Json(e.to_string()))?;
    let raw_pages = root
        .get("pages")
        .and_then(|v| v.as_array())
        .ok_or_else(|| OcrError::Json("Mistral OCR 缺少 pages".into()))?;

    let mut pages = Vec::with_capacity(raw_pages.len());
    for (pi, p) in raw_pages.iter().enumerate() {
        let page_idx = p.get("index").and_then(|v| v.as_u64()).unwrap_or(pi as u64) as u32;
        let dims = p.get("dimensions");
        let w = dims
            .and_then(|d| d.get("width"))
            .and_then(|v| v.as_f64())
            .unwrap_or(1.0);
        let h = dims
            .and_then(|d| d.get("height"))
            .and_then(|v| v.as_f64())
            .unwrap_or(1.0);

        let mut blocks = Vec::new();
        if let Some(raw_blocks) = p.get("blocks").and_then(|v| v.as_array()) {
            for (bi, b) in raw_blocks.iter().enumerate() {
                let x0 = b.get("top_left_x").and_then(|v| v.as_f64()).unwrap_or(0.0);
                let y0 = b.get("top_left_y").and_then(|v| v.as_f64()).unwrap_or(0.0);
                let x1 = b
                    .get("bottom_right_x")
                    .and_then(|v| v.as_f64())
                    .unwrap_or(0.0);
                let y1 = b
                    .get("bottom_right_y")
                    .and_then(|v| v.as_f64())
                    .unwrap_or(0.0);
                let bbox = NormalizedRect::clamped(
                    (x0 / w) as f32,
                    (y0 / h) as f32,
                    (x1 / w) as f32,
                    (y1 / h) as f32,
                )
                .map_err(|e| OcrError::Bbox(e.to_string()))?;
                let bt = parse_block_type(b.get("type").and_then(|v| v.as_str()).unwrap_or("text"));
                let content = b
                    .get("content")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                blocks.push(make_simple_block(
                    doc_id, page_idx, bi as u32, bt, bbox, content, true,
                ));
            }
        }
        pages.push(ParsedPage {
            page_idx,
            width_pt: Some(w as f32),
            height_pt: Some(h as f32),
            blocks,
        });
    }

    Ok(ParsedDocument {
        schema_version: "mistral-ocr-4-1".into(),
        doc_id: doc_id.into(),
        tier: ParseTier::Standard,
        parse_mode: ParseMode::Ocr,
        engine_id: "mistral".into(),
        pages,
    })
}

/// Normalize Reducto `/parse` inline chunks JSON (`result.type == "full"`).
pub fn normalize_reducto_parse(
    doc_id: &str,
    json_bytes: &[u8],
) -> Result<ParsedDocument, OcrError> {
    let root: Value =
        serde_json::from_slice(json_bytes).map_err(|e| OcrError::Json(e.to_string()))?;
    let chunks = root
        .get("result")
        .and_then(|r| r.get("chunks"))
        .or_else(|| root.get("chunks"))
        .and_then(|v| v.as_array())
        .ok_or_else(|| OcrError::Json("Reducto 响应缺少 chunks".into()))?;

    let mut grouped: HashMap<u32, Vec<DocumentBlock>> = HashMap::new();
    for chunk in chunks {
        let Some(raw_blocks) = chunk.get("blocks").and_then(|v| v.as_array()) else {
            continue;
        };
        for b in raw_blocks {
            let bbox_obj = b
                .get("bbox")
                .ok_or_else(|| OcrError::Bbox("Reducto block 缺少 bbox".into()))?;
            let left = bbox_obj.get("left").and_then(|v| v.as_f64()).unwrap_or(0.0);
            let top = bbox_obj.get("top").and_then(|v| v.as_f64()).unwrap_or(0.0);
            let width = bbox_obj
                .get("width")
                .and_then(|v| v.as_f64())
                .unwrap_or(0.0);
            let height = bbox_obj
                .get("height")
                .and_then(|v| v.as_f64())
                .unwrap_or(0.0);
            let page_1 = bbox_obj.get("page").and_then(|v| v.as_u64()).unwrap_or(1) as u32;
            let page_idx = page_1.saturating_sub(1);
            let bbox = NormalizedRect::clamped(
                left as f32,
                top as f32,
                (left + width) as f32,
                (top + height) as f32,
            )
            .map_err(|e| OcrError::Bbox(e.to_string()))?;
            let bt = parse_block_type(b.get("type").and_then(|v| v.as_str()).unwrap_or("Text"));
            let content = b
                .get("content")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let list = grouped.entry(page_idx).or_default();
            let bi = list.len() as u32;
            list.push(make_simple_block(
                doc_id, page_idx, bi, bt, bbox, content, true,
            ));
        }
    }

    let mut page_keys: Vec<u32> = grouped.keys().copied().collect();
    page_keys.sort();
    let pages = page_keys
        .into_iter()
        .map(|page_idx| ParsedPage {
            page_idx,
            width_pt: None,
            height_pt: None,
            blocks: grouped.remove(&page_idx).unwrap_or_default(),
        })
        .collect();

    Ok(ParsedDocument {
        schema_version: "reducto parse".into(),
        doc_id: doc_id.into(),
        tier: ParseTier::Standard,
        parse_mode: ParseMode::Auto,
        engine_id: "reducto".into(),
        pages,
    })
}

/// Normalize Azure Document Intelligence v4 (`api-version=2024-11-30`) layout JSON.
///
/// Deduplicates table cell text that Azure emits in BOTH `tables[].cells[]` and `paragraphs[]`
/// by checking span offset ranges!
pub fn normalize_azure_v4(doc_id: &str, json_bytes: &[u8]) -> Result<ParsedDocument, OcrError> {
    let root: Value =
        serde_json::from_slice(json_bytes).map_err(|e| OcrError::Json(e.to_string()))?;
    let ar = root
        .get("analyzeResult")
        .ok_or_else(|| OcrError::Json("Azure v4 缺少 analyzeResult".into()))?;

    let mut page_dims: HashMap<u32, (f64, f64)> = HashMap::new();
    if let Some(pages) = ar.get("pages").and_then(|v| v.as_array()) {
        for p in pages {
            let num = p.get("pageNumber").and_then(|v| v.as_u64()).unwrap_or(1) as u32;
            let w = p.get("width").and_then(|v| v.as_f64()).unwrap_or(1.0);
            let h = p.get("height").and_then(|v| v.as_f64()).unwrap_or(1.0);
            page_dims.insert(num, (w, h));
        }
    }

    // Collect all table span ranges (inclusive start, exclusive end) for deduplication.
    let mut table_spans: Vec<(u64, u64)> = Vec::new();
    let mut grouped: HashMap<u32, Vec<DocumentBlock>> = HashMap::new();

    if let Some(tables) = ar.get("tables").and_then(|v| v.as_array()) {
        for tbl in tables {
            if let Some(br) = tbl
                .get("boundingRegions")
                .and_then(|v| v.as_array())
                .and_then(|a| a.first())
            {
                let pnum = br.get("pageNumber").and_then(|v| v.as_u64()).unwrap_or(1) as u32;
                let (w, h) = page_dims.get(&pnum).copied().unwrap_or((1.0, 1.0));
                let poly: Vec<f64> = br
                    .get("polygon")
                    .and_then(|v| v.as_array())
                    .map(|a| a.iter().filter_map(|x| x.as_f64()).collect())
                    .unwrap_or_default();
                let bbox = aabb_from_flat_points(&poly, w, h)?;
                let cells_text = tbl
                    .get("cells")
                    .and_then(|v| v.as_array())
                    .map(|cells| {
                        cells
                            .iter()
                            .filter_map(|c| c.get("content").and_then(|v| v.as_str()))
                            .collect::<Vec<_>>()
                            .join(" ")
                    })
                    .unwrap_or_default();
                let page_idx = pnum.saturating_sub(1);
                let list = grouped.entry(page_idx).or_default();
                let bi = list.len() as u32;
                list.push(DocumentBlock {
                    id: format!("{doc_id}-p{page_idx}-b{bi}"),
                    page_idx,
                    index: bi,
                    block_type: BlockType::Table,
                    bbox,
                    content_html: None,
                    text: cells_text,
                    latex: None,
                    image_path: None,
                    level: None,
                    rotation_deg: 0.0,
                    spans: Vec::new(),
                });
                // Record spans ONLY after a Table block with valid geometry was emitted,
                // so missing `boundingRegions` never silently drops cell text.
                if let Some(spans) = tbl.get("spans").and_then(|v| v.as_array()) {
                    for s in spans {
                        let off = s.get("offset").and_then(|v| v.as_u64()).unwrap_or(0);
                        let len = s.get("length").and_then(|v| v.as_u64()).unwrap_or(0);
                        if len > 0 {
                            if let Some(end) = off.checked_add(len) {
                                table_spans.push((off, end));
                            }
                        }
                    }
                }
            }
        }
    }

    if let Some(paragraphs) = ar.get("paragraphs").and_then(|v| v.as_array()) {
        for para in paragraphs {
            let inside_table = para
                .get("spans")
                .and_then(|v| v.as_array())
                .is_some_and(|spans| {
                    spans.iter().any(|s| {
                        let Some(off) = s.get("offset").and_then(|v| v.as_u64()) else {
                            return false;
                        };
                        let len = s.get("length").and_then(|v| v.as_u64()).unwrap_or(0);
                        let end = off.saturating_add(len);
                        table_spans.iter().any(|&(st, en)| {
                            if len == 0 {
                                off >= st && off < en
                            } else {
                                off < en && st < end
                            }
                        })
                    })
                });
            if inside_table {
                continue;
            }

            let Some(br) = para
                .get("boundingRegions")
                .and_then(|v| v.as_array())
                .and_then(|a| a.first())
            else {
                continue;
            };
            let pnum = br.get("pageNumber").and_then(|v| v.as_u64()).unwrap_or(1) as u32;
            let (w, h) = page_dims.get(&pnum).copied().unwrap_or((1.0, 1.0));
            let poly: Vec<f64> = br
                .get("polygon")
                .and_then(|v| v.as_array())
                .map(|a| a.iter().filter_map(|x| x.as_f64()).collect())
                .unwrap_or_default();
            let Ok(bbox) = aabb_from_flat_points(&poly, w, h) else {
                continue;
            };
            let role = para.get("role").and_then(|v| v.as_str()).unwrap_or("text");
            let bt = parse_block_type(role);
            let content = para
                .get("content")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let page_idx = pnum.saturating_sub(1);
            let list = grouped.entry(page_idx).or_default();
            let bi = list.len() as u32;
            list.push(DocumentBlock {
                id: format!("{doc_id}-p{page_idx}-b{bi}"),
                page_idx,
                index: bi,
                block_type: bt,
                bbox,
                content_html: None,
                text: content,
                latex: None,
                image_path: None,
                level: None,
                rotation_deg: 0.0,
                spans: Vec::new(),
            });
        }
    }

    let mut page_keys: Vec<u32> = grouped.keys().copied().collect();
    page_keys.sort();
    let pages = page_keys
        .into_iter()
        .map(|page_idx| {
            let (w, h) = page_dims
                .get(&(page_idx + 1))
                .map(|(w, h)| (Some(*w as f32), Some(*h as f32)))
                .unwrap_or((None, None));
            let mut blocks = grouped.remove(&page_idx).unwrap_or_default();
            // Sort by top-to-bottom reading order after merging tables and paragraphs.
            blocks.sort_by(|a, b| {
                a.bbox
                    .y0
                    .total_cmp(&b.bbox.y0)
                    .then_with(|| a.bbox.x0.total_cmp(&b.bbox.x0))
            });
            for (idx, blk) in blocks.iter_mut().enumerate() {
                blk.index = idx as u32;
                blk.id = format!("{doc_id}-p{page_idx}-b{idx}");
            }
            ParsedPage {
                page_idx,
                width_pt: w,
                height_pt: h,
                blocks,
            }
        })
        .collect();

    Ok(ParsedDocument {
        schema_version: "azure_doc_intel 2024-11-30".into(),
        doc_id: doc_id.into(),
        tier: ParseTier::Standard,
        parse_mode: ParseMode::Ocr,
        engine_id: "azure_doc_intel".into(),
        pages,
    })
}

#[async_trait]
impl DocumentParser for StructuredDocApiDriver {
    fn id(&self) -> &str {
        &self.driver_id
    }

    async fn parse(
        &self,
        req: OcrRequest,
        http: &HttpClient,
        cancel: CancellationToken,
    ) -> Result<ParsedDocument, OcrError> {
        let deadline = tokio::time::Instant::now() + self.timeout;
        match self.kind {
            StructuredOcrKind::PaddleOcrVl => {
                let url = format!("{}/layout-parsing", self.base_url);
                let b64 =
                    base64::engine::general_purpose::STANDARD.encode(req.file_bytes.as_slice());
                let body = json!({
                    "file": b64,
                    "fileType": if req.mime_type.contains("pdf") { 0 } else { 1 },
                    "visualize": false,
                    "restructurePages": true,
                    "mergeTables": true,
                    "relevelTitles": true
                });
                let mut builder = http.request(Method::POST, &url)?.json(&body);
                if let Some(key) = &self.api_key {
                    builder = builder.bearer_auth(key);
                }
                let bytes = send_and_read_ok_until(
                    builder,
                    MAX_HTTP_JSON_BYTES,
                    &cancel,
                    deadline,
                    &req.doc_id,
                )
                .await?;
                normalize_paddleocr_vl(&req.doc_id, &bytes)
            }
            StructuredOcrKind::TextInXParse => {
                let dpi = validate_textin_dpi(req.dpi.unwrap_or(144))?;
                let mode = match req.parse_mode {
                    ParseMode::Auto => "auto",
                    ParseMode::Txt => "parse",
                    ParseMode::Ocr => "scan",
                };
                let url = format!(
                    "{}?parse_mode={mode}&markdown_details=1&page_details=1&dpi={dpi}",
                    self.base_url
                );
                let mut builder = http
                    .request(Method::POST, &url)?
                    .try_header("Content-Type", "application/octet-stream")?
                    .body(req.file_bytes.as_ref().clone());
                if let Some(app_id) = &self.app_id {
                    builder = builder.try_header("x-ti-app-id", app_id)?;
                }
                if let Some(secret) = &self.api_key {
                    builder = builder.try_header("x-ti-secret-code", secret)?;
                }
                let bytes = send_and_read_ok_until(
                    builder,
                    MAX_HTTP_JSON_BYTES,
                    &cancel,
                    deadline,
                    &req.doc_id,
                )
                .await?;
                normalize_textin_xparse(&req.doc_id, &bytes)
            }
            StructuredOcrKind::LlamaParseV2 => {
                let tier = req.model_override.as_deref().or(Some("agentic"));
                let version = req.version_override.as_deref().or(Some("latest"));
                validate_llamaparse_tier_version(tier, version)?;
                let api_key = self
                    .api_key
                    .as_deref()
                    .ok_or_else(|| OcrError::InvalidInput("缺少 LlamaParse API Key".into()))?;
                let b64 =
                    base64::engine::general_purpose::STANDARD.encode(req.file_bytes.as_slice());
                let submit_url = format!("{}/api/v2/parse", self.base_url);
                let created_bytes = send_and_read_ok_until(
                    http.request(Method::POST, &submit_url)?
                        .bearer_auth(api_key)
                        .json(&json!({
                            "file_content_b64": b64,
                            "file_name": req.file_name,
                            "tier": tier,
                            "version": version
                        })),
                    MAX_HTTP_JSON_BYTES,
                    &cancel,
                    deadline,
                    &req.doc_id,
                )
                .await?;
                let created: Value = serde_json::from_slice(&created_bytes)
                    .map_err(|e| OcrError::Json(e.to_string()))?;
                let job_id = created
                    .get("id")
                    .or_else(|| created.get("job_id"))
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| OcrError::Json("LlamaParse 缺少 job id".into()))?
                    .to_string();

                let poll_url = format!(
                    "{}/api/v2/parse/{job_id}?expand=markdown,items,images_content_metadata",
                    self.base_url
                );
                loop {
                    if cancel.is_cancelled() {
                        return Err(OcrError::Canceled);
                    }
                    if tokio::time::Instant::now() >= deadline {
                        return Err(OcrError::Timeout(job_id));
                    }
                    let bytes = send_and_read_ok_until(
                        http.request(Method::GET, &poll_url)?.bearer_auth(api_key),
                        MAX_HTTP_JSON_BYTES,
                        &cancel,
                        deadline,
                        &job_id,
                    )
                    .await?;
                    let val: Value = serde_json::from_slice(&bytes)
                        .map_err(|e| OcrError::Json(e.to_string()))?;
                    let status = val
                        .get("job")
                        .and_then(|j| j.get("status"))
                        .and_then(|v| v.as_str())
                        .unwrap_or("");
                    match status {
                        "COMPLETED" | "PARTIAL_SUCCESS" => {
                            return normalize_llamaparse_v2(&req.doc_id, &bytes);
                        }
                        "FAILED" | "ERROR" | "CANCELLED" => {
                            return Err(OcrError::RemoteApi {
                                code: status.into(),
                                message: "LlamaParse v2 解析失败".into(),
                            });
                        }
                        _ => {
                            tokio::select! {
                                _ = cancel.cancelled() => return Err(OcrError::Canceled),
                                _ = tokio::time::sleep(self.poll_interval) => {}
                            }
                        }
                    }
                }
            }
            StructuredOcrKind::MistralOcr41 => {
                let model = validate_mistral_ocr_model(
                    req.model_override.as_deref().unwrap_or("mistral-ocr-4-1"),
                )?;
                let api_key = self
                    .api_key
                    .as_deref()
                    .ok_or_else(|| OcrError::InvalidInput("缺少 Mistral API Key".into()))?;
                let b64 =
                    base64::engine::general_purpose::STANDARD.encode(req.file_bytes.as_slice());
                let url = format!("{}/ocr", self.base_url.trim_end_matches('/'));
                let body = json!({
                    "model": model,
                    "document": {
                        "type": "document_url",
                        "document_url": format!("data:{};base64,{b64}", req.mime_type)
                    },
                    "include_blocks": true,
                    "include_image_base64": false,
                    "table_format": "html"
                });
                let bytes = send_and_read_ok_until(
                    http.request(Method::POST, &url)?
                        .bearer_auth(api_key)
                        .json(&body),
                    MAX_HTTP_JSON_BYTES,
                    &cancel,
                    deadline,
                    &req.doc_id,
                )
                .await?;
                normalize_mistral_ocr_4_1(&req.doc_id, &bytes)
            }
            StructuredOcrKind::Reducto => {
                let api_key = self
                    .api_key
                    .as_deref()
                    .ok_or_else(|| OcrError::InvalidInput("缺少 Reducto API Key".into()))?;
                let b64 =
                    base64::engine::general_purpose::STANDARD.encode(req.file_bytes.as_slice());
                let url = format!("{}/parse", self.base_url);
                let body = json!({
                    "input": format!("data:{};base64,{b64}", req.mime_type),
                    "settings": { "model": req.model_override.as_deref().unwrap_or("r-1") },
                    "formatting": { "table_output_format": "html" }
                });
                let bytes = send_and_read_ok_until(
                    http.request(Method::POST, &url)?
                        .bearer_auth(api_key)
                        .json(&body),
                    MAX_HTTP_JSON_BYTES,
                    &cancel,
                    deadline,
                    &req.doc_id,
                )
                .await?;
                let val: Value =
                    serde_json::from_slice(&bytes).map_err(|e| OcrError::Json(e.to_string()))?;
                // Support Reducto `result.type == "url"` external JSON fetch (no Authorization forwarded).
                if val
                    .get("result")
                    .and_then(|r| r.get("type"))
                    .and_then(|v| v.as_str())
                    == Some("url")
                {
                    let fetch_url = val
                        .get("result")
                        .and_then(|r| r.get("url"))
                        .and_then(|v| v.as_str())
                        .ok_or_else(|| {
                            OcrError::Json("result.type=url 但缺少 result.url".into())
                        })?;
                    let fetched_bytes = send_and_read_ok_until(
                        http.request(Method::GET, fetch_url)?,
                        MAX_HTTP_JSON_BYTES,
                        &cancel,
                        deadline,
                        &req.doc_id,
                    )
                    .await?;
                    return normalize_reducto_parse(&req.doc_id, &fetched_bytes);
                }
                normalize_reducto_parse(&req.doc_id, &bytes)
            }
            StructuredOcrKind::AzureDocIntelV4 => {
                let api_key = self
                    .api_key
                    .as_deref()
                    .ok_or_else(|| OcrError::InvalidInput("缺少 Azure API Key".into()))?;
                let b64 =
                    base64::engine::general_purpose::STANDARD.encode(req.file_bytes.as_slice());
                let url = format!(
                    "{}/documentintelligence/documentModels/prebuilt-layout:analyze?api-version=2024-11-30",
                    self.base_url
                );
                let resp = send_cancellable_until(
                    http.request(Method::POST, &url)?
                        .try_header("Ocp-Apim-Subscription-Key", api_key)?
                        .json(&json!({ "base64Source": b64 })),
                    &cancel,
                    deadline,
                    &req.doc_id,
                )
                .await?;
                let status = resp.status();
                if !status.is_success() {
                    let err_bytes = tokio::time::timeout_at(
                        deadline,
                        read_bounded_body(resp, 64 * 1024, &cancel),
                    )
                    .await
                    .ok()
                    .and_then(Result::ok)
                    .unwrap_or_default();
                    return Err(OcrError::HttpStatus {
                        status: status.as_u16(),
                        body: String::from_utf8_lossy(&err_bytes).into_owned(),
                    });
                }
                let op_loc = resp
                    .headers()
                    .get("operation-location")
                    .and_then(|v| v.to_str().ok())
                    .map(str::to_string)
                    .ok_or_else(|| OcrError::Json("Azure 缺少 Operation-Location 响应头".into()))?;
                if !same_origin(&self.base_url, &op_loc) {
                    return Err(OcrError::RemoteApi {
                        code: "origin_mismatch".into(),
                        message: "Azure Operation-Location 与配置端点不同源，已阻止转发订阅密钥。"
                            .into(),
                    });
                }

                loop {
                    if cancel.is_cancelled() {
                        return Err(OcrError::Canceled);
                    }
                    if tokio::time::Instant::now() >= deadline {
                        return Err(OcrError::Timeout(op_loc));
                    }
                    let bytes = send_and_read_ok_until(
                        http.request(Method::GET, &op_loc)?
                            .try_header("Ocp-Apim-Subscription-Key", api_key)?,
                        MAX_HTTP_JSON_BYTES,
                        &cancel,
                        deadline,
                        &op_loc,
                    )
                    .await?;
                    let val: Value = serde_json::from_slice(&bytes)
                        .map_err(|e| OcrError::Json(e.to_string()))?;
                    match val.get("status").and_then(|v| v.as_str()).unwrap_or("") {
                        "succeeded" => return normalize_azure_v4(&req.doc_id, &bytes),
                        "failed" => {
                            return Err(OcrError::RemoteApi {
                                code: "failed".into(),
                                message: val
                                    .get("error")
                                    .and_then(|e| e.get("message"))
                                    .and_then(|v| v.as_str())
                                    .unwrap_or("Azure 文档分析失败")
                                    .to_string(),
                            });
                        }
                        _ => {
                            tokio::select! {
                                _ = cancel.cancelled() => return Err(OcrError::Canceled),
                                _ = tokio::time::sleep(self.poll_interval.max(Duration::from_secs(1))) => {}
                            }
                        }
                    }
                }
            }
        }
    }
}

// =============================================================================
// BboxAligner — Sequential monotonic token-overlap aligner for bbox-less blocks
// =============================================================================

#[derive(Debug, Clone, PartialEq)]
pub struct NativeLineRect {
    pub text: String,
    pub bbox: NormalizedRect,
}

fn is_cjk_char(ch: char) -> bool {
    matches!(
        ch,
        '\u{3400}'..='\u{4DBF}' // CJK Unified Ideographs Extension A
            | '\u{4E00}'..='\u{9FFF}' // CJK Unified Ideographs
            | '\u{F900}'..='\u{FAFF}' // CJK Compatibility Ideographs
            | '\u{3040}'..='\u{309F}' // Hiragana
            | '\u{30A0}'..='\u{30FF}' // Katakana
            | '\u{31F0}'..='\u{31FF}' // Katakana Phonetic Extensions
            | '\u{1100}'..='\u{11FF}' // Hangul Jamo
            | '\u{AC00}'..='\u{D7AF}' // Hangul Syllables
    )
}

fn tokenize_normalized(s: &str) -> HashSet<String> {
    let mut tokens = HashSet::new();
    let mut latin_buf = String::new();
    let mut prev_cjk: Option<char> = None;

    for ch in s.chars() {
        if is_cjk_char(ch) {
            if !latin_buf.is_empty() {
                tokens.insert(std::mem::take(&mut latin_buf));
            }
            let mut uni = String::with_capacity(ch.len_utf8());
            uni.push(ch);
            tokens.insert(uni);
            if let Some(prev) = prev_cjk {
                let mut bi = String::with_capacity(prev.len_utf8() + ch.len_utf8());
                bi.push(prev);
                bi.push(ch);
                tokens.insert(bi);
            }
            prev_cjk = Some(ch);
        } else if ch.is_alphanumeric() {
            prev_cjk = None;
            for lc in ch.to_lowercase() {
                latin_buf.push(lc);
            }
        } else {
            prev_cjk = None;
            if !latin_buf.is_empty() {
                tokens.insert(std::mem::take(&mut latin_buf));
            }
        }
    }
    if !latin_buf.is_empty() {
        tokens.insert(latin_buf);
    }
    tokens
}

fn token_overlap_score(a: &HashSet<String>, b: &HashSet<String>) -> f32 {
    if a.is_empty() || b.is_empty() {
        return 0.0;
    }
    let inter = a.intersection(b).count() as f32;
    if a.len().min(b.len()) < 2 {
        let union = a.len() as f32 + b.len() as f32 - inter;
        return inter / union.max(1.0);
    }
    let denom = a.len().min(b.len()) as f32;
    inter / denom
}

fn union_rect(a: NormalizedRect, b: NormalizedRect) -> NormalizedRect {
    NormalizedRect {
        x0: a.x0.min(b.x0),
        y0: a.y0.min(b.y0),
        x1: a.x1.max(b.x1),
        y1: a.y1.max(b.y1),
    }
}

fn is_strong_token(token: &str) -> bool {
    let mut chars = token.chars();
    matches!((chars.next(), chars.next()), (Some(_), Some(_)))
}

/// Aligns blocks without accurate coordinates against native PDF text-line rectangles
/// using sequential monotonic token overlap.
pub struct BboxAligner;

impl BboxAligner {
    /// Returns the aligned `NormalizedRect` for each text snippet in reading order.
    pub fn align_texts(
        texts: &[&str],
        native_lines: &[NativeLineRect],
    ) -> Vec<Option<NormalizedRect>> {
        let line_tokens: Vec<HashSet<String>> = native_lines
            .iter()
            .map(|l| tokenize_normalized(&l.text))
            .collect();
        let block_tokens_list: Vec<HashSet<String>> =
            texts.iter().map(|t| tokenize_normalized(t)).collect();
        let mut cursor = 0_usize;
        let mut results = Vec::with_capacity(texts.len());

        for (block_idx, block_tokens) in block_tokens_list.iter().enumerate() {
            if block_tokens.is_empty() || cursor >= native_lines.len() {
                results.push(None);
                continue;
            }

            let mut best_start: Option<usize> = None;
            let mut best_score = 0.0_f32;
            for (i, lt) in line_tokens
                .iter()
                .enumerate()
                .take(native_lines.len())
                .skip(cursor)
            {
                let score = token_overlap_score(block_tokens, lt);
                if score > best_score {
                    best_score = score;
                    best_start = Some(i);
                    if score >= 0.85 && lt.len() >= 2 && block_tokens.len() >= 2 {
                        break;
                    }
                }
            }

            let Some(start) = best_start.filter(|_| best_score >= 0.35) else {
                results.push(None);
                continue;
            };

            let mut merged = native_lines[start].bbox;
            let mut covered: HashSet<String> = line_tokens[start]
                .intersection(block_tokens)
                .cloned()
                .collect();
            let mut end = start;

            while end + 1 < native_lines.len() && covered.len() < block_tokens.len() {
                let next_line = &line_tokens[end + 1];
                if next_line.is_empty() {
                    break;
                }
                let mut next_hits = 0_usize;
                let mut strong_hits = 0_usize;
                for t in next_line {
                    if block_tokens.contains(t) && !covered.contains(t) {
                        next_hits += 1;
                        if is_strong_token(t) {
                            strong_hits += 1;
                        }
                    }
                }
                if next_hits == 0 {
                    break;
                }
                let line_coverage = next_hits as f32 / next_line.len() as f32;
                let has_strong_continuation = (strong_hits >= 1 && line_coverage >= 0.30)
                    || (next_hits >= 2 && line_coverage >= 0.50);
                if !has_strong_continuation {
                    break;
                }
                if let Some(next_block_tokens) = block_tokens_list[block_idx + 1..]
                    .iter()
                    .find(|tokens| !tokens.is_empty())
                {
                    let next_block_score = token_overlap_score(next_block_tokens, next_line);
                    if next_block_score >= 0.35 && next_block_score > line_coverage {
                        break;
                    }
                }
                end += 1;
                merged = union_rect(merged, native_lines[end].bbox);
                for t in next_line.intersection(block_tokens) {
                    covered.insert(t.clone());
                }
            }

            cursor = end + 1;
            results.push(Some(merged));
        }
        results
    }

    /// Update `blocks[i].bbox` in place for blocks that match `native_lines`.
    /// Returns the number of updated blocks.
    pub fn align_blocks(blocks: &mut [DocumentBlock], native_lines: &[NativeLineRect]) -> usize {
        let texts: Vec<&str> = blocks.iter().map(|b| b.text.as_str()).collect();
        let aligned = Self::align_texts(&texts, native_lines);
        let mut updated = 0;
        for (blk, maybe_rect) in blocks.iter_mut().zip(aligned) {
            if let Some(rect) = maybe_rect {
                blk.bbox = rect;
                updated += 1;
            }
        }
        updated
    }
}

/// Restore short native PDF spans that MinerU rewrote as inline math.
/// Scanned pages have little or no native text, so they stay unchanged.
pub fn repair_inline_math_from_native(text: &str, native: &str) -> String {
    let Some(index) = NativePageIndex::build(native) else {
        return text.to_string();
    };
    repair_inline_math_from_native_with_index(text, &index)
}

fn repair_inline_math_from_native_with_index(text: &str, index: &NativePageIndex) -> String {
    if !text.contains('$') {
        return text.to_string();
    }
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'$' && !is_escaped_dollar(bytes, i) && bytes.get(i + 1) != Some(&b'$') {
            if let Some(end) = find_single_dollar_close(bytes, i + 1) {
                let latex = &text[i + 1..end];
                let before = &text[..i];
                let after = &text[end + 1..];
                if let Some(replacement) = index.replacement_for_inline_math(before, after, latex) {
                    out.push_str(&replacement);
                    i = end + 1;
                    continue;
                }
            }
        }
        let ch = text[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

#[inline]
fn is_escaped_dollar(bytes: &[u8], pos: usize) -> bool {
    let mut backslashes = 0usize;
    let mut k = pos;
    while k > 0 && bytes[k - 1] == b'\\' {
        backslashes += 1;
        k -= 1;
    }
    backslashes % 2 == 1
}

fn find_single_dollar_close(bytes: &[u8], after_open: usize) -> Option<usize> {
    let mut j = after_open;
    while j < bytes.len() {
        if bytes[j] == b'\n' && bytes.get(j + 1) == Some(&b'\n') {
            return None;
        }
        if bytes[j] == b'$' && !is_escaped_dollar(bytes, j) {
            if bytes.get(j + 1) == Some(&b'$') {
                return None;
            }
            if j > after_open {
                return Some(j);
            }
            return None;
        }
        j += 1;
    }
    None
}

/// If `bytes[start]` starts a `$...$` or `$$...$$` math segment, return the byte index
/// immediately after its closing delimiter.
fn find_math_segment_end(bytes: &[u8], start: usize) -> Option<usize> {
    if bytes.get(start) != Some(&b'$') || is_escaped_dollar(bytes, start) {
        return None;
    }
    if bytes.get(start + 1) == Some(&b'$') {
        let mut j = start + 2;
        while j + 1 < bytes.len() {
            if bytes[j] == b'$' && bytes[j + 1] == b'$' && !is_escaped_dollar(bytes, j) {
                if j > start + 2 {
                    return Some(j + 2);
                }
                return None;
            }
            j += 1;
        }
        None
    } else {
        find_single_dollar_close(bytes, start + 1).map(|close| close + 1)
    }
}

fn is_cjk(ch: char) -> bool {
    matches!(
        ch,
        '\u{3400}'..='\u{9fff}' | '\u{f900}'..='\u{faff}' | '\u{3000}'..='\u{303f}'
    )
}

fn is_han(ch: char) -> bool {
    matches!(ch, '\u{3400}'..='\u{9fff}' | '\u{f900}'..='\u{faff}')
}

fn widen_cjk_punct(ch: char) -> Option<char> {
    match ch {
        ',' => Some('，'),
        ';' => Some('；'),
        ':' => Some('：'),
        '(' => Some('（'),
        ')' => Some('）'),
        _ => None,
    }
}

fn latin_run_len_before(chars: &[char], idx: usize) -> usize {
    let mut n = 0;
    let mut i = idx;
    while i > 0 && chars[i - 1].is_ascii_alphabetic() {
        n += 1;
        i -= 1;
    }
    n
}

fn starts_dotted_version(chars: &[char], idx: usize) -> bool {
    let mut i = idx;
    let mut digits = 0;
    while i < chars.len() && chars[i].is_ascii_digit() {
        digits += 1;
        i += 1;
    }
    digits > 0
        && chars.get(i) == Some(&'.')
        && chars.get(i + 1).is_some_and(|ch| ch.is_ascii_digit())
}

fn latin_run_len_after(chars: &[char], idx: usize) -> usize {
    let mut n = 0;
    let mut i = idx;
    while i < chars.len() && chars[i].is_ascii_alphabetic() {
        n += 1;
        i += 1;
    }
    n
}

/// Repair recognition slips that the local small OCR model makes on Chinese pages
/// and page images: ASCII punctuation beside Chinese, corner-quoted semicolons,
/// and dropped spaces between Chinese and Latin tokens.
///
/// Inline/display LaTeX segments (`$...$` and `$$...$$`) are preserved verbatim.
pub fn repair_ocr_recognition_text(text: &str) -> String {
    if !text.chars().any(is_cjk) {
        return text.to_string();
    }
    let mut out = String::with_capacity(text.len());
    if !text.contains('$') {
        repair_ocr_prose_into(text, &mut out);
        return out;
    }
    let bytes = text.as_bytes();
    let mut seg_start = 0usize;
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'$' {
            if let Some(math_end) = find_math_segment_end(bytes, i) {
                if seg_start < i {
                    repair_ocr_prose_into(&text[seg_start..i], &mut out);
                }
                out.push_str(&text[i..math_end]);
                i = math_end;
                seg_start = i;
                continue;
            }
        }
        i += 1;
    }
    if seg_start < text.len() {
        repair_ocr_prose_into(&text[seg_start..], &mut out);
    }
    out
}

fn repair_ocr_prose_into(text: &str, out: &mut String) {
    if !text.chars().any(is_cjk) {
        out.push_str(text);
        return;
    }
    let normalized = text
        .replace("「;」", "「；」")
        .replace("「:」", "「：」")
        .replace("「,」", "「，」");
    let chars: Vec<char> = normalized.chars().collect();
    for (idx, ch) in chars.iter().copied().enumerate() {
        let prev = idx.checked_sub(1).map(|i| chars[i]);
        let next = chars.get(idx + 1).copied();
        if let Some(wide) = widen_cjk_punct(ch) {
            let near_cjk = prev.is_some_and(is_cjk) || next.is_some_and(is_cjk);
            let closes_widened_paren = ch == ')' && last_unmatched_opener(out) == Some('（');
            if near_cjk || closes_widened_paren {
                if let Some(p) = prev {
                    if needs_ocr_space(p, wide, &chars, idx) {
                        out.push(' ');
                    }
                }
                out.push(wide);
                continue;
            }
        }
        if let Some(p) = prev {
            if needs_ocr_space(p, ch, &chars, idx) {
                out.push(' ');
            }
        }
        out.push(ch);
    }
}

fn last_unmatched_opener(text: &str) -> Option<char> {
    let mut depth = 0;
    for ch in text.chars().rev() {
        if ch == ')' || ch == '）' {
            depth += 1;
        } else if ch == '(' || ch == '（' {
            if depth == 0 {
                return Some(ch);
            }
            depth -= 1;
        }
    }
    None
}

fn is_common_unit_suffix(chars: &[char], idx: usize, run_len: usize) -> bool {
    if run_len == 0 || run_len > 4 || idx + run_len > chars.len() {
        return false;
    }
    let mut buf = [0u8; 4];
    for (i, ch) in chars[idx..idx + run_len].iter().enumerate() {
        if !ch.is_ascii_alphabetic() {
            return false;
        }
        buf[i] = (*ch as u8).to_ascii_lowercase();
    }
    let unit = std::str::from_utf8(&buf[..run_len]).unwrap_or("");
    matches!(
        unit,
        "px" | "pt"
            | "em"
            | "rem"
            | "vh"
            | "vw"
            | "ch"
            | "ex"
            | "ms"
            | "ns"
            | "us"
            | "hz"
            | "khz"
            | "mhz"
            | "ghz"
            | "kb"
            | "mb"
            | "gb"
            | "tb"
            | "pb"
            | "kib"
            | "mib"
            | "gib"
            | "tib"
            | "kbps"
            | "mbps"
            | "gbps"
            | "dpi"
            | "ppi"
            | "fps"
            | "rpm"
            | "db"
            | "kg"
            | "mg"
            | "ug"
            | "cm"
            | "mm"
            | "um"
            | "nm"
            | "km"
            | "ml"
            | "kv"
            | "mv"
            | "ma"
            | "kw"
            | "mw"
            | "gw"
            | "wh"
            | "kwh"
            | "mah"
    )
}

fn needs_ocr_space(prev: char, ch: char, chars: &[char], idx: usize) -> bool {
    if is_han(prev) && ch.is_ascii_alphanumeric() {
        return true;
    }
    if prev.is_ascii_alphanumeric() && is_han(ch) {
        return true;
    }
    if prev.is_ascii_alphabetic()
        && ch.is_ascii_digit()
        && latin_run_len_before(chars, idx) >= 2
        && starts_dotted_version(chars, idx)
    {
        return true;
    }
    if prev.is_ascii_digit() && ch.is_ascii_alphabetic() {
        let run_len = latin_run_len_after(chars, idx);
        if run_len >= 2 && !is_common_unit_suffix(chars, idx, run_len) {
            let mut start = idx;
            while start > 0 && (chars[start - 1].is_ascii_digit() || chars[start - 1] == '.') {
                start -= 1;
            }
            let boundary =
                start == 0 || chars[start - 1].is_whitespace() || is_han(chars[start - 1]);
            return boundary;
        }
    }
    false
}

fn repair_ocr_recognition_text_preserving_entities(text: &str) -> String {
    if !text.contains('&') {
        return repair_ocr_recognition_text(text);
    }
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut seg_start = 0_usize;
    let mut i = 0_usize;
    while i < bytes.len() {
        if bytes[i] == b'&' {
            let mut j = i + 1;
            while j < bytes.len()
                && j - i <= 16
                && (bytes[j].is_ascii_alphanumeric() || bytes[j] == b'#')
            {
                j += 1;
            }
            if j > i + 1 && j < bytes.len() && bytes[j] == b';' {
                if seg_start < i {
                    out.push_str(&repair_ocr_recognition_text(&text[seg_start..i]));
                }
                out.push_str(&text[i..=j]);
                i = j + 1;
                seg_start = i;
                continue;
            }
        }
        i += 1;
    }
    if seg_start < text.len() {
        out.push_str(&repair_ocr_recognition_text(&text[seg_start..]));
    }
    out
}

/// Apply OCR text repair strictly to non-code HTML text nodes, skipping `<...>` tags,
/// `<code>`/`<pre>` elements, and `&...;` entities.
fn repair_ocr_recognition_html(html: &str) -> String {
    if !html.chars().any(is_cjk) {
        return html.to_string();
    }
    let bytes = html.as_bytes();
    let mut out = String::with_capacity(html.len());
    let mut text_start = 0_usize;
    let mut code_depth = 0_usize;
    let mut i = 0_usize;

    while i < bytes.len() {
        if bytes[i] == b'<' {
            // Find matching closing '>' while respecting quoted attribute values.
            let mut j = i + 1;
            let mut quote: Option<u8> = None;
            let mut found_end = None;
            while j < bytes.len() {
                let b = bytes[j];
                if let Some(q) = quote {
                    if b == q {
                        quote = None;
                    }
                } else if b == b'"' || b == b'\'' {
                    quote = Some(b);
                } else if b == b'>' {
                    found_end = Some(j);
                    break;
                }
                j += 1;
            }
            if let Some(tag_end) = found_end {
                if text_start < i {
                    let node = &html[text_start..i];
                    if code_depth > 0 {
                        out.push_str(node);
                    } else {
                        out.push_str(&repair_ocr_recognition_text_preserving_entities(node));
                    }
                }
                let tag_slice = &html[i..=tag_end];
                out.push_str(tag_slice);
                update_html_code_depth(tag_slice, &mut code_depth);
                i = tag_end + 1;
                text_start = i;
                continue;
            }
        }
        i += 1;
    }
    if text_start < html.len() {
        let node = &html[text_start..];
        if code_depth > 0 {
            out.push_str(node);
        } else {
            out.push_str(&repair_ocr_recognition_text_preserving_entities(node));
        }
    }
    out
}

fn update_html_code_depth(tag: &str, code_depth: &mut usize) {
    let inner = tag.trim_start_matches('<').trim_end_matches('>').trim();
    if inner.ends_with('/') {
        return;
    }
    let (closing, rest) = match inner.strip_prefix('/') {
        Some(r) => (true, r.trim_start()),
        None => (false, inner),
    };
    let name: String = rest
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric())
        .map(|c| c.to_ascii_lowercase())
        .collect();
    if matches!(name.as_str(), "code" | "pre") {
        if closing {
            *code_depth = code_depth.saturating_sub(1);
        } else {
            *code_depth = code_depth.saturating_add(1);
        }
    }
}

fn is_non_prose_ocr_block(block_type: BlockType) -> bool {
    matches!(
        block_type,
        BlockType::Code | BlockType::CodeBody | BlockType::AlgorithmBody | BlockType::Equation
    )
}

fn repair_inline_spans(spans: &mut [InlineSpan]) {
    for span in spans {
        match span {
            InlineSpan::Text { content, .. } => {
                let repaired = repair_ocr_recognition_text(content);
                if repaired != *content {
                    *content = repaired;
                }
            }
            InlineSpan::Hyperlink { content, .. } => {
                repair_inline_spans(content);
            }
            InlineSpan::EquationInline { .. } | InlineSpan::CodeInline { .. } => {}
        }
    }
}

pub fn repair_parsed_document_ocr_text(doc: &mut crate::core::types::ParsedDocument) {
    for page in &mut doc.pages {
        for block in &mut page.blocks {
            if is_non_prose_ocr_block(block.block_type) {
                continue;
            }
            let repaired = repair_ocr_recognition_text(&block.text);
            if repaired != block.text {
                block.text = repaired;
            }
            if let Some(html) = block.content_html.as_mut() {
                let repaired_html = repair_ocr_recognition_html(html);
                if repaired_html != *html {
                    *html = repaired_html;
                }
            }
            repair_inline_spans(&mut block.spans);
        }
    }
}

fn flatten_spans_context(spans: &[InlineSpan], out: &mut String) {
    for span in spans {
        match span {
            InlineSpan::Text { content, .. }
            | InlineSpan::CodeInline { content }
            | InlineSpan::EquationInline { content } => out.push_str(content),
            InlineSpan::Hyperlink { content, .. } => flatten_spans_context(content, out),
        }
    }
}

fn repair_spans_from_native(
    spans: &mut [InlineSpan],
    index: &NativePageIndex,
    prefix: &str,
    suffix: &str,
) {
    for idx in 0..spans.len() {
        match &spans[idx] {
            InlineSpan::EquationInline { content } => {
                let mut before = String::from(prefix);
                flatten_spans_context(&spans[..idx], &mut before);
                let mut after = String::new();
                flatten_spans_context(&spans[idx + 1..], &mut after);
                after.push_str(suffix);
                if let Some(restored) = index.replacement_for_inline_math(&before, &after, content)
                {
                    spans[idx] = InlineSpan::Text {
                        content: restored,
                        styles: Vec::new(),
                    };
                }
            }
            InlineSpan::Hyperlink { .. } => {
                let mut before = String::from(prefix);
                flatten_spans_context(&spans[..idx], &mut before);
                let mut after = String::new();
                flatten_spans_context(&spans[idx + 1..], &mut after);
                after.push_str(suffix);
                if let InlineSpan::Hyperlink { content, .. } = &mut spans[idx] {
                    repair_spans_from_native(content, index, &before, &after);
                }
            }
            InlineSpan::Text { .. } | InlineSpan::CodeInline { .. } => {}
        }
    }
}

pub fn repair_parsed_document_from_native(
    doc: &mut crate::core::types::ParsedDocument,
    native_by_page: &std::collections::HashMap<u32, String>,
) {
    for page in &mut doc.pages {
        let Some(native) = native_by_page.get(&page.page_idx) else {
            continue;
        };
        let Some(index) = NativePageIndex::build(native) else {
            continue;
        };
        for block in &mut page.blocks {
            if is_non_prose_ocr_block(block.block_type) {
                continue;
            }
            let repaired = repair_inline_math_from_native_with_index(&block.text, &index);
            if repaired != block.text {
                block.text = repaired;
            }
            if !block.spans.is_empty() {
                repair_spans_from_native(&mut block.spans, &index, "", "");
            }
        }
    }
}

struct NativePageIndex {
    chars: Vec<char>,
    compact: Vec<char>,
    map: Vec<usize>,
}

impl NativePageIndex {
    fn build(native: &str) -> Option<Self> {
        if native.chars().filter(|ch| ch.is_alphanumeric()).count() < 12 {
            return None;
        }
        let chars: Vec<char> = native.chars().collect();
        let (compact, map) = compact_chars(&chars);
        Some(Self {
            chars,
            compact,
            map,
        })
    }

    fn replacement_for_inline_math(
        &self,
        before: &str,
        after: &str,
        latex: &str,
    ) -> Option<String> {
        let mut matched = None;
        for width in (2..=4).rev() {
            let Some(left) = anchor_tail(before, width) else {
                continue;
            };
            let Some(right) = anchor_head(after, width) else {
                continue;
            };
            let left_c = compact_string(&left);
            let right_c = compact_string(&right);
            if left_c.is_empty() || right_c.is_empty() {
                continue;
            }
            let Some(left_at) = find_compact(&self.compact, &left_c, 0) else {
                continue;
            };
            let Some(right_at) =
                find_compact(&self.compact, &right_c, left_at + left_c.chars().count())
            else {
                continue;
            };
            matched = Some((left_c.chars().count(), left_at, right_at));
            break;
        }
        let (left_len, left_at, right_at) = matched?;
        let gap_start = self.map[left_at + left_len - 1] + 1;
        let gap_end = self.map[right_at];
        if gap_start > gap_end || gap_end > self.chars.len() {
            return None;
        }
        let gap: String = self.chars[gap_start..gap_end].iter().collect();
        let trimmed = gap.trim();
        if trimmed.is_empty() || trimmed.chars().count() > 16 {
            return None;
        }
        let gap_alnum: String = trimmed.chars().filter(|ch| ch.is_alphanumeric()).collect();
        let latex_alnum: String = latex.chars().filter(|ch| ch.is_alphanumeric()).collect();
        if gap_alnum.is_empty() && !latex_alnum.is_empty() {
            let restored: String = trimmed.chars().filter(|ch| !ch.is_whitespace()).collect();
            return Some(restored);
        }
        None
    }
}

fn anchor_tail(text: &str, n: usize) -> Option<String> {
    let chars: Vec<char> = text.chars().filter(|ch| !ch.is_whitespace()).collect();
    if chars.is_empty() {
        return None;
    }
    let start = chars.len().saturating_sub(n);
    Some(chars[start..].iter().collect())
}

fn anchor_head(text: &str, n: usize) -> Option<String> {
    let chars: Vec<char> = text
        .chars()
        .filter(|ch| !ch.is_whitespace())
        .take(n)
        .collect();
    if chars.is_empty() {
        None
    } else {
        Some(chars.into_iter().collect())
    }
}

fn compact_string(text: &str) -> String {
    text.chars().filter(|ch| !ch.is_whitespace()).collect()
}

fn compact_chars(chars: &[char]) -> (Vec<char>, Vec<usize>) {
    let mut compact = Vec::new();
    let mut map = Vec::new();
    for (idx, ch) in chars.iter().enumerate() {
        if !ch.is_whitespace() {
            compact.push(*ch);
            map.push(idx);
        }
    }
    (compact, map)
}

fn find_compact(hay: &[char], needle: &str, from: usize) -> Option<usize> {
    let needle: Vec<char> = needle.chars().collect();
    if needle.is_empty() || from >= hay.len() || needle.len() > hay.len() - from {
        return None;
    }
    hay[from..]
        .windows(needle.len())
        .position(|window| window == needle.as_slice())
        .map(|off| from + off)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::sync::atomic::AtomicBool;
    use std::sync::Arc;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;
    use zip::write::SimpleFileOptions;
    use zip::ZipWriter;

    fn fixture(name: &str) -> Vec<u8> {
        let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures")
            .join(name);
        std::fs::read(path).unwrap()
    }

    fn build_zip_with_middle(middle_bytes: &[u8], extra_entry: Option<(&str, &[u8])>) -> Vec<u8> {
        let mut buf = Vec::new();
        {
            let mut zw = ZipWriter::new(Cursor::new(&mut buf));
            let opts = SimpleFileOptions::default();
            zw.start_file("middle_json.json", opts).unwrap();
            zw.write_all(middle_bytes).unwrap();
            if let Some((name, data)) = extra_entry {
                zw.start_file(name, opts).unwrap();
                zw.write_all(data).unwrap();
            }
            zw.finish().unwrap();
        }
        buf
    }

    #[test]
    fn nested_list_items_keep_searchable_text() {
        let middle = r#"{
          "schema": "docvortex.middle",
          "schema_version": "2.0",
          "extensions": { "mineru": { "tier": "flash", "parse_mode": "txt" } },
          "pages": [{
            "page_idx": 0,
            "blocks": [{
              "type": "list",
              "index": 0,
              "bbox": [0.1, 0.2, 0.8, 0.4],
              "content": [
                {
                  "type": "text",
                  "index": 0,
                  "bbox": [0.1, 0.2, 0.7, 0.28],
                  "content": [{ "type": "text", "content": "预览档（flash）：调用 DocVortex 快速提取原生文本层与表格框架。" }]
                },
                {
                  "type": "text",
                  "index": 1,
                  "bbox": [0.1, 0.3, 0.7, 0.38],
                  "content": [{ "type": "text", "content": "基础档（basic）：通过 ONNX Runtime 依次执行版面检测、OCR 与公式识别。" }]
                }
              ]
            }]
          }]
        }"#;
        let doc = parse_docvortex_middle_json("d-list", "mineru_local", middle.as_bytes()).unwrap();
        let list = &doc.pages[0].blocks[0];
        assert_eq!(list.block_type, BlockType::List);
        assert!(list.text.contains("DocVortex"));
        assert!(list.text.contains("ONNX Runtime"));
        assert!(list.text.contains('\n'));
    }

    #[test]
    fn mineru_real_fixtures_cover_flash_empty_equation_and_tbody_variants() {
        // 1. Flash: equation.content is "" but image_path is preserved!
        let flash =
            parse_docvortex_middle_json("d1", "mineru_local", &fixture("mineru_flash_middle.json"))
                .unwrap();
        assert_eq!(flash.tier, ParseTier::Flash);
        let eq = flash.pages[0]
            .blocks
            .iter()
            .find(|b| b.block_type == BlockType::Equation)
            .unwrap();
        assert!(eq.latex.is_none());
        assert_eq!(
            eq.image_path.as_deref(),
            Some("images/page_0_equation_5.webp")
        );
        let tbl_flash = flash.pages[0]
            .blocks
            .iter()
            .find(|b| b.block_type == BlockType::Table)
            .unwrap();
        assert!(tbl_flash
            .content_html
            .as_deref()
            .unwrap()
            .contains("<tbody>"));

        // 2. Basic auto (txt): equation has LaTeX, table has <tbody>, footer typed as Footer
        let auto = parse_docvortex_middle_json(
            "d1",
            "mineru_local",
            &fixture("mineru_basic_auto_middle.json"),
        )
        .unwrap();
        assert_eq!(auto.tier, ParseTier::Basic);
        assert_eq!(auto.parse_mode, ParseMode::Txt);
        assert_eq!(auto.pages[0].width_pt, Some(612.0));
        assert_eq!(auto.pages[0].height_pt, Some(792.0));
        let eq_auto = auto.pages[0]
            .blocks
            .iter()
            .find(|b| b.block_type == BlockType::Equation)
            .unwrap();
        assert!(eq_auto.latex.as_deref().unwrap().contains("\\Theta"));
        assert!(auto.pages[0]
            .blocks
            .iter()
            .any(|b| b.block_type == BlockType::Footer));

        // 3. Basic ocr: table omits <tbody>
        let ocr = parse_docvortex_middle_json(
            "d1",
            "mineru_local",
            &fixture("mineru_basic_ocr_middle.json"),
        )
        .unwrap();
        assert_eq!(ocr.parse_mode, ParseMode::Ocr);
        let tbl_ocr = ocr.pages[0]
            .blocks
            .iter()
            .find(|b| b.block_type == BlockType::Table)
            .unwrap();
        let html = tbl_ocr.content_html.as_deref().unwrap();
        assert!(html.contains("<table>"));
        assert!(!html.contains("<tbody>"));
    }

    #[test]
    fn mineru_parser_extracts_image_rotations() {
        let raw = br#"{
          "schema": "docvortex.middle",
          "schema_version": "2.0",
          "extensions": {
            "mineru": { "tier": "standard", "parse_mode": "auto" },
            "docvortex_layout": {
              "version": 1,
              "pages": [{
                "page_idx": 0,
                "width_pt": 612,
                "height_pt": 792,
                "image_rotations": { "3": 90 }
              }]
            }
          },
          "pages": [{
            "page_idx": 0,
            "blocks": [{
              "type": "image",
              "index": 3,
              "bbox": [0.1, 0.2, 0.8, 0.7],
              "content": [{ "type": "image_body", "index": 3, "bbox": [0.1, 0.2, 0.8, 0.7], "image_path": "images/p0_3.webp" }]
            }]
          }]
        }"#;
        let doc = parse_docvortex_middle_json("r1", "mineru_local", raw).unwrap();
        assert_eq!(doc.pages[0].blocks[0].rotation_deg, 90.0);
        assert_eq!(
            doc.pages[0].blocks[0].image_path.as_deref(),
            Some("images/p0_3.webp")
        );
    }

    #[test]
    fn mineru_middle_2_1_keeps_visual_body_bbox() {
        let raw = br#"{
          "schema": "docvortex.middle",
          "schema_version": "2.1",
          "pages": [{
            "page_idx": 0,
            "blocks": [{
              "type": "image",
              "index": 1,
              "bbox": [0.10, 0.20, 0.90, 0.80],
              "content": [
                { "type": "image_caption", "content": [{ "type": "text", "content": "Figure 1" }] },
                { "type": "image_body", "index": 1, "bbox": [0.10, 0.20, 0.90, 0.70], "image_path": "images/p0_1.webp" }
              ]
            }]
          }]
        }"#;
        let doc = parse_docvortex_middle_json("r21", "mineru_local", raw).unwrap();
        assert_eq!(doc.schema_version, "docvortex.middle 2.1");
        let bbox = doc.pages[0].blocks[0].bbox;
        assert!((bbox.y1 - 0.70).abs() < 1e-6);
        assert!((bbox.y0 - 0.20).abs() < 1e-6);
    }

    #[test]
    fn apply_source_transform_projects_rot90_homography_and_rejects_degenerate() {
        let bbox = NormalizedRect::clamped(0.1, 0.2, 0.3, 0.5).unwrap();

        // Identity preserves bbox.
        let id = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
        let out_id = apply_source_transform_bbox(bbox, &id).unwrap();
        assert!((out_id.x0 - 0.1).abs() < 1e-5);
        assert!((out_id.y0 - 0.2).abs() < 1e-5);
        assert!((out_id.x1 - 0.3).abs() < 1e-5);
        assert!((out_id.y1 - 0.5).abs() < 1e-5);

        // 90 deg CCW inverse mapping: (u, v) = (y, 1 - x).
        let rot90 = [[0.0, 1.0, 0.0], [-1.0, 0.0, 1.0], [0.0, 0.0, 1.0]];
        let out_rot = apply_source_transform_bbox(bbox, &rot90).unwrap();
        assert!((out_rot.x0 - 0.2).abs() < 1e-5);
        assert!((out_rot.y0 - 0.7).abs() < 1e-5);
        assert!((out_rot.x1 - 0.5).abs() < 1e-5);
        assert!((out_rot.y1 - 0.9).abs() < 1e-5);

        // Projective matrix with non-trivial perspective denominator and out-of-range clamp.
        let proj = [[1.2, 0.05, -0.05], [-0.02, 1.1, 0.01], [0.2, 0.1, 1.0]];
        let out_proj = apply_source_transform_bbox(bbox, &proj).unwrap();
        assert!(out_proj.x0 >= 0.0 && out_proj.x1 <= 1.0);
        assert!(out_proj.y0 >= 0.0 && out_proj.y1 <= 1.0);
        assert!(out_proj.x1 > out_proj.x0 && out_proj.y1 > out_proj.y0);

        // Degenerate z <= 1e-6 returns None.
        let bad = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 0.0]];
        assert!(apply_source_transform_bbox(bbox, &bad).is_none());
    }

    #[test]
    fn mineru_parser_applies_source_transforms_and_effort_metadata() {
        let raw = br#"{
          "schema": "docvortex.middle",
          "schema_version": "2.0",
          "extensions": {
            "mineru": { "effort": "xhigh", "parse_mode": "ocr" },
            "mineru_source_transforms": {
              "0": [[0.0, 1.0, 0.0], [-1.0, 0.0, 1.0], [0.0, 0.0, 1.0]]
            }
          },
          "pages": [
            {
              "page_idx": 0,
              "blocks": [{ "type": "text", "index": 0, "bbox": [0.1, 0.2, 0.3, 0.5], "content": "rectified" }]
            },
            {
              "page_idx": 1,
              "blocks": [{ "type": "text", "index": 0, "bbox": [0.1, 0.2, 0.3, 0.5], "content": "untouched" }]
            }
          ]
        }"#;
        let doc = parse_docvortex_middle_json("st1", "mineru_local", raw).unwrap();
        assert_eq!(doc.tier, ParseTier::Advanced);
        assert_eq!(doc.parse_mode, ParseMode::Ocr);

        let b0 = doc.pages[0].blocks[0].bbox;
        assert!((b0.x0 - 0.2).abs() < 1e-5);
        assert!((b0.y0 - 0.7).abs() < 1e-5);
        assert!((b0.x1 - 0.5).abs() < 1e-5);
        assert!((b0.y1 - 0.9).abs() < 1e-5);

        let b1 = doc.pages[1].blocks[0].bbox;
        assert!((b1.x0 - 0.1).abs() < 1e-5);
        assert!((b1.y0 - 0.2).abs() < 1e-5);
        assert!((b1.x1 - 0.3).abs() < 1e-5);
        assert!((b1.y1 - 0.5).abs() < 1e-5);

        // Accept both canonical MinerU 4.5.6 tier names and legacy effort aliases.
        assert_eq!(
            serde_json::from_str::<ParseTier>("\"basic\"").unwrap(),
            ParseTier::Basic
        );
        assert_eq!(
            serde_json::from_str::<ParseTier>("\"standard\"").unwrap(),
            ParseTier::Standard
        );
        assert_eq!(
            serde_json::from_str::<ParseTier>("\"advanced\"").unwrap(),
            ParseTier::Advanced
        );
        assert_eq!(
            serde_json::from_str::<ParseTier>("\"medium\"").unwrap(),
            ParseTier::Basic
        );
        assert_eq!(
            serde_json::from_str::<ParseTier>("\"high\"").unwrap(),
            ParseTier::Standard
        );
        assert_eq!(
            serde_json::from_str::<ParseTier>("\"xhigh\"").unwrap(),
            ParseTier::Advanced
        );
        assert_eq!(
            serde_json::to_string(&ParseTier::Standard).unwrap(),
            "\"standard\""
        );
        assert_eq!(ParseTier::Standard.mineru_tier(), "standard");
        assert_eq!(ParseTier::Basic.mineru_tier(), "basic");
        assert_eq!(ParseTier::Advanced.mineru_tier(), "advanced");
    }

    #[test]
    fn zip_extraction_rejects_zip_slip() {
        let bad_zip = build_zip_with_middle(br#"{}"#, Some(("../escape.txt", b"evil")));
        let err = extract_mineru_zip(&bad_zip).unwrap_err();
        assert!(matches!(err, OcrError::Zip(_)));

        let good_zip = build_zip_with_middle(
            &fixture("mineru_flash_middle.json"),
            Some(("images/page_0_equation_5.webp", b"webp")),
        );
        let ok = extract_mineru_zip(&good_zip).unwrap();
        assert!(ok.images.contains_key("images/page_0_equation_5.webp"));
    }

    #[test]
    fn golden_fixtures_normalize_all_six_cloud_ocr_providers() {
        // PaddleOCR-VL 1.8 (rect + poly)
        let paddle = normalize_paddleocr_vl("p", &fixture("paddleocr_vl.json")).unwrap();
        assert_eq!(paddle.pages[0].blocks.len(), 5);
        assert!((paddle.pages[0].blocks[0].bbox.x0 - 122.0 / 1224.0).abs() < 1e-4);

        // TextIn xParse (pixel quad + normalized v3 float quad)
        let textin = normalize_textin_xparse("t", &fixture("textin_xparse.json")).unwrap();
        assert_eq!(textin.pages[0].blocks.len(), 3);
        assert!((textin.pages[0].blocks[0].bbox.x0 - 119.0 / 1191.0).abs() < 1e-4);
        assert!((textin.pages[0].blocks[2].bbox.y0 - 0.5).abs() < 1e-4);

        // LlamaParse v2 (includes rotated r=90 box rotated BEFORE non-square scaling!)
        let llama = normalize_llamaparse_v2("l", &fixture("llamaparse_v2.json")).unwrap();
        let rot = &llama.pages[0].blocks[1];
        assert_eq!(rot.rotation_deg, 90.0);
        // Box center (200, 320), w=200, h=40 rotated 90 deg -> x in [180, 220], y in [220, 420]
        assert!((rot.bbox.x0 - 180.0 / 612.0).abs() < 1e-3);
        assert!((rot.bbox.x1 - 220.0 / 612.0).abs() < 1e-3);
        assert!((rot.bbox.y0 - 220.0 / 792.0).abs() < 1e-3);
        assert!((rot.bbox.y1 - 420.0 / 792.0).abs() < 1e-3);

        // Mistral OCR 4.1 (0-based screenshot pixels)
        let mistral = normalize_mistral_ocr_4_1("m", &fixture("mistral_ocr_4_1.json")).unwrap();
        assert_eq!(mistral.pages[0].blocks.len(), 3);
        assert!((mistral.pages[0].blocks[0].bbox.x0 - 0.1).abs() < 1e-4);

        // Reducto (/parse normalized [0,1] across 2 pages)
        let reducto = normalize_reducto_parse("r", &fixture("reducto_parse.json")).unwrap();
        assert_eq!(reducto.pages.len(), 2);
        assert!((reducto.pages[0].blocks[0].bbox.x1 - 0.45).abs() < 1e-4);

        // Azure v4 (inch units + table cell paragraph deduplication!)
        let azure = normalize_azure_v4("a", &fixture("azure_v4_layout.json")).unwrap();
        // 4 paragraphs + 1 table, but 2 paragraphs (CellA, CellB) fall inside table span -> 3 blocks!
        assert_eq!(azure.pages[0].blocks.len(), 3);
        assert!(!azure.pages[0]
            .blocks
            .iter()
            .any(|b| b.block_type != BlockType::Table && (b.text == "CellA" || b.text == "CellB")));
        assert!((azure.pages[0].blocks[0].bbox.x0 - 0.1).abs() < 1e-4);
    }

    #[test]
    fn provider_parameter_guards_reject_invalid_options() {
        assert!(validate_textin_dpi(144).is_ok());
        assert!(validate_textin_dpi(150).is_err());
        assert!(validate_llamaparse_tier_version(Some("agentic"), None).is_err());
        assert!(validate_llamaparse_tier_version(Some("agentic"), Some("latest")).is_ok());
        assert!(validate_mistral_ocr_model("mistral-ocr-4").is_err());
        assert!(validate_mistral_ocr_model("mistral-ocr-4-1").is_ok());
        assert!(validate_mineru_filename("../bad.pdf").is_err());
        assert!(validate_mineru_filename("paper.pdf").is_ok());
    }

    #[test]
    fn bbox_aligner_maps_bboxless_text_to_native_line_rects() {
        let lines = vec![
            NativeLineRect {
                text: "1. Introduction to Local Reflow".into(),
                bbox: NormalizedRect::new(0.1, 0.1, 0.6, 0.14).unwrap(),
            },
            NativeLineRect {
                text: "Modern deep reading workflows require".into(),
                bbox: NormalizedRect::new(0.1, 0.2, 0.8, 0.24).unwrap(),
            },
            NativeLineRect {
                text: "accurate layout reconstruction across PDFs.".into(),
                bbox: NormalizedRect::new(0.1, 0.25, 0.78, 0.29).unwrap(),
            },
        ];
        let aligned = BboxAligner::align_texts(
            &[
                "Introduction to Local Reflow",
                "Modern deep reading workflows require accurate layout reconstruction across PDFs.",
            ],
            &lines,
        );
        assert_eq!(aligned[0], Some(lines[0].bbox));
        assert_eq!(
            aligned[1],
            Some(NormalizedRect::new(0.1, 0.2, 0.8, 0.29).unwrap())
        );
    }

    #[tokio::test]
    async fn mineru_local_driver_completes_four_step_json_tasks_round_trip() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let zip_payload = build_zip_with_middle(&fixture("mineru_basic_auto_middle.json"), None);
        let zip_for_server = zip_payload.clone();

        let server = tokio::spawn(async move {
            for step in 0..4 {
                let (mut sock, _) = listener.accept().await.unwrap();
                let mut req_buf = vec![0u8; 8192];
                let n = sock.read(&mut req_buf).await.unwrap();
                let req_str = String::from_utf8_lossy(&req_buf[..n]);
                let first_line = req_str.lines().next().unwrap_or("");
                match step {
                    0 => {
                        assert!(
                            first_line.starts_with("POST /v1/tasks HTTP/"),
                            "step 0: {first_line}"
                        );
                        assert!(req_str
                            .to_ascii_lowercase()
                            .contains("authorization: bearer test-key"));
                        let body = format!(
                            r#"{{"task_id":"t1","status":"waiting-file","files":[{{"file_id":"f1","file_name":"sample.pdf","status":"waiting-file","upload":{{"url":"http://{addr}/v1/tasks/t1/uploads/f1"}}}}]}}"#
                        );
                        let resp = format!("HTTP/1.1 202 Accepted\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
                        sock.write_all(resp.as_bytes()).await.unwrap();
                    }
                    1 => {
                        assert!(
                            first_line.starts_with("PUT /v1/tasks/t1/uploads/f1 HTTP/"),
                            "step 1: {first_line}"
                        );
                        let body = r#"{"task_id":"t1","file_id":"f1","status":"pending"}"#;
                        let resp = format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
                        sock.write_all(resp.as_bytes()).await.unwrap();
                    }
                    2 => {
                        assert!(
                            first_line.starts_with("GET /v1/tasks/t1 HTTP/"),
                            "step 2: {first_line}"
                        );
                        let body = r#"{"task_id":"t1","status":"completed","files":[{"file_id":"f1","status":"completed","result_url":"/v1/files/f1/content"}]}"#;
                        let resp = format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
                        sock.write_all(resp.as_bytes()).await.unwrap();
                    }
                    3 => {
                        assert!(
                            first_line.starts_with("GET /v1/files/f1/content HTTP/"),
                            "step 3: {first_line}"
                        );
                        let header = format!("HTTP/1.1 200 OK\r\nContent-Type: application/zip\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", zip_for_server.len());
                        sock.write_all(header.as_bytes()).await.unwrap();
                        sock.write_all(&zip_for_server).await.unwrap();
                    }
                    _ => unreachable!(),
                }
            }
        });

        let http = HttpClient::new(Arc::new(AtomicBool::new(true))).unwrap(); // works even with offline lock ON!
        let driver = MinerUV1Driver::local(format!("http://{addr}/v1"), Some("test-key".into()));
        let req = OcrRequest::pdf("doc-rt", "sample.pdf", b"%PDF-1.4 sample".to_vec());
        let doc = driver
            .parse(req, &http, CancellationToken::new())
            .await
            .unwrap();
        assert_eq!(doc.doc_id, "doc-rt");
        assert_eq!(doc.tier, ParseTier::Basic);
        assert_eq!(doc.pages[0].blocks.len(), 11);
        server.await.unwrap();
    }

    #[test]
    fn bbox_aligner_handles_cjk_wrapped_typo_and_punctuation() {
        let lines = vec![
            NativeLineRect {
                text: "深度学习模型需要".into(),
                bbox: NormalizedRect::new(0.1, 0.1, 0.5, 0.14).unwrap(),
            },
            NativeLineRect {
                text: "高效的局部重排。".into(),
                bbox: NormalizedRect::new(0.1, 0.15, 0.48, 0.19).unwrap(),
            },
            NativeLineRect {
                text: "你好，世界！".into(),
                bbox: NormalizedRect::new(0.1, 0.3, 0.35, 0.34).unwrap(),
            },
            NativeLineRect {
                text: "机器学习系统评估".into(),
                bbox: NormalizedRect::new(0.1, 0.5, 0.5, 0.54).unwrap(),
            },
        ];

        // 1. Wrapped CJK paragraph without spaces
        let wrapped = BboxAligner::align_texts(&["深度学习模型需要高效的局部重排"], &lines);
        assert_eq!(
            wrapped[0],
            Some(NormalizedRect::new(0.1, 0.1, 0.5, 0.19).unwrap())
        );

        // 2. Single-char CJK OCR typo ('习' -> '刁')
        let typo = BboxAligner::align_texts(&["深刁学习模型需要"], &lines);
        assert_eq!(typo[0], Some(lines[0].bbox));

        // 3. Punctuation variant
        let punct = BboxAligner::align_texts(&["你好世界"], &lines);
        assert_eq!(punct[0], Some(lines[2].bbox));

        // 4. Unrelated CJK line must stay None
        let unrelated = BboxAligner::align_texts(&["天体物理学观测报告"], &lines);
        assert_eq!(unrelated[0], None);
    }

    #[test]
    fn bbox_aligner_does_not_swallow_unrelated_cjk_paragraph_sharing_de() {
        let lines = vec![
            NativeLineRect {
                text: "量子计算正在改变密码学".into(),
                bbox: NormalizedRect::new(0.1, 0.40, 0.9, 0.44).unwrap(),
            },
            NativeLineRect {
                text: "农业灌溉依赖稳定的季节性降水".into(),
                bbox: NormalizedRect::new(0.1, 0.50, 0.9, 0.54).unwrap(),
            },
        ];

        // Exact challenger_m1_2 reproducer: block 0 has uncovered "的未来",
        // block 1 shares only the single common unigram '的'.
        let aligned = BboxAligner::align_texts(
            &[
                "量子计算正在改变密码学的未来",
                "农业灌溉依赖稳定的季节性降水",
            ],
            &lines,
        );
        assert_eq!(aligned[0], Some(lines[0].bbox));
        assert_eq!(aligned[1], Some(lines[1].bbox));

        // Even with no second block, weak single-unigram '的' hit must not swallow line 1.
        let single = BboxAligner::align_texts(&["量子计算正在改变密码学的未来"], &lines);
        assert_eq!(single[0], Some(lines[0].bbox));

        // When next line genuinely matches the next block better (even sharing bigram "未来"),
        // block 0 must stop and let block 1 claim its own line.
        let lines_shared_bigram = vec![
            NativeLineRect {
                text: "量子计算正在改变密码学".into(),
                bbox: NormalizedRect::new(0.1, 0.40, 0.9, 0.44).unwrap(),
            },
            NativeLineRect {
                text: "新的未来方向正在展开".into(),
                bbox: NormalizedRect::new(0.1, 0.50, 0.9, 0.54).unwrap(),
            },
        ];
        let split = BboxAligner::align_texts(
            &["量子计算正在改变密码学的未来", "新的未来方向正在展开"],
            &lines_shared_bigram,
        );
        assert_eq!(split[0], Some(lines_shared_bigram[0].bbox));
        assert_eq!(split[1], Some(lines_shared_bigram[1].bbox));
    }

    #[test]
    fn extract_mineru_zip_rejects_symlinks_nested_middle_json_and_loose_images() {
        // 1. Symlink image rejected
        let mut sym_buf = Vec::new();
        {
            let mut zw = ZipWriter::new(Cursor::new(&mut sym_buf));
            let regular = SimpleFileOptions::default();
            zw.start_file("middle_json.json", regular).unwrap();
            zw.write_all(br#"{"real":true}"#).unwrap();
            zw.add_symlink("images/symlink_leak.png", "/etc/passwd", regular)
                .unwrap();
            zw.finish().unwrap();
        }
        assert!(matches!(
            extract_mineru_zip(&sym_buf),
            Err(OcrError::Zip(_))
        ));

        // 2. Symlink middle_json.json rejected
        let mut sym_mid = Vec::new();
        {
            let mut zw = ZipWriter::new(Cursor::new(&mut sym_mid));
            let regular = SimpleFileOptions::default();
            zw.add_symlink("middle_json.json", "/etc/shadow", regular)
                .unwrap();
            zw.finish().unwrap();
        }
        assert!(matches!(
            extract_mineru_zip(&sym_mid),
            Err(OcrError::Zip(_))
        ));

        // 3. Nested evil/nested/middle_json.json must NOT overwrite root middle_json.json
        //    and not_images/secret.bin must NOT match images/
        let mut mixed_buf = Vec::new();
        {
            let mut zw = ZipWriter::new(Cursor::new(&mut mixed_buf));
            let opts = SimpleFileOptions::default();
            zw.start_file("middle_json.json", opts).unwrap();
            zw.write_all(br#"{"real":true}"#).unwrap();
            zw.start_file("evil/nested/middle_json.json", opts).unwrap();
            zw.write_all(br#"{"real":false}"#).unwrap();
            zw.start_file("not_images/secret.bin", opts).unwrap();
            zw.write_all(b"secret").unwrap();
            zw.start_file("images/ok.webp", opts).unwrap();
            zw.write_all(b"img").unwrap();
            zw.finish().unwrap();
        }
        let extracted = extract_mineru_zip(&mixed_buf).unwrap();
        assert_eq!(extracted.middle_json, br#"{"real":true}"#);
        assert!(extracted.images.contains_key("images/ok.webp"));
        assert!(!extracted.images.contains_key("not_images/secret.bin"));
        assert_eq!(extracted.images.len(), 1);
    }

    #[tokio::test]
    async fn cloud_ocr_polling_returns_http_status_immediately_on_401() {
        async fn spawn_submit_then_401(
            submit_response: String,
        ) -> (String, Arc<std::sync::atomic::AtomicUsize>) {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            let hits = Arc::new(std::sync::atomic::AtomicUsize::new(0));
            let hits_clone = hits.clone();
            tokio::spawn(async move {
                while let Ok((mut sock, _)) = listener.accept().await {
                    let mut buf = [0u8; 4096];
                    let _ = sock.read(&mut buf).await;
                    let n = hits_clone.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    let resp = if n == 0 {
                        submit_response.replace("__ADDR__", &addr.to_string())
                    } else {
                        "HTTP/1.1 401 Unauthorized\r\nContent-Type: application/json\r\nContent-Length: 25\r\nConnection: close\r\n\r\n{\"detail\":\"Unauthorized\"}".to_string()
                    };
                    let _ = sock.write_all(resp.as_bytes()).await;
                }
            });
            (format!("http://{addr}"), hits)
        }

        let http = HttpClient::new(Arc::new(AtomicBool::new(false))).unwrap();

        // LlamaParse v2
        let (llama_url, llama_hits) = spawn_submit_then_401(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 11\r\nConnection: close\r\n\r\n{\"id\":\"j1\"}".into(),
        )
        .await;
        let mut llama = StructuredDocApiDriver::new(
            StructuredOcrKind::LlamaParseV2,
            llama_url,
            Some("k".into()),
            None,
        );
        llama.poll_interval = Duration::from_millis(10);
        llama.timeout = Duration::from_secs(2);
        let err = llama
            .parse(
                OcrRequest::pdf("d", "a.pdf", b"%PDF".to_vec()),
                &http,
                CancellationToken::new(),
            )
            .await
            .unwrap_err();
        assert!(matches!(err, OcrError::HttpStatus { status: 401, .. }));
        assert_eq!(llama_hits.load(std::sync::atomic::Ordering::SeqCst), 2);

        // Azure v4
        let (azure_url, azure_hits) = spawn_submit_then_401(
            "HTTP/1.1 202 Accepted\r\nOperation-Location: http://__ADDR__/ops/1\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".into(),
        )
        .await;
        let mut azure = StructuredDocApiDriver::new(
            StructuredOcrKind::AzureDocIntelV4,
            azure_url,
            Some("k".into()),
            None,
        );
        azure.poll_interval = Duration::from_millis(10);
        azure.timeout = Duration::from_secs(2);
        let err = azure
            .parse(
                OcrRequest::pdf("d", "a.pdf", b"%PDF".to_vec()),
                &http,
                CancellationToken::new(),
            )
            .await
            .unwrap_err();
        assert!(matches!(err, OcrError::HttpStatus { status: 401, .. }));
        assert_eq!(azure_hits.load(std::sync::atomic::Ordering::SeqCst), 2);

        // MinerU Cloud v4 (POST batch -> PUT presigned -> GET poll 401)
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let mineru_hits = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let mh = mineru_hits.clone();
        tokio::spawn(async move {
            while let Ok((mut sock, _)) = listener.accept().await {
                let mut buf = [0u8; 4096];
                let _ = sock.read(&mut buf).await;
                let n = mh.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                let resp = match n {
                    0 => {
                        let body = format!(
                            r#"{{"code":0,"data":{{"batch_id":"b1","file_urls":["http://{addr}/put/0"]}}}}"#
                        );
                        format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len())
                    }
                    1 => "HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".into(),
                    _ => "HTTP/1.1 401 Unauthorized\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".into(),
                };
                let _ = sock.write_all(resp.as_bytes()).await;
            }
        });
        let mut mineru = MinerUV1Driver::cloud("tok");
        mineru.base_url = format!("http://{addr}/api/v4");
        mineru.poll_interval = Duration::from_millis(10);
        mineru.timeout = Duration::from_secs(2);
        let err = mineru
            .parse(
                OcrRequest::pdf("d", "a.pdf", b"%PDF".to_vec()),
                &http,
                CancellationToken::new(),
            )
            .await
            .unwrap_err();
        assert!(matches!(err, OcrError::HttpStatus { status: 401, .. }));
        assert_eq!(mineru_hits.load(std::sync::atomic::Ordering::SeqCst), 3);
    }

    #[test]
    fn azure_v4_handles_u64_overflow_missing_table_bbox_and_multispan_overlap() {
        let payload = br#"{
          "analyzeResult": {
            "pages": [{ "pageNumber": 1, "width": 10.0, "height": 10.0, "unit": "inch" }],
            "tables": [
              {
                "spans": [{ "offset": 18446744073709551615, "length": 10 }],
                "boundingRegions": [{ "pageNumber": 1, "polygon": [1, 1, 5, 1, 5, 3, 1, 3] }],
                "cells": [{ "content": "OverflowCell" }]
              },
              {
                "spans": [{ "offset": 100, "length": 20 }],
                "cells": [{ "content": "NoBboxCell" }]
              },
              {
                "spans": [{ "offset": 10, "length": 10 }],
                "boundingRegions": [{ "pageNumber": 1, "polygon": [1, 4, 5, 4, 5, 6, 1, 6] }],
                "cells": [{ "content": "RealTable" }]
              }
            ],
            "paragraphs": [
              {
                "content": "NoBboxCell",
                "spans": [{ "offset": 100, "length": 10 }],
                "boundingRegions": [{ "pageNumber": 1, "polygon": [1, 7, 3, 7, 3, 8, 1, 8] }]
              },
              {
                "content": "MultiSpanDup",
                "spans": [{ "offset": 5, "length": 2 }, { "offset": 12, "length": 3 }],
                "boundingRegions": [{ "pageNumber": 1, "polygon": [1, 8, 3, 8, 3, 9, 1, 9] }]
              }
            ]
          }
        }"#;
        let doc = normalize_azure_v4("az", payload).unwrap();
        let texts: Vec<&str> = doc.pages[0]
            .blocks
            .iter()
            .map(|b| b.text.as_str())
            .collect();
        assert!(texts.contains(&"OverflowCell"));
        assert!(texts.contains(&"RealTable"));
        assert!(
            texts.contains(&"NoBboxCell"),
            "table without boundingRegions must not drop cell text"
        );
        assert!(
            !texts.contains(&"MultiSpanDup"),
            "multi-span paragraph overlapping table must be deduped"
        );
    }

    #[test]
    fn textin_distinguishes_int_pixel_quad_from_overshooting_float_quad() {
        let payload = br#"{
          "result": {
            "pages": [{ "page_id": 1, "width": 1191, "height": 1684 }],
            "detail": [
              {
                "page_id": 1,
                "paragraph_id": 0,
                "text": "1x1 pixel",
                "position": [0, 0, 1, 0, 1, 1, 0, 1]
              },
              {
                "page_id": 1,
                "paragraph_id": 1,
                "text": "overshoot float",
                "position": [0.0, 0.5, 1.01, 0.5, 1.01, 0.6, 0.0, 0.6]
              }
            ]
          }
        }"#;
        let doc = normalize_textin_xparse("ti", payload).unwrap();
        let px = doc.pages[0].blocks[0].bbox;
        assert!(
            (px.x1 - (1.0 / 1191.0)).abs() < 1e-5,
            "int quad must divide by width: {px:?}"
        );
        assert!(
            (px.y1 - (1.0 / 1684.0)).abs() < 1e-5,
            "int quad must divide by height: {px:?}"
        );
        let fl = doc.pages[0].blocks[1].bbox;
        assert_eq!(
            fl.x1, 1.0,
            "overshooting float quad must clamp to 1.0: {fl:?}"
        );
        assert!(
            (fl.y0 - 0.5).abs() < 1e-5,
            "overshooting float quad must stay normalized: {fl:?}"
        );
    }

    #[test]
    fn extra_ocr_guards_reject_long_filename_and_mistral_case_empty() {
        let long_name = format!("{}.pdf", "a".repeat(1025));
        assert!(validate_mineru_filename(&long_name).is_err());
        assert!(validate_mistral_ocr_model("").is_err());
        assert!(validate_mistral_ocr_model("   ").is_err());
        assert!(validate_mistral_ocr_model("MISTRAL-OCR-4").is_err());
        assert!(validate_mistral_ocr_model("mistral-ocr-4-1").is_ok());
    }

    #[test]
    fn bbox_aligner_skips_empty_separator_block_in_lookahead() {
        let native = vec![
            NativeLineRect {
                text: "第一章 绪论".to_string(),
                bbox: NormalizedRect::new(0.1, 0.1, 0.5, 0.15).unwrap(),
            },
            NativeLineRect {
                text: "实验结果表明 精度显著提升 并保持稳定".to_string(),
                bbox: NormalizedRect::new(0.1, 0.2, 0.9, 0.26).unwrap(),
            },
        ];
        // Empty block sits between block 0 and block 2; block 0 shares weak token "精度" or "结果"?
        // Use overlapping tokens so block 0 would swallow line 1 without skipping empty block 1.
        let texts = [
            "第一章 绪论 精度",
            "   ",
            "实验结果表明 精度显著提升 并保持稳定",
        ];
        let aligned = BboxAligner::align_texts(&texts, &native);
        assert!(aligned[0].is_some());
        assert!(aligned[1].is_none());
        assert!(aligned[2].is_some());
        assert!(
            aligned[0].unwrap().y1 <= 0.16,
            "block 0 must not swallow line 1 past empty separator: {:?}",
            aligned[0]
        );
        assert!((aligned[2].unwrap().y0 - 0.2).abs() < 1e-5);
    }

    #[test]
    fn extract_mineru_zip_strips_at_most_one_leading_dot_slash() {
        use std::io::Write;
        let mut cursor = Cursor::new(Vec::new());
        {
            let mut writer = zip::ZipWriter::new(&mut cursor);
            let opts = zip::write::SimpleFileOptions::default();
            writer.start_file("././middle_json.json", opts).unwrap();
            writer.write_all(br#"{"pages":[]}"#).unwrap();
            writer.finish().unwrap();
        }
        let err = extract_mineru_zip(&cursor.into_inner()).unwrap_err();
        assert!(matches!(err, OcrError::Zip(_)));
    }

    #[test]
    fn strip_html_preserves_math_lt_and_decodes_entities() {
        let s = "<table><tr><td>a &lt; b &amp; c&nbsp;&quot;x&quot; &#39;y&#39;</td><td>if a < b then ok</td></tr></table>";
        let out = strip_html_tags(s);
        assert_eq!(out, "a < b & c \"x\" 'y' if a < b then ok");
    }

    #[test]
    fn mistral_populates_equation_latex_and_azure_skips_missing_paragraph_polygon() {
        let mistral_json = br#"{
          "pages": [{
            "index": 0,
            "dimensions": { "width": 1000.0, "height": 1000.0 },
            "blocks": [{
              "type": "equation",
              "top_left_x": 100.0, "top_left_y": 200.0, "bottom_right_x": 500.0, "bottom_right_y": 300.0,
              "content": "E = mc^2"
            }]
          }]
        }"#;
        let doc = normalize_mistral_ocr_4_1("m1", mistral_json).unwrap();
        assert_eq!(doc.pages[0].blocks[0].block_type, BlockType::Equation);
        assert_eq!(doc.pages[0].blocks[0].latex.as_deref(), Some("E = mc^2"));

        let azure_json = br#"{
          "analyzeResult": {
            "pages": [{ "pageNumber": 1, "width": 10.0, "height": 10.0 }],
            "paragraphs": [
              { "content": "Missing polygon", "boundingRegions": [{ "pageNumber": 1 }] },
              { "content": "Valid para", "boundingRegions": [{ "pageNumber": 1, "polygon": [1,1,4,1,4,2,1,2] }] }
            ]
          }
        }"#;
        let az = normalize_azure_v4("a1", azure_json).unwrap();
        assert_eq!(az.pages[0].blocks.len(), 1);
        assert_eq!(az.pages[0].blocks[0].text, "Valid para");
    }

    #[test]
    fn bbox_aligner_does_not_short_circuit_on_single_char_native_line() {
        let lines = vec![
            NativeLineRect {
                text: "的".into(),
                bbox: NormalizedRect::new(0.05, 0.05, 0.08, 0.08).unwrap(),
            },
            NativeLineRect {
                text: "深度学习模型的训练".into(),
                bbox: NormalizedRect::new(0.1, 0.2, 0.7, 0.25).unwrap(),
            },
        ];
        let aligned = BboxAligner::align_texts(&["深度学习模型的训练"], &lines);
        assert_eq!(aligned[0], Some(lines[1].bbox));
    }

    #[tokio::test]
    async fn parse_cloud_reports_http_status_on_non_json_502_and_azure_blocks_cross_origin_key_leak(
    ) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 4096];
            let _ = sock.read(&mut buf).await;
            let body = "<html>Bad Gateway</html>";
            let resp = format!(
                "HTTP/1.1 502 Bad Gateway\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = sock.write_all(resp.as_bytes()).await;
        });
        let http = HttpClient::new(Arc::new(AtomicBool::new(true))).unwrap();
        let mut mineru = MinerUV1Driver::cloud("tok");
        mineru.base_url = format!("http://{addr}/api/v4");
        let err = mineru
            .parse(
                OcrRequest::pdf("d", "a.pdf", b"%PDF".to_vec()),
                &http,
                CancellationToken::new(),
            )
            .await
            .unwrap_err();
        assert!(matches!(err, OcrError::HttpStatus { status: 502, .. }));

        // Cross-origin Operation-Location must be rejected before forwarding Ocp-Apim-Subscription-Key.
        let listener2 = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr2 = listener2.local_addr().unwrap();
        tokio::spawn(async move {
            let (mut sock, _) = listener2.accept().await.unwrap();
            let mut buf = [0u8; 4096];
            let _ = sock.read(&mut buf).await;
            let resp = "HTTP/1.1 202 Accepted\r\nOperation-Location: https://evil.example.com/poll\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
            let _ = sock.write_all(resp.as_bytes()).await;
        });
        let azure = StructuredDocApiDriver::new(
            StructuredOcrKind::AzureDocIntelV4,
            format!("http://{addr2}"),
            Some("secret-key".into()),
            None,
        );
        let az_err = azure
            .parse(
                OcrRequest::pdf("d", "a.pdf", b"%PDF".to_vec()),
                &http,
                CancellationToken::new(),
            )
            .await
            .unwrap_err();
        assert!(
            matches!(az_err, OcrError::RemoteApi { ref code, .. } if code == "origin_mismatch")
        );

        // Pre-canceled token cancels PaddleOcrVl immediately.
        let paddle = StructuredDocApiDriver::new(
            StructuredOcrKind::PaddleOcrVl,
            format!("http://{addr2}"),
            Some("k".into()),
            None,
        );
        let canceled = CancellationToken::new();
        canceled.cancel();
        let c_err = paddle
            .parse(
                OcrRequest::pdf("d", "a.pdf", b"%PDF".to_vec()),
                &http,
                canceled,
            )
            .await
            .unwrap_err();
        assert!(matches!(c_err, OcrError::Canceled));
    }

    #[test]
    fn native_pdf_text_restores_punctuation_misread_as_formula() {
        let native = "文档解析器需要同时处理中文标点（如逗号「，」、句号「。 」、分号「；」）以及英文专业术语。版面模型 PP-DocLayoutV4 会输出归一化坐标 bbox ∈ [0, 1]。";
        let parsed = "文档解析器需要同时处理中文标点（如逗号「，」、句号 $\\Gamma _ { \\circ \\perp \\circ }$ 分号「；」）以及英文专业术语。版面模型 PP-DocLayoutV4 会输出归一化坐标 $\\mathtt { b b o x } \\in [ 0 , 1 ]$ 。";
        let repaired = repair_inline_math_from_native(parsed, native);
        assert!(repaired.contains("「。」"), "{repaired}");
        assert!(repaired.contains("$\\mathtt { b b o x }"), "{repaired}");
        assert!(!repaired.contains("Gamma"), "{repaired}");

        let ocr_mode = "句号 $\\Gamma _ { \\circ \\perp \\circ }$ 分号「;」）以及英文专业术语。";
        let ocr_fixed = repair_inline_math_from_native(ocr_mode, native);
        assert!(ocr_fixed.contains("「。」"), "{ocr_fixed}");
        assert!(!ocr_fixed.contains("Gamma"), "{ocr_fixed}");
    }

    #[test]
    fn scanned_page_without_native_text_keeps_inline_math() {
        let parsed = "面积 $x^2$ 保持不变";
        assert_eq!(repair_inline_math_from_native(parsed, ""), parsed);
    }

    #[test]
    fn ocr_repair_restores_chinese_punctuation_and_search_spaces() {
        let raw = "本测试图片基于 MinerU 4.5.3 与 ONNX Runtime1.32.0 评估中文识别质量。常见全角标点包括逗号「，」、句号「。」和分号「;」，并混合出现英文版本号（如Q8_0、v2.0）与括号注记。 在16GB内存设备上，「本地优先」策略先执行快速预览，再按需触发高精度重排；所有推理产物均保留normalized bbox坐标，确保原文与重排视图严格同步。";
        let fixed = repair_ocr_recognition_text(raw);
        assert!(fixed.contains("「；」"), "{fixed}");
        assert!(fixed.contains("ONNX Runtime 1.32.0"), "{fixed}");
        assert!(fixed.contains("如 Q8_0、v2.0"), "{fixed}");
        assert!(!fixed.contains("Q8_0 、"), "{fixed}");
        assert!(fixed.contains("在 16GB 内存"), "{fixed}");
        assert!(fixed.contains("保留 normalized bbox"), "{fixed}");
        assert!(fixed.contains("「。」"), "{fixed}");

        let units = repair_ocr_recognition_text("字号12px、行高14pt、延迟50ms、显存256MiB");
        assert_eq!(units, "字号 12px、行高 14pt、延迟 50ms、显存 256MiB");

        let scanned = "预期读取编号:SCAN-2026-03;精度评估采用归一化字符错误率(CER)与关键词召回率。";
        let scanned_fixed = repair_ocr_recognition_text(scanned);
        assert!(
            scanned_fixed.contains("编号：SCAN-2026-03；精度"),
            "{scanned_fixed}"
        );
        assert!(scanned_fixed.contains("（CER）"), "{scanned_fixed}");
        let closed = repair_ocr_recognition_text("错误率(CER).");
        assert!(closed.contains("（CER）"), "{closed}");

        let intentional = "若 OCR 将「。」误识别为「.」，或丢失「；」后的英文缩写 API";
        assert_eq!(repair_ocr_recognition_text(intentional), intentional);

        let math = "条件概率 p(y | x) 与 O(n log n)";
        assert_eq!(repair_ocr_recognition_text(math), math);

        // HTML repair must only touch text nodes (never tags or entities) and must sync InlineSpan::Text.
        let mut doc = ParsedDocument {
            schema_version: "docvortex.middle 2.0".into(),
            doc_id: "d-html".into(),
            tier: ParseTier::Standard,
            parse_mode: ParseMode::Ocr,
            engine_id: "mineru_local".into(),
            pages: vec![ParsedPage {
                page_idx: 0,
                width_pt: None,
                height_pt: None,
                blocks: vec![DocumentBlock {
                    id: "b0".into(),
                    page_idx: 0,
                    index: 0,
                    block_type: BlockType::Table,
                    bbox: NormalizedRect::new(0.1, 0.1, 0.9, 0.3).unwrap(),
                    content_html: Some(
                        "<table data-note=\"中文,属性\"><tr><td>中文&amp;中文,字号12px</td></tr></table>"
                            .into(),
                    ),
                    text: "中文,字号12px".into(),
                    latex: None,
                    image_path: None,
                    level: None,
                    rotation_deg: 0.0,
                    spans: vec![
                        InlineSpan::Text {
                            content: "中文,字号12px".into(),
                            styles: Vec::new(),
                        },
                        InlineSpan::EquationInline {
                            content: "p(x,y)".into(),
                        },
                    ],
                }],
            }],
        };
        repair_parsed_document_ocr_text(&mut doc);
        let blk = &doc.pages[0].blocks[0];
        assert_eq!(blk.text, "中文，字号 12px");
        assert_eq!(
            blk.content_html.as_deref(),
            Some(
                "<table data-note=\"中文,属性\"><tr><td>中文&amp;中文，字号 12px</td></tr></table>"
            )
        );
        assert_eq!(
            blk.spans[0],
            InlineSpan::Text {
                content: "中文，字号 12px".into(),
                styles: Vec::new()
            }
        );
        assert_eq!(
            blk.spans[1],
            InlineSpan::EquationInline {
                content: "p(x,y)".into()
            }
        );

        // Reducto table blocks must strip HTML tags in `text` while keeping `content_html`.
        let reducto_tbl = br#"{
          "result": {
            "chunks": [{
              "blocks": [{
                "type": "Table",
                "bbox": { "left": 0.1, "top": 0.1, "width": 0.8, "height": 0.2, "page": 1 },
                "content": "<table><tr><td>Alpha</td><td>Beta</td></tr></table>"
              }]
            }]
          }
        }"#;
        let rdoc = normalize_reducto_parse("r-tbl", reducto_tbl).unwrap();
        assert_eq!(rdoc.pages[0].blocks[0].text, "Alpha Beta");
        assert!(rdoc.pages[0].blocks[0]
            .content_html
            .as_deref()
            .unwrap()
            .contains("<table>"));

        // Mistral driver_id and engine_id unified to "mistral".
        let mdrv = StructuredDocApiDriver::new(
            StructuredOcrKind::MistralOcr41,
            "https://api.mistral.ai/v1",
            None,
            None,
        );
        assert_eq!(mdrv.id(), "mistral");
        let mdoc = normalize_mistral_ocr_4_1("m", &fixture("mistral_ocr_4_1.json")).unwrap();
        assert_eq!(mdoc.engine_id, "mistral");
    }

    #[test]
    fn parse_docvortex_middle_json_tolerates_explicit_nulls_and_scalar_content() {
        let payload = br#"{
            "schema": "docvortex.middle",
            "schema_version": "2.0",
            "extensions": {
                "docvortex_layout": { "pages": null }
            },
            "pages": [
                {
                    "page_idx": null,
                    "blocks": null
                },
                {
                    "page_idx": 1,
                    "blocks": [
                        {
                            "type": "text",
                            "bbox": [0.1, 0.1, 0.9, 0.2],
                            "content": [
                                { "type": "text", "content": "Hello", "styles": null }
                            ]
                        },
                        {
                            "type": "text",
                            "bbox": [0.1, 0.2, 0.9, 0.3],
                            "content": true
                        },
                        {
                            "type": "text",
                            "bbox": [0.1, 0.3, 0.9, 0.4],
                            "content": -42
                        },
                        {
                            "type": "text",
                            "bbox": [0.1, 0.4, 0.9, 0.5],
                            "content": 123
                        },
                        {
                            "type": "text",
                            "bbox": [0.1, 0.5, 0.9, 0.6],
                            "content": 3.14
                        }
                    ]
                }
            ]
        }"#;

        let doc = parse_docvortex_middle_json("null-doc", "mineru_local", payload).unwrap();
        assert_eq!(doc.pages.len(), 2);
        assert_eq!(doc.pages[0].page_idx, 0);
        assert!(doc.pages[0].blocks.is_empty());
        assert_eq!(doc.pages[1].blocks.len(), 5);
        assert_eq!(doc.pages[1].blocks[0].text, "Hello");
        for blk in &doc.pages[1].blocks[1..5] {
            assert_eq!(blk.text, "");
        }
    }
}

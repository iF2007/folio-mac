//! MinerU 4.5.6 local/cloud driver, hardened ZIP extraction, and zero-buffering
//! `sonic-rs` `docvortex.middle 2.0 / 2.1` parser.

use std::collections::HashMap;
use std::io::{Cursor, Read};
use std::path::Component;
use std::time::Duration;

use async_trait::async_trait;
use reqwest::Method;
use serde::Deserialize;
use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;
use zip::ZipArchive;

use crate::core::http::{HttpClient, HttpRequest};
use crate::core::types::{
    BlockType, DocumentBlock, InlineSpan, NormalizedRect, ParseMode, ParseTier, ParsedDocument,
    ParsedPage,
};
use crate::providers::ocr::{
    parse_block_type, poll_until_ready, same_origin, send_and_read_ok_until, send_json_until,
    strip_html_tags, DocumentParser, OcrError, OcrRequest, PollOutcome, MAX_HTTP_JSON_BYTES,
    MAX_HTTP_ZIP_BYTES, MAX_ZIP_ENTRIES, MAX_ZIP_ENTRY_BYTES, MAX_ZIP_TOTAL_BYTES,
};

const MINERU_CANCEL_TIMEOUT: Duration = Duration::from_secs(4);

/// Exponential polling backoff (`initial -> 2x -> ... -> cap`, e.g. `15ms -> 30ms -> 60ms -> 100ms`)
/// so fast local MinerU pages complete with minimal polling latency while long jobs stay quiet.
async fn poll_with_backoff_until_ready<T, F, Fut, OnCancel, CancelFut>(
    initial_interval: Duration,
    max_interval: Duration,
    deadline: tokio::time::Instant,
    label: &str,
    cancel: &CancellationToken,
    mut step: F,
    mut on_cancel: OnCancel,
) -> Result<T, OcrError>
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = Result<PollOutcome<T>, OcrError>>,
    OnCancel: FnMut() -> CancelFut,
    CancelFut: std::future::Future<Output = ()>,
{
    let cap = max_interval.max(initial_interval);
    let mut wait = initial_interval;
    loop {
        if cancel.is_cancelled() {
            on_cancel().await;
            return Err(OcrError::Canceled);
        }
        if tokio::time::Instant::now() >= deadline {
            return Err(OcrError::Timeout(label.into()));
        }
        match step().await? {
            PollOutcome::Ready(val) => return Ok(val),
            PollOutcome::Pending => {
                tokio::select! {
                    _ = cancel.cancelled() => {
                        on_cancel().await;
                        return Err(OcrError::Canceled);
                    }
                    _ = tokio::time::sleep(wait) => {}
                }
                wait = wait.saturating_mul(2).min(cap);
            }
        }
    }
}

#[derive(Debug, Clone)]
pub struct ExtractedMinerUZip {
    pub middle_json: Vec<u8>,
    pub markdown: Option<String>,
    pub images: HashMap<String, Vec<u8>>,
}

pub fn validate_mineru_filename(file_name: &str) -> Result<(), OcrError> {
    if file_name.is_empty() || matches!(file_name, "." | "..") {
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
        .any(|c| matches!(c, '/' | '\\' | ':') || c.is_control())
    {
        return Err(OcrError::InvalidInput(format!(
            "文件名不得包含路径分隔符或控制字符: {file_name:?}"
        )));
    }
    Ok(())
}

pub fn extract_mineru_zip(zip_bytes: &[u8]) -> Result<ExtractedMinerUZip, OcrError> {
    let mut archive =
        ZipArchive::new(Cursor::new(zip_bytes)).map_err(|e| OcrError::Zip(e.to_string()))?;
    if archive.len() > MAX_ZIP_ENTRIES {
        return Err(OcrError::Zip(format!(
            "ZIP 条目数量超过上限 ({MAX_ZIP_ENTRIES})"
        )));
    }
    let (mut middle_json, mut markdown, mut images, mut total) =
        (None, None, HashMap::new(), 0_u64);
    for i in 0..archive.len() {
        let entry = archive
            .by_index(i)
            .map_err(|e| OcrError::Zip(e.to_string()))?;
        let name = entry
            .name()
            .map_err(|e| OcrError::Zip(e.to_string()))?
            .into_owned();
        let bad_path = name.is_empty()
            || name.starts_with('/')
            || name.contains('\\')
            || name.contains('\0')
            || std::path::Path::new(&name)
                .components()
                .any(|c| !matches!(c, Component::Normal(_) | Component::CurDir));
        if bad_path {
            return Err(OcrError::Zip(format!("检测到非法 ZIP 路径: {name}")));
        }
        if entry.is_symlink()
            || entry
                .unix_mode()
                .is_some_and(|m| (m & 0o170000) == 0o120000)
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
        entry
            .take(MAX_ZIP_ENTRY_BYTES + 1)
            .read_to_end(&mut buf)
            .map_err(|e| OcrError::Zip(e.to_string()))?;
        if (buf.len() as u64) > MAX_ZIP_ENTRY_BYTES {
            return Err(OcrError::Zip(format!(
                "ZIP 解压字节超过上限 ({MAX_ZIP_ENTRY_BYTES} 字节): {name}"
            )));
        }
        total = total.saturating_add(buf.len() as u64);
        if total > MAX_ZIP_TOTAL_BYTES {
            return Err(OcrError::Zip(format!(
                "ZIP 总解压字节超过上限 ({MAX_ZIP_TOTAL_BYTES} 字节)"
            )));
        }
        let norm = name.strip_prefix("./").unwrap_or(&name);
        if norm == "middle_json.json" {
            if middle_json.is_some() {
                return Err(OcrError::Zip(
                    "ZIP 中包含重复的根目录 middle_json.json".into(),
                ));
            }
            middle_json = Some(buf);
        } else if norm == "markdown.md" {
            markdown = Some(String::from_utf8_lossy(&buf).into_owned());
        } else if norm.starts_with("images/") {
            images.insert(norm.into(), buf);
        }
    }
    Ok(ExtractedMinerUZip {
        middle_json: middle_json
            .ok_or_else(|| OcrError::Zip("ZIP 中缺少 middle_json.json".into()))?,
        markdown,
        images,
    })
}

// Zero-buffering SIMD `sonic-rs` visitors preserving exact speed and OcrError::Bbox contracts.
struct NumCell(Option<f64>);
impl<'de> Deserialize<'de> for NumCell {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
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
        d.deserialize_any(V)
    }
}

#[derive(Debug)]
enum RawBbox {
    Valid([f64; 4]),
    BadLen(usize),
    Invalid,
}

impl<'de> Deserialize<'de> for RawBbox {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> serde::de::Visitor<'de> for V {
            type Value = RawBbox;
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("bbox")
            }
            fn visit_seq<A: serde::de::SeqAccess<'de>>(
                self,
                mut seq: A,
            ) -> Result<Self::Value, A::Error> {
                let (mut vals, mut n, mut bad) = ([0.0_f64; 4], 0usize, false);
                while let Some(NumCell(opt)) = seq.next_element::<NumCell>()? {
                    match opt {
                        Some(f) if n < 4 => vals[n] = f,
                        Some(_) => {}
                        None => bad = true,
                    }
                    n += 1;
                }
                Ok(if n != 4 {
                    RawBbox::BadLen(n)
                } else if bad {
                    RawBbox::Invalid
                } else {
                    RawBbox::Valid(vals)
                })
            }
            fn visit_unit<E: serde::de::Error>(self) -> Result<Self::Value, E> {
                Ok(RawBbox::Invalid)
            }
        }
        d.deserialize_any(V)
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

fn null_default<'de, D: serde::Deserializer<'de>, T: Default + Deserialize<'de>>(
    d: D,
) -> Result<T, D::Error> {
    Ok(Option::<T>::deserialize(d)?.unwrap_or_default())
}

enum RawContent {
    Text(String),
    Array(Vec<RawContentItem>),
    Other,
}

impl<'de> Deserialize<'de> for RawContent {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> serde::de::Visitor<'de> for V {
            type Value = RawContent;
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("content")
            }
            fn visit_str<E: serde::de::Error>(self, v: &str) -> Result<Self::Value, E> {
                Ok(RawContent::Text(v.into()))
            }
            fn visit_string<E: serde::de::Error>(self, v: String) -> Result<Self::Value, E> {
                Ok(RawContent::Text(v))
            }
            fn visit_seq<A: serde::de::SeqAccess<'de>>(
                self,
                mut seq: A,
            ) -> Result<Self::Value, A::Error> {
                let mut items = Vec::with_capacity(seq.size_hint().unwrap_or(0));
                while let Some(it) = seq.next_element::<RawContentItem>()? {
                    items.push(it);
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
        d.deserialize_any(V)
    }
}

#[derive(Deserialize)]
struct RawContentItem {
    #[serde(rename = "type", default)]
    kind: Option<String>,
    #[serde(default)]
    content: Option<RawContent>,
    #[serde(default, deserialize_with = "null_default")]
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
    #[serde(default, deserialize_with = "null_default")]
    pages: Vec<RawLayoutPage>,
}

#[derive(Deserialize)]
struct RawLayoutPage {
    #[serde(default, deserialize_with = "null_default")]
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
    #[serde(default, deserialize_with = "null_default")]
    page_idx: u32,
    #[serde(default, deserialize_with = "null_default")]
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

fn push_sep(dst: &mut String, piece: &str) {
    if piece.is_empty() {
        return;
    }
    if !dst.is_empty() && !dst.ends_with('\n') {
        dst.push('\n');
    }
    dst.push_str(piece);
}

fn parse_raw_content(content: RawContent) -> (Vec<InlineSpan>, String) {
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
    let (mut spans, mut text) = (Vec::with_capacity(arr.len()), String::new());
    for it in arr {
        match it.kind.as_deref().unwrap_or("text") {
            "text" => match it.content {
                Some(RawContent::Text(c)) => {
                    text.push_str(&c);
                    spans.push(InlineSpan::Text {
                        content: c,
                        styles: it.styles,
                    });
                }
                Some(nested) => {
                    let (cs, ct) = parse_raw_content(nested);
                    push_sep(&mut text, &ct);
                    spans.extend(cs);
                }
                None => {}
            },
            "equation_inline" => {
                let c = match it.content {
                    Some(RawContent::Text(s)) => s,
                    _ => String::new(),
                };
                text.push('$');
                text.push_str(&c);
                text.push('$');
                spans.push(InlineSpan::EquationInline { content: c });
            }
            "code_inline" => {
                let c = match it.content {
                    Some(RawContent::Text(s)) => s,
                    _ => String::new(),
                };
                text.push_str(&c);
                spans.push(InlineSpan::CodeInline { content: c });
            }
            "hyperlink" => {
                let (children, ct) = it.content.map(parse_raw_content).unwrap_or_default();
                text.push_str(&ct);
                spans.push(InlineSpan::Hyperlink {
                    url: it.url.unwrap_or_default(),
                    content: children,
                });
            }
            _ => {
                if let Some(nested) = it.content {
                    let (cs, ct) = parse_raw_content(nested);
                    push_sep(&mut text, &ct);
                    spans.extend(cs);
                }
            }
        }
    }
    (spans, text)
}

pub fn apply_source_transform_bbox(
    bbox: NormalizedRect,
    m: &[[f64; 3]; 3],
) -> Option<NormalizedRect> {
    let [[a, b, c], [d, e, f], [g, h, i]] = *m;
    let (mut l, mut t, mut r, mut bt) = (1.0_f64, 1.0_f64, 0.0_f64, 0.0_f64);
    for x in [f64::from(bbox.x0), f64::from(bbox.x1)] {
        for y in [f64::from(bbox.y0), f64::from(bbox.y1)] {
            let z = g * x + h * y + i;
            if z <= 1e-6 || !z.is_finite() {
                return None;
            }
            let (u, v) = ((a * x + b * y + c) / z, (d * x + e * y + f) / z);
            if !u.is_finite() || !v.is_finite() {
                return None;
            }
            l = l.min(u);
            t = t.min(v);
            r = r.max(u);
            bt = bt.max(v);
        }
    }
    let (l, t, r, bt) = (
        l.clamp(0.0, 1.0),
        t.clamp(0.0, 1.0),
        r.clamp(0.0, 1.0),
        bt.clamp(0.0, 1.0),
    );
    (l < r && t < bt)
        .then(|| NormalizedRect::clamped(l as f32, t as f32, r as f32, bt as f32).ok())
        .flatten()
}

pub fn parse_docvortex_middle_json(
    doc_id: &str,
    engine_id: &str,
    bytes: &[u8],
) -> Result<ParsedDocument, OcrError> {
    let root: RawMiddleDoc =
        sonic_rs::from_slice(bytes).map_err(|e| OcrError::Json(e.to_string()))?;
    let schema = root.schema.as_deref().unwrap_or("docvortex.middle");
    let ver = root.schema_version.as_deref().unwrap_or("2.0");
    let is_v21 = ver == "2.1";

    type PageMeta = (Option<f32>, Option<f32>, HashMap<u32, f32>);
    let mut tier = ParseTier::Standard;
    let mut mode = ParseMode::Auto;
    let mut layout_map: HashMap<u32, PageMeta> = HashMap::new();
    let mut transforms: HashMap<u32, [[f64; 3]; 3]> = HashMap::new();
    if let Some(ext) = root.extensions {
        if let Some(m) = ext.mineru {
            tier = m
                .effort
                .as_deref()
                .or(m.tier.as_deref())
                .and_then(ParseTier::from_mineru_wire)
                .unwrap_or(ParseTier::Standard);
            mode = match m.parse_mode.as_deref() {
                Some("txt") => ParseMode::Txt,
                Some("ocr") => ParseMode::Ocr,
                _ => ParseMode::Auto,
            };
        }
        for lp in ext.docvortex_layout.into_iter().flat_map(|l| l.pages) {
            let rots = lp
                .image_rotations
                .into_iter()
                .flatten()
                .filter_map(|(k, v)| Some((k.parse::<u32>().ok()?, v.as_f64()? as f32)))
                .collect();
            layout_map.insert(
                lp.page_idx,
                (
                    lp.width_pt.map(|x| x as f32),
                    lp.height_pt.map(|x| x as f32),
                    rots,
                ),
            );
        }
        for (k, val) in ext.mineru_source_transforms.into_iter().flatten() {
            let (Ok(pidx), Some(rows)) = (k.parse::<u32>(), val.as_array()) else {
                continue;
            };
            let mut mat = [[0.0_f64; 3]; 3];
            let ok = rows.len() == 3
                && rows.iter().enumerate().all(|(r, rv)| {
                    rv.as_array().is_some_and(|cs| {
                        cs.len() == 3
                            && cs.iter().enumerate().all(|(c, v)| {
                                v.as_f64().filter(|x| x.is_finite()).is_some_and(|x| {
                                    mat[r][c] = x;
                                    true
                                })
                            })
                    })
                });
            if ok {
                transforms.insert(pidx, mat);
            }
        }
    }

    let raw_pages = root
        .pages
        .ok_or_else(|| OcrError::Json("middle_json 缺少 pages 数组".into()))?;
    let mut pages = Vec::with_capacity(raw_pages.len());
    for rp in raw_pages {
        let pidx = rp.page_idx;
        let meta = layout_map.get(&pidx);
        let xf = transforms.get(&pidx);
        let mut blocks = Vec::with_capacity(rp.blocks.len());
        for (pos, rb) in rp.blocks.into_iter().enumerate() {
            let bt = parse_block_type(rb.kind.as_deref().unwrap_or("text"));
            let idx = rb.index.unwrap_or(pos as u64) as u32;
            let body_bb = is_v21
                .then(|| match &rb.content {
                    Some(RawContent::Array(items)) => items.iter().find_map(|s| {
                        matches!(
                            s.kind.as_deref().unwrap_or(""),
                            "table_body"
                                | "image_body"
                                | "chart_body"
                                | "code_body"
                                | "algorithm_body"
                        )
                        .then_some(s.bbox.as_ref())
                        .flatten()
                    }),
                    _ => None,
                })
                .flatten();
            let raw_bb = body_bb
                .or(rb.bbox.as_ref())
                .ok_or_else(|| OcrError::Bbox("block 缺少 bbox 字段".into()))?
                .to_rect()?;
            let bbox = xf
                .and_then(|m| apply_source_transform_bbox(raw_bb, m))
                .unwrap_or(raw_bb);
            let (mut image_path, mut html, mut latex, mut text, mut spans) =
                (rb.image_path, None, None, String::new(), Vec::new());

            if let Some(content) = rb.content {
                match bt {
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
                            RawContent::Array(subs) => {
                                for sub in subs {
                                    if matches!(
                                        sub.kind.as_deref().unwrap_or(""),
                                        "table_body"
                                            | "image_body"
                                            | "chart_body"
                                            | "code_body"
                                            | "algorithm_body"
                                    ) {
                                        if image_path.is_none() {
                                            image_path = sub.image_path;
                                        }
                                        if let Some(RawContent::Text(h)) = sub.content {
                                            if text.is_empty() {
                                                text = strip_html_tags(&h);
                                            }
                                            html = Some(h);
                                        }
                                    } else if let Some(sc) = sub.content {
                                        match sc {
                                            RawContent::Text(s) => push_sep(&mut text, &s),
                                            RawContent::Array(sp) => {
                                                let (ss, st) = parse_raw_spans(sp);
                                                spans.extend(ss);
                                                push_sep(&mut text, &st);
                                            }
                                            RawContent::Other => {}
                                        }
                                    }
                                }
                            }
                            RawContent::Text(s) => {
                                text = strip_html_tags(&s);
                                html = Some(s);
                            }
                            RawContent::Other => {}
                        }
                    }
                    _ => match content {
                        RawContent::Array(arr) => {
                            let (ps, joined) = parse_raw_spans(arr);
                            spans = ps;
                            text = joined;
                        }
                        RawContent::Text(s) => text = s,
                        RawContent::Other => {}
                    },
                }
            }
            blocks.push(DocumentBlock {
                id: format!("{doc_id}-p{pidx}-b{idx}"),
                page_idx: pidx,
                index: idx,
                block_type: bt,
                bbox,
                content_html: html,
                text,
                latex,
                image_path,
                level: rb.level.map(|l| l as u8),
                rotation_deg: meta.and_then(|e| e.2.get(&idx).copied()).unwrap_or(0.0),
                spans,
            });
        }
        pages.push(ParsedPage {
            page_idx: pidx,
            width_pt: meta.and_then(|e| e.0),
            height_pt: meta.and_then(|e| e.1),
            blocks,
        });
    }
    Ok(ParsedDocument {
        schema_version: format!("{schema} {ver}"),
        doc_id: doc_id.into(),
        tier,
        parse_mode: mode,
        engine_id: engine_id.into(),
        pages,
    })
}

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
            driver_id: "mineru_local".into(),
            base_url: base_url.into().trim_end_matches('/').into(),
            api_key,
            cloud_mode: false,
            poll_interval: Duration::from_millis(15),
            timeout: Duration::from_secs(300),
        }
    }

    pub fn cloud(api_key: impl Into<String>) -> Self {
        Self {
            driver_id: "mineru_cloud".into(),
            base_url: "https://mineru.net/api/v4".into(),
            api_key: Some(api_key.into()),
            cloud_mode: true,
            poll_interval: Duration::from_millis(500),
            timeout: Duration::from_secs(600),
        }
    }

    fn auth(&self, req: HttpRequest) -> HttpRequest {
        match self
            .api_key
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(k) => req.bearer_auth(k),
            None => req,
        }
    }

    fn auth_same_origin(&self, url: &str, req: HttpRequest) -> HttpRequest {
        if same_origin(&self.base_url, url) {
            self.auth(req)
        } else {
            req
        }
    }

    pub fn format_contiguous_page_range(page_indices: &[u32]) -> Option<String> {
        if page_indices.is_empty() {
            return None;
        }
        let mut sorted: Vec<u32> = page_indices.to_vec();
        sorted.sort_unstable();
        sorted.dedup();
        let mut ranges = Vec::new();
        let mut start = sorted[0];
        let mut prev = sorted[0];
        for &p in &sorted[1..] {
            if p == prev + 1 {
                prev = p;
            } else {
                if start == prev {
                    ranges.push(format!("{}", start + 1));
                } else {
                    ranges.push(format!("{}-{}", start + 1, prev + 1));
                }
                start = p;
                prev = p;
            }
        }
        if start == prev {
            ranges.push(format!("{}", start + 1));
        } else {
            ranges.push(format!("{}-{}", start + 1, prev + 1));
        }
        Some(ranges.join(","))
    }

    pub async fn cancel_task(&self, task_id: &str, http: &HttpClient) -> Result<(), OcrError> {
        let dl = tokio::time::Instant::now() + MINERU_CANCEL_TIMEOUT;
        send_and_read_ok_until(
            self.auth(http.request(
                Method::POST,
                &format!("{}/tasks/{task_id}/cancel", self.base_url),
            )?),
            MAX_HTTP_JSON_BYTES,
            &CancellationToken::new(),
            dl,
            &format!("cancel {task_id}"),
        )
        .await?;
        Ok(())
    }

    pub async fn parse_with_assets(
        &self,
        req: OcrRequest,
        http: &HttpClient,
        cancel: CancellationToken,
    ) -> Result<(ParsedDocument, ExtractedMinerUZip), OcrError> {
        let dl = tokio::time::Instant::now() + self.timeout;
        let (zip_url, label, same_orig_auth) = if self.cloud_mode {
            self.submit_and_poll_cloud(&req, http, &cancel, dl).await?
        } else {
            self.submit_and_poll_local(&req, http, &cancel, dl).await?
        };
        let get = http.request(Method::GET, &zip_url)?;
        let zip_req = if same_orig_auth {
            self.auth_same_origin(&zip_url, get)
        } else {
            get
        };
        let zip_bytes =
            send_and_read_ok_until(zip_req, MAX_HTTP_ZIP_BYTES, &cancel, dl, &label).await?;
        let extracted = extract_mineru_zip(&zip_bytes)?;
        let doc =
            parse_docvortex_middle_json(&req.doc_id, &self.driver_id, &extracted.middle_json)?;
        Ok((doc, extracted))
    }

    async fn submit_and_poll_local(
        &self,
        req: &OcrRequest,
        http: &HttpClient,
        cancel: &CancellationToken,
        dl: tokio::time::Instant,
    ) -> Result<(String, String, bool), OcrError> {
        validate_mineru_filename(&req.file_name)?;
        if req.file_bytes.is_empty() {
            return Err(OcrError::InvalidInput("输入文件内容为空".into()));
        }
        let is_pdf = req.mime_type.eq_ignore_ascii_case("application/pdf")
            || req.file_name.to_ascii_lowercase().ends_with(".pdf");
        let pr = if is_pdf {
            req.page_range.as_deref().unwrap_or("")
        } else {
            ""
        };
        let mut fe = json!({ "file_name": req.file_name, "bytes": req.file_bytes.len() });
        let mut body = json!({
            "tier": req.tier.mineru_tier(),
            "ocr_mode": match req.parse_mode { ParseMode::Auto => "auto", ParseMode::Txt => "txt", ParseMode::Ocr => "ocr" },
            "output_formats": ["default"], "files": []
        });
        if !pr.is_empty() {
            body["page_range"] = json!(pr);
            fe["page_range"] = json!(pr);
        }
        body["files"] = json!([fe]);

        let created = send_json_until(
            self.auth(
                http.request(Method::POST, &format!("{}/tasks", self.base_url))?
                    .json(&body),
            ),
            cancel,
            dl,
            &req.doc_id,
        )
        .await?;
        let task_id = created["task_id"]
            .as_str()
            .ok_or_else(|| OcrError::Json("POST /v1/tasks 缺少 task_id".into()))?
            .to_string();
        let f0 = created["files"]
            .as_array()
            .and_then(|a| a.first())
            .ok_or_else(|| OcrError::Json("POST /v1/tasks 缺少 files[0]".into()))?;
        let file_id = f0["file_id"]
            .as_str()
            .ok_or_else(|| OcrError::Json("files[0] 缺少 file_id".into()))?
            .to_string();
        let up_url = f0["upload"]["url"]
            .as_str()
            .map(str::to_string)
            .unwrap_or_else(|| format!("{}/tasks/{task_id}/uploads/{file_id}", self.base_url));
        let put = self.auth_same_origin(
            &up_url,
            http.request(Method::PUT, &up_url)?
                .try_header("Content-Type", "application/octet-stream")?
                .body(req.file_bytes.as_ref().clone()),
        );
        send_and_read_ok_until(put, MAX_HTTP_JSON_BYTES, cancel, dl, &task_id).await?;

        let poll_url = format!("{}/tasks/{task_id}", self.base_url);
        let result_url = poll_with_backoff_until_ready(
            self.poll_interval,
            Duration::from_millis(100),
            dl,
            &task_id,
            cancel,
            || async {
                let d = send_json_until(
                    self.auth(http.request(Method::GET, &poll_url)?),
                    cancel,
                    dl,
                    &task_id,
                )
                .await?;
                match d["status"].as_str().unwrap_or("") {
                    "completed" | "partial" => Ok(PollOutcome::Ready(
                        d["files"][0]["result_url"]
                            .as_str()
                            .map(|s| {
                                if s.starts_with("http://") || s.starts_with("https://") {
                                    s.into()
                                } else {
                                    format!(
                                        "{}{s}",
                                        self.base_url.strip_suffix("/v1").unwrap_or(&self.base_url)
                                    )
                                }
                            })
                            .unwrap_or_else(|| {
                                format!("{}/files/{file_id}/content", self.base_url)
                            }),
                    )),
                    "failed" => Err(OcrError::RemoteApi {
                        code: "failed".into(),
                        message: d["files"][0]["error"]["message"]
                            .as_str()
                            .unwrap_or("MinerU 本地解析失败")
                            .into(),
                    }),
                    "canceled" => Err(OcrError::Canceled),
                    _ => Ok(PollOutcome::Pending),
                }
            },
            || async {
                let _ = self.cancel_task(&task_id, http).await;
            },
        )
        .await?;
        Ok((result_url, task_id, true))
    }

    async fn submit_and_poll_cloud(
        &self,
        req: &OcrRequest,
        http: &HttpClient,
        cancel: &CancellationToken,
        dl: tokio::time::Instant,
    ) -> Result<(String, String, bool), OcrError> {
        let body = json!({
            "model_version": req.model_override.as_deref().unwrap_or("vlm"), "enable_formula": true, "enable_table": true,
            "files": [{ "name": req.file_name, "is_ocr": req.parse_mode == ParseMode::Ocr, "page_ranges": req.page_range }]
        });
        let val = send_json_until(
            self.auth(
                http.request(Method::POST, &format!("{}/file-urls/batch", self.base_url))?
                    .json(&body),
            ),
            cancel,
            dl,
            &req.doc_id,
        )
        .await?;
        let code = val
            .get("code")
            .map(|c| {
                c.as_str()
                    .map(str::to_string)
                    .unwrap_or_else(|| c.to_string())
            })
            .unwrap_or_default();
        if code != "0" {
            let detail = match code.as_str() {
                "A0211" => "JWT 令牌无效或已过期",
                "-60002" => "不支持的文件格式",
                "-60005" => "文件大小超过 200 MB 上限",
                "-60006" => "文档页数超过服务端上限",
                _ => val["msg"].as_str().unwrap_or("云端错误"),
            };
            return Err(OcrError::RemoteApi {
                code,
                message: detail.into(),
            });
        }
        let batch_id = val["data"]["batch_id"]
            .as_str()
            .ok_or_else(|| OcrError::Json("缺少 data.batch_id".into()))?
            .to_string();
        let presigned = val["data"]["file_urls"][0]
            .as_str()
            .ok_or_else(|| OcrError::Json("缺少 data.file_urls[0]".into()))?
            .to_string();
        send_and_read_ok_until(
            http.request(Method::PUT, &presigned)?
                .body(req.file_bytes.as_ref().clone()),
            MAX_HTTP_JSON_BYTES,
            cancel,
            dl,
            &batch_id,
        )
        .await?;

        let poll_url = format!("{}/extract-results/batch/{batch_id}", self.base_url);
        let zip_url = poll_until_ready(
            self.poll_interval,
            dl,
            &batch_id,
            cancel,
            || async {
                let pv = send_json_until(
                    self.auth(http.request(Method::GET, &poll_url)?),
                    cancel,
                    dl,
                    &batch_id,
                )
                .await?;
                let e = pv["data"]["extract_result"]
                    .as_array()
                    .and_then(|a| a.first())
                    .ok_or_else(|| OcrError::Json("缺少 extract_result[0]".into()))?;
                match e["state"].as_str().unwrap_or("") {
                    "done" => Ok(PollOutcome::Ready(
                        e["full_zip_url"]
                            .as_str()
                            .ok_or_else(|| OcrError::Json("done 状态缺少 full_zip_url".into()))?
                            .into(),
                    )),
                    "failed" => Err(OcrError::RemoteApi {
                        code: "failed".into(),
                        message: e["err_msg"]
                            .as_str()
                            .unwrap_or("MinerU Cloud 解析失败")
                            .into(),
                    }),
                    _ => Ok(PollOutcome::Pending),
                }
            },
            || async {},
        )
        .await?;
        Ok((zip_url, batch_id, false))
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
        Ok(self.parse_with_assets(req, http, cancel).await?.0)
    }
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
        std::fs::read(
            std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("tests/fixtures")
                .join(name),
        )
        .unwrap()
    }

    fn build_zip_with_middle(middle: &[u8], extra: Option<(&str, &[u8])>) -> Vec<u8> {
        let mut buf = Vec::new();
        {
            let mut zw = ZipWriter::new(Cursor::new(&mut buf));
            let opts = SimpleFileOptions::default();
            zw.start_file("middle_json.json", opts).unwrap();
            zw.write_all(middle).unwrap();
            if let Some((name, data)) = extra {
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
          "schema": "docvortex.middle", "schema_version": "2.0",
          "extensions": { "mineru": { "tier": "flash", "parse_mode": "txt" } },
          "pages": [{ "page_idx": 0, "blocks": [{
            "type": "list", "index": 0, "bbox": [0.1, 0.2, 0.8, 0.4],
            "content": [
              { "type": "text", "index": 0, "bbox": [0.1, 0.2, 0.7, 0.28], "content": [{ "type": "text", "content": "预览档（flash）：调用 DocVortex 快速提取原生文本层与表格框架。" }] },
              { "type": "text", "index": 1, "bbox": [0.1, 0.3, 0.7, 0.38], "content": [{ "type": "text", "content": "基础档（basic）：通过 ONNX Runtime 依次执行版面检测、OCR 与公式识别。" }] }
            ]
          }]}]
        }"#;
        let doc = parse_docvortex_middle_json("d-list", "mineru_local", middle.as_bytes()).unwrap();
        let list = &doc.pages[0].blocks[0];
        assert_eq!(list.block_type, BlockType::List);
        assert!(
            list.text.contains("DocVortex")
                && list.text.contains("ONNX Runtime")
                && list.text.contains('\n')
        );
    }

    #[test]
    fn mineru_real_fixtures_cover_flash_empty_equation_and_tbody_variants() {
        let flash =
            parse_docvortex_middle_json("d1", "mineru_local", &fixture("mineru_flash_middle.json"))
                .unwrap();
        assert_eq!(flash.tier, ParseTier::Flash);
        let eq = flash.pages[0]
            .blocks
            .iter()
            .find(|b| b.block_type == BlockType::Equation)
            .unwrap();
        assert!(
            eq.latex.is_none() && eq.image_path.as_deref() == Some("images/page_0_equation_5.webp")
        );
        assert!(flash.pages[0]
            .blocks
            .iter()
            .find(|b| b.block_type == BlockType::Table)
            .unwrap()
            .content_html
            .as_deref()
            .unwrap()
            .contains("<tbody>"));

        let auto = parse_docvortex_middle_json(
            "d1",
            "mineru_local",
            &fixture("mineru_basic_auto_middle.json"),
        )
        .unwrap();
        assert_eq!(
            (
                auto.tier,
                auto.parse_mode,
                auto.pages[0].width_pt,
                auto.pages[0].height_pt
            ),
            (ParseTier::Basic, ParseMode::Txt, Some(612.0), Some(792.0))
        );
        assert!(auto.pages[0]
            .blocks
            .iter()
            .find(|b| b.block_type == BlockType::Equation)
            .unwrap()
            .latex
            .as_deref()
            .unwrap()
            .contains("\\Theta"));
        assert!(auto.pages[0]
            .blocks
            .iter()
            .any(|b| b.block_type == BlockType::Footer));

        let ocr = parse_docvortex_middle_json(
            "d1",
            "mineru_local",
            &fixture("mineru_basic_ocr_middle.json"),
        )
        .unwrap();
        let html = ocr.pages[0]
            .blocks
            .iter()
            .find(|b| b.block_type == BlockType::Table)
            .unwrap()
            .content_html
            .as_deref()
            .unwrap();
        assert!(
            ocr.parse_mode == ParseMode::Ocr
                && html.contains("<table>")
                && !html.contains("<tbody>")
        );
    }

    #[test]
    fn mineru_parser_extracts_image_rotations_and_v21_visual_body_bbox() {
        let raw = br#"{"schema":"docvortex.middle","schema_version":"2.0","extensions":{"mineru":{"tier":"standard","parse_mode":"auto"},"docvortex_layout":{"version":1,"pages":[{"page_idx":0,"width_pt":612,"height_pt":792,"image_rotations":{"3":90}}]}},"pages":[{"page_idx":0,"blocks":[{"type":"image","index":3,"bbox":[0.1,0.2,0.8,0.7],"content":[{"type":"image_body","index":3,"bbox":[0.1,0.2,0.8,0.7],"image_path":"images/p0_3.webp"}]}]}]}"#;
        let doc = parse_docvortex_middle_json("r1", "mineru_local", raw).unwrap();
        assert_eq!(doc.pages[0].blocks[0].rotation_deg, 90.0);
        assert_eq!(
            doc.pages[0].blocks[0].image_path.as_deref(),
            Some("images/p0_3.webp")
        );

        let raw21 = br#"{"schema":"docvortex.middle","schema_version":"2.1","pages":[{"page_idx":0,"blocks":[{"type":"image","index":1,"bbox":[0.10,0.20,0.90,0.80],"content":[{"type":"image_caption","content":[{"type":"text","content":"Figure 1"}]},{"type":"image_body","index":1,"bbox":[0.10,0.20,0.90,0.70],"image_path":"images/p0_1.webp"}]}]}]}"#;
        let doc21 = parse_docvortex_middle_json("r21", "mineru_local", raw21).unwrap();
        assert_eq!(doc21.schema_version, "docvortex.middle 2.1");
        assert!((doc21.pages[0].blocks[0].bbox.y1 - 0.70).abs() < 1e-6);
    }

    #[test]
    fn apply_source_transform_and_effort_metadata_work() {
        let bbox = NormalizedRect::clamped(0.1, 0.2, 0.3, 0.5).unwrap();
        let rot90 = [[0.0, 1.0, 0.0], [-1.0, 0.0, 1.0], [0.0, 0.0, 1.0]];
        let out = apply_source_transform_bbox(bbox, &rot90).unwrap();
        assert!(
            (out.x0 - 0.2).abs() < 1e-5
                && (out.y0 - 0.7).abs() < 1e-5
                && (out.x1 - 0.5).abs() < 1e-5
                && (out.y1 - 0.9).abs() < 1e-5
        );
        assert!(apply_source_transform_bbox(
            bbox,
            &[[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 0.0]]
        )
        .is_none());

        let raw = br#"{"schema":"docvortex.middle","schema_version":"2.0","extensions":{"mineru":{"effort":"xhigh","parse_mode":"ocr"},"mineru_source_transforms":{"0":[[0.0,1.0,0.0],[-1.0,0.0,1.0],[0.0,0.0,1.0]]}},"pages":[{"page_idx":0,"blocks":[{"type":"text","index":0,"bbox":[0.1,0.2,0.3,0.5],"content":"rectified"}]},{"page_idx":1,"blocks":[{"type":"text","index":0,"bbox":[0.1,0.2,0.3,0.5],"content":"untouched"}]}]}"#;
        let doc = parse_docvortex_middle_json("st1", "mineru_local", raw).unwrap();
        assert_eq!(
            (doc.tier, doc.parse_mode),
            (ParseTier::Advanced, ParseMode::Ocr)
        );
        assert!(
            (doc.pages[0].blocks[0].bbox.y0 - 0.7).abs() < 1e-5
                && (doc.pages[1].blocks[0].bbox.y0 - 0.2).abs() < 1e-5
        );
    }

    #[test]
    fn zip_extraction_security_guards() {
        assert!(matches!(
            extract_mineru_zip(&build_zip_with_middle(
                br#"{}"#,
                Some(("../escape.txt", b"evil"))
            )),
            Err(OcrError::Zip(_))
        ));
        assert!(extract_mineru_zip(&build_zip_with_middle(
            &fixture("mineru_flash_middle.json"),
            Some(("images/page_0_equation_5.webp", b"webp"))
        ))
        .unwrap()
        .images
        .contains_key("images/page_0_equation_5.webp"));

        let mut sym_buf = Vec::new();
        {
            let mut zw = ZipWriter::new(Cursor::new(&mut sym_buf));
            let opts = SimpleFileOptions::default();
            zw.start_file("middle_json.json", opts).unwrap();
            zw.write_all(br#"{}"#).unwrap();
            zw.add_symlink("images/symlink_leak.png", "/etc/passwd", opts)
                .unwrap();
            zw.finish().unwrap();
        }
        assert!(matches!(
            extract_mineru_zip(&sym_buf),
            Err(OcrError::Zip(_))
        ));

        let mut mixed_buf = Vec::new();
        {
            let mut zw = ZipWriter::new(Cursor::new(&mut mixed_buf));
            let opts = SimpleFileOptions::default();
            for (n, b) in [
                ("middle_json.json", br#"{"real":true}"#.as_slice()),
                ("evil/nested/middle_json.json", br#"{"real":false}"#),
                ("not_images/secret.bin", b"secret"),
                ("images/ok.webp", b"img"),
            ] {
                zw.start_file(n, opts).unwrap();
                zw.write_all(b).unwrap();
            }
            zw.finish().unwrap();
        }
        let ex = extract_mineru_zip(&mixed_buf).unwrap();
        assert_eq!(ex.middle_json, br#"{"real":true}"#);
        assert_eq!(ex.images.len(), 1);

        let mut dbl = Cursor::new(Vec::new());
        {
            let mut zw = ZipWriter::new(&mut dbl);
            zw.start_file("././middle_json.json", SimpleFileOptions::default())
                .unwrap();
            zw.write_all(br#"{"pages":[]}"#).unwrap();
            zw.finish().unwrap();
        }
        assert!(matches!(
            extract_mineru_zip(&dbl.into_inner()),
            Err(OcrError::Zip(_))
        ));
        assert!(validate_mineru_filename(&format!("{}.pdf", "a".repeat(1025))).is_err());
        assert!(
            validate_mineru_filename("../bad.pdf").is_err()
                && validate_mineru_filename("paper.pdf").is_ok()
        );
    }

    #[test]
    fn parse_docvortex_middle_json_tolerates_explicit_nulls_and_scalar_content() {
        let payload = br#"{"schema":"docvortex.middle","schema_version":"2.0","extensions":{"docvortex_layout":{"pages":null}},"pages":[{"page_idx":null,"blocks":null},{"page_idx":1,"blocks":[{"type":"text","bbox":[0.1,0.1,0.9,0.2],"content":[{"type":"text","content":"Hello","styles":null}]},{"type":"text","bbox":[0.1,0.2,0.9,0.3],"content":true},{"type":"text","bbox":[0.1,0.3,0.9,0.4],"content":-42},{"type":"text","bbox":[0.1,0.4,0.9,0.5],"content":123},{"type":"text","bbox":[0.1,0.5,0.9,0.6],"content":3.14}]}]}"#;
        let doc = parse_docvortex_middle_json("null-doc", "mineru_local", payload).unwrap();
        assert_eq!(doc.pages.len(), 2);
        assert_eq!(doc.pages[1].blocks[0].text, "Hello");
        assert!(doc.pages[1].blocks[1..5].iter().all(|b| b.text.is_empty()));
    }

    #[tokio::test]
    async fn mineru_local_driver_completes_four_step_json_tasks_round_trip() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let zip_payload = build_zip_with_middle(&fixture("mineru_basic_auto_middle.json"), None);
        let z = zip_payload.clone();
        let server = tokio::spawn(async move {
            for step in 0..4 {
                let (mut sock, _) = listener.accept().await.unwrap();
                let mut req_buf = vec![0u8; 8192];
                let n = sock.read(&mut req_buf).await.unwrap();
                let req_str = String::from_utf8_lossy(&req_buf[..n]);
                let first = req_str.lines().next().unwrap_or("");
                match step {
                    0 => {
                        assert!(
                            first.starts_with("POST /v1/tasks HTTP/")
                                && req_str
                                    .to_ascii_lowercase()
                                    .contains("authorization: bearer test-key")
                        );
                        let body = format!(
                            r#"{{"task_id":"t1","status":"waiting-file","files":[{{"file_id":"f1","file_name":"sample.pdf","status":"waiting-file","upload":{{"url":"http://{addr}/v1/tasks/t1/uploads/f1"}}}}]}}"#
                        );
                        sock.write_all(format!("HTTP/1.1 202 Accepted\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).as_bytes()).await.unwrap();
                    }
                    1 => {
                        assert!(first.starts_with("PUT /v1/tasks/t1/uploads/f1 HTTP/"));
                        let body = r#"{"task_id":"t1","file_id":"f1","status":"pending"}"#;
                        sock.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).as_bytes()).await.unwrap();
                    }
                    2 => {
                        assert!(first.starts_with("GET /v1/tasks/t1 HTTP/"));
                        let body = r#"{"task_id":"t1","status":"completed","files":[{"file_id":"f1","status":"completed","result_url":"/v1/files/f1/content"}]}"#;
                        sock.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).as_bytes()).await.unwrap();
                    }
                    3 => {
                        assert!(first.starts_with("GET /v1/files/f1/content HTTP/"));
                        sock.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: application/zip\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", z.len()).as_bytes()).await.unwrap();
                        sock.write_all(&z).await.unwrap();
                    }
                    _ => unreachable!(),
                }
            }
        });
        let http = HttpClient::new(Arc::new(AtomicBool::new(true))).unwrap();
        let doc = MinerUV1Driver::local(format!("http://{addr}/v1"), Some("test-key".into()))
            .parse(
                OcrRequest::pdf("doc-rt", "sample.pdf", b"%PDF-1.4 sample".to_vec()),
                &http,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(
            (doc.doc_id.as_str(), doc.tier, doc.pages[0].blocks.len()),
            ("doc-rt", ParseTier::Basic, 11)
        );
        server.await.unwrap();
    }

    #[test]
    fn format_contiguous_page_range_batches_runs_into_1_based_mineru_ranges() {
        assert_eq!(MinerUV1Driver::format_contiguous_page_range(&[]), None);
        assert_eq!(
            MinerUV1Driver::format_contiguous_page_range(&[0]),
            Some("1".into())
        );
        assert_eq!(
            MinerUV1Driver::format_contiguous_page_range(&[2, 0, 1, 2, 5, 6, 9]),
            Some("1-3,6-7,10".into())
        );
    }
}

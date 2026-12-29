//! Unified cloud OCR driver (`StructuredDocApiDriver`) and normalizers for
//! PaddleOCR-VL, TextIn xParse, LlamaParse v2, Mistral OCR 4.1, Reducto, and Azure v4.

use std::collections::{BTreeMap, HashMap};
use std::time::Duration;

use async_trait::async_trait;
use base64::Engine;
use reqwest::Method;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;

use crate::core::http::HttpClient;
use crate::core::types::{
    BlockType, DocumentBlock, NormalizedRect, ParseMode, ParseTier, ParsedDocument, ParsedPage,
};
use crate::providers::ocr::{
    make_block, parse_block_type, poll_until_ready, read_bounded_body, same_origin,
    send_and_read_ok_until, send_cancellable_until, send_json_until, DocumentParser, OcrError,
    OcrRequest, PollOutcome, MAX_HTTP_JSON_BYTES,
};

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
        .into();
        Self {
            driver_id,
            kind,
            base_url: base_url.into().trim_end_matches('/').into(),
            api_key,
            app_id,
            poll_interval: Duration::from_millis(400),
            timeout: Duration::from_secs(300),
        }
    }
}

pub fn validate_textin_dpi(dpi: u32) -> Result<u32, OcrError> {
    matches!(dpi, 72 | 144 | 216).then_some(dpi).ok_or_else(|| {
        OcrError::InvalidInput(format!("TextIn DPI 仅支持 72 / 144 / 216，收到 {dpi}"))
    })
}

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

pub fn validate_mistral_ocr_model(model: &str) -> Result<String, OcrError> {
    let t = model.trim();
    if t.is_empty() {
        return Err(OcrError::InvalidInput(
            "Mistral OCR 模型名称不能为空".into(),
        ));
    }
    if t.eq_ignore_ascii_case("mistral-ocr-4") {
        return Err(OcrError::InvalidInput(
            "美国区不支持 mistral-ocr-4 别名，请使用 mistral-ocr-4-1 或 mistral-ocr-latest".into(),
        ));
    }
    Ok(t.into())
}

fn aabb_from_flat_points(pts: &[f64], w: f64, h: f64) -> Result<NormalizedRect, OcrError> {
    if pts.len() < 4 || !pts.len().is_multiple_of(2) || w <= 0.0 || h <= 0.0 {
        return Err(OcrError::Bbox("无效多边形或页面尺寸".into()));
    }
    let (mut x0, mut y0, mut x1, mut y1) = (
        f64::INFINITY,
        f64::INFINITY,
        f64::NEG_INFINITY,
        f64::NEG_INFINITY,
    );
    for p in pts.as_chunks::<2>().0 {
        x0 = x0.min(p[0]);
        x1 = x1.max(p[0]);
        y0 = y0.min(p[1]);
        y1 = y1.max(p[1]);
    }
    NormalizedRect::clamped(
        (x0 / w) as f32,
        (y0 / h) as f32,
        (x1 / w) as f32,
        (y1 / h) as f32,
    )
    .map_err(|e| OcrError::Bbox(e.to_string()))
}

pub fn normalize_llamaparse_bbox(
    x: f64,
    y: f64,
    w: f64,
    h: f64,
    r_deg: f64,
    pw: f64,
    ph: f64,
) -> Result<NormalizedRect, OcrError> {
    if pw <= 0.0 || ph <= 0.0 {
        return Err(OcrError::Bbox("LlamaParse 页面尺寸无效".into()));
    }
    let ((cx, cy), (sr, cr)) = ((x + w * 0.5, y + h * 0.5), r_deg.to_radians().sin_cos());
    let mut flat = [0.0_f64; 8];
    for (i, (px, py)) in [(x, y), (x + w, y), (x + w, y + h), (x, y + h)]
        .into_iter()
        .enumerate()
    {
        let (dx, dy) = (px - cx, py - cy);
        flat[i * 2] = cx + dx * cr - dy * sr;
        flat[i * 2 + 1] = cy + dx * sr + dy * cr;
    }
    aabb_from_flat_points(&flat, pw, ph)
}

fn parse_json(bytes: &[u8]) -> Result<Value, OcrError> {
    serde_json::from_slice(bytes).map_err(|e| OcrError::Json(e.to_string()))
}

fn flat_f64s(val: Option<&Value>) -> Vec<f64> {
    val.and_then(Value::as_array)
        .map(|a| a.iter().filter_map(Value::as_f64).collect())
        .unwrap_or_default()
}

fn group_pages(
    grouped: BTreeMap<u32, Vec<DocumentBlock>>,
    dims: &HashMap<u32, (f64, f64)>,
    one_based: bool,
) -> Vec<ParsedPage> {
    grouped
        .into_iter()
        .map(|(page_idx, blocks)| {
            let (width_pt, height_pt) = dims
                .get(&(page_idx + u32::from(one_based)))
                .map_or((None, None), |&(w, h)| (Some(w as f32), Some(h as f32)));
            ParsedPage {
                page_idx,
                width_pt,
                height_pt,
                blocks,
            }
        })
        .collect()
}

fn doc(
    schema: &str,
    doc_id: &str,
    mode: ParseMode,
    engine: &str,
    pages: Vec<ParsedPage>,
) -> ParsedDocument {
    ParsedDocument {
        schema_version: schema.into(),
        doc_id: doc_id.into(),
        tier: ParseTier::Standard,
        parse_mode: mode,
        engine_id: engine.into(),
        pages,
    }
}

pub fn normalize_paddleocr_vl(doc_id: &str, json_bytes: &[u8]) -> Result<ParsedDocument, OcrError> {
    let root = parse_json(json_bytes)?;
    let results = root["result"]["layoutParsingResults"]
        .as_array()
        .ok_or_else(|| OcrError::Json("PaddleOCR-VL 缺少 result.layoutParsingResults".into()))?;
    let mut pages = Vec::with_capacity(results.len());
    for (idx, item) in results.iter().enumerate() {
        let pr = item
            .get("prunedResult")
            .ok_or_else(|| OcrError::Json("缺少 prunedResult".into()))?;
        let (w, h) = (
            pr["width"].as_f64().unwrap_or(1.0),
            pr["height"].as_f64().unwrap_or(1.0),
        );
        let mut blocks = Vec::new();
        for (bi, b) in pr["parsing_res_list"]
            .as_array()
            .into_iter()
            .flatten()
            .enumerate()
        {
            let bbox = aabb_from_flat_points(&flat_f64s(b.get("block_bbox")), w, h)?;
            blocks.push(make_block(
                doc_id,
                idx as u32,
                bi as u32,
                parse_block_type(b["block_label"].as_str().unwrap_or("text")),
                bbox,
                b["block_content"].as_str().unwrap_or("").into(),
                true,
            ));
        }
        pages.push(ParsedPage {
            page_idx: idx as u32,
            width_pt: Some(w as f32),
            height_pt: Some(h as f32),
            blocks,
        });
    }
    Ok(doc(
        "paddleocr_vl 1.8",
        doc_id,
        ParseMode::Ocr,
        "paddleocr_vl",
        pages,
    ))
}

pub fn normalize_textin_xparse(
    doc_id: &str,
    json_bytes: &[u8],
) -> Result<ParsedDocument, OcrError> {
    let root = parse_json(json_bytes)?;
    let res = root
        .get("result")
        .ok_or_else(|| OcrError::Json("TextIn 缺少 result".into()))?;
    let dims: HashMap<u32, (f64, f64)> = res["pages"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|p| {
            (
                p["page_id"].as_u64().unwrap_or(1) as u32,
                (
                    p["width"].as_f64().unwrap_or(1.0),
                    p["height"].as_f64().unwrap_or(1.0),
                ),
            )
        })
        .collect();
    let mut grouped: BTreeMap<u32, Vec<DocumentBlock>> = BTreeMap::new();
    for (idx, d) in res["detail"].as_array().into_iter().flatten().enumerate() {
        let pid = d["page_id"].as_u64().unwrap_or(1) as u32;
        let page_idx = pid.saturating_sub(1);
        let raw_pos = d.get("position").or_else(|| d.get("coordinates"));
        let pos = flat_f64s(raw_pos);
        let is_norm = raw_pos
            .and_then(Value::as_array)
            .is_some_and(|a| a.iter().any(Value::is_f64))
            && !pos.is_empty()
            && pos
                .iter()
                .all(|&v| v.is_finite() && (-0.5..=1.5).contains(&v));
        let (w, h) = if is_norm {
            (1.0, 1.0)
        } else {
            dims.get(&pid).copied().unwrap_or((1.0, 1.0))
        };
        let outline = d["outline_level"].as_i64().unwrap_or(-1);
        let bt = match outline {
            1 => BlockType::DocTitle,
            n if n > 1 => BlockType::ParagraphTitle,
            _ => BlockType::Text,
        };
        let bi = d["paragraph_id"].as_u64().unwrap_or(idx as u64) as u32;
        let mut blk = make_block(
            doc_id,
            page_idx,
            bi,
            bt,
            aabb_from_flat_points(&pos, w, h)?,
            d["text"].as_str().unwrap_or("").into(),
            false,
        );
        blk.level = (outline > 0).then_some(outline as u8);
        grouped.entry(page_idx).or_default().push(blk);
    }
    Ok(doc(
        "textin_xparse v1",
        doc_id,
        ParseMode::Auto,
        "textin",
        group_pages(grouped, &dims, true),
    ))
}

pub fn normalize_llamaparse_v2(
    doc_id: &str,
    json_bytes: &[u8],
) -> Result<ParsedDocument, OcrError> {
    let root = parse_json(json_bytes)?;
    if let Some(s @ ("FAILED" | "ERROR" | "CANCELLED")) = root["job"]["status"].as_str() {
        return Err(OcrError::RemoteApi {
            code: s.into(),
            message: "LlamaParse v2 任务失败".into(),
        });
    }
    let raw_pages = root["items"]["pages"]
        .as_array()
        .ok_or_else(|| OcrError::Json("LlamaParse v2 缺少 items.pages".into()))?;
    let mut pages = Vec::with_capacity(raw_pages.len());
    for (pi, p) in raw_pages.iter().enumerate() {
        let page_idx = p["page_number"]
            .as_u64()
            .map_or(pi as u32, |n| n.saturating_sub(1) as u32);
        let (pw, ph) = (
            p["page_width"].as_f64().unwrap_or(612.0),
            p["page_height"].as_f64().unwrap_or(792.0),
        );
        let mut blocks = Vec::new();
        for (bi, it) in p["items"].as_array().into_iter().flatten().enumerate() {
            let b = it
                .get("bBox")
                .ok_or_else(|| OcrError::Bbox("LlamaParse item 缺少 bBox".into()))?;
            let r = b["r"].as_f64().unwrap_or(0.0);
            let bbox = normalize_llamaparse_bbox(
                b["x"].as_f64().unwrap_or(0.0),
                b["y"].as_f64().unwrap_or(0.0),
                b["w"].as_f64().unwrap_or(0.0),
                b["h"].as_f64().unwrap_or(0.0),
                r,
                pw,
                ph,
            )?;
            let txt = it
                .get("value")
                .or_else(|| it.get("md"))
                .and_then(Value::as_str)
                .unwrap_or("");
            let mut blk = make_block(
                doc_id,
                page_idx,
                bi as u32,
                parse_block_type(it["type"].as_str().unwrap_or("text")),
                bbox,
                txt.into(),
                false,
            );
            blk.level = it["lvl"].as_u64().map(|l| l as u8);
            blk.rotation_deg = r as f32;
            blocks.push(blk);
        }
        pages.push(ParsedPage {
            page_idx,
            width_pt: Some(pw as f32),
            height_pt: Some(ph as f32),
            blocks,
        });
    }
    Ok(doc(
        "llamaparse v2",
        doc_id,
        ParseMode::Auto,
        "llamaparse",
        pages,
    ))
}

pub fn normalize_mistral_ocr_4_1(
    doc_id: &str,
    json_bytes: &[u8],
) -> Result<ParsedDocument, OcrError> {
    let root = parse_json(json_bytes)?;
    let raw_pages = root["pages"]
        .as_array()
        .ok_or_else(|| OcrError::Json("Mistral OCR 缺少 pages".into()))?;
    let mut pages = Vec::with_capacity(raw_pages.len());
    for (pi, p) in raw_pages.iter().enumerate() {
        let page_idx = p["index"].as_u64().unwrap_or(pi as u64) as u32;
        let (w, h) = (
            p["dimensions"]["width"].as_f64().unwrap_or(1.0),
            p["dimensions"]["height"].as_f64().unwrap_or(1.0),
        );
        let mut blocks = Vec::new();
        for (bi, b) in p["blocks"].as_array().into_iter().flatten().enumerate() {
            let bbox = NormalizedRect::clamped(
                (b["top_left_x"].as_f64().unwrap_or(0.0) / w) as f32,
                (b["top_left_y"].as_f64().unwrap_or(0.0) / h) as f32,
                (b["bottom_right_x"].as_f64().unwrap_or(0.0) / w) as f32,
                (b["bottom_right_y"].as_f64().unwrap_or(0.0) / h) as f32,
            )
            .map_err(|e| OcrError::Bbox(e.to_string()))?;
            blocks.push(make_block(
                doc_id,
                page_idx,
                bi as u32,
                parse_block_type(b["type"].as_str().unwrap_or("text")),
                bbox,
                b["content"].as_str().unwrap_or("").into(),
                true,
            ));
        }
        pages.push(ParsedPage {
            page_idx,
            width_pt: Some(w as f32),
            height_pt: Some(h as f32),
            blocks,
        });
    }
    Ok(doc(
        "mistral-ocr-4-1",
        doc_id,
        ParseMode::Ocr,
        "mistral",
        pages,
    ))
}

pub fn normalize_reducto_parse(
    doc_id: &str,
    json_bytes: &[u8],
) -> Result<ParsedDocument, OcrError> {
    let root = parse_json(json_bytes)?;
    let chunks = root
        .get("result")
        .and_then(|r| r.get("chunks"))
        .or_else(|| root.get("chunks"))
        .and_then(Value::as_array)
        .ok_or_else(|| OcrError::Json("Reducto 响应缺少 chunks".into()))?;
    let mut grouped: BTreeMap<u32, Vec<DocumentBlock>> = BTreeMap::new();
    for b in chunks
        .iter()
        .flat_map(|c| c["blocks"].as_array().into_iter().flatten())
    {
        let bb = b
            .get("bbox")
            .ok_or_else(|| OcrError::Bbox("Reducto block 缺少 bbox".into()))?;
        let (l, t, w, h) = (
            bb["left"].as_f64().unwrap_or(0.0),
            bb["top"].as_f64().unwrap_or(0.0),
            bb["width"].as_f64().unwrap_or(0.0),
            bb["height"].as_f64().unwrap_or(0.0),
        );
        let page_idx = (bb["page"].as_u64().unwrap_or(1) as u32).saturating_sub(1);
        let bbox = NormalizedRect::clamped(l as f32, t as f32, (l + w) as f32, (t + h) as f32)
            .map_err(|e| OcrError::Bbox(e.to_string()))?;
        let list = grouped.entry(page_idx).or_default();
        let bi = list.len() as u32;
        list.push(make_block(
            doc_id,
            page_idx,
            bi,
            parse_block_type(b["type"].as_str().unwrap_or("Text")),
            bbox,
            b["content"].as_str().unwrap_or("").into(),
            true,
        ));
    }
    Ok(doc(
        "reducto parse",
        doc_id,
        ParseMode::Auto,
        "reducto",
        group_pages(grouped, &HashMap::new(), false),
    ))
}

pub fn normalize_azure_v4(doc_id: &str, json_bytes: &[u8]) -> Result<ParsedDocument, OcrError> {
    let root = parse_json(json_bytes)?;
    let ar = root
        .get("analyzeResult")
        .ok_or_else(|| OcrError::Json("Azure v4 缺少 analyzeResult".into()))?;
    let dims: HashMap<u32, (f64, f64)> = ar["pages"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|p| {
            (
                p["pageNumber"].as_u64().unwrap_or(1) as u32,
                (
                    p["width"].as_f64().unwrap_or(1.0),
                    p["height"].as_f64().unwrap_or(1.0),
                ),
            )
        })
        .collect();
    let mut tbl_spans: Vec<(u64, u64)> = Vec::new();
    let mut grouped: BTreeMap<u32, Vec<DocumentBlock>> = BTreeMap::new();

    for tbl in ar["tables"].as_array().into_iter().flatten() {
        let Some(br) = tbl["boundingRegions"].as_array().and_then(|a| a.first()) else {
            continue;
        };
        let pnum = br["pageNumber"].as_u64().unwrap_or(1) as u32;
        let (w, h) = dims.get(&pnum).copied().unwrap_or((1.0, 1.0));
        let bbox = aabb_from_flat_points(&flat_f64s(br.get("polygon")), w, h)?;
        let cells: String = tbl["cells"]
            .as_array()
            .map(|cs| {
                cs.iter()
                    .filter_map(|c| c["content"].as_str())
                    .collect::<Vec<_>>()
                    .join(" ")
            })
            .unwrap_or_default();
        let page_idx = pnum.saturating_sub(1);
        let list = grouped.entry(page_idx).or_default();
        let bi = list.len() as u32;
        list.push(make_block(
            doc_id,
            page_idx,
            bi,
            BlockType::Table,
            bbox,
            cells,
            false,
        ));
        for s in tbl["spans"].as_array().into_iter().flatten() {
            let (off, len) = (
                s["offset"].as_u64().unwrap_or(0),
                s["length"].as_u64().unwrap_or(0),
            );
            if let Some(end) = (len > 0).then(|| off.checked_add(len)).flatten() {
                tbl_spans.push((off, end));
            }
        }
    }

    for para in ar["paragraphs"].as_array().into_iter().flatten() {
        let dup = para["spans"].as_array().is_some_and(|spans| {
            spans.iter().any(|s| {
                let Some(off) = s["offset"].as_u64() else {
                    return false;
                };
                let len = s["length"].as_u64().unwrap_or(0);
                let end = off.saturating_add(len);
                tbl_spans.iter().any(|&(st, en)| {
                    if len == 0 {
                        off >= st && off < en
                    } else {
                        off < en && st < end
                    }
                })
            })
        });
        if dup {
            continue;
        }
        let Some(br) = para["boundingRegions"].as_array().and_then(|a| a.first()) else {
            continue;
        };
        let pnum = br["pageNumber"].as_u64().unwrap_or(1) as u32;
        let (w, h) = dims.get(&pnum).copied().unwrap_or((1.0, 1.0));
        let Ok(bbox) = aabb_from_flat_points(&flat_f64s(br.get("polygon")), w, h) else {
            continue;
        };
        let page_idx = pnum.saturating_sub(1);
        let list = grouped.entry(page_idx).or_default();
        let bi = list.len() as u32;
        list.push(make_block(
            doc_id,
            page_idx,
            bi,
            parse_block_type(para["role"].as_str().unwrap_or("text")),
            bbox,
            para["content"].as_str().unwrap_or("").into(),
            false,
        ));
    }

    let mut pages = group_pages(grouped, &dims, true);
    for p in &mut pages {
        p.blocks.sort_by(|a, b| {
            a.bbox
                .y0
                .total_cmp(&b.bbox.y0)
                .then_with(|| a.bbox.x0.total_cmp(&b.bbox.x0))
        });
        for (idx, blk) in p.blocks.iter_mut().enumerate() {
            blk.index = idx as u32;
            blk.id = format!("{doc_id}-p{}-b{idx}", p.page_idx);
        }
    }
    Ok(doc(
        "azure_doc_intel 2024-11-30",
        doc_id,
        ParseMode::Ocr,
        "azure_doc_intel",
        pages,
    ))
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
        let dl = tokio::time::Instant::now() + self.timeout;
        let id = &req.doc_id;
        let key = |lbl| {
            self.api_key
                .as_deref()
                .ok_or_else(|| OcrError::InvalidInput(format!("缺少 {lbl} API Key")))
        };
        let b64 = || base64::engine::general_purpose::STANDARD.encode(req.file_bytes.as_slice());
        let ok = |b| send_and_read_ok_until(b, MAX_HTTP_JSON_BYTES, &cancel, dl, id);

        match self.kind {
            StructuredOcrKind::PaddleOcrVl => {
                let mut b = http.request(Method::POST, &format!("{}/layout-parsing", self.base_url))?.json(&json!({
                    "file": b64(), "fileType": i32::from(!req.mime_type.contains("pdf")),
                    "visualize": false, "restructurePages": true, "mergeTables": true, "relevelTitles": true
                }));
                if let Some(k) = &self.api_key {
                    b = b.bearer_auth(k);
                }
                normalize_paddleocr_vl(id, &ok(b).await?)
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
                let mut b = http
                    .request(Method::POST, &url)?
                    .try_header("Content-Type", "application/octet-stream")?
                    .body(req.file_bytes.as_ref().clone());
                if let Some(a) = &self.app_id {
                    b = b.try_header("x-ti-app-id", a)?;
                }
                if let Some(s) = &self.api_key {
                    b = b.try_header("x-ti-secret-code", s)?;
                }
                normalize_textin_xparse(id, &ok(b).await?)
            }
            StructuredOcrKind::LlamaParseV2 => {
                let (tier, ver) = (
                    req.model_override.as_deref().or(Some("agentic")),
                    req.version_override.as_deref().or(Some("latest")),
                );
                validate_llamaparse_tier_version(tier, ver)?;
                let api_key = key("LlamaParse")?;
                let created = send_json_until(
                    http.request(Method::POST, &format!("{}/api/v2/parse", self.base_url))?.bearer_auth(api_key)
                        .json(&json!({ "file_content_b64": b64(), "file_name": req.file_name, "tier": tier, "version": ver })),
                    &cancel, dl, id,
                ).await?;
                let job_id = created
                    .get("id")
                    .or_else(|| created.get("job_id"))
                    .and_then(Value::as_str)
                    .ok_or_else(|| OcrError::Json("LlamaParse 缺少 job id".into()))?
                    .to_string();
                let poll_url = format!(
                    "{}/api/v2/parse/{job_id}?expand=markdown,items,images_content_metadata",
                    self.base_url
                );
                let bytes = poll_until_ready(
                    self.poll_interval,
                    self.poll_interval,
                    dl,
                    &job_id,
                    &cancel,
                    || async {
                        let bytes = send_and_read_ok_until(
                            http.request(Method::GET, &poll_url)?.bearer_auth(api_key),
                            MAX_HTTP_JSON_BYTES,
                            &cancel,
                            dl,
                            &job_id,
                        )
                        .await?;
                        match parse_json(&bytes)?["job"]["status"].as_str().unwrap_or("") {
                            "COMPLETED" | "PARTIAL_SUCCESS" => Ok(PollOutcome::Ready(bytes)),
                            s @ ("FAILED" | "ERROR" | "CANCELLED") => Err(OcrError::RemoteApi {
                                code: s.into(),
                                message: "LlamaParse v2 解析失败".into(),
                            }),
                            _ => Ok(PollOutcome::Pending),
                        }
                    },
                    || async {},
                )
                .await?;
                normalize_llamaparse_v2(id, &bytes)
            }
            StructuredOcrKind::MistralOcr41 => {
                let model = validate_mistral_ocr_model(
                    req.model_override.as_deref().unwrap_or("mistral-ocr-4-1"),
                )?;
                let b = http.request(Method::POST, &format!("{}/ocr", self.base_url))?.bearer_auth(key("Mistral")?).json(&json!({
                    "model": model,
                    "document": { "type": "document_url", "document_url": format!("data:{};base64,{}", req.mime_type, b64()) },
                    "include_blocks": true, "include_image_base64": false, "table_format": "html"
                }));
                normalize_mistral_ocr_4_1(id, &ok(b).await?)
            }
            StructuredOcrKind::Reducto => {
                let b = http
                    .request(Method::POST, &format!("{}/parse", self.base_url))?
                    .bearer_auth(key("Reducto")?)
                    .json(&json!({
                        "input": format!("data:{};base64,{}", req.mime_type, b64()),
                        "settings": { "model": req.model_override.as_deref().unwrap_or("r-1") },
                        "formatting": { "table_output_format": "html" }
                    }));
                let bytes = ok(b).await?;
                let val = parse_json(&bytes)?;
                if val["result"]["type"].as_str() == Some("url") {
                    let url = val["result"]["url"].as_str().ok_or_else(|| {
                        OcrError::Json("result.type=url 但缺少 result.url".into())
                    })?;
                    return normalize_reducto_parse(
                        id,
                        &ok(http.request(Method::GET, url)?).await?,
                    );
                }
                normalize_reducto_parse(id, &bytes)
            }
            StructuredOcrKind::AzureDocIntelV4 => {
                let api_key = key("Azure")?;
                let url = format!("{}/documentintelligence/documentModels/prebuilt-layout:analyze?api-version=2024-11-30", self.base_url);
                let resp = send_cancellable_until(
                    http.request(Method::POST, &url)?
                        .try_header("Ocp-Apim-Subscription-Key", api_key)?
                        .json(&json!({ "base64Source": b64() })),
                    &cancel,
                    dl,
                    id,
                )
                .await?;
                if !resp.status().is_success() {
                    let status = resp.status().as_u16();
                    let body =
                        tokio::time::timeout_at(dl, read_bounded_body(resp, 64 * 1024, &cancel))
                            .await
                            .ok()
                            .and_then(Result::ok)
                            .unwrap_or_default();
                    return Err(OcrError::HttpStatus {
                        status,
                        body: String::from_utf8_lossy(&body).into_owned(),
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
                let az_interval = self.poll_interval.max(Duration::from_secs(1));
                let bytes = poll_until_ready(
                    az_interval,
                    az_interval,
                    dl,
                    &op_loc,
                    &cancel,
                    || async {
                        let bytes = send_and_read_ok_until(
                            http.request(Method::GET, &op_loc)?
                                .try_header("Ocp-Apim-Subscription-Key", api_key)?,
                            MAX_HTTP_JSON_BYTES,
                            &cancel,
                            dl,
                            &op_loc,
                        )
                        .await?;
                        let val = parse_json(&bytes)?;
                        match val["status"].as_str().unwrap_or("") {
                            "succeeded" => Ok(PollOutcome::Ready(bytes)),
                            "failed" => Err(OcrError::RemoteApi {
                                code: "failed".into(),
                                message: val["error"]["message"]
                                    .as_str()
                                    .unwrap_or("Azure 文档分析失败")
                                    .into(),
                            }),
                            _ => Ok(PollOutcome::Pending),
                        }
                    },
                    || async {},
                )
                .await?;
                normalize_azure_v4(id, &bytes)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::providers::ocr::MinerUV1Driver;
    use std::sync::atomic::AtomicBool;
    use std::sync::Arc;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    fn fixture(name: &str) -> Vec<u8> {
        std::fs::read(
            std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("tests/fixtures")
                .join(name),
        )
        .unwrap()
    }

    #[test]
    fn golden_fixtures_normalize_all_six_cloud_ocr_providers() {
        let paddle = normalize_paddleocr_vl("p", &fixture("paddleocr_vl.json")).unwrap();
        assert_eq!(paddle.pages[0].blocks.len(), 5);
        assert!((paddle.pages[0].blocks[0].bbox.x0 - 122.0 / 1224.0).abs() < 1e-4);

        let textin = normalize_textin_xparse("t", &fixture("textin_xparse.json")).unwrap();
        assert_eq!(textin.pages[0].blocks.len(), 3);
        assert!((textin.pages[0].blocks[0].bbox.x0 - 119.0 / 1191.0).abs() < 1e-4);
        assert!((textin.pages[0].blocks[2].bbox.y0 - 0.5).abs() < 1e-4);

        let llama = normalize_llamaparse_v2("l", &fixture("llamaparse_v2.json")).unwrap();
        let rot = &llama.pages[0].blocks[1];
        assert_eq!(rot.rotation_deg, 90.0);
        assert!(
            (rot.bbox.x0 - 180.0 / 612.0).abs() < 1e-3
                && (rot.bbox.x1 - 220.0 / 612.0).abs() < 1e-3
        );
        assert!(
            (rot.bbox.y0 - 220.0 / 792.0).abs() < 1e-3
                && (rot.bbox.y1 - 420.0 / 792.0).abs() < 1e-3
        );

        let mistral = normalize_mistral_ocr_4_1("m", &fixture("mistral_ocr_4_1.json")).unwrap();
        assert_eq!(mistral.engine_id, "mistral");
        assert_eq!(mistral.pages[0].blocks.len(), 3);
        assert!((mistral.pages[0].blocks[0].bbox.x0 - 0.1).abs() < 1e-4);

        let reducto = normalize_reducto_parse("r", &fixture("reducto_parse.json")).unwrap();
        assert_eq!(reducto.pages.len(), 2);
        assert!((reducto.pages[0].blocks[0].bbox.x1 - 0.45).abs() < 1e-4);

        let azure = normalize_azure_v4("a", &fixture("azure_v4_layout.json")).unwrap();
        assert_eq!(azure.pages[0].blocks.len(), 3);
        assert!(!azure.pages[0]
            .blocks
            .iter()
            .any(|b| b.block_type != BlockType::Table && (b.text == "CellA" || b.text == "CellB")));
        assert!((azure.pages[0].blocks[0].bbox.x0 - 0.1).abs() < 1e-4);
    }

    #[test]
    fn provider_parameter_guards_and_edge_cases() {
        assert!(validate_textin_dpi(144).is_ok() && validate_textin_dpi(150).is_err());
        assert!(validate_llamaparse_tier_version(Some("agentic"), None).is_err());
        assert!(validate_llamaparse_tier_version(Some("agentic"), Some("latest")).is_ok());
        assert!(
            validate_mistral_ocr_model("").is_err()
                && validate_mistral_ocr_model("   ").is_err()
                && validate_mistral_ocr_model("MISTRAL-OCR-4").is_err()
                && validate_mistral_ocr_model("mistral-ocr-4-1").is_ok()
        );
        assert_eq!(
            StructuredDocApiDriver::new(
                StructuredOcrKind::MistralOcr41,
                "https://api.mistral.ai/v1",
                None,
                None
            )
            .id(),
            "mistral"
        );

        let az = normalize_azure_v4("az", br#"{
          "analyzeResult": {
            "pages": [{ "pageNumber": 1, "width": 10.0, "height": 10.0, "unit": "inch" }],
            "tables": [
              { "spans": [{ "offset": 18446744073709551615, "length": 10 }], "boundingRegions": [{ "pageNumber": 1, "polygon": [1, 1, 5, 1, 5, 3, 1, 3] }], "cells": [{ "content": "OverflowCell" }] },
              { "spans": [{ "offset": 100, "length": 20 }], "cells": [{ "content": "NoBboxCell" }] },
              { "spans": [{ "offset": 10, "length": 10 }], "boundingRegions": [{ "pageNumber": 1, "polygon": [1, 4, 5, 4, 5, 6, 1, 6] }], "cells": [{ "content": "RealTable" }] }
            ],
            "paragraphs": [
              { "content": "NoBboxCell", "spans": [{ "offset": 100, "length": 10 }], "boundingRegions": [{ "pageNumber": 1, "polygon": [1, 7, 3, 7, 3, 8, 1, 8] }] },
              { "content": "MultiSpanDup", "spans": [{ "offset": 5, "length": 2 }, { "offset": 12, "length": 3 }], "boundingRegions": [{ "pageNumber": 1, "polygon": [1, 8, 3, 8, 3, 9, 1, 9] }] },
              { "content": "MissingPoly", "boundingRegions": [{ "pageNumber": 1 }] }
            ]
          }
        }"#).unwrap();
        let texts: Vec<&str> = az.pages[0].blocks.iter().map(|b| b.text.as_str()).collect();
        assert!(
            texts.contains(&"OverflowCell")
                && texts.contains(&"RealTable")
                && texts.contains(&"NoBboxCell")
                && !texts.contains(&"MultiSpanDup")
                && !texts.contains(&"MissingPoly")
        );

        let ti = normalize_textin_xparse("ti", br#"{
          "result": {
            "pages": [{ "page_id": 1, "width": 1191, "height": 1684 }],
            "detail": [
              { "page_id": 1, "paragraph_id": 0, "text": "1x1 pixel", "position": [0, 0, 1, 0, 1, 1, 0, 1] },
              { "page_id": 1, "paragraph_id": 1, "text": "overshoot float", "position": [0.0, 0.5, 1.01, 0.5, 1.01, 0.6, 0.0, 0.6] }
            ]
          }
        }"#).unwrap();
        assert!(
            (ti.pages[0].blocks[0].bbox.x1 - (1.0 / 1191.0)).abs() < 1e-5
                && ti.pages[0].blocks[1].bbox.x1 == 1.0
        );

        let mdoc = normalize_mistral_ocr_4_1("m1", br#"{"pages":[{"index":0,"dimensions":{"width":1000.0,"height":1000.0},"blocks":[{"type":"equation","top_left_x":100.0,"top_left_y":200.0,"bottom_right_x":500.0,"bottom_right_y":300.0,"content":"E = mc^2"}]}]}"#).unwrap();
        assert_eq!(mdoc.pages[0].blocks[0].latex.as_deref(), Some("E = mc^2"));

        let rdoc = normalize_reducto_parse("r-tbl", br#"{"result":{"chunks":[{"blocks":[{"type":"Table","bbox":{"left":0.1,"top":0.1,"width":0.8,"height":0.2,"page":1},"content":"<table><tr><td>Alpha</td><td>Beta</td></tr></table>"}]}]}}"#).unwrap();
        assert_eq!(rdoc.pages[0].blocks[0].text, "Alpha Beta");
        assert!(rdoc.pages[0].blocks[0]
            .content_html
            .as_deref()
            .unwrap()
            .contains("<table>"));
    }

    #[tokio::test]
    async fn cloud_ocr_polling_returns_http_status_immediately_on_401_and_blocks_cross_origin() {
        async fn spawn_submit_then_401(
            submit_resp: String,
        ) -> (String, Arc<std::sync::atomic::AtomicUsize>) {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let (addr, hits) = (
                listener.local_addr().unwrap(),
                Arc::new(std::sync::atomic::AtomicUsize::new(0)),
            );
            let hc = Arc::clone(&hits);
            tokio::spawn(async move {
                while let Ok((mut s, _)) = listener.accept().await {
                    let _ = s.read(&mut [0u8; 4096]).await;
                    let n = hc.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    let resp = if n == 0 {
                        submit_resp.replace("__ADDR__", &addr.to_string())
                    } else {
                        "HTTP/1.1 401 Unauthorized\r\nContent-Type: application/json\r\nContent-Length: 25\r\nConnection: close\r\n\r\n{\"detail\":\"Unauthorized\"}".into()
                    };
                    let _ = s.write_all(resp.as_bytes()).await;
                }
            });
            (format!("http://{addr}"), hits)
        }

        let http = HttpClient::new(Arc::new(AtomicBool::new(false))).unwrap();
        let (llama_url, lh) = spawn_submit_then_401("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 11\r\nConnection: close\r\n\r\n{\"id\":\"j1\"}".into()).await;
        let mut llama = StructuredDocApiDriver::new(
            StructuredOcrKind::LlamaParseV2,
            llama_url,
            Some("k".into()),
            None,
        );
        llama.poll_interval = Duration::from_millis(10);
        llama.timeout = Duration::from_secs(2);
        assert!(matches!(
            llama
                .parse(
                    OcrRequest::pdf("d", "a.pdf", b"%PDF".to_vec()),
                    &http,
                    CancellationToken::new()
                )
                .await,
            Err(OcrError::HttpStatus { status: 401, .. })
        ));
        assert_eq!(lh.load(std::sync::atomic::Ordering::SeqCst), 2);

        let (az_url, ah) = spawn_submit_then_401("HTTP/1.1 202 Accepted\r\nOperation-Location: http://__ADDR__/ops/1\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".into()).await;
        let mut az = StructuredDocApiDriver::new(
            StructuredOcrKind::AzureDocIntelV4,
            az_url,
            Some("k".into()),
            None,
        );
        az.poll_interval = Duration::from_millis(10);
        az.timeout = Duration::from_secs(2);
        assert!(matches!(
            az.parse(
                OcrRequest::pdf("d", "a.pdf", b"%PDF".to_vec()),
                &http,
                CancellationToken::new()
            )
            .await,
            Err(OcrError::HttpStatus { status: 401, .. })
        ));
        assert_eq!(ah.load(std::sync::atomic::Ordering::SeqCst), 2);

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let (addr, mh) = (
            listener.local_addr().unwrap(),
            Arc::new(std::sync::atomic::AtomicUsize::new(0)),
        );
        let mhc = Arc::clone(&mh);
        tokio::spawn(async move {
            while let Ok((mut s, _)) = listener.accept().await {
                let _ = s.read(&mut [0u8; 4096]).await;
                let resp = match mhc.fetch_add(1, std::sync::atomic::Ordering::SeqCst) {
                    0 => {
                        let body = format!(r#"{{"code":0,"data":{{"batch_id":"b1","file_urls":["http://{addr}/put/0"]}}}}"#);
                        format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len())
                    }
                    1 => "HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".into(),
                    _ => "HTTP/1.1 401 Unauthorized\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".into(),
                };
                let _ = s.write_all(resp.as_bytes()).await;
            }
        });
        let mut mineru = MinerUV1Driver::cloud("tok");
        mineru.base_url = format!("http://{addr}/api/v4");
        mineru.poll_interval = Duration::from_millis(10);
        mineru.timeout = Duration::from_secs(2);
        assert!(matches!(
            mineru
                .parse(
                    OcrRequest::pdf("d", "a.pdf", b"%PDF".to_vec()),
                    &http,
                    CancellationToken::new()
                )
                .await,
            Err(OcrError::HttpStatus { status: 401, .. })
        ));
        assert_eq!(mh.load(std::sync::atomic::Ordering::SeqCst), 3);

        let l2 = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let a2 = l2.local_addr().unwrap();
        tokio::spawn(async move {
            let (mut s, _) = l2.accept().await.unwrap();
            let _ = s.read(&mut [0u8; 4096]).await;
            let _ = s.write_all(b"HTTP/1.1 202 Accepted\r\nOperation-Location: https://evil.example.com/poll\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").await;
        });
        let az2 = StructuredDocApiDriver::new(
            StructuredOcrKind::AzureDocIntelV4,
            format!("http://{a2}"),
            Some("secret".into()),
            None,
        );
        assert!(
            matches!(az2.parse(OcrRequest::pdf("d", "a.pdf", b"%PDF".to_vec()), &http, CancellationToken::new()).await, Err(OcrError::RemoteApi { ref code, .. }) if code == "origin_mismatch")
        );

        let paddle = StructuredDocApiDriver::new(
            StructuredOcrKind::PaddleOcrVl,
            format!("http://{a2}"),
            Some("k".into()),
            None,
        );
        let canceled = CancellationToken::new();
        canceled.cancel();
        assert!(matches!(
            paddle
                .parse(
                    OcrRequest::pdf("d", "a.pdf", b"%PDF".to_vec()),
                    &http,
                    canceled
                )
                .await,
            Err(OcrError::Canceled)
        ));

        // Restored regression: MinerU Cloud non-JSON 502 HTML reports OcrError::HttpStatus { status: 502 }.
        let l502 = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let a502 = l502.local_addr().unwrap();
        tokio::spawn(async move {
            let (mut s, _) = l502.accept().await.unwrap();
            let _ = s.read(&mut [0u8; 4096]).await;
            let body = "<html>Bad Gateway</html>";
            let resp = format!(
                "HTTP/1.1 502 Bad Gateway\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = s.write_all(resp.as_bytes()).await;
        });
        let http_locked = HttpClient::new(Arc::new(AtomicBool::new(true))).unwrap();
        let mut mineru502 = MinerUV1Driver::cloud("tok");
        mineru502.base_url = format!("http://{a502}/api/v4");
        assert!(matches!(
            mineru502
                .parse(
                    OcrRequest::pdf("d", "a.pdf", b"%PDF".to_vec()),
                    &http_locked,
                    CancellationToken::new()
                )
                .await,
            Err(OcrError::HttpStatus { status: 502, .. })
        ));
    }
}

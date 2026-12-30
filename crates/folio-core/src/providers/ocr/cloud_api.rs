//! Unified cloud OCR driver (`StructuredDocApiDriver`) and normalizers for
//! PaddleOCR-VL, TextIn xParse, LlamaParse v2, Mistral OCR 4.1, Reducto, and Azure v4.

use std::collections::{BTreeMap, HashMap};
use std::time::Duration;

use async_trait::async_trait;
use base64::Engine;
use reqwest::Method;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use crate::core::http::{HttpClient, HttpRequest};
use crate::core::types::*;
use crate::providers::ocr::{
    ensure_ok_or_err, make_block, parse_block_type, poll_until_ready, same_origin,
    send_and_read_ok_until, send_cancellable_until, DocumentParser, OcrError, OcrRequest,
    PollOutcome, MAX_HTTP_JSON_BYTES,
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

impl StructuredOcrKind {
    const fn meta(self) -> (&'static str, &'static str, ParseMode) {
        use StructuredOcrKind::*;
        match self {
            PaddleOcrVl => ("paddleocr_vl", "paddleocr_vl 1.8", ParseMode::Ocr),
            TextInXParse => ("textin", "textin_xparse v1", ParseMode::Auto),
            LlamaParseV2 => ("llamaparse", "llamaparse v2", ParseMode::Auto),
            MistralOcr41 => ("mistral", "mistral-ocr-4-1", ParseMode::Ocr),
            Reducto => ("reducto", "reducto parse", ParseMode::Auto),
            AzureDocIntelV4 => (
                "azure_doc_intel",
                "azure_doc_intel 2024-11-30",
                ParseMode::Ocr,
            ),
        }
    }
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
        k: StructuredOcrKind,
        u: impl Into<String>,
        key: Option<String>,
        app: Option<String>,
    ) -> Self {
        Self {
            driver_id: k.meta().0.into(),
            kind: k,
            base_url: u.into().trim_end_matches('/').into(),
            api_key: key,
            app_id: app,
            poll_interval: Duration::from_millis(400),
            timeout: Duration::from_secs(300),
        }
    }
}

fn bad(m: impl Into<String>) -> OcrError {
    OcrError::InvalidInput(m.into())
}
fn je(m: &str) -> OcrError {
    OcrError::Json(m.into())
}
fn re(c: &str, m: &str) -> OcrError {
    OcrError::RemoteApi {
        code: c.into(),
        message: m.into(),
    }
}
fn jv(b: &[u8]) -> Result<Value, OcrError> {
    serde_json::from_slice(b).map_err(|e| je(&e.to_string()))
}
fn fv(v: &Value, k: &str, d: f64) -> f64 {
    v[k].as_f64().unwrap_or(d)
}
fn uv(v: &Value, k: &str, d: u64) -> u64 {
    v[k].as_u64().unwrap_or(d)
}
fn sv<'a>(v: &'a Value, k: &str, d: &'a str) -> &'a str {
    v[k].as_str().unwrap_or(d)
}
fn arr(v: &Value) -> &[Value] {
    v.as_array().map_or(&[], Vec::as_slice)
}
fn pts(v: &Value) -> Vec<f64> {
    arr(v).iter().filter_map(Value::as_f64).collect()
}
fn rc(a: [f64; 4]) -> Result<NormalizedRect, OcrError> {
    NormalizedRect::clamped(a[0] as f32, a[1] as f32, a[2] as f32, a[3] as f32)
        .map_err(|e| OcrError::Bbox(e.to_string()))
}

fn aabb(p: &[f64], w: f64, h: f64) -> Result<NormalizedRect, OcrError> {
    if p.len() < 4 || !p.len().is_multiple_of(2) || w <= 0.0 || h <= 0.0 {
        return Err(OcrError::Bbox("无效多边形或页面尺寸".into()));
    }
    let (x0, y0, x1, y1) = p.as_chunks::<2>().0.iter().fold(
        (
            f64::INFINITY,
            f64::INFINITY,
            f64::NEG_INFINITY,
            f64::NEG_INFINITY,
        ),
        |a, q| (a.0.min(q[0]), a.1.min(q[1]), a.2.max(q[0]), a.3.max(q[1])),
    );
    rc([x0 / w, y0 / h, x1 / w, y1 / h])
}
pub fn validate_textin_dpi(d: u32) -> Result<u32, OcrError> {
    matches!(d, 72 | 144 | 216)
        .then_some(d)
        .ok_or_else(|| bad(format!("TextIn DPI 仅支持 72 / 144 / 216，收到 {d}")))
}
pub fn validate_llamaparse_tier_version(t: Option<&str>, v: Option<&str>) -> Result<(), OcrError> {
    let ok = |x: Option<&str>| x.is_some_and(|s| !s.trim().is_empty());
    if ok(t) && !ok(v) {
        return Err(bad("LlamaParse v2 指定 tier 时必须同时提供 version"));
    }
    Ok(())
}
pub fn validate_mistral_ocr_model(m: &str) -> Result<String, OcrError> {
    let t = m.trim();
    if t.is_empty() {
        return Err(bad("Mistral OCR 模型名称不能为空"));
    }
    if t.eq_ignore_ascii_case("mistral-ocr-4") {
        return Err(bad(
            "美国区不支持 mistral-ocr-4 别名，请使用 mistral-ocr-4-1 或 mistral-ocr-latest",
        ));
    }
    Ok(t.into())
}
pub fn normalize_llamaparse_bbox(
    x: f64,
    y: f64,
    w: f64,
    h: f64,
    r: f64,
    pw: f64,
    ph: f64,
) -> Result<NormalizedRect, OcrError> {
    if pw <= 0.0 || ph <= 0.0 {
        return Err(OcrError::Bbox("LlamaParse 页面尺寸无效".into()));
    }
    let ((cx, cy), (sr, cr), mut f) = (
        (x + w * 0.5, y + h * 0.5),
        r.to_radians().sin_cos(),
        [0.0; 8],
    );
    for (i, (px, py)) in [(x, y), (x + w, y), (x + w, y + h), (x, y + h)]
        .into_iter()
        .enumerate()
    {
        (f[i * 2], f[i * 2 + 1]) = (
            cx + (px - cx) * cr - (py - cy) * sr,
            cy + (px - cx) * sr + (py - cy) * cr,
        );
    }
    aabb(&f, pw, ph)
}

type Groups = BTreeMap<u32, Vec<DocumentBlock>>;
type Dims = HashMap<u32, (f64, f64)>;
fn dims_of(v: &Value, k: &str) -> Dims {
    arr(v)
        .iter()
        .map(|p| {
            (
                uv(p, k, 1) as u32,
                (fv(p, "width", 1.0), fv(p, "height", 1.0)),
            )
        })
        .collect()
}
fn push_b<'a>(
    g: &'a mut Groups,
    id: &str,
    pi: u32,
    s: (BlockType, NormalizedRect, &str, bool),
) -> &'a mut DocumentBlock {
    let l = g.entry(pi).or_default();
    let i = l.len() as u32;
    l.push(make_block(id, pi, i, s.0, s.1, s.2.into(), s.3));
    l.last_mut().unwrap()
}
fn finish(k: StructuredOcrKind, id: &str, mut g: Groups, d: &Dims, one: bool) -> ParsedDocument {
    let (eng, ver, mode) = k.meta();
    let offset = u32::from(one);
    for &page in d.keys() {
        g.entry(page.saturating_sub(offset)).or_default();
    }
    let pages = g
        .into_iter()
        .map(|(pi, blocks)| {
            let (width_pt, height_pt) = d
                .get(&(pi + offset))
                .map_or((None, None), |&(w, h)| (Some(w as f32), Some(h as f32)));
            ParsedPage {
                page_idx: pi,
                width_pt,
                height_pt,
                blocks,
            }
        })
        .collect();
    ParsedDocument {
        schema_version: ver.into(),
        doc_id: id.into(),
        tier: ParseTier::Standard,
        parse_mode: mode,
        engine_id: eng.into(),
        pages,
    }
}

macro_rules! pub_norm { ($($f:ident => $k:ident),* $(,)?) => { $(pub fn $f(id: &str, bytes: &[u8]) -> Result<ParsedDocument, OcrError> { norm(StructuredOcrKind::$k, id, bytes) })* }; }
pub_norm!(normalize_paddleocr_vl => PaddleOcrVl, normalize_textin_xparse => TextInXParse, normalize_llamaparse_v2 => LlamaParseV2, normalize_mistral_ocr_4_1 => MistralOcr41, normalize_reducto_parse => Reducto, normalize_azure_v4 => AzureDocIntelV4);

fn norm(kind: StructuredOcrKind, id: &str, bytes: &[u8]) -> Result<ParsedDocument, OcrError> {
    use StructuredOcrKind::*;
    let r = jv(bytes)?;
    let (mut g, mut d, mut one) = (Groups::new(), Dims::new(), false);
    match kind {
        PaddleOcrVl => {
            for (pi, it) in r["result"]["layoutParsingResults"]
                .as_array()
                .ok_or_else(|| je("PaddleOCR-VL 缺少 result.layoutParsingResults"))?
                .iter()
                .enumerate()
            {
                let pr = it
                    .get("prunedResult")
                    .ok_or_else(|| je("缺少 prunedResult"))?;
                let (w, h) = (fv(pr, "width", 1.0), fv(pr, "height", 1.0));
                g.entry(pi as u32).or_default();
                d.insert(pi as u32, (w, h));
                for b in arr(&pr["parsing_res_list"]) {
                    push_b(
                        &mut g,
                        id,
                        pi as u32,
                        (
                            parse_block_type(sv(b, "block_label", "text")),
                            aabb(&pts(&b["block_bbox"]), w, h)?,
                            sv(b, "block_content", ""),
                            true,
                        ),
                    );
                }
            }
        }
        MistralOcr41 => {
            for (pi, p) in r["pages"]
                .as_array()
                .ok_or_else(|| je("Mistral OCR 缺少 pages"))?
                .iter()
                .enumerate()
            {
                let (idx, w, h) = (
                    uv(p, "index", pi as u64) as u32,
                    fv(&p["dimensions"], "width", 1.0),
                    fv(&p["dimensions"], "height", 1.0),
                );
                g.entry(idx).or_default();
                d.insert(idx, (w, h));
                for b in arr(&p["blocks"]) {
                    let [x0, y0, x1, y1] = [
                        "top_left_x",
                        "top_left_y",
                        "bottom_right_x",
                        "bottom_right_y",
                    ]
                    .map(|k| fv(b, k, 0.0));
                    push_b(
                        &mut g,
                        id,
                        idx,
                        (
                            parse_block_type(sv(b, "type", "text")),
                            rc([x0 / w, y0 / h, x1 / w, y1 / h])?,
                            sv(b, "content", ""),
                            true,
                        ),
                    );
                }
            }
        }
        LlamaParseV2 => {
            if let Some(s @ ("FAILED" | "ERROR" | "CANCELLED")) = r["job"]["status"].as_str() {
                return Err(re(s, "LlamaParse v2 任务失败"));
            }
            for (pi, p) in r["items"]["pages"]
                .as_array()
                .ok_or_else(|| je("LlamaParse v2 缺少 items.pages"))?
                .iter()
                .enumerate()
            {
                let (idx, pw, ph) = (
                    p["page_number"]
                        .as_u64()
                        .map_or(pi as u32, |n| n.saturating_sub(1) as u32),
                    fv(p, "page_width", 612.0),
                    fv(p, "page_height", 792.0),
                );
                g.entry(idx).or_default();
                d.insert(idx, (pw, ph));
                for it in arr(&p["items"]) {
                    let bb = it
                        .get("bBox")
                        .ok_or_else(|| OcrError::Bbox("LlamaParse item 缺少 bBox".into()))?;
                    let [x, y, bw, bh, deg] = ["x", "y", "w", "h", "r"].map(|k| fv(bb, k, 0.0));
                    let txt = it
                        .get("value")
                        .or_else(|| it.get("md"))
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    let b = push_b(
                        &mut g,
                        id,
                        idx,
                        (
                            parse_block_type(sv(it, "type", "text")),
                            normalize_llamaparse_bbox(x, y, bw, bh, deg, pw, ph)?,
                            txt,
                            false,
                        ),
                    );
                    (b.level, b.rotation_deg) = (it["lvl"].as_u64().map(|l| l as u8), deg as f32);
                }
            }
        }
        TextInXParse => {
            let res = r.get("result").ok_or_else(|| je("TextIn 缺少 result"))?;
            (d, one) = (dims_of(&res["pages"], "page_id"), true);
            for (i, it) in arr(&res["detail"]).iter().enumerate() {
                let pid = uv(it, "page_id", 1) as u32;
                let rp = it
                    .get("position")
                    .or_else(|| it.get("coordinates"))
                    .unwrap_or(&Value::Null);
                let p = pts(rp);
                let is_norm = arr(rp).iter().any(Value::is_f64)
                    && !p.is_empty()
                    && p.iter()
                        .all(|&v| v.is_finite() && (-0.5..=1.5).contains(&v));
                let (w, h) = if is_norm {
                    (1.0, 1.0)
                } else {
                    d.get(&pid).copied().unwrap_or((1.0, 1.0))
                };
                let ol = it["outline_level"].as_i64().unwrap_or(-1);
                let bt = match ol {
                    1 => BlockType::DocTitle,
                    n if n > 1 => BlockType::ParagraphTitle,
                    _ => BlockType::Text,
                };
                let bi = uv(it, "paragraph_id", i as u64) as u32;
                let b = push_b(
                    &mut g,
                    id,
                    pid.saturating_sub(1),
                    (bt, aabb(&p, w, h)?, sv(it, "text", ""), false),
                );
                (b.index, b.id, b.level) = (
                    bi,
                    format!("{id}-p{}-b{bi}", b.page_idx),
                    (ol > 0).then_some(ol as u8),
                );
            }
        }
        Reducto => {
            for b in r
                .get("result")
                .and_then(|x| x.get("chunks"))
                .or_else(|| r.get("chunks"))
                .and_then(Value::as_array)
                .ok_or_else(|| je("Reducto 响应缺少 chunks"))?
                .iter()
                .flat_map(|c| arr(&c["blocks"]))
            {
                let bb = b
                    .get("bbox")
                    .ok_or_else(|| OcrError::Bbox("Reducto block 缺少 bbox".into()))?;
                let [l, t, bw, bh] = ["left", "top", "width", "height"].map(|k| fv(bb, k, 0.0));
                let page = bb["original_page"]
                    .as_u64()
                    .filter(|&page| page > 0)
                    .unwrap_or_else(|| uv(bb, "page", 1));
                push_b(
                    &mut g,
                    id,
                    page.saturating_sub(1) as u32,
                    (
                        parse_block_type(sv(b, "type", "Text")),
                        rc([l, t, l + bw, t + bh])?,
                        sv(b, "content", ""),
                        true,
                    ),
                );
            }
        }
        AzureDocIntelV4 => {
            let ar = r
                .get("analyzeResult")
                .ok_or_else(|| je("Azure v4 缺少 analyzeResult"))?;
            (d, one) = (dims_of(&ar["pages"], "pageNumber"), true);
            let mut spans = Vec::<(u64, u64)>::new();
            let mut put = |it: &Value, bt, txt: &str, strict| -> Result<(), OcrError> {
                let Some(br) = arr(&it["boundingRegions"]).first() else {
                    return Ok(());
                };
                let pn = uv(br, "pageNumber", 1) as u32;
                let (w, h) = d.get(&pn).copied().unwrap_or((1.0, 1.0));
                match aabb(&pts(&br["polygon"]), w, h) {
                    Ok(bb) => {
                        push_b(&mut g, id, pn.saturating_sub(1), (bt, bb, txt, false));
                        Ok(())
                    }
                    Err(e) if strict => Err(e),
                    Err(_) => Ok(()),
                }
            };
            for tbl in arr(&ar["tables"]) {
                if arr(&tbl["boundingRegions"]).is_empty() {
                    continue;
                }
                put(
                    tbl,
                    BlockType::Table,
                    &arr(&tbl["cells"])
                        .iter()
                        .filter_map(|c| c["content"].as_str())
                        .collect::<Vec<_>>()
                        .join(" "),
                    true,
                )?;
                spans.extend(arr(&tbl["spans"]).iter().filter_map(|s| {
                    let (o, l) = (uv(s, "offset", 0), uv(s, "length", 0));
                    (l > 0).then(|| o.checked_add(l).map(|e| (o, e))).flatten()
                }));
            }
            for p in arr(&ar["paragraphs"]) {
                let dup = arr(&p["spans"]).iter().any(|s| {
                    s["offset"].as_u64().is_some_and(|o| {
                        let l = uv(s, "length", 0);
                        spans.iter().any(|&(st, en)| {
                            if l == 0 {
                                o >= st && o < en
                            } else {
                                o < en && st < o.saturating_add(l)
                            }
                        })
                    })
                });
                if !dup {
                    put(
                        p,
                        parse_block_type(sv(p, "role", "text")),
                        sv(p, "content", ""),
                        false,
                    )?;
                }
            }
            for (pi, blks) in &mut g {
                blks.sort_by(|a, b| {
                    a.bbox
                        .y0
                        .total_cmp(&b.bbox.y0)
                        .then_with(|| a.bbox.x0.total_cmp(&b.bbox.x0))
                });
                for (i, b) in blks.iter_mut().enumerate() {
                    (b.index, b.id) = (i as u32, format!("{id}-p{pi}-b{i}"));
                }
            }
        }
    }
    Ok(finish(kind, id, g, &d, one))
}

struct Cx<'a> {
    http: &'a HttpClient,
    base: &'a str,
    key: Option<&'a str>,
    dl: Instant,
    id: &'a str,
    c: &'a CancellationToken,
}
impl<'a> Cx<'a> {
    fn key(&self, l: &str) -> Result<&'a str, OcrError> {
        self.key.ok_or_else(|| bad(format!("缺少 {l} API Key")))
    }
    fn post(&self, p: &str) -> Result<HttpRequest, OcrError> {
        Ok(self
            .http
            .request(Method::POST, &format!("{}{p}", self.base))?)
    }
    async fn ok(&self, b: HttpRequest) -> Result<Vec<u8>, OcrError> {
        send_and_read_ok_until(b, MAX_HTTP_JSON_BYTES, self.c, self.dl, self.id).await
    }
    async fn post_auth(&self, p: &str, lbl: &str, body: Value) -> Result<Vec<u8>, OcrError> {
        let b = self.post(p)?.bearer_auth(self.key(lbl)?).json(&body);
        self.ok(b).await
    }
    fn orig(&self, u: &str, m: &str) -> Result<(), OcrError> {
        if same_origin(self.base, u) {
            Ok(())
        } else {
            Err(re("origin_mismatch", m))
        }
    }
    async fn poll(
        &self,
        url: &str,
        auth: (&str, &str),
        iv: Duration,
        lbl: &str,
        f: impl Fn(&Value) -> Result<bool, OcrError>,
    ) -> Result<Vec<u8>, OcrError> {
        poll_until_ready(
            iv,
            iv,
            self.dl,
            lbl,
            self.c,
            || async {
                let b = send_and_read_ok_until(
                    self.http
                        .request(Method::GET, url)?
                        .try_header(auth.0, auth.1)?,
                    MAX_HTTP_JSON_BYTES,
                    self.c,
                    self.dl,
                    lbl,
                )
                .await?;
                Ok(if f(&jv(&b)?)? {
                    PollOutcome::Ready(b)
                } else {
                    PollOutcome::Pending
                })
            },
            || async {},
        )
        .await
    }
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
        use StructuredOcrKind::*;
        let cx = Cx {
            http,
            base: &self.base_url,
            key: self.api_key.as_deref(),
            dl: Instant::now() + self.timeout,
            id: &req.doc_id,
            c: &cancel,
        };
        let b64 = || base64::engine::general_purpose::STANDARD.encode(req.file_bytes.as_slice());
        let data_url = || format!("data:{};base64,{}", req.mime_type, b64());
        let bytes = match self.kind {
            PaddleOcrVl => {
                let mut b = cx.post("/layout-parsing")?.json(&json!({ "file": b64(), "fileType": i32::from(!req.mime_type.contains("pdf")), "visualize": false, "restructurePages": true, "mergeTables": true, "relevelTitles": true }));
                if let Some(k) = cx.key {
                    b = b.bearer_auth(k);
                }
                cx.ok(b).await?
            }
            TextInXParse => {
                let (dpi, mode) = (
                    validate_textin_dpi(req.dpi.unwrap_or(144))?,
                    match req.parse_mode {
                        ParseMode::Auto => "auto",
                        ParseMode::Txt => "parse",
                        ParseMode::Ocr => "scan",
                    },
                );
                let mut b = cx
                    .post(&format!(
                        "?parse_mode={mode}&markdown_details=1&page_details=1&dpi={dpi}"
                    ))?
                    .try_header("Content-Type", "application/octet-stream")?
                    .body(req.file_bytes.as_ref().clone());
                for (h, v) in [
                    ("x-ti-app-id", &self.app_id),
                    ("x-ti-secret-code", &self.api_key),
                ] {
                    if let Some(s) = v {
                        b = b.try_header(h, s)?;
                    }
                }
                cx.ok(b).await?
            }
            MistralOcr41 => {
                let m = validate_mistral_ocr_model(
                    req.model_override.as_deref().unwrap_or("mistral-ocr-4-1"),
                )?;
                let body = json!({ "model": m, "document": { "type": "document_url", "document_url": data_url() }, "include_blocks": true, "include_image_base64": false, "table_format": "html" });
                cx.post_auth("/ocr", "Mistral", body).await?
            }
            Reducto => {
                let body = json!({ "input": data_url(), "settings": { "model": req.model_override.as_deref().unwrap_or("r-1") }, "formatting": { "table_output_format": "html" } });
                let out = cx.post_auth("/parse", "Reducto", body).await?;
                let v = jv(&out)?;
                if v["result"]["type"].as_str() == Some("url") {
                    let u = v["result"]["url"]
                        .as_str()
                        .ok_or_else(|| je("result.type=url 但缺少 result.url"))?;
                    cx.orig(u, "Reducto result.url 与配置端点不同源，已阻止请求。")?;
                    cx.ok(http.request(Method::GET, u)?).await?
                } else {
                    out
                }
            }
            LlamaParseV2 => {
                let (tier, ver) = (
                    req.model_override.as_deref().or(Some("agentic")),
                    req.version_override.as_deref().or(Some("latest")),
                );
                validate_llamaparse_tier_version(tier, ver)?;
                let auth = format!("Bearer {}", cx.key("LlamaParse")?);
                let body = json!({ "file_content_b64": b64(), "file_name": req.file_name, "tier": tier, "version": ver });
                let cr = jv(&cx.post_auth("/api/v2/parse", "LlamaParse", body).await?)?;
                let jid = cr
                    .get("id")
                    .or_else(|| cr.get("job_id"))
                    .and_then(Value::as_str)
                    .ok_or_else(|| je("LlamaParse 缺少 job id"))?;
                let u = format!(
                    "{}/api/v2/parse/{jid}?expand=markdown,items,images_content_metadata",
                    self.base_url
                );
                cx.poll(
                    &u,
                    ("Authorization", &auth),
                    self.poll_interval,
                    jid,
                    |v| match sv(&v["job"], "status", "") {
                        "COMPLETED" | "PARTIAL_SUCCESS" => Ok(true),
                        s @ ("FAILED" | "ERROR" | "CANCELLED") => {
                            Err(re(s, "LlamaParse v2 解析失败"))
                        }
                        _ => Ok(false),
                    },
                )
                .await?
            }
            AzureDocIntelV4 => {
                let k = cx.key("Azure")?;
                let resp = ensure_ok_or_err(send_cancellable_until(cx.post("/documentintelligence/documentModels/prebuilt-layout:analyze?api-version=2024-11-30")?.try_header("Ocp-Apim-Subscription-Key", k)?.json(&json!({ "base64Source": b64() })), &cancel, cx.dl, cx.id).await?, &cancel, cx.dl).await?;
                let op = resp
                    .headers()
                    .get("operation-location")
                    .and_then(|v| v.to_str().ok())
                    .map(str::to_string)
                    .ok_or_else(|| je("Azure 缺少 Operation-Location 响应头"))?;
                cx.orig(
                    &op,
                    "Azure Operation-Location 与配置端点不同源，已阻止转发订阅密钥。",
                )?;
                cx.poll(
                    &op,
                    ("Ocp-Apim-Subscription-Key", k),
                    self.poll_interval.max(Duration::from_secs(1)),
                    &op,
                    |v| match sv(v, "status", "") {
                        "succeeded" => Ok(true),
                        "failed" => Err(re(
                            "failed",
                            sv(&v["error"], "message", "Azure 文档分析失败"),
                        )),
                        _ => Ok(false),
                    },
                )
                .await?
            }
        };
        norm(self.kind, cx.id, &bytes)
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
    fn cloud_ocr_keeps_reported_empty_pages_and_uses_original_page_indices() {
        let textin = json!({"result": {
            "pages": [{"page_id":1}, {"page_id":2}, {"page_id":3}],
            "detail": [{"page_id":3,"text":"third","position":[0.1,0.1,0.9,0.9]}]
        }});
        let azure = json!({"analyzeResult": {
            "pages": [{"pageNumber":1}, {"pageNumber":2}, {"pageNumber":3}],
            "paragraphs": [{"content":"third","boundingRegions":[
                {"pageNumber":3,"polygon":[0.1,0.1,0.9,0.1,0.9,0.9,0.1,0.9]}
            ]}]
        }});
        for doc in [
            normalize_textin_xparse("t", textin.to_string().as_bytes()).unwrap(),
            normalize_azure_v4("a", azure.to_string().as_bytes()).unwrap(),
        ] {
            let pages: Vec<_> = doc
                .pages
                .iter()
                .map(|p| (p.page_idx, p.blocks.len()))
                .collect();
            assert_eq!(pages, [(0, 0), (1, 0), (2, 1)]);
            assert_eq!(doc.pages[2].blocks[0].page_idx, 2);
            assert_eq!(doc.pages[2].blocks[0].text, "third");
        }
    }

    #[test]
    fn reducto_uses_page_numbers_from_the_original_document() {
        let doc = normalize_reducto_parse("r", br#"{"result":{"chunks":[{"blocks":[
            {"type":"Text","content":"fourth","bbox":{"left":0.1,"top":0.1,"width":0.5,"height":0.1,"page":1,"original_page":4}},
            {"type":"Text","content":"fifth","bbox":{"left":0.1,"top":0.1,"width":0.5,"height":0.1,"page":5}}
        ]}]}}"#).unwrap();
        let indices: Vec<_> = doc
            .pages
            .iter()
            .map(|p| (p.page_idx, p.blocks[0].page_idx))
            .collect();
        assert_eq!(indices, [(3, 3), (4, 4)]);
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

        let lred = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let ared = lred.local_addr().unwrap();
        tokio::spawn(async move {
            let (mut s, _) = lred.accept().await.unwrap();
            let _ = s.read(&mut [0u8; 4096]).await;
            let body = r#"{"result":{"type":"url","url":"https://evil.example.com/reducto.json"}}"#;
            let resp = format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
            let _ = s.write_all(resp.as_bytes()).await;
        });
        let red = StructuredDocApiDriver::new(
            StructuredOcrKind::Reducto,
            format!("http://{ared}"),
            Some("secret".into()),
            None,
        );
        assert!(
            matches!(red.parse(OcrRequest::pdf("d", "a.pdf", b"%PDF".to_vec()), &http, CancellationToken::new()).await, Err(OcrError::RemoteApi { ref code, .. }) if code == "origin_mismatch")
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

//! MinerU 4.5.6 local/cloud driver, hardened ZIP extraction, and `docvortex.middle 2.0 / 2.1` parser.

use std::collections::HashMap;
use std::io::{Cursor, Read};
use std::path::{Component, Path};
use std::time::Duration;

use async_trait::async_trait;
use reqwest::Method;
use serde_json::{json, Value};
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;
use zip::ZipArchive;

use crate::core::http::{HttpClient, HttpRequest};
use crate::core::types::{
    BlockType, InlineSpan, NormalizedRect, ParseMode, ParseTier, ParsedDocument, ParsedPage,
};
use crate::providers::ocr::{
    make_block, parse_block_type, poll_until_ready, same_origin, send_and_read_ok_until,
    send_json_until, strip_html_tags, DocumentParser, OcrError, OcrRequest, PollOutcome,
    MAX_HTTP_JSON_BYTES, MAX_HTTP_ZIP_BYTES, MAX_ZIP_ENTRIES, MAX_ZIP_ENTRY_BYTES,
    MAX_ZIP_TOTAL_BYTES,
};

const MINERU_CANCEL_TIMEOUT: Duration = Duration::from_secs(4);
const BODY_KINDS: [&str; 5] = [
    "table_body",
    "image_body",
    "chart_body",
    "code_body",
    "algorithm_body",
];

#[derive(Debug, Clone)]
pub struct ExtractedMinerUZip {
    pub middle_json: Vec<u8>,
    pub markdown: Option<String>,
    pub images: HashMap<String, Vec<u8>>,
}

pub fn validate_mineru_filename(f: &str) -> Result<(), OcrError> {
    let bad = f.is_empty()
        || matches!(f, "." | "..")
        || f.chars().count() > 1024
        || f.chars()
            .any(|c| matches!(c, '/' | '\\' | ':') || c.is_control());
    if bad {
        return Err(OcrError::InvalidInput(format!("非法文件名: {f:?}")));
    }
    Ok(())
}

pub fn extract_mineru_zip(zip_bytes: &[u8]) -> Result<ExtractedMinerUZip, OcrError> {
    let ze = |e: zip::result::ZipError| OcrError::Zip(e.to_string());
    let mut ar = ZipArchive::new(Cursor::new(zip_bytes)).map_err(ze)?;
    if ar.len() > MAX_ZIP_ENTRIES {
        return Err(OcrError::Zip(format!("ZIP 条目超上限 ({MAX_ZIP_ENTRIES})")));
    }
    let (mut middle, mut markdown, mut images, mut total) = (None, None, HashMap::new(), 0_u64);
    for i in 0..ar.len() {
        let entry = ar.by_index(i).map_err(ze)?;
        let n = entry.name().map_err(ze)?.into_owned();
        if n.is_empty()
            || n.starts_with('/')
            || n.contains(['\\', '\0'])
            || Path::new(&n)
                .components()
                .any(|c| !matches!(c, Component::Normal(_) | Component::CurDir))
        {
            return Err(OcrError::Zip(format!("非法 ZIP 路径: {n}")));
        }
        if entry.is_symlink() || entry.unix_mode().is_some_and(|m| m & 0o170000 == 0o120000) {
            return Err(OcrError::Zip(format!("非法 ZIP 符号链接: {n}")));
        }
        if entry.is_dir() {
            continue;
        }
        if entry.size() > MAX_ZIP_ENTRY_BYTES {
            return Err(OcrError::Zip(format!("ZIP 单文件超上限: {n}")));
        }
        let mut buf = vec![];
        entry
            .take(MAX_ZIP_ENTRY_BYTES + 1)
            .read_to_end(&mut buf)
            .map_err(|e| OcrError::Zip(e.to_string()))?;
        if buf.len() as u64 > MAX_ZIP_ENTRY_BYTES {
            return Err(OcrError::Zip(format!("ZIP 解压字节超上限: {n}")));
        }
        total = total.saturating_add(buf.len() as u64);
        if total > MAX_ZIP_TOTAL_BYTES {
            return Err(OcrError::Zip(format!(
                "ZIP 总字节超上限 ({MAX_ZIP_TOTAL_BYTES})"
            )));
        }
        match n.strip_prefix("./").unwrap_or(&n) {
            "middle_json.json" if middle.is_some() => {
                return Err(OcrError::Zip("重复根目录 middle_json.json".into()))
            }
            "middle_json.json" => middle = Some(buf),
            "markdown.md" => markdown = Some(String::from_utf8_lossy(&buf).into_owned()),
            k if k.starts_with("images/") => {
                images.insert(k.into(), buf);
            }
            _ => {}
        }
    }
    Ok(ExtractedMinerUZip {
        middle_json: middle.ok_or_else(|| OcrError::Zip("ZIP 缺少 middle_json.json".into()))?,
        markdown,
        images,
    })
}

fn arr(v: &Value) -> &[Value] {
    v.as_array().map_or(&[], Vec::as_slice)
}
fn push_sep(dst: &mut String, s: &str) {
    if !s.is_empty() {
        if !dst.is_empty() && !dst.ends_with('\n') {
            dst.push('\n');
        }
        dst.push_str(s);
    }
}
fn bbox_to_rect(v: &Value) -> Result<NormalizedRect, OcrError> {
    let seq = v
        .as_array()
        .ok_or_else(|| OcrError::Bbox("bbox 坐标非数字".into()))?;
    if seq.len() != 4 {
        return Err(OcrError::Bbox(format!("bbox 长度异常: {}", seq.len())));
    }
    let mut a = [0.0_f32; 4];
    for (slot, x) in a.iter_mut().zip(seq) {
        *slot = x
            .as_f64()
            .ok_or_else(|| OcrError::Bbox("bbox 坐标非数字".into()))? as f32;
    }
    NormalizedRect::clamped(a[0], a[1], a[2], a[3]).map_err(|e| OcrError::Bbox(e.to_string()))
}
fn parse_content(v: &Value) -> (Vec<InlineSpan>, String) {
    match v {
        Value::String(s) => (
            vec![InlineSpan::Text {
                content: s.clone(),
                styles: vec![],
            }],
            s.clone(),
        ),
        Value::Array(a) => parse_spans(a),
        _ => (vec![], String::new()),
    }
}
fn parse_spans(items: &[Value]) -> (Vec<InlineSpan>, String) {
    let (mut spans, mut text) = (Vec::with_capacity(items.len()), String::new());
    for it in items {
        let cv = &it["content"];
        match it["type"].as_str().unwrap_or("text") {
            "text" => match cv {
                Value::String(c) => {
                    let styles = arr(&it["styles"])
                        .iter()
                        .filter_map(|s| s.as_str().map(str::to_string))
                        .collect();
                    text.push_str(c);
                    spans.push(InlineSpan::Text {
                        content: c.clone(),
                        styles,
                    });
                }
                Value::Array(_) => {
                    let (cs, ct) = parse_content(cv);
                    push_sep(&mut text, &ct);
                    spans.extend(cs);
                }
                _ => {}
            },
            "equation_inline" => {
                let c = cv.as_str().unwrap_or("").to_string();
                text.extend(["$", c.as_str(), "$"]);
                spans.push(InlineSpan::EquationInline { content: c });
            }
            "code_inline" => {
                let c = cv.as_str().unwrap_or("").to_string();
                text.push_str(&c);
                spans.push(InlineSpan::CodeInline { content: c });
            }
            "hyperlink" => {
                let (content, ct) = parse_content(cv);
                text.push_str(&ct);
                spans.push(InlineSpan::Hyperlink {
                    url: it["url"].as_str().unwrap_or("").into(),
                    content,
                });
            }
            _ if !cv.is_null() => {
                let (cs, ct) = parse_content(cv);
                push_sep(&mut text, &ct);
                spans.extend(cs);
            }
            _ => {}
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
            (l, t, r, bt) = (l.min(u), t.min(v), r.max(u), bt.max(v));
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
fn parse_mat3(val: &Value) -> Option<[[f64; 3]; 3]> {
    let (rows, mut m) = (val.as_array().filter(|r| r.len() == 3)?, [[0.0; 3]; 3]);
    for (r, rv) in rows.iter().enumerate() {
        let cs = rv.as_array().filter(|c| c.len() == 3)?;
        for (c, v) in cs.iter().enumerate() {
            m[r][c] = v.as_f64().filter(|x| x.is_finite())?;
        }
    }
    Some(m)
}

pub fn parse_docvortex_middle_json(
    doc_id: &str,
    engine_id: &str,
    bytes: &[u8],
) -> Result<ParsedDocument, OcrError> {
    let root: Value = serde_json::from_slice(bytes).map_err(|e| OcrError::Json(e.to_string()))?;
    let (schema, ver) = (
        root["schema"].as_str().unwrap_or("docvortex.middle"),
        root["schema_version"].as_str().unwrap_or("2.0"),
    );
    let (is_v21, ext, mext) = (
        ver == "2.1",
        &root["extensions"],
        &root["extensions"]["mineru"],
    );
    let tier = mext["effort"]
        .as_str()
        .or_else(|| mext["tier"].as_str())
        .and_then(ParseTier::from_mineru_wire)
        .unwrap_or(ParseTier::Standard);
    let mode = match mext["parse_mode"].as_str() {
        Some("txt") => ParseMode::Txt,
        Some("ocr") => ParseMode::Ocr,
        _ => ParseMode::Auto,
    };
    type PageMeta = (Option<f32>, Option<f32>, HashMap<u32, f32>);
    let layout: HashMap<u32, PageMeta> = arr(&ext["docvortex_layout"]["pages"])
        .iter()
        .map(|lp| {
            let rots = lp["image_rotations"]
                .as_object()
                .into_iter()
                .flatten()
                .filter_map(|(k, v)| Some((k.parse().ok()?, v.as_f64()? as f32)))
                .collect();
            (
                lp["page_idx"].as_u64().unwrap_or(0) as u32,
                (
                    lp["width_pt"].as_f64().map(|x| x as f32),
                    lp["height_pt"].as_f64().map(|x| x as f32),
                    rots,
                ),
            )
        })
        .collect();
    let xforms: HashMap<u32, [[f64; 3]; 3]> = ext["mineru_source_transforms"]
        .as_object()
        .into_iter()
        .flatten()
        .filter_map(|(k, v)| Some((k.parse().ok()?, parse_mat3(v)?)))
        .collect();
    let raw_pages = root["pages"]
        .as_array()
        .ok_or_else(|| OcrError::Json("middle_json 缺少 pages 数组".into()))?;
    let mut pages = Vec::with_capacity(raw_pages.len());
    for rp in raw_pages {
        let pidx = rp["page_idx"].as_u64().unwrap_or(0) as u32;
        let (meta, xf, mut blocks) = (layout.get(&pidx), xforms.get(&pidx), vec![]);
        for (pos, rb) in arr(&rp["blocks"]).iter().enumerate() {
            let (bt, idx, cv) = (
                parse_block_type(rb["type"].as_str().unwrap_or("text")),
                rb["index"].as_u64().unwrap_or(pos as u64) as u32,
                &rb["content"],
            );
            let body_bb = is_v21
                .then(|| {
                    arr(cv).iter().find_map(|s| {
                        BODY_KINDS
                            .contains(&s["type"].as_str().unwrap_or(""))
                            .then(|| s.get("bbox"))
                            .flatten()
                    })
                })
                .flatten();
            let raw_bb = bbox_to_rect(
                body_bb
                    .or_else(|| rb.get("bbox"))
                    .ok_or_else(|| OcrError::Bbox("block 缺少 bbox 字段".into()))?,
            )?;
            let bbox = xf
                .and_then(|m| apply_source_transform_bbox(raw_bb, m))
                .unwrap_or(raw_bb);
            let (mut img, mut html, mut latex, mut text, mut spans) = (
                rb["image_path"].as_str().map(str::to_string),
                None,
                None,
                String::new(),
                vec![],
            );
            match bt {
                BlockType::Equation => {
                    if let Some(s) = cv.as_str().filter(|s| !s.is_empty()) {
                        (latex, text) = (Some(s.into()), s.into());
                    }
                }
                BlockType::Table | BlockType::Image | BlockType::Chart | BlockType::Code => {
                    match cv {
                        Value::Array(subs) => {
                            for sub in subs {
                                if BODY_KINDS.contains(&sub["type"].as_str().unwrap_or("")) {
                                    if img.is_none() {
                                        img = sub["image_path"].as_str().map(str::to_string);
                                    }
                                    if let Some(h) = sub["content"].as_str() {
                                        if text.is_empty() {
                                            text = strip_html_tags(h);
                                        }
                                        html = Some(h.into());
                                    }
                                } else if let Some(s) = sub["content"].as_str() {
                                    push_sep(&mut text, s);
                                } else if let Some(sp) = sub["content"].as_array() {
                                    let (ss, st) = parse_spans(sp);
                                    spans.extend(ss);
                                    push_sep(&mut text, &st);
                                }
                            }
                        }
                        Value::String(s) => (text, html) = (strip_html_tags(s), Some(s.clone())),
                        _ => {}
                    }
                }
                _ => match cv {
                    Value::Array(a) => (spans, text) = parse_spans(a),
                    Value::String(s) => text = s.clone(),
                    _ => {}
                },
            }
            let mut blk = make_block(doc_id, pidx, idx, bt, bbox, text, false);
            (
                blk.content_html,
                blk.latex,
                blk.image_path,
                blk.level,
                blk.rotation_deg,
                blk.spans,
            ) = (
                html,
                latex,
                img,
                rb["level"].as_u64().map(|l| l as u8),
                meta.and_then(|e| e.2.get(&idx).copied()).unwrap_or(0.0),
                spans,
            );
            blocks.push(blk);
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
    pub fn local(u: impl Into<String>, key: Option<String>) -> Self {
        Self {
            driver_id: "mineru_local".into(),
            base_url: u.into().trim_end_matches('/').into(),
            api_key: key,
            cloud_mode: false,
            poll_interval: Duration::from_millis(15),
            timeout: Duration::from_secs(300),
        }
    }
    pub fn cloud(key: impl Into<String>) -> Self {
        Self {
            driver_id: "mineru_cloud".into(),
            base_url: "https://mineru.net/api/v4".into(),
            api_key: Some(key.into()),
            cloud_mode: true,
            poll_interval: Duration::from_millis(500),
            timeout: Duration::from_secs(600),
        }
    }
    fn auth(&self, r: HttpRequest) -> HttpRequest {
        match self
            .api_key
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(k) => r.bearer_auth(k),
            None => r,
        }
    }
    fn auth_same(&self, url: &str, r: HttpRequest) -> HttpRequest {
        if same_origin(&self.base_url, url) {
            self.auth(r)
        } else {
            r
        }
    }
    pub fn format_contiguous_page_range(pages: &[u32]) -> Option<String> {
        let mut s = pages.to_vec();
        s.sort_unstable();
        s.dedup();
        let (&first, rest) = s.split_first()?;
        let (mut ranges, mut lo, mut hi) = (vec![], first, first);
        let fmt = |a: u32, b: u32| {
            if a == b {
                format!("{}", a + 1)
            } else {
                format!("{}-{}", a + 1, b + 1)
            }
        };
        for &p in rest {
            if p == hi + 1 {
                hi = p;
            } else {
                ranges.push(fmt(lo, hi));
                (lo, hi) = (p, p);
            }
        }
        ranges.push(fmt(lo, hi));
        Some(ranges.join(","))
    }
    pub async fn cancel_task(&self, tid: &str, http: &HttpClient) -> Result<(), OcrError> {
        let req = self.auth(http.request(
            Method::POST,
            &format!("{}/tasks/{tid}/cancel", self.base_url),
        )?);
        send_and_read_ok_until(
            req,
            MAX_HTTP_JSON_BYTES,
            &CancellationToken::new(),
            Instant::now() + MINERU_CANCEL_TIMEOUT,
            tid,
        )
        .await
        .map(|_| ())
    }
    pub async fn parse_with_assets(
        &self,
        req: OcrRequest,
        http: &HttpClient,
        cancel: CancellationToken,
    ) -> Result<(ParsedDocument, ExtractedMinerUZip), OcrError> {
        let dl = Instant::now() + self.timeout;
        let (zurl, lbl, auth_z) = if self.cloud_mode {
            self.submit_cloud(&req, http, &cancel, dl).await?
        } else {
            self.submit_local(&req, http, &cancel, dl).await?
        };
        let g = http.request(Method::GET, &zurl)?;
        let ex = extract_mineru_zip(
            &send_and_read_ok_until(
                if auth_z { self.auth_same(&zurl, g) } else { g },
                MAX_HTTP_ZIP_BYTES,
                &cancel,
                dl,
                &lbl,
            )
            .await?,
        )?;
        Ok((
            parse_docvortex_middle_json(&req.doc_id, &self.driver_id, &ex.middle_json)?,
            ex,
        ))
    }
    async fn json(
        &self,
        http: &HttpClient,
        url: &str,
        body: Option<&Value>,
        c: &CancellationToken,
        dl: Instant,
        lbl: &str,
    ) -> Result<Value, OcrError> {
        let mut r = http.request(
            if body.is_some() {
                Method::POST
            } else {
                Method::GET
            },
            url,
        )?;
        if let Some(b) = body {
            r = r.json(b);
        }
        send_json_until(self.auth(r), c, dl, lbl).await
    }
    async fn submit_local(
        &self,
        req: &OcrRequest,
        http: &HttpClient,
        c: &CancellationToken,
        dl: Instant,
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
        let mut body = json!({ "tier": req.tier.mineru_tier(), "ocr_mode": match req.parse_mode { ParseMode::Auto => "auto", ParseMode::Txt => "txt", ParseMode::Ocr => "ocr" }, "output_formats": ["default"] });
        if !pr.is_empty() {
            body["page_range"] = json!(pr);
            fe["page_range"] = json!(pr);
        }
        body["files"] = json!([fe]);
        let cr = self
            .json(
                http,
                &format!("{}/tasks", self.base_url),
                Some(&body),
                c,
                dl,
                &req.doc_id,
            )
            .await?;
        let tid = cr["task_id"]
            .as_str()
            .ok_or_else(|| OcrError::Json("POST /v1/tasks 缺少 task_id".into()))?
            .to_string();
        let f0 = arr(&cr["files"])
            .first()
            .ok_or_else(|| OcrError::Json("POST /v1/tasks 缺少 files[0]".into()))?;
        let fid = f0["file_id"]
            .as_str()
            .ok_or_else(|| OcrError::Json("files[0] 缺少 file_id".into()))?
            .to_string();
        let up = f0["upload"]["url"].as_str().map_or_else(
            || format!("{}/tasks/{tid}/uploads/{fid}", self.base_url),
            str::to_string,
        );
        let put = self.auth_same(
            &up,
            http.request(Method::PUT, &up)?
                .try_header("Content-Type", "application/octet-stream")?
                .body(req.file_bytes.as_ref().clone()),
        );
        send_and_read_ok_until(put, MAX_HTTP_JSON_BYTES, c, dl, &tid).await?;
        let purl = format!("{}/tasks/{tid}", self.base_url);
        let url = poll_until_ready(
            self.poll_interval,
            Duration::from_millis(100),
            dl,
            &tid,
            c,
            || async {
                let d = self.json(http, &purl, None, c, dl, &tid).await?;
                match d["status"].as_str().unwrap_or("") {
                    "completed" | "partial" => Ok(PollOutcome::Ready(
                        d["files"][0]["result_url"].as_str().map_or_else(
                            || format!("{}/files/{fid}/content", self.base_url),
                            |s| {
                                if s.starts_with("http://") || s.starts_with("https://") {
                                    s.into()
                                } else {
                                    format!(
                                        "{}{s}",
                                        self.base_url.strip_suffix("/v1").unwrap_or(&self.base_url)
                                    )
                                }
                            },
                        ),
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
                let _ = self.cancel_task(&tid, http).await;
            },
        )
        .await?;
        Ok((url, tid, true))
    }
    async fn submit_cloud(
        &self,
        req: &OcrRequest,
        http: &HttpClient,
        c: &CancellationToken,
        dl: Instant,
    ) -> Result<(String, String, bool), OcrError> {
        let body = json!({ "model_version": req.model_override.as_deref().unwrap_or("vlm"), "enable_formula": true, "enable_table": true, "files": [{ "name": req.file_name, "is_ocr": req.parse_mode == ParseMode::Ocr, "page_ranges": req.page_range }] });
        let val = self
            .json(
                http,
                &format!("{}/file-urls/batch", self.base_url),
                Some(&body),
                c,
                dl,
                &req.doc_id,
            )
            .await?;
        let code = val
            .get("code")
            .map(|x| x.as_str().map_or_else(|| x.to_string(), str::to_string))
            .unwrap_or_default();
        if code != "0" {
            let msg = match code.as_str() {
                "A0211" => "JWT 令牌无效或已过期",
                "-60002" => "不支持的文件格式",
                "-60005" => "文件大小超过 200 MB 上限",
                "-60006" => "文档页数超过服务端上限",
                _ => val["msg"].as_str().unwrap_or("云端错误"),
            };
            return Err(OcrError::RemoteApi {
                code,
                message: msg.into(),
            });
        }
        let bid = val["data"]["batch_id"]
            .as_str()
            .ok_or_else(|| OcrError::Json("缺少 data.batch_id".into()))?
            .to_string();
        let pre = val["data"]["file_urls"][0]
            .as_str()
            .ok_or_else(|| OcrError::Json("缺少 data.file_urls[0]".into()))?
            .to_string();
        send_and_read_ok_until(
            http.request(Method::PUT, &pre)?
                .body(req.file_bytes.as_ref().clone()),
            MAX_HTTP_JSON_BYTES,
            c,
            dl,
            &bid,
        )
        .await?;
        let purl = format!("{}/extract-results/batch/{bid}", self.base_url);
        let zurl = poll_until_ready(
            self.poll_interval,
            self.poll_interval,
            dl,
            &bid,
            c,
            || async {
                let pv = self.json(http, &purl, None, c, dl, &bid).await?;
                let e = arr(&pv["data"]["extract_result"])
                    .first()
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
        Ok((zurl, bid, false))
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

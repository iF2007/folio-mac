//! Extensible Local & Remote VLM OCR framework (`VlmOcrProfile` + `VlmOcrDriver`)
//! with native OvisOCR 3.0 (`ATH-MaaS/OvisOCR3`) structured & markdown parsers.

use std::time::Duration;

use async_trait::async_trait;
use base64::Engine as _;
use reqwest::Method;
use serde::Deserialize;
use serde_json::{json, Value};
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use crate::core::http::HttpClient;
use crate::core::types::{
    BlockType, DocumentBlock, NormalizedRect, ParseMode, ParseTier, ParsedDocument, ParsedPage,
};
use crate::providers::llm::{
    strip_sse_data_prefix, ChatMessage, ChatRequest, LlmGateway, SseLineReader, SseReadError,
};
use crate::providers::ocr::{
    apply_source_transform_bbox, ensure_ok_or_err, is_placeholder_rect, make_block,
    parse_block_type, read_bounded_body, send_cancellable_until, DocumentParser, OcrError,
    OcrRequest, MAX_HTTP_JSON_BYTES,
};

pub const OVIS_OCR3_DOCUMENT_STRUCTURED_PROMPT: &str = r#"Analyze the document structure and extract text content. Return a single JSON array in natural reading order.

Each element follows this schema:
`{"bbox": [x_min, y_min, x_max, y_max], "category": "string", "content": "string"}`

Rules:
1. The bbox coordinates are integers scaled to [0, 1000).
2. The category is exactly one of:
["abstract", "algorithm", "aside_text", "chart", "content", "display_formula", "doc_title", "figure_title", "footer", "footer_image", "footnote", "formula_number", "header", "header_image", "image", "inline_formula", "number", "paragraph_title", "reference_content", "seal", "table", "text", "vertical_text", "vision_footnote"].
3. The content formatting depends on category:
- For "footer_image", "header_image", "image", or "chart": write as an HTML image tag <img src="images/bbox_{x_min}_{y_min}_{x_max}_{y_max}.jpg" />.
- For "display_formula" or "inline_formula": write in LaTeX.
- For "table": write as a standard HTML `<table>...</table>`.
- Otherwise: write in Markdown.
4. Output must be strictly valid JSON. Properly escape quotes and special characters inside content."#;

pub const OVIS_OCR3_DOCUMENT_MARKDOWN_PROMPT: &str = "Extract all readable content from the image in natural human reading order and output the result as a single Markdown document. For charts or images, represent them using an HTML image tag: <img src=\"images/bbox_{left}_{top}_{right}_{bottom}.jpg\" />, where left, top, right, bottom are bounding box coordinates scaled to [0, 1000). Format formulas as LaTeX. Format tables as HTML: <table>...</table>. Transcribe all other text as standard Markdown. Preserve the original text without translation or paraphrasing.";

pub const OVIS_OCR3_FORMULA_RECOGNITION_PROMPT: &str = "Recognize and transcribe every mathematical expression in the image as LaTeX. Directly output the formula content.\n\nRules:\n1. Preserve every visible symbol, operator, delimiter, superscript, subscript, accent, matrix row, alignment, and line break without translation, paraphrasing, correction, completion, or omission.\n2. Wrap each standalone or display expression as `$$ ... $$`.\n3. If multiple standalone expressions are visible, output one `$$ ... $$` block per expression in natural reading order, separated by a single line break.\n4. Use one decoded backslash for a LaTeX command and two decoded backslashes for a LaTeX row break. JSON serialization may escape these backslashes on disk, but the decoded target must retain valid LaTeX semantics.\n5. Output formula content only. Do not output prose, explanations, translations, Markdown code fences, HTML, document-level table markup, or JSON.";

pub const OVIS_OCR3_REGION_OCR_PROMPT: &str = "Transcribe all readable text in the specified image region. Directly output the content.\nTarget region: {target_region}\n\nRules:\n1. Read only the visible text inside the target region.\n2. Preserve the original text exactly without translation, paraphrasing, correction, completion, or omission.\n3. Follow the natural human reading order within the target region.\n4. Output plain text only. Use spaces and line breaks only where needed to preserve text separation and reading order.\n5. Do not output the target region, bounding boxes, coordinates, category labels, Markdown formatting, HTML, JSON, explanations, or code fences.";

pub const OVIS_OCR3_DOCUMENT_LAYOUT_PROMPT: &str = "Analyze the document structure and return a single JSON array in natural reading order.\n\nEach element follows this schema:\n`{\"bbox\": [x_min, y_min, x_max, y_max], \"category\": \"string\"}`\n\nRules:\n1. The bbox coordinates are integers scaled to [0, 1000).\n2. The category is exactly one of:\n[\"abstract\", \"algorithm\", \"aside_text\", \"chart\", \"content\", \"display_formula\", \"doc_title\", \"figure_title\", \"footer\", \"footer_image\", \"footnote\", \"formula_number\", \"header\", \"header_image\", \"image\", \"inline_formula\", \"number\", \"paragraph_title\", \"reference_content\", \"seal\", \"table\", \"text\", \"vertical_text\", \"vision_footnote\"].";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RegionTask<'a> {
    Formula,
    Table,
    Region(&'a str),
}

impl<'a> RegionTask<'a> {
    pub fn from_hint(hint: &'a str) -> Self {
        match hint.trim().to_ascii_lowercase().as_str() {
            "formula" | "equation" | "math" => Self::Formula,
            "table" => Self::Table,
            _ => Self::Region(hint.trim()),
        }
    }

    pub fn prompt_and_max_tokens(self) -> (String, u32) {
        match self {
            Self::Formula => (OVIS_OCR3_FORMULA_RECOGNITION_PROMPT.to_string(), 256),
            Self::Table => (
                OVIS_OCR3_REGION_OCR_PROMPT.replace("{target_region}", "table"),
                512,
            ),
            Self::Region(target) => {
                let label = if target.is_empty() {
                    "text block"
                } else {
                    target
                };
                (
                    OVIS_OCR3_REGION_OCR_PROMPT.replace("{target_region}", label),
                    512,
                )
            }
        }
    }
}

const GENERIC_VISION_OCR_PROMPT: &str = "提取页面中的文字、标题、表格和 LaTeX 公式。输出 JSON 数组，每项包含 {\"type\":\"text|equation|table|paragraph_title\",\"bbox\":[x0,y0,x1,y1],\"text\":\"...\",\"latex\":null}，bbox 归一化到 [0,1] 左上角原点。仅输出 JSON。";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VlmOutputFormat {
    OvisStructuredJson,
    OvisMarkdown,
    GenericVisionJson,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VlmOcrProfile {
    pub id: &'static str,
    pub schema_version: &'static str,
    pub model_hub_id: &'static str,
    pub default_model_id: &'static str,
    pub prompt_structured: &'static str,
    pub prompt_markdown: Option<&'static str>,
    pub output_format: VlmOutputFormat,
    pub default_dpi: u32,
    pub max_edge_px: u32,
    pub min_image_tokens: u32,
    pub max_image_tokens: u32,
    pub default_parallel: u32,
    pub ctx_size: u32,
    pub disable_thinking: bool,
    pub default_port: u16,
    pub estimated_memory_mb: u32,
}

macro_rules! vlm_profile {
    ($name:ident => $id:literal, $sv:literal, $hub:literal, $def:literal, $ps:expr, $pm:expr, $fmt:expr, $dpi:expr, $edge:expr, $mint:expr, $maxt:expr, $par:expr, $ctx:expr, $dt:expr, $port:expr, $mem:expr) => {
        pub const $name: VlmOcrProfile = VlmOcrProfile {
            id: $id,
            schema_version: $sv,
            model_hub_id: $hub,
            default_model_id: $def,
            prompt_structured: $ps,
            prompt_markdown: $pm,
            output_format: $fmt,
            default_dpi: $dpi,
            max_edge_px: $edge,
            min_image_tokens: $mint,
            max_image_tokens: $maxt,
            default_parallel: $par,
            ctx_size: $ctx,
            disable_thinking: $dt,
            default_port: $port,
            estimated_memory_mb: $mem,
        };
    };
}
vlm_profile!(OVIS_OCR3_PROFILE => "ovis_ocr3", "ovisocr-3.0", "OvisOCR3-GGUF", "OvisOCR3-Q4_K_M", OVIS_OCR3_DOCUMENT_STRUCTURED_PROMPT, Some(OVIS_OCR3_DOCUMENT_MARKDOWN_PROMPT), VlmOutputFormat::OvisStructuredJson, 120, 1536, 32, 1024, 6, 12_288, true, 47140, 1_260);
vlm_profile!(PADDLEOCR_VL_18_PROFILE => "paddleocr_vl_18", "paddleocr-vl-1.8", "PaddleOCR-VL-1.8-GGUF", "PaddleOCR-VL-1.8-Q4_K_M", OVIS_OCR3_DOCUMENT_STRUCTURED_PROMPT, Some(OVIS_OCR3_DOCUMENT_MARKDOWN_PROMPT), VlmOutputFormat::OvisMarkdown, 144, 1536, 32, 1024, 4, 8_192, true, 47140, 1_450);
vlm_profile!(GENERIC_VISION_PROFILE => "vision_llm", "vision-llm-ocr-1.0", "", "vision-ocr", GENERIC_VISION_OCR_PROMPT, None, VlmOutputFormat::GenericVisionJson, 144, 1536, 0, 0, 1, 8192, false, 47140, 0);

pub fn vlm_ocr_profile(id: &str) -> Option<&'static VlmOcrProfile> {
    match id.trim().to_ascii_lowercase().as_str() {
        "ovis_ocr3" | "ovisocr3" => Some(&OVIS_OCR3_PROFILE),
        "paddleocr_vl_18" | "paddleocr-vl-1.8" => Some(&PADDLEOCR_VL_18_PROFILE),
        "vision_llm" | "generic_vision" => Some(&GENERIC_VISION_PROFILE),
        _ => None,
    }
}

enum VlmTransport {
    OpenAiEndpoint {
        base_url: String,
        api_key: Option<String>,
        timeout: Duration,
    },
    Gateway(Box<dyn LlmGateway>),
}

pub struct VlmOcrDriver {
    pub profile: VlmOcrProfile,
    pub model: String,
    pub engine_id: String,
    pub force_markdown_mode: Option<bool>,
    pub auto_crop_margins: bool,
    transport: VlmTransport,
}

const SSE_REPEAT_MIN_BYTES: usize = 384;
const SSE_REPEAT_CHECK_STEP: usize = 64;

fn ceil_char(s: &str, mut i: usize) -> usize {
    while i < s.len() && !s.is_char_boundary(i) {
        i += 1;
    }
    i
}
fn trim_tail_repeat(
    text: &str,
    min_pat_chars: usize,
    max_pat_bytes: usize,
    min_reps: usize,
    min_total: usize,
) -> Option<String> {
    let (b, n) = (text.as_bytes(), text.len());
    if n < min_total {
        return None;
    }
    for pat in min_pat_chars..=(n / min_reps).min(max_pat_bytes) {
        let tail = &b[n - pat..];
        let (mut count, mut start) = (1usize, n - pat);
        while start >= pat && &b[start - pat..start] == tail {
            start -= pat;
            count += 1;
        }
        if count >= min_reps && pat * count >= min_total {
            while start > 0 && b[start - 1] == b[start + pat - 1] {
                start -= 1;
            }
            let (cs, end) = (
                ceil_char(text, start),
                ceil_char(text, (start + pat).min(n)),
            );
            if cs < end && text[cs..end].chars().count() >= min_pat_chars {
                return Some(text[..end].trim_end().into());
            }
        }
    }
    None
}
fn index_blocks(blks: &mut [DocumentBlock]) {
    for (i, b) in blks.iter_mut().enumerate() {
        b.index = i as u32;
    }
}
fn trim_sse(s: &str) -> Option<String> {
    trim_tail_repeat(s, 24, 512, 5, 120)
}
fn trim_sse_loop(s: &str) -> Option<String> {
    (s.len() >= SSE_REPEAT_MIN_BYTES)
        .then(|| trim_sse(s))
        .flatten()
}
pub fn clean_truncated_repeats(text: &str) -> String {
    trim_tail_repeat(text, 4, 600, 3, 24).unwrap_or_else(|| text.into())
}

fn crop_rect_matrix(r: [f32; 4]) -> Option<[[f64; 3]; 3]> {
    if !r.iter().all(|v| v.is_finite()) {
        return None;
    }
    let [x0, y0, x1, y1] = r.map(f64::from);
    (x1 > x0 && y1 > y0).then_some([[x1 - x0, 0.0, x0], [0.0, y1 - y0, y0], [0.0, 0.0, 1.0]])
}
fn consume_sse_data(payload: &str, accum: &mut String) -> Result<bool, OcrError> {
    let p = payload.trim();
    if p.is_empty() {
        return Ok(false);
    }
    if p == "[DONE]" {
        return Ok(true);
    }
    let val: Value = serde_json::from_str(p).map_err(|e| OcrError::Json(e.to_string()))?;
    if let Some(d) = val["choices"][0]["delta"]["content"].as_str() {
        accum.push_str(d);
    }
    Ok(false)
}
async fn read_sse_stream_with_repeat_abort(
    resp: reqwest::Response,
    cancel: &CancellationToken,
    dl: Instant,
    label: &str,
) -> Result<String, OcrError> {
    let mut reader = SseLineReader::new(resp.bytes_stream());
    let (mut accum, mut last_check) = (String::new(), 0usize);
    while let Some(frame) = tokio::time::timeout_at(dl, reader.next_frame(cancel))
        .await
        .map_err(|_| OcrError::Timeout(label.into()))?
        .map_err(|e| match e {
            SseReadError::Canceled => OcrError::Canceled,
            SseReadError::Stream(m) => OcrError::InvalidInput(m),
        })?
    {
        if (accum.len() as u64).saturating_add(frame.data.len() as u64) > MAX_HTTP_JSON_BYTES {
            return Err(OcrError::InvalidInput("SSE 响应超过上限".into()));
        }
        if consume_sse_data(&frame.data, &mut accum)? {
            break;
        }
        if accum.len() >= SSE_REPEAT_MIN_BYTES
            && accum.len().saturating_sub(last_check) >= SSE_REPEAT_CHECK_STEP
        {
            last_check = accum.len();
            if let Some(t) = trim_sse_loop(&accum) {
                return Ok(t);
            }
        }
    }
    Ok(trim_sse_loop(&accum).unwrap_or(accum))
}

impl VlmOcrDriver {
    pub fn local_endpoint(
        profile: VlmOcrProfile,
        base_url: impl Into<String>,
        model: impl Into<String>,
        api_key: Option<String>,
    ) -> Self {
        Self {
            engine_id: profile.id.into(),
            profile,
            model: model.into(),
            force_markdown_mode: None,
            auto_crop_margins: true,
            transport: VlmTransport::OpenAiEndpoint {
                base_url: base_url.into().trim_end_matches('/').into(),
                api_key,
                timeout: Duration::from_secs(180),
            },
        }
    }
    pub fn from_gateway(
        profile: VlmOcrProfile,
        gateway: Box<dyn LlmGateway>,
        model: impl Into<String>,
        engine_id: impl Into<String>,
    ) -> Self {
        Self {
            profile,
            model: model.into(),
            engine_id: engine_id.into(),
            force_markdown_mode: None,
            auto_crop_margins: true,
            transport: VlmTransport::Gateway(gateway),
        }
    }
    #[allow(clippy::too_many_arguments)]
    async fn send_vlm_chat(
        &self,
        doc_id: &str,
        model: &str,
        prompt: &str,
        media_type: &str,
        b64: String,
        max_tokens: u32,
        http: &HttpClient,
        cancel: CancellationToken,
    ) -> Result<String, OcrError> {
        match &self.transport {
            VlmTransport::OpenAiEndpoint {
                base_url,
                api_key,
                timeout,
            } => {
                // Text prompt BEFORE image_url + cache_prompt lets llama-server reuse KV prefix.
                let mut body = json!({
                    "model": model, "temperature": 0.0, "max_tokens": max_tokens, "cache_prompt": true, "stream": true,
                    "messages": [{ "role": "user", "content": [
                        { "type": "text", "text": prompt },
                        { "type": "image_url", "image_url": { "url": format!("data:{media_type};base64,{b64}") } }
                    ] }]
                });
                if self.profile.disable_thinking {
                    body["chat_template_kwargs"] = json!({ "enable_thinking": false });
                }
                let mut req = http
                    .request(Method::POST, &format!("{base_url}/chat/completions"))?
                    .json(&body);
                if let Some(k) = api_key.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                    req = req.bearer_auth(k);
                }
                let dl = Instant::now() + *timeout;
                let resp = ensure_ok_or_err(
                    send_cancellable_until(req, &cancel, dl, doc_id).await?,
                    &cancel,
                    dl,
                )
                .await?;
                if resp
                    .headers()
                    .get(reqwest::header::CONTENT_TYPE)
                    .and_then(|v| v.to_str().ok())
                    .is_some_and(|ct| ct.to_ascii_lowercase().contains("text/event-stream"))
                {
                    return read_sse_stream_with_repeat_abort(resp, &cancel, dl, doc_id).await;
                }
                let bytes = tokio::time::timeout_at(
                    dl,
                    read_bounded_body(resp, MAX_HTTP_JSON_BYTES, &cancel),
                )
                .await
                .map_err(|_| OcrError::Timeout(doc_id.into()))??;
                if bytes.starts_with(b"data:") {
                    let mut accum = String::new();
                    for line in String::from_utf8_lossy(&bytes).lines() {
                        if let Some(p) = strip_sse_data_prefix(line.trim_end()) {
                            if consume_sse_data(p, &mut accum)? {
                                break;
                            }
                        }
                    }
                    return Ok(trim_sse(&accum).unwrap_or(accum));
                }
                let v: Value =
                    serde_json::from_slice(&bytes).map_err(|e| OcrError::Json(e.to_string()))?;
                Ok(v["choices"][0]["message"]["content"]
                    .as_str()
                    .unwrap_or("")
                    .into())
            }
            VlmTransport::Gateway(gw) => {
                let mut req = ChatRequest::simple(
                    model,
                    vec![ChatMessage::user_with_image(prompt, media_type, b64)],
                );
                (req.temperature, req.max_tokens) = (Some(0.0), Some(max_tokens));
                gw.complete(req, http, cancel)
                    .await
                    .map(|r| r.content)
                    .map_err(|e| OcrError::RemoteApi {
                        code: "vision_llm".into(),
                        message: e.to_string(),
                    })
            }
        }
    }
    pub async fn parse_page_image(
        &self,
        req: OcrRequest,
        http: &HttpClient,
        cancel: CancellationToken,
        pre_cropped: Option<[f32; 4]>,
        skip_visual_bbox: bool,
    ) -> Result<ParsedDocument, OcrError> {
        let orig_media = validate_vlm_image_mime(&req)?;
        let use_md = self.profile.prompt_markdown.is_some()
            && self
                .force_markdown_mode
                .unwrap_or(!matches!(req.tier, ParseTier::Advanced));
        let (prompt, max_tokens) = if use_md {
            (
                self.profile
                    .prompt_markdown
                    .unwrap_or(self.profile.prompt_structured),
                2048,
            )
        } else {
            (self.profile.prompt_structured, 4096)
        };
        let _ = skip_visual_bbox;
        let (send_bytes, send_media) = (req.file_bytes.as_slice(), orig_media);
        let b64 = base64::engine::general_purpose::STANDARD.encode(send_bytes);
        let model = req
            .model_override
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(&self.model);
        let raw = self
            .send_vlm_chat(
                &req.doc_id,
                model,
                prompt,
                send_media,
                b64,
                max_tokens,
                http,
                cancel,
            )
            .await?;
        let mut blocks = match (self.profile.output_format, use_md) {
            (VlmOutputFormat::OvisStructuredJson, true) | (VlmOutputFormat::OvisMarkdown, _) => {
                parse_ovis_markdown_blocks(&req.doc_id, 0, &raw)
            }
            (fmt, _) => {
                if fmt == VlmOutputFormat::OvisStructuredJson {
                    parse_ovis_structured_blocks(&req.doc_id, 0, &raw)
                } else {
                    parse_generic_vision_blocks(&req.doc_id, 0, &raw)
                }
            }
        };
        if let Some(m) = pre_cropped.and_then(crop_rect_matrix) {
            for b in blocks.iter_mut().filter(|b| !is_placeholder_rect(b.bbox)) {
                b.bbox = apply_source_transform_bbox(b.bbox, &m).unwrap_or(b.bbox);
            }
        }
        index_blocks(&mut blocks);
        Ok(ParsedDocument {
            schema_version: self.profile.schema_version.into(),
            doc_id: req.doc_id,
            tier: req.tier,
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
    pub async fn parse_region_crop(
        &self,
        jpeg_bytes: Vec<u8>,
        region_hint: &str,
        http: &HttpClient,
        cancel: CancellationToken,
    ) -> Result<Vec<DocumentBlock>, OcrError> {
        if jpeg_bytes.is_empty() {
            return Err(OcrError::InvalidInput("区域图像内容为空".into()));
        }
        let task = RegionTask::from_hint(region_hint);
        let (prompt, max_tokens) = task.prompt_and_max_tokens();
        let (doc_id, b64) = (
            format!("region-{region_hint}"),
            base64::engine::general_purpose::STANDARD.encode(&jpeg_bytes),
        );
        let raw = self
            .send_vlm_chat(
                &doc_id,
                &self.model,
                &prompt,
                "image/jpeg",
                b64,
                max_tokens,
                http,
                cancel,
            )
            .await?;
        let mut blocks = parse_ovis_markdown_blocks(&doc_id, 0, &raw);
        index_blocks(&mut blocks);
        Ok(blocks)
    }
}

pub(crate) fn validate_vlm_image_mime(req: &OcrRequest) -> Result<&'static str, OcrError> {
    if req.file_bytes.is_empty() {
        return Err(OcrError::InvalidInput("输入图像内容为空".into()));
    }
    let (mime, ext) = (
        req.mime_type.trim().to_ascii_lowercase(),
        req.file_name
            .rsplit('.')
            .next()
            .unwrap_or("")
            .to_ascii_lowercase(),
    );
    if mime == "application/pdf"
        || (mime.is_empty() && ext == "pdf")
        || req.file_bytes.starts_with(b"%PDF-")
    {
        return Err(OcrError::InvalidInput(
            "VLM OCR 需要先将 PDF 页面渲染为图像".into(),
        ));
    }
    match (mime.as_str(), ext.as_str()) {
        ("image/jpeg" | "image/jpg", _) | ("" | "application/octet-stream", "jpg" | "jpeg") => {
            Ok("image/jpeg")
        }
        ("image/png", _) | ("" | "application/octet-stream", "png") => Ok("image/png"),
        ("image/webp", _) | ("" | "application/octet-stream", "webp") => Ok("image/webp"),
        _ => Err(OcrError::InvalidInput(format!(
            "VLM OCR 仅支持 JPEG/PNG/WebP 图像: {} ({mime})",
            req.file_name
        ))),
    }
}

#[async_trait]
impl DocumentParser for VlmOcrDriver {
    fn id(&self) -> &str {
        &self.engine_id
    }
    async fn parse(
        &self,
        req: OcrRequest,
        http: &HttpClient,
        cancel: CancellationToken,
    ) -> Result<ParsedDocument, OcrError> {
        self.parse_page_image(req, http, cancel, None, false).await
    }
}

fn strip_think_and_fences(raw: &str) -> &str {
    let mut s = raw.trim();
    if s.starts_with("<think>") {
        if let Some((_, after)) = s.split_once("</think>") {
            s = after.trim();
        }
    }
    if let Some(body) = s
        .strip_prefix("```")
        .and_then(|a| a.strip_suffix("```"))
        .and_then(|i| i.split_once('\n').map(|(_, r)| r))
    {
        s = body.trim();
    }
    s
}
fn strip_heading_prefix(text: &str) -> (String, Option<u8>) {
    let t = text.trim();
    let h = t.bytes().take_while(|&b| b == b'#').count();
    if (1..=6).contains(&h) && t.as_bytes().get(h) == Some(&b' ') {
        (t[h + 1..].trim().into(), Some(h as u8))
    } else {
        (t.into(), None)
    }
}
fn strip_latex_delimiters(expr: &str) -> String {
    let s = expr.trim();
    for (o, c) in [("$$", "$$"), ("\\[", "\\]"), ("$", "$")] {
        if let Some(inner) = s.strip_prefix(o).and_then(|r| r.strip_suffix(c)) {
            if !inner.is_empty() || o.len() > 1 {
                return inner.trim().into();
            }
        }
    }
    s.into()
}

#[derive(Deserialize)]
struct OvisRawBlock {
    #[serde(default)]
    bbox: Option<Vec<f64>>,
    #[serde(default)]
    category: Option<String>,
    #[serde(default)]
    content: Option<String>,
}

fn scale_ovis_bbox(raw: Option<&[f64]>) -> NormalizedRect {
    let axis = |a: f64, b: f64| {
        let (mut lo, mut hi) = ((a / 1000.0).clamp(0.0, 1.0), (b / 1000.0).clamp(0.0, 1.0));
        if lo > hi {
            std::mem::swap(&mut lo, &mut hi);
        }
        if hi <= lo {
            hi = (lo + 0.001).min(1.0);
        }
        if hi <= lo {
            lo = (hi - 0.001).max(0.0);
        }
        (lo as f32, hi as f32)
    };
    if let Some(v) = raw.filter(|v| v.len() == 4 && v.iter().all(|x| x.is_finite())) {
        let ((x0, x1), (y0, y1)) = (axis(v[0], v[2]), axis(v[1], v[3]));
        if let Ok(r) = NormalizedRect::clamped(x0, y0, x1, y1) {
            return r;
        }
    }
    NormalizedRect::new(0.01, 0.01, 0.99, 0.99).unwrap()
}

pub fn parse_ovis_structured_blocks(doc_id: &str, page_idx: u32, raw: &str) -> Vec<DocumentBlock> {
    let cleaned = strip_think_and_fences(raw);
    let parsed: Option<Vec<OvisRawBlock>> = serde_json::from_str(cleaned).ok().or_else(|| {
        let (s, e) = (cleaned.find('[')?, cleaned.rfind(']')?);
        (e > s).then(|| serde_json::from_str(&cleaned[s..=e]).ok())?
    });
    let Some(items) = parsed else {
        return parse_ovis_markdown_blocks(doc_id, page_idx, raw);
    };
    items
        .into_iter()
        .enumerate()
        .map(|(i, it)| {
            let bt = parse_block_type(
                &it.category
                    .as_deref()
                    .unwrap_or("text")
                    .trim()
                    .to_ascii_lowercase(),
            );
            let (bbox, content) = (
                scale_ovis_bbox(it.bbox.as_deref()),
                it.content.unwrap_or_default(),
            );
            let (txt, html, lvl) = match bt {
                BlockType::Equation => (strip_latex_delimiters(&content), true, None),
                BlockType::Table => (content, true, None),
                BlockType::Image | BlockType::Chart => (String::new(), false, None),
                BlockType::DocTitle | BlockType::ParagraphTitle => {
                    let (t, l) = strip_heading_prefix(&content);
                    (t, false, l)
                }
                _ => (content.trim().into(), false, None),
            };
            let mut blk = make_block(doc_id, page_idx, i as u32, bt, bbox, txt, html);
            (blk.level, blk.image_path) = (lvl, None);
            blk
        })
        .collect()
}

fn find_html_table_open(lower: &str) -> Option<usize> {
    let mut from = 0;
    while let Some(rel) = lower[from..].find("<table") {
        let pos = from + rel;
        if lower
            .as_bytes()
            .get(pos + 6)
            .is_some_and(|&b| b == b'>' || b.is_ascii_whitespace())
        {
            return Some(pos);
        }
        from = pos + 6;
    }
    None
}
fn parse_img_bbox_line(line: &str) -> Option<NormalizedRect> {
    if !(line.starts_with("<img ") && line.ends_with('>') && line.contains("bbox_")) {
        return None;
    }
    let after = line.split_once("bbox_")?.1;
    let end = after
        .find(|c: char| !c.is_ascii_digit() && c != '_')
        .unwrap_or(after.len());
    let nums: Vec<f64> = after[..end]
        .split('_')
        .filter_map(|n| n.parse().ok())
        .collect();
    (nums.len() == 4).then(|| scale_ovis_bbox(Some(&nums)))
}

pub fn parse_ovis_markdown_blocks(doc_id: &str, page_idx: u32, raw: &str) -> Vec<DocumentBlock> {
    let cleaned = clean_truncated_repeats(strip_think_and_fences(raw));
    let (lower, def, mut blocks) = (
        cleaned.to_ascii_lowercase(),
        NormalizedRect::new(0.05, 0.05, 0.95, 0.95).unwrap(),
        Vec::new(),
    );
    let push = |blks: &mut Vec<DocumentBlock>, bt, bbox, txt: String, html, lvl| {
        let mut b = make_block(doc_id, page_idx, blks.len() as u32, bt, bbox, txt, html);
        b.level = lvl;
        blks.push(b);
    };
    let flush = |chunk: &str, blocks: &mut Vec<DocumentBlock>| {
        let mut prose = Vec::<&str>::new();
        let flush_prose = |buf: &mut Vec<&str>, blks: &mut Vec<DocumentBlock>| {
            let t = buf.join("\n");
            buf.clear();
            let t = t.trim();
            if !t.is_empty() {
                push(blks, BlockType::Text, def, t.into(), false, None);
            }
        };
        for line in chunk.lines().map(str::trim) {
            if line.is_empty() {
                flush_prose(&mut prose, blocks);
            } else if let Some(bbox) = parse_img_bbox_line(line) {
                flush_prose(&mut prose, blocks);
                push(blocks, BlockType::Image, bbox, String::new(), false, None);
            } else if let (t, Some(lvl)) = strip_heading_prefix(line) {
                flush_prose(&mut prose, blocks);
                if !t.is_empty() {
                    push(
                        blocks,
                        if lvl == 1 {
                            BlockType::DocTitle
                        } else {
                            BlockType::ParagraphTitle
                        },
                        def,
                        t,
                        false,
                        Some(lvl),
                    );
                }
            } else {
                prose.push(line);
            }
        }
        flush_prose(&mut prose, blocks);
    };
    let mut off = 0;
    while off < cleaned.len() {
        let (rest, rlow) = (&cleaned[off..], &lower[off..]);
        let Some((pos, close, is_tbl)) = [
            find_html_table_open(rlow).map(|i| (i, "</table>", true)),
            rest.find("$$").map(|i| (i, "$$", false)),
            rest.find("\\[").map(|i| (i, "\\]", false)),
        ]
        .into_iter()
        .flatten()
        .min_by_key(|&(i, _, _)| i) else {
            flush(rest, &mut blocks);
            break;
        };
        if pos > 0 {
            flush(&rest[..pos], &mut blocks);
        }
        let (abs, from) = (off + pos, off + pos + if is_tbl { 0 } else { 2 });
        let Some(rel_end) = (if is_tbl {
            &lower[from..]
        } else {
            &cleaned[from..]
        })
        .find(close) else {
            flush(&cleaned[abs..], &mut blocks);
            break;
        };
        let end = from + rel_end + close.len();
        let (bt, txt) = if is_tbl {
            (BlockType::Table, cleaned[abs..end].trim())
        } else {
            (BlockType::Equation, cleaned[from..from + rel_end].trim())
        };
        if is_tbl || !txt.is_empty() {
            push(&mut blocks, bt, def, txt.into(), true, None);
        }
        off = end;
    }
    blocks
}

fn parse_generic_vision_blocks(doc_id: &str, page_idx: u32, raw: &str) -> Vec<DocumentBlock> {
    let def = NormalizedRect::new(0.05, 0.05, 0.95, 0.95).unwrap();
    if let Ok(arr) = serde_json::from_str::<Vec<Value>>(strip_think_and_fences(raw)) {
        let blocks: Vec<DocumentBlock> = arr
            .iter()
            .enumerate()
            .filter_map(|(i, it)| {
                let (text, latex) = (
                    it["text"].as_str().unwrap_or("").to_string(),
                    it["latex"].as_str().map(str::to_string),
                );
                if text.is_empty() && latex.is_none() {
                    return None;
                }
                let bbox = it["bbox"]
                    .as_array()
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
                    .unwrap_or(def);
                let mut b = make_block(
                    doc_id,
                    page_idx,
                    i as u32,
                    parse_block_type(it["type"].as_str().unwrap_or("text")),
                    bbox,
                    text,
                    false,
                );
                (b.id, b.latex) = (format!("{doc_id}-vocr-{page_idx}-{i}"), latex);
                Some(b)
            })
            .collect();
        if !blocks.is_empty() {
            return blocks;
        }
    }
    let mut b = make_block(
        doc_id,
        page_idx,
        0,
        BlockType::Text,
        def,
        raw.trim().into(),
        false,
    );
    b.id = format!("{doc_id}-vocr-{page_idx}-0");
    vec![b]
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicBool;
    use std::sync::Arc;

    #[test]
    fn ovis_structured_parses_all_24_categories_clamps_bboxes_and_cleans_latex() {
        let all_cats = [
            ("doc_title", "# Main Title", BlockType::DocTitle),
            ("paragraph_title", "## Section 1", BlockType::ParagraphTitle),
            ("display_formula", "$$E = mc^2$$", BlockType::Equation),
            ("inline_formula", "$a^2 + b^2$", BlockType::Equation),
            (
                "table",
                "<table><tr><td>A</td><td>B</td></tr></table>",
                BlockType::Table,
            ),
            (
                "image",
                "<img src=\"images/bbox_10_20_300_400.jpg\" />",
                BlockType::Image,
            ),
            (
                "header_image",
                "<img src=\"images/bbox_0_0_100_50.jpg\" />",
                BlockType::Image,
            ),
            (
                "footer_image",
                "<img src=\"images/bbox_0_950_100_999.jpg\" />",
                BlockType::Image,
            ),
            ("seal", "Official Seal", BlockType::Image),
            (
                "chart",
                "<img src=\"images/bbox_50_50_500_500.jpg\" />",
                BlockType::Chart,
            ),
            ("figure_title", "Fig 1.", BlockType::ImageCaption),
            ("header", "Running Header", BlockType::Header),
            ("footer", "Running Footer", BlockType::Footer),
            ("number", "12", BlockType::PageNumber),
            ("footnote", "Note 1", BlockType::PageFootnote),
            ("vision_footnote", "Note 2", BlockType::PageFootnote),
            ("aside_text", "Margin note", BlockType::AsideText),
            ("algorithm", "for i in range(n):", BlockType::Code),
            ("reference_content", "[1] Doe et al.", BlockType::RefText),
            ("text", "Body paragraph.", BlockType::Text),
            ("abstract", "Abstract body.", BlockType::Text),
            ("content", "TOC entry.", BlockType::Text),
            ("vertical_text", "Vertical line.", BlockType::Text),
            ("formula_number", "(1)", BlockType::Text),
        ];
        assert_eq!(all_cats.len(), 24);
        let items: Vec<Value> = all_cats
            .iter()
            .enumerate()
            .map(|(i, (cat, content, _))| json!({ "bbox": [10, i * 35, 990, i * 35 + 30], "category": cat, "content": content }))
            .collect();
        let raw = format!(
            "<think>internal reasoning</think>\n```json\n{}\n```",
            serde_json::to_string(&items).unwrap()
        );
        let blocks = parse_ovis_structured_blocks("doc1", 0, &raw);
        assert_eq!(blocks.len(), 24);
        for ((_, _, expected_bt), blk) in all_cats.iter().zip(&blocks) {
            assert_eq!(blk.block_type, *expected_bt);
            assert!(blk.image_path.is_none());
            assert!(blk.bbox.x0 >= 0.0 && blk.bbox.x1 <= 1.0 && blk.bbox.x1 > blk.bbox.x0);
            assert!(blk.bbox.y0 >= 0.0 && blk.bbox.y1 <= 1.0 && blk.bbox.y1 > blk.bbox.y0);
        }
        assert_eq!(blocks[0].text, "Main Title");
        assert_eq!(blocks[0].level, Some(1));
        assert_eq!(blocks[1].text, "Section 1");
        assert_eq!(blocks[1].level, Some(2));
        assert_eq!(blocks[2].latex.as_deref(), Some("E = mc^2"));
        assert_eq!(blocks[3].latex.as_deref(), Some("a^2 + b^2"));
        assert_eq!(blocks[4].text, "A B");
        assert!(blocks[4]
            .content_html
            .as_deref()
            .unwrap()
            .contains("<table>"));
    }

    #[test]
    fn ovis_structured_falls_back_to_markdown_on_malformed_json() {
        let malformed = "# Fallback Title\n\nSome prose.\n\n$$\\alpha + \\beta$$\n\n<table><tr><td>Cell</td></tr></table>";
        let blocks = parse_ovis_structured_blocks("d-fb", 0, malformed);
        assert_eq!(blocks.len(), 4);
        assert_eq!(blocks[0].block_type, BlockType::DocTitle);
        assert_eq!(blocks[0].text, "Fallback Title");
        assert_eq!(blocks[1].block_type, BlockType::Text);
        assert_eq!(blocks[2].block_type, BlockType::Equation);
        assert_eq!(blocks[2].latex.as_deref(), Some("\\alpha + \\beta"));
        assert_eq!(blocks[3].block_type, BlockType::Table);
        assert_eq!(blocks[3].text, "Cell");
    }

    #[test]
    fn clean_truncated_repeats_trims_tail_loops_and_preserves_normal_text() {
        let looped = format!("Intro text. {}", "repeat-tail-".repeat(8));
        assert_eq!(clean_truncated_repeats(&looped), "Intro text. repeat-tail-");
        let normal = "Normal academic prose without endless decoder repetition.";
        assert_eq!(clean_truncated_repeats(normal), normal);
    }

    #[tokio::test]
    async fn vlm_driver_rejects_pdf_and_supports_profile_registry() {
        assert_eq!(vlm_ocr_profile("ovis_ocr3").unwrap().default_port, 47140);
        assert!(vlm_ocr_profile("unknown_model").is_none());
        let http = HttpClient::new(Arc::new(AtomicBool::new(true))).unwrap();
        let drv = VlmOcrDriver::local_endpoint(
            OVIS_OCR3_PROFILE,
            "http://127.0.0.1:47140/v1",
            "OvisOCR3-Q4_K_M",
            None,
        );
        let err = drv
            .parse(
                OcrRequest::pdf("d1", "paper.pdf", b"%PDF-1.4 raw".to_vec()),
                &http,
                CancellationToken::new(),
            )
            .await
            .unwrap_err();
        assert!(matches!(err, OcrError::InvalidInput(_)));
    }

    #[tokio::test]
    async fn vlm_driver_tier_adaptive_prompt_and_openai_payload_contract() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let captured = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let cap_bg = Arc::clone(&captured);

        let srv = tokio::spawn(async move {
            for idx in 0..2 {
                let (mut sock, _) = listener.accept().await.unwrap();
                let (mut buf, mut tmp, mut cl, mut he) = (Vec::new(), [0u8; 4096], None, None);
                loop {
                    let n = sock.read(&mut tmp).await.unwrap();
                    if n == 0 {
                        break;
                    }
                    buf.extend_from_slice(&tmp[..n]);
                    if he.is_none() {
                        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                            he = Some(pos + 4);
                            for line in String::from_utf8_lossy(&buf[..pos]).lines() {
                                if let Some((k, v)) = line.split_once(':') {
                                    if k.eq_ignore_ascii_case("content-length") {
                                        cl = v.trim().parse::<usize>().ok();
                                    }
                                }
                            }
                        }
                    }
                    if he.zip(cl).is_some_and(|(h, c)| buf.len() >= h + c) {
                        break;
                    }
                }
                cap_bg
                    .lock()
                    .unwrap()
                    .push(String::from_utf8_lossy(&buf[he.unwrap_or(0)..]).into_owned());
                let resp_content = if idx == 0 {
                    r##"[{"bbox":[100,100,900,200],"category":"doc_title","content":"# Ovis Title"},{"bbox":[100,250,900,350],"category":"display_formula","content":"$$x^2 + y^2 = z^2$$"}]"##
                } else {
                    "# Fast Heading\n\nBody paragraph.\n\n<table><tr><td>C1</td><td>C2</td></tr></table>\n\n<img src=\"images/bbox_200_500_600_750.jpg\" />"
                };
                let body =
                    json!({ "choices": [{ "message": { "content": resp_content } }] }).to_string();
                let resp = format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
                sock.write_all(resp.as_bytes()).await.unwrap();
            }
        });

        let http = HttpClient::new(Arc::new(AtomicBool::new(true))).unwrap();
        let drv = VlmOcrDriver::local_endpoint(
            OVIS_OCR3_PROFILE,
            format!("http://{addr}/v1"),
            "OvisOCR3-Q4_K_M",
            None,
        );
        let mk_req = |tier| OcrRequest {
            doc_id: "d-ovis".into(),
            file_name: "page.jpg".into(),
            file_bytes: Arc::new(vec![0xFF, 0xD8, 0xFF, 0xD9]),
            mime_type: "image/jpeg".into(),
            tier,
            parse_mode: ParseMode::Ocr,
            page_range: None,
            dpi: None,
            model_override: None,
            version_override: None,
        };

        let doc_adv = drv
            .parse(mk_req(ParseTier::Advanced), &http, CancellationToken::new())
            .await
            .unwrap();
        assert_eq!(doc_adv.pages[0].blocks.len(), 2);
        assert_eq!(doc_adv.pages[0].blocks[0].block_type, BlockType::DocTitle);
        assert_eq!(doc_adv.pages[0].blocks[0].text, "Ovis Title");
        assert_eq!(
            doc_adv.pages[0].blocks[1].latex.as_deref(),
            Some("x^2 + y^2 = z^2")
        );

        let doc_std = drv
            .parse_page_image(
                mk_req(ParseTier::Standard),
                &http,
                CancellationToken::new(),
                Some([0.2, 0.1, 0.8, 0.9]),
                true,
            )
            .await
            .unwrap();
        let blocks = &doc_std.pages[0].blocks;
        assert_eq!(blocks.len(), 4);
        assert_eq!(blocks[2].block_type, BlockType::Table);
        assert_eq!(blocks[2].text, "C1 C2");
        let placeholder = NormalizedRect::new(0.05, 0.05, 0.95, 0.95).unwrap();
        assert!(blocks[..3].iter().all(|block| block.bbox == placeholder));
        let image = &blocks[3];
        assert_eq!(image.block_type, BlockType::Image);
        assert!((image.bbox.x0 - 0.32).abs() < 1e-6);
        assert!((image.bbox.y0 - 0.50).abs() < 1e-6);
        assert!((image.bbox.x1 - 0.56).abs() < 1e-6);
        assert!((image.bbox.y1 - 0.70).abs() < 1e-6);

        srv.await.unwrap();
        let reqs = captured.lock().unwrap();
        let r0: Value = serde_json::from_str(&reqs[0]).unwrap();
        let r1: Value = serde_json::from_str(&reqs[1]).unwrap();
        assert_eq!(r0["temperature"], 0.0);
        assert_eq!(r0["max_tokens"], 4096);
        assert_eq!(r1["max_tokens"], 2048);
        assert_eq!(r0["cache_prompt"], true);
        assert_eq!(r0["stream"], true);
        assert_eq!(r1["cache_prompt"], true);
        assert_eq!(r1["stream"], true);
        assert_eq!(r0["chat_template_kwargs"]["enable_thinking"], false);
        assert_eq!(r0["messages"][0]["content"][0]["type"], "text");
        assert_eq!(r0["messages"][0]["content"][1]["type"], "image_url");
        assert!(r0["messages"][0]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("single JSON array"));
        assert!(r1["messages"][0]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("single Markdown document"));
    }

    #[tokio::test]
    async fn sse_streaming_early_aborts_repetition_loop_and_region_crop_uses_1024_tokens() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let captured = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let aborted_early = Arc::new(AtomicBool::new(false));
        let cap_bg = Arc::clone(&captured);
        let abort_bg = Arc::clone(&aborted_early);

        let srv = tokio::spawn(async move {
            let (mut s0, _) = listener.accept().await.unwrap();
            let _ = s0.read(&mut [0u8; 4096]).await;
            let _ = s0.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n").await;
            let intro = "Header line.\n\n".to_string()
                + &"The quick brown fox jumps over the lazy dog while scanning clean prose. "
                    .repeat(4);
            let ev_intro = format!(
                "data: {}\n\n",
                json!({ "choices": [{ "delta": { "content": intro } }] })
            );
            let _ = s0.write_all(ev_intro.as_bytes()).await;
            let pat = "repeat-loop-pattern-01234567";
            let mut broke = false;
            for _ in 0..80 {
                let ev = format!(
                    "data: {}\n\n",
                    json!({ "choices": [{ "delta": { "content": pat } }] })
                );
                if s0.write_all(ev.as_bytes()).await.is_err() {
                    broke = true;
                    break;
                }
                tokio::time::sleep(Duration::from_millis(8)).await;
            }
            if broke {
                abort_bg.store(true, std::sync::atomic::Ordering::SeqCst);
            }
            drop(s0);

            let (mut s1, _) = listener.accept().await.unwrap();
            let (mut buf, mut tmp, mut cl, mut he) = (Vec::new(), [0u8; 4096], None, None);
            loop {
                let n = s1.read(&mut tmp).await.unwrap();
                if n == 0 {
                    break;
                }
                buf.extend_from_slice(&tmp[..n]);
                if he.is_none() {
                    if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                        he = Some(pos + 4);
                        for line in String::from_utf8_lossy(&buf[..pos]).lines() {
                            if let Some((k, v)) = line.split_once(':') {
                                if k.eq_ignore_ascii_case("content-length") {
                                    cl = v.trim().parse::<usize>().ok();
                                }
                            }
                        }
                    }
                }
                if he.zip(cl).is_some_and(|(h, c)| buf.len() >= h + c) {
                    break;
                }
            }
            cap_bg
                .lock()
                .unwrap()
                .push(String::from_utf8_lossy(&buf[he.unwrap_or(0)..]).into_owned());
            let _ = s1.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\ndata: {\"choices\":[{\"delta\":{\"content\":\"<table><tr><td>\"}}]}\n\ndata: {\"choices\":[{\"delta\":{\"content\":\"OK</td></tr></table>\"}}]}\n\ndata: [DONE]\n\n").await;
            drop(s1);

            let (mut s2, _) = listener.accept().await.unwrap();
            let _ = s2.read(&mut [0u8; 4096]).await;
            let body = json!({ "choices": [{ "message": { "content": "<img src=\"images/bbox_0_0_500_500.jpg\" />\n\nBody" } }] }).to_string();
            let _ = s2.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).as_bytes()).await;
        });

        let http = HttpClient::new(Arc::new(AtomicBool::new(true))).unwrap();
        let drv = VlmOcrDriver::local_endpoint(
            OVIS_OCR3_PROFILE,
            format!("http://{addr}/v1"),
            "OvisOCR3-Q4_K_M",
            None,
        );
        let req0 = OcrRequest {
            doc_id: "d-sse".into(),
            file_name: "p.jpg".into(),
            file_bytes: Arc::new(vec![0xFF, 0xD8, 0xFF, 0xD9]),
            mime_type: "image/jpeg".into(),
            tier: ParseTier::Standard,
            parse_mode: ParseMode::Ocr,
            page_range: None,
            dpi: None,
            model_override: None,
            version_override: None,
        };
        let doc_loop = drv
            .parse_page_image(req0.clone(), &http, CancellationToken::new(), None, true)
            .await
            .unwrap();
        let blocks = &doc_loop.pages[0].blocks;
        assert_eq!(
            blocks.len(),
            2,
            "expected header + trimmed body block: {blocks:?}"
        );
        assert_eq!(blocks[0].text, "Header line.");
        let txt = &blocks[1].text;
        assert!(
            txt.matches("repeat-loop-pattern-01234567").count() == 1,
            "expected trimmed single copy, got: {txt:?}"
        );

        let reg_blocks = drv
            .parse_region_crop(
                vec![0xFF, 0xD8, 0xFF, 0xD9],
                "table",
                &http,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(reg_blocks.len(), 1);
        assert_eq!(reg_blocks[0].block_type, BlockType::Table);
        assert_eq!(reg_blocks[0].text, "OK");

        let pre_doc = drv
            .parse_page_image(
                req0,
                &http,
                CancellationToken::new(),
                Some([0.2, 0.1, 0.8, 0.9]),
                true,
            )
            .await
            .unwrap();
        let img_bb = pre_doc.pages[0].blocks[0].bbox;
        assert!((img_bb.x0 - 0.2).abs() < 1e-3 && (img_bb.y0 - 0.1).abs() < 1e-3);
        assert!((img_bb.x1 - 0.5).abs() < 1e-3 && (img_bb.y1 - 0.5).abs() < 1e-3);

        srv.await.unwrap();
        assert!(
            aborted_early.load(std::sync::atomic::Ordering::SeqCst),
            "client must close SSE stream early on repetition loop"
        );
        let r1: Value = serde_json::from_str(&captured.lock().unwrap()[0]).unwrap();
        assert_eq!(r1["max_tokens"], 512);
        assert_eq!(r1["cache_prompt"], true);
        assert_eq!(r1["messages"][0]["content"][0]["type"], "text");
        let sent_prompt = r1["messages"][0]["content"][0]["text"].as_str().unwrap();
        assert!(sent_prompt.contains("Target region: table"));
        assert!(!sent_prompt.contains("{target_region}"));

        let (f_prompt, f_max) = RegionTask::from_hint("formula").prompt_and_max_tokens();
        assert_eq!(f_max, 256);
        assert_eq!(f_prompt, OVIS_OCR3_FORMULA_RECOGNITION_PROMPT);
        let (r_prompt, r_max) = RegionTask::from_hint("caption").prompt_and_max_tokens();
        assert_eq!(r_max, 512);
        assert!(r_prompt.contains("Target region: caption"));
        assert!(!r_prompt.contains("{target_region}"));
        assert_eq!(OVIS_OCR3_PROFILE.min_image_tokens, 32);
    }

    #[test]
    fn ovis_parser_regression_tests_cover_think_fences_blank_algorithm_inverted_table_and_lines() {
        let literal_think = r#"[{"bbox":[100,100,900,200],"category":"text","content":"The tag </think> appears in prose."}]"#;
        let blks = parse_ovis_structured_blocks("d-thk", 0, literal_think);
        assert_eq!(blks.len(), 1);
        assert_eq!(blks[0].text, "The tag </think> appears in prose.");

        let unmatched = "Intro paragraph\n\n```rust\nlet x = 1;\n```";
        assert_eq!(strip_think_and_fences(unmatched), unmatched);

        assert!(parse_ovis_structured_blocks("d-blank", 0, "[]").is_empty());
        assert!(parse_ovis_structured_blocks("d-blank2", 0, "```json\n[]\n```").is_empty());

        let algo = r##"[{"bbox":[900,800,100,200],"category":"algorithm","content":"# Initialize loop\nfor i in range(n): pass"}]"##;
        let ab = parse_ovis_structured_blocks("d-algo", 0, algo);
        assert_eq!(ab.len(), 1);
        assert_eq!(ab[0].block_type, BlockType::Code);
        assert!(ab[0].text.starts_with("# Initialize loop"));
        assert!((ab[0].bbox.x0 - 0.1).abs() < 1e-4 && (ab[0].bbox.x1 - 0.9).abs() < 1e-4);
        assert!((ab[0].bbox.y0 - 0.2).abs() < 1e-4 && (ab[0].bbox.y1 - 0.8).abs() < 1e-4);

        let md = "# Top Heading\nBody line with <tablet> tag.\n<img src=\"images/bbox_100_300_500_700.jpg\" />\nAfter image.\n<img src=\"images/bbox_bad.jpg\" />\nStill kept.";
        let mb = parse_ovis_markdown_blocks("d-md", 0, md);
        assert_eq!(mb.len(), 4, "blocks: {mb:?}");
        assert_eq!(mb[0].block_type, BlockType::DocTitle);
        assert_eq!(mb[0].text, "Top Heading");
        assert_eq!(mb[1].block_type, BlockType::Text);
        assert!(mb[1].text.contains("<tablet>"));
        assert_eq!(mb[2].block_type, BlockType::Image);
        assert!((mb[2].bbox.x0 - 0.1).abs() < 1e-4 && (mb[2].bbox.y1 - 0.7).abs() < 1e-4);
        assert_eq!(mb[3].block_type, BlockType::Text);
        assert!(mb[3].text.contains("After image.") && mb[3].text.contains("Still kept."));

        assert_eq!(OVIS_OCR3_PROFILE.schema_version, "ovisocr-3.0");
        assert_eq!(GENERIC_VISION_PROFILE.schema_version, "vision-llm-ocr-1.0");
    }
}

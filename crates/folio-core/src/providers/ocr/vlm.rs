//! Extensible Local & Remote VLM OCR framework (`VlmOcrProfile` + `VlmOcrDriver`)
//! with native OvisOCR 3.0 (`ATH-MaaS/OvisOCR3`) structured & markdown parsers.

use async_trait::async_trait;
use base64::Engine as _;
use reqwest::Method;
use serde::Deserialize;
use serde_json::json;
use tokio_util::sync::CancellationToken;

use crate::core::http::HttpClient;
use crate::core::types::{
    BlockType, DocumentBlock, NormalizedRect, ParseMode, ParseTier, ParsedDocument, ParsedPage,
};
use crate::providers::llm::{ChatMessage, ChatRequest, LlmGateway};
use crate::providers::ocr::{
    apply_source_transform_bbox, auto_crop_image_margins,
    localize_markdown_blocks_from_image_bytes, make_block, parse_block_type, read_bounded_body,
    send_cancellable_until, DocumentParser, OcrError, OcrRequest, MAX_HTTP_JSON_BYTES,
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

const GENERIC_VISION_OCR_PROMPT: &str = "提取页面中的文字、标题、表格和 LaTeX 公式。输出 JSON 数组，每项包含 {\"type\":\"text|equation|table|paragraph_title\",\"bbox\":[x0,y0,x1,y1],\"text\":\"...\",\"latex\":null}，bbox 归一化到 [0,1] 左上角原点。仅输出 JSON。";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VlmOutputFormat {
    OvisStructuredJson,
    OvisMarkdown,
    GenericVisionJson,
}

/// Declarative descriptor for a local or remote VLM OCR engine.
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

pub const OVIS_OCR3_PROFILE: VlmOcrProfile = VlmOcrProfile {
    id: "ovis_ocr3",
    schema_version: "ovisocr-3.0",
    model_hub_id: "OvisOCR3-GGUF",
    default_model_id: "OvisOCR3-Q4_K_M",
    prompt_structured: OVIS_OCR3_DOCUMENT_STRUCTURED_PROMPT,
    prompt_markdown: Some(OVIS_OCR3_DOCUMENT_MARKDOWN_PROMPT),
    output_format: VlmOutputFormat::OvisStructuredJson,
    default_dpi: 120,
    max_edge_px: 1536,
    min_image_tokens: 256,
    max_image_tokens: 1024,
    default_parallel: 6,
    ctx_size: 12_288,
    disable_thinking: true,
    default_port: 18090,
    estimated_memory_mb: 1_260,
};

pub const GLM_OCR_PROFILE: VlmOcrProfile = VlmOcrProfile {
    id: "glm_ocr",
    schema_version: "glm-ocr-1.0",
    model_hub_id: "ggml-org/GLM-OCR-GGUF",
    default_model_id: "GLM-OCR-Q8_0",
    prompt_structured: GENERIC_VISION_OCR_PROMPT,
    prompt_markdown: None,
    output_format: VlmOutputFormat::GenericVisionJson,
    default_dpi: 144,
    max_edge_px: 1536,
    min_image_tokens: 256,
    max_image_tokens: 1024,
    default_parallel: 2,
    ctx_size: 8192,
    disable_thinking: true,
    default_port: 18091,
    estimated_memory_mb: 1_800,
};

pub const GENERIC_VISION_PROFILE: VlmOcrProfile = VlmOcrProfile {
    id: "vision_llm",
    schema_version: "vision-llm-ocr-1.0",
    model_hub_id: "",
    default_model_id: "vision-ocr",
    prompt_structured: GENERIC_VISION_OCR_PROMPT,
    prompt_markdown: None,
    output_format: VlmOutputFormat::GenericVisionJson,
    default_dpi: 144,
    max_edge_px: 1536,
    min_image_tokens: 0,
    max_image_tokens: 0,
    default_parallel: 1,
    ctx_size: 8192,
    disable_thinking: false,
    default_port: 18090,
    estimated_memory_mb: 0,
};

pub fn vlm_ocr_profile(id: &str) -> Option<&'static VlmOcrProfile> {
    match id.trim().to_ascii_lowercase().as_str() {
        "ovis_ocr3" | "ovisocr3" | "moomkzm9" => Some(&OVIS_OCR3_PROFILE),
        "glm_ocr" | "glm-ocr" => Some(&GLM_OCR_PROFILE),
        "vision_llm" | "generic_vision" => Some(&GENERIC_VISION_PROFILE),
        _ => None,
    }
}

enum VlmTransport {
    OpenAiEndpoint {
        base_url: String,
        api_key: Option<String>,
        timeout: std::time::Duration,
    },
    Gateway(Box<dyn LlmGateway>),
}

pub struct VlmOcrDriver {
    pub profile: VlmOcrProfile,
    pub model: String,
    pub engine_id: String,
    pub force_markdown_mode: Option<bool>,
    /// Auto-crop uniform whitespace margins (`>= 15%` area saved) before vision encoding
    /// and apply the exact inverse affine transform back to full-page `[0, 1]` coordinates.
    pub auto_crop_margins: bool,
    transport: VlmTransport,
}

const SSE_REPEAT_MIN_BYTES: usize = 384;
const SSE_REPEAT_CHECK_STEP: usize = 64;
const SSE_REPEAT_MIN_PATTERN: usize = 24;
const SSE_REPEAT_MIN_REPEATS: usize = 5;

/// Detect a runaway tail repetition loop (`>= 24`-byte pattern repeated `>= 5` consecutive
/// times at the end of `text`), back up to the true start of the loop, and return the
/// trimmed prefix keeping one clean copy.
fn detect_and_trim_tail_repeat(text: &str) -> Option<String> {
    let b = text.as_bytes();
    let n = b.len();
    if n < SSE_REPEAT_MIN_PATTERN * SSE_REPEAT_MIN_REPEATS {
        return None;
    }
    let max_pat = (n / SSE_REPEAT_MIN_REPEATS).min(512);
    for pat in SSE_REPEAT_MIN_PATTERN..=max_pat {
        let tail = &b[n - pat..];
        let (mut count, mut start) = (1usize, n - pat);
        while start >= pat && &b[start - pat..start] == tail {
            start -= pat;
            count += 1;
        }
        if count >= SSE_REPEAT_MIN_REPEATS {
            // Rewind to the earliest byte where the periodic pattern begins so a chunk cut
            // mid-pattern never truncates in the middle of a repeated token.
            while start > 0 && b[start - 1] == b[start + pat - 1] {
                start -= 1;
            }
            let mut end = (start + pat).min(n);
            while end < n && !text.is_char_boundary(end) {
                end += 1;
            }
            return Some(text[..end].trim_end().to_string());
        }
    }
    None
}

fn crop_rect_matrix(r: [f32; 4]) -> Option<[[f64; 3]; 3]> {
    if !r.iter().all(|v| v.is_finite()) {
        return None;
    }
    let [x0, y0, x1, y1] = r.map(f64::from);
    if x1 <= x0 || y1 <= y0 {
        return None;
    }
    Some([[x1 - x0, 0.0, x0], [0.0, y1 - y0, y0], [0.0, 0.0, 1.0]])
}

/// Process a single SSE line, appending delta content to `accum`. Returns `true` on `[DONE]`.
fn consume_sse_line(line: &str, accum: &mut String) -> Result<bool, OcrError> {
    let Some(rest) = line.strip_prefix("data:") else {
        return Ok(false);
    };
    let payload = rest.trim();
    if payload.is_empty() {
        return Ok(false);
    }
    if payload == "[DONE]" {
        return Ok(true);
    }
    let val: serde_json::Value =
        sonic_rs::from_str(payload).map_err(|e| OcrError::Json(e.to_string()))?;
    if let Some(delta) = val["choices"][0]["delta"]["content"].as_str() {
        accum.push_str(delta);
    }
    Ok(false)
}

async fn read_sse_stream_with_repeat_abort(
    mut resp: reqwest::Response,
    cancel: &CancellationToken,
    dl: tokio::time::Instant,
    label: &str,
) -> Result<String, OcrError> {
    let (mut line_buf, mut accum, mut last_check) = (Vec::<u8>::new(), String::new(), 0usize);
    let mut done = false;
    while !done {
        let next = tokio::time::timeout_at(dl, async {
            tokio::select! {
                _ = cancel.cancelled() => Err(OcrError::Canceled),
                c = resp.chunk() => Ok(c?),
            }
        })
        .await
        .map_err(|_| OcrError::Timeout(label.into()))??;
        let Some(chunk) = next else {
            break;
        };
        if (accum.len() as u64).saturating_add(chunk.len() as u64) > MAX_HTTP_JSON_BYTES {
            return Err(OcrError::InvalidInput("SSE 响应超过上限".into()));
        }
        line_buf.extend_from_slice(&chunk);
        while let Some(nl) = line_buf.iter().position(|&b| b == b'\n') {
            let raw = line_buf.drain(..=nl).collect::<Vec<u8>>();
            let line = String::from_utf8_lossy(&raw);
            if consume_sse_line(line.trim_end_matches(['\r', '\n']), &mut accum)? {
                done = true;
                break;
            }
        }
        if accum.len() >= SSE_REPEAT_MIN_BYTES
            && accum.len().saturating_sub(last_check) >= SSE_REPEAT_CHECK_STEP
        {
            last_check = accum.len();
            if let Some(trimmed) = detect_and_trim_tail_repeat(&accum) {
                drop(resp);
                return Ok(trimmed);
            }
        }
    }
    if !done && !line_buf.is_empty() {
        let tail = String::from_utf8_lossy(&line_buf);
        let _ = consume_sse_line(tail.trim_end_matches(['\r', '\n']), &mut accum)?;
    }
    if accum.len() >= SSE_REPEAT_MIN_BYTES {
        if let Some(trimmed) = detect_and_trim_tail_repeat(&accum) {
            return Ok(trimmed);
        }
    }
    Ok(accum)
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
                timeout: std::time::Duration::from_secs(180),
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
                // Place text prompt BEFORE image_url + enable cache_prompt so llama-server
                // reuses the static prompt KV prefix across pages (1.49x pure-GPU speedup).
                let mut body = json!({
                    "model": model,
                    "messages": [{ "role": "user", "content": [
                        { "type": "text", "text": prompt },
                        { "type": "image_url", "image_url": { "url": format!("data:{media_type};base64,{b64}") } }
                    ] }],
                    "temperature": 0.0,
                    "max_tokens": max_tokens,
                    "cache_prompt": true,
                    "stream": true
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
                let dl = tokio::time::Instant::now() + *timeout;
                let resp = send_cancellable_until(req, &cancel, dl, doc_id).await?;
                let status = resp.status();
                if !status.is_success() {
                    let err_b =
                        tokio::time::timeout_at(dl, read_bounded_body(resp, 64 * 1024, &cancel))
                            .await
                            .ok()
                            .and_then(Result::ok)
                            .unwrap_or_default();
                    return Err(OcrError::HttpStatus {
                        status: status.as_u16(),
                        body: String::from_utf8_lossy(&err_b).into_owned(),
                    });
                }
                let is_sse = resp
                    .headers()
                    .get(reqwest::header::CONTENT_TYPE)
                    .and_then(|v| v.to_str().ok())
                    .is_some_and(|ct| ct.to_ascii_lowercase().contains("text/event-stream"));
                if is_sse {
                    return read_sse_stream_with_repeat_abort(resp, &cancel, dl, doc_id).await;
                }
                // Transparent fallback when a compatible proxy ignores `stream: true`.
                let bytes = tokio::time::timeout_at(
                    dl,
                    read_bounded_body(resp, MAX_HTTP_JSON_BYTES, &cancel),
                )
                .await
                .map_err(|_| OcrError::Timeout(doc_id.into()))??;
                if bytes.starts_with(b"data:") {
                    let mut accum = String::new();
                    for line in String::from_utf8_lossy(&bytes).lines() {
                        if consume_sse_line(line.trim_end(), &mut accum)? {
                            break;
                        }
                    }
                    return Ok(detect_and_trim_tail_repeat(&accum).unwrap_or(accum));
                }
                let val: serde_json::Value =
                    sonic_rs::from_slice(&bytes).map_err(|e| OcrError::Json(e.to_string()))?;
                Ok(val["choices"][0]["message"]["content"]
                    .as_str()
                    .unwrap_or("")
                    .into())
            }
            VlmTransport::Gateway(gw) => {
                let mut req = ChatRequest::simple(
                    model,
                    vec![ChatMessage::user_with_image(prompt, media_type, b64)],
                );
                req.temperature = Some(0.0);
                req.max_tokens = Some(max_tokens);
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

    /// Parse a single page image with optional pre-cropped normalized bounds (`[x0, y0, x1, y1]`)
    /// and option to skip XY-cut visual bbox localization when PDFKit `BboxAligner` will run.
    #[allow(dead_code)]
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
        let prompt = if use_md {
            self.profile
                .prompt_markdown
                .unwrap_or(self.profile.prompt_structured)
        } else {
            self.profile.prompt_structured
        };
        let max_tokens = if use_md { 2048 } else { 4096 };

        // Skip redundant image decode/crop/re-encode when the caller already cropped.
        let cropped = (pre_cropped.is_none() && self.auto_crop_margins)
            .then(|| auto_crop_image_margins(req.file_bytes.as_slice(), 16, 0.15))
            .flatten();
        let (send_bytes, send_media, crop_tf): (&[u8], &str, Option<_>) = match &cropped {
            Some((jpg, tf)) => (jpg.as_slice(), "image/jpeg", Some(*tf)),
            None => (req.file_bytes.as_slice(), orig_media, None),
        };
        let pre_mat = pre_cropped.and_then(crop_rect_matrix);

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
        let map_pre = |blks: &mut [DocumentBlock]| {
            if let Some(m) = pre_mat.as_ref() {
                for blk in blks {
                    blk.bbox = apply_source_transform_bbox(blk.bbox, m).unwrap_or(blk.bbox);
                }
            }
        };
        let mut blocks = match (self.profile.output_format, use_md) {
            (VlmOutputFormat::OvisStructuredJson, false) => {
                let mut blks = parse_ovis_structured_blocks(&req.doc_id, 0, &raw);
                if let Some(tf) = crop_tf {
                    tf.map_blocks_to_full_page(&mut blks);
                } else {
                    map_pre(&mut blks);
                }
                blks
            }
            (VlmOutputFormat::OvisStructuredJson, true) | (VlmOutputFormat::OvisMarkdown, _) => {
                let mut blks = parse_ovis_markdown_blocks(&req.doc_id, 0, &raw);
                if let Some(tf) = crop_tf {
                    for blk in blks
                        .iter_mut()
                        .filter(|b| matches!(b.block_type, BlockType::Image | BlockType::Chart))
                    {
                        blk.bbox = tf.map_rect_to_full_page(blk.bbox);
                    }
                }
                if !skip_visual_bbox {
                    localize_markdown_blocks_from_image_bytes(&mut blks, req.file_bytes.as_slice());
                }
                map_pre(&mut blks);
                blks
            }
            (VlmOutputFormat::GenericVisionJson, _) => {
                let mut blks = parse_generic_vision_blocks(&req.doc_id, 0, &raw);
                if let Some(tf) = crop_tf {
                    tf.map_blocks_to_full_page(&mut blks);
                } else {
                    map_pre(&mut blks);
                }
                blks
            }
        };
        for (i, blk) in blocks.iter_mut().enumerate() {
            blk.index = i as u32;
        }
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

    /// Send a single cropped region (e.g. `"table"`, `"formula"`, `"region"`) to OvisOCR3
    /// using `OVIS_OCR3_DOCUMENT_MARKDOWN_PROMPT` (`max_tokens: 1024`, `text`-first,
    /// `cache_prompt: true`) and return parsed blocks with relative `[0, 1]` bboxes.
    #[allow(dead_code)]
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
        let doc_id = format!("region-{region_hint}");
        let b64 = base64::engine::general_purpose::STANDARD.encode(&jpeg_bytes);
        let raw = self
            .send_vlm_chat(
                &doc_id,
                &self.model,
                OVIS_OCR3_DOCUMENT_MARKDOWN_PROMPT,
                "image/jpeg",
                b64,
                1024,
                http,
                cancel,
            )
            .await?;
        let mut blocks = parse_ovis_markdown_blocks(&doc_id, 0, &raw);
        for (i, blk) in blocks.iter_mut().enumerate() {
            blk.index = i as u32;
        }
        Ok(blocks)
    }
}

pub(crate) fn validate_vlm_image_mime(req: &OcrRequest) -> Result<&'static str, OcrError> {
    if req.file_bytes.is_empty() {
        return Err(OcrError::InvalidInput("输入图像内容为空".into()));
    }
    let mime = req.mime_type.trim().to_ascii_lowercase();
    let ext = req
        .file_name
        .rsplit('.')
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    if mime == "application/pdf"
        || (mime.is_empty() && ext == "pdf")
        || req.file_bytes.starts_with(b"%PDF-")
    {
        return Err(OcrError::InvalidInput(
            "VLM OCR 需要先将 PDF 页面渲染为图像".into(),
        ));
    }
    match mime.as_str() {
        "image/jpeg" | "image/jpg" => Ok("image/jpeg"),
        "image/png" => Ok("image/png"),
        "image/webp" => Ok("image/webp"),
        "" | "application/octet-stream" => match ext.as_str() {
            "jpg" | "jpeg" => Ok("image/jpeg"),
            "png" => Ok("image/png"),
            "webp" => Ok("image/webp"),
            _ => Err(OcrError::InvalidInput(format!(
                "VLM OCR 仅支持 JPEG/PNG/WebP 图像，不支持文件 {}",
                req.file_name
            ))),
        },
        other => Err(OcrError::InvalidInput(format!(
            "VLM OCR 仅支持 image/jpeg、image/png、image/webp，收到 {other}"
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
    if let Some(after_open) = s.strip_prefix("```") {
        if let Some(body) = after_open
            .strip_suffix("```")
            .and_then(|inner| inner.split_once('\n').map(|(_, rest)| rest))
        {
            s = body.trim();
        }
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

/// Trim autoregressive tail repetition loops (upstream OvisOCR3 `_clean_truncated_repeats`).
pub fn clean_truncated_repeats(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let n = chars.len();
    if n < 24 {
        return text.into();
    }
    for pat in 4..=(n / 3).min(200) {
        let tail = &chars[n - pat..];
        let (mut count, mut start) = (1, n - pat);
        while start >= pat && &chars[start - pat..start] == tail {
            start -= pat;
            count += 1;
        }
        if count >= 3 && pat * count >= 24 {
            return chars[..start + pat]
                .iter()
                .collect::<String>()
                .trim_end()
                .into();
        }
    }
    text.into()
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
    if let Some(v) = raw.filter(|v| v.len() == 4 && v.iter().all(|x| x.is_finite())) {
        let (mut x0, mut y0) = (
            (v[0] / 1000.0).clamp(0.0, 1.0),
            (v[1] / 1000.0).clamp(0.0, 1.0),
        );
        let (mut x1, mut y1) = (
            (v[2] / 1000.0).clamp(0.0, 1.0),
            (v[3] / 1000.0).clamp(0.0, 1.0),
        );
        if x0 > x1 {
            std::mem::swap(&mut x0, &mut x1);
        }
        if y0 > y1 {
            std::mem::swap(&mut y0, &mut y1);
        }
        if x1 <= x0 {
            x1 = (x0 + 0.001).min(1.0);
        }
        if y1 <= y0 {
            y1 = (y0 + 0.001).min(1.0);
        }
        if x1 <= x0 {
            x0 = (x1 - 0.001).max(0.0);
        }
        if y1 <= y0 {
            y0 = (y1 - 0.001).max(0.0);
        }
        if let Ok(r) = NormalizedRect::clamped(x0 as f32, y0 as f32, x1 as f32, y1 as f32) {
            return r;
        }
    }
    NormalizedRect::new(0.01, 0.01, 0.99, 0.99).unwrap()
}

pub fn parse_ovis_structured_blocks(doc_id: &str, page_idx: u32, raw: &str) -> Vec<DocumentBlock> {
    let cleaned = strip_think_and_fences(raw);
    let parsed: Option<Vec<OvisRawBlock>> = sonic_rs::from_str(cleaned).ok().or_else(|| {
        let (s, e) = (cleaned.find('[')?, cleaned.rfind(']')?);
        (e > s).then(|| sonic_rs::from_str(&cleaned[s..=e]).ok())?
    });
    let Some(items) = parsed else {
        return parse_ovis_markdown_blocks(doc_id, page_idx, raw);
    };
    if items.is_empty() {
        return Vec::new();
    }
    items
        .into_iter()
        .enumerate()
        .map(|(idx, item)| {
            let bt = parse_block_type(
                &item
                    .category
                    .as_deref()
                    .unwrap_or("text")
                    .trim()
                    .to_ascii_lowercase(),
            );
            let bbox = scale_ovis_bbox(item.bbox.as_deref());
            let content = item.content.unwrap_or_default();
            let mut blk = match bt {
                BlockType::Equation => make_block(
                    doc_id,
                    page_idx,
                    idx as u32,
                    bt,
                    bbox,
                    strip_latex_delimiters(&content),
                    true,
                ),
                BlockType::Table => {
                    make_block(doc_id, page_idx, idx as u32, bt, bbox, content, true)
                }
                BlockType::Image | BlockType::Chart => {
                    make_block(doc_id, page_idx, idx as u32, bt, bbox, String::new(), false)
                }
                BlockType::DocTitle | BlockType::ParagraphTitle => {
                    let (t, lvl) = strip_heading_prefix(&content);
                    let mut b = make_block(doc_id, page_idx, idx as u32, bt, bbox, t, false);
                    b.level = lvl;
                    b
                }
                _ => make_block(
                    doc_id,
                    page_idx,
                    idx as u32,
                    bt,
                    bbox,
                    content.trim().into(),
                    false,
                ),
            };
            blk.image_path = None;
            blk
        })
        .collect()
}

fn find_html_table_open(lower: &str) -> Option<usize> {
    let mut from = 0;
    while let Some(rel) = lower[from..].find("<table") {
        let pos = from + rel;
        let next = lower.as_bytes().get(pos + 6).copied();
        if next.is_some_and(|b| b == b'>' || b.is_ascii_whitespace()) {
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

fn is_md_heading_line(line: &str) -> bool {
    let h = line.bytes().take_while(|&b| b == b'#').count();
    (1..=6).contains(&h) && line.as_bytes().get(h) == Some(&b' ')
}

pub fn parse_ovis_markdown_blocks(doc_id: &str, page_idx: u32, raw: &str) -> Vec<DocumentBlock> {
    let cleaned = clean_truncated_repeats(strip_think_and_fences(raw));
    let lower = cleaned.to_ascii_lowercase();
    let def = NormalizedRect::new(0.05, 0.05, 0.95, 0.95).unwrap();
    let mut blocks = Vec::new();
    let flush = |chunk: &str, blocks: &mut Vec<DocumentBlock>| {
        let mut prose_buf = Vec::<&str>::new();
        let flush_buf = |buf: &mut Vec<&str>, blocks: &mut Vec<DocumentBlock>| {
            if buf.is_empty() {
                return;
            }
            let joined = buf.join("\n");
            buf.clear();
            let trimmed = joined.trim();
            if !trimmed.is_empty() {
                let idx = blocks.len() as u32;
                blocks.push(make_block(
                    doc_id,
                    page_idx,
                    idx,
                    BlockType::Text,
                    def,
                    trimmed.into(),
                    false,
                ));
            }
        };
        for raw_line in chunk.lines() {
            let line = raw_line.trim();
            if line.is_empty() {
                flush_buf(&mut prose_buf, blocks);
                continue;
            }
            if let Some(bbox) = parse_img_bbox_line(line) {
                flush_buf(&mut prose_buf, blocks);
                let idx = blocks.len() as u32;
                blocks.push(make_block(
                    doc_id,
                    page_idx,
                    idx,
                    BlockType::Image,
                    bbox,
                    String::new(),
                    false,
                ));
            } else if is_md_heading_line(line) {
                flush_buf(&mut prose_buf, blocks);
                let (t, lvl) = strip_heading_prefix(line);
                if !t.is_empty() {
                    let bt = if lvl == Some(1) {
                        BlockType::DocTitle
                    } else {
                        BlockType::ParagraphTitle
                    };
                    let idx = blocks.len() as u32;
                    let mut b = make_block(doc_id, page_idx, idx, bt, def, t, false);
                    b.level = lvl;
                    blocks.push(b);
                }
            } else {
                prose_buf.push(line);
            }
        }
        flush_buf(&mut prose_buf, blocks);
    };

    let mut off = 0;
    while off < cleaned.len() {
        let (rest, rlow) = (&cleaned[off..], &lower[off..]);
        let next = [
            find_html_table_open(rlow).map(|i| (i, "</table>", true)),
            rest.find("$$").map(|i| (i, "$$", false)),
            rest.find("\\[").map(|i| (i, "\\]", false)),
        ]
        .into_iter()
        .flatten()
        .min_by_key(|&(i, _, _)| i);
        let Some((pos, close, is_tbl)) = next else {
            flush(rest, &mut blocks);
            break;
        };
        if pos > 0 {
            flush(&rest[..pos], &mut blocks);
        }
        let abs = off + pos;
        let from = if is_tbl { abs } else { abs + 2 };
        let hay = if is_tbl {
            &lower[from..]
        } else {
            &cleaned[from..]
        };
        let Some(rel_end) = hay.find(close) else {
            flush(&cleaned[abs..], &mut blocks);
            break;
        };
        let end = from + rel_end + close.len();
        let idx = blocks.len() as u32;
        if is_tbl {
            blocks.push(make_block(
                doc_id,
                page_idx,
                idx,
                BlockType::Table,
                def,
                cleaned[abs..end].trim().into(),
                true,
            ));
        } else {
            let expr = cleaned[from..from + rel_end].trim();
            if !expr.is_empty() {
                blocks.push(make_block(
                    doc_id,
                    page_idx,
                    idx,
                    BlockType::Equation,
                    def,
                    expr.into(),
                    true,
                ));
            }
        }
        off = end;
    }
    blocks
}

fn parse_generic_vision_blocks(doc_id: &str, page_idx: u32, raw: &str) -> Vec<DocumentBlock> {
    let def = NormalizedRect::new(0.05, 0.05, 0.95, 0.95).unwrap();
    if let Ok(arr) = serde_json::from_str::<Vec<serde_json::Value>>(strip_think_and_fences(raw)) {
        let blocks: Vec<DocumentBlock> = arr
            .iter()
            .enumerate()
            .filter_map(|(i, item)| {
                let text = item["text"].as_str().unwrap_or("").to_string();
                let latex = item["latex"].as_str().map(str::to_string);
                if text.is_empty() && latex.is_none() {
                    return None;
                }
                let bbox = item["bbox"]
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
                    parse_block_type(item["type"].as_str().unwrap_or("text")),
                    bbox,
                    text,
                    false,
                );
                b.id = format!("{doc_id}-vocr-{page_idx}-{i}");
                b.latex = latex;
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
        let items: Vec<serde_json::Value> = all_cats.iter().enumerate().map(|(i, (cat, content, _))| {
            json!({ "bbox": [10, i * 35, 990, i * 35 + 30], "category": cat, "content": content })
        }).collect();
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
        assert_eq!(vlm_ocr_profile("ovis_ocr3").unwrap().default_port, 18090);
        assert_eq!(vlm_ocr_profile("glm_ocr").unwrap().id, "glm_ocr");
        assert!(vlm_ocr_profile("unknown_model").is_none());
        let http = HttpClient::new(Arc::new(AtomicBool::new(true))).unwrap();
        let drv = VlmOcrDriver::local_endpoint(
            OVIS_OCR3_PROFILE,
            "http://127.0.0.1:18090/v1",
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
                    "# Fast Heading\n\nBody paragraph.\n\n<table><tr><td>C1</td><td>C2</td></tr></table>"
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
            .parse(mk_req(ParseTier::Standard), &http, CancellationToken::new())
            .await
            .unwrap();
        assert_eq!(doc_std.pages[0].blocks.len(), 3);
        assert_eq!(doc_std.pages[0].blocks[2].block_type, BlockType::Table);
        assert_eq!(doc_std.pages[0].blocks[2].text, "C1 C2");

        srv.await.unwrap();
        let reqs = captured.lock().unwrap();
        let r0: serde_json::Value = serde_json::from_str(&reqs[0]).unwrap();
        let r1: serde_json::Value = serde_json::from_str(&reqs[1]).unwrap();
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
            // Request 0: SSE stream that enters a runaway 28-byte repetition loop after intro.
            let (mut s0, _) = listener.accept().await.unwrap();
            let _ = s0.read(&mut [0u8; 4096]).await;
            let _ = s0
                .write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n",
                )
                .await;
            let intro = "Header line.\n\n".to_string()
                + &"The quick brown fox jumps over the lazy dog while scanning clean prose. "
                    .repeat(4);
            let ev_intro = format!(
                "data: {}\n\n",
                json!({ "choices": [{ "delta": { "content": intro } }] })
            );
            let _ = s0.write_all(ev_intro.as_bytes()).await;
            let pat = "repeat-loop-pattern-01234567"; // 28 bytes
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
                tokio::time::sleep(std::time::Duration::from_millis(8)).await;
            }
            if broke {
                abort_bg.store(true, std::sync::atomic::Ordering::SeqCst);
            }
            drop(s0);

            // Request 1: Region crop SSE response split cleanly across chunks + pre_cropped test.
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
            let _ = s1
                .write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\ndata: {\"choices\":[{\"delta\":{\"content\":\"<table><tr><td>\"}}]}\n\ndata: {\"choices\":[{\"delta\":{\"content\":\"OK</td></tr></table>\"}}]}\n\ndata: [DONE]\n\n",
                )
                .await;
            drop(s1);

            // Request 2: pre_cropped + skip_visual_bbox
            let (mut s2, _) = listener.accept().await.unwrap();
            let _ = s2.read(&mut [0u8; 4096]).await;
            let body = json!({ "choices": [{ "message": { "content": "<img src=\"images/bbox_0_0_500_500.jpg\" />\n\nBody" } }] }).to_string();
            let _ = s2
                .write_all(
                    format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).as_bytes(),
                )
                .await;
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
        // Cropped image bbox [0, 0, 0.5, 0.5] mapped into [0.2, 0.1, 0.8, 0.9] -> [0.2, 0.1, 0.5, 0.5].
        let img_bb = pre_doc.pages[0].blocks[0].bbox;
        assert!((img_bb.x0 - 0.2).abs() < 1e-3 && (img_bb.y0 - 0.1).abs() < 1e-3);
        assert!((img_bb.x1 - 0.5).abs() < 1e-3 && (img_bb.y1 - 0.5).abs() < 1e-3);

        srv.await.unwrap();
        assert!(
            aborted_early.load(std::sync::atomic::Ordering::SeqCst),
            "client must close SSE stream early on repetition loop"
        );
        let r1: serde_json::Value = serde_json::from_str(&captured.lock().unwrap()[0]).unwrap();
        assert_eq!(r1["max_tokens"], 1024);
        assert_eq!(r1["cache_prompt"], true);
        assert_eq!(r1["messages"][0]["content"][0]["type"], "text");
        assert!(r1["messages"][0]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("single Markdown document"));
    }

    #[test]
    fn ovis_parser_regression_tests_cover_think_fences_blank_algorithm_inverted_table_and_lines() {
        // 1. Literal </think> in prose must NOT truncate content unless input starts with <think>.
        let literal_think = r#"[{"bbox":[100,100,900,200],"category":"text","content":"The tag </think> appears in prose."}]"#;
        let blks = parse_ovis_structured_blocks("d-thk", 0, literal_think);
        assert_eq!(blks.len(), 1);
        assert_eq!(blks[0].text, "The tag </think> appears in prose.");

        // 2. Unmatched code fence (e.g. a document ending in a code snippet) must NOT strip half a fence.
        let unmatched = "Intro paragraph\n\n```rust\nlet x = 1;\n```";
        assert_eq!(strip_think_and_fences(unmatched), unmatched);

        // 3. Empty JSON array `[]` (blank page) returns 0 blocks instead of Text("[]").
        assert!(parse_ovis_structured_blocks("d-blank", 0, "[]").is_empty());
        assert!(parse_ovis_structured_blocks("d-blank2", 0, "```json\n[]\n```").is_empty());

        // 4. `algorithm` / `code` preserves leading `# ` comments; inverted bbox [900,800,100,200] swaps cleanly.
        let algo = r##"[{"bbox":[900,800,100,200],"category":"algorithm","content":"# Initialize loop\nfor i in range(n): pass"}]"##;
        let ab = parse_ovis_structured_blocks("d-algo", 0, algo);
        assert_eq!(ab.len(), 1);
        assert_eq!(ab[0].block_type, BlockType::Code);
        assert!(
            ab[0].text.starts_with("# Initialize loop"),
            "algorithm # comment must be preserved: {:?}",
            ab[0].text
        );
        assert!((ab[0].bbox.x0 - 0.1).abs() < 1e-4 && (ab[0].bbox.x1 - 0.9).abs() < 1e-4);
        assert!((ab[0].bbox.y0 - 0.2).abs() < 1e-4 && (ab[0].bbox.y1 - 0.8).abs() < 1e-4);

        // 5. `<tablet>` is NOT treated as an HTML `<table>` opener, and single-\n headings & <img> split cleanly.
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

        // 6. Profile-driven schema_version (no hardcoded ovisocr-3.0 for future models).
        assert_eq!(OVIS_OCR3_PROFILE.schema_version, "ovisocr-3.0");
        assert_eq!(GLM_OCR_PROFILE.schema_version, "glm-ocr-1.0");
        assert_eq!(GENERIC_VISION_PROFILE.schema_version, "vision-llm-ocr-1.0");
    }
}

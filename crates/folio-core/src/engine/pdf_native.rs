use std::collections::{HashMap, VecDeque};
use std::io::Write;
use std::sync::Mutex;

use flate2::write::ZlibEncoder;
use flate2::Compression;
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::core::types::{NormalizedRect, RectError};
use crate::providers::ocr::NativeLineRect;

/// Hard upper bound for a single rendered tile edge (prevents OOM/DoS).
pub const MAX_TILE_EDGE_PX: u32 = 2048;
/// Hard upper bound for a single tile RGBA buffer (16 MiB).
pub const MAX_TILE_BYTES: usize = 16 * 1024 * 1024;
/// Default in-memory tile cache byte budget on 16GB M1 Pro (64 MiB).
pub const DEFAULT_TILE_CACHE_BYTES: usize = 64 * 1024 * 1024;
/// Maximum allowed tile scale factor.
pub const MAX_TILE_SCALE: f32 = 4.0;
/// Minimum allowed tile scale factor.
pub const MIN_TILE_SCALE: f32 = 0.25;

#[derive(Debug, Error)]
pub enum PdfNativeError {
    #[error("无效文档标识: {0}")]
    InvalidDocId(String),
    #[error("无效瓦片请求: {0}")]
    InvalidTileRequest(String),
    #[error("页码超出范围: page={page_idx}, total={page_count}")]
    PageOutOfRange { page_idx: u32, page_count: u32 },
    #[error("文档未打开: {0}")]
    DocumentNotOpen(String),
    #[error("当前平台不支持原生 PDF 桥接")]
    UnsupportedPlatform,
    #[error("PDF 渲染失败: {0}")]
    RenderFailed(String),
    #[error("坐标错误: {0}")]
    Rect(#[from] RectError),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PdfPageInfo {
    pub page_idx: u32,
    pub width_pt: f32,
    pub height_pt: f32,
    pub rotation_deg: i32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PdfTocEntry {
    pub title: String,
    pub page_idx: Option<u32>,
    pub level: u8,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub children: Vec<PdfTocEntry>,
}

/// Normalized tile/region rendering request.
///
/// `x`, `y`, `width`, `height` are normalized `[0.0, 1.0]` coordinates with
/// top-left origin. `scale` is clamped/validated to `[MIN_TILE_SCALE, MAX_TILE_SCALE]`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TileRequest {
    pub doc_id: String,
    pub page_idx: u32,
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    pub scale: f32,
    pub dark_mode_preserve_images: bool,
}

fn invalid_tile(msg: impl Into<String>) -> PdfNativeError {
    PdfNativeError::InvalidTileRequest(msg.into())
}

fn render_err(msg: &str) -> impl Fn(std::io::Error) -> PdfNativeError + '_ {
    move |e| PdfNativeError::RenderFailed(format!("{msg}: {e}"))
}

impl TileRequest {
    pub fn full_page(doc_id: impl Into<String>, page_idx: u32, scale: f32, dark: bool) -> Self {
        Self {
            doc_id: doc_id.into(),
            page_idx,
            x: 0.0,
            y: 0.0,
            width: 1.0,
            height: 1.0,
            scale,
            dark_mode_preserve_images: dark,
        }
    }

    pub fn validate(&self) -> Result<(), PdfNativeError> {
        validate_doc_id(&self.doc_id)?;
        if ![self.x, self.y, self.width, self.height, self.scale]
            .iter()
            .all(|v| v.is_finite())
        {
            return Err(invalid_tile("瓦片坐标或缩放包含非有限值"));
        }
        if self.x < 0.0 || self.y < 0.0 || self.width <= 0.0 || self.height <= 0.0 {
            return Err(invalid_tile("瓦片坐标必须非负且宽高大于 0"));
        }
        if self.x + self.width > 1.0001 || self.y + self.height > 1.0001 {
            return Err(invalid_tile("瓦片区域超出归一化边界 [0, 1]"));
        }
        if !(MIN_TILE_SCALE..=MAX_TILE_SCALE).contains(&self.scale) {
            return Err(invalid_tile(format!(
                "缩放倍率超出范围 [{MIN_TILE_SCALE}, {MAX_TILE_SCALE}]: {}",
                self.scale
            )));
        }
        Ok(())
    }

    pub fn compute_pixel_size(
        &self,
        page_width_pt: f32,
        page_height_pt: f32,
    ) -> Result<(u32, u32), PdfNativeError> {
        self.validate()?;
        if !page_width_pt.is_finite()
            || !page_height_pt.is_finite()
            || page_width_pt <= 0.0
            || page_height_pt <= 0.0
        {
            return Err(invalid_tile("页面尺寸无效"));
        }
        let px_w = (page_width_pt * self.width * self.scale).ceil();
        let px_h = (page_height_pt * self.height * self.scale).ceil();
        if !px_w.is_finite() || !px_h.is_finite() || px_w < 1.0 || px_h < 1.0 {
            return Err(invalid_tile("计算像素尺寸无效"));
        }
        if px_w > MAX_TILE_EDGE_PX as f32 || px_h > MAX_TILE_EDGE_PX as f32 {
            return Err(invalid_tile(format!(
                "瓦片像素尺寸超过上限 ({MAX_TILE_EDGE_PX}px): {px_w}x{px_h}"
            )));
        }
        let (w, h) = (px_w as u32, px_h as u32);
        let total = (w as usize)
            .checked_mul(h as usize)
            .and_then(|px| px.checked_mul(4))
            .ok_or_else(|| invalid_tile("瓦片内存大小溢出"))?;
        if total > MAX_TILE_BYTES {
            return Err(invalid_tile(format!(
                "瓦片内存超过上限 ({MAX_TILE_BYTES} 字节)"
            )));
        }
        Ok((w, h))
    }

    pub fn cache_key(&self) -> TileCacheKey {
        let q = |v: f32, s: f32| (v * s).round() as u32;
        TileCacheKey {
            doc_id: self.doc_id.clone(),
            page_idx: self.page_idx,
            x_q: q(self.x, 10_000.0),
            y_q: q(self.y, 10_000.0),
            w_q: q(self.width, 10_000.0),
            h_q: q(self.height, 10_000.0),
            scale_q: q(self.scale, 100.0),
            dark: self.dark_mode_preserve_images,
        }
    }
}

/// Strictly validate `doc_id` to allow only `[A-Za-z0-9_-]` (1..=128 chars).
pub fn validate_doc_id(doc_id: &str) -> Result<(), PdfNativeError> {
    let ok = !doc_id.is_empty()
        && doc_id.len() <= 128
        && doc_id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
    ok.then_some(())
        .ok_or_else(|| PdfNativeError::InvalidDocId(doc_id.into()))
}

/// Parse a `folio://tile/<doc_id>/<page_idx>?x=0&y=0&w=1&h=1&scale=1.5&dark=1` query string.
pub fn parse_tile_query(
    doc_id: &str,
    page_idx: u32,
    query: Option<&str>,
) -> Result<TileRequest, PdfNativeError> {
    validate_doc_id(doc_id)?;
    let (mut x, mut y, mut width, mut height, mut scale, mut dark) =
        (0.0_f32, 0.0_f32, 1.0_f32, 1.0_f32, 1.5_f32, false);
    for pair in query
        .into_iter()
        .flat_map(|q| q.split('&'))
        .filter(|p| !p.is_empty())
    {
        let (k, v) = pair
            .split_once('=')
            .ok_or_else(|| invalid_tile(format!("查询参数格式错误: {pair}")))?;
        match k {
            "x" => x = parse_finite_f32(k, v)?,
            "y" => y = parse_finite_f32(k, v)?,
            "w" => width = parse_finite_f32(k, v)?,
            "h" => height = parse_finite_f32(k, v)?,
            "scale" => scale = parse_finite_f32(k, v)?,
            "dark" => {
                dark = match v {
                    "1" | "true" => true,
                    "0" | "false" => false,
                    _ => return Err(invalid_tile(format!("dark 参数无效: {v}"))),
                }
            }
            _ => {}
        }
    }
    let req = TileRequest {
        doc_id: doc_id.into(),
        page_idx,
        x,
        y,
        width,
        height,
        scale,
        dark_mode_preserve_images: dark,
    };
    req.validate()?;
    Ok(req)
}

fn parse_finite_f32(key: &str, value: &str) -> Result<f32, PdfNativeError> {
    let parsed = value
        .parse::<f32>()
        .map_err(|_| invalid_tile(format!("{key} 不是有效数字: {value}")))?;
    parsed
        .is_finite()
        .then_some(parsed)
        .ok_or_else(|| invalid_tile(format!("{key} 包含非有限值: {value}")))
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct TileCacheKey {
    pub doc_id: String,
    pub page_idx: u32,
    pub x_q: u32,
    pub y_q: u32,
    pub w_q: u32,
    pub h_q: u32,
    pub scale_q: u32,
    pub dark: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TileResult {
    pub width: u32,
    pub height: u32,
    pub png_bytes: Vec<u8>,
    pub from_cache: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RenderedImage {
    pub width: u32,
    pub height: u32,
    pub mime_type: String,
    pub bytes: Vec<u8>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TileCacheStats {
    pub entries: usize,
    pub bytes_used: usize,
    pub max_bytes: usize,
    pub hits: u64,
    pub misses: u64,
}

struct TileCacheInner {
    max_bytes: usize,
    bytes_used: usize,
    hits: u64,
    misses: u64,
    order: VecDeque<TileCacheKey>,
    map: HashMap<TileCacheKey, TileResult>,
}

impl TileCacheInner {
    fn remove_key(&mut self, key: &TileCacheKey) {
        if let Some(pos) = self.order.iter().position(|k| k == key) {
            self.order.remove(pos);
        }
    }
}

/// Bounded byte-budgeted LRU cache for rendered PDF PNG tiles.
pub struct TileCache {
    inner: Mutex<TileCacheInner>,
}

impl Default for TileCache {
    fn default() -> Self {
        Self::new(DEFAULT_TILE_CACHE_BYTES)
    }
}

impl TileCache {
    pub fn new(max_bytes: usize) -> Self {
        Self {
            inner: Mutex::new(TileCacheInner {
                max_bytes: max_bytes.max(1024),
                bytes_used: 0,
                hits: 0,
                misses: 0,
                order: VecDeque::new(),
                map: HashMap::new(),
            }),
        }
    }

    fn lock_inner(&self) -> std::sync::MutexGuard<'_, TileCacheInner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn get(&self, key: &TileCacheKey) -> Option<TileResult> {
        let mut inner = self.lock_inner();
        let Some(found) = inner.map.get(key).cloned() else {
            inner.misses += 1;
            return None;
        };
        inner.hits += 1;
        inner.remove_key(key);
        inner.order.push_back(key.clone());
        Some(TileResult {
            from_cache: true,
            ..found
        })
    }

    pub fn insert(&self, key: TileCacheKey, mut value: TileResult) {
        let entry_bytes = value.png_bytes.len();
        let mut inner = self.lock_inner();
        if entry_bytes > inner.max_bytes {
            return;
        }
        if let Some(prev) = inner.map.remove(&key) {
            inner.bytes_used = inner.bytes_used.saturating_sub(prev.png_bytes.len());
            inner.remove_key(&key);
        }
        while inner.bytes_used + entry_bytes > inner.max_bytes {
            let Some(oldest) = inner.order.pop_front() else {
                break;
            };
            if let Some(removed) = inner.map.remove(&oldest) {
                inner.bytes_used = inner.bytes_used.saturating_sub(removed.png_bytes.len());
            }
        }
        value.from_cache = false;
        inner.bytes_used += entry_bytes;
        inner.order.push_back(key.clone());
        inner.map.insert(key, value);
    }

    pub fn invalidate_doc(&self, doc_id: &str) {
        let mut inner = self.lock_inner();
        inner.order.retain(|k| k.doc_id != doc_id);
        let mut freed = 0_usize;
        inner.map.retain(|k, v| {
            let drop = k.doc_id == doc_id;
            if drop {
                freed = freed.saturating_add(v.png_bytes.len());
            }
            !drop
        });
        inner.bytes_used = inner.bytes_used.saturating_sub(freed);
    }

    pub fn clear(&self) {
        let mut inner = self.lock_inner();
        inner.order.clear();
        inner.map.clear();
        inner.bytes_used = 0;
    }

    pub fn stats(&self) -> TileCacheStats {
        let i = self.lock_inner();
        TileCacheStats {
            entries: i.map.len(),
            bytes_used: i.bytes_used,
            max_bytes: i.max_bytes,
            hits: i.hits,
            misses: i.misses,
        }
    }
}

pub trait NativePdfBackend: Send + Sync {
    fn is_available(&self) -> bool;
    fn open_document(
        &self,
        doc_id: &str,
        file_path: &std::path::Path,
    ) -> Result<u32, PdfNativeError>;
    fn close_document(&self, doc_id: &str);
    fn close_all_documents(&self) -> Result<(), String> {
        Ok(())
    }
    fn page_count(&self, doc_id: &str) -> Result<u32, PdfNativeError>;
    fn page_info(&self, doc_id: &str, page_idx: u32) -> Result<PdfPageInfo, PdfNativeError>;
    fn render_tile(&self, req: &TileRequest) -> Result<TileResult, PdfNativeError>;
    fn render_page_jpeg(
        &self,
        doc_id: &str,
        page_idx: u32,
        dpi: u32,
        max_edge_px: u32,
    ) -> Result<RenderedImage, PdfNativeError> {
        let info = self.page_info(doc_id, page_idx)?;
        let base_max = info.width_pt.max(info.height_pt).max(1.0);
        let scale = (dpi.clamp(72, 300) as f32 / 72.0)
            .min(max_edge_px.clamp(64, MAX_TILE_EDGE_PX) as f32 / base_max)
            .clamp(MIN_TILE_SCALE, MAX_TILE_SCALE);
        let tile = self.render_tile(&TileRequest::full_page(doc_id, page_idx, scale, false))?;
        Ok(RenderedImage {
            width: tile.width,
            height: tile.height,
            mime_type: "image/png".into(),
            bytes: tile.png_bytes,
        })
    }
    fn extract_line_rects(
        &self,
        doc_id: &str,
        page_idx: u32,
    ) -> Result<Vec<NativeLineRect>, PdfNativeError>;
    fn extract_toc(&self, doc_id: &str) -> Result<Vec<PdfTocEntry>, PdfNativeError>;
}

/// Convert a PDF bottom-left-origin rect to normalized top-left-origin [`NormalizedRect`],
/// compensating for page rotation (`0/90/180/270`).
pub fn normalize_pdf_rect_to_top_left(
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    page_w: f32,
    page_h: f32,
    rotation_deg: i32,
) -> Result<NormalizedRect, PdfNativeError> {
    if ![x, y, w, h, page_w, page_h].iter().all(|v| v.is_finite())
        || page_w <= 0.0
        || page_h <= 0.0
        || w <= 0.0
        || h <= 0.0
    {
        return Err(invalid_tile("PDF 矩形参数无效"));
    }
    let (ux0, ux1, uy0, uy1) = (
        x / page_w,
        (x + w) / page_w,
        1.0 - (y + h) / page_h,
        1.0 - y / page_h,
    );
    let (rx0, ry0, rx1, ry1) = match rotation_deg.rem_euclid(360) {
        90 => (1.0 - uy1, ux0, 1.0 - uy0, ux1),
        180 => (1.0 - ux1, 1.0 - uy1, 1.0 - ux0, 1.0 - uy0),
        270 => (uy0, 1.0 - ux1, uy1, 1.0 - ux0),
        _ => (ux0, uy0, ux1, uy1),
    };
    Ok(NormalizedRect::clamped(rx0, ry0, rx1, ry1)?)
}

const DARK_LUT: [[u8; 3]; 256] = {
    let mut lut = [[0u8; 3]; 256];
    let mut luma = 0usize;
    while luma < 256 {
        let inv = 255 - luma;
        lut[luma] = [
            (15 + (inv * 217 + 127) / 255) as u8,
            (16 + (inv * 214 + 127) / 255) as u8,
            (18 + (inv * 206 + 127) / 255) as u8,
        ];
        luma += 1;
    }
    lut
};

const WHITE_DARK_STRIP: [u8; 32] = [
    15, 16, 18, 255, 15, 16, 18, 255, 15, 16, 18, 255, 15, 16, 18, 255, 15, 16, 18, 255, 15, 16,
    18, 255, 15, 16, 18, 255, 15, 16, 18, 255,
];

#[inline]
fn is_all_white_strip(chunk: &[u8]) -> bool {
    chunk.len() == 32
        && (u128::from_ne_bytes(chunk[0..16].try_into().unwrap())
            & u128::from_ne_bytes(chunk[16..32].try_into().unwrap()))
            == u128::MAX
}

#[derive(Clone, Copy, Default)]
struct BlockAcc {
    count: u16,
    colorful: u16,
    midtone: u16,
    sum: u32,
    sq_sum: u32,
}

/// Luminance- and chroma-aware in-place dark-mode filter (`#0F1012` bg, `#E8E6E0` ink)
/// leaving colorful/photo/high-variance image blocks untouched.
pub fn dark_filter_preserve_images(rgba: &mut [u8], width: usize, height: usize) {
    let Some(expected) = width.checked_mul(height).and_then(|p| p.checked_mul(4)) else {
        return;
    };
    if width == 0 || height == 0 || rgba.len() < expected {
        return;
    }
    const BLOCK: usize = 8;
    const STRIP_BYTES: usize = BLOCK * 4;
    let (row_bytes, bx_n, by_n) = (width * 4, width.div_ceil(BLOCK), height.div_ceil(BLOCK));
    let mut preserve = vec![0u8; bx_n * by_n];
    let mut strip_acc = vec![BlockAcc::default(); bx_n];

    // Pass 1: row-stream into L1-resident 8x8 block accumulators.
    for (by, band) in rgba[..expected].chunks(row_bytes * BLOCK).enumerate() {
        strip_acc.fill(BlockAcc::default());
        for row in band.chunks_exact(row_bytes) {
            for (bx, chunk) in row.chunks(STRIP_BYTES).enumerate() {
                let acc = &mut strip_acc[bx];
                if is_all_white_strip(chunk) {
                    acc.count += 8;
                    acc.sum += 8 * 255;
                    acc.sq_sum += 8 * 255 * 255;
                    continue;
                }
                for &[r, g, b, a] in chunk.as_chunks::<4>().0 {
                    if a < 16 {
                        continue;
                    }
                    let chroma = r.max(g).max(b) - r.min(g).min(b);
                    let luma = (77 * u32::from(r) + 150 * u32::from(g) + 29 * u32::from(b)) >> 8;
                    acc.colorful += u16::from(chroma > 24);
                    acc.midtone += u16::from(luma > 56 && luma < 199);
                    acc.sum += luma;
                    acc.sq_sum += luma * luma;
                    acc.count += 1;
                }
            }
        }
        let row_out = &mut preserve[by * bx_n..(by + 1) * bx_n];
        for (bx, acc) in strip_acc.iter().enumerate() {
            let cnt = u64::from(acc.count);
            if cnt == 0 {
                continue;
            }
            let colorful = u64::from(acc.colorful) * 25 >= cnt * 2;
            let midtone = !colorful
                && u64::from(acc.midtone) * 20 >= cnt * 9
                && (u64::from(acc.sq_sum) * cnt)
                    .saturating_sub(u64::from(acc.sum) * u64::from(acc.sum))
                    * 10
                    >= 5202 * cnt * cnt;
            if colorful || midtone {
                row_out[bx] = 1;
            }
        }
    }

    // Pass 2: dilate preservation mask by 1 block to prevent halo seams around photo edges.
    let mut dilated = preserve.clone();
    for by in 0..by_n {
        for (bx, &flag) in preserve[by * bx_n..(by + 1) * bx_n].iter().enumerate() {
            if flag == 0 {
                continue;
            }
            for ny in by.saturating_sub(1)..=(by + 1).min(by_n - 1) {
                dilated[ny * bx_n + bx.saturating_sub(1)..=ny * bx_n + (bx + 1).min(bx_n - 1)]
                    .fill(1);
            }
        }
    }

    // Pass 3: remap non-preserved strips in-place via compile-time RGB LUT.
    for (by, band) in rgba[..expected].chunks_mut(row_bytes * BLOCK).enumerate() {
        let mask_row = &dilated[by * bx_n..(by + 1) * bx_n];
        for row in band.chunks_exact_mut(row_bytes) {
            for (bx, chunk) in row.chunks_mut(STRIP_BYTES).enumerate() {
                if mask_row[bx] != 0 {
                    continue;
                }
                if is_all_white_strip(chunk) {
                    chunk.copy_from_slice(&WHITE_DARK_STRIP);
                    continue;
                }
                for px in chunk.as_chunks_mut::<4>().0 {
                    let [r, g, b, a] = *px;
                    if a < 16 || r.max(g).max(b) - r.min(g).min(b) > 40 {
                        continue;
                    }
                    let luma = ((77 * u32::from(r) + 150 * u32::from(g) + 29 * u32::from(b)) >> 8)
                        as usize;
                    px[..3].copy_from_slice(&DARK_LUT[luma]);
                }
            }
        }
    }
}

/// Encode tightly packed RGBA8 pixels as PNG using streaming row-by-row `flate2`.
pub fn encode_png_rgba(rgba: &[u8], width: u32, height: u32) -> Result<Vec<u8>, PdfNativeError> {
    let expected = (width as usize)
        .checked_mul(height as usize)
        .and_then(|p| p.checked_mul(4))
        .ok_or_else(|| PdfNativeError::RenderFailed("PNG 尺寸溢出".into()))?;
    if width == 0 || height == 0 || rgba.len() < expected {
        return Err(PdfNativeError::RenderFailed(
            "PNG 输入像素缓冲区无效".into(),
        ));
    }
    let mut out = Vec::with_capacity(64 + (expected / 16).min(512 * 1024));
    out.extend_from_slice(b"\x89PNG\r\n\x1a\n");
    let mut ihdr = [0u8; 13];
    ihdr[0..4].copy_from_slice(&width.to_be_bytes());
    ihdr[4..8].copy_from_slice(&height.to_be_bytes());
    ihdr[8] = 8;
    ihdr[9] = 6;
    write_png_chunk(&mut out, b"IHDR", &ihdr);
    let idat_len_pos = out.len();
    out.extend_from_slice(b"\0\0\0\0IDAT");
    let idat_start = out.len();
    let mut enc = ZlibEncoder::new(out, Compression::fast());
    for row in rgba[..expected].chunks_exact(width as usize * 4) {
        enc.write_all(&[0])
            .map_err(render_err("PNG 过滤字节写入失败"))?;
        enc.write_all(row).map_err(render_err("PNG 压缩失败"))?;
    }
    let mut out = enc.finish().map_err(render_err("PNG 结束失败"))?;
    let idat_len = u32::try_from(out.len() - idat_start)
        .map_err(|_| PdfNativeError::RenderFailed("PNG IDAT 长度溢出".into()))?;
    out[idat_len_pos..idat_len_pos + 4].copy_from_slice(&idat_len.to_be_bytes());
    out.extend_from_slice(&crc32fast::hash(&out[idat_len_pos + 4..]).to_be_bytes());
    out.extend_from_slice(&[0, 0, 0, 0, b'I', b'E', b'N', b'D', 0xAE, 0x42, 0x60, 0x82]);
    Ok(out)
}

fn write_png_chunk(out: &mut Vec<u8>, chunk_type: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(chunk_type);
    out.extend_from_slice(data);
    let mut h = crc32fast::Hasher::new();
    h.update(chunk_type);
    h.update(data);
    out.extend_from_slice(&h.finalize().to_be_bytes());
}

/// Stub backend used on non-macOS targets.
#[derive(Debug, Default)]
pub struct FallbackPdfBackend;

impl NativePdfBackend for FallbackPdfBackend {
    fn is_available(&self) -> bool {
        false
    }
    fn open_document(&self, _: &str, _: &std::path::Path) -> Result<u32, PdfNativeError> {
        Err(PdfNativeError::UnsupportedPlatform)
    }
    fn close_document(&self, _: &str) {}
    fn page_count(&self, _: &str) -> Result<u32, PdfNativeError> {
        Err(PdfNativeError::UnsupportedPlatform)
    }
    fn page_info(&self, _: &str, _: u32) -> Result<PdfPageInfo, PdfNativeError> {
        Err(PdfNativeError::UnsupportedPlatform)
    }
    fn render_tile(&self, _: &TileRequest) -> Result<TileResult, PdfNativeError> {
        Err(PdfNativeError::UnsupportedPlatform)
    }
    fn extract_line_rects(&self, _: &str, _: u32) -> Result<Vec<NativeLineRect>, PdfNativeError> {
        Err(PdfNativeError::UnsupportedPlatform)
    }
    fn extract_toc(&self, _: &str) -> Result<Vec<PdfTocEntry>, PdfNativeError> {
        Err(PdfNativeError::UnsupportedPlatform)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tile_request_validation_rejects_bad_bounds_scale_and_dos_size() {
        assert!(TileRequest::full_page("book_01-a", 0, 1.5, false)
            .validate()
            .is_ok());

        for bad_id in [
            "",
            "../etc",
            "a/b",
            "a\\b",
            "id with spaces",
            &"x".repeat(129),
        ] {
            assert!(
                matches!(
                    TileRequest::full_page(bad_id, 0, 1.0, false).validate(),
                    Err(PdfNativeError::InvalidDocId(_))
                ),
                "expected InvalidDocId for {bad_id:?}"
            );
        }

        let nan_req = TileRequest {
            x: f32::NAN,
            ..TileRequest::full_page("bk1", 0, 1.0, false)
        };
        assert!(nan_req.validate().is_err());

        let neg_req = TileRequest {
            y: -0.1,
            ..TileRequest::full_page("bk1", 0, 1.0, false)
        };
        assert!(neg_req.validate().is_err());

        let overflow_req = TileRequest {
            x: 0.7,
            width: 0.5,
            ..TileRequest::full_page("bk1", 0, 1.0, false)
        };
        assert!(overflow_req.validate().is_err());

        let huge_scale = TileRequest::full_page("bk1", 0, 10.0, false);
        assert!(huge_scale.validate().is_err());

        // 800pt * 3.0 = 2400px > MAX_TILE_EDGE_PX (2048px)
        let too_large = TileRequest::full_page("bk1", 0, 3.0, false);
        assert!(too_large.compute_pixel_size(800.0, 600.0).is_err());

        // Valid A4 at 1.5x -> 893x1263
        let ok = TileRequest::full_page("bk1", 0, 1.5, true)
            .compute_pixel_size(595.0, 842.0)
            .unwrap();
        assert_eq!(ok, (893, 1263));
    }

    #[test]
    fn parse_tile_query_validates_and_parses_params() {
        let req = parse_tile_query(
            "doc_42",
            3,
            Some("x=0.1&y=0.2&w=0.5&h=0.4&scale=2.0&dark=1"),
        )
        .unwrap();
        assert_eq!(req.doc_id, "doc_42");
        assert_eq!(req.page_idx, 3);
        assert!((req.x - 0.1).abs() < 1e-5);
        assert!(req.dark_mode_preserve_images);

        assert!(parse_tile_query("../evil", 0, None).is_err());
        assert!(parse_tile_query("doc_42", 0, Some("scale=NaN")).is_err());
        assert!(parse_tile_query("doc_42", 0, Some("dark=maybe")).is_err());
        assert!(parse_tile_query("doc_42", 0, Some("w=0")).is_err());
    }

    #[test]
    fn dark_filter_inverts_paper_text_and_preserves_color_photo_region() {
        let w = 32_usize;
        let h = 16_usize;
        let mut rgba = vec![0u8; w * h * 4];

        // Fill everything with white paper (#FFFFFF)
        for p in rgba.as_chunks_mut::<4>().0 {
            p.copy_from_slice(&[255, 255, 255, 255]);
        }
        // Left top pixel: black text stroke on white paper
        rgba[0..4].copy_from_slice(&[0, 0, 0, 255]);

        // Right 8x8 block (x: 24..32, y: 0..8): colorful photo patch
        for y in 0..8 {
            for x in 24..32 {
                let idx = (y * w + x) * 4;
                rgba[idx] = 220;
                rgba[idx + 1] = 80 + (x as u8 - 24) * 15;
                rgba[idx + 2] = 40 + (y as u8) * 12;
                rgba[idx + 3] = 255;
            }
        }
        let photo_sample_before = rgba[(2 * w + 26) * 4..(2 * w + 26) * 4 + 4].to_vec();

        dark_filter_preserve_images(&mut rgba, w, h);

        // White paper pixel far from photo -> inverted to Obsidian Dark (#0F1012)
        let paper_after = &rgba[(12 * w + 4) * 4..(12 * w + 4) * 4 + 4];
        assert_eq!(
            paper_after,
            &[15, 16, 18, 255],
            "paper must invert to #0F1012"
        );

        // Black text pixel -> inverted to warm off-white (#E8E6E0)
        let text_after = &rgba[0..4];
        assert_eq!(
            text_after,
            &[232, 230, 224, 255],
            "black text must invert to light ink"
        );

        // Colorful photo pixel -> preserved untouched!
        let photo_after = &rgba[(2 * w + 26) * 4..(2 * w + 26) * 4 + 4];
        assert_eq!(
            photo_after,
            photo_sample_before.as_slice(),
            "photo pixels must be preserved"
        );
    }

    #[test]
    fn tile_cache_enforces_lru_eviction_and_doc_invalidation() {
        let cache = TileCache::new(1024);
        let k1 = TileRequest::full_page("a", 0, 1.0, false).cache_key();
        let k2 = TileRequest::full_page("a", 1, 1.0, false).cache_key();
        let k3 = TileRequest::full_page("b", 0, 1.0, false).cache_key();

        cache.insert(
            k1.clone(),
            TileResult {
                width: 10,
                height: 10,
                png_bytes: vec![1; 400],
                from_cache: false,
            },
        );
        cache.insert(
            k2.clone(),
            TileResult {
                width: 10,
                height: 10,
                png_bytes: vec![2; 400],
                from_cache: false,
            },
        );
        assert!(cache.get(&k1).unwrap().from_cache); // Touch k1 so k2 becomes LRU

        // Inserting k3 (400B) should evict k2 (not k1)
        cache.insert(
            k3.clone(),
            TileResult {
                width: 10,
                height: 10,
                png_bytes: vec![3; 400],
                from_cache: false,
            },
        );
        assert!(cache.get(&k1).is_some());
        assert!(cache.get(&k2).is_none());
        assert!(cache.get(&k3).is_some());

        cache.invalidate_doc("a");
        assert!(cache.get(&k1).is_none());
        assert!(cache.get(&k3).is_some());
        assert_eq!(cache.stats().bytes_used, 400);
    }

    #[test]
    fn tile_cache_clear_empties_entries_and_resets_bytes() {
        let cache = TileCache::new(2048);
        let k1 = TileRequest::full_page("old_book", 0, 1.0, false).cache_key();
        let k2 = TileRequest::full_page("other_book", 0, 1.0, false).cache_key();

        cache.insert(
            k1.clone(),
            TileResult {
                width: 10,
                height: 10,
                png_bytes: vec![1; 512],
                from_cache: false,
            },
        );
        cache.insert(
            k2.clone(),
            TileResult {
                width: 10,
                height: 10,
                png_bytes: vec![2; 256],
                from_cache: false,
            },
        );
        assert_eq!(cache.stats().entries, 2);
        assert_eq!(cache.stats().bytes_used, 768);

        cache.clear();
        let stats = cache.stats();
        assert_eq!(stats.entries, 0);
        assert_eq!(stats.bytes_used, 0);
        assert_eq!(stats.max_bytes, 2048);
        assert!(cache.get(&k1).is_none());
        assert!(cache.get(&k2).is_none());
    }

    #[test]
    fn normalize_pdf_rect_compensates_page_rotation() {
        // Bottom-left box (x=60, y=600, w=120, h=80) on 600x800 unrotated page
        let r0 = normalize_pdf_rect_to_top_left(60.0, 600.0, 120.0, 80.0, 600.0, 800.0, 0).unwrap();
        assert!((r0.x0 - 0.1).abs() < 1e-4);
        assert!((r0.x1 - 0.3).abs() < 1e-4);
        assert!((r0.y0 - 0.15).abs() < 1e-4);
        assert!((r0.y1 - 0.25).abs() < 1e-4);

        let r180 =
            normalize_pdf_rect_to_top_left(60.0, 600.0, 120.0, 80.0, 600.0, 800.0, 180).unwrap();
        assert!((r180.x0 - 0.7).abs() < 1e-4);
        assert!((r180.x1 - 0.9).abs() < 1e-4);
        assert!((r180.y0 - 0.75).abs() < 1e-4);
        assert!((r180.y1 - 0.85).abs() < 1e-4);
    }

    #[test]
    fn encode_png_rgba_writes_valid_png_signature_and_chunks() {
        let rgba = [
            255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 255, 255,
        ];
        let png = encode_png_rgba(&rgba, 2, 2).unwrap();
        assert_eq!(&png[0..8], b"\x89PNG\r\n\x1a\n");
        assert_eq!(&png[12..16], b"IHDR");
        assert_eq!(&png[png.len() - 8..png.len() - 4], b"IEND");
    }

    #[test]
    fn dark_filter_preserve_images_handles_dimension_overflow_safely() {
        let mut buf = [255_u8; 16];
        dark_filter_preserve_images(&mut buf, usize::MAX, 2);
        dark_filter_preserve_images(&mut buf, usize::MAX / 4 + 1, 1);
        dark_filter_preserve_images(&mut buf, 1 << (usize::BITS / 2), 1 << (usize::BITS / 2));
        assert_eq!(buf, [255_u8; 16]);
    }
}

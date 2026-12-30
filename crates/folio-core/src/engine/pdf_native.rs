use std::collections::HashMap;
use std::hash::Hash;
use std::io::Write;
use std::sync::{Arc, Mutex};

use flate2::write::ZlibEncoder;
use flate2::Compression;
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::core::types::{NormalizedRect, RectError};
use crate::providers::ocr::NativeLineRect;

pub const MAX_TILE_EDGE_PX: u32 = 2048;
pub const MAX_TILE_BYTES: usize = 16 * 1024 * 1024;
pub const DEFAULT_TILE_CACHE_BYTES: usize = 64 * 1024 * 1024;
pub const MAX_TILE_SCALE: f32 = 4.0;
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

/// Normalized tile rendering request (`[0, 1]` top-left coords, scale in `[MIN, MAX]`).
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

macro_rules! chk {
    ($c:expr => $e:expr) => {
        if !($c) {
            return Err($e);
        }
    };
}

fn invalid_tile(msg: impl Into<String>) -> PdfNativeError {
    PdfNativeError::InvalidTileRequest(msg.into())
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
        chk! { [self.x, self.y, self.width, self.height, self.scale].iter().all(|v| v.is_finite()) => invalid_tile("瓦片坐标或缩放包含非有限值") }
        chk! { self.x >= 0.0 && self.y >= 0.0 && self.width > 0.0 && self.height > 0.0 => invalid_tile("瓦片坐标必须非负且宽高大于 0") }
        chk! { self.x + self.width <= 1.0001 && self.y + self.height <= 1.0001 => invalid_tile("瓦片区域超出归一化边界 [0, 1]") }
        chk! { (MIN_TILE_SCALE..=MAX_TILE_SCALE).contains(&self.scale) => invalid_tile(format!("缩放倍率超出范围 [{MIN_TILE_SCALE}, {MAX_TILE_SCALE}]: {}", self.scale)) }
        Ok(())
    }
    pub fn compute_pixel_size(
        &self,
        page_w: f32,
        page_h: f32,
    ) -> Result<(u32, u32), PdfNativeError> {
        self.validate()?;
        chk! { page_w.is_finite() && page_h.is_finite() && page_w > 0.0 && page_h > 0.0 => invalid_tile("页面尺寸无效") }
        let (px_w, px_h) = (
            (page_w * self.width * self.scale).ceil(),
            (page_h * self.height * self.scale).ceil(),
        );
        chk! { px_w.is_finite() && px_h.is_finite() && px_w >= 1.0 && px_h >= 1.0 => invalid_tile("计算像素尺寸无效") }
        chk! { px_w <= MAX_TILE_EDGE_PX as f32 && px_h <= MAX_TILE_EDGE_PX as f32 => invalid_tile(format!("瓦片像素尺寸超过上限 ({MAX_TILE_EDGE_PX}px): {px_w}x{px_h}")) }
        let (w, h) = (px_w as u32, px_h as u32);
        let total = (w as usize)
            .checked_mul(h as usize)
            .and_then(|p| p.checked_mul(4))
            .ok_or_else(|| invalid_tile("瓦片内存大小溢出"))?;
        chk! { total <= MAX_TILE_BYTES => invalid_tile(format!("瓦片内存超过上限 ({MAX_TILE_BYTES} 字节)")) }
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
        (0.0, 0.0, 1.0, 1.0, 1.5, false);
    for pair in query
        .into_iter()
        .flat_map(|q| q.split('&'))
        .filter(|p| !p.is_empty())
    {
        let (k, v) = pair
            .split_once('=')
            .ok_or_else(|| invalid_tile(format!("查询参数格式错误: {pair}")))?;
        let slot = match k {
            "x" => Some(&mut x),
            "y" => Some(&mut y),
            "w" => Some(&mut width),
            "h" => Some(&mut height),
            "scale" => Some(&mut scale),
            "dark" => {
                dark = match v {
                    "1" | "true" => true,
                    "0" | "false" => false,
                    _ => return Err(invalid_tile(format!("dark 参数无效: {v}"))),
                };
                None
            }
            _ => None,
        };
        if let Some(s) = slot {
            *s = v
                .parse::<f32>()
                .ok()
                .filter(|n| n.is_finite())
                .ok_or_else(|| invalid_tile(format!("{k} 不是有效有限数字: {v}")))?;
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

/// Scale the in-memory tile cache budget to host unified memory.
pub fn recommended_tile_cache_bytes(total_mem_mb: u64) -> usize {
    if total_mem_mb >= 24 * 1024 {
        256 * 1024 * 1024
    } else if total_mem_mb >= 15 * 1024 {
        128 * 1024 * 1024
    } else {
        64 * 1024 * 1024
    }
}

struct LruNode<K, V> {
    key: K,
    val: V,
    bytes: usize,
    prev: Option<usize>,
    next: Option<usize>,
}

/// O(1) byte- and entry-bounded LRU cache shared by PDF tile cache and MDX record cache.
pub(crate) struct ByteLruCache<K, V> {
    max_bytes: usize,
    max_entries: usize,
    bytes_used: usize,
    map: HashMap<K, usize>,
    nodes: Vec<Option<LruNode<K, V>>>,
    free: Vec<usize>,
    head: Option<usize>,
    tail: Option<usize>,
}

impl<K: Eq + Hash + Clone, V> ByteLruCache<K, V> {
    pub(crate) fn new(max_bytes: usize, max_entries: usize) -> Self {
        Self {
            max_bytes,
            max_entries,
            bytes_used: 0,
            map: HashMap::new(),
            nodes: Vec::new(),
            free: Vec::new(),
            head: None,
            tail: None,
        }
    }
    fn unlink(&mut self, i: usize) {
        let (prev, next) = self.nodes[i].as_ref().map(|n| (n.prev, n.next)).unwrap();
        match prev {
            Some(p) => self.nodes[p].as_mut().unwrap().next = next,
            None => self.head = next,
        }
        match next {
            Some(nx) => self.nodes[nx].as_mut().unwrap().prev = prev,
            None => self.tail = prev,
        }
        let n = self.nodes[i].as_mut().unwrap();
        (n.prev, n.next) = (None, None);
    }
    fn push_tail(&mut self, i: usize) {
        let t = self.tail.replace(i);
        let n = self.nodes[i].as_mut().unwrap();
        (n.prev, n.next) = (t, None);
        match t {
            Some(t) => self.nodes[t].as_mut().unwrap().next = Some(i),
            None => self.head = Some(i),
        }
    }
    fn remove_at(&mut self, i: usize) -> Option<LruNode<K, V>> {
        self.unlink(i);
        let node = self.nodes[i].take()?;
        self.bytes_used = self.bytes_used.saturating_sub(node.bytes);
        self.free.push(i);
        Some(node)
    }
    pub(crate) fn get(&mut self, key: &K) -> Option<&V> {
        let &i = self.map.get(key)?;
        if self.tail != Some(i) {
            self.unlink(i);
            self.push_tail(i);
        }
        self.nodes[i].as_ref().map(|n| &n.val)
    }
    pub(crate) fn insert(&mut self, key: K, val: V, bytes: usize) {
        if bytes > self.max_bytes || self.max_entries == 0 {
            return;
        }
        if let Some(old) = self.map.remove(&key) {
            let _ = self.remove_at(old);
        }
        while self.map.len() >= self.max_entries
            || self.bytes_used.saturating_add(bytes) > self.max_bytes
        {
            let Some(h) = self.head else { break };
            if let Some(ev) = self.remove_at(h) {
                self.map.remove(&ev.key);
            }
        }
        let node = LruNode {
            key: key.clone(),
            val,
            bytes,
            prev: None,
            next: None,
        };
        let i = match self.free.pop() {
            Some(slot) => {
                self.nodes[slot] = Some(node);
                slot
            }
            None => {
                self.nodes.push(Some(node));
                self.nodes.len() - 1
            }
        };
        self.bytes_used += bytes;
        self.push_tail(i);
        self.map.insert(key, i);
    }
    pub(crate) fn retain(&mut self, mut keep: impl FnMut(&K) -> bool) {
        let drop_keys: Vec<_> = self.map.keys().filter(|k| !keep(k)).cloned().collect();
        for k in drop_keys {
            if let Some(i) = self.map.remove(&k) {
                let _ = self.remove_at(i);
            }
        }
    }
    pub(crate) fn clear(&mut self) {
        self.map.clear();
        self.nodes.clear();
        self.free.clear();
        (self.head, self.tail, self.bytes_used) = (None, None, 0);
    }
    pub(crate) fn len(&self) -> usize {
        self.map.len()
    }
    pub(crate) fn bytes_used(&self) -> usize {
        self.bytes_used
    }
    pub(crate) fn max_bytes(&self) -> usize {
        self.max_bytes
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TileResult {
    pub width: u32,
    pub height: u32,
    pub png_bytes: Vec<u8>,
    pub from_cache: bool,
}

impl TileResult {
    pub fn content_type(&self) -> &'static str {
        if self.png_bytes.starts_with(&[0xFF, 0xD8]) {
            "image/jpeg"
        } else {
            "image/png"
        }
    }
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
    lru: ByteLruCache<TileCacheKey, (u32, u32, Arc<[u8]>)>,
    hits: u64,
    misses: u64,
}

/// Bounded byte-budgeted O(1) LRU cache for rendered PDF tiles (`Arc<[u8]>`).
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
                lru: ByteLruCache::new(max_bytes.max(1024), usize::MAX),
                hits: 0,
                misses: 0,
            }),
        }
    }
    fn lock(&self) -> std::sync::MutexGuard<'_, TileCacheInner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }
    pub fn get_shared(&self, key: &TileCacheKey) -> Option<(u32, u32, Arc<[u8]>)> {
        let mut inner = self.lock();
        let found = inner.lru.get(key).cloned();
        if found.is_some() {
            inner.hits += 1
        } else {
            inner.misses += 1
        }
        found
    }
    pub fn insert_shared(&self, key: TileCacheKey, width: u32, height: u32, bytes: Arc<[u8]>) {
        let len = bytes.len();
        self.lock().lru.insert(key, (width, height, bytes), len);
    }
    pub fn get(&self, key: &TileCacheKey) -> Option<TileResult> {
        self.get_shared(key).map(|(width, height, b)| TileResult {
            width,
            height,
            png_bytes: b.to_vec(),
            from_cache: true,
        })
    }
    pub fn insert(&self, key: TileCacheKey, v: TileResult) {
        self.insert_shared(key, v.width, v.height, Arc::from(v.png_bytes));
    }
    pub fn invalidate_doc(&self, doc_id: &str) {
        self.lock().lru.retain(|k| k.doc_id != doc_id);
    }
    pub fn clear(&self) {
        self.lock().lru.clear();
    }
    pub fn stats(&self) -> TileCacheStats {
        let i = self.lock();
        TileCacheStats {
            entries: i.lru.len(),
            bytes_used: i.lru.bytes_used(),
            max_bytes: i.lru.max_bytes(),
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
    fn render_display_tile(&self, req: &TileRequest) -> Result<TileResult, PdfNativeError> {
        self.render_tile(req)
    }
    fn render_page_jpeg(
        &self,
        doc_id: &str,
        page_idx: u32,
        dpi: u32,
        max_edge_px: u32,
    ) -> Result<RenderedImage, PdfNativeError> {
        let info = self.page_info(doc_id, page_idx)?;
        let scale = (dpi.clamp(72, 300) as f32 / 72.0)
            .min(
                max_edge_px.clamp(64, MAX_TILE_EDGE_PX) as f32
                    / info.width_pt.max(info.height_pt).max(1.0),
            )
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

/// Convert a PDF bottom-left-origin rect to normalized top-left [`NormalizedRect`].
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

#[inline]
fn rgb_chroma_luma(r: u8, g: u8, b: u8) -> (u8, u32) {
    (
        r.max(g).max(b) - r.min(g).min(b),
        (77 * u32::from(r) + 150 * u32::from(g) + 29 * u32::from(b)) >> 8,
    )
}

/// Luminance- and chroma-aware in-place dark-mode filter leaving photo blocks untouched.
pub fn dark_filter_preserve_images(rgba: &mut [u8], width: usize, height: usize) {
    let Some(expected) = width.checked_mul(height).and_then(|p| p.checked_mul(4)) else {
        return;
    };
    if width == 0 || height == 0 || rgba.len() < expected {
        return;
    }
    const BLOCK: usize = 8;
    const STRIP: usize = BLOCK * 4;
    let (row_bytes, bx_n, by_n) = (width * 4, width.div_ceil(BLOCK), height.div_ceil(BLOCK));
    let (mut preserve, mut accs) = (vec![0u8; bx_n * by_n], vec![BlockAcc::default(); bx_n]);
    for (by, band) in rgba[..expected].chunks(row_bytes * BLOCK).enumerate() {
        accs.fill(BlockAcc::default());
        for row in band.chunks_exact(row_bytes) {
            for (bx, chunk) in row.chunks(STRIP).enumerate() {
                let a = &mut accs[bx];
                if is_all_white_strip(chunk) {
                    (a.count, a.sum, a.sq_sum) = (a.count + 8, a.sum + 2040, a.sq_sum + 520_200);
                    continue;
                }
                for &[r, g, b, al] in chunk.as_chunks::<4>().0 {
                    if al < 16 {
                        continue;
                    }
                    let (chroma, luma) = rgb_chroma_luma(r, g, b);
                    a.colorful += u16::from(chroma > 24);
                    a.midtone += u16::from(luma > 56 && luma < 199);
                    (a.sum, a.sq_sum, a.count) =
                        (a.sum + luma, a.sq_sum + luma * luma, a.count + 1);
                }
            }
        }
        for (bx, a) in accs.iter().enumerate() {
            let cnt = u64::from(a.count);
            if cnt == 0 {
                continue;
            }
            let colorful = u64::from(a.colorful) * 25 >= cnt * 2;
            let var_ok = (u64::from(a.sq_sum) * cnt).saturating_sub(u64::from(a.sum).pow(2)) * 10
                >= 5202 * cnt * cnt;
            if colorful || (u64::from(a.midtone) * 20 >= cnt * 9 && var_ok) {
                preserve[by * bx_n + bx] = 1;
            }
        }
    }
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
    for (by, band) in rgba[..expected].chunks_mut(row_bytes * BLOCK).enumerate() {
        let mask_row = &dilated[by * bx_n..(by + 1) * bx_n];
        for row in band.chunks_exact_mut(row_bytes) {
            for (bx, chunk) in row.chunks_mut(STRIP).enumerate() {
                if mask_row[bx] != 0 {
                    continue;
                }
                if is_all_white_strip(chunk) {
                    chunk.copy_from_slice(&WHITE_DARK_STRIP);
                    continue;
                }
                for px in chunk.as_chunks_mut::<4>().0 {
                    let (chroma, luma) = rgb_chroma_luma(px[0], px[1], px[2]);
                    if px[3] >= 16 && chroma <= 40 {
                        px[..3].copy_from_slice(&DARK_LUT[luma as usize]);
                    }
                }
            }
        }
    }
}

/// Encode tightly packed RGBA8 pixels as PNG using streaming row-by-row `flate2`.
pub fn encode_png_rgba(rgba: &[u8], width: u32, height: u32) -> Result<Vec<u8>, PdfNativeError> {
    let err = |msg: &str| PdfNativeError::RenderFailed(msg.into());
    let expected = (width as usize)
        .checked_mul(height as usize)
        .and_then(|p| p.checked_mul(4))
        .ok_or_else(|| err("PNG 尺寸溢出"))?;
    if width == 0 || height == 0 || rgba.len() < expected {
        return Err(err("PNG 输入像素缓冲区无效"));
    }
    let mut out = Vec::with_capacity(64 + (expected / 16).min(512 * 1024));
    out.extend_from_slice(b"\x89PNG\r\n\x1a\n");
    let mut ihdr = [0u8; 13];
    ihdr[0..4].copy_from_slice(&width.to_be_bytes());
    ihdr[4..8].copy_from_slice(&height.to_be_bytes());
    (ihdr[8], ihdr[9]) = (8, 6);
    out.extend_from_slice(&13u32.to_be_bytes());
    out.extend_from_slice(b"IHDR");
    out.extend_from_slice(&ihdr);
    let mut ihdr_crc = flate2::Crc::new();
    ihdr_crc.update(&out[12..]);
    out.extend_from_slice(&ihdr_crc.sum().to_be_bytes());
    let idat_len_pos = out.len();
    out.extend_from_slice(b"\0\0\0\0IDAT");
    let idat_start = out.len();
    let mut enc = ZlibEncoder::new(out, Compression::fast());
    for row in rgba[..expected].chunks_exact(width as usize * 4) {
        enc.write_all(&[0])
            .and_then(|()| enc.write_all(row))
            .map_err(|e| err(&format!("PNG 压缩失败: {e}")))?;
    }
    let mut out = enc
        .finish()
        .map_err(|e| err(&format!("PNG 结束失败: {e}")))?;
    let idat_len = u32::try_from(out.len() - idat_start).map_err(|_| err("PNG IDAT 长度溢出"))?;
    out[idat_len_pos..idat_len_pos + 4].copy_from_slice(&idat_len.to_be_bytes());
    let mut idat_crc = flate2::Crc::new();
    idat_crc.update(&out[idat_len_pos + 4..]);
    out.extend_from_slice(&idat_crc.sum().to_be_bytes());
    out.extend_from_slice(&[0, 0, 0, 0, b'I', b'E', b'N', b'D', 0xAE, 0x42, 0x60, 0x82]);
    Ok(out)
}

/// Stub backend used on non-macOS targets.
#[derive(Debug, Default)]
pub struct FallbackPdfBackend;

macro_rules! unsupported_fns {
    ($($name:ident($($arg:ty),*) -> $ret:ty;)*) => {
        $(fn $name(&self, $(_: $arg),*) -> Result<$ret, PdfNativeError> { Err(PdfNativeError::UnsupportedPlatform) })*
    };
}

impl NativePdfBackend for FallbackPdfBackend {
    fn is_available(&self) -> bool {
        false
    }
    fn close_document(&self, _: &str) {}
    unsupported_fns! {
        open_document(&str, &std::path::Path) -> u32;
        page_count(&str) -> u32;
        page_info(&str, u32) -> PdfPageInfo;
        render_tile(&TileRequest) -> TileResult;
        extract_line_rects(&str, u32) -> Vec<NativeLineRect>;
        extract_toc(&str) -> Vec<PdfTocEntry>;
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

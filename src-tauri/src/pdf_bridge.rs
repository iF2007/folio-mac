#[cfg(target_os = "macos")]
use std::collections::HashMap;
#[cfg(target_os = "macos")]
use std::ffi::{c_char, c_void, CString};
#[cfg(target_os = "macos")]
use std::path::Path;
#[cfg(target_os = "macos")]
use std::sync::Mutex;

use folio_core::{
    NativeLineRect, NativePdfBackend, PdfNativeError, PdfPageInfo, PdfTocEntry, TileRequest,
    TileResult,
};

#[cfg(target_os = "macos")]
extern "C" {
    fn folio_pdf_open(path_utf8: *const c_char) -> *mut c_void;
    fn folio_pdf_close(handle: *mut c_void);
    fn folio_pdf_page_count(handle: *mut c_void) -> i32;
    fn folio_pdf_page_info(
        handle: *mut c_void,
        page_idx: i32,
        out_w: *mut f32,
        out_h: *mut f32,
        out_rot: *mut i32,
    ) -> i32;
    fn folio_pdf_render_tile(
        handle: *mut c_void,
        page_idx: i32,
        nx: f32,
        ny: f32,
        nw: f32,
        nh: f32,
        scale: f32,
        dark_preserve_images: bool,
        out_w: *mut i32,
        out_h: *mut i32,
        out_len: *mut i32,
    ) -> *mut u8;
    fn folio_pdf_extract_line_rects_json(
        handle: *mut c_void,
        page_idx: i32,
        out_len: *mut i32,
    ) -> *mut u8;
    fn folio_pdf_extract_toc_json(handle: *mut c_void, out_len: *mut i32) -> *mut u8;
    fn folio_pdf_free_buffer(ptr: *mut c_void, len: i32);
}

#[cfg(target_os = "macos")]
struct SendHandle(*mut c_void);
#[cfg(target_os = "macos")]
unsafe impl Send for SendHandle {}
#[cfg(target_os = "macos")]
unsafe impl Sync for SendHandle {}

#[cfg(target_os = "macos")]
impl Drop for SendHandle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { folio_pdf_close(self.0) };
            self.0 = std::ptr::null_mut();
        }
    }
}

#[cfg(target_os = "macos")]
pub struct MacOsPdfBridge {
    handles: Mutex<HashMap<String, SendHandle>>,
}

#[cfg(target_os = "macos")]
impl Default for MacOsPdfBridge {
    fn default() -> Self {
        Self {
            handles: Mutex::new(HashMap::new()),
        }
    }
}

#[cfg(target_os = "macos")]
impl MacOsPdfBridge {
    fn read_owned_bytes(ptr: *mut u8, len: i32) -> Vec<u8> {
        if ptr.is_null() || len <= 0 {
            return Vec::new();
        }
        let slice = unsafe { std::slice::from_raw_parts(ptr, len as usize) };
        let copy = slice.to_vec();
        unsafe { folio_pdf_free_buffer(ptr as *mut c_void, len) };
        copy
    }
}

#[cfg(target_os = "macos")]
impl NativePdfBackend for MacOsPdfBridge {
    fn is_available(&self) -> bool {
        true
    }

    fn open_document(&self, doc_id: &str, file_path: &Path) -> Result<u32, PdfNativeError> {
        let path_str = file_path
            .to_str()
            .ok_or_else(|| PdfNativeError::RenderFailed("文件路径不是有效 UTF-8".into()))?;
        let c_path = CString::new(path_str)
            .map_err(|_| PdfNativeError::RenderFailed("文件路径包含空字节".into()))?;
        let ptr = unsafe { folio_pdf_open(c_path.as_ptr()) };
        if ptr.is_null() {
            return Err(PdfNativeError::RenderFailed(format!(
                "无法通过 PDFKit 打开文档: {path_str}"
            )));
        }
        let count = unsafe { folio_pdf_page_count(ptr) };
        if count < 0 {
            unsafe { folio_pdf_close(ptr) };
            return Err(PdfNativeError::RenderFailed("读取 PDF 页数失败".into()));
        }
        let mut map = self
            .handles
            .lock()
            .map_err(|_| PdfNativeError::RenderFailed("PDF 句柄锁异常".into()))?;
        map.insert(doc_id.to_string(), SendHandle(ptr));
        Ok(count as u32)
    }

    fn close_document(&self, doc_id: &str) {
        if let Ok(mut map) = self.handles.lock() {
            map.remove(doc_id);
        }
    }

    fn page_count(&self, doc_id: &str) -> Result<u32, PdfNativeError> {
        let map = self
            .handles
            .lock()
            .map_err(|_| PdfNativeError::RenderFailed("PDF 句柄锁异常".into()))?;
        let h = map
            .get(doc_id)
            .ok_or_else(|| PdfNativeError::DocumentNotOpen(doc_id.to_string()))?;
        let c = unsafe { folio_pdf_page_count(h.0) };
        if c < 0 {
            return Err(PdfNativeError::RenderFailed("读取 PDF 页数失败".into()));
        }
        Ok(c as u32)
    }

    fn page_info(&self, doc_id: &str, page_idx: u32) -> Result<PdfPageInfo, PdfNativeError> {
        let map = self
            .handles
            .lock()
            .map_err(|_| PdfNativeError::RenderFailed("PDF 句柄锁异常".into()))?;
        let h = map
            .get(doc_id)
            .ok_or_else(|| PdfNativeError::DocumentNotOpen(doc_id.to_string()))?;
        let mut w = 0_f32;
        let mut ht = 0_f32;
        let mut rot = 0_i32;
        let rc = unsafe { folio_pdf_page_info(h.0, page_idx as i32, &mut w, &mut ht, &mut rot) };
        if rc != 0 {
            let total = unsafe { folio_pdf_page_count(h.0) }.max(0) as u32;
            return Err(PdfNativeError::PageOutOfRange {
                page_idx,
                page_count: total,
            });
        }
        Ok(PdfPageInfo {
            page_idx,
            width_pt: w,
            height_pt: ht,
            rotation_deg: rot,
        })
    }

    fn render_tile(&self, req: &TileRequest) -> Result<TileResult, PdfNativeError> {
        req.validate()?;
        let map = self
            .handles
            .lock()
            .map_err(|_| PdfNativeError::RenderFailed("PDF 句柄锁异常".into()))?;
        let h = map
            .get(&req.doc_id)
            .ok_or_else(|| PdfNativeError::DocumentNotOpen(req.doc_id.clone()))?;
        let mut out_w = 0_i32;
        let mut out_h = 0_i32;
        let mut out_len = 0_i32;
        let ptr = unsafe {
            folio_pdf_render_tile(
                h.0,
                req.page_idx as i32,
                req.x,
                req.y,
                req.width,
                req.height,
                req.scale,
                req.dark_mode_preserve_images,
                &mut out_w,
                &mut out_h,
                &mut out_len,
            )
        };
        if ptr.is_null() || out_w <= 0 || out_h <= 0 || out_len <= 0 {
            return Err(PdfNativeError::RenderFailed(
                "CoreGraphics 瓦片渲染失败".into(),
            ));
        }
        let rgba = Self::read_owned_bytes(ptr, out_len);
        let png_bytes = folio_core::encode_png_rgba(&rgba, out_w as u32, out_h as u32)?;
        Ok(TileResult {
            width: out_w as u32,
            height: out_h as u32,
            png_bytes,
            from_cache: false,
        })
    }

    fn extract_line_rects(
        &self,
        doc_id: &str,
        page_idx: u32,
    ) -> Result<Vec<NativeLineRect>, PdfNativeError> {
        let map = self
            .handles
            .lock()
            .map_err(|_| PdfNativeError::RenderFailed("PDF 句柄锁异常".into()))?;
        let h = map
            .get(doc_id)
            .ok_or_else(|| PdfNativeError::DocumentNotOpen(doc_id.to_string()))?;
        let mut out_len = 0_i32;
        let ptr = unsafe { folio_pdf_extract_line_rects_json(h.0, page_idx as i32, &mut out_len) };
        if ptr.is_null() || out_len <= 0 {
            return Ok(Vec::new());
        }
        let bytes = Self::read_owned_bytes(ptr, out_len);
        #[derive(serde::Deserialize)]
        struct RawSwiftLineRect {
            text: String,
            x0: f32,
            y0: f32,
            x1: f32,
            y1: f32,
        }
        let raw: Vec<RawSwiftLineRect> = serde_json::from_slice(&bytes)
            .map_err(|e| PdfNativeError::RenderFailed(format!("解析原生字符矩形失败: {e}")))?;
        let out = raw
            .into_iter()
            .filter_map(|r| {
                folio_core::NormalizedRect::clamped(r.x0, r.y0, r.x1, r.y1)
                    .ok()
                    .map(|bbox| NativeLineRect { text: r.text, bbox })
            })
            .collect();
        Ok(out)
    }

    fn extract_toc(&self, doc_id: &str) -> Result<Vec<PdfTocEntry>, PdfNativeError> {
        let map = self
            .handles
            .lock()
            .map_err(|_| PdfNativeError::RenderFailed("PDF 句柄锁异常".into()))?;
        let h = map
            .get(doc_id)
            .ok_or_else(|| PdfNativeError::DocumentNotOpen(doc_id.to_string()))?;
        let mut out_len = 0_i32;
        let ptr = unsafe { folio_pdf_extract_toc_json(h.0, &mut out_len) };
        if ptr.is_null() || out_len <= 0 {
            return Ok(Vec::new());
        }
        let bytes = Self::read_owned_bytes(ptr, out_len);
        serde_json::from_slice(&bytes)
            .map_err(|e| PdfNativeError::RenderFailed(format!("解析 PDF 目录失败: {e}")))
    }
}

pub fn create_platform_pdf_backend() -> Box<dyn NativePdfBackend> {
    #[cfg(target_os = "macos")]
    {
        Box::new(MacOsPdfBridge::default())
    }
    #[cfg(not(target_os = "macos"))]
    {
        Box::new(folio_core::FallbackPdfBackend)
    }
}

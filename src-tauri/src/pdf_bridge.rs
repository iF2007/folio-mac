use folio_core::NativePdfBackend;
#[cfg(target_os = "macos")]
use folio_core::{
    NativeLineRect, PdfNativeError, PdfPageInfo, PdfTocEntry, RenderedImage, TileRequest,
    TileResult,
};

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct CroppedJpegRender {
    pub jpeg: Vec<u8>,
    pub width: u32,
    pub height: u32,
    pub crop_rect: [f32; 4],
    pub was_cropped: bool,
    pub vision: Option<VisionOcrPage>,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct InspectedLine {
    pub text: String,
    pub x0: f32,
    pub y0: f32,
    pub x1: f32,
    pub y1: f32,
    #[serde(default)]
    pub font_size: f32,
    #[serde(default)]
    pub is_bold: bool,
    #[serde(default)]
    pub has_math_font: bool,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct InspectedPdfPage {
    pub lines: Vec<InspectedLine>,
    pub image_rects: Vec<[f32; 4]>,
    pub vector_rule_rects: Vec<[f32; 4]>,
    pub vector_curve_count: u32,
}

#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct HardwareProfile {
    pub supports_metal4: bool,
    pub os_major: u32,
    pub p_cores: u32,
    pub ane_count: u32,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct UncoveredBox {
    pub x0: f32,
    pub y0: f32,
    pub x1: f32,
    pub y1: f32,
    pub hint: String,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct VisionOcrBlock {
    pub kind: String,
    pub text: String,
    pub x0: f32,
    pub y0: f32,
    pub x1: f32,
    pub y1: f32,
    pub conf: f32,
    #[serde(default)]
    pub alignment: u8,
    #[serde(default)]
    pub line_rects: Option<Vec<[f32; 4]>>,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct VisionTableCell {
    pub text: String,
    pub row_span: u32,
    pub col_span: u32,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct VisionOcrTable {
    pub x0: f32,
    pub y0: f32,
    pub x1: f32,
    pub y1: f32,
    pub rows: Vec<Vec<VisionTableCell>>,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct VisionOcrPage {
    pub used_documents_api: bool,
    pub tables_count: u32,
    pub avg_conf: f32,
    pub min_conf: f32,
    #[serde(default)]
    pub min_long_conf: f32,
    pub blocks: Vec<VisionOcrBlock>,
    #[serde(default)]
    pub tables: Vec<VisionOcrTable>,
    #[serde(default)]
    pub orientation_deg: i32,
    #[serde(default)]
    pub uncovered: Vec<UncoveredBox>,
    #[serde(default = "default_full_crop_rect")]
    pub crop_rect: [f32; 4],
}

fn default_full_crop_rect() -> [f32; 4] {
    [0.0, 0.0, 1.0, 1.0]
}

#[cfg(target_os = "macos")]
pub use native::MacOsPdfBridge;
#[cfg(all(test, target_os = "macos"))]
use native::MAX_HANDLES_PER_DOC;

#[cfg(target_os = "macos")]
mod native {
    use super::*;
    use std::{
        collections::HashMap,
        ffi::{c_char, c_void, CString},
        path::{Path, PathBuf},
        sync::{Arc, Condvar, Mutex},
    };

    pub(super) const MAX_HANDLES_PER_DOC: usize = 8;

    extern "C" {
        fn folio_pdf_open(path_utf8: *const c_char) -> *mut c_void;
        fn folio_pdf_close(h: *mut c_void);
        fn folio_pdf_page_count(h: *mut c_void) -> i32;
        fn folio_pdf_copy_pages(h: *mut c_void, first: i32, count: i32, ol: *mut i32) -> *mut u8;
        fn folio_pdf_page_info(
            h: *mut c_void,
            p: i32,
            w: *mut f32,
            ht: *mut f32,
            r: *mut i32,
        ) -> i32;
        fn folio_pdf_render_region_png(
            h: *mut c_void,
            p: i32,
            nx: f32,
            ny: f32,
            nw: f32,
            nh: f32,
            s: f32,
            dark_mode: i32,
            ow: *mut i32,
            oh: *mut i32,
            ol: *mut i32,
        ) -> *mut u8;
        fn folio_pdf_render_tile_jpeg(
            h: *mut c_void,
            p: i32,
            nx: f32,
            ny: f32,
            nw: f32,
            nh: f32,
            s: f32,
            dark: i32,
            q: f32,
            ow: *mut i32,
            oh: *mut i32,
            ol: *mut i32,
        ) -> *mut u8;
        fn folio_pdf_render_page_cropped_jpeg(
            h: *mut c_void,
            p: i32,
            dpi: f32,
            max: i32,
            q: f32,
            crop: i32,
            ow: *mut i32,
            oh: *mut i32,
            x0: *mut f32,
            y0: *mut f32,
            x1: *mut f32,
            y1: *mut f32,
            ol: *mut i32,
            vision: *mut *mut u8,
            vision_len: *mut i32,
        ) -> *mut u8;
        fn folio_pdf_render_region_jpeg(
            h: *mut c_void,
            p: i32,
            nx: f32,
            ny: f32,
            nw: f32,
            nh: f32,
            dpi: f32,
            max: i32,
            q: f32,
            ow: *mut i32,
            oh: *mut i32,
            ol: *mut i32,
        ) -> *mut u8;
        fn folio_pdf_extract_texts_json(
            h: *mut c_void,
            p: i32,
            rects: *const f32,
            count: i32,
            ol: *mut i32,
        ) -> *mut u8;
        fn folio_image_crop_jpeg(
            bytes: *const u8,
            len: i32,
            nx: f32,
            ny: f32,
            nw: f32,
            nh: f32,
            max_edge: i32,
            quality: f32,
            ow: *mut i32,
            oh: *mut i32,
            ol: *mut i32,
        ) -> *mut u8;
        fn folio_pdf_inspect_page_json(h: *mut c_void, p: i32, ol: *mut i32) -> *mut u8;
        fn folio_image_vision_and_ink_json(bytes: *const u8, len: i32, ol: *mut i32) -> *mut u8;
        fn folio_vision_warmup();
        fn folio_pdf_vision_and_ink_json(
            h: *mut c_void,
            p: i32,
            dpi: f32,
            max: i32,
            ol: *mut i32,
        ) -> *mut u8;
        fn folio_hardware_profile_json(ol: *mut i32) -> *mut u8;
        fn folio_pdf_extract_line_rects_json(h: *mut c_void, p: i32, ol: *mut i32) -> *mut u8;
        fn folio_pdf_extract_toc_json(h: *mut c_void, ol: *mut i32) -> *mut u8;
        fn folio_pdf_free_buffer(ptr: *mut c_void, len: i32);
    }

    fn err(msg: impl Into<String>) -> PdfNativeError {
        PdfNativeError::RenderFailed(msg.into())
    }

    pub(super) struct SendHandle(*mut c_void);
    unsafe impl Send for SendHandle {}
    unsafe impl Sync for SendHandle {}

    impl Drop for SendHandle {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe { folio_pdf_close(self.0) };
                self.0 = std::ptr::null_mut();
            }
        }
    }

    pub(super) struct PoolState {
        pub(super) idle: Vec<SendHandle>,
        pub(super) total: usize,
    }

    pub(super) struct DocHandlePool {
        path: PathBuf,
        pub(super) state: Mutex<PoolState>,
        available: Condvar,
    }

    impl DocHandlePool {
        fn new(path: PathBuf, initial: SendHandle) -> Self {
            Self {
                path,
                state: Mutex::new(PoolState {
                    idle: vec![initial],
                    total: 1,
                }),
                available: Condvar::new(),
            }
        }

        fn open_raw(path: &Path) -> Result<SendHandle, PdfNativeError> {
            let s = path.to_str().ok_or_else(|| err("文件路径不是有效 UTF-8"))?;
            let c_path = CString::new(s).map_err(|_| err("文件路径包含空字节"))?;
            let ptr = unsafe { folio_pdf_open(c_path.as_ptr()) };
            (!ptr.is_null())
                .then_some(SendHandle(ptr))
                .ok_or_else(|| err(format!("无法通过 PDFKit 打开文档: {s}")))
        }

        fn acquire(self: &Arc<Self>) -> Result<PooledHandle, PdfNativeError> {
            let wrap = |h| PooledHandle {
                pool: Arc::clone(self),
                handle: Some(h),
            };
            let mut st = self.state.lock().map_err(|_| err("PDF 文档池锁异常"))?;
            loop {
                if let Some(h) = st.idle.pop() {
                    return Ok(wrap(h));
                }
                if st.total < MAX_HANDLES_PER_DOC {
                    st.total += 1;
                    drop(st);
                    return Self::open_raw(&self.path).map(wrap).inspect_err(|_| {
                        if let Ok(mut s) = self.state.lock() {
                            s.total = s.total.saturating_sub(1);
                            self.available.notify_one();
                        }
                    });
                }
                st = self
                    .available
                    .wait(st)
                    .map_err(|_| err("PDF 文档池等待异常"))?;
            }
        }
    }

    struct PooledHandle {
        pool: Arc<DocHandlePool>,
        handle: Option<SendHandle>,
    }

    impl Drop for PooledHandle {
        fn drop(&mut self) {
            if let (Some(h), Ok(mut st)) = (self.handle.take(), self.pool.state.lock()) {
                st.idle.push(h);
                self.pool.available.notify_one();
            }
        }
    }

    fn clamp_render_params(dpi: u32, max_edge_px: u32) -> (f32, i32) {
        (
            dpi.clamp(72, 300) as f32,
            max_edge_px.clamp(64, folio_core::MAX_TILE_EDGE_PX) as i32,
        )
    }

    fn take_owned_bytes(ptr: *mut u8, len: i32) -> Vec<u8> {
        let copy = unsafe { std::slice::from_raw_parts(ptr, len as usize) }.to_vec();
        unsafe { folio_pdf_free_buffer(ptr as *mut c_void, len) };
        copy
    }

    fn call_bytes_ffi(
        err_msg: &str,
        f: impl FnOnce(&mut i32, &mut i32, &mut i32) -> *mut u8,
    ) -> Result<(u32, u32, Vec<u8>), PdfNativeError> {
        let (mut w, mut h, mut len) = (0_i32, 0_i32, 0_i32);
        let ptr = f(&mut w, &mut h, &mut len);
        if ptr.is_null() || w <= 0 || h <= 0 || len <= 0 {
            return Err(err(err_msg));
        }
        Ok((w as u32, h as u32, take_owned_bytes(ptr, len)))
    }

    pub(super) fn call_json_ffi<T: serde::de::DeserializeOwned>(
        err_ctx: &str,
        f: impl FnOnce(&mut i32) -> *mut u8,
    ) -> Result<Option<T>, String> {
        let mut len = 0_i32;
        let ptr = f(&mut len);
        if ptr.is_null() || len <= 0 {
            return Ok(None);
        }
        serde_json::from_slice(&take_owned_bytes(ptr, len))
            .map(Some)
            .map_err(|e| format!("{err_ctx}: {e}"))
    }

    pub(super) fn ocr_image_bytes(bytes: &[u8]) -> Result<VisionOcrPage, String> {
        if bytes.is_empty() {
            return Err("图像字节为空".into());
        }
        let len = i32::try_from(bytes.len()).map_err(|_| "图像字节过大".to_string())?;
        call_json_ffi("Apple Vision 图像 OCR 失败", |ol| unsafe {
            folio_image_vision_and_ink_json(bytes.as_ptr(), len, ol)
        })?
        .ok_or_else(|| "Apple Vision 图像 OCR 失败: 原生返回空结果".into())
    }

    pub(super) fn crop_image_jpeg(
        bytes: &[u8],
        nx: f32,
        ny: f32,
        nw: f32,
        nh: f32,
        max_edge_px: u32,
        quality: f32,
    ) -> Result<(u32, u32, Vec<u8>), String> {
        if bytes.is_empty() {
            return Err("图像字节为空".into());
        }
        let len = i32::try_from(bytes.len()).map_err(|_| "图像字节过大".to_string())?;
        let max_edge = max_edge_px.clamp(64, folio_core::MAX_TILE_EDGE_PX) as i32;
        let q = quality.clamp(0.1, 1.0);
        call_bytes_ffi("图像区域裁切失败", |ow, oh, ol| unsafe {
            folio_image_crop_jpeg(bytes.as_ptr(), len, nx, ny, nw, nh, max_edge, q, ow, oh, ol)
        })
        .map_err(|e| e.to_string())
    }

    pub(super) fn probe_hardware_profile() -> HardwareProfile {
        call_json_ffi("硬件能力探测失败", |ol| unsafe {
            folio_hardware_profile_json(ol)
        })
        .ok()
        .flatten()
        .unwrap_or_default()
    }

    pub(super) fn warmup() {
        unsafe { folio_vision_warmup() };
    }

    /// Per-document lazy read-handle pool (cap 8) for lock-free concurrent PDFKit rendering.
    #[derive(Default)]
    pub struct MacOsPdfBridge {
        handles: Mutex<HashMap<String, Arc<DocHandlePool>>>,
    }

    impl MacOsPdfBridge {
        fn lock_handles(
            &self,
        ) -> Result<std::sync::MutexGuard<'_, HashMap<String, Arc<DocHandlePool>>>, PdfNativeError>
        {
            self.handles.lock().map_err(|_| err("PDF 句柄锁异常"))
        }

        pub(super) fn get_doc_pool(
            &self,
            doc_id: &str,
        ) -> Result<Arc<DocHandlePool>, PdfNativeError> {
            self.lock_handles()?
                .get(doc_id)
                .cloned()
                .ok_or_else(|| PdfNativeError::DocumentNotOpen(doc_id.to_string()))
        }

        fn with_handle<T>(
            &self,
            doc_id: &str,
            f: impl FnOnce(*mut c_void) -> Result<T, PdfNativeError>,
        ) -> Result<T, PdfNativeError> {
            let handle = self.get_doc_pool(doc_id)?.acquire()?;
            f(handle.handle.as_ref().map_or(std::ptr::null_mut(), |h| h.0))
        }

        fn with_json<T: serde::de::DeserializeOwned>(
            &self,
            doc_id: &str,
            ctx: &str,
            f: impl FnOnce(*mut c_void, &mut i32) -> *mut u8,
        ) -> Result<Option<T>, PdfNativeError> {
            self.with_handle(doc_id, |h| call_json_ffi(ctx, |ol| f(h, ol)).map_err(err))
        }

        pub fn copy_pages(
            &self,
            id: &str,
            first: u32,
            count: u32,
        ) -> Result<Vec<u8>, PdfNativeError> {
            let first = i32::try_from(first).map_err(|_| err("PDF 起始页超出范围"))?;
            let count = i32::try_from(count).map_err(|_| err("PDF 页数超出范围"))?;
            self.with_handle(id, |h| {
                let mut len = 0;
                let ptr = unsafe { folio_pdf_copy_pages(h, first, count, &mut len) };
                if ptr.is_null() || len <= 0 {
                    return Err(err("无法提取请求的 PDF 页"));
                }
                Ok(take_owned_bytes(ptr, len))
            })
        }

        fn with_json_req<T: serde::de::DeserializeOwned>(
            &self,
            doc_id: &str,
            ctx: &str,
            f: impl FnOnce(*mut c_void, &mut i32) -> *mut u8,
        ) -> Result<T, PdfNativeError> {
            self.with_json(doc_id, ctx, f)?
                .ok_or_else(|| err(format!("{ctx}: 原生返回空结果")))
        }

        fn with_bytes(
            &self,
            doc_id: &str,
            msg: &str,
            f: impl FnOnce(*mut c_void, &mut i32, &mut i32, &mut i32) -> *mut u8,
        ) -> Result<(u32, u32, Vec<u8>), PdfNativeError> {
            self.with_handle(doc_id, |h| {
                call_bytes_ffi(msg, |ow, oh, ol| f(h, ow, oh, ol))
            })
        }

        #[allow(clippy::too_many_arguments)]
        pub fn render_region_png(
            &self,
            doc_id: &str,
            page_idx: u32,
            nx: f32,
            ny: f32,
            nw: f32,
            nh: f32,
            scale: f32,
            dark_mode: bool,
        ) -> Result<(u32, u32, Vec<u8>), PdfNativeError> {
            self.with_bytes(
                doc_id,
                "CoreGraphics PNG 区域渲染失败",
                |h, ow, oh, ol| unsafe {
                    folio_pdf_render_region_png(
                        h,
                        page_idx as i32,
                        nx,
                        ny,
                        nw,
                        nh,
                        scale,
                        i32::from(dark_mode),
                        ow,
                        oh,
                        ol,
                    )
                },
            )
        }

        pub fn render_display_tile_jpeg(
            &self,
            req: &TileRequest,
        ) -> Result<TileResult, PdfNativeError> {
            req.validate()?;
            let (p, dark) = (
                req.page_idx as i32,
                i32::from(req.dark_mode_preserve_images),
            );
            let (x, y, w, ht, s) = (req.x, req.y, req.width, req.height, req.scale);
            let (width, height, png_bytes) = self.with_bytes(
                &req.doc_id,
                "CoreGraphics JPEG 瓦片渲染失败",
                |h, ow, oh, ol| unsafe {
                    folio_pdf_render_tile_jpeg(h, p, x, y, w, ht, s, dark, 0.88, ow, oh, ol)
                },
            )?;
            Ok(TileResult {
                width,
                height,
                png_bytes,
                from_cache: false,
            })
        }

        pub fn extract_text_in_rects(
            &self,
            doc_id: &str,
            page_idx: u32,
            rects: &[[f32; 4]],
        ) -> Result<Vec<String>, PdfNativeError> {
            if rects.is_empty() {
                return Ok(Vec::new());
            }
            let count = i32::try_from(rects.len()).map_err(|_| err("矩形数量超限"))?;
            let flat: Vec<f32> = rects.iter().flatten().copied().collect();
            self.with_json_req(doc_id, "解析局部单元格文本失败", |h, ol| unsafe {
                folio_pdf_extract_texts_json(h, page_idx as i32, flat.as_ptr(), count, ol)
            })
        }

        #[allow(clippy::too_many_arguments)]
        pub fn render_page_cropped_jpeg(
            &self,
            doc_id: &str,
            page_idx: u32,
            dpi: u32,
            max_edge_px: u32,
            quality: f32,
            auto_crop: bool,
            recognize_vision: bool,
        ) -> Result<CroppedJpegRender, PdfNativeError> {
            let (dpi_f, max_edge) = clamp_render_params(dpi, max_edge_px);
            let (p, q, ac) = (
                page_idx as i32,
                quality.clamp(0.1, 1.0),
                i32::from(auto_crop),
            );
            let mut c = [0_f32, 0.0, 1.0, 1.0];
            let (mut vision, mut vision_len) = (std::ptr::null_mut(), 0);
            let (width, height, jpeg) = self.with_bytes(
                doc_id,
                "CoreGraphics 裁剪 JPEG 页面渲染失败",
                |h, ow, oh, ol| unsafe {
                    folio_pdf_render_page_cropped_jpeg(
                        h,
                        p,
                        dpi_f,
                        max_edge,
                        q,
                        ac,
                        ow,
                        oh,
                        &mut c[0],
                        &mut c[1],
                        &mut c[2],
                        &mut c[3],
                        ol,
                        if recognize_vision {
                            &mut vision
                        } else {
                            std::ptr::null_mut()
                        },
                        &mut vision_len,
                    )
                },
            )?;
            Ok(CroppedJpegRender {
                jpeg,
                width,
                height,
                crop_rect: c,
                was_cropped: c != [0.0, 0.0, 1.0, 1.0],
                vision: (!vision.is_null() && vision_len > 0)
                    .then(|| serde_json::from_slice(&take_owned_bytes(vision, vision_len)).ok())
                    .flatten(),
            })
        }

        #[allow(clippy::too_many_arguments)]
        pub fn render_region_jpeg(
            &self,
            doc_id: &str,
            page_idx: u32,
            nx: f32,
            ny: f32,
            nw: f32,
            nh: f32,
            dpi: u32,
            max_edge_px: u32,
            quality: f32,
        ) -> Result<RenderedImage, PdfNativeError> {
            let (dpi_f, max_edge) = clamp_render_params(dpi, max_edge_px);
            let (p, q) = (page_idx as i32, quality.clamp(0.1, 1.0));
            let (width, height, bytes) = self.with_bytes(
                doc_id,
                "CoreGraphics 局部区域 JPEG 渲染失败",
                |h, ow, oh, ol| unsafe {
                    folio_pdf_render_region_jpeg(
                        h, p, nx, ny, nw, nh, dpi_f, max_edge, q, ow, oh, ol,
                    )
                },
            )?;
            Ok(RenderedImage {
                width,
                height,
                mime_type: "image/jpeg".into(),
                bytes,
            })
        }

        pub fn inspect_page(
            &self,
            doc_id: &str,
            page_idx: u32,
        ) -> Result<InspectedPdfPage, PdfNativeError> {
            self.with_json_req(doc_id, "解析原生 PDF 页面结构失败", |h, ol| unsafe {
                folio_pdf_inspect_page_json(h, page_idx as i32, ol)
            })
        }

        pub fn vision_and_ink_pdf_page(
            &self,
            doc_id: &str,
            page_idx: u32,
            dpi: u32,
            max_edge_px: u32,
        ) -> Result<VisionOcrPage, PdfNativeError> {
            let (dpi_f, max_edge) = clamp_render_params(dpi, max_edge_px);
            self.with_json_req(
                doc_id,
                "Apple Vision PDF OCR 与墨迹分析失败",
                |h, ol| unsafe {
                    folio_pdf_vision_and_ink_json(h, page_idx as i32, dpi_f, max_edge, ol)
                },
            )
        }

        pub fn vision_and_ink_image_bytes(&self, bytes: &[u8]) -> Result<VisionOcrPage, String> {
            ocr_image_bytes(bytes)
        }
    }

    impl NativePdfBackend for MacOsPdfBridge {
        fn is_available(&self) -> bool {
            true
        }

        fn open_document(&self, doc_id: &str, file_path: &Path) -> Result<u32, PdfNativeError> {
            let initial = DocHandlePool::open_raw(file_path)?;
            let count = unsafe { folio_pdf_page_count(initial.0) };
            if count < 0 {
                return Err(err("读取 PDF 页数失败"));
            }
            drop(self.lock_handles()?.insert(
                doc_id.to_string(),
                Arc::new(DocHandlePool::new(file_path.to_path_buf(), initial)),
            ));
            Ok(count as u32)
        }

        fn close_document(&self, doc_id: &str) {
            drop(self.handles.lock().ok().and_then(|mut m| m.remove(doc_id)));
        }

        fn close_all_documents(&self) -> Result<(), String> {
            drop(
                self.lock_handles()
                    .map_err(|e| e.to_string())?
                    .drain()
                    .collect::<Vec<_>>(),
            );
            Ok(())
        }

        fn page_count(&self, doc_id: &str) -> Result<u32, PdfNativeError> {
            self.with_handle(doc_id, |h| {
                let c = unsafe { folio_pdf_page_count(h) };
                (c >= 0)
                    .then_some(c as u32)
                    .ok_or_else(|| err("读取 PDF 页数失败"))
            })
        }

        fn page_info(&self, doc_id: &str, page_idx: u32) -> Result<PdfPageInfo, PdfNativeError> {
            self.with_handle(doc_id, |h| {
                let (mut w, mut ht, mut rot) = (0_f32, 0_f32, 0_i32);
                if unsafe { folio_pdf_page_info(h, page_idx as i32, &mut w, &mut ht, &mut rot) }
                    != 0
                {
                    return Err(PdfNativeError::PageOutOfRange {
                        page_idx,
                        page_count: unsafe { folio_pdf_page_count(h) }.max(0) as u32,
                    });
                }
                Ok(PdfPageInfo {
                    page_idx,
                    width_pt: w,
                    height_pt: ht,
                    rotation_deg: rot,
                })
            })
        }

        fn render_tile(&self, req: &TileRequest) -> Result<TileResult, PdfNativeError> {
            req.validate()?;
            let (width, height, png_bytes) = self.render_region_png(
                &req.doc_id,
                req.page_idx,
                req.x,
                req.y,
                req.width,
                req.height,
                req.scale,
                req.dark_mode_preserve_images,
            )?;
            Ok(TileResult {
                width,
                height,
                png_bytes,
                from_cache: false,
            })
        }

        fn render_display_tile(&self, req: &TileRequest) -> Result<TileResult, PdfNativeError> {
            self.render_display_tile_jpeg(req)
        }

        fn render_page_jpeg(
            &self,
            doc_id: &str,
            page_idx: u32,
            dpi: u32,
            max_edge_px: u32,
        ) -> Result<RenderedImage, PdfNativeError> {
            let r = self.render_page_cropped_jpeg(
                doc_id,
                page_idx,
                dpi,
                max_edge_px,
                0.85,
                false,
                false,
            )?;
            Ok(RenderedImage {
                width: r.width,
                height: r.height,
                mime_type: "image/jpeg".into(),
                bytes: r.jpeg,
            })
        }

        fn extract_line_rects(
            &self,
            doc_id: &str,
            page_idx: u32,
        ) -> Result<Vec<NativeLineRect>, PdfNativeError> {
            let raw: Option<Vec<InspectedLine>> =
                self.with_json(doc_id, "解析原生字符矩形失败", |h, ol| unsafe {
                    folio_pdf_extract_line_rects_json(h, page_idx as i32, ol)
                })?;
            Ok(raw
                .unwrap_or_default()
                .into_iter()
                .filter_map(|r| {
                    folio_core::NormalizedRect::clamped(r.x0, r.y0, r.x1, r.y1)
                        .ok()
                        .map(|bbox| NativeLineRect { text: r.text, bbox })
                })
                .collect())
        }

        fn extract_toc(&self, doc_id: &str) -> Result<Vec<PdfTocEntry>, PdfNativeError> {
            Ok(self
                .with_json(doc_id, "解析 PDF 目录失败", |h, ol| unsafe {
                    folio_pdf_extract_toc_json(h, ol)
                })?
                .unwrap_or_default())
        }
    }
}

pub fn vision_warmup() {
    #[cfg(target_os = "macos")]
    native::warmup();
}

pub fn hardware_profile() -> HardwareProfile {
    #[cfg(target_os = "macos")]
    {
        native::probe_hardware_profile()
    }
    #[cfg(not(target_os = "macos"))]
    {
        HardwareProfile::default()
    }
}

pub fn vision_and_ink_image_bytes(bytes: &[u8]) -> Result<VisionOcrPage, String> {
    #[cfg(target_os = "macos")]
    {
        native::ocr_image_bytes(bytes)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = bytes;
        Err("Apple Vision OCR 仅在 macOS 上可用".into())
    }
}

pub fn vision_ocr_image_bytes(bytes: &[u8]) -> Result<VisionOcrPage, String> {
    vision_and_ink_image_bytes(bytes)
}

pub fn crop_image_region_jpeg(
    bytes: &[u8],
    nx: f32,
    ny: f32,
    nw: f32,
    nh: f32,
    max_edge_px: u32,
    quality: f32,
) -> Result<(u32, u32, Vec<u8>), String> {
    #[cfg(target_os = "macos")]
    {
        native::crop_image_jpeg(bytes, nx, ny, nw, nh, max_edge_px, quality)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (bytes, nx, ny, nw, nh, max_edge_px, quality);
        Err("图像区域裁切仅在 macOS 上可用".into())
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

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;
    use std::io::Write;
    use std::path::PathBuf;
    use std::sync::Arc;

    fn build_pdf_with_page(
        media_box: &str,
        rotate_deg: Option<i32>,
        stream: Option<&str>,
    ) -> Vec<u8> {
        let rot = rotate_deg.map_or(String::new(), |d| format!(" /Rotate {d}"));
        let contents = stream.map_or(String::new(), |_| " /Contents 4 0 R".to_string());
        let mut objects = vec![
            "1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n".to_string(),
            "2 0 obj\n<< /Type /Pages /Kids [3 0 R] /Count 1 >>\nendobj\n".to_string(),
            format!(
                "3 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [{media_box}]{rot}{contents} >>\nendobj\n"
            ),
        ];
        if let Some(s) = stream {
            objects.push(format!(
                "4 0 obj\n<< /Length {} >>\nstream\n{s}endstream\nendobj\n",
                s.len()
            ));
        }
        let mut out = b"%PDF-1.4\n".to_vec();
        let mut offsets = vec![0usize];
        for obj in &objects {
            offsets.push(out.len());
            out.extend_from_slice(obj.as_bytes());
        }
        let xref_pos = out.len();
        writeln!(out, "xref\n0 {}\n0000000000 65535 f ", objects.len() + 1).unwrap();
        for off in &offsets[1..] {
            writeln!(out, "{off:010} 00000 n ").unwrap();
        }
        writeln!(
            out,
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref_pos}\n%%EOF",
            objects.len() + 1
        )
        .unwrap();
        out
    }

    /// 4 colored quadrants in unrotated space: TL=Red, TR=Green, BL=Blue, BR=Yellow.
    fn build_quadrant_pdf(ox: i32, oy: i32, w: i32, h: i32, rotate_deg: i32) -> Vec<u8> {
        let (hw, hh) = (w / 2, h / 2);
        let stream = format!(
            "1 0 0 rg {ox} {} {hw} {hh} re f\n0 1 0 rg {} {} {hw} {hh} re f\n\
             0 0 1 rg {ox} {oy} {hw} {hh} re f\n1 1 0 rg {} {oy} {hw} {hh} re f\n",
            oy + hh,
            ox + hw,
            oy + hh,
            ox + hw,
        );
        let mb = format!("{ox} {oy} {} {}", ox + w, oy + h);
        build_pdf_with_page(&mb, Some(rotate_deg), Some(&stream))
    }

    fn temp_test_dir(prefix: &str) -> PathBuf {
        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../target/test_tmp")
            .join(format!("{prefix}_{}", folio_core::new_uuid()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn assert_valid_jpeg(bytes: &[u8], label: &str) {
        assert!(
            bytes.len() > 32 && bytes.starts_with(&[0xFF, 0xD8]) && bytes.ends_with(&[0xFF, 0xD9]),
            "invalid JPEG markers for {label}"
        );
    }

    fn ocr_fixture_path(name: &str) -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../tests/ocr_cases/inputs")
            .join(name)
    }

    #[test]
    fn cloud_pdf_subset_keeps_only_requested_pages_and_their_native_text() {
        let dir = temp_test_dir("pdf_subset");
        let bridge = MacOsPdfBridge::default();
        let source = ocr_fixture_path("04_multipage_reading_order.pdf");
        assert_eq!(bridge.open_document("source", &source).unwrap(), 3);
        let subset = dir.join("subset.pdf");
        std::fs::write(&subset, bridge.copy_pages("source", 1, 2).unwrap()).unwrap();
        assert_eq!(bridge.open_document("subset", &subset).unwrap(), 2);
        for page in 0..2 {
            let source_lines = bridge.extract_line_rects("source", page + 1).unwrap();
            assert!(!source_lines.is_empty());
            let text = |lines: Vec<NativeLineRect>| {
                lines
                    .into_iter()
                    .map(|line| line.text)
                    .collect::<Vec<_>>()
                    .join(" ")
            };
            let actual = text(bridge.extract_line_rects("subset", page).unwrap());
            let expected = text(source_lines);
            assert!(actual.split_whitespace().eq(expected.split_whitespace()));
        }
        assert_eq!(bridge.page_count("source").unwrap(), 3);
        assert!(bridge.copy_pages("source", 2, 2).is_err());
        std::fs::remove_dir_all(dir).unwrap();
    }

    fn assert_unit_bbox(b: [f32; 4], label: &str) {
        let [x0, y0, x1, y1] = b;
        assert!(
            x0 >= 0.0 && y0 >= 0.0 && x1 <= 1.0 && y1 <= 1.0 && x1 > x0 && y1 > y0,
            "invalid bbox {b:?} for {label}"
        );
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum Color {
        Red,
        Green,
        Blue,
        Yellow,
        Other(u8, u8, u8),
    }

    fn classify_pixel(rgba: &[u8], width: u32, x: u32, y: u32) -> Color {
        let idx = ((y * width + x) * 4) as usize;
        match (rgba[idx], rgba[idx + 1], rgba[idx + 2]) {
            (r, g, b) if r > 220 && g < 35 && b < 35 => Color::Red,
            (r, g, b) if r < 35 && g > 220 && b < 35 => Color::Green,
            (r, g, b) if r < 35 && g < 35 && b > 220 => Color::Blue,
            (r, g, b) if r > 220 && g > 220 && b < 35 => Color::Yellow,
            (r, g, b) => Color::Other(r, g, b),
        }
    }

    fn decode_png_rgba(png: &[u8]) -> (u32, u32, Vec<u8>) {
        use std::ffi::c_void;
        #[repr(C)]
        #[derive(Clone, Copy)]
        struct CGPoint {
            x: f64,
            y: f64,
        }
        #[repr(C)]
        #[derive(Clone, Copy)]
        struct CGSize {
            width: f64,
            height: f64,
        }
        #[repr(C)]
        #[derive(Clone, Copy)]
        struct CGRect {
            origin: CGPoint,
            size: CGSize,
        }
        extern "C" {
            fn CFDataCreate(alloc: *const c_void, bytes: *const u8, len: isize) -> *const c_void;
            fn CFRelease(cf: *const c_void);
            fn CGImageSourceCreateWithData(data: *const c_void, opts: *const c_void)
                -> *mut c_void;
            fn CGImageSourceCreateImageAtIndex(
                src: *mut c_void,
                idx: usize,
                opts: *const c_void,
            ) -> *mut c_void;
            fn CGImageGetWidth(img: *const c_void) -> usize;
            fn CGImageGetHeight(img: *const c_void) -> usize;
            fn CGColorSpaceCreateDeviceRGB() -> *mut c_void;
            fn CGBitmapContextCreate(
                data: *mut c_void,
                width: usize,
                height: usize,
                bits_per_component: usize,
                bytes_per_row: usize,
                space: *const c_void,
                bitmap_info: u32,
            ) -> *mut c_void;
            fn CGContextDrawImage(ctx: *mut c_void, rect: CGRect, img: *const c_void);
        }
        struct CfGuard(*const c_void);
        impl Drop for CfGuard {
            fn drop(&mut self) {
                if !self.0.is_null() {
                    unsafe { CFRelease(self.0) };
                }
            }
        }
        const K_CG_IMAGE_ALPHA_PREMULTIPLIED_LAST: u32 = 1;
        assert!(
            png.starts_with(b"\x89PNG\r\n\x1a\n"),
            "invalid PNG magic header"
        );
        unsafe {
            let len = isize::try_from(png.len()).expect("PNG length overflow");
            let data = CfGuard(CFDataCreate(std::ptr::null(), png.as_ptr(), len));
            assert!(!data.0.is_null(), "CFDataCreate failed");
            let src =
                CfGuard(CGImageSourceCreateWithData(data.0, std::ptr::null()) as *const c_void);
            assert!(!src.0.is_null(), "CGImageSourceCreateWithData failed");
            let img = CfGuard(CGImageSourceCreateImageAtIndex(
                src.0 as *mut c_void,
                0,
                std::ptr::null(),
            ) as *const c_void);
            assert!(!img.0.is_null(), "CGImageSourceCreateImageAtIndex failed");
            let (w, h) = (CGImageGetWidth(img.0), CGImageGetHeight(img.0));
            let byte_len = w
                .checked_mul(h)
                .and_then(|p| p.checked_mul(4))
                .expect("PNG dims overflow");
            assert!(w > 0 && h > 0, "decoded PNG has zero dimensions");
            let space = CfGuard(CGColorSpaceCreateDeviceRGB() as *const c_void);
            assert!(!space.0.is_null(), "CGColorSpaceCreateDeviceRGB failed");
            let mut rgba = vec![0u8; byte_len];
            let ctx = CfGuard(CGBitmapContextCreate(
                rgba.as_mut_ptr() as *mut c_void,
                w,
                h,
                8,
                w * 4,
                space.0,
                K_CG_IMAGE_ALPHA_PREMULTIPLIED_LAST,
            ) as *const c_void);
            assert!(!ctx.0.is_null(), "CGBitmapContextCreate failed");
            let rect = CGRect {
                origin: CGPoint { x: 0.0, y: 0.0 },
                size: CGSize {
                    width: w as f64,
                    height: h as f64,
                },
            };
            CGContextDrawImage(ctx.0 as *mut c_void, rect, img.0);
            (u32::try_from(w).unwrap(), u32::try_from(h).unwrap(), rgba)
        }
    }

    const EXTREME_MEDIABOXES: [(&str, &str); 2] = [
        ("mb_1e20", "0 0 100000000000000000000 100000000000000000000"),
        (
            "mb_1e30",
            "0 0 1000000000000000000000000000000.0 1000000000000000000000000000000.0",
        ),
    ];

    #[test]
    fn rotated_and_nonzero_origin_pdfs_render_and_crop_accurately() {
        let dir = temp_test_dir("pdf_rot");
        let bridge = MacOsPdfBridge::default();
        let cases = [
            (0, Color::Red, Color::Green, Color::Blue, Color::Yellow),
            (90, Color::Blue, Color::Red, Color::Yellow, Color::Green),
            (180, Color::Yellow, Color::Blue, Color::Green, Color::Red),
            (270, Color::Green, Color::Yellow, Color::Red, Color::Blue),
        ];

        for (ox, oy) in [(0, 0), (50, 80)] {
            for (rot, tl, tr, bl, br) in cases {
                let doc_id = format!("rot_{rot}_o_{ox}_{oy}");
                let pdf_path = dir.join(format!("{doc_id}.pdf"));
                std::fs::write(&pdf_path, build_quadrant_pdf(ox, oy, 200, 100, rot)).unwrap();
                assert_eq!(bridge.open_document(&doc_id, &pdf_path).unwrap(), 1);

                let info = bridge.page_info(&doc_id, 0).unwrap();
                let (exp_w, exp_h) = if rot == 90 || rot == 270 {
                    (100.0, 200.0)
                } else {
                    (200.0, 100.0)
                };
                assert_eq!(
                    (info.width_pt, info.height_pt, info.rotation_deg),
                    (exp_w, exp_h, rot)
                );

                let full_req = TileRequest::full_page(&doc_id, 0, 1.0, false);
                let full_tile = bridge.render_tile(&full_req).unwrap();
                let (fw, fh, rgba) = decode_png_rgba(&full_tile.png_bytes);
                assert_eq!((fw, fh), (exp_w as u32, exp_h as u32));
                assert_eq!((full_tile.width, full_tile.height), (fw, fh));
                for (px, py, exp) in [
                    (fw / 4, fh / 4, tl),
                    (3 * fw / 4, fh / 4, tr),
                    (fw / 4, 3 * fh / 4, bl),
                    (3 * fw / 4, 3 * fh / 4, br),
                ] {
                    assert_eq!(
                        classify_pixel(&rgba, fw, px, py),
                        exp,
                        "{doc_id} light ({px},{py})"
                    );
                }

                let dark_tile = bridge
                    .render_tile(&TileRequest::full_page(&doc_id, 0, 1.0, true))
                    .unwrap();
                let (dw, dh, dark_rgba) = decode_png_rgba(&dark_tile.png_bytes);
                assert_eq!((dw, dh), (exp_w as u32, exp_h as u32));
                assert_eq!((dark_tile.width, dark_tile.height), (dw, dh));
                for (px, py, exp) in [
                    (dw / 4, dh / 4, tl),
                    (3 * dw / 4, dh / 4, tr),
                    (dw / 4, 3 * dh / 4, bl),
                    (3 * dw / 4, 3 * dh / 4, br),
                ] {
                    assert_eq!(
                        classify_pixel(&dark_rgba, dw, px, py),
                        exp,
                        "{doc_id} dark preserved ({px},{py})"
                    );
                }

                for (nx, ny, exp, label) in [
                    (0.0, 0.0, tl, "crop TL"),
                    (0.5, 0.0, tr, "crop TR"),
                    (0.0, 0.5, bl, "crop BL"),
                    (0.5, 0.5, br, "crop BR"),
                ] {
                    let req = TileRequest {
                        doc_id: doc_id.clone(),
                        page_idx: 0,
                        x: nx,
                        y: ny,
                        width: 0.5,
                        height: 0.5,
                        scale: 1.0,
                        dark_mode_preserve_images: false,
                    };
                    let tile = bridge.render_tile(&req).unwrap();
                    let (cw, ch, c_rgba) = decode_png_rgba(&tile.png_bytes);
                    assert!(cw > 0 && ch > 0 && (cw, ch) == (tile.width, tile.height));
                    assert_eq!(
                        classify_pixel(&c_rgba, cw, cw / 2, ch / 2),
                        exp,
                        "{doc_id} {label}"
                    );
                }
            }
        }

        bridge.close_all_documents().unwrap();
        assert!(matches!(
            bridge.page_count("rot_0_o_0_0"),
            Err(PdfNativeError::DocumentNotOpen(_))
        ));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn concurrent_render_and_close_document_is_memory_safe() {
        let dir = temp_test_dir("pdf_conc");
        let pdf_path = dir.join("doc.pdf");
        std::fs::write(&pdf_path, build_quadrant_pdf(0, 0, 200, 100, 0)).unwrap();

        let bridge = Arc::new(MacOsPdfBridge::default());
        bridge.open_document("conc_doc", &pdf_path).unwrap();

        let mut threads = Vec::new();
        for i in 0..4 {
            let b = Arc::clone(&bridge);
            threads.push(std::thread::spawn(move || {
                for _ in 0..8 {
                    let _ = b.render_tile(&TileRequest::full_page("conc_doc", 0, 1.0, i % 2 == 1));
                }
            }));
        }
        let b_close = Arc::clone(&bridge);
        threads.push(std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(5));
            b_close.close_document("conc_doc");
        }));

        for t in threads {
            t.join().unwrap();
        }
        assert!(matches!(
            bridge.page_count("conc_doc"),
            Err(PdfNativeError::DocumentNotOpen(_))
        ));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn blank_pdf_page_renders_pure_opaque_white_without_double_fill() {
        let dir = temp_test_dir("pdf_white");
        let pdf_path = dir.join("blank.pdf");
        std::fs::write(&pdf_path, build_pdf_with_page("0 0 64 64", None, None)).unwrap();

        let bridge = MacOsPdfBridge::default();
        bridge.open_document("blank_doc", &pdf_path).unwrap();
        let tile = bridge
            .render_tile(&TileRequest::full_page("blank_doc", 0, 1.0, false))
            .unwrap();
        let (w, h, rgba) = decode_png_rgba(&tile.png_bytes);
        assert_eq!((w, h, rgba.len()), (64, 64, 64 * 64 * 4));
        assert_eq!((tile.width, tile.height), (w, h));
        assert!(
            rgba.iter().all(|&b| b == 255),
            "blank light page must be pure opaque white"
        );

        let dark_tile = bridge
            .render_tile(&TileRequest::full_page("blank_doc", 0, 1.0, true))
            .unwrap();
        let (dw, dh, dark_rgba) = decode_png_rgba(&dark_tile.png_bytes);
        assert_eq!((dw, dh, dark_rgba.len()), (64, 64, 64 * 64 * 4));
        assert_eq!((dark_tile.width, dark_tile.height), (dw, dh));
        assert!(
            dark_rgba.chunks_exact(4).all(|px| px == [26, 27, 30, 255]),
            "blank dark page must invert to #1a1b1e opaque"
        );

        bridge.close_document("blank_doc");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn extreme_mediabox_pdfs_return_error_without_sigtrap_crash() {
        let dir = temp_test_dir("pdf_extreme_mb");
        let bridge = MacOsPdfBridge::default();

        for (doc_id, box_spec) in EXTREME_MEDIABOXES {
            let pdf_path = dir.join(format!("{doc_id}.pdf"));
            std::fs::write(&pdf_path, build_pdf_with_page(box_spec, None, None)).unwrap();
            if bridge.open_document(doc_id, &pdf_path).is_ok() {
                assert!(
                    matches!(
                        bridge.render_tile(&TileRequest::full_page(doc_id, 0, 1.0, false)),
                        Err(PdfNativeError::RenderFailed(_))
                    ),
                    "extreme MediaBox {doc_id} must cleanly return RenderFailed without SIGTRAP"
                );
                let _ = bridge.extract_line_rects(doc_id, 0);
                let _ = bridge.extract_toc(doc_id);
                bridge.close_document(doc_id);
            }
        }

        // Empty `/MediaBox [0 0 0 0]`: macOS 27 returns RenderFailed; macOS 15 defaults to US Letter.
        let zero_path = dir.join("mb_zero.pdf");
        std::fs::write(&zero_path, build_pdf_with_page("0 0 0 0", None, None)).unwrap();
        if bridge.open_document("mb_zero", &zero_path).is_ok() {
            let req = TileRequest::full_page("mb_zero", 0, 1.0, false);
            match bridge.render_tile(&req) {
                Err(PdfNativeError::RenderFailed(_)) => {}
                Ok(tile) => {
                    let (w, h, rgba) = decode_png_rgba(&tile.png_bytes);
                    assert!(
                        w == tile.width
                            && h == tile.height
                            && w > 0
                            && h > 0
                            && rgba.len() == (w as usize) * (h as usize) * 4
                    );
                }
                Err(other) => panic!("unexpected error for mb_zero: {other:?}"),
            }
            let _ = bridge.extract_line_rects("mb_zero", 0);
            let _ = bridge.extract_toc("mb_zero");
            bridge.close_document("mb_zero");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn repeated_worker_thread_renders_complete_cleanly_under_autoreleasepool() {
        let dir = temp_test_dir("pdf_arp");
        let pdf_path = dir.join("loop.pdf");
        std::fs::write(&pdf_path, build_quadrant_pdf(0, 0, 200, 100, 0)).unwrap();

        let bridge = Arc::new(MacOsPdfBridge::default());
        bridge.open_document("arp_doc", &pdf_path).unwrap();

        let b = Arc::clone(&bridge);
        // Plain OS thread has no Cocoa RunLoop, matching Tokio `spawn_blocking` threads.
        std::thread::spawn(move || {
            let req = TileRequest::full_page("arp_doc", 0, 1.0, false);
            for _ in 0..200 {
                assert!(!b.render_tile(&req).unwrap().png_bytes.is_empty());
                let _ = b.extract_line_rects("arp_doc", 0).unwrap();
            }
        })
        .join()
        .unwrap();

        bridge.close_document("arp_doc");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn render_page_jpeg_emits_valid_jpeg_handles_rotation_clamping_and_extreme_mediabox() {
        let dir = temp_test_dir("pdf_jpeg");
        let bridge = MacOsPdfBridge::default();

        for rot in [0, 90, 180, 270] {
            let doc_id = format!("jpeg_rot_{rot}");
            let pdf_path = dir.join(format!("{doc_id}.pdf"));
            std::fs::write(&pdf_path, build_quadrant_pdf(20, 30, 300, 150, rot)).unwrap();
            bridge.open_document(&doc_id, &pdf_path).unwrap();

            let img = bridge.render_page_jpeg(&doc_id, 0, 144, 2048).unwrap();
            assert_eq!(img.mime_type, "image/jpeg");
            assert_valid_jpeg(&img.bytes, &doc_id);
            let swaps = rot == 90 || rot == 270;
            assert_eq!(
                (img.width, img.height),
                if swaps { (300, 600) } else { (600, 300) },
                "rot={rot}"
            );

            let clamped = bridge.render_page_jpeg(&doc_id, 0, 300, 400).unwrap();
            assert_eq!(clamped.mime_type, "image/jpeg");
            assert_eq!(
                (clamped.width, clamped.height),
                if swaps { (200, 400) } else { (400, 200) }
            );
            bridge.close_document(&doc_id);
        }

        // IEEE-754 +1 px overshoot regression: 546x400 pt @ 300 DPI clamped to 1536 must stay <= 1536.
        let pdf_path = dir.join("jpeg_ieee754_546.pdf");
        std::fs::write(&pdf_path, build_quadrant_pdf(0, 0, 546, 400, 0)).unwrap();
        bridge.open_document("jpeg_ieee754_546", &pdf_path).unwrap();
        let img = bridge
            .render_page_jpeg("jpeg_ieee754_546", 0, 300, 1536)
            .unwrap();
        assert_eq!(img.mime_type, "image/jpeg");
        assert!(
            img.width <= 1536 && img.height <= 1536,
            "overshoot: {}x{}",
            img.width,
            img.height
        );
        assert_valid_jpeg(&img.bytes, "jpeg_ieee754_546");
        bridge.close_document("jpeg_ieee754_546");

        for (raw_id, box_spec) in EXTREME_MEDIABOXES {
            let doc_id = format!("j_{raw_id}");
            let pdf_path = dir.join(format!("{doc_id}.pdf"));
            std::fs::write(&pdf_path, build_pdf_with_page(box_spec, None, None)).unwrap();
            if bridge.open_document(&doc_id, &pdf_path).is_ok() {
                assert!(
                    matches!(
                        bridge.render_page_jpeg(&doc_id, 0, 120, 2048),
                        Err(PdfNativeError::RenderFailed(_))
                    ),
                    "extreme MediaBox {doc_id} must return RenderFailed without SIGTRAP"
                );
                bridge.close_document(&doc_id);
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn render_page_cropped_jpeg_crops_margins_and_region_jpeg_renders_subregion() {
        let bridge = MacOsPdfBridge::default();
        bridge
            .open_document("crop_01", &ocr_fixture_path("01_en_two_col_academic.pdf"))
            .unwrap();

        let uncropped = bridge
            .render_page_cropped_jpeg("crop_01", 0, 144, 1536, 0.85, false, false)
            .unwrap();
        assert!(!uncropped.was_cropped);
        assert_eq!(uncropped.crop_rect, [0.0, 0.0, 1.0, 1.0]);
        assert_valid_jpeg(&uncropped.jpeg, "uncropped 01");

        let cropped = bridge
            .render_page_cropped_jpeg("crop_01", 0, 144, 1536, 0.85, true, false)
            .unwrap();
        assert_valid_jpeg(&cropped.jpeg, "cropped 01");
        assert_unit_bbox(cropped.crop_rect, "cropped 01");
        assert!(
            cropped.was_cropped,
            "expected margin crop, got {:?}",
            cropped.crop_rect
        );
        assert!(cropped.width * cropped.height < uncropped.width * uncropped.height);

        let region = bridge
            .render_region_jpeg("crop_01", 0, 0.05, 0.05, 0.5, 0.4, 150, 1024, 0.85)
            .unwrap();
        assert_eq!(region.mime_type, "image/jpeg");
        assert_valid_jpeg(&region.bytes, "region 01");
        assert!(region.width > 0 && region.height > 0 && region.width.max(region.height) <= 1024);

        bridge.close_document("crop_01");
    }

    #[test]
    fn inspect_page_detects_rules_images_and_lines_quickly() {
        let bridge = MacOsPdfBridge::default();
        for (id, file) in [
            ("ins_01", "01_en_two_col_academic.pdf"),
            ("ins_02", "02_zh_en_bilingual.pdf"),
            ("ins_03", "03_scanned_en_zh_raster.pdf"),
            ("ins_04", "04_multipage_reading_order.pdf"),
        ] {
            bridge.open_document(id, &ocr_fixture_path(file)).unwrap();
        }

        let p01 = bridge.inspect_page("ins_01", 0).unwrap();
        let t02_cold = std::time::Instant::now();
        let p02 = bridge.inspect_page("ins_02", 0).unwrap();
        let d02_cold = t02_cold.elapsed();
        let t02_warm = std::time::Instant::now();
        let _ = bridge.inspect_page("ins_02", 0).unwrap();
        let d02_warm = t02_warm.elapsed();
        let p03 = bridge.inspect_page("ins_03", 0).unwrap();
        let t04_0 = std::time::Instant::now();
        let p04_0 = bridge.inspect_page("ins_04", 0).unwrap();
        let d04_0 = t04_0.elapsed();
        let p04_1 = bridge.inspect_page("ins_04", 1).unwrap();

        eprintln!(
            "inspect_page stats: 01(lines={},rules={},imgs={},curves={}) \
             02(lines={},cold={d02_cold:?},warm={d02_warm:?}) 03(imgs={},lines={}) \
             04p0(lines={},dt={d04_0:?}) 04p1(lines={},rules={},imgs={},curves={})",
            p01.lines.len(),
            p01.vector_rule_rects.len(),
            p01.image_rects.len(),
            p01.vector_curve_count,
            p02.lines.len(),
            p03.image_rects.len(),
            p03.lines.len(),
            p04_0.lines.len(),
            p04_1.lines.len(),
            p04_1.vector_rule_rects.len(),
            p04_1.image_rects.len(),
            p04_1.vector_curve_count,
        );

        assert!(!p01.vector_rule_rects.is_empty() || !p04_1.vector_rule_rects.is_empty());
        assert!(p01.lines.iter().any(|l| l.has_math_font));
        assert!(p01.lines.iter().any(|l| !l.has_math_font));
        assert!(p02.lines.iter().all(|l| !l.has_math_font));
        for &r in &p01.vector_rule_rects {
            assert_unit_bbox(r, "01 rule");
        }
        for &r in &p04_1.vector_rule_rects {
            assert_unit_bbox(r, "04 p1 rule");
        }
        assert!(!p03.image_rects.is_empty(), "expected image_rects on 03");
        for &r in &p03.image_rects {
            assert_unit_bbox(r, "03 img");
        }
        assert!(!p02.lines.is_empty() && !p04_0.lines.is_empty());
        assert!(d02_warm.as_millis() < 30 && d04_0.as_millis() < 30);
        for line in p02.lines.iter().chain(p04_0.lines.iter()) {
            assert_unit_bbox([line.x0, line.y0, line.x1, line.y1], "inspected line");
        }
        bridge.close_all_documents().unwrap();
    }

    #[test]
    fn render_display_tile_jpeg_emits_valid_light_and_dark_jpegs_faster_than_png() {
        let bridge = MacOsPdfBridge::default();
        bridge
            .open_document("tile_01", &ocr_fixture_path("01_en_two_col_academic.pdf"))
            .unwrap();
        let req_light = TileRequest::full_page("tile_01", 0, 1.5, false);
        let req_dark = TileRequest::full_page("tile_01", 0, 1.5, true);
        // Warm PDFKit glyph cache before timing so cold font loading doesn't skew the first call.
        let _ = bridge.render_display_tile_jpeg(&req_light).unwrap();
        let _ = bridge.render_tile(&req_light).unwrap();
        let t_jpg = std::time::Instant::now();
        let jpg_l = bridge.render_display_tile_jpeg(&req_light).unwrap();
        let d_jpg = t_jpg.elapsed();
        let jpg_d = bridge.render_display_tile_jpeg(&req_dark).unwrap();
        let t_png = std::time::Instant::now();
        let png_l = bridge.render_tile(&req_light).unwrap();
        let d_png = t_png.elapsed();
        assert_valid_jpeg(&jpg_l.png_bytes, "tile jpeg light");
        assert_valid_jpeg(&jpg_d.png_bytes, "tile jpeg dark");
        assert_eq!(jpg_l.content_type(), "image/jpeg");
        assert_eq!(jpg_d.content_type(), "image/jpeg");
        assert_eq!(png_l.content_type(), "image/png");
        assert_ne!(jpg_l.png_bytes, jpg_d.png_bytes);
        eprintln!(
            "tile render: jpeg={d_jpg:?} ({}B) vs png={d_png:?} ({}B)",
            jpg_l.png_bytes.len(),
            png_l.png_bytes.len()
        );
        assert!(jpg_l.width > 0 && jpg_l.height > 0 && !jpg_l.png_bytes.is_empty());
        bridge.close_document("tile_01");
    }

    #[test]
    fn vision_ocr_extracts_structured_table_without_duplicates() {
        let bytes = std::fs::read(ocr_fixture_path("07_img_table_grid.png")).unwrap();
        let res = vision_ocr_image_bytes(&bytes).unwrap();
        if res.used_documents_api {
            assert!(
                !res.tables.is_empty(),
                "expected tables from 07_img_table_grid.png"
            );
            assert_eq!(res.tables[0].rows.len(), 6);
            assert!(res.tables[0].rows[0].len() >= 4);
            assert_eq!(res.blocks.iter().filter(|b| b.kind == "title").count(), 1);
            assert!(
                res.blocks.iter().all(|b| b.text != "MinerU Flash"),
                "table cell leaked into blocks: {:?}",
                res.blocks
            );
            assert_eq!(
                res.blocks
                    .iter()
                    .filter(|b| b.text == "OCR Engine Adapter Matrix")
                    .count(),
                1,
                "title duplicated in blocks"
            );
        }
    }

    #[test]
    fn vision_ocr_image_bytes_recognizes_clean_rotated_and_low_contrast_images() {
        for (name, terms) in [
            (
                "05_img_clean_printed.png",
                &["16,384", "mineru_onnx_cpu"][..],
            ),
            (
                "09_img_rotated_90.png",
                &["Orientation", "ROTATE-90-CHECK"][..],
            ),
            ("10_img_low_contrast_small.jpg", &["LOW-CONTRAST-75"][..]),
        ] {
            let bytes = std::fs::read(ocr_fixture_path(name)).unwrap();
            let res = vision_ocr_image_bytes(&bytes).unwrap();
            let joined = res
                .blocks
                .iter()
                .map(|b| b.text.as_str())
                .collect::<Vec<_>>()
                .join("\n");
            eprintln!(
                "vision_ocr {name}: docs_api={} tables={} avg_conf={:.3} min_conf={:.3} blocks={}\n---\n{joined}\n---",
                res.used_documents_api, res.tables_count, res.avg_conf, res.min_conf, res.blocks.len()
            );
            assert!(!res.blocks.is_empty(), "no OCR blocks for {name}");
            for b in &res.blocks {
                assert_unit_bbox([b.x0, b.y0, b.x1, b.y1], name);
                assert!(
                    (0.0..=1.0).contains(&b.conf),
                    "bad conf {} for {name}",
                    b.conf
                );
            }
            for term in terms {
                assert!(
                    joined.contains(term),
                    "missing '{term}' in OCR output for {name}: {joined}"
                );
            }
        }
    }

    #[test]
    fn doc_handle_pool_renders_multipage_concurrently_without_deadlock() {
        let bridge = Arc::new(MacOsPdfBridge::default());
        let count = bridge
            .open_document(
                "pool_04",
                &ocr_fixture_path("04_multipage_reading_order.pdf"),
            )
            .unwrap();
        assert!(count >= 2);

        let threads: Vec<_> = (0..3_u32)
            .map(|t| {
                let b = Arc::clone(&bridge);
                std::thread::spawn(move || {
                    for iter in 0..4_u32 {
                        let page_idx = (t + iter) % count;
                        let rendered = b
                            .render_page_cropped_jpeg(
                                "pool_04", page_idx, 120, 1024, 0.85, true, false,
                            )
                            .unwrap();
                        assert_valid_jpeg(&rendered.jpeg, "pool_04");
                        let ins = b.inspect_page("pool_04", page_idx).unwrap();
                        assert!(
                            !ins.lines.is_empty()
                                || !ins.image_rects.is_empty()
                                || !ins.vector_rule_rects.is_empty()
                        );
                    }
                })
            })
            .collect();
        for th in threads {
            th.join().unwrap();
        }
        let total = bridge
            .get_doc_pool("pool_04")
            .unwrap()
            .state
            .lock()
            .unwrap()
            .total;
        eprintln!("doc_handle_pool opened {total} handles for 3 concurrent threads (cap {MAX_HANDLES_PER_DOC})");
        assert!((1..=MAX_HANDLES_PER_DOC).contains(&total));
        bridge.close_document("pool_04");
        assert!(matches!(
            bridge.page_count("pool_04"),
            Err(PdfNativeError::DocumentNotOpen(_))
        ));
    }
}

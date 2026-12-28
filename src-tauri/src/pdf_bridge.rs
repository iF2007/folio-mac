#[cfg(target_os = "macos")]
use std::collections::HashMap;
#[cfg(target_os = "macos")]
use std::ffi::{c_char, c_void, CString};
#[cfg(target_os = "macos")]
use std::path::Path;
#[cfg(target_os = "macos")]
use std::sync::{Arc, Mutex};

use folio_core::{
    NativeLineRect, NativePdfBackend, PdfNativeError, PdfPageInfo, PdfTocEntry, RenderedImage,
    TileRequest, TileResult,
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
        out_w: *mut i32,
        out_h: *mut i32,
        out_len: *mut i32,
    ) -> *mut u8;
    fn folio_pdf_render_page_jpeg(
        handle: *mut c_void,
        page_idx: i32,
        dpi: f32,
        max_edge_px: i32,
        quality: f32,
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
    /// Short-held map lock -> per-document `Arc<Mutex<SendHandle>>`.
    /// Prevents concurrent `close_document` UAF while preserving per-document
    /// PDFKit thread safety and enabling cross-document parallelism + lock-free PNG encoding.
    handles: Mutex<HashMap<String, Arc<Mutex<SendHandle>>>>,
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

    fn get_doc_handle(&self, doc_id: &str) -> Result<Arc<Mutex<SendHandle>>, PdfNativeError> {
        let map = self
            .handles
            .lock()
            .map_err(|_| PdfNativeError::RenderFailed("PDF 句柄锁异常".into()))?;
        map.get(doc_id)
            .cloned()
            .ok_or_else(|| PdfNativeError::DocumentNotOpen(doc_id.to_string()))
    }

    fn render_tile_rgba(&self, req: &TileRequest) -> Result<(u32, u32, Vec<u8>), PdfNativeError> {
        req.validate()?;
        let doc = self.get_doc_handle(&req.doc_id)?;
        let handle = doc
            .lock()
            .map_err(|_| PdfNativeError::RenderFailed("PDF 文档锁异常".into()))?;
        let mut out_w = 0_i32;
        let mut out_h = 0_i32;
        let mut out_len = 0_i32;
        let ptr = unsafe {
            folio_pdf_render_tile(
                handle.0,
                req.page_idx as i32,
                req.x,
                req.y,
                req.width,
                req.height,
                req.scale,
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
        // Document lock (`handle`) and `doc` Arc drop here before PNG encoding.
        Ok((out_w as u32, out_h as u32, rgba))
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
        let prev = {
            let mut map = self
                .handles
                .lock()
                .map_err(|_| PdfNativeError::RenderFailed("PDF 句柄锁异常".into()))?;
            map.insert(doc_id.to_string(), Arc::new(Mutex::new(SendHandle(ptr))))
        };
        drop(prev);
        Ok(count as u32)
    }

    fn close_document(&self, doc_id: &str) {
        let removed = self
            .handles
            .lock()
            .ok()
            .and_then(|mut map| map.remove(doc_id));
        drop(removed);
    }

    fn close_all_documents(&self) -> Result<(), String> {
        let removed: Vec<Arc<Mutex<SendHandle>>> = {
            let mut map = self
                .handles
                .lock()
                .map_err(|_| "PDF 句柄锁异常".to_string())?;
            map.drain().map(|(_, v)| v).collect()
        };
        drop(removed);
        Ok(())
    }

    fn page_count(&self, doc_id: &str) -> Result<u32, PdfNativeError> {
        let doc = self.get_doc_handle(doc_id)?;
        let handle = doc
            .lock()
            .map_err(|_| PdfNativeError::RenderFailed("PDF 文档锁异常".into()))?;
        let c = unsafe { folio_pdf_page_count(handle.0) };
        if c < 0 {
            return Err(PdfNativeError::RenderFailed("读取 PDF 页数失败".into()));
        }
        Ok(c as u32)
    }

    fn page_info(&self, doc_id: &str, page_idx: u32) -> Result<PdfPageInfo, PdfNativeError> {
        let doc = self.get_doc_handle(doc_id)?;
        let handle = doc
            .lock()
            .map_err(|_| PdfNativeError::RenderFailed("PDF 文档锁异常".into()))?;
        let mut w = 0_f32;
        let mut ht = 0_f32;
        let mut rot = 0_i32;
        let rc =
            unsafe { folio_pdf_page_info(handle.0, page_idx as i32, &mut w, &mut ht, &mut rot) };
        if rc != 0 {
            let total = unsafe { folio_pdf_page_count(handle.0) }.max(0) as u32;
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
        let (width, height, mut rgba) = self.render_tile_rgba(req)?;
        // Dark-mode filtering and PNG encoding both run lock-free after releasing the document lock.
        if req.dark_mode_preserve_images {
            folio_core::dark_filter_preserve_images(&mut rgba, width as usize, height as usize);
        }
        let png_bytes = folio_core::encode_png_rgba(&rgba, width, height)?;
        Ok(TileResult {
            width,
            height,
            png_bytes,
            from_cache: false,
        })
    }

    fn render_page_jpeg(
        &self,
        doc_id: &str,
        page_idx: u32,
        dpi: u32,
        max_edge_px: u32,
    ) -> Result<RenderedImage, PdfNativeError> {
        let doc = self.get_doc_handle(doc_id)?;
        let handle = doc
            .lock()
            .map_err(|_| PdfNativeError::RenderFailed("PDF 文档锁异常".into()))?;
        let mut out_w = 0_i32;
        let mut out_h = 0_i32;
        let mut out_len = 0_i32;
        let ptr = unsafe {
            folio_pdf_render_page_jpeg(
                handle.0,
                page_idx as i32,
                dpi.clamp(72, 300) as f32,
                max_edge_px.clamp(64, folio_core::MAX_TILE_EDGE_PX) as i32,
                0.85,
                &mut out_w,
                &mut out_h,
                &mut out_len,
            )
        };
        if ptr.is_null() || out_w <= 0 || out_h <= 0 || out_len <= 0 {
            return Err(PdfNativeError::RenderFailed(
                "CoreGraphics JPEG 页面渲染失败".into(),
            ));
        }
        let bytes = Self::read_owned_bytes(ptr, out_len);
        Ok(RenderedImage {
            width: out_w as u32,
            height: out_h as u32,
            mime_type: "image/jpeg".to_string(),
            bytes,
        })
    }

    fn extract_line_rects(
        &self,
        doc_id: &str,
        page_idx: u32,
    ) -> Result<Vec<NativeLineRect>, PdfNativeError> {
        let bytes = {
            let doc = self.get_doc_handle(doc_id)?;
            let handle = doc
                .lock()
                .map_err(|_| PdfNativeError::RenderFailed("PDF 文档锁异常".into()))?;
            let mut out_len = 0_i32;
            let ptr = unsafe {
                folio_pdf_extract_line_rects_json(handle.0, page_idx as i32, &mut out_len)
            };
            if ptr.is_null() || out_len <= 0 {
                return Ok(Vec::new());
            }
            Self::read_owned_bytes(ptr, out_len)
        };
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
        let bytes = {
            let doc = self.get_doc_handle(doc_id)?;
            let handle = doc
                .lock()
                .map_err(|_| PdfNativeError::RenderFailed("PDF 文档锁异常".into()))?;
            let mut out_len = 0_i32;
            let ptr = unsafe { folio_pdf_extract_toc_json(handle.0, &mut out_len) };
            if ptr.is_null() || out_len <= 0 {
                return Ok(Vec::new());
            }
            Self::read_owned_bytes(ptr, out_len)
        };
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

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;
    use std::io::Write;

    /// Build a minimal valid single-page PDF with 4 colored quadrants in unrotated page space
    /// (`mediaBox = [ox, oy, ox + w, oy + h]`):
    /// - Top-Left (in unrotated visual coords, i.e. x in [ox, ox+w/2], y in [oy+h/2, oy+h]): RED (255, 0, 0)
    /// - Top-Right (x in [ox+w/2, ox+w], y in [oy+h/2, oy+h]): GREEN (0, 255, 0)
    /// - Bottom-Left (x in [ox, ox+w/2], y in [oy, oy+h/2]): BLUE (0, 0, 255)
    /// - Bottom-Right (x in [ox+w/2, ox+w], y in [oy, oy+h/2]): YELLOW (255, 255, 0)
    fn build_quadrant_pdf(ox: i32, oy: i32, w: i32, h: i32, rotate_deg: i32) -> Vec<u8> {
        let hw = w / 2;
        let hh = h / 2;
        let stream = format!(
            "1 0 0 rg {ox} {} {hw} {hh} re f\n\
             0 1 0 rg {} {} {hw} {hh} re f\n\
             0 0 1 rg {ox} {oy} {hw} {hh} re f\n\
             1 1 0 rg {} {oy} {hw} {hh} re f\n",
            oy + hh,
            ox + hw,
            oy + hh,
            ox + hw,
        );
        let objects = [
            "1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n".to_string(),
            "2 0 obj\n<< /Type /Pages /Kids [3 0 R] /Count 1 >>\nendobj\n".to_string(),
            format!(
                "3 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [{ox} {oy} {} {}] /Rotate {rotate_deg} /Contents 4 0 R >>\nendobj\n",
                ox + w,
                oy + h
            ),
            format!(
                "4 0 obj\n<< /Length {} >>\nstream\n{stream}endstream\nendobj\n",
                stream.len()
            ),
        ];
        let mut out = Vec::new();
        out.extend_from_slice(b"%PDF-1.4\n");
        let mut offsets = vec![0usize];
        for obj in &objects {
            offsets.push(out.len());
            out.extend_from_slice(obj.as_bytes());
        }
        let xref_pos = out.len();
        writeln!(out, "xref\n0 {}", objects.len() + 1).unwrap();
        writeln!(out, "0000000000 65535 f ").unwrap();
        for off in offsets.iter().skip(1) {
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
        let (r, g, b) = (rgba[idx], rgba[idx + 1], rgba[idx + 2]);
        if r > 220 && g < 35 && b < 35 {
            Color::Red
        } else if r < 35 && g > 220 && b < 35 {
            Color::Green
        } else if r < 35 && g < 35 && b > 220 {
            Color::Blue
        } else if r > 220 && g > 220 && b < 35 {
            Color::Yellow
        } else {
            Color::Other(r, g, b)
        }
    }

    #[test]
    fn rotated_and_nonzero_origin_pdfs_render_and_crop_accurately() {
        let dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../target/test_tmp")
            .join(format!("pdf_rot_{}", folio_core::new_uuid()));
        std::fs::create_dir_all(&dir).unwrap();

        let bridge = MacOsPdfBridge::default();

        // Unrotated visual quadrants: TL=Red, TR=Green, BL=Blue, BR=Yellow.
        // Clockwise rotation expectations for (TL, TR, BL, BR):
        let cases: [(i32, Color, Color, Color, Color); 4] = [
            (0, Color::Red, Color::Green, Color::Blue, Color::Yellow),
            (90, Color::Blue, Color::Red, Color::Yellow, Color::Green),
            (180, Color::Yellow, Color::Blue, Color::Green, Color::Red),
            (270, Color::Green, Color::Yellow, Color::Red, Color::Blue),
        ];

        for (ox, oy) in [(0, 0), (50, 80)] {
            for (rot, exp_tl, exp_tr, exp_bl, exp_br) in cases {
                let doc_id = format!("rot_{rot}_o_{ox}_{oy}");
                let pdf_path = dir.join(format!("{doc_id}.pdf"));
                std::fs::write(&pdf_path, build_quadrant_pdf(ox, oy, 200, 100, rot)).unwrap();

                let count = bridge.open_document(&doc_id, &pdf_path).unwrap();
                assert_eq!(count, 1);

                let info = bridge.page_info(&doc_id, 0).unwrap();
                let (exp_w, exp_h) = if rot == 90 || rot == 270 {
                    (100.0, 200.0)
                } else {
                    (200.0, 100.0)
                };
                assert_eq!(info.width_pt, exp_w, "rot={rot} origin=({ox},{oy})");
                assert_eq!(info.height_pt, exp_h, "rot={rot} origin=({ox},{oy})");
                assert_eq!(info.rotation_deg, rot);

                // 1) Full-page render pixel check + PNG roundtrip match
                let full_req = TileRequest::full_page(&doc_id, 0, 1.0, false);
                let (fw, fh, rgba) = bridge.render_tile_rgba(&full_req).unwrap();
                assert_eq!((fw, fh), (exp_w as u32, exp_h as u32));
                assert_eq!(
                    classify_pixel(&rgba, fw, fw / 4, fh / 4),
                    exp_tl,
                    "full TL rot={rot} origin=({ox},{oy})"
                );
                assert_eq!(
                    classify_pixel(&rgba, fw, 3 * fw / 4, fh / 4),
                    exp_tr,
                    "full TR rot={rot} origin=({ox},{oy})"
                );
                assert_eq!(
                    classify_pixel(&rgba, fw, fw / 4, 3 * fh / 4),
                    exp_bl,
                    "full BL rot={rot} origin=({ox},{oy})"
                );
                assert_eq!(
                    classify_pixel(&rgba, fw, 3 * fw / 4, 3 * fh / 4),
                    exp_br,
                    "full BR rot={rot} origin=({ox},{oy})"
                );
                let tile = bridge.render_tile(&full_req).unwrap();
                assert_eq!(
                    tile.png_bytes,
                    folio_core::encode_png_rgba(&rgba, fw, fh).unwrap()
                );

                // Dark mode runs Rust fixed-point filter lock-free and preserves saturated quadrants.
                let dark_req = TileRequest::full_page(&doc_id, 0, 1.0, true);
                let dark_tile = bridge.render_tile(&dark_req).unwrap();
                let mut expected_dark = rgba.clone();
                folio_core::dark_filter_preserve_images(
                    &mut expected_dark,
                    fw as usize,
                    fh as usize,
                );
                assert_eq!(
                    dark_tile.png_bytes,
                    folio_core::encode_png_rgba(&expected_dark, fw, fh).unwrap()
                );

                // 2) Cropped quadrant tile renders (normalized top-left coords)
                let crops = [
                    (0.0, 0.0, exp_tl, "crop TL"),
                    (0.5, 0.0, exp_tr, "crop TR"),
                    (0.0, 0.5, exp_bl, "crop BL"),
                    (0.5, 0.5, exp_br, "crop BR"),
                ];
                for (nx, ny, expected_color, label) in crops {
                    let crop_req = TileRequest {
                        doc_id: doc_id.clone(),
                        page_idx: 0,
                        x: nx,
                        y: ny,
                        width: 0.5,
                        height: 0.5,
                        scale: 1.0,
                        dark_mode_preserve_images: false,
                    };
                    let (cw, ch, c_rgba) = bridge.render_tile_rgba(&crop_req).unwrap();
                    assert_eq!(
                        classify_pixel(&c_rgba, cw, cw / 2, ch / 2),
                        expected_color,
                        "{label} rot={rot} origin=({ox},{oy})"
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
        let dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../target/test_tmp")
            .join(format!("pdf_conc_{}", folio_core::new_uuid()));
        std::fs::create_dir_all(&dir).unwrap();
        let pdf_path = dir.join("doc.pdf");
        std::fs::write(&pdf_path, build_quadrant_pdf(0, 0, 200, 100, 0)).unwrap();

        let bridge = Arc::new(MacOsPdfBridge::default());
        bridge.open_document("conc_doc", &pdf_path).unwrap();

        let mut threads = Vec::new();
        for i in 0..4 {
            let b = Arc::clone(&bridge);
            threads.push(std::thread::spawn(move || {
                for _ in 0..8 {
                    let req = TileRequest::full_page("conc_doc", 0, 1.0, i % 2 == 1);
                    let _ = b.render_tile(&req);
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
        let dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../target/test_tmp")
            .join(format!("pdf_white_{}", folio_core::new_uuid()));
        std::fs::create_dir_all(&dir).unwrap();
        let pdf_path = dir.join("blank.pdf");
        let objects = [
            "1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n",
            "2 0 obj\n<< /Type /Pages /Kids [3 0 R] /Count 1 >>\nendobj\n",
            "3 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 64 64] >>\nendobj\n",
        ];
        let mut out = Vec::new();
        out.extend_from_slice(b"%PDF-1.4\n");
        let mut offsets = vec![0usize];
        for obj in &objects {
            offsets.push(out.len());
            out.extend_from_slice(obj.as_bytes());
        }
        let xref_pos = out.len();
        writeln!(out, "xref\n0 {}", objects.len() + 1).unwrap();
        writeln!(out, "0000000000 65535 f ").unwrap();
        for off in offsets.iter().skip(1) {
            writeln!(out, "{off:010} 00000 n ").unwrap();
        }
        writeln!(
            out,
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref_pos}\n%%EOF",
            objects.len() + 1
        )
        .unwrap();
        std::fs::write(&pdf_path, out).unwrap();

        let bridge = MacOsPdfBridge::default();
        bridge.open_document("blank_doc", &pdf_path).unwrap();
        let req = TileRequest::full_page("blank_doc", 0, 1.0, false);
        let (w, h, rgba) = bridge.render_tile_rgba(&req).unwrap();
        assert_eq!((w, h), (64, 64));
        assert_eq!(rgba.len(), 64 * 64 * 4);
        assert!(
            rgba.iter().all(|&b| b == 255),
            "expected pure opaque white RGBA"
        );

        bridge.close_document("blank_doc");
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn build_single_page_pdf_with_mediabox(media_box: &str) -> Vec<u8> {
        let objects = [
            "1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n".to_string(),
            "2 0 obj\n<< /Type /Pages /Kids [3 0 R] /Count 1 >>\nendobj\n".to_string(),
            format!("3 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [{media_box}] >>\nendobj\n"),
        ];
        let mut out = Vec::new();
        out.extend_from_slice(b"%PDF-1.4\n");
        let mut offsets = vec![0usize];
        for obj in &objects {
            offsets.push(out.len());
            out.extend_from_slice(obj.as_bytes());
        }
        let xref_pos = out.len();
        writeln!(out, "xref\n0 {}", objects.len() + 1).unwrap();
        writeln!(out, "0000000000 65535 f ").unwrap();
        for off in offsets.iter().skip(1) {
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

    #[test]
    fn extreme_mediabox_pdfs_return_error_without_sigtrap_crash() {
        let dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../target/test_tmp")
            .join(format!("pdf_extreme_mb_{}", folio_core::new_uuid()));
        std::fs::create_dir_all(&dir).unwrap();

        let bridge = MacOsPdfBridge::default();
        let overflow_cases = [
            ("mb_1e20", "0 0 100000000000000000000 100000000000000000000"),
            (
                "mb_1e30",
                "0 0 1000000000000000000000000000000.0 1000000000000000000000000000000.0",
            ),
        ];

        for (doc_id, box_spec) in overflow_cases {
            let pdf_path = dir.join(format!("{doc_id}.pdf"));
            std::fs::write(&pdf_path, build_single_page_pdf_with_mediabox(box_spec)).unwrap();
            if bridge.open_document(doc_id, &pdf_path).is_ok() {
                let req = TileRequest::full_page(doc_id, 0, 1.0, false);
                assert!(
                    matches!(
                        bridge.render_tile(&req),
                        Err(PdfNativeError::RenderFailed(_))
                    ),
                    "extreme MediaBox {doc_id} must cleanly return RenderFailed without SIGTRAP"
                );
                let _ = bridge.extract_line_rects(doc_id, 0);
                let _ = bridge.extract_toc(doc_id);
                bridge.close_document(doc_id);
            }
        }

        // Empty `/MediaBox [0 0 0 0]`: macOS 27 preserves 0x0 and returns `RenderFailed`,
        // whereas macOS 15 Sequoia PDFKit defaults empty rects to US Letter (612x792).
        // Both outcomes are safe as long as rendering never traps and produces valid RGBA/PNG.
        let zero_path = dir.join("mb_zero.pdf");
        std::fs::write(&zero_path, build_single_page_pdf_with_mediabox("0 0 0 0")).unwrap();
        if bridge.open_document("mb_zero", &zero_path).is_ok() {
            let req = TileRequest::full_page("mb_zero", 0, 1.0, false);
            match bridge.render_tile_rgba(&req) {
                Err(PdfNativeError::RenderFailed(_)) => {}
                Ok((w, h, rgba)) => {
                    assert!(
                        w > 0 && h > 0,
                        "fallback tile must have positive dimensions"
                    );
                    assert_eq!(rgba.len(), (w as usize) * (h as usize) * 4);
                    let tile = bridge.render_tile(&req).unwrap();
                    assert_eq!((tile.width, tile.height), (w, h));
                    assert!(!tile.png_bytes.is_empty());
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
        let dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../target/test_tmp")
            .join(format!("pdf_arp_{}", folio_core::new_uuid()));
        std::fs::create_dir_all(&dir).unwrap();
        let pdf_path = dir.join("loop.pdf");
        std::fs::write(&pdf_path, build_quadrant_pdf(0, 0, 200, 100, 0)).unwrap();

        let bridge = Arc::new(MacOsPdfBridge::default());
        bridge.open_document("arp_doc", &pdf_path).unwrap();

        let b = Arc::clone(&bridge);
        // Plain OS thread has no Cocoa RunLoop, matching Tokio `spawn_blocking` threads (C11).
        std::thread::spawn(move || {
            let req = TileRequest::full_page("arp_doc", 0, 1.0, false);
            for _ in 0..200 {
                let tile = b.render_tile(&req).unwrap();
                assert!(!tile.png_bytes.is_empty());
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
        let dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../target/test_tmp")
            .join(format!("pdf_jpeg_{}", folio_core::new_uuid()));
        std::fs::create_dir_all(&dir).unwrap();

        let bridge = MacOsPdfBridge::default();

        // 1) Rotations 0/90/180/270 + valid JPEG SOI (FF D8) and EOI (FF D9) markers.
        for rot in [0, 90, 180, 270] {
            let doc_id = format!("jpeg_rot_{rot}");
            let pdf_path = dir.join(format!("{doc_id}.pdf"));
            std::fs::write(&pdf_path, build_quadrant_pdf(20, 30, 300, 150, rot)).unwrap();
            bridge.open_document(&doc_id, &pdf_path).unwrap();

            let img = bridge.render_page_jpeg(&doc_id, 0, 144, 2048).unwrap();
            assert_eq!(img.mime_type, "image/jpeg");
            assert!(
                img.bytes.len() > 32 && img.bytes.starts_with(&[0xFF, 0xD8]),
                "missing JPEG SOI for rot={rot}"
            );
            assert!(
                img.bytes.ends_with(&[0xFF, 0xD9]),
                "missing JPEG EOI for rot={rot}"
            );
            if rot == 90 || rot == 270 {
                assert_eq!((img.width, img.height), (300, 600), "rot={rot}");
            } else {
                assert_eq!((img.width, img.height), (600, 300), "rot={rot}");
            }

            // 2) Aspect-preserving max_edge_px clamping (300x150 at 300 DPI would be 1250x625 -> clamp to 400).
            let clamped = bridge.render_page_jpeg(&doc_id, 0, 300, 400).unwrap();
            assert_eq!(clamped.mime_type, "image/jpeg");
            assert!(clamped.width.max(clamped.height) <= 400);
            if rot == 90 || rot == 270 {
                assert_eq!((clamped.width, clamped.height), (200, 400));
            } else {
                assert_eq!((clamped.width, clamped.height), (400, 200));
            }
            bridge.close_document(&doc_id);
        }

        // 3) IEEE-754 +1 px overshoot regression: 546x400 pt at 300 DPI clamped to max_edge_px = 1536
        //    must never yield 1537 > 1536.
        {
            let doc_id = "jpeg_ieee754_546";
            let pdf_path = dir.join(format!("{doc_id}.pdf"));
            std::fs::write(&pdf_path, build_quadrant_pdf(0, 0, 546, 400, 0)).unwrap();
            bridge.open_document(doc_id, &pdf_path).unwrap();
            let img = bridge.render_page_jpeg(doc_id, 0, 300, 1536).unwrap();
            assert_eq!(img.mime_type, "image/jpeg");
            assert!(
                img.width <= 1536 && img.height <= 1536,
                "IEEE-754 overshoot: got {}x{}, expected <= 1536",
                img.width,
                img.height
            );
            assert!(img.bytes.starts_with(&[0xFF, 0xD8]) && img.bytes.ends_with(&[0xFF, 0xD9]));
            bridge.close_document(doc_id);
        }

        // 4) Extreme MediaBox returns RenderFailed cleanly without SIGTRAP.
        for (doc_id, box_spec) in [
            (
                "j_mb_1e20",
                "0 0 100000000000000000000 100000000000000000000",
            ),
            (
                "j_mb_1e30",
                "0 0 1000000000000000000000000000000.0 1000000000000000000000000000000.0",
            ),
        ] {
            let pdf_path = dir.join(format!("{doc_id}.pdf"));
            std::fs::write(&pdf_path, build_single_page_pdf_with_mediabox(box_spec)).unwrap();
            if bridge.open_document(doc_id, &pdf_path).is_ok() {
                assert!(
                    matches!(
                        bridge.render_page_jpeg(doc_id, 0, 120, 2048),
                        Err(PdfNativeError::RenderFailed(_))
                    ),
                    "extreme MediaBox {doc_id} must return RenderFailed without SIGTRAP"
                );
                bridge.close_document(doc_id);
            }
        }

        let _ = std::fs::remove_dir_all(&dir);
    }
}

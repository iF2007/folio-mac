//! Shared OCR post-processing: `BboxAligner`, image-space visual layout / XY-cut
//! bbox localization, whitespace margin auto-crop + inverse affine transform,
//! vertical-slice interpolation, CJK punctuation/spacing repair, and native PDF
//! inline-math recovery.

use std::collections::{HashMap, HashSet};

use crate::core::types::{BlockType, DocumentBlock, InlineSpan, NormalizedRect, ParsedDocument};

/// Normalized margin crop box `[x0, y0, x1, y1]` in full-page `[0, 1]` coordinates.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MarginCropTransform {
    pub x0: f32,
    pub y0: f32,
    pub x1: f32,
    pub y1: f32,
    pub orig_w: u32,
    pub orig_h: u32,
    pub crop_x: u32,
    pub crop_y: u32,
    pub crop_w: u32,
    pub crop_h: u32,
    pub saved_area_ratio: f32,
}

impl MarginCropTransform {
    /// Map a normalized `[0, 1]` rect in cropped-image space back to full-page `[0, 1]` space.
    pub fn map_rect_to_full_page(&self, r: NormalizedRect) -> NormalizedRect {
        let w = (self.x1 - self.x0).max(1e-4);
        let h = (self.y1 - self.y0).max(1e-4);
        let x0 = (self.x0 + r.x0 * w).clamp(0.0, 1.0);
        let y0 = (self.y0 + r.y0 * h).clamp(0.0, 1.0);
        let mut x1 = (self.x0 + r.x1 * w).clamp(0.0, 1.0);
        let mut y1 = (self.y0 + r.y1 * h).clamp(0.0, 1.0);
        if x1 <= x0 {
            x1 = (x0 + 0.001).min(1.0);
        }
        if y1 <= y0 {
            y1 = (y0 + 0.001).min(1.0);
        }
        NormalizedRect::clamped(x0, y0, x1, y1).unwrap_or(r)
    }

    pub fn map_blocks_to_full_page(&self, blocks: &mut [DocumentBlock]) {
        for blk in blocks {
            blk.bbox = self.map_rect_to_full_page(blk.bbox);
        }
    }
}

/// Decoded 8-bit grayscale image buffer (`pixels.len() == width * height`).
#[derive(Debug, Clone)]
pub struct GrayImage {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
}

/// Fast macOS CoreGraphics/ImageIO FFI decoder & JPEG cropper (zero extra crates, `< 2 ms`).
#[cfg(target_os = "macos")]
mod macos_imageio {
    use std::f64::consts::{FRAC_PI_2, PI};
    use std::ffi::{c_char, c_void};

    type Ref = *const c_void;
    type MutRef = *mut c_void;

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

    #[link(name = "CoreFoundation", kind = "framework")]
    extern "C" {
        fn CFRelease(cf: Ref);
        fn CFDataCreate(alloc: Ref, bytes: *const u8, length: isize) -> Ref;
        fn CFDataCreateMutable(alloc: Ref, capacity: isize) -> MutRef;
        fn CFDataGetLength(data: Ref) -> isize;
        fn CFDataGetBytePtr(data: Ref) -> *const u8;
        fn CFStringCreateWithCString(alloc: Ref, s: *const c_char, enc: u32) -> Ref;
        fn CFNumberCreate(alloc: Ref, ty: isize, val: Ref) -> Ref;
        fn CFNumberGetValue(num: Ref, ty: isize, val: MutRef) -> bool;
        fn CFDictionaryCreate(
            alloc: Ref,
            keys: *const Ref,
            vals: *const Ref,
            n: isize,
            kc: Ref,
            vc: Ref,
        ) -> Ref;
        fn CFDictionaryGetValue(dict: Ref, key: Ref) -> Ref;
        static kCFTypeDictionaryKeyCallBacks: c_void;
        static kCFTypeDictionaryValueCallBacks: c_void;
    }

    #[link(name = "CoreGraphics", kind = "framework")]
    extern "C" {
        fn CGImageGetWidth(image: Ref) -> usize;
        fn CGImageGetHeight(image: Ref) -> usize;
        fn CGImageCreateWithImageInRect(image: Ref, rect: CGRect) -> Ref;
        fn CGImageRelease(image: Ref);
        fn CGColorSpaceCreateDeviceGray() -> Ref;
        fn CGColorSpaceCreateWithName(name: Ref) -> Ref;
        fn CGColorSpaceCreateDeviceRGB() -> Ref;
        fn CGColorSpaceRelease(space: Ref);
        fn CGBitmapContextCreate(
            data: MutRef,
            w: usize,
            h: usize,
            bpc: usize,
            bpr: usize,
            cs: Ref,
            info: u32,
        ) -> MutRef;
        fn CGBitmapContextCreateImage(c: MutRef) -> Ref;
        fn CGContextSetGrayFillColor(c: MutRef, gray: f64, alpha: f64);
        fn CGContextSetRGBFillColor(c: MutRef, r: f64, g: f64, b: f64, alpha: f64);
        fn CGContextFillRect(c: MutRef, rect: CGRect);
        fn CGContextDrawImage(c: MutRef, rect: CGRect, image: Ref);
        fn CGContextTranslateCTM(c: MutRef, tx: f64, ty: f64);
        fn CGContextScaleCTM(c: MutRef, sx: f64, sy: f64);
        fn CGContextRotateCTM(c: MutRef, angle: f64);
        fn CGContextRelease(c: MutRef);
        static kCGColorSpaceSRGB: Ref;
    }

    #[link(name = "ImageIO", kind = "framework")]
    extern "C" {
        fn CGImageSourceCreateWithData(data: Ref, opts: Ref) -> Ref;
        fn CGImageSourceCreateImageAtIndex(src: Ref, idx: usize, opts: Ref) -> Ref;
        fn CGImageSourceCopyPropertiesAtIndex(src: Ref, idx: usize, opts: Ref) -> Ref;
        fn CGImageDestinationCreateWithData(data: MutRef, uti: Ref, n: usize, opts: Ref) -> MutRef;
        fn CGImageDestinationAddImage(dst: MutRef, img: Ref, props: Ref);
        fn CGImageDestinationFinalize(dst: MutRef) -> bool;
        static kCGImageDestinationLossyCompressionQuality: Ref;
        static kCGImagePropertyOrientation: Ref;
    }

    macro_rules! cf_guard {
        ($name:ident, $ty:ty, $rel:ident) => {
            struct $name($ty);
            impl Drop for $name {
                fn drop(&mut self) {
                    if !self.0.is_null() {
                        unsafe { $rel(self.0) };
                    }
                }
            }
        };
    }
    cf_guard!(CfGuard, Ref, CFRelease);
    cf_guard!(CgImageGuard, Ref, CGImageRelease);
    cf_guard!(CgContextGuard, MutRef, CGContextRelease);
    cf_guard!(CgColorSpaceGuard, Ref, CGColorSpaceRelease);

    fn non_null(p: Ref) -> Option<Ref> {
        (!p.is_null()).then_some(p)
    }
    fn non_null_mut(p: MutRef) -> Option<MutRef> {
        (!p.is_null()).then_some(p)
    }
    fn cg_rect(x: f64, y: f64, width: f64, height: f64) -> CGRect {
        CGRect {
            origin: CGPoint { x, y },
            size: CGSize { width, height },
        }
    }

    unsafe fn read_exif_orientation(src: Ref) -> u32 {
        let Some(props) = non_null(CGImageSourceCopyPropertiesAtIndex(src, 0, std::ptr::null()))
        else {
            return 1;
        };
        let _g = CfGuard(props);
        let val = CFDictionaryGetValue(props, kCGImagePropertyOrientation);
        let mut o = 1i32;
        if !val.is_null()
            && CFNumberGetValue(val, 3, (&mut o as *mut i32).cast())
            && (1..=8).contains(&o)
        {
            o as u32
        } else {
            1
        }
    }

    unsafe fn draw_on_white(
        data: MutRef,
        dst: (usize, usize, usize),
        cs: Ref,
        info: u32,
        img: Ref,
        src: (usize, usize),
        orient: u32,
    ) -> Option<CgContextGuard> {
        let ((dw, dh, bpr), (sw, sh)) = (dst, src);
        let ctx = non_null_mut(CGBitmapContextCreate(data, dw, dh, 8, bpr, cs, info))?;
        let dr = cg_rect(0.0, 0.0, dw as f64, dh as f64);
        if info == 0 {
            CGContextSetGrayFillColor(ctx, 1.0, 1.0);
        } else {
            CGContextSetRGBFillColor(ctx, 1.0, 1.0, 1.0, 1.0);
        }
        CGContextFillRect(ctx, dr);
        apply_exif_orientation_ctm(ctx, orient, dw as f64, dh as f64);
        CGContextDrawImage(ctx, cg_rect(0.0, 0.0, sw as f64, sh as f64), img);
        Some(CgContextGuard(ctx))
    }

    fn decode_cg_image_with_orientation(bytes: &[u8]) -> Option<(CgImageGuard, u32)> {
        if bytes.is_empty() || bytes.len() > 64 * 1024 * 1024 {
            return None;
        }
        unsafe {
            let cf_data = non_null(CFDataCreate(
                std::ptr::null(),
                bytes.as_ptr(),
                bytes.len() as isize,
            ))?;
            let _dg = CfGuard(cf_data);
            let src = non_null(CGImageSourceCreateWithData(cf_data, std::ptr::null()))?;
            let _sg = CfGuard(src);
            let orient = read_exif_orientation(src);
            let img = non_null(CGImageSourceCreateImageAtIndex(src, 0, std::ptr::null()))?;
            Some((CgImageGuard(img), orient))
        }
    }

    #[cfg(test)]
    pub fn image_exif_orientation(bytes: &[u8]) -> Option<u32> {
        decode_cg_image_with_orientation(bytes).map(|(_, o)| o)
    }

    unsafe fn apply_exif_orientation_ctm(ctx: MutRef, orient: u32, w: f64, h: f64) {
        let (tx, ty, ang, sx, sy) = match orient {
            2 => (w, 0.0, 0.0, -1.0, 1.0),
            3 => (w, h, PI, 1.0, 1.0),
            4 => (0.0, h, 0.0, 1.0, -1.0),
            5 => (w, h, -FRAC_PI_2, -1.0, 1.0),
            6 => (0.0, h, -FRAC_PI_2, 1.0, 1.0),
            7 => (0.0, 0.0, FRAC_PI_2, -1.0, 1.0),
            8 => (w, 0.0, FRAC_PI_2, 1.0, 1.0),
            _ => return,
        };
        if tx != 0.0 || ty != 0.0 {
            CGContextTranslateCTM(ctx, tx, ty);
        }
        if ang != 0.0 {
            CGContextRotateCTM(ctx, ang);
        }
        if sx != 1.0 || sy != 1.0 {
            CGContextScaleCTM(ctx, sx, sy);
        }
    }

    fn decode_grayscale_from_cg(img: Ref, orient: u32) -> Option<super::GrayImage> {
        unsafe {
            let (sw, sh) = (CGImageGetWidth(img), CGImageGetHeight(img));
            if sw == 0 || sh == 0 || sw > 8192 || sh > 8192 {
                return None;
            }
            let (dw, dh) = if matches!(orient, 5..=8) {
                (sh, sw)
            } else {
                (sw, sh)
            };
            let mut pixels = vec![255u8; dw.checked_mul(dh)?];
            let cs = non_null(CGColorSpaceCreateDeviceGray())?;
            let _csg = CgColorSpaceGuard(cs);
            let _ctxg = draw_on_white(
                pixels.as_mut_ptr().cast(),
                (dw, dh, dw),
                cs,
                0,
                img,
                (sw, sh),
                orient,
            )?;
            Some(super::GrayImage {
                width: dw as u32,
                height: dh as u32,
                pixels,
            })
        }
    }

    pub fn decode_grayscale(bytes: &[u8]) -> Option<super::GrayImage> {
        let (img, orient) = decode_cg_image_with_orientation(bytes)?;
        decode_grayscale_from_cg(img.0, orient)
    }

    /// Crop upright (EXIF == 1) `CGImageRef` to 8-bit sRGB JPEG over opaque white.
    fn crop_cg_to_jpeg(
        img: Ref,
        orient: u32,
        x: u32,
        y: u32,
        w: u32,
        h: u32,
        quality: f64,
    ) -> Option<Vec<u8>> {
        if orient != 1 {
            return None;
        }
        unsafe {
            let (fw, fh) = (CGImageGetWidth(img) as u32, CGImageGetHeight(img) as u32);
            if w == 0
                || h == 0
                || w > 8192
                || h > 8192
                || x.saturating_add(w) > fw
                || y.saturating_add(h) > fh
            {
                return None;
            }
            let cropped = non_null(CGImageCreateWithImageInRect(
                img,
                cg_rect(f64::from(x), f64::from(y), f64::from(w), f64::from(h)),
            ))?;
            let _cg = CgImageGuard(cropped);
            let (wu, hu) = (w as usize, h as usize);
            let bpr = wu.checked_mul(4)?;
            let mut rgbx = vec![255u8; bpr.checked_mul(hu)?];
            let srgb = CGColorSpaceCreateWithName(kCGColorSpaceSRGB);
            let cs = non_null(if !srgb.is_null() {
                srgb
            } else {
                CGColorSpaceCreateDeviceRGB()
            })?;
            let _csg = CgColorSpaceGuard(cs);
            let ctxg = draw_on_white(
                rgbx.as_mut_ptr().cast(),
                (wu, hu, bpr),
                cs,
                5,
                cropped,
                (wu, hu),
                1,
            )?;
            let norm = non_null(CGBitmapContextCreateImage(ctxg.0))?;
            let _ng = CgImageGuard(norm);
            let out_data = non_null_mut(CFDataCreateMutable(std::ptr::null(), 0))?;
            let _og = CfGuard(out_data as Ref);
            let uti = non_null(CFStringCreateWithCString(
                std::ptr::null(),
                c"public.jpeg".as_ptr(),
                0x0800_0100,
            ))?;
            let _ug = CfGuard(uti);
            let dst = non_null_mut(CGImageDestinationCreateWithData(
                out_data,
                uti,
                1,
                std::ptr::null(),
            ))?;
            let _dg = CfGuard(dst as Ref);
            let q = quality.clamp(0.1, 1.0);
            let num = CFNumberCreate(std::ptr::null(), 13, (&q as *const f64).cast());
            let _numg = CfGuard(num);
            let props = if !num.is_null() {
                CFDictionaryCreate(
                    std::ptr::null(),
                    [kCGImageDestinationLossyCompressionQuality].as_ptr(),
                    [num].as_ptr(),
                    1,
                    &raw const kCFTypeDictionaryKeyCallBacks,
                    &raw const kCFTypeDictionaryValueCallBacks,
                )
            } else {
                std::ptr::null()
            };
            let _pg = CfGuard(props);
            CGImageDestinationAddImage(dst, norm, props);
            if !CGImageDestinationFinalize(dst) {
                return None;
            }
            let (len, ptr) = (
                CFDataGetLength(out_data as Ref),
                CFDataGetBytePtr(out_data as Ref),
            );
            (!ptr.is_null() && len > 0)
                .then(|| std::slice::from_raw_parts(ptr, len as usize).to_vec())
        }
    }

    #[cfg(test)]
    pub fn crop_to_jpeg(
        bytes: &[u8],
        x: u32,
        y: u32,
        w: u32,
        h: u32,
        quality: f64,
    ) -> Option<Vec<u8>> {
        let (img, orient) = decode_cg_image_with_orientation(bytes)?;
        crop_cg_to_jpeg(img.0, orient, x, y, w, h, quality)
    }

    pub fn auto_crop_margins(
        bytes: &[u8],
        pad_px: u32,
        min_save_ratio: f32,
    ) -> Option<(Vec<u8>, super::MarginCropTransform)> {
        let (img, orient) = decode_cg_image_with_orientation(bytes)?;
        if orient != 1 {
            return None;
        }
        let gray = decode_grayscale_from_cg(img.0, orient)?;
        let tf = super::detect_whitespace_margin_crop(&gray, pad_px, min_save_ratio)?;
        let jpeg = crop_cg_to_jpeg(
            img.0, orient, tf.crop_x, tf.crop_y, tf.crop_w, tf.crop_h, 0.88,
        )?;
        Some((jpeg, tf))
    }
}

/// Decode JPEG/PNG/WebP image bytes into an 8-bit grayscale buffer.
pub fn decode_image_grayscale(bytes: &[u8]) -> Option<GrayImage> {
    #[cfg(target_os = "macos")]
    {
        macos_imageio::decode_grayscale(bytes)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = bytes;
        None
    }
}

/// Estimate page background luminance from border pixels and build an ink mask
/// (`1` = foreground ink, `0` = background).
fn build_foreground_mask(gray: &GrayImage) -> (Vec<u8>, u8) {
    let (w, h) = (gray.width as usize, gray.height as usize);
    let (mut hist, mut cnt) = ([0u32; 256], 0u32);
    if w > 0 && h > 0 {
        for x in 0..w {
            hist[gray.pixels[x] as usize] += 1;
            hist[gray.pixels[(h - 1) * w + x] as usize] += 1;
            cnt += 2;
        }
        for y in 1..h.saturating_sub(1) {
            hist[gray.pixels[y * w] as usize] += 1;
            hist[gray.pixels[y * w + w - 1] as usize] += 1;
            cnt += 2;
        }
    }
    let (mut acc, mut bg) = (0u32, 255u8);
    for (v, &c) in hist.iter().enumerate() {
        acc += c;
        if acc >= cnt / 2 {
            bg = v as u8;
            break;
        }
    }
    let (bg_i, thresh) = (i16::from(bg), if bg >= 230 { 18 } else { 15 });
    let mask = gray
        .pixels
        .iter()
        .map(|&px| u8::from((i16::from(px) - bg_i).abs() > thresh))
        .collect();
    (mask, bg)
}

pub fn detect_whitespace_margin_crop(
    gray: &GrayImage,
    pad_px: u32,
    min_save_ratio: f32,
) -> Option<MarginCropTransform> {
    let (w, h) = (gray.width as usize, gray.height as usize);
    if w < 128 || h < 128 || gray.pixels.len() < w * h {
        return None;
    }
    let (mask, _) = build_foreground_mask(gray);
    let (min_row, min_col) = ((w / 500).max(2), (h / 500).max(2));
    let (mut y0, mut y1) = (None, 0usize);
    for y in 0..h {
        let sum: usize = mask[y * w..(y + 1) * w].iter().map(|&v| v as usize).sum();
        if sum > min_row {
            y0.get_or_insert(y);
            y1 = y + 1;
        }
    }
    let y0 = y0?;
    let mut cols = vec![0usize; w];
    for y in y0..y1 {
        for (x, &v) in mask[y * w..(y + 1) * w].iter().enumerate() {
            cols[x] += v as usize;
        }
    }
    let x0 = cols.iter().position(|&c| c > min_col)?;
    let x1 = cols.iter().rposition(|&c| c > min_col)? + 1;
    let pad = pad_px as usize;
    let (cx0, cy0, cx1, cy1) = (
        x0.saturating_sub(pad),
        y0.saturating_sub(pad),
        (x1 + pad).min(w),
        (y1 + pad).min(h),
    );
    let (cw, ch) = (cx1 - cx0, cy1 - cy0);
    let saved = 1.0 - (cw * ch) as f32 / (w * h) as f32;
    (cw >= 64 && ch >= 64 && saved >= min_save_ratio).then_some(MarginCropTransform {
        x0: cx0 as f32 / w as f32,
        y0: cy0 as f32 / h as f32,
        x1: cx1 as f32 / w as f32,
        y1: cy1 as f32 / h as f32,
        orig_w: gray.width,
        orig_h: gray.height,
        crop_x: cx0 as u32,
        crop_y: cy0 as u32,
        crop_w: cw as u32,
        crop_h: ch as u32,
        saved_area_ratio: saved,
    })
}

/// Auto-crop uniform margins; skips EXIF Orientation != 1 to preserve orientation metadata.
pub fn auto_crop_image_margins(
    bytes: &[u8],
    pad_px: u32,
    min_save_ratio: f32,
) -> Option<(Vec<u8>, MarginCropTransform)> {
    #[cfg(target_os = "macos")]
    {
        macos_imageio::auto_crop_margins(bytes, pad_px, min_save_ratio)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (bytes, pad_px, min_save_ratio);
        None
    }
}

/// Fast table-grid detector (`h_rules >= 3 || (h_rules >= 2 && v_rules >= 3)`).
#[allow(dead_code)]
pub fn has_visual_table_grid(bytes: &[u8]) -> bool {
    let Some(gray) = decode_image_grayscale(bytes) else {
        return false;
    };
    let (w, h) = (gray.width as usize, gray.height as usize);
    if w < 32 || h < 32 || gray.pixels.len() < w * h {
        return false;
    }
    let (mask, _) = build_foreground_mask(&gray);
    fn count_rules(len: usize, max_t: usize, mut is_rule: impl FnMut(usize) -> bool) -> usize {
        let (mut n, mut i) = (0usize, 0usize);
        while i < len {
            if !is_rule(i) {
                i += 1;
                continue;
            }
            let s = i;
            while i + 1 < len && is_rule(i + 1) {
                i += 1;
            }
            let end = i + 1;
            if end - s <= max_t {
                n += 1;
                i = end + 6;
            } else {
                i = end;
            }
        }
        n
    }
    fn has_run(len: usize, min_r: usize, mut at: impl FnMut(usize) -> u8) -> bool {
        let (mut run, mut gap) = (0usize, 0usize);
        for k in 0..len {
            if at(k) != 0 {
                run += 1 + gap;
                gap = 0;
                if run >= min_r {
                    return true;
                }
            } else if run > 0 && gap < 2 {
                gap += 1;
            } else {
                run = 0;
                gap = 0;
            }
        }
        false
    }
    let (min_h, min_v) = ((w * 25 / 100).max(16), (h * 10 / 100).max(16));
    let h_rules = count_rules(h, (h / 40).clamp(10, 24), |y| {
        has_run(w, min_h, |x| mask[y * w + x])
    });
    if h_rules >= 3 {
        return true;
    }
    h_rules >= 2
        && count_rules(w, (w / 40).clamp(10, 24), |x| {
            has_run(h, min_v, |y| mask[y * w + x])
        }) >= 3
}

/// Visual ink region detected in image space via recursive XY-cut projection profiles.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct VisualRegion {
    pub bbox: NormalizedRect,
    pub ink_pixels: usize,
    pub is_wide_grid: bool,
}

fn split_projection_runs(proj: &[usize], min_gap: usize, min_run: usize) -> Vec<(usize, usize)> {
    let n = proj.len();
    let mut spans = Vec::new();
    let mut i = 0;
    while i < n {
        if proj[i] == 0 {
            i += 1;
            continue;
        }
        let s = i;
        let mut end = i;
        while i < n {
            if proj[i] > 0 {
                i += 1;
                end = i;
            } else {
                let g0 = i;
                while i < n && proj[i] == 0 {
                    i += 1;
                }
                if i - g0 >= min_gap || i == n {
                    end = g0;
                    break;
                }
            }
        }
        if end.saturating_sub(s) >= min_run {
            spans.push((s, end));
        }
    }
    spans
}

fn median_usize(vals: &mut [usize]) -> usize {
    if vals.is_empty() {
        return 0;
    }
    vals.sort_unstable();
    vals[vals.len() / 2]
}

struct XyCtx<'a> {
    mask: &'a [u8],
    fw: usize,
    fh: usize,
    out: Vec<(usize, usize, usize, usize, usize)>,
}

impl<'a> XyCtx<'a> {
    fn tight(
        &self,
        x0: usize,
        y0: usize,
        x1: usize,
        y1: usize,
    ) -> Option<(usize, usize, usize, usize, usize)> {
        let (mut mx0, mut mx1, mut my0, mut my1, mut ink) = (x1, x0, y1, y0, 0usize);
        for y in y0..y1 {
            for (dx, &v) in self.mask[y * self.fw + x0..y * self.fw + x1]
                .iter()
                .enumerate()
            {
                if v != 0 {
                    let ax = x0 + dx;
                    mx0 = mx0.min(ax);
                    mx1 = mx1.max(ax + 1);
                    my0 = my0.min(y);
                    my1 = my1.max(y + 1);
                    ink += 1;
                }
            }
        }
        (ink > 0 && mx1 > mx0 && my1 > my0).then_some((mx0, my0, mx1, my1, ink))
    }

    fn split_h(
        &mut self,
        tx0: usize,
        ty0: usize,
        tx1: usize,
        spans: Vec<(usize, usize)>,
        depth: u8,
    ) {
        for (a, b) in spans {
            self.recurse(tx0, ty0 + a, tx1, ty0 + b, depth + 1);
        }
    }

    fn recurse(&mut self, x0: usize, y0: usize, x1: usize, y1: usize, depth: u8) {
        let Some((tx0, ty0, tx1, ty1, ink)) = self.tight(x0, y0, x1, y1) else {
            return;
        };
        let (bw, bh) = (tx1 - tx0, ty1 - ty0);
        if depth >= 5 || (bw < 16 && bh < 12) {
            self.out.push((tx0, ty0, tx1, ty1, ink));
            return;
        }
        let (mut rproj, mut cproj) = (vec![0usize; bh], vec![0usize; bw]);
        for (y, rp) in rproj.iter_mut().enumerate() {
            for (x, &v) in self.mask[(ty0 + y) * self.fw + tx0..(ty0 + y) * self.fw + tx1]
                .iter()
                .enumerate()
            {
                if v != 0 {
                    *rp += 1;
                    cproj[x] += 1;
                }
            }
        }
        if depth == 0 {
            let hs = split_projection_runs(&rproj, (bh / 40).max(14), 6);
            if hs.len() > 1 {
                return self.split_h(tx0, ty0, tx1, hs, depth);
            }
        }
        let vs = split_projection_runs(&cproj, (bw / 33).max(24), (bw * 15 / 100).max(40));
        if vs.len() > 1 && bw * 100 > self.fw * 45 && bh * 100 > self.fh * 12 {
            for (a, b) in vs {
                self.recurse(tx0 + a, ty0, tx0 + b, ty1, depth + 1);
            }
            return;
        }
        let h_lines = split_projection_runs(&rproj, 2, 4);
        if h_lines.len() >= 2 {
            let mut gaps: Vec<usize> = h_lines.windows(2).map(|w| w[1].0 - w[0].1).collect();
            let mut lhs: Vec<usize> = h_lines.iter().map(|&(a, b)| b - a).collect();
            let para_gap = ((median_usize(&mut gaps) * 165 / 100) + 2)
                .max(median_usize(&mut lhs) * 3 / 4)
                .max(10);
            let ps = split_projection_runs(&rproj, para_gap, 4);
            if ps.len() > 1 {
                return self.split_h(tx0, ty0, tx1, ps, depth);
            }
        }
        if bh * 100 > bw * 115 {
            let v_lines = split_projection_runs(&cproj, 3, 6);
            if v_lines.len() >= 2 {
                let mut vg: Vec<usize> = v_lines.windows(2).map(|w| w[1].0 - w[0].1).collect();
                let vp =
                    split_projection_runs(&cproj, (median_usize(&mut vg) * 140 / 100).max(10), 6);
                for (a, b) in if vp.len() >= 2 { vp } else { v_lines } {
                    if let Some(tb) = self.tight(tx0 + a, ty0, tx0 + b, ty1) {
                        self.out.push(tb);
                    }
                }
                return;
            }
        }
        self.out.push((tx0, ty0, tx1, ty1, ink));
    }
}

/// Detect real ink-tight visual layout regions in reading order via recursive XY-cut.
pub fn detect_visual_layout_regions(gray: &GrayImage) -> Vec<VisualRegion> {
    let (w, h) = (gray.width as usize, gray.height as usize);
    if w < 16 || h < 16 || gray.pixels.len() < w * h {
        return Vec::new();
    }
    let (mask, _) = build_foreground_mask(gray);
    let mut ctx = XyCtx {
        mask: &mask,
        fw: w,
        fh: h,
        out: Vec::new(),
    };
    ctx.recurse(0, 0, w, h, 0);
    let (wf, hf) = (w as f32, h as f32);
    ctx.out
        .into_iter()
        .filter_map(|(x0, y0, x1, y1, ink)| {
            if ink < 24 {
                return None;
            }
            let (bw, bh) = (x1 - x0, y1 - y0);
            let rule_rows = (y0..y1)
                .filter(|&y| {
                    mask[y * w + x0..y * w + x1]
                        .iter()
                        .map(|&v| v as usize)
                        .sum::<usize>()
                        * 100
                        >= bw * 65
                })
                .count();
            let nx0 = (x0 as f32 / wf).clamp(0.0, 0.998);
            let ny0 = (y0 as f32 / hf).clamp(0.0, 0.998);
            let bbox = NormalizedRect::clamped(
                nx0,
                ny0,
                (x1 as f32 / wf).clamp(nx0 + 0.001, 1.0),
                (y1 as f32 / hf).clamp(ny0 + 0.001, 1.0),
            )
            .ok()?;
            Some(VisualRegion {
                bbox,
                ink_pixels: ink,
                is_wide_grid: rule_rows >= 2 && bw * 100 >= w * 35 && bh >= 40,
            })
        })
        .collect()
}

pub fn is_placeholder_rect(r: NormalizedRect) -> bool {
    (r.x0 - 0.05).abs() < 1e-4
        && (r.y0 - 0.05).abs() < 1e-4
        && (r.x1 - 0.95).abs() < 1e-4
        && (r.y1 - 0.95).abs() < 1e-4
}

fn is_fixed_image_block(b: &DocumentBlock) -> bool {
    matches!(b.block_type, BlockType::Image | BlockType::Chart) && !is_placeholder_rect(b.bbox)
}

fn merge_rects(rects: &[NormalizedRect]) -> Option<NormalizedRect> {
    let f = *rects.first()?;
    let (x0, y0, x1, y1) = rects[1..].iter().fold((f.x0, f.y0, f.x1, f.y1), |a, r| {
        (a.0.min(r.x0), a.1.min(r.y0), a.2.max(r.x1), a.3.max(r.y1))
    });
    NormalizedRect::clamped(x0, y0, x1, y1).ok()
}

fn block_visual_weight(blk: &DocumentBlock) -> f32 {
    let n = blk.text.chars().count() as f32;
    match blk.block_type {
        BlockType::Table => (n * 1.4).max(120.0),
        BlockType::Equation => (n * 1.2).max(50.0),
        BlockType::DocTitle | BlockType::ParagraphTitle => (n * 0.9).max(24.0),
        _ => n.max(20.0),
    }
}

fn split_rect_proportionally(rect: NormalizedRect, weights: &[f32]) -> Vec<NormalizedRect> {
    let n = weights.len();
    let (rw, rh) = (rect.x1 - rect.x0, rect.y1 - rect.y0);
    if n <= 1 || rw <= 2e-4 || rh <= 2e-4 {
        return vec![rect; n];
    }
    let total = weights.iter().sum::<f32>().max(1.0);
    let vertical = rh > rw * 1.35 && rw < 0.45;
    let mut acc = 0.0_f32;
    weights
        .iter()
        .enumerate()
        .map(|(i, &w)| {
            let f0 = acc / total;
            acc += w;
            let f1 = if i + 1 == n { 1.0 } else { acc / total };
            let r = if vertical {
                let x0 = (rect.x0 + rw * f0).clamp(rect.x0, rect.x1);
                NormalizedRect::clamped(
                    x0,
                    rect.y0,
                    (rect.x0 + rw * f1).clamp(x0, rect.x1),
                    rect.y1,
                )
            } else {
                let y0 = (rect.y0 + rh * f0).clamp(rect.y0, rect.y1);
                NormalizedRect::clamped(
                    rect.x0,
                    y0,
                    rect.x1,
                    (rect.y0 + rh * f1).clamp(y0, rect.y1),
                )
            };
            r.unwrap_or(rect)
        })
        .collect()
}

fn partition_by_cumulative_weights(src: &[f32], dst: &[f32]) -> Vec<(usize, usize)> {
    let (m, n) = (src.len(), dst.len());
    let (s_tot, d_tot) = (
        src.iter().sum::<f32>().max(1.0),
        dst.iter().sum::<f32>().max(1.0),
    );
    let (mut start, mut s_cum, mut d_pre, mut out) = (0, 0.0_f32, 0.0_f32, Vec::with_capacity(m));
    for (idx, &sw) in src.iter().enumerate() {
        s_cum += sw;
        let max_end = n - (m - 1 - idx);
        let end = if idx + 1 == m {
            n
        } else {
            let target = s_cum / s_tot;
            let (mut best, mut best_err, mut d_cum) = ((start + 1).min(max_end), f32::MAX, d_pre);
            for cand in (start + 1)..=max_end {
                d_cum += dst[cand - 1];
                let err = (d_cum / d_tot - target).abs();
                if err < best_err {
                    best_err = err;
                    best = cand;
                }
            }
            best
        };
        d_pre += dst[start..end].iter().sum::<f32>();
        out.push((start, end));
        start = end;
    }
    out
}

fn place_adjacent_to_anchor(
    blocks: &mut [DocumentBlock],
    t_slice: &[usize],
    anchor: NormalizedRect,
    above: bool,
) {
    let (y0, y1) = if above {
        let top = anchor.y0.max(0.02);
        ((top - 0.08).max(0.01), top)
    } else {
        let bot = anchor.y1.min(0.98);
        (bot, (bot + 0.08).min(0.99))
    };
    let rect = NormalizedRect::clamped(anchor.x0, y0, anchor.x1, y1).unwrap_or(anchor);
    let ws: Vec<f32> = t_slice
        .iter()
        .map(|&bi| block_visual_weight(&blocks[bi]))
        .collect();
    for (&bi, r) in t_slice.iter().zip(split_rect_proportionally(rect, &ws)) {
        blocks[bi].bbox = r;
    }
}

/// Align placeholder markdown blocks to detected visual layout regions, preserving exact image bboxes.
pub fn localize_markdown_blocks_from_image(
    blocks: &mut [DocumentBlock],
    gray: &GrayImage,
) -> usize {
    let regions = detect_visual_layout_regions(gray);
    let targets: Vec<usize> = blocks
        .iter()
        .enumerate()
        .filter_map(|(i, b)| (!is_fixed_image_block(b)).then_some(i))
        .collect();
    if regions.is_empty() || targets.is_empty() {
        return 0;
    }
    let fixed_imgs: Vec<NormalizedRect> = blocks
        .iter()
        .filter(|b| is_fixed_image_block(b))
        .map(|b| b.bbox)
        .collect();
    let filtered: Vec<VisualRegion> = regions
        .iter()
        .copied()
        .filter(|reg| {
            !fixed_imgs.iter().any(|im| {
                let b = reg.bbox;
                let inter = (b.x1.min(im.x1) - b.x0.max(im.x0)).max(0.0)
                    * (b.y1.min(im.y1) - b.y0.max(im.y0)).max(0.0);
                inter / ((b.x1 - b.x0) * (b.y1 - b.y0)).max(1e-6) > 0.65
            })
        })
        .collect();
    let avail = if filtered.is_empty() {
        regions
    } else {
        filtered
    };
    let (m, k) = (targets.len(), avail.len());
    let assign = |blocks: &mut [DocumentBlock], ts: &[usize], rs: &[VisualRegion]| {
        if ts.is_empty() || rs.is_empty() {
            return;
        }
        if ts.len() == rs.len() {
            for (&bi, reg) in ts.iter().zip(rs) {
                blocks[bi].bbox = reg.bbox;
            }
            return;
        }
        let bw: Vec<f32> = ts
            .iter()
            .map(|&bi| block_visual_weight(&blocks[bi]))
            .collect();
        let rw: Vec<f32> = rs.iter().map(|r| (r.ink_pixels as f32).max(1.0)).collect();
        if rs.len() > ts.len() {
            for (&bi, (a, b)) in ts.iter().zip(partition_by_cumulative_weights(&bw, &rw)) {
                let rects: Vec<NormalizedRect> = rs[a..b].iter().map(|r| r.bbox).collect();
                if let Some(merged) = merge_rects(&rects) {
                    blocks[bi].bbox = merged;
                }
            }
        } else {
            for (reg, (a, b)) in rs.iter().zip(partition_by_cumulative_weights(&rw, &bw)) {
                for (&bi, sub) in ts[a..b]
                    .iter()
                    .zip(split_rect_proportionally(reg.bbox, &bw[a..b]))
                {
                    blocks[bi].bbox = sub;
                }
            }
        }
    };
    let table_t: Vec<usize> = targets
        .iter()
        .enumerate()
        .filter_map(|(pos, &bi)| (blocks[bi].block_type == BlockType::Table).then_some(pos))
        .collect();
    let grid_r: Vec<usize> = avail
        .iter()
        .enumerate()
        .filter_map(|(ri, r)| r.is_wide_grid.then_some(ri))
        .collect();
    if table_t.is_empty() || table_t.len() != grid_r.len() {
        assign(blocks, &targets, &avail);
        return m;
    }
    let (mut t_cur, mut r_cur) = (0usize, 0usize);
    for (tp, gr) in table_t.into_iter().zip(grid_r) {
        if tp > t_cur && gr > r_cur {
            assign(blocks, &targets[t_cur..tp], &avail[r_cur..gr]);
        } else if tp > t_cur {
            place_adjacent_to_anchor(blocks, &targets[t_cur..tp], avail[gr].bbox, true);
        }
        blocks[targets[tp]].bbox = avail[gr].bbox;
        t_cur = tp + 1;
        r_cur = gr + 1;
    }
    if t_cur < m {
        if r_cur < k {
            assign(blocks, &targets[t_cur..], &avail[r_cur..]);
        } else {
            place_adjacent_to_anchor(blocks, &targets[t_cur..], avail[k - 1].bbox, false);
        }
    }
    m
}

pub fn localize_markdown_blocks_from_image_bytes(
    blocks: &mut [DocumentBlock],
    img_bytes: &[u8],
) -> usize {
    decode_image_grayscale(img_bytes).map_or(0, |g| localize_markdown_blocks_from_image(blocks, &g))
}

#[derive(Debug, Clone, PartialEq)]
pub struct NativeLineRect {
    pub text: String,
    pub bbox: NormalizedRect,
}

fn is_han(c: char) -> bool {
    matches!(c, '\u{3400}'..='\u{9FFF}' | '\u{F900}'..='\u{FAFF}')
}

fn is_cjk(c: char) -> bool {
    is_han(c)
        || matches!(
            c,
            '\u{3000}'..='\u{30FF}' | '\u{31F0}'..='\u{31FF}' | '\u{1100}'..='\u{11FF}' | '\u{AC00}'..='\u{D7AF}'
        )
}

fn tokenize_normalized(s: &str) -> HashSet<String> {
    let (mut tokens, mut latin, mut prev_cjk) = (HashSet::new(), String::new(), None::<char>);
    for ch in s.chars() {
        if is_cjk(ch) && !('\u{3000}'..='\u{303F}').contains(&ch) {
            if !latin.is_empty() {
                tokens.insert(std::mem::take(&mut latin));
            }
            tokens.insert(ch.to_string());
            if let Some(prev) = prev_cjk {
                tokens.insert(format!("{prev}{ch}"));
            }
            prev_cjk = Some(ch);
        } else if ch.is_alphanumeric() {
            prev_cjk = None;
            latin.extend(ch.to_lowercase());
        } else {
            prev_cjk = None;
            if !latin.is_empty() {
                tokens.insert(std::mem::take(&mut latin));
            }
        }
    }
    if !latin.is_empty() {
        tokens.insert(latin);
    }
    tokens
}

fn token_overlap(a: &HashSet<String>, b: &HashSet<String>) -> f32 {
    if a.is_empty() || b.is_empty() {
        return 0.0;
    }
    let inter = a.intersection(b).count() as f32;
    let m = a.len().min(b.len());
    if m < 2 {
        inter / (a.len() as f32 + b.len() as f32 - inter).max(1.0)
    } else {
        inter / m as f32
    }
}

pub struct BboxAligner;

impl BboxAligner {
    pub fn align_texts(
        texts: &[&str],
        native_lines: &[NativeLineRect],
    ) -> Vec<Option<NormalizedRect>> {
        let line_toks: Vec<HashSet<String>> = native_lines
            .iter()
            .map(|l| tokenize_normalized(&l.text))
            .collect();
        let blk_toks: Vec<HashSet<String>> = texts.iter().map(|t| tokenize_normalized(t)).collect();
        let (mut cursor, mut results) = (0_usize, Vec::with_capacity(texts.len()));

        for (bi, bt) in blk_toks.iter().enumerate() {
            if bt.is_empty() || cursor >= native_lines.len() {
                results.push(None);
                continue;
            }
            let (mut best, mut best_score) = (None, 0.0_f32);
            for (i, lt) in line_toks.iter().enumerate().skip(cursor) {
                let s = token_overlap(bt, lt);
                if s > best_score {
                    best_score = s;
                    best = Some(i);
                    if s >= 0.85 && lt.len() >= 2 && bt.len() >= 2 {
                        break;
                    }
                }
            }
            let Some(start) = best.filter(|_| best_score >= 0.35) else {
                results.push(None);
                continue;
            };
            let mut merged = native_lines[start].bbox;
            let mut covered: HashSet<String> = line_toks[start].intersection(bt).cloned().collect();
            let mut end = start;
            while end + 1 < native_lines.len() && covered.len() < bt.len() {
                let nl = &line_toks[end + 1];
                if nl.is_empty() {
                    break;
                }
                let (mut hits, mut strong) = (0_usize, 0_usize);
                for t in nl
                    .iter()
                    .filter(|t| bt.contains(*t) && !covered.contains(*t))
                {
                    hits += 1;
                    strong += usize::from(t.chars().nth(1).is_some());
                }
                let cov = hits as f32 / nl.len() as f32;
                if hits == 0 || !((strong >= 1 && cov >= 0.30) || (hits >= 2 && cov >= 0.50)) {
                    break;
                }
                if blk_toks[bi + 1..]
                    .iter()
                    .find(|t| !t.is_empty())
                    .is_some_and(|nt| {
                        let ns = token_overlap(nt, nl);
                        ns >= 0.35 && ns > cov
                    })
                {
                    break;
                }
                end += 1;
                let nb = native_lines[end].bbox;
                merged = NormalizedRect {
                    x0: merged.x0.min(nb.x0),
                    y0: merged.y0.min(nb.y0),
                    x1: merged.x1.max(nb.x1),
                    y1: merged.y1.max(nb.y1),
                };
                covered.extend(nl.intersection(bt).cloned());
            }
            cursor = end + 1;
            results.push(Some(merged));
        }
        results
    }

    pub fn align_blocks(blocks: &mut [DocumentBlock], native_lines: &[NativeLineRect]) -> usize {
        let texts: Vec<&str> = blocks.iter().map(|b| b.text.as_str()).collect();
        let aligned = Self::align_texts(&texts, native_lines);
        let mut updated = 0;
        let flags: Vec<bool> = blocks
            .iter_mut()
            .zip(aligned)
            .map(|(blk, rect)| match rect {
                Some(r) => {
                    blk.bbox = r;
                    updated += 1;
                    true
                }
                None => is_fixed_image_block(blk),
            })
            .collect();
        if flags.iter().any(|&f| f) && flags.iter().any(|&f| !f) {
            interpolate_unaligned_bboxes(blocks, &flags);
        }
        updated
    }
}

/// Assign non-overlapping vertical slices between neighboring aligned blocks so unaligned
/// formulas/tables never stack on an overlapping `[0.05, 0.05, 0.95, 0.95]` rectangle.
pub fn interpolate_unaligned_bboxes(blocks: &mut [DocumentBlock], aligned: &[bool]) {
    let n = blocks.len();
    if n == 0 || aligned.len() != n {
        return;
    }
    let mut i = 0;
    while i < n {
        if aligned[i] {
            i += 1;
            continue;
        }
        let s = i;
        while i < n && !aligned[i] {
            i += 1;
        }
        let cnt = (i - s) as f32;
        let y_lo = if s > 0 && aligned[s - 1] {
            blocks[s - 1].bbox.y1.clamp(0.0, 0.995)
        } else {
            0.02
        };
        let raw_bot = if i < n && aligned[i] {
            blocks[i].bbox.y0.clamp(0.0, 0.999)
        } else {
            0.98
        };
        let y_hi = raw_bot.max(y_lo + 0.002).min(0.999);
        let span = (y_hi - y_lo).max(0.0001);
        let step = span / cnt;
        for (k, blk) in blocks[s..i].iter_mut().enumerate() {
            let y0 = (y_lo + step * k as f32).clamp(y_lo, y_hi - 1e-5);
            let y1 = if k + 1 == i - s {
                y_hi
            } else {
                (y_lo + step * (k + 1) as f32).clamp(y0 + 1e-5, y_hi)
            };
            if let Ok(r) = NormalizedRect::clamped(0.05, y0, 0.95, y1) {
                blk.bbox = r;
            }
        }
    }
}

fn is_escaped_dollar(bytes: &[u8], pos: usize) -> bool {
    bytes[..pos]
        .iter()
        .rev()
        .take_while(|&&b| b == b'\\')
        .count()
        % 2
        == 1
}

fn find_single_dollar_close(bytes: &[u8], from: usize) -> Option<usize> {
    for j in from..bytes.len() {
        if bytes[j] == b'\n' && bytes.get(j + 1) == Some(&b'\n') {
            return None;
        }
        if bytes[j] == b'$' && !is_escaped_dollar(bytes, j) {
            return (bytes.get(j + 1) != Some(&b'$') && j > from).then_some(j);
        }
    }
    None
}

fn find_math_segment_end(bytes: &[u8], start: usize) -> Option<usize> {
    if bytes.get(start) != Some(&b'$') || is_escaped_dollar(bytes, start) {
        return None;
    }
    if bytes.get(start + 1) == Some(&b'$') {
        (start + 2..bytes.len().saturating_sub(1))
            .find(|&j| bytes[j] == b'$' && bytes[j + 1] == b'$' && !is_escaped_dollar(bytes, j))
            .filter(|&j| j > start + 2)
            .map(|j| j + 2)
    } else {
        find_single_dollar_close(bytes, start + 1).map(|c| c + 1)
    }
}

const COMMON_UNITS: &str = " px pt em rem vh vw ch ex ms ns us hz khz mhz ghz kb mb gb tb pb kib mib gib tib kbps mbps gbps dpi ppi fps rpm db kg mg ug cm mm um nm km ml kv mv ma kw mw gw wh kwh mah ";

fn is_common_unit(chars: &[char], idx: usize, len: usize) -> bool {
    if len == 0 || len > 4 || idx + len > chars.len() {
        return false;
    }
    let mut pat = [b' '; 6];
    for (i, ch) in chars[idx..idx + len].iter().enumerate() {
        if !ch.is_ascii_alphabetic() {
            return false;
        }
        pat[i + 1] = (*ch as u8).to_ascii_lowercase();
    }
    std::str::from_utf8(&pat[..len + 2]).is_ok_and(|p| COMMON_UNITS.contains(p))
}

fn needs_ocr_space(prev: char, ch: char, chars: &[char], idx: usize) -> bool {
    if (is_han(prev) && ch.is_ascii_alphanumeric()) || (prev.is_ascii_alphanumeric() && is_han(ch))
    {
        return true;
    }
    if prev.is_ascii_alphabetic() && ch.is_ascii_digit() {
        let lb = chars[..idx]
            .iter()
            .rev()
            .take_while(|c| c.is_ascii_alphabetic())
            .count();
        let d = chars[idx..]
            .iter()
            .take_while(|c| c.is_ascii_digit())
            .count();
        return lb >= 2
            && d > 0
            && chars.get(idx + d) == Some(&'.')
            && chars.get(idx + d + 1).is_some_and(|c| c.is_ascii_digit());
    }
    if prev.is_ascii_digit() && ch.is_ascii_alphabetic() {
        let run = chars[idx..]
            .iter()
            .take_while(|c| c.is_ascii_alphabetic())
            .count();
        if run >= 2 && !is_common_unit(chars, idx, run) {
            let s = idx
                - chars[..idx]
                    .iter()
                    .rev()
                    .take_while(|c| c.is_ascii_digit() || **c == '.')
                    .count();
            return s == 0 || chars[s - 1].is_whitespace() || is_han(chars[s - 1]);
        }
    }
    false
}

fn repair_ocr_prose_into(text: &str, out: &mut String) {
    if !text.chars().any(is_cjk) {
        out.push_str(text);
        return;
    }
    let norm = text
        .replace("「;」", "「；」")
        .replace("「:」", "「：」")
        .replace("「,」", "「，」");
    let chars: Vec<char> = norm.chars().collect();
    for (idx, &ch) in chars.iter().enumerate() {
        let prev = idx.checked_sub(1).map(|i| chars[i]);
        let next = chars.get(idx + 1).copied();
        let wide = match ch {
            ',' => Some('，'),
            ';' => Some('；'),
            ':' => Some('：'),
            '(' => Some('（'),
            ')' => Some('）'),
            _ => None,
        };
        let closes_wide = || {
            let mut d = 0usize;
            for c in out.chars().rev() {
                match c {
                    ')' | '）' => d += 1,
                    '(' | '（' if d == 0 => return c == '（',
                    '(' | '（' => d -= 1,
                    _ => {}
                }
            }
            false
        };
        let emit = match wide {
            Some(w)
                if prev.is_some_and(is_cjk)
                    || next.is_some_and(is_cjk)
                    || (ch == ')' && closes_wide()) =>
            {
                w
            }
            _ => ch,
        };
        if prev.is_some_and(|p| needs_ocr_space(p, emit, &chars, idx)) {
            out.push(' ');
        }
        out.push(emit);
    }
}

fn map_outside_spans(
    s: &str,
    mut find_end: impl FnMut(&[u8], usize) -> Option<usize>,
    mut on_gap: impl FnMut(&str, &mut String),
    mut on_span: impl FnMut(&str, &mut String),
) -> String {
    let (b, mut out, mut seg, mut i) = (s.as_bytes(), String::with_capacity(s.len()), 0, 0);
    while i < b.len() {
        if let Some(end) = find_end(b, i) {
            if seg < i {
                on_gap(&s[seg..i], &mut out);
            }
            on_span(&s[i..end], &mut out);
            i = end;
            seg = i;
            continue;
        }
        i += 1;
    }
    if seg < s.len() {
        on_gap(&s[seg..], &mut out);
    }
    out
}

pub fn repair_ocr_recognition_text(text: &str) -> String {
    if !text.chars().any(is_cjk) {
        return text.into();
    }
    if !text.contains('$') {
        let mut out = String::with_capacity(text.len());
        repair_ocr_prose_into(text, &mut out);
        return out;
    }
    map_outside_spans(
        text,
        |b, i| {
            (b[i] == b'$')
                .then(|| find_math_segment_end(b, i))
                .flatten()
        },
        repair_ocr_prose_into,
        |s, out| out.push_str(s),
    )
}

fn repair_text_preserving_entities(text: &str) -> String {
    if !text.contains('&') {
        return repair_ocr_recognition_text(text);
    }
    map_outside_spans(
        text,
        |b, i| {
            if b[i] != b'&' {
                return None;
            }
            let mut j = i + 1;
            while j < b.len() && j - i <= 16 && (b[j].is_ascii_alphanumeric() || b[j] == b'#') {
                j += 1;
            }
            (j > i + 1 && b.get(j) == Some(&b';')).then_some(j + 1)
        },
        |gap, out| out.push_str(&repair_ocr_recognition_text(gap)),
        |s, out| out.push_str(s),
    )
}

fn repair_ocr_recognition_html(html: &str) -> String {
    if !html.chars().any(is_cjk) {
        return html.into();
    }
    let code_depth = std::cell::Cell::new(0usize);
    map_outside_spans(
        html,
        |b, i| {
            if b[i] != b'<' {
                return None;
            }
            let (mut j, mut q) = (i + 1, None);
            while j < b.len() {
                if q == Some(b[j]) {
                    q = None;
                } else if q.is_none() && (b[j] == b'"' || b[j] == b'\'') {
                    q = Some(b[j]);
                } else if q.is_none() && b[j] == b'>' {
                    return Some(j + 1);
                }
                j += 1;
            }
            None
        },
        |node, out| {
            if code_depth.get() > 0 {
                out.push_str(node);
            } else {
                out.push_str(&repair_text_preserving_entities(node));
            }
        },
        |tag, out| {
            out.push_str(tag);
            let inner = tag.trim_start_matches('<').trim_end_matches('>').trim();
            if !inner.ends_with('/') {
                let (close, rest) = inner
                    .strip_prefix('/')
                    .map_or((false, inner), |r| (true, r.trim_start()));
                let name: String = rest
                    .chars()
                    .take_while(|c| c.is_ascii_alphanumeric())
                    .map(|c| c.to_ascii_lowercase())
                    .collect();
                if matches!(name.as_str(), "code" | "pre") {
                    let d = code_depth.get();
                    code_depth.set(if close {
                        d.saturating_sub(1)
                    } else {
                        d.saturating_add(1)
                    });
                }
            }
        },
    )
}

fn is_non_prose(bt: BlockType) -> bool {
    matches!(
        bt,
        BlockType::Code | BlockType::CodeBody | BlockType::AlgorithmBody | BlockType::Equation
    )
}

fn repair_inline_spans(spans: &mut [InlineSpan]) {
    for s in spans {
        match s {
            InlineSpan::Text { content, .. } => *content = repair_ocr_recognition_text(content),
            InlineSpan::Hyperlink { content, .. } => repair_inline_spans(content),
            _ => {}
        }
    }
}

pub fn repair_parsed_document_ocr_text(doc: &mut ParsedDocument) {
    for p in &mut doc.pages {
        for blk in p.blocks.iter_mut().filter(|b| !is_non_prose(b.block_type)) {
            blk.text = repair_ocr_recognition_text(&blk.text);
            if let Some(h) = blk.content_html.as_mut() {
                *h = repair_ocr_recognition_html(h);
            }
            repair_inline_spans(&mut blk.spans);
        }
    }
}

struct NativePageIndex {
    chars: Vec<char>,
    compact: Vec<char>,
    map: Vec<usize>,
}

impl NativePageIndex {
    fn build(native: &str) -> Option<Self> {
        if native.chars().filter(|c| c.is_alphanumeric()).count() < 12 {
            return None;
        }
        let chars: Vec<char> = native.chars().collect();
        let (compact, map): (Vec<char>, Vec<usize>) = chars
            .iter()
            .enumerate()
            .filter(|(_, c)| !c.is_whitespace())
            .map(|(i, &c)| (c, i))
            .unzip();
        Some(Self {
            chars,
            compact,
            map,
        })
    }

    fn replace_math(&self, before: &str, after: &str, latex: &str) -> Option<String> {
        let bnw: Vec<char> = before.chars().filter(|c| !c.is_whitespace()).collect();
        let anw: Vec<char> = after.chars().filter(|c| !c.is_whitespace()).collect();
        if bnw.is_empty() || anw.is_empty() {
            return None;
        }
        let (ll, la, ra) = (2..=4).rev().find_map(|w| {
            let (l, r) = (
                &bnw[bnw.len().saturating_sub(w)..],
                &anw[..anw.len().min(w)],
            );
            let la = self.compact.windows(l.len()).position(|win| win == l)?;
            let from = la + l.len();
            let ra = from
                + self
                    .compact
                    .get(from..)?
                    .windows(r.len())
                    .position(|win| win == r)?;
            Some((l.len(), la, ra))
        })?;
        let (gs, ge) = (self.map[la + ll - 1] + 1, self.map[ra]);
        let gap: String = self.chars.get(gs..ge)?.iter().collect();
        let t = gap.trim();
        let ok = !t.is_empty()
            && t.chars().count() <= 16
            && !t.chars().any(|c| c.is_alphanumeric())
            && latex.chars().any(|c| c.is_alphanumeric());
        ok.then(|| t.chars().filter(|c| !c.is_whitespace()).collect())
    }
}

fn repair_math_with_index(text: &str, index: &NativePageIndex) -> String {
    if !text.contains('$') {
        return text.into();
    }
    let (b, mut out, mut i) = (text.as_bytes(), String::with_capacity(text.len()), 0);
    while i < b.len() {
        if b[i] == b'$' && !is_escaped_dollar(b, i) && b.get(i + 1) != Some(&b'$') {
            if let Some(end) = find_single_dollar_close(b, i + 1) {
                if let Some(rep) =
                    index.replace_math(&text[..i], &text[end + 1..], &text[i + 1..end])
                {
                    out.push_str(&rep);
                    i = end + 1;
                    continue;
                }
            }
        }
        let ch = text[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

pub fn repair_inline_math_from_native(text: &str, native: &str) -> String {
    NativePageIndex::build(native)
        .map_or_else(|| text.into(), |idx| repair_math_with_index(text, &idx))
}

fn flatten_spans(spans: &[InlineSpan], out: &mut String) {
    for s in spans {
        match s {
            InlineSpan::Text { content, .. }
            | InlineSpan::CodeInline { content }
            | InlineSpan::EquationInline { content } => out.push_str(content),
            InlineSpan::Hyperlink { content, .. } => flatten_spans(content, out),
        }
    }
}

fn repair_spans_from_native(
    spans: &mut [InlineSpan],
    index: &NativePageIndex,
    prefix: &str,
    suffix: &str,
) {
    for idx in 0..spans.len() {
        let (mut before, mut after) = (String::from(prefix), String::new());
        flatten_spans(&spans[..idx], &mut before);
        flatten_spans(&spans[idx + 1..], &mut after);
        after.push_str(suffix);
        match &mut spans[idx] {
            InlineSpan::EquationInline { content } => {
                if let Some(r) = index.replace_math(&before, &after, content) {
                    spans[idx] = InlineSpan::Text {
                        content: r,
                        styles: Vec::new(),
                    };
                }
            }
            InlineSpan::Hyperlink { content, .. } => {
                repair_spans_from_native(content, index, &before, &after)
            }
            _ => {}
        }
    }
}

pub fn repair_parsed_document_from_native(
    doc: &mut ParsedDocument,
    native_by_page: &HashMap<u32, String>,
) {
    for p in &mut doc.pages {
        let Some(index) = native_by_page
            .get(&p.page_idx)
            .and_then(|s| NativePageIndex::build(s))
        else {
            continue;
        };
        for blk in p.blocks.iter_mut().filter(|b| !is_non_prose(b.block_type)) {
            blk.text = repair_math_with_index(&blk.text, &index);
            if !blk.spans.is_empty() {
                repair_spans_from_native(&mut blk.spans, &index, "", "");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::types::{ParseMode, ParseTier, ParsedPage};

    #[test]
    fn bbox_aligner_maps_english_cjk_and_skips_empty_separators() {
        let lines = vec![
            NativeLineRect {
                text: "1. Introduction to Local Reflow".into(),
                bbox: NormalizedRect::new(0.1, 0.1, 0.6, 0.14).unwrap(),
            },
            NativeLineRect {
                text: "Modern deep reading workflows require".into(),
                bbox: NormalizedRect::new(0.1, 0.2, 0.8, 0.24).unwrap(),
            },
            NativeLineRect {
                text: "accurate layout reconstruction across PDFs.".into(),
                bbox: NormalizedRect::new(0.1, 0.25, 0.78, 0.29).unwrap(),
            },
        ];
        let aligned = BboxAligner::align_texts(
            &[
                "Introduction to Local Reflow",
                "Modern deep reading workflows require accurate layout reconstruction across PDFs.",
            ],
            &lines,
        );
        assert_eq!(aligned[0], Some(lines[0].bbox));
        assert_eq!(
            aligned[1],
            Some(NormalizedRect::new(0.1, 0.2, 0.8, 0.29).unwrap())
        );

        let cjk = vec![
            NativeLineRect {
                text: "深度学习模型需要".into(),
                bbox: NormalizedRect::new(0.1, 0.1, 0.5, 0.14).unwrap(),
            },
            NativeLineRect {
                text: "高效的局部重排。".into(),
                bbox: NormalizedRect::new(0.1, 0.15, 0.48, 0.19).unwrap(),
            },
            NativeLineRect {
                text: "你好，世界！".into(),
                bbox: NormalizedRect::new(0.1, 0.3, 0.35, 0.34).unwrap(),
            },
        ];
        assert_eq!(
            BboxAligner::align_texts(&["深度学习模型需要高效的局部重排"], &cjk)[0],
            Some(NormalizedRect::new(0.1, 0.1, 0.5, 0.19).unwrap())
        );
        assert_eq!(
            BboxAligner::align_texts(&["深刁学习模型需要"], &cjk)[0],
            Some(cjk[0].bbox)
        );
        assert_eq!(
            BboxAligner::align_texts(&["你好世界"], &cjk)[0],
            Some(cjk[2].bbox)
        );
        assert_eq!(
            BboxAligner::align_texts(&["天体物理学观测报告"], &cjk)[0],
            None
        );

        let de_lines = vec![
            NativeLineRect {
                text: "量子计算正在改变密码学".into(),
                bbox: NormalizedRect::new(0.1, 0.40, 0.9, 0.44).unwrap(),
            },
            NativeLineRect {
                text: "农业灌溉依赖稳定的季节性降水".into(),
                bbox: NormalizedRect::new(0.1, 0.50, 0.9, 0.54).unwrap(),
            },
        ];
        let de_res = BboxAligner::align_texts(
            &[
                "量子计算正在改变密码学的未来",
                "农业灌溉依赖稳定的季节性降水",
            ],
            &de_lines,
        );
        assert_eq!(de_res[0], Some(de_lines[0].bbox));
        assert_eq!(de_res[1], Some(de_lines[1].bbox));

        let sep_lines = vec![
            NativeLineRect {
                text: "第一章 绪论".into(),
                bbox: NormalizedRect::new(0.1, 0.1, 0.5, 0.15).unwrap(),
            },
            NativeLineRect {
                text: "实验结果表明 精度显著提升 并保持稳定".into(),
                bbox: NormalizedRect::new(0.1, 0.2, 0.9, 0.26).unwrap(),
            },
        ];
        let sep = BboxAligner::align_texts(
            &[
                "第一章 绪论 精度",
                "   ",
                "实验结果表明 精度显著提升 并保持稳定",
            ],
            &sep_lines,
        );
        assert!(
            sep[0].unwrap().y1 <= 0.16
                && sep[1].is_none()
                && (sep[2].unwrap().y0 - 0.2).abs() < 1e-5
        );
    }

    #[test]
    fn interpolate_unaligned_bboxes_produces_non_overlapping_vertical_slices() {
        let full = NormalizedRect::new(0.05, 0.05, 0.95, 0.95).unwrap();
        let make = |i: u32, y0: f32, y1: f32| DocumentBlock {
            id: format!("b{i}"),
            page_idx: 0,
            index: i,
            block_type: BlockType::Text,
            bbox: NormalizedRect::new(0.1, y0, 0.9, y1).unwrap(),
            content_html: None,
            text: format!("blk {i}"),
            latex: None,
            image_path: None,
            level: None,
            rotation_deg: 0.0,
            spans: Vec::new(),
        };
        let mut blocks = vec![
            make(0, 0.10, 0.20),
            DocumentBlock {
                bbox: full,
                block_type: BlockType::Equation,
                ..make(1, 0.05, 0.95)
            },
            DocumentBlock {
                bbox: full,
                block_type: BlockType::Table,
                ..make(2, 0.05, 0.95)
            },
            make(3, 0.60, 0.70),
        ];
        interpolate_unaligned_bboxes(&mut blocks, &[true, false, false, true]);
        assert!((blocks[1].bbox.y0 - 0.20).abs() < 1e-4 && (blocks[1].bbox.y1 - 0.40).abs() < 1e-4);
        assert!((blocks[2].bbox.y0 - 0.40).abs() < 1e-4 && (blocks[2].bbox.y1 - 0.60).abs() < 1e-4);
    }

    #[test]
    fn native_pdf_and_ocr_text_repair_preserve_math_html_and_units() {
        let native = "文档解析器需要同时处理中文标点（如逗号「，」、句号「。 」、分号「；」）以及英文专业术语。版面模型 PP-DocLayoutV4 会输出归一化坐标 bbox ∈ [0, 1]。";
        let parsed = "文档解析器需要同时处理中文标点（如逗号「，」、句号 $\\Gamma _ { \\circ \\perp \\circ }$ 分号「；」）以及英文专业术语。版面模型 PP-DocLayoutV4 会输出归一化坐标 $\\mathtt { b b o x } \\in [ 0 , 1 ]$ 。";
        let rep = repair_inline_math_from_native(parsed, native);
        assert!(
            rep.contains("「。」")
                && rep.contains("$\\mathtt { b b o x }")
                && !rep.contains("Gamma")
        );
        assert_eq!(
            repair_inline_math_from_native("面积 $x^2$ 保持不变", ""),
            "面积 $x^2$ 保持不变"
        );

        let raw = "本测试图片基于 MinerU 4.5.3 与 ONNX Runtime1.32.0 评估中文识别质量。常见全角标点包括逗号「，」、句号「。」和分号「;」，并混合出现英文版本号（如Q8_0、v2.0）与括号注记。 在16GB内存设备上";
        let fixed = repair_ocr_recognition_text(raw);
        assert!(
            fixed.contains("「；」")
                && fixed.contains("ONNX Runtime 1.32.0")
                && fixed.contains("如 Q8_0、v2.0")
                && fixed.contains("在 16GB 内存")
        );
        assert_eq!(
            repair_ocr_recognition_text("字号12px、行高14pt、延迟50ms、显存256MiB"),
            "字号 12px、行高 14pt、延迟 50ms、显存 256MiB"
        );
        assert_eq!(
            repair_ocr_recognition_text("条件概率 p(y | x) 与 O(n log n)"),
            "条件概率 p(y | x) 与 O(n log n)"
        );

        let mut doc = ParsedDocument {
            schema_version: "docvortex.middle 2.0".into(), doc_id: "d-html".into(), tier: ParseTier::Standard, parse_mode: ParseMode::Ocr, engine_id: "mineru_local".into(),
            pages: vec![ParsedPage {
                page_idx: 0, width_pt: None, height_pt: None,
                blocks: vec![DocumentBlock {
                    id: "b0".into(), page_idx: 0, index: 0, block_type: BlockType::Table,
                    bbox: NormalizedRect::new(0.1, 0.1, 0.9, 0.3).unwrap(),
                    content_html: Some("<table data-note=\"中文,属性\"><tr><td>中文&amp;中文,字号12px</td></tr></table>".into()),
                    text: "中文,字号12px".into(), latex: None, image_path: None, level: None, rotation_deg: 0.0,
                    spans: vec![
                        InlineSpan::Text { content: "中文,字号12px".into(), styles: Vec::new() },
                        InlineSpan::EquationInline { content: "p(x,y)".into() },
                    ],
                }],
            }],
        };
        repair_parsed_document_ocr_text(&mut doc);
        let blk = &doc.pages[0].blocks[0];
        assert_eq!(blk.text, "中文，字号 12px");
        assert_eq!(
            blk.content_html.as_deref(),
            Some(
                "<table data-note=\"中文,属性\"><tr><td>中文&amp;中文，字号 12px</td></tr></table>"
            )
        );
        assert_eq!(
            blk.spans[0],
            InlineSpan::Text {
                content: "中文，字号 12px".into(),
                styles: Vec::new()
            }
        );
        assert_eq!(
            blk.spans[1],
            InlineSpan::EquationInline {
                content: "p(x,y)".into()
            }
        );

        // Restored native-math semicolon & scanned punctuation regressions
        let ocr_mode = "句号 $\\Gamma _ { \\circ \\perp \\circ }$ 分号「;」）以及英文专业术语。";
        let ocr_fixed = repair_inline_math_from_native(ocr_mode, native);
        assert!(ocr_fixed.contains("「。」") && !ocr_fixed.contains("Gamma"));

        let scanned = "预期读取编号:SCAN-2026-03;精度评估采用归一化字符错误率(CER)与关键词召回率。";
        let scanned_fixed = repair_ocr_recognition_text(scanned);
        assert!(
            scanned_fixed.contains("编号：SCAN-2026-03；精度") && scanned_fixed.contains("（CER）")
        );
        assert!(repair_ocr_recognition_text("错误率(CER).").contains("（CER）"));
        let intentional = "若 OCR 将「。」误识别为「.」，或丢失「；」后的英文缩写 API";
        assert_eq!(repair_ocr_recognition_text(intentional), intentional);
    }

    #[test]
    fn bbox_aligner_does_not_short_circuit_on_single_char_native_line() {
        let lines = vec![
            NativeLineRect {
                text: "的".into(),
                bbox: NormalizedRect::new(0.05, 0.05, 0.08, 0.08).unwrap(),
            },
            NativeLineRect {
                text: "深度学习模型的训练".into(),
                bbox: NormalizedRect::new(0.1, 0.2, 0.7, 0.25).unwrap(),
            },
        ];
        let aligned = BboxAligner::align_texts(&["深度学习模型的训练"], &lines);
        assert_eq!(aligned[0], Some(lines[1].bbox));
    }

    #[test]
    fn align_blocks_preserves_exact_image_bbox_and_interpolation_never_overlaps_upward() {
        let full = NormalizedRect::new(0.05, 0.05, 0.95, 0.95).unwrap();
        let exact_img = NormalizedRect::new(0.15, 0.30, 0.85, 0.60).unwrap();
        let mk = |i: u32, bt: BlockType, bbox: NormalizedRect, text: &str| DocumentBlock {
            id: format!("b{i}"),
            page_idx: 0,
            index: i,
            block_type: bt,
            bbox,
            content_html: None,
            text: text.into(),
            latex: None,
            image_path: None,
            level: None,
            rotation_deg: 0.0,
            spans: Vec::new(),
        };
        let native = vec![
            NativeLineRect {
                text: "Opening heading paragraph".into(),
                bbox: NormalizedRect::new(0.1, 0.1, 0.8, 0.18).unwrap(),
            },
            NativeLineRect {
                text: "Closing footer text".into(),
                bbox: NormalizedRect::new(0.1, 0.70, 0.8, 0.76).unwrap(),
            },
        ];
        let mut blocks = vec![
            mk(0, BlockType::Text, full, "Opening heading paragraph"),
            mk(1, BlockType::Equation, full, "E = mc^2"),
            mk(2, BlockType::Image, exact_img, ""),
            mk(3, BlockType::Text, full, "Closing footer text"),
        ];
        BboxAligner::align_blocks(&mut blocks, &native);
        // Exact Image bbox MUST remain untouched!
        assert_eq!(blocks[2].bbox, exact_img);
        // Unaligned Equation between Opening (y1=0.18) and Image (y0=0.30) fits strictly in [0.18, 0.30].
        assert!(blocks[1].bbox.y0 >= 0.18 - 1e-4 && blocks[1].bbox.y1 <= 0.30 + 1e-4);

        // High-density tail: 100 unaligned blocks after y1=0.95 must stay >= 0.95 and monotonically ordered.
        let mut dense = vec![mk(
            0,
            BlockType::Text,
            NormalizedRect::new(0.1, 0.90, 0.9, 0.95).unwrap(),
            "anchor",
        )];
        let mut flags = vec![true];
        for i in 1..=100 {
            dense.push(mk(i, BlockType::Text, full, "unaligned"));
            flags.push(false);
        }
        interpolate_unaligned_bboxes(&mut dense, &flags);
        for k in 1..dense.len() {
            assert!(
                dense[k].bbox.y0 >= 0.95 - 1e-5,
                "block {k} jumped above anchor y1=0.95: {:?}",
                dense[k].bbox
            );
            assert!(dense[k].bbox.y1 > dense[k].bbox.y0);
            if k > 1 {
                assert!(
                    dense[k].bbox.y0 >= dense[k - 1].bbox.y1 - 1e-5,
                    "overlap between {k}-1 and {k}: {:?} vs {:?}",
                    dense[k - 1].bbox,
                    dense[k].bbox
                );
            }
        }
    }

    #[test]
    fn margin_crop_and_inverse_affine_transform_preserve_exact_full_page_coords() {
        // 400x400 white page with ink only in [100..300, 80..240]
        let (w, h) = (400usize, 400usize);
        let mut pixels = vec![255u8; w * h];
        for y in 80..240 {
            for x in 100..300 {
                pixels[y * w + x] = 20;
            }
        }
        let gray = GrayImage {
            width: w as u32,
            height: h as u32,
            pixels,
        };
        let tf = detect_whitespace_margin_crop(&gray, 16, 0.15).expect("should detect crop");
        assert!(tf.saved_area_ratio > 0.50);
        assert_eq!(
            (tf.crop_x, tf.crop_y, tf.crop_w, tf.crop_h),
            (84, 64, 232, 192)
        );
        // Full cropped rect [0, 0, 1, 1] maps back to exact crop bounds in full page space.
        let mapped = tf.map_rect_to_full_page(NormalizedRect::new(0.0, 0.0, 1.0, 1.0).unwrap());
        assert!((mapped.x0 - 84.0 / 400.0).abs() < 1e-4);
        assert!((mapped.y0 - 64.0 / 400.0).abs() < 1e-4);
        assert!((mapped.x1 - 316.0 / 400.0).abs() < 1e-4);
        assert!((mapped.y1 - 256.0 / 400.0).abs() < 1e-4);
        // Inner half rect maps proportionally inside [x0..x1, y0..y1] with 0 violations.
        let inner = tf.map_rect_to_full_page(NormalizedRect::new(0.1, 0.2, 0.9, 0.8).unwrap());
        assert!(inner.x0 > mapped.x0 && inner.x1 < mapped.x1);
        assert!(inner.y0 > mapped.y0 && inner.y1 < mapped.y1);
    }

    #[test]
    fn xy_cut_visual_localizer_detects_columns_tables_and_rotated_vertical_bands() {
        // Synthetic 600x800 page: top title band + two columns below.
        let (w, h) = (600usize, 800usize);
        let mut pixels = vec![255u8; w * h];
        let mut fill = |x0: usize, y0: usize, x1: usize, y1: usize| {
            for y in y0..y1 {
                for x in x0..x1 {
                    pixels[y * w + x] = 30;
                }
            }
        };
        fill(120, 40, 480, 90); // Title
        fill(40, 150, 260, 400); // Left column
        fill(340, 150, 560, 400); // Right column
        let gray = GrayImage {
            width: w as u32,
            height: h as u32,
            pixels,
        };
        let regs = detect_visual_layout_regions(&gray);
        assert_eq!(regs.len(), 3, "expected title + 2 cols: {regs:?}");
        assert!(regs[0].bbox.y1 < 0.15);
        assert!(regs[1].bbox.x1 < 0.50);
        assert!(regs[2].bbox.x0 > 0.50);

        let full = NormalizedRect::new(0.05, 0.05, 0.95, 0.95).unwrap();
        let mk = |i: u32, text: &str| DocumentBlock {
            id: format!("b{i}"),
            page_idx: 0,
            index: i,
            block_type: BlockType::Text,
            bbox: full,
            content_html: None,
            text: text.into(),
            latex: None,
            image_path: None,
            level: None,
            rotation_deg: 0.0,
            spans: Vec::new(),
        };
        let mut blocks = vec![
            mk(0, "Title"),
            mk(1, "Left col text"),
            mk(2, "Right col text"),
        ];
        let n = localize_markdown_blocks_from_image(&mut blocks, &gray);
        assert_eq!(n, 3);
        for blk in &blocks {
            assert!(
                !is_placeholder_rect(blk.bbox),
                "must not remain placeholder"
            );
        }
        assert!(blocks[1].bbox.x1 < 0.50 && blocks[2].bbox.x0 > 0.50);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn real_ocr_case_images_localize_without_placeholder_bboxes() {
        let dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/ocr_cases/inputs");
        let full = NormalizedRect::new(0.05, 0.05, 0.95, 0.95).unwrap();
        for name in [
            "05_img_clean_printed.png",
            "06_img_math_block.png",
            "07_img_table_grid.png",
            "08_img_bilingual_para.png",
            "09_img_rotated_90.png",
            "10_img_low_contrast_small.jpg",
        ] {
            let bytes = std::fs::read(dir.join(name)).unwrap();
            let gray = decode_image_grayscale(&bytes).expect("macOS ImageIO decode");
            let regs = detect_visual_layout_regions(&gray);
            assert!(
                regs.len() >= 2,
                "{name} expected >= 2 visual regions, got {}: {regs:?}",
                regs.len()
            );
            let mut blocks: Vec<DocumentBlock> = (0..4)
                .map(|i| DocumentBlock {
                    id: format!("b{i}"),
                    page_idx: 0,
                    index: i,
                    block_type: if i == 1 && name.contains("table") {
                        BlockType::Table
                    } else {
                        BlockType::Text
                    },
                    bbox: full,
                    content_html: None,
                    text: format!("Sample text block {i} with content"),
                    latex: None,
                    image_path: None,
                    level: None,
                    rotation_deg: 0.0,
                    spans: Vec::new(),
                })
                .collect();
            let localized = localize_markdown_blocks_from_image_bytes(&mut blocks, &bytes);
            assert_eq!(localized, 4);
            for blk in &blocks {
                assert!(
                    !is_placeholder_rect(blk.bbox),
                    "{name} still has placeholder bbox: {:?}",
                    blk.bbox
                );
            }
            // Auto-crop also works cleanly on real images with wide margins.
            let cropped = auto_crop_image_margins(&bytes, 16, 0.15);
            assert!(cropped.is_some(), "{name} should qualify for margin crop");
            let (jpg, tf) = cropped.unwrap();
            assert!(jpg.starts_with(&[0xFF, 0xD8]) && tf.saved_area_ratio >= 0.15);
            let is_tbl = has_visual_table_grid(&bytes);
            if name == "07_img_table_grid.png" {
                assert!(is_tbl, "expected table grid detection on {name}");
            } else if name != "06_img_math_block.png" {
                // 06_img_math_block.png intentionally draws 4 full-width bordered equation boxes (8 horizontal rules).
                assert!(!is_tbl, "unexpected table grid false positive on {name}");
            }
        }
    }

    #[test]
    fn split_rect_proportionally_never_panics_on_ultra_thin_rects() {
        let thin_w = NormalizedRect::new(0.5, 0.1, 0.50005, 0.8).unwrap();
        let out_w = split_rect_proportionally(thin_w, &[10.0, 20.0, 30.0]);
        assert_eq!(out_w.len(), 3);
        assert!(out_w.iter().all(|&r| r == thin_w));

        let thin_h = NormalizedRect::new(0.1, 0.5, 0.8, 0.50005).unwrap();
        let out_h = split_rect_proportionally(thin_h, &[1.0, 2.0]);
        assert_eq!(out_h.len(), 2);
        assert!(out_h.iter().all(|&r| r == thin_h));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn imageio_edge_cases_empty_corrupt_1x1_transparent_png_and_exif_orientation() {
        use crate::engine::pdf_native::encode_png_rgba;

        // 1. Empty & corrupt bytes fail cleanly without panics or leaks.
        assert!(decode_image_grayscale(&[]).is_none());
        assert!(auto_crop_image_margins(&[], 16, 0.15).is_none());
        let corrupt = b"not a valid image payload \xFF\xD8\x00\x01garbage";
        assert!(decode_image_grayscale(corrupt).is_none());
        assert!(auto_crop_image_margins(corrupt, 16, 0.15).is_none());

        // 2. 1x1 PNG decodes cleanly and skips auto-crop (< 128px minimum).
        let px1 = encode_png_rgba(&[255, 255, 255, 255], 1, 1).unwrap();
        let g1 = decode_image_grayscale(&px1).expect("1x1 PNG should decode");
        assert_eq!((g1.width, g1.height, g1.pixels.len()), (1, 1, 1));
        assert!(auto_crop_image_margins(&px1, 16, 0.15).is_none());

        // 3. RGBA PNG with fully transparent margins (0,0,0,0) and dark ink center:
        //    after crop_to_jpeg, the 16px padded transparent margins MUST composite to white
        //    (>= 245 luminance), NOT black!
        let (w, h) = (320usize, 320usize);
        let mut rgba = vec![0u8; w * h * 4]; // fully transparent black (0, 0, 0, 0)
        for y in 110..210 {
            for x in 110..210 {
                let off = (y * w + x) * 4;
                rgba[off] = 20;
                rgba[off + 1] = 20;
                rgba[off + 2] = 20;
                rgba[off + 3] = 255;
            }
        }
        let transparent_png = encode_png_rgba(&rgba, w as u32, h as u32).unwrap();
        let (jpg, tf) = auto_crop_image_margins(&transparent_png, 16, 0.15)
            .expect("transparent PNG with ink center should auto-crop");
        assert!(jpg.starts_with(&[0xFF, 0xD8]) && tf.saved_area_ratio > 0.50);
        let cropped_gray = decode_image_grayscale(&jpg).expect("cropped JPEG should decode");
        assert_eq!(
            (cropped_gray.width, cropped_gray.height),
            (tf.crop_w, tf.crop_h)
        );
        // Corner pixel (2, 2) lies inside the 16px transparent margin -> must be white (>= 245).
        let corner = cropped_gray.pixels[2 * cropped_gray.width as usize + 2];
        assert!(
            corner >= 245,
            "transparent PNG margin turned dark in cropped JPEG (corner luma={corner})"
        );
        // Center pixel lies inside the dark ink square -> must stay dark (<= 40).
        let center = cropped_gray.pixels[(cropped_gray.height as usize / 2)
            * cropped_gray.width as usize
            + (cropped_gray.width as usize / 2)];
        assert!(
            center <= 40,
            "center ink lost in cropped JPEG (center luma={center})"
        );

        // 4. EXIF Orientation != 1 (e.g. Orientation=6, 90° CW): auto-crop must skip (`None`)
        //    while decode_grayscale honors the orientation transform (swapping 320x200 -> 200x320).
        let (ew, eh) = (320usize, 200usize);
        let mut erect_rgba = vec![255u8; ew * eh * 4];
        for y in 60..140 {
            for x in 100..220 {
                let off = (y * ew + x) * 4;
                erect_rgba[off] = 15;
                erect_rgba[off + 1] = 15;
                erect_rgba[off + 2] = 15;
            }
        }
        let erect_png = encode_png_rgba(&erect_rgba, ew as u32, eh as u32).unwrap();
        let erect_jpg = macos_imageio::crop_to_jpeg(&erect_png, 0, 0, ew as u32, eh as u32, 0.9)
            .expect("base JPEG");
        // Inject minimal APP1 Exif segment with Orientation = 6 right after SOI (FF D8).
        let exif_app1: &[u8] = &[
            0xFF, 0xE1, 0x00, 0x22, // APP1, length 34 (2 + 6 + 8 + 2 + 12 + 4)
            b'E', b'x', b'i', b'f', 0x00, 0x00, // Exif header
            b'M', b'M', 0x00, 0x2A, 0x00, 0x00, 0x00,
            0x08, // Big-endian TIFF header, IFD0 @ 8
            0x00, 0x01, // 1 IFD entry
            0x01, 0x12, // Tag 0x0112 = Orientation
            0x00, 0x03, // Type SHORT (3)
            0x00, 0x00, 0x00, 0x01, // Count = 1
            0x00, 0x06, 0x00, 0x00, // Value = 6 (90° CW)
            0x00, 0x00, 0x00, 0x00, // Next IFD = 0
        ];
        let mut exif_jpg = Vec::with_capacity(erect_jpg.len() + exif_app1.len());
        exif_jpg.extend_from_slice(&erect_jpg[..2]);
        exif_jpg.extend_from_slice(exif_app1);
        exif_jpg.extend_from_slice(&erect_jpg[2..]);
        assert_eq!(macos_imageio::image_exif_orientation(&exif_jpg), Some(6));
        assert!(
            auto_crop_image_margins(&exif_jpg, 16, 0.15).is_none(),
            "EXIF-rotated JPEG must skip auto-crop"
        );
        let oriented_gray =
            decode_image_grayscale(&exif_jpg).expect("EXIF-rotated JPEG should decode");
        assert_eq!(
            (oriented_gray.width, oriented_gray.height),
            (eh as u32, ew as u32),
            "decode_grayscale must honor EXIF orientation 6 dimension swap"
        );
    }
}

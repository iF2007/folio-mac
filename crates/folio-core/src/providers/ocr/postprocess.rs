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
    use std::ffi::{c_char, c_void};

    type CFTypeRef = *const c_void;
    type CFAllocatorRef = *const c_void;
    type CFDataRef = *const c_void;
    type CFMutableDataRef = *mut c_void;
    type CFStringRef = *const c_void;
    type CFDictionaryRef = *const c_void;
    type CFNumberRef = *const c_void;
    type CGImageSourceRef = *const c_void;
    type CGImageDestinationRef = *mut c_void;
    type CGImageRef = *const c_void;
    type CGColorSpaceRef = *const c_void;
    type CGContextRef = *mut c_void;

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

    const K_CF_STRING_ENCODING_UTF8: u32 = 0x0800_0100;
    const K_CF_NUMBER_SINT32_TYPE: isize = 3;
    const K_CF_NUMBER_FLOAT64_TYPE: isize = 13;
    const K_CG_IMAGE_ALPHA_NONE: u32 = 0;
    const K_CG_IMAGE_ALPHA_NONE_SKIP_LAST: u32 = 5;

    #[link(name = "CoreFoundation", kind = "framework")]
    extern "C" {
        fn CFRelease(cf: CFTypeRef);
        fn CFDataCreate(alloc: CFAllocatorRef, bytes: *const u8, length: isize) -> CFDataRef;
        fn CFDataCreateMutable(alloc: CFAllocatorRef, capacity: isize) -> CFMutableDataRef;
        fn CFDataGetLength(data: CFDataRef) -> isize;
        fn CFDataGetBytePtr(data: CFDataRef) -> *const u8;
        fn CFStringCreateWithCString(
            alloc: CFAllocatorRef,
            c_str: *const c_char,
            encoding: u32,
        ) -> CFStringRef;
        fn CFNumberCreate(
            alloc: CFAllocatorRef,
            the_type: isize,
            value_ptr: *const c_void,
        ) -> CFNumberRef;
        fn CFNumberGetValue(number: CFNumberRef, the_type: isize, value_ptr: *mut c_void) -> bool;
        fn CFDictionaryCreate(
            alloc: CFAllocatorRef,
            keys: *const CFTypeRef,
            values: *const CFTypeRef,
            num_values: isize,
            key_callbacks: *const c_void,
            value_callbacks: *const c_void,
        ) -> CFDictionaryRef;
        fn CFDictionaryGetValue(the_dict: CFDictionaryRef, key: CFTypeRef) -> CFTypeRef;
        static kCFTypeDictionaryKeyCallBacks: c_void;
        static kCFTypeDictionaryValueCallBacks: c_void;
    }

    #[link(name = "CoreGraphics", kind = "framework")]
    extern "C" {
        fn CGImageGetWidth(image: CGImageRef) -> usize;
        fn CGImageGetHeight(image: CGImageRef) -> usize;
        fn CGImageCreateWithImageInRect(image: CGImageRef, rect: CGRect) -> CGImageRef;
        fn CGImageRelease(image: CGImageRef);
        fn CGColorSpaceCreateDeviceGray() -> CGColorSpaceRef;
        fn CGColorSpaceCreateWithName(name: CFStringRef) -> CGColorSpaceRef;
        fn CGColorSpaceCreateDeviceRGB() -> CGColorSpaceRef;
        fn CGColorSpaceRelease(space: CGColorSpaceRef);
        fn CGBitmapContextCreate(
            data: *mut c_void,
            width: usize,
            height: usize,
            bits_per_component: usize,
            bytes_per_row: usize,
            space: CGColorSpaceRef,
            bitmap_info: u32,
        ) -> CGContextRef;
        fn CGBitmapContextCreateImage(c: CGContextRef) -> CGImageRef;
        fn CGContextSetGrayFillColor(c: CGContextRef, gray: f64, alpha: f64);
        fn CGContextSetRGBFillColor(c: CGContextRef, r: f64, g: f64, b: f64, alpha: f64);
        fn CGContextFillRect(c: CGContextRef, rect: CGRect);
        fn CGContextDrawImage(c: CGContextRef, rect: CGRect, image: CGImageRef);
        fn CGContextTranslateCTM(c: CGContextRef, tx: f64, ty: f64);
        fn CGContextScaleCTM(c: CGContextRef, sx: f64, sy: f64);
        fn CGContextRotateCTM(c: CGContextRef, angle: f64);
        fn CGContextRelease(c: CGContextRef);
        static kCGColorSpaceSRGB: CFStringRef;
    }

    #[link(name = "ImageIO", kind = "framework")]
    extern "C" {
        fn CGImageSourceCreateWithData(
            data: CFDataRef,
            options: CFDictionaryRef,
        ) -> CGImageSourceRef;
        fn CGImageSourceCreateImageAtIndex(
            isrc: CGImageSourceRef,
            index: usize,
            options: CFDictionaryRef,
        ) -> CGImageRef;
        fn CGImageSourceCopyPropertiesAtIndex(
            isrc: CGImageSourceRef,
            index: usize,
            options: CFDictionaryRef,
        ) -> CFDictionaryRef;
        fn CGImageDestinationCreateWithData(
            data: CFMutableDataRef,
            uti: CFStringRef,
            count: usize,
            options: CFDictionaryRef,
        ) -> CGImageDestinationRef;
        fn CGImageDestinationAddImage(
            idst: CGImageDestinationRef,
            image: CGImageRef,
            properties: CFDictionaryRef,
        );
        fn CGImageDestinationFinalize(idst: CGImageDestinationRef) -> bool;
        static kCGImageDestinationLossyCompressionQuality: CFStringRef;
        static kCGImagePropertyOrientation: CFStringRef;
    }

    struct CfGuard(CFTypeRef);
    impl Drop for CfGuard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe { CFRelease(self.0) };
            }
        }
    }

    struct CgImageGuard(CGImageRef);
    impl Drop for CgImageGuard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe { CGImageRelease(self.0) };
            }
        }
    }

    struct CgContextGuard(CGContextRef);
    impl Drop for CgContextGuard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe { CGContextRelease(self.0) };
            }
        }
    }

    struct CgColorSpaceGuard(CGColorSpaceRef);
    impl Drop for CgColorSpaceGuard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe { CGColorSpaceRelease(self.0) };
            }
        }
    }

    /// Decode a `CGImageRef` alongside its EXIF orientation (`1` = normal upright when absent).
    fn decode_cg_image_with_orientation(bytes: &[u8]) -> Option<(CgImageGuard, u32)> {
        if bytes.is_empty() || bytes.len() > 64 * 1024 * 1024 {
            return None;
        }
        unsafe {
            let cf_data = CFDataCreate(std::ptr::null(), bytes.as_ptr(), bytes.len() as isize);
            if cf_data.is_null() {
                return None;
            }
            let _data_g = CfGuard(cf_data);
            let src = CGImageSourceCreateWithData(cf_data, std::ptr::null());
            if src.is_null() {
                return None;
            }
            let _src_g = CfGuard(src);
            let mut orientation = 1u32;
            let props = CGImageSourceCopyPropertiesAtIndex(src, 0, std::ptr::null());
            if !props.is_null() {
                let _props_g = CfGuard(props);
                let val = CFDictionaryGetValue(props, kCGImagePropertyOrientation as CFTypeRef);
                if !val.is_null() {
                    let mut raw_orient = 1i32;
                    if CFNumberGetValue(
                        val,
                        K_CF_NUMBER_SINT32_TYPE,
                        (&mut raw_orient as *mut i32).cast(),
                    ) && (1..=8).contains(&raw_orient)
                    {
                        orientation = raw_orient as u32;
                    }
                }
            }
            let img = CGImageSourceCreateImageAtIndex(src, 0, std::ptr::null());
            if img.is_null() {
                return None;
            }
            Some((CgImageGuard(img), orientation))
        }
    }

    /// Return the image's EXIF orientation (`1..=8`, defaulting to `1` when absent).
    pub fn image_exif_orientation(bytes: &[u8]) -> Option<u32> {
        if bytes.is_empty() || bytes.len() > 64 * 1024 * 1024 {
            return None;
        }
        unsafe {
            let cf_data = CFDataCreate(std::ptr::null(), bytes.as_ptr(), bytes.len() as isize);
            if cf_data.is_null() {
                return None;
            }
            let _data_g = CfGuard(cf_data);
            let src = CGImageSourceCreateWithData(cf_data, std::ptr::null());
            if src.is_null() {
                return None;
            }
            let _src_g = CfGuard(src);
            let props = CGImageSourceCopyPropertiesAtIndex(src, 0, std::ptr::null());
            if props.is_null() {
                return Some(1);
            }
            let _props_g = CfGuard(props);
            let val = CFDictionaryGetValue(props, kCGImagePropertyOrientation as CFTypeRef);
            if val.is_null() {
                return Some(1);
            }
            let mut raw_orient = 1i32;
            if CFNumberGetValue(
                val,
                K_CF_NUMBER_SINT32_TYPE,
                (&mut raw_orient as *mut i32).cast(),
            ) && (1..=8).contains(&raw_orient)
            {
                Some(raw_orient as u32)
            } else {
                Some(1)
            }
        }
    }

    /// Apply EXIF orientation (1..=8) to a bottom-left-origin CoreGraphics context of size `(dst_w, dst_h)`
    /// before drawing a raw `(src_w, src_h)` `CGImageRef` at `(0, 0, src_w, src_h)`.
    unsafe fn apply_exif_orientation_ctm(ctx: CGContextRef, orient: u32, dst_w: f64, dst_h: f64) {
        use std::f64::consts::FRAC_PI_2;
        use std::f64::consts::PI;
        match orient {
            2 => {
                // Flip horizontal
                CGContextTranslateCTM(ctx, dst_w, 0.0);
                CGContextScaleCTM(ctx, -1.0, 1.0);
            }
            3 => {
                // Rotate 180
                CGContextTranslateCTM(ctx, dst_w, dst_h);
                CGContextRotateCTM(ctx, PI);
            }
            4 => {
                // Flip vertical
                CGContextTranslateCTM(ctx, 0.0, dst_h);
                CGContextScaleCTM(ctx, 1.0, -1.0);
            }
            5 => {
                // Transpose: rotate 90 CCW + flip horizontal
                CGContextTranslateCTM(ctx, dst_w, dst_h);
                CGContextRotateCTM(ctx, -FRAC_PI_2);
                CGContextScaleCTM(ctx, -1.0, 1.0);
            }
            6 => {
                // Rotate 90 CW (visual): in bottom-left CG space, rotate -90 around origin then shift y by dst_h
                CGContextTranslateCTM(ctx, 0.0, dst_h);
                CGContextRotateCTM(ctx, -FRAC_PI_2);
            }
            7 => {
                // Transverse: rotate 90 CW + flip horizontal
                CGContextRotateCTM(ctx, FRAC_PI_2);
                CGContextScaleCTM(ctx, -1.0, 1.0);
            }
            8 => {
                // Rotate 90 CCW (visual): in bottom-left CG space, rotate +90 then shift x by dst_w
                CGContextTranslateCTM(ctx, dst_w, 0.0);
                CGContextRotateCTM(ctx, FRAC_PI_2);
            }
            _ => {}
        }
    }

    pub fn decode_grayscale(bytes: &[u8]) -> Option<super::GrayImage> {
        let (img, orient) = decode_cg_image_with_orientation(bytes)?;
        unsafe {
            let src_w = CGImageGetWidth(img.0);
            let src_h = CGImageGetHeight(img.0);
            if src_w == 0 || src_h == 0 || src_w > 8192 || src_h > 8192 {
                return None;
            }
            let (dst_w, dst_h) = if matches!(orient, 5..=8) {
                (src_h, src_w)
            } else {
                (src_w, src_h)
            };
            let count = dst_w.checked_mul(dst_h)?;
            let mut pixels = vec![255u8; count];
            let cs = CGColorSpaceCreateDeviceGray();
            if cs.is_null() {
                return None;
            }
            let _cs_g = CgColorSpaceGuard(cs);
            let ctx = CGBitmapContextCreate(
                pixels.as_mut_ptr().cast(),
                dst_w,
                dst_h,
                8,
                dst_w,
                cs,
                K_CG_IMAGE_ALPHA_NONE,
            );
            if ctx.is_null() {
                return None;
            }
            let _ctx_g = CgContextGuard(ctx);
            let dst_rect = CGRect {
                origin: CGPoint { x: 0.0, y: 0.0 },
                size: CGSize {
                    width: dst_w as f64,
                    height: dst_h as f64,
                },
            };
            CGContextSetGrayFillColor(ctx, 1.0, 1.0);
            CGContextFillRect(ctx, dst_rect);
            apply_exif_orientation_ctm(ctx, orient, dst_w as f64, dst_h as f64);
            let src_rect = CGRect {
                origin: CGPoint { x: 0.0, y: 0.0 },
                size: CGSize {
                    width: src_w as f64,
                    height: src_h as f64,
                },
            };
            CGContextDrawImage(ctx, src_rect, img.0);
            Some(super::GrayImage {
                width: dst_w as u32,
                height: dst_h as u32,
                pixels,
            })
        }
    }

    /// Crop `(x, y, w, h)` from an upright (EXIF orientation == 1) image into a normalized
    /// 8-bit sRGB JPEG composited over opaque white (safely handling RGBA transparency,
    /// 16-bit PNGs, and CMYK JPEGs). Returns `None` if EXIF orientation != 1.
    pub fn crop_to_jpeg(
        bytes: &[u8],
        x: u32,
        y: u32,
        w: u32,
        h: u32,
        quality: f64,
    ) -> Option<Vec<u8>> {
        let (img, orient) = decode_cg_image_with_orientation(bytes)?;
        if orient != 1 {
            return None;
        }
        unsafe {
            let full_w = CGImageGetWidth(img.0) as u32;
            let full_h = CGImageGetHeight(img.0) as u32;
            if w == 0
                || h == 0
                || w > 8192
                || h > 8192
                || x.saturating_add(w) > full_w
                || y.saturating_add(h) > full_h
            {
                return None;
            }
            let crop_rect = CGRect {
                origin: CGPoint {
                    x: f64::from(x),
                    y: f64::from(y),
                },
                size: CGSize {
                    width: f64::from(w),
                    height: f64::from(h),
                },
            };
            let cropped = CGImageCreateWithImageInRect(img.0, crop_rect);
            if cropped.is_null() {
                return None;
            }
            let _crop_g = CgImageGuard(cropped);

            // Normalize through an 8-bit sRGB opaque-white bitmap context so RGBA transparent
            // margins composite cleanly onto white paper (never black), and 16-bit / CMYK inputs
            // convert safely to 8-bit RGB before JPEG encoding.
            let row_bytes = (w as usize).checked_mul(4)?;
            let buf_bytes = row_bytes.checked_mul(h as usize)?;
            let mut rgbx = vec![255u8; buf_bytes];
            let cs = {
                let srgb = CGColorSpaceCreateWithName(kCGColorSpaceSRGB);
                if !srgb.is_null() {
                    srgb
                } else {
                    CGColorSpaceCreateDeviceRGB()
                }
            };
            if cs.is_null() {
                return None;
            }
            let _cs_g = CgColorSpaceGuard(cs);
            let ctx = CGBitmapContextCreate(
                rgbx.as_mut_ptr().cast(),
                w as usize,
                h as usize,
                8,
                row_bytes,
                cs,
                K_CG_IMAGE_ALPHA_NONE_SKIP_LAST,
            );
            if ctx.is_null() {
                return None;
            }
            let _ctx_g = CgContextGuard(ctx);
            let draw_rect = CGRect {
                origin: CGPoint { x: 0.0, y: 0.0 },
                size: CGSize {
                    width: f64::from(w),
                    height: f64::from(h),
                },
            };
            CGContextSetRGBFillColor(ctx, 1.0, 1.0, 1.0, 1.0);
            CGContextFillRect(ctx, draw_rect);
            CGContextDrawImage(ctx, draw_rect, cropped);
            let normalized = CGBitmapContextCreateImage(ctx);
            if normalized.is_null() {
                return None;
            }
            let _norm_g = CgImageGuard(normalized);

            let out_data = CFDataCreateMutable(std::ptr::null(), 0);
            if out_data.is_null() {
                return None;
            }
            let _out_g = CfGuard(out_data as CFTypeRef);

            let uti = CFStringCreateWithCString(
                std::ptr::null(),
                c"public.jpeg".as_ptr(),
                K_CF_STRING_ENCODING_UTF8,
            );
            if uti.is_null() {
                return None;
            }
            let _uti_g = CfGuard(uti);

            let dest = CGImageDestinationCreateWithData(out_data, uti, 1, std::ptr::null());
            if dest.is_null() {
                return None;
            }
            let _dest_g = CfGuard(dest as CFTypeRef);

            let q = quality.clamp(0.1, 1.0);
            let num = CFNumberCreate(
                std::ptr::null(),
                K_CF_NUMBER_FLOAT64_TYPE,
                (&q as *const f64).cast(),
            );
            let _num_g = CfGuard(num);
            let props = if !num.is_null() {
                let keys = [kCGImageDestinationLossyCompressionQuality as CFTypeRef];
                let vals = [num as CFTypeRef];
                CFDictionaryCreate(
                    std::ptr::null(),
                    keys.as_ptr(),
                    vals.as_ptr(),
                    1,
                    &raw const kCFTypeDictionaryKeyCallBacks,
                    &raw const kCFTypeDictionaryValueCallBacks,
                )
            } else {
                std::ptr::null()
            };
            let _props_g = CfGuard(props);

            CGImageDestinationAddImage(dest, normalized, props);
            if !CGImageDestinationFinalize(dest) {
                return None;
            }
            let len = CFDataGetLength(out_data as CFDataRef);
            let ptr = CFDataGetBytePtr(out_data as CFDataRef);
            if ptr.is_null() || len <= 0 {
                return None;
            }
            Some(std::slice::from_raw_parts(ptr, len as usize).to_vec())
        }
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
    let w = gray.width as usize;
    let h = gray.height as usize;
    let mut border_hist = [0u32; 256];
    let mut border_cnt = 0u32;
    if w > 0 && h > 0 {
        for x in 0..w {
            border_hist[gray.pixels[x] as usize] += 1;
            border_hist[gray.pixels[(h - 1) * w + x] as usize] += 1;
            border_cnt += 2;
        }
        for y in 1..h.saturating_sub(1) {
            border_hist[gray.pixels[y * w] as usize] += 1;
            border_hist[gray.pixels[y * w + (w - 1)] as usize] += 1;
            border_cnt += 2;
        }
    }
    let mut acc = 0u32;
    let half = border_cnt / 2;
    let mut bg = 255u8;
    for (v, &c) in border_hist.iter().enumerate() {
        acc += c;
        if acc >= half {
            bg = v as u8;
            break;
        }
    }
    let bg_i = i16::from(bg);
    // Adaptive contrast threshold: catches low-contrast scans (like 10_img_low_contrast_small)
    // while ignoring JPEG ringing around white paper.
    let thresh: i16 = if bg >= 230 { 18 } else { 15 };
    let mut mask = vec![0u8; w * h];
    for (dst, &px) in mask.iter_mut().zip(gray.pixels.iter()) {
        if (i16::from(px) - bg_i).abs() > thresh {
            *dst = 1;
        }
    }
    (mask, bg)
}

/// Detect uniform whitespace margins in `gray` and return a `MarginCropTransform`
/// whenever trimming with `pad_px` safety padding saves at least `min_save_ratio` of pixel area.
pub fn detect_whitespace_margin_crop(
    gray: &GrayImage,
    pad_px: u32,
    min_save_ratio: f32,
) -> Option<MarginCropTransform> {
    let w = gray.width as usize;
    let h = gray.height as usize;
    if w < 128 || h < 128 || gray.pixels.len() < w * h {
        return None;
    }
    let (mask, _bg) = build_foreground_mask(gray);
    let min_row_ink = (w / 500).max(2);
    let min_col_ink = (h / 500).max(2);

    let mut y0 = None;
    let mut y1 = 0usize;
    for y in 0..h {
        let row = &mask[y * w..(y + 1) * w];
        let sum: usize = row.iter().map(|&v| v as usize).sum();
        if sum > min_row_ink {
            if y0.is_none() {
                y0 = Some(y);
            }
            y1 = y + 1;
        }
    }
    let y0 = y0?;

    let mut col_sums = vec![0usize; w];
    for y in y0..y1 {
        let row = &mask[y * w..(y + 1) * w];
        for (x, &v) in row.iter().enumerate() {
            col_sums[x] += v as usize;
        }
    }
    let x0 = col_sums.iter().position(|&c| c > min_col_ink)?;
    let x1 = col_sums.iter().rposition(|&c| c > min_col_ink)? + 1;

    let pad = pad_px as usize;
    let cx0 = x0.saturating_sub(pad);
    let cy0 = y0.saturating_sub(pad);
    let cx1 = (x1 + pad).min(w);
    let cy1 = (y1 + pad).min(h);
    let cw = cx1.saturating_sub(cx0);
    let ch = cy1.saturating_sub(cy0);
    if cw < 64 || ch < 64 {
        return None;
    }
    let saved = 1.0 - ((cw * ch) as f32 / (w * h) as f32);
    if saved < min_save_ratio {
        return None;
    }
    Some(MarginCropTransform {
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

/// Auto-crop uniform whitespace margins from encoded image bytes (JPEG/PNG/WebP),
/// returning `(cropped_jpeg_bytes, transform)` when trimming saves `>= min_save_ratio` area.
///
/// Skips cropping when the source carries a non-identity EXIF Orientation (`!= 1`) so
/// phone-scanned EXIF-rotated JPEGs never lose orientation metadata or mismatch display space.
pub fn auto_crop_image_margins(
    bytes: &[u8],
    pad_px: u32,
    min_save_ratio: f32,
) -> Option<(Vec<u8>, MarginCropTransform)> {
    #[cfg(target_os = "macos")]
    {
        if macos_imageio::image_exif_orientation(bytes)? != 1 {
            return None;
        }
        let gray = decode_image_grayscale(bytes)?;
        let tf = detect_whitespace_margin_crop(&gray, pad_px, min_save_ratio)?;
        let jpeg =
            macos_imageio::crop_to_jpeg(bytes, tf.crop_x, tf.crop_y, tf.crop_w, tf.crop_h, 0.88)?;
        Some((jpeg, tf))
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (bytes, pad_px, min_save_ratio);
        None
    }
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

fn tight_mask_bounds(
    mask: &[u8],
    stride: usize,
    x0: usize,
    y0: usize,
    x1: usize,
    y1: usize,
) -> Option<(usize, usize, usize, usize, usize)> {
    let mut min_x = x1;
    let mut max_x = x0;
    let mut min_y = y1;
    let mut max_y = y0;
    let mut ink = 0usize;
    for y in y0..y1 {
        let row = &mask[y * stride..y * stride + x1];
        for (x, &v) in row[x0..x1].iter().enumerate() {
            if v != 0 {
                let ax = x0 + x;
                min_x = min_x.min(ax);
                max_x = max_x.max(ax + 1);
                min_y = min_y.min(y);
                max_y = max_y.max(y + 1);
                ink += 1;
            }
        }
    }
    if ink == 0 || max_x <= min_x || max_y <= min_y {
        None
    } else {
        Some((min_x, min_y, max_x, max_y, ink))
    }
}

#[allow(clippy::too_many_arguments)]
fn xy_cut_recurse(
    mask: &[u8],
    full_w: usize,
    full_h: usize,
    x0: usize,
    y0: usize,
    x1: usize,
    y1: usize,
    depth: u8,
    out: &mut Vec<(usize, usize, usize, usize, usize)>,
) {
    let Some((tx0, ty0, tx1, ty1, ink)) = tight_mask_bounds(mask, full_w, x0, y0, x1, y1) else {
        return;
    };
    let bw = tx1 - tx0;
    let bh = ty1 - ty0;
    if depth >= 5 || (bw < 16 && bh < 12) {
        out.push((tx0, ty0, tx1, ty1, ink));
        return;
    }

    let mut rproj = vec![0usize; bh];
    let mut cproj = vec![0usize; bw];
    for y in 0..bh {
        let row = &mask[(ty0 + y) * full_w + tx0..(ty0 + y) * full_w + tx1];
        let mut rsum = 0usize;
        for (x, &v) in row.iter().enumerate() {
            if v != 0 {
                rsum += 1;
                cproj[x] += 1;
            }
        }
        rproj[y] = rsum;
    }

    // 1. Major horizontal split at root (separates full-width titles/abstracts/tables from columns).
    let h_gap_big = (bh / 40).max(14);
    let h_spans_big = split_projection_runs(&rproj, h_gap_big, 6);
    if h_spans_big.len() > 1 && depth == 0 {
        for (a, b) in h_spans_big {
            xy_cut_recurse(
                mask,
                full_w,
                full_h,
                tx0,
                ty0 + a,
                tx1,
                ty0 + b,
                depth + 1,
                out,
            );
        }
        return;
    }

    // 2. Vertical column split (e.g., 2-column academic papers).
    let v_gap_col = (bw / 33).max(24);
    let v_min_col = (bw * 15 / 100).max(40);
    let v_spans_col = split_projection_runs(&cproj, v_gap_col, v_min_col);
    if v_spans_col.len() > 1 && bw * 100 > full_w * 45 && bh * 100 > full_h * 12 {
        for (a, b) in v_spans_col {
            xy_cut_recurse(
                mask,
                full_w,
                full_h,
                tx0 + a,
                ty0,
                tx0 + b,
                ty1,
                depth + 1,
                out,
            );
        }
        return;
    }

    // 3. Paragraph-level horizontal split using adaptive line-gap median.
    let h_lines = split_projection_runs(&rproj, 2, 4);
    if h_lines.len() >= 2 {
        let mut gaps: Vec<usize> = h_lines.windows(2).map(|w| w[1].0 - w[0].1).collect();
        let mut lhs: Vec<usize> = h_lines.iter().map(|&(a, b)| b - a).collect();
        let med_gap = median_usize(&mut gaps);
        let med_lh = median_usize(&mut lhs);
        let para_gap = ((med_gap * 165 / 100) + 2).max(med_lh * 3 / 4).max(10);
        let p_spans = split_projection_runs(&rproj, para_gap, 4);
        if p_spans.len() > 1 {
            for (a, b) in p_spans {
                xy_cut_recurse(
                    mask,
                    full_w,
                    full_h,
                    tx0,
                    ty0 + a,
                    tx1,
                    ty0 + b,
                    depth + 1,
                    out,
                );
            }
            return;
        }
    }

    // 4. Vertical-line / 90°-rotated text split: when a tall narrow band (bh > bw * 1.15)
    // failed to split into horizontal paragraphs and vertical projection shows multiple
    // distinct vertical text lines (separated by clear zero valleys).
    if bh * 100 > bw * 115 {
        let v_lines = split_projection_runs(&cproj, 3, 6);
        if v_lines.len() >= 2 {
            // Check for paragraph-sized gaps between vertical lines first; if uniform, keep
            // individual vertical line bands in reading order.
            let mut vgaps: Vec<usize> = v_lines.windows(2).map(|w| w[1].0 - w[0].1).collect();
            let med_vgap = median_usize(&mut vgaps);
            let v_para_gap = (med_vgap * 140 / 100).max(10);
            let v_paras = split_projection_runs(&cproj, v_para_gap, 6);
            let chosen = if v_paras.len() >= 2 { v_paras } else { v_lines };
            for (a, b) in chosen {
                if let Some(tb) = tight_mask_bounds(mask, full_w, tx0 + a, ty0, tx0 + b, ty1) {
                    out.push(tb);
                }
            }
            return;
        }
    }

    out.push((tx0, ty0, tx1, ty1, ink));
}

/// Detect real ink-tight visual layout regions in reading order from an 8-bit grayscale image
/// using fast pure-Rust recursive XY-cut projection profiles (`< 3 ms` per page).
pub fn detect_visual_layout_regions(gray: &GrayImage) -> Vec<VisualRegion> {
    let w = gray.width as usize;
    let h = gray.height as usize;
    if w < 16 || h < 16 || gray.pixels.len() < w * h {
        return Vec::new();
    }
    let (mask, _) = build_foreground_mask(gray);
    let mut raw = Vec::new();
    xy_cut_recurse(&mask, w, h, 0, 0, w, h, 0, &mut raw);

    // Filter out tiny speckle noise (< 24 ink pixels or < 0.0001 page area).
    let min_ink = 24usize;
    let wf = w as f32;
    let hf = h as f32;
    let mut regions = Vec::with_capacity(raw.len());
    for (x0, y0, x1, y1, ink) in raw {
        if ink < min_ink {
            continue;
        }
        let bw = x1 - x0;
        let bh = y1 - y0;
        // Detect wide grid / table-like bands: check for long horizontal rule lines inside box.
        let mut rule_rows = 0usize;
        for y in y0..y1 {
            let row = &mask[y * w + x0..y * w + x1];
            let sum: usize = row.iter().map(|&v| v as usize).sum();
            if sum * 100 >= bw * 65 {
                rule_rows += 1;
            }
        }
        let is_wide_grid = rule_rows >= 2 && bw * 100 >= w * 35 && bh >= 40;
        let nx0 = (x0 as f32 / wf).clamp(0.0, 0.998);
        let ny0 = (y0 as f32 / hf).clamp(0.0, 0.998);
        let nx1 = (x1 as f32 / wf).clamp(nx0 + 0.001, 1.0);
        let ny1 = (y1 as f32 / hf).clamp(ny0 + 0.001, 1.0);
        if let Ok(bbox) = NormalizedRect::clamped(nx0, ny0, nx1, ny1) {
            regions.push(VisualRegion {
                bbox,
                ink_pixels: ink,
                is_wide_grid,
            });
        }
    }
    regions
}

fn is_placeholder_rect(r: NormalizedRect) -> bool {
    (r.x0 - 0.05).abs() < 1e-4
        && (r.y0 - 0.05).abs() < 1e-4
        && (r.x1 - 0.95).abs() < 1e-4
        && (r.y1 - 0.95).abs() < 1e-4
}

fn merge_rects(rects: &[NormalizedRect]) -> Option<NormalizedRect> {
    let first = *rects.first()?;
    let (mut x0, mut y0, mut x1, mut y1) = (first.x0, first.y0, first.x1, first.y1);
    for r in &rects[1..] {
        x0 = x0.min(r.x0);
        y0 = y0.min(r.y0);
        x1 = x1.max(r.x1);
        y1 = y1.max(r.y1);
    }
    NormalizedRect::clamped(x0, y0, x1, y1).ok()
}

fn block_visual_weight(blk: &DocumentBlock) -> f32 {
    match blk.block_type {
        BlockType::Table => (blk.text.chars().count() as f32 * 1.4).max(120.0),
        BlockType::Equation => (blk.text.chars().count() as f32 * 1.2).max(50.0),
        BlockType::DocTitle | BlockType::ParagraphTitle => {
            (blk.text.chars().count() as f32 * 0.9).max(24.0)
        }
        _ => (blk.text.chars().count() as f32).max(20.0),
    }
}

fn split_rect_proportionally(rect: NormalizedRect, weights: &[f32]) -> Vec<NormalizedRect> {
    let n = weights.len();
    if n <= 1 {
        return vec![rect];
    }
    let rw = rect.x1 - rect.x0;
    let rh = rect.y1 - rect.y0;
    if rw <= 2e-4 || rh <= 2e-4 {
        return vec![rect; n];
    }
    let total: f32 = weights.iter().sum::<f32>().max(1.0);
    let vertical_text = rh > rw * 1.35 && rw < 0.45;
    let mut out = Vec::with_capacity(n);
    let mut acc = 0.0_f32;
    for (i, &w) in weights.iter().enumerate() {
        let f0 = acc / total;
        acc += w;
        let f1 = if i + 1 == n { 1.0 } else { acc / total };
        let r = if vertical_text {
            let x0 = (rect.x0 + rw * f0).min(rect.x1).max(rect.x0);
            let x1 = (rect.x0 + rw * f1).min(rect.x1).max(x0);
            NormalizedRect::clamped(x0, rect.y0, x1, rect.y1)
        } else {
            let y0 = (rect.y0 + rh * f0).min(rect.y1).max(rect.y0);
            let y1 = (rect.y0 + rh * f1).min(rect.y1).max(y0);
            NormalizedRect::clamped(rect.x0, y0, rect.x1, y1)
        };
        out.push(r.unwrap_or(rect));
    }
    out
}

/// Align markdown blocks (which start with placeholder `[0.05, 0.05, 0.95, 0.95]` bboxes)
/// to real ink-tight visual layout regions detected from the grayscale page image.
///
/// Preserves exact `<img src="images/bbox_...">` bboxes already parsed on Image/Chart blocks.
/// Returns the number of blocks assigned real visual bboxes.
pub fn localize_markdown_blocks_from_image(
    blocks: &mut [DocumentBlock],
    gray: &GrayImage,
) -> usize {
    if blocks.is_empty() {
        return 0;
    }
    let regions = detect_visual_layout_regions(gray);
    if regions.is_empty() {
        return 0;
    }

    // Indices of blocks that still need visual localization (skip Image/Chart with exact bbox).
    let targets: Vec<usize> = blocks
        .iter()
        .enumerate()
        .filter_map(|(i, b)| {
            let keep_exact = matches!(b.block_type, BlockType::Image | BlockType::Chart)
                && !is_placeholder_rect(b.bbox);
            (!keep_exact).then_some(i)
        })
        .collect();
    if targets.is_empty() {
        return 0;
    }

    // Exclude visual regions that heavily overlap already-localized Image/Chart blocks.
    let fixed_imgs: Vec<NormalizedRect> = blocks
        .iter()
        .filter(|b| {
            matches!(b.block_type, BlockType::Image | BlockType::Chart)
                && !is_placeholder_rect(b.bbox)
        })
        .map(|b| b.bbox)
        .collect();
    let avail: Vec<VisualRegion> = {
        let filtered: Vec<VisualRegion> = regions
            .iter()
            .copied()
            .filter(|reg| {
                !fixed_imgs.iter().any(|im| {
                    let ix0 = reg.bbox.x0.max(im.x0);
                    let iy0 = reg.bbox.y0.max(im.y0);
                    let ix1 = reg.bbox.x1.min(im.x1);
                    let iy1 = reg.bbox.y1.min(im.y1);
                    let inter = (ix1 - ix0).max(0.0) * (iy1 - iy0).max(0.0);
                    let area =
                        ((reg.bbox.x1 - reg.bbox.x0) * (reg.bbox.y1 - reg.bbox.y0)).max(1e-6);
                    inter / area > 0.65
                })
            })
            .collect();
        if filtered.is_empty() {
            regions
        } else {
            filtered
        }
    };

    let m = targets.len();
    let k = avail.len();

    // Case 1: Exact 1-to-1 match between block count and visual region count.
    if m == k {
        for (&bi, reg) in targets.iter().zip(avail.iter()) {
            blocks[bi].bbox = reg.bbox;
        }
        return m;
    }

    // Anchor explicit table blocks to detected wide-grid regions when counts match cleanly.
    let table_targets: Vec<usize> = targets
        .iter()
        .enumerate()
        .filter_map(|(pos, &bi)| (blocks[bi].block_type == BlockType::Table).then_some(pos))
        .collect();
    let grid_regions: Vec<usize> = avail
        .iter()
        .enumerate()
        .filter_map(|(ri, r)| r.is_wide_grid.then_some(ri))
        .collect();
    let mut anchors: Vec<(usize, usize)> = Vec::new();
    if !table_targets.is_empty() && table_targets.len() == grid_regions.len() {
        for (&tp, &gr) in table_targets.iter().zip(grid_regions.iter()) {
            anchors.push((tp, gr));
        }
    }

    let assign_segment =
        |blocks: &mut [DocumentBlock], t_slice: &[usize], r_slice: &[VisualRegion]| {
            let tm = t_slice.len();
            let rk = r_slice.len();
            if tm == 0 || rk == 0 {
                return;
            }
            if tm == rk {
                for (&bi, reg) in t_slice.iter().zip(r_slice.iter()) {
                    blocks[bi].bbox = reg.bbox;
                }
                return;
            }
            if rk > tm {
                // More visual regions than blocks: group consecutive regions by block visual weight
                // (cumulative ink pixels matching cumulative text weight).
                let b_weights: Vec<f32> = t_slice
                    .iter()
                    .map(|&bi| block_visual_weight(&blocks[bi]))
                    .collect();
                let b_tot: f32 = b_weights.iter().sum::<f32>().max(1.0);
                let r_weights: Vec<f32> = r_slice
                    .iter()
                    .map(|r| (r.ink_pixels as f32).max(1.0))
                    .collect();
                let r_tot: f32 = r_weights.iter().sum::<f32>().max(1.0);

                let mut r_start = 0usize;
                let mut b_cum = 0.0_f32;
                for (idx, &bi) in t_slice.iter().enumerate() {
                    b_cum += b_weights[idx];
                    let remaining_blocks = tm - 1 - idx;
                    let max_end = rk - remaining_blocks;
                    let r_end = if idx + 1 == tm {
                        rk
                    } else {
                        let target_frac = b_cum / b_tot;
                        let mut best_end = (r_start + 1).min(max_end);
                        let mut r_cum: f32 = r_weights[..r_start].iter().sum();
                        let mut best_err = f32::MAX;
                        for cand in (r_start + 1)..=max_end {
                            r_cum += r_weights[cand - 1];
                            let err = (r_cum / r_tot - target_frac).abs();
                            if err < best_err {
                                best_err = err;
                                best_end = cand;
                            }
                        }
                        best_end
                    };
                    let rects: Vec<NormalizedRect> =
                        r_slice[r_start..r_end].iter().map(|r| r.bbox).collect();
                    if let Some(merged) = merge_rects(&rects) {
                        blocks[bi].bbox = merged;
                    }
                    r_start = r_end;
                }
            } else {
                // More blocks than visual regions: assign each region to >= 1 consecutive blocks
                // proportionally to visual ink weight, then split shared regions proportionally.
                let b_weights: Vec<f32> = t_slice
                    .iter()
                    .map(|&bi| block_visual_weight(&blocks[bi]))
                    .collect();
                let b_tot: f32 = b_weights.iter().sum::<f32>().max(1.0);
                let r_weights: Vec<f32> = r_slice
                    .iter()
                    .map(|r| (r.ink_pixels as f32).max(1.0))
                    .collect();
                let r_tot: f32 = r_weights.iter().sum::<f32>().max(1.0);

                let mut b_start = 0usize;
                let mut r_cum = 0.0_f32;
                for (ridx, reg) in r_slice.iter().enumerate() {
                    r_cum += r_weights[ridx];
                    let remaining_regs = rk - 1 - ridx;
                    let max_end = tm - remaining_regs;
                    let b_end = if ridx + 1 == rk {
                        tm
                    } else {
                        let target_frac = r_cum / r_tot;
                        let mut best_end = (b_start + 1).min(max_end);
                        let mut b_cum: f32 = b_weights[..b_start].iter().sum();
                        let mut best_err = f32::MAX;
                        for cand in (b_start + 1)..=max_end {
                            b_cum += b_weights[cand - 1];
                            let err = (b_cum / b_tot - target_frac).abs();
                            if err < best_err {
                                best_err = err;
                                best_end = cand;
                            }
                        }
                        best_end
                    };
                    let slices = split_rect_proportionally(reg.bbox, &b_weights[b_start..b_end]);
                    for (&bi, sub_rect) in t_slice[b_start..b_end].iter().zip(slices) {
                        blocks[bi].bbox = sub_rect;
                    }
                    b_start = b_end;
                }
            }
        };

    if anchors.is_empty() {
        assign_segment(blocks, &targets, &avail);
    } else {
        let mut t_cur = 0usize;
        let mut r_cur = 0usize;
        for (tp, gr) in anchors {
            if tp > t_cur && gr > r_cur {
                assign_segment(blocks, &targets[t_cur..tp], &avail[r_cur..gr]);
            } else if tp > t_cur {
                // Anchor sits at r_cur: place preceding blocks just above the anchor region.
                let top_y = avail[gr].bbox.y0.max(0.02);
                let top_rect = NormalizedRect::clamped(
                    avail[gr].bbox.x0,
                    (top_y - 0.08).max(0.01),
                    avail[gr].bbox.x1,
                    top_y,
                )
                .unwrap_or(avail[gr].bbox);
                let ws: Vec<f32> = targets[t_cur..tp]
                    .iter()
                    .map(|&bi| block_visual_weight(&blocks[bi]))
                    .collect();
                for (&bi, r) in targets[t_cur..tp]
                    .iter()
                    .zip(split_rect_proportionally(top_rect, &ws))
                {
                    blocks[bi].bbox = r;
                }
            }
            blocks[targets[tp]].bbox = avail[gr].bbox;
            t_cur = tp + 1;
            r_cur = gr + 1;
        }
        if t_cur < m {
            if r_cur < k {
                assign_segment(blocks, &targets[t_cur..], &avail[r_cur..]);
            } else {
                let bot_y = avail[k - 1].bbox.y1.min(0.98);
                let bot_rect = NormalizedRect::clamped(
                    avail[k - 1].bbox.x0,
                    bot_y,
                    avail[k - 1].bbox.x1,
                    (bot_y + 0.08).min(0.99),
                )
                .unwrap_or(avail[k - 1].bbox);
                let ws: Vec<f32> = targets[t_cur..]
                    .iter()
                    .map(|&bi| block_visual_weight(&blocks[bi]))
                    .collect();
                for (&bi, r) in targets[t_cur..]
                    .iter()
                    .zip(split_rect_proportionally(bot_rect, &ws))
                {
                    blocks[bi].bbox = r;
                }
            }
        }
    }

    m
}

/// Convenience helper: decode encoded image bytes and localize markdown block bboxes directly.
pub fn localize_markdown_blocks_from_image_bytes(
    blocks: &mut [DocumentBlock],
    img_bytes: &[u8],
) -> usize {
    let Some(gray) = decode_image_grayscale(img_bytes) else {
        return 0;
    };
    localize_markdown_blocks_from_image(blocks, &gray)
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
        let aligned = {
            let texts: Vec<&str> = blocks.iter().map(|b| b.text.as_str()).collect();
            Self::align_texts(&texts, native_lines)
        };
        let is_placeholder = is_placeholder_rect;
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
                None => {
                    matches!(blk.block_type, BlockType::Image | BlockType::Chart)
                        && !is_placeholder(blk.bbox)
                }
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

pub fn repair_ocr_recognition_text(text: &str) -> String {
    if !text.chars().any(is_cjk) {
        return text.into();
    }
    let mut out = String::with_capacity(text.len());
    if !text.contains('$') {
        repair_ocr_prose_into(text, &mut out);
        return out;
    }
    let (bytes, mut seg, mut i) = (text.as_bytes(), 0, 0);
    while i < bytes.len() {
        if let Some(end) = (bytes[i] == b'$')
            .then(|| find_math_segment_end(bytes, i))
            .flatten()
        {
            if seg < i {
                repair_ocr_prose_into(&text[seg..i], &mut out);
            }
            out.push_str(&text[i..end]);
            i = end;
            seg = i;
            continue;
        }
        i += 1;
    }
    if seg < text.len() {
        repair_ocr_prose_into(&text[seg..], &mut out);
    }
    out
}

fn repair_text_preserving_entities(text: &str) -> String {
    if !text.contains('&') {
        return repair_ocr_recognition_text(text);
    }
    let (b, mut out, mut seg, mut i) = (text.as_bytes(), String::with_capacity(text.len()), 0, 0);
    while i < b.len() {
        if b[i] == b'&' {
            let mut j = i + 1;
            while j < b.len() && j - i <= 16 && (b[j].is_ascii_alphanumeric() || b[j] == b'#') {
                j += 1;
            }
            if j > i + 1 && j < b.len() && b[j] == b';' {
                if seg < i {
                    out.push_str(&repair_ocr_recognition_text(&text[seg..i]));
                }
                out.push_str(&text[i..=j]);
                i = j + 1;
                seg = i;
                continue;
            }
        }
        i += 1;
    }
    if seg < text.len() {
        out.push_str(&repair_ocr_recognition_text(&text[seg..]));
    }
    out
}

fn repair_ocr_recognition_html(html: &str) -> String {
    if !html.chars().any(is_cjk) {
        return html.into();
    }
    let (b, mut out, mut start, mut code_depth, mut i) = (
        html.as_bytes(),
        String::with_capacity(html.len()),
        0,
        0usize,
        0,
    );
    let push_node = |out: &mut String, node: &str, depth: usize| {
        if depth > 0 {
            out.push_str(node);
        } else {
            out.push_str(&repair_text_preserving_entities(node));
        }
    };
    while i < b.len() {
        if b[i] == b'<' {
            let (mut j, mut q, mut end) = (i + 1, None, None);
            while j < b.len() {
                if q == Some(b[j]) {
                    q = None;
                } else if q.is_none() && (b[j] == b'"' || b[j] == b'\'') {
                    q = Some(b[j]);
                } else if q.is_none() && b[j] == b'>' {
                    end = Some(j);
                    break;
                }
                j += 1;
            }
            if let Some(te) = end {
                if start < i {
                    push_node(&mut out, &html[start..i], code_depth);
                }
                let tag = &html[i..=te];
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
                        code_depth = if close {
                            code_depth.saturating_sub(1)
                        } else {
                            code_depth.saturating_add(1)
                        };
                    }
                }
                i = te + 1;
                start = i;
                continue;
            }
        }
        i += 1;
    }
    if start < html.len() {
        push_node(&mut out, &html[start..], code_depth);
    }
    out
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

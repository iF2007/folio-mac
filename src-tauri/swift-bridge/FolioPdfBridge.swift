import Foundation
import CoreGraphics
import ImageIO
import PDFKit
import Vision

public typealias RawPtr = UnsafeMutableRawPointer?
public typealias I32Ptr = UnsafeMutablePointer<Int32>?
public typealias F32Ptr = UnsafeMutablePointer<Float>?
private typealias NormRect = (Float, Float, Float, Float)

private final class FolioPdfDoc { let document: PDFDocument; init(_ d: PDFDocument) { document = d } }
private struct FolioLineRect: Encodable { let text: String; let x0, y0, x1, y1: Float }
private struct FolioTocItem: Encodable { let title: String; let page_idx: Int?; let level: Int; let children: [FolioTocItem] }
private struct FolioInspectedLine: Encodable { let text: String; let x0, y0, x1, y1, font_size: Float; let is_bold, has_math_font: Bool }
private struct FolioInspectedPage: Encodable { let lines: [FolioInspectedLine]; let image_rects, vector_rule_rects: [[Float]]; let vector_curve_count: UInt32 }
private struct FolioVisionTableCell: Encodable { let text: String; let row_span, col_span: UInt32 }
private struct FolioVisionTable: Encodable { let x0, y0, x1, y1: Float; let rows: [[FolioVisionTableCell]] }
private struct FolioVisionBlock: Encodable { let kind, text: String; let x0, y0, x1, y1, conf: Float }
private struct FolioVisionResult: Encodable {
    let used_documents_api: Bool; let tables_count: UInt32; let avg_conf, min_conf, min_long_conf: Float
    let blocks: [FolioVisionBlock]; let tables: [FolioVisionTable]
}
private enum RenderMode { case tile(scale: Float, rgbx: Bool, clampMaxEdge: Bool, ownedBuffer: Bool), image(dpi: Float, maxEdgePx: Int32) }
private struct RenderedRegion { let ownedPtr: UnsafeMutablePointer<UInt8>?; let ctx: CGContext; let width, height, byteCount: Int }

@inline(__always) private func normRot(_ r: Int) -> Int { ((r % 360) + 360) % 360 }
@inline(__always) private func lumaRgbx(_ b: UnsafePointer<UInt8>, _ o: Int) -> Int { (299 * Int(b[o]) + 587 * Int(b[o + 1]) + 114 * Int(b[o + 2]) + 500) / 1000 }
@inline(__always) private func lumaFast(_ r: UInt8, _ g: UInt8, _ b: UInt8) -> Int { (77 * Int(r) + 150 * Int(g) + 29 * Int(b)) >> 8 }

private func withPdfDoc<T>(_ handle: RawPtr, _ body: (PDFDocument) -> T?) -> T? {
    autoreleasepool { handle.flatMap { body(Unmanaged<FolioPdfDoc>.fromOpaque($0).takeUnretainedValue().document) } }
}
private func withPdfPage<T>(_ handle: RawPtr, _ pageIdx: Int32, _ body: (PDFPage) -> T?) -> T? {
    withPdfDoc(handle) { pageIdx >= 0 ? $0.page(at: Int(pageIdx)).flatMap(body) : nil }
}
private func effectivePageSize(_ page: PDFPage) -> (width: Double, height: Double, rotation: Int)? {
    let box = page.bounds(for: .mediaBox), rot = normRot(page.rotation), swaps = rot == 90 || rot == 270
    let w = swaps ? Double(box.height) : Double(box.width), h = swaps ? Double(box.width) : Double(box.height)
    return (w.isFinite && h.isFinite) ? (w, h, rot) : nil
}
private func encodeJpeg(_ image: CGImage, quality: Float) -> Data? {
    guard let data = CFDataCreateMutable(nil, 0), let dest = CGImageDestinationCreateWithData(data, "public.jpeg" as CFString, 1, nil) else { return nil }
    CGImageDestinationAddImage(dest, image, [kCGImageDestinationLossyCompressionQuality: max(0.1, min(1.0, Double(quality)))] as CFDictionary)
    return CGImageDestinationFinalize(dest) ? data as Data : nil
}
private func allocCopy(_ bytes: Data, outLen: I32Ptr) -> UnsafeMutablePointer<UInt8>? {
    guard !bytes.isEmpty, bytes.count <= Int(Int32.max) else { return nil }
    let ptr = UnsafeMutablePointer<UInt8>.allocate(capacity: bytes.count)
    bytes.copyBytes(to: ptr, count: bytes.count); outLen?.pointee = Int32(bytes.count); return ptr
}
private func encodeJsonCopy<T: Encodable>(_ value: T, outLen: I32Ptr) -> UnsafeMutablePointer<UInt8>? {
    (try? JSONEncoder().encode(value)).flatMap { allocCopy($0, outLen: outLen) }
}

private func renderPdfRegion(_ page: PDFPage, nx: Float, ny: Float, nw: Float, nh: Float, mode: RenderMode) -> RenderedRegion? {
    guard nx.isFinite, ny.isFinite, nw.isFinite, nh.isFinite, nx >= 0, ny >= 0, nw > 0, nh > 0, nx + nw <= 1.0001, ny + nh <= 1.0001,
          let sz = effectivePageSize(page), sz.width > 0, sz.height > 0 else { return nil }
    let rw = sz.width * Double(nw), rh = sz.height * Double(nh), maxDim = max(rw, rh)
    guard rw.isFinite, rh.isFinite, rw > 0, rh > 0 else { return nil }
    let maxEdge: Double, rawScale: Double, clampMaxEdge: Bool, bitmapInfo: UInt32, highQuality: Bool, ownBuffer: Bool
    switch mode {
    case .tile(let ts, let rgbx, let clamp, let owned):
        guard ts.isFinite, ts >= 0.25, ts <= 4.0 else { return nil }
        (maxEdge, rawScale, clampMaxEdge, highQuality, ownBuffer) = (2048, Double(ts), clamp, false, owned)
        bitmapInfo = (rgbx ? CGImageAlphaInfo.noneSkipLast : .premultipliedLast).rawValue
    case .image(let dpi, let maxPx):
        guard dpi.isFinite, sz.width <= 100_000, sz.height <= 100_000 else { return nil }
        (maxEdge, rawScale, clampMaxEdge, highQuality, ownBuffer) = (Double(max(64, min(2048, Int(maxPx)))), Double(max(72.0, min(300.0, dpi))) / 72.0, true, true, false)
        bitmapInfo = CGImageAlphaInfo.noneSkipLast.rawValue
    }
    var s = rawScale
    guard (maxDim * s).isFinite, maxDim * s > 0 else { return nil }
    if clampMaxEdge && maxDim * s > maxEdge { s = maxEdge / maxDim }
    let rawW = clampMaxEdge ? min(maxEdge, ceil(rw * s)) : ceil(rw * s), rawH = clampMaxEdge ? min(maxEdge, ceil(rh * s)) : ceil(rh * s)
    let originX = Double(nx) * sz.width, originY = Double(1.0 - ny - nh) * sz.height
    guard rawW.isFinite, rawH.isFinite, rawW >= 1, rawH >= 1, rawW <= maxEdge, rawH <= maxEdge, originX.isFinite, originY.isFinite else { return nil }
    let pxW = Int(rawW), pxH = Int(rawH), byteCount = pxW * pxH * 4
    guard byteCount <= 16 * 1024 * 1024 else { return nil }
    // Non-returned buffers are owned by CoreGraphics so detached Vision tasks cannot hit a freed pointer on timeout.
    let ownedPtr = ownBuffer ? UnsafeMutablePointer<UInt8>.allocate(capacity: byteCount) : nil
    guard let ctx = CGContext(data: ownedPtr, width: pxW, height: pxH, bitsPerComponent: 8, bytesPerRow: pxW * 4, space: CGColorSpaceCreateDeviceRGB(), bitmapInfo: bitmapInfo) else {
        ownedPtr?.deallocate(); return nil
    }
    if let data = ownedPtr ?? ctx.data?.assumingMemoryBound(to: UInt8.self) { memset(data, 255, ctx.bytesPerRow * pxH) }
    if highQuality { ctx.interpolationQuality = .high }
    ctx.scaleBy(x: CGFloat(s), y: CGFloat(s)); ctx.translateBy(x: -CGFloat(originX), y: -CGFloat(originY))
    page.draw(with: .mediaBox, to: ctx)
    return RenderedRegion(ownedPtr: ownedPtr, ctx: ctx, width: pxW, height: pxH, byteCount: byteCount)
}
private func renderPdfRegionToImage(_ page: PDFPage, nx: Float, ny: Float, nw: Float, nh: Float, dpi: Float, maxEdgePx: Int32) -> (image: CGImage, ctx: CGContext, width: Int, height: Int)? {
    guard let r = renderPdfRegion(page, nx: nx, ny: ny, nw: nw, nh: nh, mode: .image(dpi: dpi, maxEdgePx: maxEdgePx)), let img = r.ctx.makeImage() else { return nil }
    return (img, r.ctx, r.width, r.height)
}
/// Adaptive margin crop on RGBX (`noneSkipLast`): threshold 18 (bg>=230) else 15, 16 px pad, >= 15% saved area, >= 64x64 result.
private func detectMarginCropRgbx(_ buf: UnsafePointer<UInt8>, width w: Int, height h: Int, stride: Int, padPx: Int = 16, minSaveRatio: Double = 0.15) -> (x: Int, y: Int, w: Int, h: Int)? {
    guard w >= 128, h >= 128 else { return nil }
    var hist = [UInt32](repeating: 0, count: 256), cnt: UInt32 = 0
    for x in 0..<w { hist[lumaRgbx(buf, x * 4)] &+= 1; hist[lumaRgbx(buf, (h - 1) * stride + x * 4)] &+= 1; cnt &+= 2 }
    if h > 2 { for y in 1..<(h - 1) { let row = y * stride; hist[lumaRgbx(buf, row)] &+= 1; hist[lumaRgbx(buf, row + (w - 1) * 4)] &+= 1; cnt &+= 2 } }
    var acc: UInt32 = 0, bg = 255
    for v in 0..<256 { acc &+= hist[v]; if acc >= cnt / 2 { bg = v; break } }
    let thresh = bg >= 230 ? 18 : 15, minRowInk = max(2, w / 500), minColInk = max(2, h / 500)
    var y0 = -1, y1 = 0
    for y in 0..<h {
        let row = y * stride; var rowInk = 0
        for x in 0..<w where abs(lumaRgbx(buf, row + x * 4) - bg) > thresh { rowInk &+= 1 }
        if rowInk > minRowInk { if y0 < 0 { y0 = y }; y1 = y + 1 }
    }
    guard y0 >= 0 else { return nil }
    var colSums = [Int](repeating: 0, count: w)
    for y in y0..<y1 { let row = y * stride; for x in 0..<w where abs(lumaRgbx(buf, row + x * 4) - bg) > thresh { colSums[x] &+= 1 } }
    guard let x0 = colSums.firstIndex(where: { $0 > minColInk }), let x1Inc = colSums.lastIndex(where: { $0 > minColInk }) else { return nil }
    let cx0 = max(0, x0 - padPx), cy0 = max(0, y0 - padPx), cw = min(w, x1Inc + 1 + padPx) - cx0, ch = min(h, y1 + padPx) - cy0
    return (cw >= 64 && ch >= 64 && 1.0 - (Double(cw * ch) / Double(w * h)) >= minSaveRatio) ? (cx0, cy0, cw, ch) : nil
}
private let darkLut: [(UInt8, UInt8, UInt8)] = (0..<256).map { luma in
    let inv = 255 - luma
    return (UInt8(26 + (inv * 204 + 127) / 255), UInt8(27 + (inv * 204 + 127) / 255), UInt8(30 + (inv * 204 + 127) / 255))
}
/// In-place dark-mode inversion (`#ffffff -> #1a1b1e`, `#000000 -> #e6e7ea`) preserving color/photo 8x8 blocks.
private func darkFilterRgbxPreserveImages(_ buf: UnsafeMutablePointer<UInt8>, width w: Int, height h: Int, stride: Int) {
    let bxN = (w + 7) / 8, byN = (h + 7) / 8
    var preserve = [UInt8](repeating: 0, count: bxN * byN)
    for by in 0..<byN { for bx in 0..<bxN {
        var cnt = 0, colorful = 0, midtone = 0, sum: Int64 = 0, sqSum: Int64 = 0
        for y in (by * 8)..<min(h, by * 8 + 8) { for x in (bx * 8)..<min(w, bx * 8 + 8) {
            let o = y * stride + x * 4, r = buf[o], g = buf[o + 1], b = buf[o + 2]
            if r == 255 && g == 255 && b == 255 { cnt &+= 1; sum &+= 255; sqSum &+= 65025; continue }
            let luma = lumaFast(r, g, b)
            if max(r, max(g, b)) - min(r, min(g, b)) > 24 { colorful &+= 1 }
            if luma > 56 && luma < 199 { midtone &+= 1 }
            sum &+= Int64(luma); sqSum &+= Int64(luma * luma); cnt &+= 1
        } }
        let c = Int64(cnt); guard c > 0 else { continue }
        if Int64(colorful) * 25 >= c * 2 || (Int64(midtone) * 20 >= c * 9 && (sqSum * c - sum * sum) * 10 >= 5202 * c * c) { preserve[by * bxN + bx] = 1 }
    } }
    var dilated = preserve
    for by in 0..<byN { for bx in 0..<bxN where preserve[by * bxN + bx] != 0 {
        for ny in max(0, by - 1)...min(byN - 1, by + 1) { for nx in max(0, bx - 1)...min(bxN - 1, bx + 1) { dilated[ny * bxN + nx] = 1 } }
    } }
    for by in 0..<byN { for bx in 0..<bxN where dilated[by * bxN + bx] == 0 {
        for y in (by * 8)..<min(h, by * 8 + 8) { for x in (bx * 8)..<min(w, bx * 8 + 8) {
            let o = y * stride + x * 4, r = buf[o], g = buf[o + 1], b = buf[o + 2]
            if r == 255 && g == 255 && b == 255 { (buf[o], buf[o + 1], buf[o + 2], buf[o + 3]) = (26, 27, 30, 255); continue }
            if max(r, max(g, b)) - min(r, min(g, b)) > 40 { continue }
            let p = darkLut[lumaFast(r, g, b)]; (buf[o], buf[o + 1], buf[o + 2], buf[o + 3]) = (p.0, p.1, p.2, 255)
        } }
    } }
}

private func denormalizeRect(_ n: NormRect, box: CGRect, rotation: Int) -> CGRect {
    let u: NormRect = switch normRot(rotation) {
    case 90: (n.1, 1 - n.2, n.3, 1 - n.0); case 180: (1 - n.2, 1 - n.3, 1 - n.0, 1 - n.1)
    case 270: (1 - n.3, n.0, 1 - n.1, n.2); default: n
    }
    let x0 = box.origin.x + CGFloat(u.0) * box.width, x1 = box.origin.x + CGFloat(u.2) * box.width
    let y0 = box.origin.y + CGFloat(1 - u.3) * box.height, y1 = box.origin.y + CGFloat(1 - u.1) * box.height
    return CGRect(x: min(x0, x1), y: min(y0, y1), width: max(0, abs(x1 - x0)), height: max(0, abs(y1 - y0)))
}
private func normalizeRect(_ rect: CGRect, box: CGRect, rotation: Int) -> NormRect? {
    guard box.origin.x.isFinite, box.origin.y.isFinite, box.width.isFinite, box.height.isFinite,
          rect.minX.isFinite, rect.maxX.isFinite, rect.minY.isFinite, rect.maxY.isFinite,
          box.width > 0, box.height > 0, rect.width > 0, rect.height > 0 else { return nil }
    let ux0 = Float((rect.minX - box.origin.x) / box.width), ux1 = Float((rect.maxX - box.origin.x) / box.width)
    let uy0 = Float(1.0 - (rect.maxY - box.origin.y) / box.height), uy1 = Float(1.0 - (rect.minY - box.origin.y) / box.height)
    guard ux0.isFinite, ux1.isFinite, uy0.isFinite, uy1.isFinite else { return nil }
    let c: NormRect = switch normRot(rotation) {
    case 90: (1 - uy1, ux0, 1 - uy0, ux1); case 180: (1 - ux1, 1 - uy1, 1 - ux0, 1 - uy0)
    case 270: (uy0, 1 - ux1, uy1, 1 - ux0); default: (ux0, uy0, ux1, uy1)
    }
    let (x0, y0, x1, y1) = (max(0, min(1, c.0)), max(0, min(1, c.1)), max(0, min(1, c.2)), max(0, min(1, c.3)))
    return (x1 > x0 && y1 > y0) ? (x0, y0, x1, y1) : nil
}
// Avoid `sel.attributedString` (triggers macOS 27 NSLog spam and ~60ms overhead).
private func extractLines(_ page: PDFPage, box: CGRect, rotation: Int) -> [(text: String, rect: NormRect)]? {
    page.selection(for: box)?.selectionsByLine().compactMap { sel in
        let text = sel.string?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
        return (!text.isEmpty ? normalizeRect(sel.bounds(for: page), box: box, rotation: rotation) : nil).map { (text, $0) }
    }
}
private func encodeJpegRegion(
    _ handle: RawPtr, _ pageIdx: Int32, nx: Float, ny: Float, nw: Float, nh: Float, dpi: Float, maxEdgePx: Int32,
    quality: Float, autoCrop: Bool, _ outW: I32Ptr, _ outH: I32Ptr, _ cx0: F32Ptr, _ cy0: F32Ptr, _ cx1: F32Ptr, _ cy1: F32Ptr, _ outLen: I32Ptr,
    _ vision: UnsafeMutablePointer<UnsafeMutablePointer<UInt8>?>? = nil, _ visionLen: I32Ptr = nil
) -> UnsafeMutablePointer<UInt8>? {
    withPdfPage(handle, pageIdx) { page in
        guard quality.isFinite, let r = renderPdfRegionToImage(page, nx: nx, ny: ny, nw: nw, nh: nh, dpi: dpi, maxEdgePx: maxEdgePx) else { return nil }
        var image = r.image, finalW = r.width, finalH = r.height, cropRect: NormRect = (0, 0, 1, 1)
        if autoCrop, let buf = r.ctx.data?.assumingMemoryBound(to: UInt8.self), let c = detectMarginCropRgbx(buf, width: r.width, height: r.height, stride: r.ctx.bytesPerRow),
           let cropped = r.image.cropping(to: CGRect(x: c.x, y: c.y, width: c.w, height: c.h)) {
            (image, finalW, finalH) = (cropped, c.w, c.h)
            cropRect = (Float(c.x) / Float(r.width), Float(c.y) / Float(r.height), Float(c.x + c.w) / Float(r.width), Float(c.y + c.h) / Float(r.height))
        }
        guard let data = encodeJpeg(image, quality: quality), let ptr = allocCopy(data, outLen: outLen) else { return nil }
        outW?.pointee = Int32(finalW); outH?.pointee = Int32(finalH)
        cx0?.pointee = cropRect.0; cy0?.pointee = cropRect.1; cx1?.pointee = cropRect.2; cy1?.pointee = cropRect.3
        if let vision { vision.pointee = runVisionOcr(.cgImage(r.image)).flatMap { encodeJsonCopy($0, outLen: visionLen) } }
        return ptr
    }
}

@_cdecl("folio_pdf_open")
public func folio_pdf_open(_ pathUtf8: UnsafePointer<CChar>?) -> RawPtr {
    autoreleasepool {
        guard let p = pathUtf8, let s = String(validatingCString: p), let d = PDFDocument(url: URL(fileURLWithPath: s)) else { return nil }
        return Unmanaged.passRetained(FolioPdfDoc(d)).toOpaque()
    }
}
@_cdecl("folio_pdf_close")
public func folio_pdf_close(_ handle: RawPtr) { autoreleasepool { if let handle { Unmanaged<FolioPdfDoc>.fromOpaque(handle).release() } } }
@_cdecl("folio_pdf_page_count")
public func folio_pdf_page_count(_ handle: RawPtr) -> Int32 { withPdfDoc(handle) { Int32($0.pageCount) } ?? -1 }
@_cdecl("folio_pdf_copy_pages")
public func folio_pdf_copy_pages(_ handle: RawPtr, _ first: Int32, _ count: Int32, _ outLen: I32Ptr) -> UnsafeMutablePointer<UInt8>? {
    withPdfDoc(handle) { source in
        let start = Int(first), end = Int(first) + Int(count)
        guard start >= 0, count > 0, end <= source.pageCount else { return nil }
        let subset = PDFDocument()
        for index in start..<end {
            guard let page = source.page(at: index)?.copy() as? PDFPage else { return nil }
            subset.insert(page, at: index - start)
        }
        return subset.dataRepresentation().flatMap { allocCopy($0, outLen: outLen) }
    }
}
@_cdecl("folio_pdf_page_info")
public func folio_pdf_page_info(_ h: RawPtr, _ p: Int32, _ ow: F32Ptr, _ oh: F32Ptr, _ rot: I32Ptr) -> Int32 {
    withPdfPage(h, p) { page in
        guard let sz = effectivePageSize(page) else { return -1 }
        ow?.pointee = Float(sz.width); oh?.pointee = Float(sz.height); rot?.pointee = Int32(sz.rotation); return 0
    } ?? -1
}
@_cdecl("folio_pdf_render_tile")
public func folio_pdf_render_tile(_ h: RawPtr, _ p: Int32, _ nx: Float, _ ny: Float, _ nw: Float, _ nh: Float, _ scale: Float, _ ow: I32Ptr, _ oh: I32Ptr, _ ol: I32Ptr) -> UnsafeMutablePointer<UInt8>? {
    withPdfPage(h, p) { page in
        let mode: RenderMode = .tile(scale: scale, rgbx: false, clampMaxEdge: false, ownedBuffer: true)
        guard let r = renderPdfRegion(page, nx: nx, ny: ny, nw: nw, nh: nh, mode: mode), let ptr = r.ownedPtr else { return nil }
        ow?.pointee = Int32(r.width); oh?.pointee = Int32(r.height); ol?.pointee = Int32(r.byteCount); return ptr
    }
}
@_cdecl("folio_pdf_render_tile_jpeg")
public func folio_pdf_render_tile_jpeg(_ h: RawPtr, _ p: Int32, _ nx: Float, _ ny: Float, _ nw: Float, _ nh: Float, _ scale: Float, _ darkMode: Int32, _ quality: Float, _ ow: I32Ptr, _ oh: I32Ptr, _ ol: I32Ptr) -> UnsafeMutablePointer<UInt8>? {
    withPdfPage(h, p) { page in
        let mode: RenderMode = .tile(scale: scale, rgbx: true, clampMaxEdge: true, ownedBuffer: false)
        guard quality.isFinite, let r = renderPdfRegion(page, nx: nx, ny: ny, nw: nw, nh: nh, mode: mode) else { return nil }
        if darkMode != 0, let buf = r.ctx.data?.assumingMemoryBound(to: UInt8.self) { darkFilterRgbxPreserveImages(buf, width: r.width, height: r.height, stride: r.ctx.bytesPerRow) }
        guard let img = r.ctx.makeImage(), let data = encodeJpeg(img, quality: quality), let ptr = allocCopy(data, outLen: ol) else { return nil }
        ow?.pointee = Int32(r.width); oh?.pointee = Int32(r.height); return ptr
    }
}
@_cdecl("folio_pdf_render_page_cropped_jpeg")
public func folio_pdf_render_page_cropped_jpeg(_ h: RawPtr, _ p: Int32, _ dpi: Float, _ maxEdgePx: Int32, _ quality: Float, _ autoCrop: Int32, _ ow: I32Ptr, _ oh: I32Ptr, _ cx0: F32Ptr, _ cy0: F32Ptr, _ cx1: F32Ptr, _ cy1: F32Ptr, _ ol: I32Ptr, _ vision: UnsafeMutablePointer<UnsafeMutablePointer<UInt8>?>?, _ visionLen: I32Ptr) -> UnsafeMutablePointer<UInt8>? {
    encodeJpegRegion(h, p, nx: 0, ny: 0, nw: 1, nh: 1, dpi: dpi, maxEdgePx: maxEdgePx, quality: quality, autoCrop: autoCrop != 0, ow, oh, cx0, cy0, cx1, cy1, ol, vision, visionLen)
}
@_cdecl("folio_pdf_render_region_jpeg")
public func folio_pdf_render_region_jpeg(_ h: RawPtr, _ p: Int32, _ nx: Float, _ ny: Float, _ nw: Float, _ nh: Float, _ dpi: Float, _ maxEdgePx: Int32, _ quality: Float, _ ow: I32Ptr, _ oh: I32Ptr, _ ol: I32Ptr) -> UnsafeMutablePointer<UInt8>? {
    encodeJpegRegion(h, p, nx: nx, ny: ny, nw: nw, nh: nh, dpi: dpi, maxEdgePx: maxEdgePx, quality: quality, autoCrop: false, ow, oh, nil, nil, nil, nil, ol)
}
@_cdecl("folio_pdf_extract_texts_json")
public func folio_pdf_extract_texts_json(_ h: RawPtr, _ p: Int32, _ rectsPtr: UnsafePointer<Float>?, _ rectCount: Int32, _ ol: I32Ptr) -> UnsafeMutablePointer<UInt8>? {
    guard let rectsPtr, rectCount > 0, rectCount <= 1024 else { return nil }
    return withPdfPage(h, p) { page in
        let box = page.bounds(for: .mediaBox), rot = page.rotation
        let texts = (0..<Int(rectCount)).map { i -> String in
            let o = i * 4, raw = denormalizeRect((rectsPtr[o], rectsPtr[o + 1], rectsPtr[o + 2], rectsPtr[o + 3]), box: box, rotation: rot)
            let dx = min(1.0, raw.width * 0.05), dy = min(1.0, raw.height * 0.05)
            let r = CGRect(x: raw.minX + dx, y: raw.minY + dy, width: max(1, raw.width - 2 * dx), height: max(1, raw.height - 2 * dy))
            return (page.selection(for: r)?.string ?? "").replacingOccurrences(of: "\r", with: " ").replacingOccurrences(of: "\n", with: " ").trimmingCharacters(in: .whitespaces)
        }
        return encodeJsonCopy(texts, outLen: ol)
    }
}

// MARK: - Fast Native Page Inspector

private let mathFontTokens = ["cmmi", "cmsy", "cmex", "math", "symbol", "mtextra", "stix", "euler", "msam", "msbm", "cambriamath", "katex"]
private let maxInspectedImageRects = 256, maxInspectedRuleRects = 512, maxMathTextRects = 1024, maxFormDepth = 4, maxFormVisits = 64
private func nameMatchesMathFont(_ dict: CGPDFDictionaryRef, _ key: String) -> Bool {
    var ptr: UnsafePointer<CChar>?
    guard CGPDFDictionaryGetName(dict, key, &ptr), let ptr else { return false }
    let lower = String(cString: ptr).lowercased(); return mathFontTokens.contains(where: { lower.contains($0) })
}
private func mathFontNames(in resources: CGPDFDictionaryRef?) -> Set<String> {
    var fontsDict: CGPDFDictionaryRef?, names = Set<String>()
    guard let resources, CGPDFDictionaryGetDictionary(resources, "Font", &fontsDict), let fonts = fontsDict else { return names }
    CGPDFDictionaryApplyBlock(fonts, { key, obj, _ in
        var fd: CGPDFDictionaryRef?, dd: CGPDFDictionaryRef?
        guard CGPDFObjectGetValue(obj, .dictionary, &fd), let fd else { return true }
        let descMath = CGPDFDictionaryGetDictionary(fd, "FontDescriptor", &dd) && dd.map { nameMatchesMathFont($0, "FontName") } == true
        if nameMatchesMathFont(fd, "BaseFont") || descMath { names.insert(String(cString: key)) }
        return true
    }, nil)
    return names
}

private final class PdfInspectState {
    struct GfxState { let ctm: CGAffineTransform; let fontIsMath: Bool; let fontSize, textLeading: CGFloat }
    let box: CGRect; let rotation: Int
    var ctm: CGAffineTransform = .identity, tm: CGAffineTransform = .identity, tlm: CGAffineTransform = .identity
    var curFontIsMath = false, curFontSize: CGFloat = 10, textLeading: CGFloat = 0
    var gfxStack: [GfxState] = [], scopes: [(res: CGPDFDictionaryRef?, mathFonts: Set<String>)]
    var pendingRects: [CGRect] = [], pendingSegments: [(CGPoint, CGPoint)] = [], currentPoint: CGPoint?, subpathStart: CGPoint?
    var imageRects: [[Float]] = [], ruleRects: [[Float]] = [], mathTextRects: [NormRect] = []
    var curveCount: UInt32 = 0, formDepth = 0, formVisits = 0, table: CGPDFOperatorTableRef?

    init(box: CGRect, rotation: Int, rootResources: CGPDFDictionaryRef?) { (self.box, self.rotation, self.scopes) = (box, rotation, [(rootResources, mathFontNames(in: rootResources))]) }
    func moveLine(_ dx: CGFloat, _ dy: CGFloat) { tlm = CGAffineTransform(translationX: dx, y: dy).concatenating(tlm); tm = tlm }
    func recordMathText() {
        guard curFontIsMath, mathTextRects.count < maxMathTextRects else { return }
        let sz = max(1.0, curFontSize)
        if let n = normalizeRect(CGRect(x: 0, y: -0.2 * sz, width: 0.5 * sz, height: 1.1 * sz).applying(tm.concatenating(ctm)).standardized, box: box, rotation: rotation) { mathTextRects.append(n) }
    }
    func recordRect(_ raw: CGRect, into target: inout [[Float]], limit: Int, expandThin: Bool, skipFullBg: Bool) {
        guard target.count < limit else { return }
        var r = raw.standardized
        guard r.origin.x.isFinite, r.origin.y.isFinite, r.width.isFinite, r.height.isFinite else { return }
        if expandThin {
            if r.width < 1.0 && r.height >= 4.0 { r = CGRect(x: r.midX - 0.5, y: r.minY, width: 1.0, height: r.height) }
            else if r.height < 1.0 && r.width >= 4.0 { r = CGRect(x: r.minX, y: r.midY - 0.5, width: r.width, height: 1.0) }
            else if r.width < 1.0 || r.height < 1.0 { return }
        }
        guard let n = normalizeRect(r, box: box, rotation: rotation), !(skipFullBg && (n.2 - n.0) >= 0.90 && (n.3 - n.1) >= 0.90) else { return }
        target.append([n.0, n.1, n.2, n.3])
    }
    func addSegment(to tp: CGPoint) { if let prev = currentPoint, pendingSegments.count < maxInspectedRuleRects * 4 { pendingSegments.append((prev, tp)) }; currentPoint = tp }
    func flushPath(paint: Bool) {
        if paint && ruleRects.count < maxInspectedRuleRects {
            for r in pendingRects { recordRect(r, into: &ruleRects, limit: maxInspectedRuleRects, expandThin: true, skipFullBg: true) }
            for (p0, p1) in pendingSegments {
                let dx = abs(p1.x - p0.x), dy = abs(p1.y - p0.y)
                guard (dy < 0.5 && dx >= 4.0) || (dx < 0.5 && dy >= 4.0) else { continue }
                recordRect(CGRect(x: min(p0.x, p1.x), y: min(p0.y, p1.y), width: dx, height: dy), into: &ruleRects, limit: maxInspectedRuleRects, expandThin: true, skipFullBg: true)
            }
        }
        pendingRects.removeAll(keepingCapacity: true); pendingSegments.removeAll(keepingCapacity: true); currentPoint = nil; subpathStart = nil
    }
}

@inline(__always) private func popNum(_ s: CGPDFScannerRef) -> CGPDFReal? { var v: CGPDFReal = 0; return (CGPDFScannerPopNumber(s, &v) && v.isFinite) ? v : nil }
@inline(__always) private func popPoint(_ s: CGPDFScannerRef) -> CGPoint? { guard let y = popNum(s), let x = popNum(s) else { return nil }; return CGPoint(x: x, y: y) }
@inline(__always) private func stateOf(_ info: RawPtr) -> PdfInspectState? { info.map { Unmanaged<PdfInspectState>.fromOpaque($0).takeUnretainedValue() } }
private func popMatrix(_ sc: CGPDFScannerRef) -> CGAffineTransform? {
    guard let ty = popNum(sc), let tx = popNum(sc), let d = popNum(sc), let c = popNum(sc), let b = popNum(sc), let a = popNum(sc) else { return nil }
    return CGAffineTransform(a: a, b: b, c: c, d: d, tx: tx, ty: ty)
}
private func scanFormXObject(_ stream: CGPDFStreamRef, dict: CGPDFDictionaryRef, scanner: CGPDFScannerRef, state s: PdfInspectState, info: RawPtr) {
    s.formVisits += 1; s.formDepth += 1
    let saved = (s.ctm, s.gfxStack, s.tm, s.tlm, s.curFontIsMath, s.curFontSize, s.textLeading); s.gfxStack = []
    var matrixArr: CGPDFArrayRef?, formRes: CGPDFDictionaryRef?
    if CGPDFDictionaryGetArray(dict, "Matrix", &matrixArr), let arr = matrixArr, CGPDFArrayGetCount(arr) == 6 {
        var v = [CGPDFReal](repeating: 0, count: 6)
        if (0..<6).allSatisfy({ CGPDFArrayGetNumber(arr, $0, &v[$0]) && v[$0].isFinite }) { s.ctm = CGAffineTransform(a: v[0], b: v[1], c: v[2], d: v[3], tx: v[4], ty: v[5]).concatenating(s.ctm) }
    }
    let pushedRes = CGPDFDictionaryGetDictionary(dict, "Resources", &formRes) && formRes != nil
    if pushedRes { s.scopes.append((formRes, mathFontNames(in: formRes))) }
    if let subTable = s.table {
        let fc = CGPDFContentStreamCreateWithStream(stream, formRes ?? dict, CGPDFScannerGetContentStream(scanner)), fs = CGPDFScannerCreate(fc, subTable, info)
        CGPDFScannerScan(fs); CGPDFScannerRelease(fs); CGPDFContentStreamRelease(fc)
    }
    if pushedRes { s.scopes.removeLast() }
    (s.ctm, s.gfxStack, s.tm, s.tlm, s.curFontIsMath, s.curFontSize, s.textLeading) = saved; s.formDepth -= 1
}
private func scanOperatorTable() -> CGPDFOperatorTableRef? {
    guard let t = CGPDFOperatorTableCreate() else { return nil }
    func on(_ op: String, _ cb: @escaping CGPDFOperatorCallback) { CGPDFOperatorTableSetCallback(t, op, cb) }
    on("q") { _, info in if let s = stateOf(info), s.gfxStack.count < 64 { s.gfxStack.append(.init(ctm: s.ctm, fontIsMath: s.curFontIsMath, fontSize: s.curFontSize, textLeading: s.textLeading)) } }
    on("Q") { _, info in if let s = stateOf(info), let p = s.gfxStack.popLast() { (s.ctm, s.curFontIsMath, s.curFontSize, s.textLeading) = (p.ctm, p.fontIsMath, p.fontSize, p.textLeading) } }
    on("cm") { sc, info in if let m = popMatrix(sc), let s = stateOf(info) { s.ctm = m.concatenating(s.ctm) } }
    on("BT") { _, info in if let s = stateOf(info) { s.tm = .identity; s.tlm = .identity } }
    on("Tf") { sc, info in
        var namePtr: UnsafePointer<CChar>?
        guard let sz = popNum(sc), CGPDFScannerPopName(sc, &namePtr), let namePtr, let s = stateOf(info) else { return }
        s.curFontSize = max(1, abs(sz)); s.curFontIsMath = s.scopes.last?.mathFonts.contains(String(cString: namePtr)) == true
    }
    on("Tm") { sc, info in if let m = popMatrix(sc), let s = stateOf(info) { s.tm = m; s.tlm = m } }
    on("Td") { sc, info in if let p = popPoint(sc), let s = stateOf(info) { s.moveLine(p.x, p.y) } }
    on("TD") { sc, info in if let p = popPoint(sc), let s = stateOf(info) { s.textLeading = -p.y; s.moveLine(p.x, p.y) } }
    on("TL") { sc, info in if let v = popNum(sc), let s = stateOf(info) { s.textLeading = v } }
    on("T*") { _, info in if let s = stateOf(info) { s.moveLine(0, -s.textLeading) } }
    for op in ["Tj", "TJ"] { on(op) { _, info in stateOf(info)?.recordMathText() } }
    for op in ["'", "\""] { on(op) { _, info in if let s = stateOf(info) { s.moveLine(0, -s.textLeading); s.recordMathText() } } }
    on("re") { sc, info in
        guard let h = popNum(sc), let w = popNum(sc), let y = popNum(sc), let x = popNum(sc), let s = stateOf(info), s.pendingRects.count < maxInspectedRuleRects * 2 else { return }
        s.pendingRects.append(CGRect(x: x, y: y, width: w, height: h).standardized.applying(s.ctm))
    }
    on("m") { sc, info in if let p = popPoint(sc), let s = stateOf(info) { let tp = p.applying(s.ctm); s.currentPoint = tp; s.subpathStart = tp } }
    on("l") { sc, info in if let p = popPoint(sc), let s = stateOf(info) { s.addSegment(to: p.applying(s.ctm)) } }
    on("h") { _, info in if let s = stateOf(info), let start = s.subpathStart { s.addSegment(to: start) } }
    on("c") { sc, info in guard let p3 = popPoint(sc), popPoint(sc) != nil, popPoint(sc) != nil, let s = stateOf(info) else { return }; s.curveCount &+= 1; s.currentPoint = p3.applying(s.ctm) }
    for op in ["v", "y"] { on(op) { sc, info in guard let p3 = popPoint(sc), popPoint(sc) != nil, let s = stateOf(info) else { return }; s.curveCount &+= 1; s.currentPoint = p3.applying(s.ctm) } }
    for op in ["S", "s", "f", "F", "f*", "B", "b", "B*", "b*"] { on(op) { _, info in stateOf(info)?.flushPath(paint: true) } }
    on("n") { _, info in stateOf(info)?.flushPath(paint: false) }
    on("Do") { sc, info in
        var namePtr: UnsafePointer<CChar>?, subtypePtr: UnsafePointer<CChar>?, xobjDict: CGPDFDictionaryRef?, xobjStream: CGPDFStreamRef?
        guard CGPDFScannerPopName(sc, &namePtr), let namePtr, let s = stateOf(info), let res = s.scopes.last?.res,
              CGPDFDictionaryGetDictionary(res, "XObject", &xobjDict), let xobjs = xobjDict, CGPDFDictionaryGetStream(xobjs, namePtr, &xobjStream), let stream = xobjStream,
              let dict = CGPDFStreamGetDictionary(stream), CGPDFDictionaryGetName(dict, "Subtype", &subtypePtr), let subtypePtr else { return }
        let subtype = String(cString: subtypePtr)
        if subtype == "Image" { s.recordRect(CGRect(x: 0, y: 0, width: 1, height: 1).applying(s.ctm), into: &s.imageRects, limit: maxInspectedImageRects, expandThin: false, skipFullBg: false) }
        else if subtype == "Form", s.formDepth < maxFormDepth, s.formVisits < maxFormVisits { scanFormXObject(stream, dict: dict, scanner: sc, state: s, info: info) }
    }
    return t
}
@_cdecl("folio_pdf_inspect_page_json")
public func folio_pdf_inspect_page_json(_ handle: RawPtr, _ pageIdx: Int32, _ outLen: I32Ptr) -> UnsafeMutablePointer<UInt8>? {
    withPdfPage(handle, pageIdx) { page in
        guard let sz = effectivePageSize(page) else { return nil }
        let box = page.bounds(for: .mediaBox), rot = sz.rotation
        var rootRes: CGPDFDictionaryRef?
        if let pd = page.pageRef?.dictionary { CGPDFDictionaryGetDictionary(pd, "Resources", &rootRes) }
        let state = PdfInspectState(box: box, rotation: rot, rootResources: rootRes)
        if let cgPage = page.pageRef, let table = scanOperatorTable() {
            state.table = table
            let content = CGPDFContentStreamCreateWithPage(cgPage), scanner = CGPDFScannerCreate(content, table, Unmanaged.passUnretained(state).toOpaque())
            CGPDFScannerScan(scanner); CGPDFScannerRelease(scanner); CGPDFContentStreamRelease(content); state.table = nil; CGPDFOperatorTableRelease(table)
        }
        let lines = (extractLines(page, box: box, rotation: rot) ?? []).map { item -> FolioInspectedLine in
            let r = item.rect, pt = (r.3 - r.1) * Float(sz.height)
            let isMath = state.mathTextRects.contains { m in r.0 <= m.2 + 0.002 && m.0 <= r.2 + 0.002 && r.1 <= m.3 + 0.002 && m.1 <= r.3 + 0.002 }
            return FolioInspectedLine(text: item.text, x0: r.0, y0: r.1, x1: r.2, y1: r.3, font_size: pt.isFinite ? max(0, pt) : 0, is_bold: false, has_math_font: isMath)
        }
        return encodeJsonCopy(FolioInspectedPage(lines: lines, image_rects: state.imageRects, vector_rule_rects: state.ruleRects, vector_curve_count: state.curveCount), outLen: outLen)
    }
}

// MARK: - Apple Vision ANE OCR

private enum VisionInput { case data(Data), cgImage(CGImage) }
private final class SendableBox<T>: @unchecked Sendable { var value: T; init(_ v: T) { value = v } }
private func visionRectToTopLeft(_ r: CGRect) -> NormRect? {
    guard r.minX.isFinite, r.maxX.isFinite, r.minY.isFinite, r.maxY.isFinite else { return nil }
    let (x0, x1) = (max(0, min(1, Float(r.minX))), max(0, min(1, Float(r.maxX)))), (y0, y1) = (max(0, min(1, Float(1.0 - r.maxY))), max(0, min(1, Float(1.0 - r.minY))))
    return (x1 > x0 && y1 > y0) ? (x0, y0, x1, y1) : nil
}
private func rectIoA(_ a: NormRect, _ b: NormRect) -> Float {
    let area = max(0, a.2 - a.0) * max(0, a.3 - a.1)
    return area > 1e-6 ? (max(0, min(a.2, b.2) - max(a.0, b.0)) * max(0, min(a.3, b.3) - max(a.1, b.1))) / area : 0
}
private func summarizeVisionResult(usedDocumentsApi: Bool, blocks: [FolioVisionBlock], tables: [FolioVisionTable]) -> FolioVisionResult {
    let mn = blocks.map(\.conf).min() ?? 0, avg = blocks.isEmpty ? 0 : blocks.reduce(0) { $0 + $1.conf } / Float(blocks.count)
    let minLong = blocks.filter { $0.text.filter { !$0.isWhitespace }.count >= 6 }.map(\.conf).min() ?? 0
    return FolioVisionResult(used_documents_api: usedDocumentsApi, tables_count: UInt32(tables.count), avg_conf: avg, min_conf: mn, min_long_conf: minLong, blocks: blocks, tables: tables)
}
private func runVisionLegacy(_ input: VisionInput) -> FolioVisionResult? {
    let req = VNRecognizeTextRequest()
    req.recognitionLevel = .accurate; req.usesLanguageCorrection = true; req.automaticallyDetectsLanguage = true; req.recognitionLanguages = ["en-US", "zh-Hans"]
    let handler = switch input { case .data(let d): VNImageRequestHandler(data: d, options: [:]); case .cgImage(let i): VNImageRequestHandler(cgImage: i, options: [:]) }
    guard (try? handler.perform([req])) != nil else { return nil }
    let blocks: [FolioVisionBlock] = (req.results ?? []).compactMap { obs in
        guard let cand = obs.topCandidates(1).first, let r = visionRectToTopLeft(obs.boundingBox) else { return nil }
        let text = cand.string.trimmingCharacters(in: .whitespacesAndNewlines)
        return text.isEmpty ? nil : FolioVisionBlock(kind: "line", text: text, x0: r.0, y0: r.1, x1: r.2, y1: r.3, conf: cand.confidence)
    }
    return summarizeVisionResult(usedDocumentsApi: false, blocks: blocks, tables: [])
}

private let visionInitQueue = DispatchQueue(label: "com.folio-mac.vision-init")
private var visionWarmedUp = false
private let visionTimeoutSeconds: Int = 45

private func ensureVisionSerializedColdCompile() {
    visionInitQueue.sync {
        guard !visionWarmedUp else { return }
        if !folioRunVisionWarmupOnce() {
            // Best-effort second probe if ANE compiler timed out mid-init.
            _ = folioRunVisionWarmupOnce()
        }
        visionWarmedUp = true
    }
}

private func folioRunVisionWarmupOnce() -> Bool {
    guard let ctx = CGContext(data: nil, width: 64, height: 64, bitsPerComponent: 8, bytesPerRow: 256,
                              space: CGColorSpaceCreateDeviceRGB(), bitmapInfo: CGImageAlphaInfo.noneSkipLast.rawValue) else { return false }
    if let p = ctx.data { memset(p, 255, ctx.bytesPerRow * 64) }
    guard let img = ctx.makeImage() else { return false }
    #if compiler(>=6.2)
    if #available(macOS 26.0, *) { return runVisionDocuments(.cgImage(img), timeoutSeconds: visionTimeoutSeconds) != nil }
    #endif
    return runVisionLegacy(.cgImage(img)) != nil
}

#if compiler(>=6.2)
@available(macOS 26.0, *)
private func docTextConf(_ text: DocumentObservation.Container.Text, fallback: Float) -> Float {
    let lcs = text.lines.compactMap { $0.topCandidates(1).first?.confidence }
    return max(0, min(1, lcs.isEmpty ? (fallback > 0 ? fallback : 0.9) : lcs.reduce(0, +) / Float(lcs.count)))
}
@available(macOS 26.0, *)
private func runVisionDocuments(_ input: VisionInput, timeoutSeconds: Int = visionTimeoutSeconds) -> FolioVisionResult? {
    let inputBox = SendableBox(input), resultBox = SendableBox<FolioVisionResult?>(nil), sem = DispatchSemaphore(value: 0)
    Task.detached(priority: .userInitiated) {
        defer { sem.signal() }
        var req = RecognizeDocumentsRequest()
        req.textRecognitionOptions.automaticallyDetectLanguage = true; req.textRecognitionOptions.useLanguageCorrection = true
        guard let observations = try? await { switch inputBox.value { case .data(let d): try await req.perform(on: d); case .cgImage(let i): try await req.perform(on: i) } }() else { return }
        var blocks: [FolioVisionBlock] = [], tables: [FolioVisionTable] = [], skipRects: [NormRect] = []
        for obs in observations {
            var tableRects: [NormRect] = []
            for tbl in obs.document.tables {
                guard let r = visionRectToTopLeft(tbl.boundingRegion.boundingBox.cgRect) else { continue }
                let rows = tbl.rows.map { row in
                    row.map { FolioVisionTableCell(text: $0.content.text.transcript.trimmingCharacters(in: .whitespacesAndNewlines),
                                                   row_span: UInt32(max(1, $0.rowRange.count)), col_span: UInt32(max(1, $0.columnRange.count))) }
                }
                if !rows.isEmpty { tables.append(FolioVisionTable(x0: r.0, y0: r.1, x1: r.2, y1: r.3, rows: rows)); tableRects.append(r); skipRects.append(r) }
            }
            func push(_ kind: String, _ raw: String, _ node: DocumentObservation.Container.Text, _ box: CGRect, _ skip: [NormRect], recordSkip: Bool) {
                let t = raw.trimmingCharacters(in: .whitespacesAndNewlines)
                guard !t.isEmpty, let r = visionRectToTopLeft(box), !skip.contains(where: { rectIoA(r, $0) >= 0.65 }) else { return }
                blocks.append(FolioVisionBlock(kind: kind, text: t, x0: r.0, y0: r.1, x1: r.2, y1: r.3, conf: docTextConf(node, fallback: obs.confidence)))
                if recordSkip { skipRects.append(r) }
            }
            if let title = obs.document.title { push("title", title.transcript, title, title.boundingRegion.boundingBox.cgRect, tableRects, recordSkip: true) }
            for item in obs.document.lists.flatMap(\.items) {
                let mk = item.markerString.trimmingCharacters(in: .whitespacesAndNewlines), body = item.content.text.transcript.trimmingCharacters(in: .whitespacesAndNewlines)
                let text = mk.isEmpty ? body : (body.isEmpty ? mk : "\(mk) \(body)")
                push("list_item", text, item.content.text, item.content.boundingRegion.boundingBox.cgRect, tableRects, recordSkip: true)
            }
            for para in obs.document.paragraphs { push("paragraph", para.transcript, para, para.boundingRegion.boundingBox.cgRect, skipRects, recordSkip: false) }
        }
        resultBox.value = summarizeVisionResult(usedDocumentsApi: true, blocks: blocks, tables: tables)
    }
    return sem.wait(timeout: .now() + .seconds(timeoutSeconds)) == .timedOut ? nil : resultBox.value
}
#endif

private func runVisionOcr(_ input: VisionInput) -> FolioVisionResult? {
    ensureVisionSerializedColdCompile()
    #if compiler(>=6.2)
    if #available(macOS 26.0, *) { return runVisionDocuments(input) }
    #endif
    return runVisionLegacy(input)
}
@_cdecl("folio_vision_warmup")
public func folio_vision_warmup() {
    autoreleasepool { ensureVisionSerializedColdCompile() }
}
@_cdecl("folio_vision_ocr_image_json")
public func folio_vision_ocr_image_json(_ bytes: UnsafePointer<UInt8>?, _ len: Int32, _ ol: I32Ptr) -> UnsafeMutablePointer<UInt8>? {
    autoreleasepool { (bytes != nil && len > 0) ? runVisionOcr(.data(Data(bytes: bytes!, count: Int(len)))).flatMap { encodeJsonCopy($0, outLen: ol) } : nil }
}
@_cdecl("folio_pdf_vision_ocr_json")
public func folio_pdf_vision_ocr_json(_ h: RawPtr, _ p: Int32, _ dpi: Float, _ maxEdgePx: Int32, _ ol: I32Ptr) -> UnsafeMutablePointer<UInt8>? {
    withPdfPage(h, p) { page in
        renderPdfRegionToImage(page, nx: 0, ny: 0, nw: 1, nh: 1, dpi: dpi, maxEdgePx: maxEdgePx)
            .flatMap { runVisionOcr(.cgImage($0.image)) }.flatMap { encodeJsonCopy($0, outLen: ol) }
    }
}
@_cdecl("folio_pdf_extract_line_rects_json")
public func folio_pdf_extract_line_rects_json(_ h: RawPtr, _ p: Int32, _ ol: I32Ptr) -> UnsafeMutablePointer<UInt8>? {
    withPdfPage(h, p) { page in
        extractLines(page, box: page.bounds(for: .mediaBox), rotation: page.rotation)
            .flatMap { encodeJsonCopy($0.map { FolioLineRect(text: $0.text, x0: $0.rect.0, y0: $0.rect.1, x1: $0.rect.2, y1: $0.rect.3) }, outLen: ol) }
    }
}
private func walkOutline(_ node: PDFOutline, doc: PDFDocument, level: Int, visited: inout Set<ObjectIdentifier>) -> FolioTocItem? {
    guard level <= 32, visited.insert(ObjectIdentifier(node)).inserted else { return nil }
    let pageIdx = node.destination?.page.map { doc.index(for: $0) }.flatMap { $0 == NSNotFound ? nil : $0 }
    let children = (0..<node.numberOfChildren).compactMap { node.child(at: $0) }.compactMap { walkOutline($0, doc: doc, level: level + 1, visited: &visited) }
    return FolioTocItem(title: node.label ?? "", page_idx: pageIdx, level: level, children: children)
}
@_cdecl("folio_pdf_extract_toc_json")
public func folio_pdf_extract_toc_json(_ h: RawPtr, _ ol: I32Ptr) -> UnsafeMutablePointer<UInt8>? {
    withPdfDoc(h) { doc in
        var visited = Set<ObjectIdentifier>()
        let items = doc.outlineRoot.map { root in (0..<root.numberOfChildren).compactMap { root.child(at: $0) }.compactMap { walkOutline($0, doc: doc, level: 0, visited: &visited) } } ?? []
        return encodeJsonCopy(items, outLen: ol)
    }
}
@_cdecl("folio_pdf_free_buffer")
public func folio_pdf_free_buffer(_ ptr: RawPtr, _ len: Int32) { if let ptr, len > 0 { ptr.deallocate() } }

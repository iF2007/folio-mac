import Foundation
import CoreGraphics
import ImageIO
import PDFKit
import Vision

private final class FolioPdfDoc { let document: PDFDocument; init(_ d: PDFDocument) { document = d } }
private struct FolioLineRect: Encodable { let text: String; let x0, y0, x1, y1: Float }
private struct FolioTocItem: Encodable { let title: String; let page_idx: Int?; let level: Int; let children: [FolioTocItem] }
private struct FolioInspectedLine: Encodable { let text: String; let x0, y0, x1, y1, font_size: Float; let is_bold, has_math_font: Bool }
private struct FolioInspectedPage: Encodable { let lines: [FolioInspectedLine]; let image_rects, vector_rule_rects: [[Float]]; let vector_curve_count: UInt32 }
private struct FolioVisionBlock: Encodable { let kind, text: String; let x0, y0, x1, y1, conf: Float }
private struct FolioVisionResult: Encodable { let used_documents_api: Bool; let tables_count: UInt32; let avg_conf, min_conf: Float; let blocks: [FolioVisionBlock] }
private enum RenderMode { case tile(scale: Float), image(dpi: Float, maxEdgePx: Int32) }
private struct RenderedRegion { let buffer: UnsafeMutablePointer<UInt8>; let ctx: CGContext; let width, height, byteCount: Int }

private func withPdfDoc<T>(_ handle: UnsafeMutableRawPointer?, _ body: (PDFDocument) -> T?) -> T? {
    autoreleasepool { handle.flatMap { body(Unmanaged<FolioPdfDoc>.fromOpaque($0).takeUnretainedValue().document) } }
}

private func withPdfPage<T>(_ handle: UnsafeMutableRawPointer?, _ pageIdx: Int32, _ body: (PDFPage) -> T?) -> T? {
    withPdfDoc(handle) { pageIdx >= 0 ? $0.page(at: Int(pageIdx)).flatMap(body) : nil }
}

private func effectivePageSize(_ page: PDFPage) -> (width: Double, height: Double, rotation: Int)? {
    let box = page.bounds(for: .mediaBox), rot = ((page.rotation % 360) + 360) % 360
    let swaps = rot == 90 || rot == 270
    let w = swaps ? Double(box.height) : Double(box.width), h = swaps ? Double(box.width) : Double(box.height)
    return (w.isFinite && h.isFinite) ? (w, h, rot) : nil
}

private func encodeJpeg(_ image: CGImage, quality: Float) -> Data? {
    guard let data = CFDataCreateMutable(nil, 0),
          let dest = CGImageDestinationCreateWithData(data, "public.jpeg" as CFString, 1, nil) else { return nil }
    CGImageDestinationAddImage(dest, image, [kCGImageDestinationLossyCompressionQuality: max(0.1, min(1.0, Double(quality)))] as CFDictionary)
    return CGImageDestinationFinalize(dest) ? data as Data : nil
}

private func allocCopy(_ bytes: Data, outLen: UnsafeMutablePointer<Int32>?) -> UnsafeMutablePointer<UInt8>? {
    guard !bytes.isEmpty, bytes.count <= Int(Int32.max) else { return nil }
    let ptr = UnsafeMutablePointer<UInt8>.allocate(capacity: bytes.count)
    bytes.copyBytes(to: ptr, count: bytes.count)
    outLen?.pointee = Int32(bytes.count)
    return ptr
}

private func encodeJsonCopy<T: Encodable>(_ value: T, outLen: UnsafeMutablePointer<Int32>?) -> UnsafeMutablePointer<UInt8>? {
    (try? JSONEncoder().encode(value)).flatMap { allocCopy($0, outLen: outLen) }
}

private func renderPdfRegion(_ page: PDFPage, nx: Float, ny: Float, nw: Float, nh: Float, mode: RenderMode) -> RenderedRegion? {
    guard nx.isFinite, ny.isFinite, nw.isFinite, nh.isFinite,
          nx >= 0, ny >= 0, nw > 0, nh > 0, nx + nw <= 1.0001, ny + nh <= 1.0001,
          let sz = effectivePageSize(page), sz.width > 0, sz.height > 0 else { return nil }

    let scale, rawW, rawH, maxEdge: Double
    let bitmapInfo: UInt32
    let highQuality: Bool
    switch mode {
    case .tile(let tileScale):
        guard tileScale.isFinite, tileScale >= 0.25, tileScale <= 4.0 else { return nil }
        (scale, maxEdge, bitmapInfo, highQuality) = (Double(tileScale), 2048, CGImageAlphaInfo.premultipliedLast.rawValue, false)
        (rawW, rawH) = (ceil(sz.width * Double(nw) * scale), ceil(sz.height * Double(nh) * scale))
    case .image(let dpi, let maxEdgePx):
        let rw = sz.width * Double(nw), rh = sz.height * Double(nh)
        guard dpi.isFinite, sz.width <= 100_000, sz.height <= 100_000, rw.isFinite, rh.isFinite, rw > 0, rh > 0 else { return nil }
        maxEdge = Double(max(64, min(2048, Int(maxEdgePx))))
        var s = Double(max(72.0, min(300.0, dpi))) / 72.0
        let maxRaw = max(rw, rh) * s
        guard maxRaw.isFinite, maxRaw > 0 else { return nil }
        if maxRaw > maxEdge { s = maxEdge / max(rw, rh) }
        (scale, bitmapInfo, highQuality) = (s, CGImageAlphaInfo.noneSkipLast.rawValue, true)
        (rawW, rawH) = (min(maxEdge, ceil(rw * s)), min(maxEdge, ceil(rh * s)))
    }

    guard rawW.isFinite, rawH.isFinite, rawW >= 1, rawH >= 1, rawW <= maxEdge, rawH <= maxEdge else { return nil }
    let pxW = Int(rawW), pxH = Int(rawH), byteCount = pxW * pxH * 4
    let originX = Double(nx) * sz.width, originY = Double(1.0 - ny - nh) * sz.height
    guard byteCount <= 16 * 1024 * 1024, originX.isFinite, originY.isFinite else { return nil }

    let buffer = UnsafeMutablePointer<UInt8>.allocate(capacity: byteCount)
    buffer.initialize(repeating: 255, count: byteCount)
    guard let ctx = CGContext(
        data: buffer, width: pxW, height: pxH, bitsPerComponent: 8, bytesPerRow: pxW * 4,
        space: CGColorSpaceCreateDeviceRGB(), bitmapInfo: bitmapInfo
    ) else { buffer.deallocate(); return nil }
    if highQuality { ctx.interpolationQuality = .high }
    ctx.scaleBy(x: CGFloat(scale), y: CGFloat(scale))
    ctx.translateBy(x: -CGFloat(originX), y: -CGFloat(originY))
    page.draw(with: .mediaBox, to: ctx)
    return RenderedRegion(buffer: buffer, ctx: ctx, width: pxW, height: pxH, byteCount: byteCount)
}

private func renderPdfRegionToImage(
    _ page: PDFPage, nx: Float, ny: Float, nw: Float, nh: Float, dpi: Float, maxEdgePx: Int32
) -> (image: CGImage, buffer: UnsafeMutablePointer<UInt8>, width: Int, height: Int)? {
    guard let r = renderPdfRegion(page, nx: nx, ny: ny, nw: nw, nh: nh, mode: .image(dpi: dpi, maxEdgePx: maxEdgePx)) else { return nil }
    guard let img = r.ctx.makeImage() else { r.buffer.deallocate(); return nil }
    return (img, r.buffer, r.width, r.height)
}

/// Adaptive margin crop on RGBX (`noneSkipLast`): threshold 18 (bg>=230) else 15, 16 px pad, >= 15% saved area, >= 64x64 result.
private func detectMarginCropRgbx(
    _ buffer: UnsafePointer<UInt8>, width w: Int, height h: Int, padPx: Int = 16, minSaveRatio: Double = 0.15
) -> (x: Int, y: Int, w: Int, h: Int)? {
    guard w >= 128, h >= 128 else { return nil }
    let stride = w * 4
    @inline(__always) func luma(_ off: Int) -> Int { (299 * Int(buffer[off]) + 587 * Int(buffer[off + 1]) + 114 * Int(buffer[off + 2]) + 500) / 1000 }
    var hist = [UInt32](repeating: 0, count: 256), cnt: UInt32 = 0
    for x in 0..<w { hist[luma(x * 4)] &+= 1; hist[luma((h - 1) * stride + x * 4)] &+= 1; cnt &+= 2 }
    if h > 2 { for y in 1..<(h - 1) { let row = y * stride; hist[luma(row)] &+= 1; hist[luma(row + (w - 1) * 4)] &+= 1; cnt &+= 2 } }
    var acc: UInt32 = 0, bg = 255
    for v in 0..<256 { acc &+= hist[v]; if acc >= cnt / 2 { bg = v; break } }
    let thresh = bg >= 230 ? 18 : 15, minRowInk = max(2, w / 500), minColInk = max(2, h / 500)

    var y0 = -1, y1 = 0
    for y in 0..<h {
        let row = y * stride; var rowInk = 0
        for x in 0..<w where abs(luma(row + x * 4) - bg) > thresh { rowInk &+= 1 }
        if rowInk > minRowInk { if y0 < 0 { y0 = y }; y1 = y + 1 }
    }
    guard y0 >= 0 else { return nil }
    var colSums = [Int](repeating: 0, count: w)
    for y in y0..<y1 { let row = y * stride; for x in 0..<w where abs(luma(row + x * 4) - bg) > thresh { colSums[x] &+= 1 } }
    guard let x0 = colSums.firstIndex(where: { $0 > minColInk }), let x1Inc = colSums.lastIndex(where: { $0 > minColInk }) else { return nil }
    let cx0 = max(0, x0 - padPx), cy0 = max(0, y0 - padPx)
    let cw = min(w, x1Inc + 1 + padPx) - cx0, ch = min(h, y1 + padPx) - cy0
    return (cw >= 64 && ch >= 64 && 1.0 - (Double(cw * ch) / Double(w * h)) >= minSaveRatio) ? (cx0, cy0, cw, ch) : nil
}

private func normalizeRect(_ rect: CGRect, box: CGRect, rotation: Int) -> (Float, Float, Float, Float)? {
    guard box.origin.x.isFinite, box.origin.y.isFinite, box.width.isFinite, box.height.isFinite,
          rect.minX.isFinite, rect.maxX.isFinite, rect.minY.isFinite, rect.maxY.isFinite,
          box.width > 0, box.height > 0, rect.width > 0, rect.height > 0 else { return nil }
    let ux0 = Float((rect.minX - box.origin.x) / box.width), ux1 = Float((rect.maxX - box.origin.x) / box.width)
    let uy0 = Float(1.0 - (rect.maxY - box.origin.y) / box.height), uy1 = Float(1.0 - (rect.minY - box.origin.y) / box.height)
    guard ux0.isFinite, ux1.isFinite, uy0.isFinite, uy1.isFinite else { return nil }
    let c: (Float, Float, Float, Float)
    switch ((rotation % 360) + 360) % 360 {
    case 90: c = (1 - uy1, ux0, 1 - uy0, ux1)
    case 180: c = (1 - ux1, 1 - uy1, 1 - ux0, 1 - uy0)
    case 270: c = (uy0, 1 - ux1, uy1, 1 - ux0)
    default: c = (ux0, uy0, ux1, uy1)
    }
    let (x0, y0, x1, y1) = (max(0, min(1, c.0)), max(0, min(1, c.1)), max(0, min(1, c.2)), max(0, min(1, c.3)))
    return (x1 > x0 && y1 > y0) ? (x0, y0, x1, y1) : nil
}

// Avoid `sel.attributedString` (triggers macOS 27 NSLog spam and ~60ms overhead).
private func extractLines(_ page: PDFPage, box: CGRect, rotation: Int) -> [(text: String, rect: (Float, Float, Float, Float))]? {
    page.selection(for: box)?.selectionsByLine().compactMap { sel in
        let text = sel.string?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
        return (!text.isEmpty ? normalizeRect(sel.bounds(for: page), box: box, rotation: rotation) : nil).map { (text, $0) }
    }
}

private func encodeJpegRegion(
    _ handle: UnsafeMutableRawPointer?, _ pageIdx: Int32,
    nx: Float, ny: Float, nw: Float, nh: Float, dpi: Float, maxEdgePx: Int32, quality: Float, autoCrop: Bool,
    _ outW: UnsafeMutablePointer<Int32>?, _ outH: UnsafeMutablePointer<Int32>?,
    _ cx0: UnsafeMutablePointer<Float>?, _ cy0: UnsafeMutablePointer<Float>?,
    _ cx1: UnsafeMutablePointer<Float>?, _ cy1: UnsafeMutablePointer<Float>?,
    _ outLen: UnsafeMutablePointer<Int32>?
) -> UnsafeMutablePointer<UInt8>? {
    withPdfPage(handle, pageIdx) { page in
        guard quality.isFinite, let r = renderPdfRegionToImage(page, nx: nx, ny: ny, nw: nw, nh: nh, dpi: dpi, maxEdgePx: maxEdgePx) else { return nil }
        defer { r.buffer.deallocate() }
        var image = r.image, finalW = r.width, finalH = r.height
        var cropRect: (Float, Float, Float, Float) = (0, 0, 1, 1)
        if autoCrop, let c = detectMarginCropRgbx(r.buffer, width: r.width, height: r.height),
           let cropped = r.image.cropping(to: CGRect(x: c.x, y: c.y, width: c.w, height: c.h)) {
            (image, finalW, finalH) = (cropped, c.w, c.h)
            cropRect = (Float(c.x) / Float(r.width), Float(c.y) / Float(r.height), Float(c.x + c.w) / Float(r.width), Float(c.y + c.h) / Float(r.height))
        }
        guard let data = encodeJpeg(image, quality: quality), let ptr = allocCopy(data, outLen: outLen) else { return nil }
        outW?.pointee = Int32(finalW); outH?.pointee = Int32(finalH)
        cx0?.pointee = cropRect.0; cy0?.pointee = cropRect.1; cx1?.pointee = cropRect.2; cy1?.pointee = cropRect.3
        return ptr
    }
}

@_cdecl("folio_pdf_open")
public func folio_pdf_open(_ pathUtf8: UnsafePointer<CChar>?) -> UnsafeMutableRawPointer? {
    autoreleasepool { guard let p = pathUtf8, let s = String(validatingCString: p), let d = PDFDocument(url: URL(fileURLWithPath: s)) else { return nil }; return Unmanaged.passRetained(FolioPdfDoc(d)).toOpaque() }
}
@_cdecl("folio_pdf_close")
public func folio_pdf_close(_ handle: UnsafeMutableRawPointer?) { autoreleasepool { if let handle { Unmanaged<FolioPdfDoc>.fromOpaque(handle).release() } } }
@_cdecl("folio_pdf_page_count")
public func folio_pdf_page_count(_ handle: UnsafeMutableRawPointer?) -> Int32 { withPdfDoc(handle) { Int32($0.pageCount) } ?? -1 }

@_cdecl("folio_pdf_page_info")
public func folio_pdf_page_info(
    _ handle: UnsafeMutableRawPointer?, _ pageIdx: Int32,
    _ outW: UnsafeMutablePointer<Float>?, _ outH: UnsafeMutablePointer<Float>?, _ outRot: UnsafeMutablePointer<Int32>?
) -> Int32 {
    withPdfPage(handle, pageIdx) { page in
        guard let sz = effectivePageSize(page) else { return -1 }
        outW?.pointee = Float(sz.width); outH?.pointee = Float(sz.height); outRot?.pointee = Int32(sz.rotation)
        return 0
    } ?? -1
}

@_cdecl("folio_pdf_render_tile")
public func folio_pdf_render_tile(
    _ handle: UnsafeMutableRawPointer?, _ pageIdx: Int32,
    _ nx: Float, _ ny: Float, _ nw: Float, _ nh: Float, _ scale: Float,
    _ outW: UnsafeMutablePointer<Int32>?, _ outH: UnsafeMutablePointer<Int32>?, _ outLen: UnsafeMutablePointer<Int32>?
) -> UnsafeMutablePointer<UInt8>? {
    withPdfPage(handle, pageIdx) { page in
        guard let r = renderPdfRegion(page, nx: nx, ny: ny, nw: nw, nh: nh, mode: .tile(scale: scale)) else { return nil }
        outW?.pointee = Int32(r.width); outH?.pointee = Int32(r.height); outLen?.pointee = Int32(r.byteCount)
        return r.buffer
    }
}

@_cdecl("folio_pdf_render_page_cropped_jpeg")
public func folio_pdf_render_page_cropped_jpeg(
    _ handle: UnsafeMutableRawPointer?, _ pageIdx: Int32,
    _ dpi: Float, _ maxEdgePx: Int32, _ quality: Float, _ autoCrop: Int32,
    _ outW: UnsafeMutablePointer<Int32>?, _ outH: UnsafeMutablePointer<Int32>?,
    _ outCropX0: UnsafeMutablePointer<Float>?, _ outCropY0: UnsafeMutablePointer<Float>?,
    _ outCropX1: UnsafeMutablePointer<Float>?, _ outCropY1: UnsafeMutablePointer<Float>?,
    _ outLen: UnsafeMutablePointer<Int32>?
) -> UnsafeMutablePointer<UInt8>? {
    encodeJpegRegion(handle, pageIdx, nx: 0, ny: 0, nw: 1, nh: 1, dpi: dpi, maxEdgePx: maxEdgePx, quality: quality, autoCrop: autoCrop != 0,
                     outW, outH, outCropX0, outCropY0, outCropX1, outCropY1, outLen)
}

@_cdecl("folio_pdf_render_region_jpeg")
public func folio_pdf_render_region_jpeg(
    _ handle: UnsafeMutableRawPointer?, _ pageIdx: Int32,
    _ nx: Float, _ ny: Float, _ nw: Float, _ nh: Float,
    _ dpi: Float, _ maxEdgePx: Int32, _ quality: Float,
    _ outW: UnsafeMutablePointer<Int32>?, _ outH: UnsafeMutablePointer<Int32>?, _ outLen: UnsafeMutablePointer<Int32>?
) -> UnsafeMutablePointer<UInt8>? {
    encodeJpegRegion(handle, pageIdx, nx: nx, ny: ny, nw: nw, nh: nh, dpi: dpi, maxEdgePx: maxEdgePx, quality: quality, autoCrop: false,
                     outW, outH, nil, nil, nil, nil, outLen)
}

@_cdecl("folio_pdf_render_page_jpeg")
public func folio_pdf_render_page_jpeg(
    _ handle: UnsafeMutableRawPointer?, _ pageIdx: Int32,
    _ dpi: Float, _ maxEdgePx: Int32, _ quality: Float,
    _ outW: UnsafeMutablePointer<Int32>?, _ outH: UnsafeMutablePointer<Int32>?, _ outLen: UnsafeMutablePointer<Int32>?
) -> UnsafeMutablePointer<UInt8>? {
    encodeJpegRegion(handle, pageIdx, nx: 0, ny: 0, nw: 1, nh: 1, dpi: dpi, maxEdgePx: maxEdgePx, quality: quality, autoCrop: false,
                     outW, outH, nil, nil, nil, nil, outLen)
}

// MARK: - Fast Native Page Inspector

private let mathFontTokens = ["cmmi", "cmsy", "cmex", "math", "symbol", "mtextra", "stix", "euler", "msam", "msbm", "cambriamath"]
private let maxInspectedImageRects = 256, maxInspectedRuleRects = 512
private let maxFormRecursionDepth = 4, maxFormVisits = 64

private func nameMatchesMathFont(_ dict: CGPDFDictionaryRef, _ key: String) -> Bool {
    var ptr: UnsafePointer<CChar>?
    guard CGPDFDictionaryGetName(dict, key, &ptr), let ptr else { return false }
    let lower = String(cString: ptr).lowercased()
    return mathFontTokens.contains(where: { lower.contains($0) })
}

private func dictHasMathFont(_ resources: CGPDFDictionaryRef?) -> Bool {
    var fontsDict: CGPDFDictionaryRef?, found = false
    guard let resources, CGPDFDictionaryGetDictionary(resources, "Font", &fontsDict), let fonts = fontsDict else { return false }
    CGPDFDictionaryApplyBlock(fonts, { _, obj, _ in
        var fd: CGPDFDictionaryRef?, dd: CGPDFDictionaryRef?
        guard !found, CGPDFObjectGetValue(obj, .dictionary, &fd), let fd else { return !found }
        if nameMatchesMathFont(fd, "BaseFont") || (CGPDFDictionaryGetDictionary(fd, "FontDescriptor", &dd) && dd.map { nameMatchesMathFont($0, "FontName") } == true) {
            found = true; return false
        }
        return true
    }, nil)
    return found
}

private final class PdfInspectState {
    let box: CGRect; let rotation: Int
    var ctm: CGAffineTransform = .identity; var ctmStack: [CGAffineTransform] = []
    var resourcesStack: [CGPDFDictionaryRef?]
    var pendingRects: [CGRect] = []; var pendingSegments: [(CGPoint, CGPoint)] = []
    var currentPoint: CGPoint?; var subpathStart: CGPoint?
    var imageRects: [[Float]] = []; var ruleRects: [[Float]] = []
    var curveCount: UInt32 = 0; var hasMathFont: Bool; var formDepth = 0; var formVisits = 0
    var table: CGPDFOperatorTableRef?

    init(box: CGRect, rotation: Int, rootResources: CGPDFDictionaryRef?) {
        (self.box, self.rotation, self.resourcesStack, self.hasMathFont) = (box, rotation, [rootResources], dictHasMathFont(rootResources))
    }

    func recordRect(_ raw: CGRect, into target: inout [[Float]], limit: Int, expandThin: Bool, skipFullBg: Bool) {
        guard target.count < limit else { return }
        var r = raw.standardized
        guard r.origin.x.isFinite, r.origin.y.isFinite, r.width.isFinite, r.height.isFinite else { return }
        if expandThin {
            if r.width < 0.5 && r.height < 0.5 { return }
            if r.width < 1.0 && r.height >= 4.0 { r = CGRect(x: r.midX - 0.5, y: r.minY, width: 1.0, height: r.height) }
            else if r.height < 1.0 && r.width >= 4.0 { r = CGRect(x: r.minX, y: r.midY - 0.5, width: r.width, height: 1.0) }
            else if r.width < 1.0 || r.height < 1.0 { return }
        }
        guard let n = normalizeRect(r, box: box, rotation: rotation), !(skipFullBg && (n.2 - n.0) >= 0.90 && (n.3 - n.1) >= 0.90) else { return }
        target.append([n.0, n.1, n.2, n.3])
    }

    func addSegment(to tp: CGPoint) {
        if let prev = currentPoint, pendingSegments.count < maxInspectedRuleRects * 4 { pendingSegments.append((prev, tp)) }
        currentPoint = tp
    }

    func flushPath(paint: Bool) {
        if paint && ruleRects.count < maxInspectedRuleRects {
            for r in pendingRects { recordRect(r, into: &ruleRects, limit: maxInspectedRuleRects, expandThin: true, skipFullBg: true) }
            for (p0, p1) in pendingSegments {
                let dx = abs(p1.x - p0.x), dy = abs(p1.y - p0.y)
                if (dy < 0.5 && dx >= 4.0) || (dx < 0.5 && dy >= 4.0) {
                    recordRect(CGRect(x: min(p0.x, p1.x), y: min(p0.y, p1.y), width: dx, height: dy),
                               into: &ruleRects, limit: maxInspectedRuleRects, expandThin: true, skipFullBg: true)
                }
            }
        }
        pendingRects.removeAll(keepingCapacity: true); pendingSegments.removeAll(keepingCapacity: true)
        currentPoint = nil; subpathStart = nil
    }
}

@inline(__always) private func popNum(_ s: CGPDFScannerRef) -> CGPDFReal? { var v: CGPDFReal = 0; return (CGPDFScannerPopNumber(s, &v) && v.isFinite) ? v : nil }
@inline(__always) private func popPoint(_ s: CGPDFScannerRef) -> CGPoint? { guard let y = popNum(s), let x = popNum(s) else { return nil }; return CGPoint(x: x, y: y) }
@inline(__always) private func stateOf(_ info: UnsafeMutableRawPointer?) -> PdfInspectState? { info.map { Unmanaged<PdfInspectState>.fromOpaque($0).takeUnretainedValue() } }

private func scanFormXObject(_ stream: CGPDFStreamRef, dict: CGPDFDictionaryRef, scanner: CGPDFScannerRef, state s: PdfInspectState, info: UnsafeMutableRawPointer?) {
    s.formVisits += 1; s.formDepth += 1
    let savedCtm = s.ctm, savedStack = s.ctmStack; s.ctmStack = []
    var matrixArr: CGPDFArrayRef?, formRes: CGPDFDictionaryRef?
    if CGPDFDictionaryGetArray(dict, "Matrix", &matrixArr), let arr = matrixArr, CGPDFArrayGetCount(arr) == 6 {
        var v = [CGPDFReal](repeating: 0, count: 6)
        if (0..<6).allSatisfy({ CGPDFArrayGetNumber(arr, $0, &v[$0]) && v[$0].isFinite }) {
            s.ctm = CGAffineTransform(a: v[0], b: v[1], c: v[2], d: v[3], tx: v[4], ty: v[5]).concatenating(s.ctm)
        }
    }
    let pushedRes = CGPDFDictionaryGetDictionary(dict, "Resources", &formRes) && formRes != nil
    if pushedRes { s.resourcesStack.append(formRes); if !s.hasMathFont && dictHasMathFont(formRes) { s.hasMathFont = true } }
    if let subTable = s.table {
        let fc = CGPDFContentStreamCreateWithStream(stream, formRes ?? dict, CGPDFScannerGetContentStream(scanner))
        let fs = CGPDFScannerCreate(fc, subTable, info)
        CGPDFScannerScan(fs); CGPDFScannerRelease(fs); CGPDFContentStreamRelease(fc)
    }
    if pushedRes { s.resourcesStack.removeLast() }
    s.ctm = savedCtm; s.ctmStack = savedStack; s.formDepth -= 1
}

private func scanOperatorTable() -> CGPDFOperatorTableRef? {
    guard let t = CGPDFOperatorTableCreate() else { return nil }
    func on(_ op: String, _ cb: @escaping CGPDFOperatorCallback) { CGPDFOperatorTableSetCallback(t, op, cb) }
    on("q") { _, info in if let s = stateOf(info), s.ctmStack.count < 64 { s.ctmStack.append(s.ctm) } }
    on("Q") { _, info in if let s = stateOf(info), let prev = s.ctmStack.popLast() { s.ctm = prev } }
    on("cm") { sc, info in
        guard let ty = popNum(sc), let tx = popNum(sc), let d = popNum(sc), let c = popNum(sc), let b = popNum(sc), let a = popNum(sc), let s = stateOf(info) else { return }
        s.ctm = CGAffineTransform(a: a, b: b, c: c, d: d, tx: tx, ty: ty).concatenating(s.ctm)
    }
    on("re") { sc, info in
        guard let h = popNum(sc), let w = popNum(sc), let y = popNum(sc), let x = popNum(sc), let s = stateOf(info), s.pendingRects.count < maxInspectedRuleRects * 2 else { return }
        s.pendingRects.append(CGRect(x: x, y: y, width: w, height: h).standardized.applying(s.ctm))
    }
    on("m") { sc, info in guard let p = popPoint(sc), let s = stateOf(info) else { return }; let tp = p.applying(s.ctm); s.currentPoint = tp; s.subpathStart = tp }
    on("l") { sc, info in guard let p = popPoint(sc), let s = stateOf(info) else { return }; s.addSegment(to: p.applying(s.ctm)) }
    on("h") { _, info in guard let s = stateOf(info), let start = s.subpathStart else { return }; s.addSegment(to: start) }
    on("c") { sc, info in guard let p3 = popPoint(sc), popPoint(sc) != nil, popPoint(sc) != nil, let s = stateOf(info) else { return }; s.curveCount &+= 1; s.currentPoint = p3.applying(s.ctm) }
    for op in ["v", "y"] { on(op) { sc, info in guard let p3 = popPoint(sc), popPoint(sc) != nil, let s = stateOf(info) else { return }; s.curveCount &+= 1; s.currentPoint = p3.applying(s.ctm) } }
    for op in ["S", "s", "f", "F", "f*", "B", "b", "B*", "b*"] { on(op) { _, info in stateOf(info)?.flushPath(paint: true) } }
    on("n") { _, info in stateOf(info)?.flushPath(paint: false) }
    on("Do") { sc, info in
        var namePtr: UnsafePointer<CChar>?, subtypePtr: UnsafePointer<CChar>?
        var xobjDict: CGPDFDictionaryRef?, xobjStream: CGPDFStreamRef?
        guard CGPDFScannerPopName(sc, &namePtr), let namePtr, let s = stateOf(info), let res = s.resourcesStack.last ?? nil,
              CGPDFDictionaryGetDictionary(res, "XObject", &xobjDict), let xobjs = xobjDict,
              CGPDFDictionaryGetStream(xobjs, namePtr, &xobjStream), let stream = xobjStream,
              let dict = CGPDFStreamGetDictionary(stream), CGPDFDictionaryGetName(dict, "Subtype", &subtypePtr), let subtypePtr else { return }
        let subtype = String(cString: subtypePtr)
        if subtype == "Image" {
            s.recordRect(CGRect(x: 0, y: 0, width: 1, height: 1).applying(s.ctm), into: &s.imageRects, limit: maxInspectedImageRects, expandThin: false, skipFullBg: false)
        } else if subtype == "Form", s.formDepth < maxFormRecursionDepth, s.formVisits < maxFormVisits {
            scanFormXObject(stream, dict: dict, scanner: sc, state: s, info: info)
        }
    }
    return t
}

@_cdecl("folio_pdf_inspect_page_json")
public func folio_pdf_inspect_page_json(_ handle: UnsafeMutableRawPointer?, _ pageIdx: Int32, _ outLen: UnsafeMutablePointer<Int32>?) -> UnsafeMutablePointer<UInt8>? {
    withPdfPage(handle, pageIdx) { page in
        guard let sz = effectivePageSize(page) else { return nil }
        let box = page.bounds(for: .mediaBox), rot = sz.rotation
        var rootRes: CGPDFDictionaryRef?
        if let pd = page.pageRef?.dictionary { CGPDFDictionaryGetDictionary(pd, "Resources", &rootRes) }
        let state = PdfInspectState(box: box, rotation: rot, rootResources: rootRes)
        if let cgPage = page.pageRef, let table = scanOperatorTable() {
            state.table = table
            let content = CGPDFContentStreamCreateWithPage(cgPage)
            let scanner = CGPDFScannerCreate(content, table, Unmanaged.passUnretained(state).toOpaque())
            CGPDFScannerScan(scanner); CGPDFScannerRelease(scanner); CGPDFContentStreamRelease(content)
            state.table = nil; CGPDFOperatorTableRelease(table)
        }
        let lines = (extractLines(page, box: box, rotation: rot) ?? []).map { item in
            let pt = (item.rect.3 - item.rect.1) * Float(sz.height)
            return FolioInspectedLine(text: item.text, x0: item.rect.0, y0: item.rect.1, x1: item.rect.2, y1: item.rect.3,
                                      font_size: pt.isFinite ? max(0, pt) : 0, is_bold: false, has_math_font: state.hasMathFont)
        }
        return encodeJsonCopy(FolioInspectedPage(lines: lines, image_rects: state.imageRects, vector_rule_rects: state.ruleRects, vector_curve_count: state.curveCount), outLen: outLen)
    }
}

// MARK: - Apple Vision ANE OCR

private enum VisionInput { case data(Data), cgImage(CGImage) }
private final class SendableBox<T>: @unchecked Sendable { var value: T; init(_ v: T) { value = v } }

private func visionRectToTopLeft(_ r: CGRect) -> (Float, Float, Float, Float)? {
    guard r.minX.isFinite, r.maxX.isFinite, r.minY.isFinite, r.maxY.isFinite else { return nil }
    let (x0, x1) = (max(0, min(1, Float(r.minX))), max(0, min(1, Float(r.maxX))))
    let (y0, y1) = (max(0, min(1, Float(1.0 - r.maxY))), max(0, min(1, Float(1.0 - r.minY))))
    return (x1 > x0 && y1 > y0) ? (x0, y0, x1, y1) : nil
}

private func summarizeVisionResult(usedDocumentsApi: Bool, tablesCount: UInt32, blocks: [FolioVisionBlock]) -> FolioVisionResult {
    let mn = blocks.map(\.conf).min() ?? 0
    let avg = blocks.isEmpty ? 0 : blocks.reduce(0) { $0 + $1.conf } / Float(blocks.count)
    return FolioVisionResult(used_documents_api: usedDocumentsApi, tables_count: tablesCount, avg_conf: avg, min_conf: mn, blocks: blocks)
}

private func runVisionLegacy(_ input: VisionInput) -> FolioVisionResult? {
    let req = VNRecognizeTextRequest()
    req.recognitionLevel = .accurate; req.usesLanguageCorrection = true
    req.automaticallyDetectsLanguage = true; req.recognitionLanguages = ["en-US", "zh-Hans"]
    let handler: VNImageRequestHandler
    switch input {
    case .data(let data): handler = VNImageRequestHandler(data: data, options: [:])
    case .cgImage(let cgImage): handler = VNImageRequestHandler(cgImage: cgImage, options: [:])
    }
    guard (try? handler.perform([req])) != nil else { return nil }
    let blocks: [FolioVisionBlock] = (req.results ?? []).compactMap { obs in
        guard let cand = obs.topCandidates(1).first else { return nil }
        let text = cand.string.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !text.isEmpty, let r = visionRectToTopLeft(obs.boundingBox) else { return nil }
        return FolioVisionBlock(kind: "line", text: text, x0: r.0, y0: r.1, x1: r.2, y1: r.3, conf: cand.confidence)
    }
    return summarizeVisionResult(usedDocumentsApi: false, tablesCount: 0, blocks: blocks)
}

#if compiler(>=6.2)
@available(macOS 26.0, *)
private func runVisionDocuments(_ input: VisionInput) -> FolioVisionResult? {
    let inputBox = SendableBox(input), resultBox = SendableBox<FolioVisionResult?>(nil), sem = DispatchSemaphore(value: 0)
    Task.detached(priority: .userInitiated) {
        defer { sem.signal() }
        var req = RecognizeDocumentsRequest()
        req.textRecognitionOptions.automaticallyDetectLanguage = true
        req.textRecognitionOptions.useLanguageCorrection = true
        guard let observations = try? await {
            switch inputBox.value {
            case .data(let data): return try await req.perform(on: data)
            case .cgImage(let cgImage): return try await req.perform(on: cgImage)
            }
        }() else { return }
        var blocks: [FolioVisionBlock] = [], tablesCount: UInt32 = 0
        for obs in observations {
            tablesCount &+= UInt32(obs.document.tables.count)
            for para in obs.document.paragraphs {
                let text = para.transcript.trimmingCharacters(in: .whitespacesAndNewlines)
                guard !text.isEmpty, let r = visionRectToTopLeft(para.boundingRegion.boundingBox.cgRect) else { continue }
                let lcs = para.lines.compactMap { $0.topCandidates(1).first?.confidence }
                let conf = lcs.isEmpty ? (obs.confidence > 0 ? obs.confidence : 0.9) : lcs.reduce(0, +) / Float(lcs.count)
                blocks.append(FolioVisionBlock(kind: "paragraph", text: text, x0: r.0, y0: r.1, x1: r.2, y1: r.3, conf: max(0, min(1, conf))))
            }
        }
        resultBox.value = summarizeVisionResult(usedDocumentsApi: true, tablesCount: tablesCount, blocks: blocks)
    }
    return sem.wait(timeout: .now() + .seconds(20)) == .timedOut ? nil : resultBox.value
}
#endif

private func runVisionOcr(_ input: VisionInput) -> FolioVisionResult? {
    #if compiler(>=6.2)
    if #available(macOS 26.0, *) { return runVisionDocuments(input) }
    #endif
    return runVisionLegacy(input)
}

@_cdecl("folio_vision_ocr_image_json")
public func folio_vision_ocr_image_json(_ bytes: UnsafePointer<UInt8>?, _ len: Int32, _ outLen: UnsafeMutablePointer<Int32>?) -> UnsafeMutablePointer<UInt8>? {
    autoreleasepool { (bytes != nil && len > 0) ? runVisionOcr(.data(Data(bytes: bytes!, count: Int(len)))).flatMap { encodeJsonCopy($0, outLen: outLen) } : nil }
}
@_cdecl("folio_pdf_vision_ocr_json")
public func folio_pdf_vision_ocr_json(_ handle: UnsafeMutableRawPointer?, _ pageIdx: Int32, _ dpi: Float, _ maxEdgePx: Int32, _ outLen: UnsafeMutablePointer<Int32>?) -> UnsafeMutablePointer<UInt8>? {
    withPdfPage(handle, pageIdx) { page in
        guard let r = renderPdfRegionToImage(page, nx: 0, ny: 0, nw: 1, nh: 1, dpi: dpi, maxEdgePx: maxEdgePx) else { return nil }
        defer { r.buffer.deallocate() }
        return runVisionOcr(.cgImage(r.image)).flatMap { encodeJsonCopy($0, outLen: outLen) }
    }
}
@_cdecl("folio_pdf_extract_line_rects_json")
public func folio_pdf_extract_line_rects_json(_ handle: UnsafeMutableRawPointer?, _ pageIdx: Int32, _ outLen: UnsafeMutablePointer<Int32>?) -> UnsafeMutablePointer<UInt8>? {
    withPdfPage(handle, pageIdx) { page in
        extractLines(page, box: page.bounds(for: .mediaBox), rotation: page.rotation)
            .flatMap { encodeJsonCopy($0.map { FolioLineRect(text: $0.text, x0: $0.rect.0, y0: $0.rect.1, x1: $0.rect.2, y1: $0.rect.3) }, outLen: outLen) }
    }
}
private let maxOutlineDepth = 32
private func walkOutline(_ node: PDFOutline, doc: PDFDocument, level: Int, visited: inout Set<ObjectIdentifier>) -> FolioTocItem? {
    guard level <= maxOutlineDepth, visited.insert(ObjectIdentifier(node)).inserted else { return nil }
    let pageIdx = node.destination?.page.map { doc.index(for: $0) }.flatMap { $0 == NSNotFound ? nil : $0 }
    let children = (0..<node.numberOfChildren).compactMap { node.child(at: $0) }.compactMap { walkOutline($0, doc: doc, level: level + 1, visited: &visited) }
    return FolioTocItem(title: node.label ?? "", page_idx: pageIdx, level: level, children: children)
}
@_cdecl("folio_pdf_extract_toc_json")
public func folio_pdf_extract_toc_json(_ handle: UnsafeMutableRawPointer?, _ outLen: UnsafeMutablePointer<Int32>?) -> UnsafeMutablePointer<UInt8>? {
    withPdfDoc(handle) { doc in
        var visited = Set<ObjectIdentifier>()
        return encodeJsonCopy(doc.outlineRoot.map { root in (0..<root.numberOfChildren).compactMap { root.child(at: $0) }.compactMap { walkOutline($0, doc: doc, level: 0, visited: &visited) } } ?? [], outLen: outLen)
    }
}
@_cdecl("folio_pdf_free_buffer")
public func folio_pdf_free_buffer(_ ptr: UnsafeMutableRawPointer?, _ len: Int32) { if let ptr, len > 0 { ptr.deallocate() } }

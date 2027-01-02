import Foundation
import CoreGraphics
import ImageIO
import PDFKit
import Vision
import Accelerate
import Metal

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
private struct FolioUncoveredBox: Encodable { let x0, y0, x1, y1: Float; let hint: String }
private struct FolioHardwareProfile: Encodable { let supports_metal4: Bool; let os_major, p_cores, ane_count: UInt32 }
private struct FolioVisionBlock: Encodable {
    let kind, text: String
    let x0, y0, x1, y1, conf: Float
    let alignment: UInt8
    let line_rects: [[Float]]?
}
private struct FolioVisionInkResult: Encodable {
    let used_documents_api: Bool
    let tables_count: UInt32
    let avg_conf, min_conf, min_long_conf: Float
    let blocks: [FolioVisionBlock]
    let tables: [FolioVisionTable]
    let orientation_deg: Int32
    let uncovered: [FolioUncoveredBox]
    let crop_rect: [Float]
}
private enum RenderMode { case tile(scale: Float, rgbx: Bool, clampMaxEdge: Bool, ownedBuffer: Bool), image(dpi: Float, maxEdgePx: Int32) }
private struct RenderedRegion { let ownedPtr: UnsafeMutablePointer<UInt8>?; let ctx: CGContext; let width, height, byteCount: Int }

@inline(__always) private func normRot(_ r: Int) -> Int { ((r % 360) + 360) % 360 }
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
private func encodeImage(_ image: CGImage, uti: String, properties: CFDictionary? = nil) -> Data? {
    guard let data = CFDataCreateMutable(nil, 0), let dest = CGImageDestinationCreateWithData(data, uti as CFString, 1, nil) else { return nil }
    CGImageDestinationAddImage(dest, image, properties)
    return CGImageDestinationFinalize(dest) ? data as Data : nil
}
private func encodeJpeg(_ image: CGImage, quality: Float) -> Data? {
    let q = max(0.1, min(1.0, Double(quality)))
    return encodeImage(image, uti: "public.jpeg", properties: [kCGImageDestinationLossyCompressionQuality: q] as CFDictionary)
}
private func encodePng(_ image: CGImage) -> Data? {
    encodeImage(image, uti: "public.png")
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

// MARK: - Accelerate / vImage Ink Analysis & Dark Filter

private let darkLutR: [UInt8] = (0..<256).map { UInt8(26 + ((255 - $0) * 204 + 127) / 255) }
private let darkLutG: [UInt8] = (0..<256).map { UInt8(27 + ((255 - $0) * 204 + 127) / 255) }
private let darkLutB: [UInt8] = (0..<256).map { UInt8(30 + ((255 - $0) * 204 + 127) / 255) }
private let identityLut: [UInt8] = (0..<256).map { UInt8($0) }

/// Vectorized vImage dark-mode inversion (`#ffffff -> #1a1b1e`, `#000000 -> #e6e7ea`) preserving color/photo 8x8 blocks.
private func darkFilterRgbxVImage(_ buf: UnsafeMutablePointer<UInt8>, width w: Int, height h: Int, stride: Int) {
    guard w > 0, h > 0 else { return }
    let bxN = (w + 7) / 8, byN = (h + 7) / 8
    var preserve = [UInt8](repeating: 0, count: bxN * byN)
    for by in 0..<byN {
        for bx in 0..<bxN {
            var cnt = 0, colorful = 0, midtone = 0, sum: Int64 = 0, sqSum: Int64 = 0
            for y in (by * 8)..<min(h, by * 8 + 8) {
                for x in (bx * 8)..<min(w, bx * 8 + 8) {
                    let o = y * stride + x * 4, r = buf[o], g = buf[o + 1], b = buf[o + 2]
                    if r == 255 && g == 255 && b == 255 { cnt &+= 1; sum &+= 255; sqSum &+= 65025; continue }
                    let luma = lumaFast(r, g, b)
                    if max(r, max(g, b)) - min(r, min(g, b)) > 24 { colorful &+= 1 }
                    if luma > 56 && luma < 199 { midtone &+= 1 }
                    sum &+= Int64(luma); sqSum &+= Int64(luma * luma); cnt &+= 1
                }
            }
            let c = Int64(cnt); guard c > 0 else { continue }
            if Int64(colorful) * 25 >= c * 2 || (Int64(midtone) * 20 >= c * 9 && (sqSum * c - sum * sum) * 10 >= 5202 * c * c) {
                preserve[by * bxN + bx] = 1
            }
        }
    }
    var dilated = preserve
    for by in 0..<byN {
        for bx in 0..<bxN where preserve[by * bxN + bx] != 0 {
            for ny in max(0, by - 1)...min(byN - 1, by + 1) {
                for nx in max(0, bx - 1)...min(bxN - 1, bx + 1) { dilated[ny * bxN + nx] = 1 }
            }
        }
    }
    let totalBytes = h * stride
    var inverted = [UInt8](repeating: 255, count: totalBytes)
    inverted.withUnsafeMutableBufferPointer { dstPtr in
        guard let dstBase = dstPtr.baseAddress else { return }
        var srcV = vImage_Buffer(data: buf, height: vImagePixelCount(h), width: vImagePixelCount(w), rowBytes: stride)
        var dstV = vImage_Buffer(data: dstBase, height: vImagePixelCount(h), width: vImagePixelCount(w), rowBytes: stride)
        var lookupErr: vImage_Error = kvImageInternalError
        darkLutR.withUnsafeBufferPointer { rTab in
            darkLutG.withUnsafeBufferPointer { gTab in
                darkLutB.withUnsafeBufferPointer { bTab in
                    identityLut.withUnsafeBufferPointer { aTab in
                        // RGBX byte layout maps slots 0/1/2/3 -> R/G/B/A.
                        lookupErr = vImageTableLookUp_ARGB8888(&srcV, &dstV, rTab.baseAddress, gTab.baseAddress, bTab.baseAddress, aTab.baseAddress, vImage_Flags(kvImageNoFlags))
                    }
                }
            }
        }
        guard lookupErr == kvImageNoError else { return }
        for by in 0..<byN {
            for bx in 0..<bxN where dilated[by * bxN + bx] == 0 {
                for y in (by * 8)..<min(h, by * 8 + 8) {
                    for x in (bx * 8)..<min(w, bx * 8 + 8) {
                        let o = y * stride + x * 4, r = buf[o], g = buf[o + 1], b = buf[o + 2]
                        if max(r, max(g, b)) - min(r, min(g, b)) > 40 { continue }
                        buf[o] = dstBase[o]; buf[o + 1] = dstBase[o + 1]; buf[o + 2] = dstBase[o + 2]; buf[o + 3] = 255
                    }
                }
            }
        }
    }
}

/// Local adaptive background subtraction via vImageBoxConvolve_Planar8 to locate uncovered ink regions and page crop bounds.
private func analyzeInkWithVImage(
    _ buf: UnsafePointer<UInt8>, width w: Int, height h: Int, stride: Int,
    covered: [NormRect]
) -> (cropRect: [Float], uncovered: [FolioUncoveredBox]) {
    let defaultCrop: [Float] = [0, 0, 1, 1]
    guard w >= 64, h >= 64 else { return (defaultCrop, []) }
    // Downsample to <= 512 px max edge for fast SIMD morphological/box-blur ink detection.
    let ds = max(1, max(w, h) / 512)
    let dw = max(16, w / ds), dh = max(16, h / ds), count = dw * dh
    var gray = [UInt8](repeating: 255, count: count)
    var bg = [UInt8](repeating: 255, count: count)
    for y in 0..<dh {
        let sy = min(h - 1, y * ds) * stride
        for x in 0..<dw {
            let o = sy + min(w - 1, x * ds) * 4
            gray[y * dw + x] = UInt8(lumaFast(buf[o], buf[o + 1], buf[o + 2]))
        }
    }
    gray.withUnsafeMutableBufferPointer { gPtr in
        bg.withUnsafeMutableBufferPointer { bPtr in
            guard let gp = gPtr.baseAddress, let bp = bPtr.baseAddress else { return }
            var srcV = vImage_Buffer(data: gp, height: vImagePixelCount(dh), width: vImagePixelCount(dw), rowBytes: dw)
            var dstV = vImage_Buffer(data: bp, height: vImagePixelCount(dh), width: vImagePixelCount(dw), rowBytes: dw)
            _ = vImageBoxConvolve_Planar8(&srcV, &dstV, nil, 0, 0, 31, 31, 255, vImage_Flags(kvImageEdgeExtend))
        }
    }
    let thresh: Int = 20
    var minX = dw, minY = dh, maxX = -1, maxY = -1
    var gridW = 16, gridH = 16
    if dw < 64 { gridW = 8 }; if dh < 64 { gridH = 8 }
    var cellInk = [Int](repeating: 0, count: gridW * gridH)
    for y in 0..<dh {
        for x in 0..<dw {
            let idx = y * dw + x
            let isInk = (Int(bg[idx]) - Int(gray[idx])) > thresh
            if !isInk { continue }
            if x < minX { minX = x }; if x > maxX { maxX = x }
            if y < minY { minY = y }; if y > maxY { maxY = y }
            let nx = (Float(x) + 0.5) / Float(dw), ny = (Float(y) + 0.5) / Float(dh)
            let isCov = covered.contains { nx >= $0.0 - 0.01 && nx <= $0.2 + 0.01 && ny >= $0.1 - 0.01 && ny <= $0.3 + 0.01 }
            if !isCov {
                let gx = min(gridW - 1, (x * gridW) / dw), gy = min(gridH - 1, (y * gridH) / dh)
                cellInk[gy * gridW + gx] &+= 1
            }
        }
    }
    var crop = defaultCrop
    if maxX > minX && maxY > minY {
        let padX = max(2, dw / 40), padY = max(2, dh / 40)
        let cx0 = Float(max(0, minX - padX)) / Float(dw)
        let cy0 = Float(max(0, minY - padY)) / Float(dh)
        let cx1 = Float(min(dw, maxX + padX)) / Float(dw)
        let cy1 = Float(min(dh, maxY + padY)) / Float(dh)
        if 1.0 - (cx1 - cx0) * (cy1 - cy0) >= 0.15 { crop = [cx0, cy0, cx1, cy1] }
    }
    // Group adjacent uncovered ink grid cells into up to 7 merged bounding boxes (> 6 signals full-page fallback in Rust).
    let cellPixels = max(1, (dw / gridW) * (dh / gridH))
    let minCellInk = max(6, cellPixels / 14)
    var visited = [Bool](repeating: false, count: gridW * gridH)
    var boxes: [(area: Float, box: FolioUncoveredBox)] = []
    for gy in 0..<gridH {
        for gx in 0..<gridW {
            let start = gy * gridW + gx
            if visited[start] || cellInk[start] < minCellInk { continue }
            var queue = [(gx, gy)], qIdx = 0
            visited[start] = true
            var gx0 = gx, gy0 = gy, gx1 = gx + 1, gy1 = gy + 1
            while qIdx < queue.count {
                let (cx, cy) = queue[qIdx]; qIdx += 1
                gx0 = min(gx0, cx); gy0 = min(gy0, cy); gx1 = max(gx1, cx + 1); gy1 = max(gy1, cy + 1)
                for (dx, dy) in [(-1, 0), (1, 0), (0, -1), (0, 1)] {
                    let nx = cx + dx, ny = cy + dy
                    guard nx >= 0, nx < gridW, ny >= 0, ny < gridH else { continue }
                    let ni = ny * gridW + nx
                    if !visited[ni] && cellInk[ni] >= minCellInk { visited[ni] = true; queue.append((nx, ny)) }
                }
            }
            let x0 = max(0, Float(gx0) / Float(gridW) - 0.01)
            let y0 = max(0, Float(gy0) / Float(gridH) - 0.01)
            let x1 = min(1, Float(gx1) / Float(gridW) + 0.01)
            let y1 = min(1, Float(gy1) / Float(gridH) + 0.01)
            let area = (x1 - x0) * (y1 - y0)
            if area >= 0.003 {
                let aspect = (x1 - x0) / max(0.001, y1 - y0)
                let hint = aspect > 2.2 ? "formula" : "region"
                boxes.append((area, FolioUncoveredBox(x0: x0, y0: y0, x1: x1, y1: y1, hint: hint)))
            }
        }
    }
    boxes.sort { $0.area > $1.area }
    return (crop, Array(boxes.prefix(7).map(\.box)))
}

private func analyzeImageBufferInk(_ image: CGImage, covered: [NormRect]) -> (cropRect: [Float], uncovered: [FolioUncoveredBox]) {
    let w = min(image.width, 1024), h = min(image.height, 1024)
    guard w >= 64, h >= 64,
          let ctx = CGContext(data: nil, width: w, height: h, bitsPerComponent: 8, bytesPerRow: w * 4,
                              space: CGColorSpaceCreateDeviceRGB(), bitmapInfo: CGImageAlphaInfo.noneSkipLast.rawValue) else {
        return ([0, 0, 1, 1], [])
    }
    if let p = ctx.data { memset(p, 255, ctx.bytesPerRow * h) }
    ctx.draw(image, in: CGRect(x: 0, y: 0, width: w, height: h))
    guard let buf = ctx.data?.assumingMemoryBound(to: UInt8.self) else { return ([0, 0, 1, 1], []) }
    return analyzeInkWithVImage(buf, width: w, height: h, stride: ctx.bytesPerRow, covered: covered)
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
    quality: Float, _ outW: I32Ptr, _ outH: I32Ptr, _ cx0: F32Ptr, _ cy0: F32Ptr, _ cx1: F32Ptr, _ cy1: F32Ptr, _ outLen: I32Ptr
) -> UnsafeMutablePointer<UInt8>? {
    withPdfPage(handle, pageIdx) { page in
        guard quality.isFinite, let r = renderPdfRegionToImage(page, nx: nx, ny: ny, nw: nw, nh: nh, dpi: dpi, maxEdgePx: maxEdgePx) else { return nil }
        guard let data = encodeJpeg(r.image, quality: quality), let ptr = allocCopy(data, outLen: outLen) else { return nil }
        outW?.pointee = Int32(r.width); outH?.pointee = Int32(r.height)
        cx0?.pointee = 0; cy0?.pointee = 0; cx1?.pointee = 1; cy1?.pointee = 1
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
@_cdecl("folio_pdf_render_region_png")
public func folio_pdf_render_region_png(
    _ h: RawPtr, _ p: Int32,
    _ nx: Float, _ ny: Float, _ nw: Float, _ nh: Float,
    _ scale: Float, _ darkMode: Int32,
    _ outW: I32Ptr, _ outH: I32Ptr, _ outLen: I32Ptr
) -> UnsafeMutablePointer<UInt8>? {
    withPdfPage(h, p) { page in
        let mode: RenderMode = .tile(scale: scale, rgbx: darkMode != 0, clampMaxEdge: false, ownedBuffer: false)
        guard let r = renderPdfRegion(page, nx: nx, ny: ny, nw: nw, nh: nh, mode: mode) else { return nil }
        if darkMode != 0, let buf = r.ctx.data?.assumingMemoryBound(to: UInt8.self) {
            darkFilterRgbxVImage(buf, width: r.width, height: r.height, stride: r.ctx.bytesPerRow)
        }
        guard let img = r.ctx.makeImage(), let data = encodePng(img), let ptr = allocCopy(data, outLen: outLen) else { return nil }
        outW?.pointee = Int32(r.width); outH?.pointee = Int32(r.height)
        return ptr
    }
}
@_cdecl("folio_pdf_render_tile_jpeg")
public func folio_pdf_render_tile_jpeg(_ h: RawPtr, _ p: Int32, _ nx: Float, _ ny: Float, _ nw: Float, _ nh: Float, _ scale: Float, _ darkMode: Int32, _ quality: Float, _ ow: I32Ptr, _ oh: I32Ptr, _ ol: I32Ptr) -> UnsafeMutablePointer<UInt8>? {
    withPdfPage(h, p) { page in
        let mode: RenderMode = .tile(scale: scale, rgbx: true, clampMaxEdge: true, ownedBuffer: false)
        guard quality.isFinite, let r = renderPdfRegion(page, nx: nx, ny: ny, nw: nw, nh: nh, mode: mode) else { return nil }
        if darkMode != 0, let buf = r.ctx.data?.assumingMemoryBound(to: UInt8.self) { darkFilterRgbxVImage(buf, width: r.width, height: r.height, stride: r.ctx.bytesPerRow) }
        guard let img = r.ctx.makeImage(), let data = encodeJpeg(img, quality: quality), let ptr = allocCopy(data, outLen: ol) else { return nil }
        ow?.pointee = Int32(r.width); oh?.pointee = Int32(r.height); return ptr
    }
}
@_cdecl("folio_pdf_render_page_cropped_jpeg")
public func folio_pdf_render_page_cropped_jpeg(_ h: RawPtr, _ p: Int32, _ dpi: Float, _ maxEdgePx: Int32, _ quality: Float, _ autoCrop: Int32, _ ow: I32Ptr, _ oh: I32Ptr, _ cx0: F32Ptr, _ cy0: F32Ptr, _ cx1: F32Ptr, _ cy1: F32Ptr, _ ol: I32Ptr, _ vision: UnsafeMutablePointer<UnsafeMutablePointer<UInt8>?>?, _ visionLen: I32Ptr) -> UnsafeMutablePointer<UInt8>? {
    if let vision { vision.pointee = nil; visionLen?.pointee = 0 }
    if autoCrop == 0 {
        return encodeJpegRegion(h, p, nx: 0, ny: 0, nw: 1, nh: 1, dpi: dpi, maxEdgePx: maxEdgePx, quality: quality, ow, oh, cx0, cy0, cx1, cy1, ol)
    }
    return withPdfPage(h, p) { page in
        guard quality.isFinite, let r = renderPdfRegionToImage(page, nx: 0, ny: 0, nw: 1, nh: 1, dpi: dpi, maxEdgePx: maxEdgePx) else { return nil }
        var outImg = r.image, finalW = r.width, finalH = r.height
        var cropRect: NormRect = (0, 0, 1, 1)
        if let buf = r.ctx.data?.assumingMemoryBound(to: UInt8.self) {
            let (c, _) = analyzeInkWithVImage(buf, width: r.width, height: r.height, stride: r.ctx.bytesPerRow, covered: [])
            if c != [0, 0, 1, 1] {
                let px0 = max(0, min(r.width - 1, Int(floor(c[0] * Float(r.width)))))
                let py0 = max(0, min(r.height - 1, Int(floor(c[1] * Float(r.height)))))
                let px1 = max(px0 + 1, min(r.width, Int(ceil(c[2] * Float(r.width)))))
                let py1 = max(py0 + 1, min(r.height, Int(ceil(c[3] * Float(r.height)))))
                let cw = px1 - px0, ch = py1 - py0
                if cw >= 64, ch >= 64,
                   1.0 - (Double(cw * ch) / Double(r.width * r.height)) >= 0.15,
                   let cropped = r.image.cropping(to: CGRect(x: px0, y: py0, width: cw, height: ch)) {
                    (outImg, finalW, finalH) = (cropped, cw, ch)
                    cropRect = (Float(px0) / Float(r.width), Float(py0) / Float(r.height), Float(px1) / Float(r.width), Float(py1) / Float(r.height))
                }
            }
        }
        guard let data = encodeJpeg(outImg, quality: quality), let ptr = allocCopy(data, outLen: ol) else { return nil }
        ow?.pointee = Int32(finalW); oh?.pointee = Int32(finalH)
        cx0?.pointee = cropRect.0; cy0?.pointee = cropRect.1; cx1?.pointee = cropRect.2; cy1?.pointee = cropRect.3
        return ptr
    }
}
@_cdecl("folio_pdf_render_region_jpeg")
public func folio_pdf_render_region_jpeg(_ h: RawPtr, _ p: Int32, _ nx: Float, _ ny: Float, _ nw: Float, _ nh: Float, _ dpi: Float, _ maxEdgePx: Int32, _ quality: Float, _ ow: I32Ptr, _ oh: I32Ptr, _ ol: I32Ptr) -> UnsafeMutablePointer<UInt8>? {
    encodeJpegRegion(h, p, nx: nx, ny: ny, nw: nw, nh: nh, dpi: dpi, maxEdgePx: maxEdgePx, quality: quality, ow, oh, nil, nil, nil, nil, ol)
}
@_cdecl("folio_image_crop_jpeg")
public func folio_image_crop_jpeg(
    _ bytes: UnsafePointer<UInt8>?, _ len: Int32,
    _ nx: Float, _ ny: Float, _ nw: Float, _ nh: Float,
    _ maxEdge: Int32, _ quality: Float,
    _ outW: I32Ptr, _ outH: I32Ptr, _ outLen: I32Ptr
) -> UnsafeMutablePointer<UInt8>? {
    autoreleasepool {
        guard let bytes, len > 0, nx.isFinite, ny.isFinite, nw.isFinite, nh.isFinite,
              nw > 0, nh > 0, quality.isFinite else { return nil }
        let data = Data(bytes: bytes, count: Int(len))
        guard let src = CGImageSourceCreateWithData(data as CFData, nil),
              let cg = CGImageSourceCreateImageAtIndex(src, 0, nil) else { return nil }
        let iw = Float(cg.width), ih = Float(cg.height)
        let cx = max(0, min(iw - 1, nx * iw)), cy = max(0, min(ih - 1, ny * ih))
        let cw = max(1, min(iw - cx, nw * iw)), ch = max(1, min(ih - cy, nh * ih))
        guard let cropped = cg.cropping(to: CGRect(x: CGFloat(cx), y: CGFloat(cy), width: CGFloat(cw), height: CGFloat(ch))) else { return nil }
        var outImg = cropped
        var ow = cropped.width, oh = cropped.height
        let cap = Int(max(64, min(2048, maxEdge)))
        if max(ow, oh) > cap {
            let s = Double(cap) / Double(max(ow, oh))
            let tw = max(1, Int(ceil(Double(ow) * s))), th = max(1, Int(ceil(Double(oh) * s)))
            if let ctx = CGContext(data: nil, width: tw, height: th, bitsPerComponent: 8, bytesPerRow: tw * 4,
                                   space: CGColorSpaceCreateDeviceRGB(), bitmapInfo: CGImageAlphaInfo.noneSkipLast.rawValue) {
                ctx.interpolationQuality = .high
                ctx.draw(cropped, in: CGRect(x: 0, y: 0, width: tw, height: th))
                if let scaled = ctx.makeImage() { outImg = scaled; ow = tw; oh = th }
            }
        }
        guard let jpg = encodeJpeg(outImg, quality: quality), let ptr = allocCopy(jpg, outLen: outLen) else { return nil }
        outW?.pointee = Int32(ow); outH?.pointee = Int32(oh)
        return ptr
    }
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

@_cdecl("folio_hardware_profile_json")
public func folio_hardware_profile_json(_ outLen: I32Ptr) -> UnsafeMutablePointer<UInt8>? {
    autoreleasepool {
        let osMajor = UInt32(max(0, ProcessInfo.processInfo.operatingSystemVersion.majorVersion))
        var pCores: Int32 = 0
        var size = MemoryLayout<Int32>.size
        let ok = sysctlbyname("hw.perflevel0.physicalcpu", &pCores, &size, nil, 0)
        let resolvedPCores = (ok == 0 && pCores > 0) ? UInt32(pCores) : UInt32(max(1, ProcessInfo.processInfo.activeProcessorCount))
        let supportsMetal4 = osMajor >= 26 && MTLCreateSystemDefaultDevice() != nil
        let profile = FolioHardwareProfile(supports_metal4: supportsMetal4, os_major: osMajor, p_cores: resolvedPCores, ane_count: 1)
        return encodeJsonCopy(profile, outLen: outLen)
    }
}

// MARK: - Fast Native Page Inspector

private let mathFontTokens = ["cmmi", "cmsy", "cmex", "math", "symbol", "mtextra", "stix", "euler", "msam", "msbm", "cambriamath", "katex"]
private let boldFontTokens = ["bold", "heavy", "black", "demi", "semibold", "hei"]
private let maxInspectedImageRects = 256, maxInspectedRuleRects = 512, maxStyledTextRects = 1024, maxFormDepth = 4, maxFormVisits = 64
private func nameMatchesTokens(_ dict: CGPDFDictionaryRef, _ key: String, _ tokens: [String]) -> Bool {
    var ptr: UnsafePointer<CChar>?
    guard CGPDFDictionaryGetName(dict, key, &ptr), let ptr else { return false }
    let lower = String(cString: ptr).lowercased()
    return tokens.contains(where: { lower.contains($0) })
}
private func descriptorIsBold(_ dd: CGPDFDictionaryRef) -> Bool {
    var weight: CGPDFReal = 0
    if CGPDFDictionaryGetNumber(dd, "FontWeight", &weight) && weight >= 600 { return true }
    var flags: CGPDFInteger = 0
    if CGPDFDictionaryGetInteger(dd, "Flags", &flags) && (flags & (1 << 18)) != 0 { return true }
    return nameMatchesTokens(dd, "FontName", boldFontTokens)
}
private func fontTraits(in resources: CGPDFDictionaryRef?) -> (math: Set<String>, bold: Set<String>) {
    var fontsDict: CGPDFDictionaryRef?, math = Set<String>(), bold = Set<String>()
    guard let resources, CGPDFDictionaryGetDictionary(resources, "Font", &fontsDict), let fonts = fontsDict else { return (math, bold) }
    CGPDFDictionaryApplyBlock(fonts, { key, obj, _ in
        var fd: CGPDFDictionaryRef?, dd: CGPDFDictionaryRef?
        guard CGPDFObjectGetValue(obj, .dictionary, &fd), let fd else { return true }
        let hasDesc = CGPDFDictionaryGetDictionary(fd, "FontDescriptor", &dd) && dd != nil
        let descMath = hasDesc && nameMatchesTokens(dd!, "FontName", mathFontTokens)
        let k = String(cString: key)
        if nameMatchesTokens(fd, "BaseFont", mathFontTokens) || descMath { math.insert(k) }
        if nameMatchesTokens(fd, "BaseFont", boldFontTokens) || (hasDesc && descriptorIsBold(dd!)) { bold.insert(k) }
        return true
    }, nil)
    return (math, bold)
}

private final class PdfInspectState {
    struct GfxState { let ctm: CGAffineTransform; let fontIsMath, fontIsBold: Bool; let fontSize, textLeading: CGFloat }
    let box: CGRect; let rotation: Int
    var ctm: CGAffineTransform = .identity, tm: CGAffineTransform = .identity, tlm: CGAffineTransform = .identity
    var curFontIsMath = false, curFontIsBold = false, curFontSize: CGFloat = 10, textLeading: CGFloat = 0
    var gfxStack: [GfxState] = [], scopes: [(res: CGPDFDictionaryRef?, mathFonts: Set<String>, boldFonts: Set<String>)]
    var pendingRects: [CGRect] = [], pendingSegments: [(CGPoint, CGPoint)] = [], currentPoint: CGPoint?, subpathStart: CGPoint?
    var imageRects: [[Float]] = [], ruleRects: [[Float]] = [], mathTextRects: [NormRect] = [], boldTextRects: [NormRect] = []
    var curveCount: UInt32 = 0, formDepth = 0, formVisits = 0, table: CGPDFOperatorTableRef?

    init(box: CGRect, rotation: Int, rootResources: CGPDFDictionaryRef?) {
        let traits = fontTraits(in: rootResources)
        (self.box, self.rotation, self.scopes) = (box, rotation, [(rootResources, traits.math, traits.bold)])
    }
    func moveLine(_ dx: CGFloat, _ dy: CGFloat) { tlm = CGAffineTransform(translationX: dx, y: dy).concatenating(tlm); tm = tlm }
    func recordStyledText() {
        guard curFontIsMath || curFontIsBold else { return }
        let sz = max(1.0, curFontSize)
        guard let n = normalizeRect(CGRect(x: 0, y: -0.2 * sz, width: 0.5 * sz, height: 1.1 * sz).applying(tm.concatenating(ctm)).standardized, box: box, rotation: rotation) else { return }
        if curFontIsMath && mathTextRects.count < maxStyledTextRects { mathTextRects.append(n) }
        if curFontIsBold && boldTextRects.count < maxStyledTextRects { boldTextRects.append(n) }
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
    let saved = (s.ctm, s.gfxStack, s.tm, s.tlm, s.curFontIsMath, s.curFontIsBold, s.curFontSize, s.textLeading); s.gfxStack = []
    var matrixArr: CGPDFArrayRef?, formRes: CGPDFDictionaryRef?
    if CGPDFDictionaryGetArray(dict, "Matrix", &matrixArr), let arr = matrixArr, CGPDFArrayGetCount(arr) == 6 {
        var v = [CGPDFReal](repeating: 0, count: 6)
        if (0..<6).allSatisfy({ CGPDFArrayGetNumber(arr, $0, &v[$0]) && v[$0].isFinite }) { s.ctm = CGAffineTransform(a: v[0], b: v[1], c: v[2], d: v[3], tx: v[4], ty: v[5]).concatenating(s.ctm) }
    }
    let pushedRes = CGPDFDictionaryGetDictionary(dict, "Resources", &formRes) && formRes != nil
    if pushedRes {
        let traits = fontTraits(in: formRes)
        s.scopes.append((formRes, traits.math, traits.bold))
    }
    if let subTable = s.table {
        let fc = CGPDFContentStreamCreateWithStream(stream, formRes ?? dict, CGPDFScannerGetContentStream(scanner)), fs = CGPDFScannerCreate(fc, subTable, info)
        CGPDFScannerScan(fs); CGPDFScannerRelease(fs); CGPDFContentStreamRelease(fc)
    }
    if pushedRes { s.scopes.removeLast() }
    (s.ctm, s.gfxStack, s.tm, s.tlm, s.curFontIsMath, s.curFontIsBold, s.curFontSize, s.textLeading) = saved; s.formDepth -= 1
}
private func scanOperatorTable() -> CGPDFOperatorTableRef? {
    guard let t = CGPDFOperatorTableCreate() else { return nil }
    func on(_ op: String, _ cb: @escaping CGPDFOperatorCallback) { CGPDFOperatorTableSetCallback(t, op, cb) }
    on("q") { _, info in if let s = stateOf(info), s.gfxStack.count < 64 { s.gfxStack.append(.init(ctm: s.ctm, fontIsMath: s.curFontIsMath, fontIsBold: s.curFontIsBold, fontSize: s.curFontSize, textLeading: s.textLeading)) } }
    on("Q") { _, info in if let s = stateOf(info), let p = s.gfxStack.popLast() { (s.ctm, s.curFontIsMath, s.curFontIsBold, s.curFontSize, s.textLeading) = (p.ctm, p.fontIsMath, p.fontIsBold, p.fontSize, p.textLeading) } }
    on("cm") { sc, info in if let m = popMatrix(sc), let s = stateOf(info) { s.ctm = m.concatenating(s.ctm) } }
    on("BT") { _, info in if let s = stateOf(info) { s.tm = .identity; s.tlm = .identity } }
    on("Tf") { sc, info in
        var namePtr: UnsafePointer<CChar>?
        guard let sz = popNum(sc), CGPDFScannerPopName(sc, &namePtr), let namePtr, let s = stateOf(info) else { return }
        let fname = String(cString: namePtr)
        s.curFontSize = max(1, abs(sz))
        s.curFontIsMath = s.scopes.last?.mathFonts.contains(fname) == true
        s.curFontIsBold = s.scopes.last?.boldFonts.contains(fname) == true
    }
    on("Tm") { sc, info in if let m = popMatrix(sc), let s = stateOf(info) { s.tm = m; s.tlm = m } }
    on("Td") { sc, info in if let p = popPoint(sc), let s = stateOf(info) { s.moveLine(p.x, p.y) } }
    on("TD") { sc, info in if let p = popPoint(sc), let s = stateOf(info) { s.textLeading = -p.y; s.moveLine(p.x, p.y) } }
    on("TL") { sc, info in if let v = popNum(sc), let s = stateOf(info) { s.textLeading = v } }
    on("T*") { _, info in if let s = stateOf(info) { s.moveLine(0, -s.textLeading) } }
    for op in ["Tj", "TJ"] { on(op) { _, info in stateOf(info)?.recordStyledText() } }
    for op in ["'", "\""] { on(op) { _, info in if let s = stateOf(info) { s.moveLine(0, -s.textLeading); s.recordStyledText() } } }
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
        let overlaps = { (r: NormRect, list: [NormRect]) in
            list.contains { m in r.0 <= m.2 + 0.002 && m.0 <= r.2 + 0.002 && r.1 <= m.3 + 0.002 && m.1 <= r.3 + 0.002 }
        }
        let lines = (extractLines(page, box: box, rotation: rot) ?? []).map { item -> FolioInspectedLine in
            let r = item.rect, pt = (r.3 - r.1) * Float(sz.height)
            return FolioInspectedLine(
                text: item.text, x0: r.0, y0: r.1, x1: r.2, y1: r.3,
                font_size: pt.isFinite ? max(0, pt) : 0,
                is_bold: overlaps(r, state.boldTextRects),
                has_math_font: overlaps(r, state.mathTextRects)
            )
        }
        return encodeJsonCopy(FolioInspectedPage(lines: lines, image_rects: state.imageRects, vector_rule_rects: state.ruleRects, vector_curve_count: state.curveCount), outLen: outLen)
    }
}

// MARK: - Apple Vision ANE OCR + Ink Fusion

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
private func looksLikeCodeLine(_ text: String) -> Bool {
    let trimmed = text.trimmingCharacters(in: .whitespaces)
    guard trimmed.count >= 2 else { return false }
    let cues = ["fn ", "def ", "let ", "const ", "pub ", "return ", "import ", "->", "::", "==", "!=", "&&", "||", "{", "}", ";"]
    return cues.contains(where: { trimmed.contains($0) })
}
private func summarizeVisionResult(
    usedDocumentsApi: Bool, blocks: [FolioVisionBlock], tables: [FolioVisionTable],
    orientationDeg: Int32 = 0, uncovered: [FolioUncoveredBox] = [], cropRect: [Float] = [0, 0, 1, 1]
) -> FolioVisionInkResult {
    let mn = blocks.map(\.conf).min() ?? 0, avg = blocks.isEmpty ? 0 : blocks.reduce(0) { $0 + $1.conf } / Float(blocks.count)
    let minLong = blocks.filter { $0.text.filter { !$0.isWhitespace }.count >= 6 }.map(\.conf).min() ?? 0
    return FolioVisionInkResult(
        used_documents_api: usedDocumentsApi, tables_count: UInt32(tables.count),
        avg_conf: avg, min_conf: mn, min_long_conf: minLong,
        blocks: blocks, tables: tables,
        orientation_deg: orientationDeg, uncovered: uncovered, crop_rect: cropRect
    )
}
private func runVisionLegacy(_ input: VisionInput) -> FolioVisionInkResult? {
    let req = VNRecognizeTextRequest()
    req.recognitionLevel = .accurate
    req.usesLanguageCorrection = true
    req.automaticallyDetectsLanguage = true
    req.minimumTextHeight = 0.008
    req.recognitionLanguages = ["zh-Hans", "en-US"]
    let handler = switch input { case .data(let d): VNImageRequestHandler(data: d, options: [:]); case .cgImage(let i): VNImageRequestHandler(cgImage: i, options: [:]) }
    guard (try? handler.perform([req])) != nil else { return nil }
    let blocks: [FolioVisionBlock] = (req.results ?? []).compactMap { obs in
        guard let cand = obs.topCandidates(1).first, let r = visionRectToTopLeft(obs.boundingBox) else { return nil }
        let text = cand.string.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !text.isEmpty else { return nil }
        let kind = looksLikeCodeLine(text) ? "code" : "line"
        return FolioVisionBlock(kind: kind, text: text, x0: r.0, y0: r.1, x1: r.2, y1: r.3, conf: cand.confidence, alignment: 0, line_rects: [[r.0, r.1, r.2, r.3]])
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
private func runVisionDocuments(_ input: VisionInput, timeoutSeconds: Int = visionTimeoutSeconds) -> FolioVisionInkResult? {
    let inputBox = SendableBox(input), resultBox = SendableBox<FolioVisionInkResult?>(nil), sem = DispatchSemaphore(value: 0)
    Task.detached(priority: .userInitiated) {
        defer { sem.signal() }
        var req = RecognizeDocumentsRequest()
        req.textRecognitionOptions.automaticallyDetectLanguage = true
        req.textRecognitionOptions.useLanguageCorrection = true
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
                let lineRects: [[Float]] = node.lines.compactMap { visionRectToTopLeft($0.boundingBox.cgRect).map { [$0.0, $0.1, $0.2, $0.3] } }
                let resolvedKind = (kind == "paragraph" && looksLikeCodeLine(t) && t.split(separator: "\n").count >= 2) ? "code" : kind
                blocks.append(FolioVisionBlock(kind: resolvedKind, text: t, x0: r.0, y0: r.1, x1: r.2, y1: r.3, conf: docTextConf(node, fallback: obs.confidence), alignment: 0, line_rects: lineRects.isEmpty ? nil : lineRects))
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

private func runVisionOcr(_ input: VisionInput) -> FolioVisionInkResult? {
    ensureVisionSerializedColdCompile()
    #if compiler(>=6.2)
    if #available(macOS 26.0, *) { return runVisionDocuments(input) }
    #endif
    return runVisionLegacy(input)
}
private func attachInkAnalysis(_ base: FolioVisionInkResult, image: CGImage) -> FolioVisionInkResult {
    var covered: [NormRect] = base.blocks.map { ($0.x0, $0.y0, $0.x1, $0.y1) }
    for t in base.tables { covered.append((t.x0, t.y0, t.x1, t.y1)) }
    let (crop, uncovered) = analyzeImageBufferInk(image, covered: covered)
    return summarizeVisionResult(
        usedDocumentsApi: base.used_documents_api, blocks: base.blocks, tables: base.tables,
        orientationDeg: base.orientation_deg, uncovered: uncovered, cropRect: crop
    )
}
@_cdecl("folio_vision_warmup")
public func folio_vision_warmup() {
    autoreleasepool { ensureVisionSerializedColdCompile() }
}
@_cdecl("folio_pdf_vision_and_ink_json")
public func folio_pdf_vision_and_ink_json(
    _ h: RawPtr, _ p: Int32, _ dpi: Float, _ maxEdge: Int32, _ outLen: I32Ptr
) -> UnsafeMutablePointer<UInt8>? {
    withPdfPage(h, p) { page in
        guard let r = renderPdfRegionToImage(page, nx: 0, ny: 0, nw: 1, nh: 1, dpi: dpi, maxEdgePx: maxEdge),
              let vis = runVisionOcr(.cgImage(r.image)) else { return nil }
        var covered: [NormRect] = vis.blocks.map { ($0.x0, $0.y0, $0.x1, $0.y1) }
        for t in vis.tables { covered.append((t.x0, t.y0, t.x1, t.y1)) }
        let ink: (cropRect: [Float], uncovered: [FolioUncoveredBox]) = if let buf = r.ctx.data?.assumingMemoryBound(to: UInt8.self) {
            analyzeInkWithVImage(buf, width: r.width, height: r.height, stride: r.ctx.bytesPerRow, covered: covered)
        } else {
            ([0, 0, 1, 1], [])
        }
        let fused = summarizeVisionResult(
            usedDocumentsApi: vis.used_documents_api, blocks: vis.blocks, tables: vis.tables,
            orientationDeg: Int32(normRot(page.rotation)), uncovered: ink.uncovered, cropRect: ink.cropRect
        )
        return encodeJsonCopy(fused, outLen: outLen)
    }
}
@_cdecl("folio_image_vision_and_ink_json")
public func folio_image_vision_and_ink_json(
    _ bytes: UnsafePointer<UInt8>?, _ len: Int32, _ outLen: I32Ptr
) -> UnsafeMutablePointer<UInt8>? {
    autoreleasepool {
        guard let bytes, len > 0 else { return nil }
        let data = Data(bytes: bytes, count: Int(len))
        guard let vis = runVisionOcr(.data(data)) else { return nil }
        let fused: FolioVisionInkResult
        if let src = CGImageSourceCreateWithData(data as CFData, nil),
           let cg = CGImageSourceCreateImageAtIndex(src, 0, nil) {
            fused = attachInkAnalysis(vis, image: cg)
        } else {
            fused = vis
        }
        return encodeJsonCopy(fused, outLen: outLen)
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

import Foundation
import CoreGraphics
import PDFKit

private final class FolioPdfDoc {
    let document: PDFDocument
    init(_ document: PDFDocument) { self.document = document }
}

private struct FolioLineRect: Encodable {
    let text: String
    let x0: Float
    let y0: Float
    let x1: Float
    let y1: Float
}

private struct FolioTocItem: Encodable {
    let title: String
    let page_idx: Int?
    let level: Int
    let children: [FolioTocItem]
}

private func normalizeRect(_ rect: CGRect, box: CGRect, rotation: Int) -> (Float, Float, Float, Float)? {
    guard box.width > 0, box.height > 0, rect.width > 0, rect.height > 0 else { return nil }
    let ux0 = Float((rect.minX - box.origin.x) / box.width), ux1 = Float((rect.maxX - box.origin.x) / box.width)
    let uy0 = Float(1.0 - (rect.maxY - box.origin.y) / box.height), uy1 = Float(1.0 - (rect.minY - box.origin.y) / box.height)
    let rot = ((rotation % 360) + 360) % 360
    let coords: (Float, Float, Float, Float)
    switch rot {
    case 90: coords = (1 - uy1, ux0, 1 - uy0, ux1)
    case 180: coords = (1 - ux1, 1 - uy1, 1 - ux0, 1 - uy0)
    case 270: coords = (uy0, 1 - ux1, uy1, 1 - ux0)
    default: coords = (ux0, uy0, ux1, uy1)
    }
    let x0 = max(0, min(1, coords.0)), y0 = max(0, min(1, coords.1))
    let x1 = max(0, min(1, coords.2)), y1 = max(0, min(1, coords.3))
    guard x1 > x0, y1 > y0 else { return nil }
    return (x0, y0, x1, y1)
}

private func applyDarkPreserveImages(_ buf: UnsafeMutablePointer<UInt8>, width: Int, height: Int) {
    let block = 8, bxCount = (width + block - 1) / block, byCount = (height + block - 1) / block
    var preserve = [Bool](repeating: false, count: bxCount * byCount)
    for by in 0..<byCount {
        for bx in 0..<bxCount {
            let x0 = bx * block, y0 = by * block
            let x1 = min(x0 + block, width), y1 = min(y0 + block, height)
            var count = 0, colorful = 0, midtone = 0
            var sum: Float = 0, sq: Float = 0
            for py in y0..<y1 {
                for px in x0..<x1 {
                    let i = (py * width + px) * 4
                    let r = buf[i], g = buf[i + 1], b = buf[i + 2]
                    if buf[i + 3] < 16 { continue }
                    let chroma = Int(max(r, max(g, b))) - Int(min(r, min(g, b)))
                    let luma = (0.299 * Float(r) + 0.587 * Float(g) + 0.114 * Float(b)) / 255.0
                    if chroma > 24 { colorful += 1 }
                    if luma > 0.22 && luma < 0.78 { midtone += 1 }
                    sum += luma; sq += luma * luma; count += 1
                }
            }
            if count == 0 { continue }
            let mean = sum / Float(count)
            let variance = max(0, sq / Float(count) - mean * mean)
            if Float(colorful) / Float(count) >= 0.08 || (Float(midtone) / Float(count) >= 0.45 && variance >= 0.008) {
                preserve[by * bxCount + bx] = true
            }
        }
    }
    var dilated = preserve
    for by in 0..<byCount {
        for bx in 0..<bxCount where preserve[by * bxCount + bx] {
            for dy in -1...1 {
                for dx in -1...1 {
                    let nx = bx + dx, ny = by + dy
                    if nx >= 0 && ny >= 0 && nx < bxCount && ny < byCount { dilated[ny * bxCount + nx] = true }
                }
            }
        }
    }
    for py in 0..<height {
        let by = py / block
        for px in 0..<width where !dilated[by * bxCount + px / block] {
            let i = (py * width + px) * 4
            let r = buf[i], g = buf[i + 1], b = buf[i + 2]
            if buf[i + 3] < 16 || Int(max(r, max(g, b))) - Int(min(r, min(g, b))) > 40 { continue }
            let inv = 1.0 - (0.299 * Float(r) + 0.587 * Float(g) + 0.114 * Float(b)) / 255.0
            buf[i] = UInt8(max(0, min(255, (15.0 + inv * 217.0).rounded())))
            buf[i + 1] = UInt8(max(0, min(255, (16.0 + inv * 214.0).rounded())))
            buf[i + 2] = UInt8(max(0, min(255, (18.0 + inv * 206.0).rounded())))
        }
    }
}

private func allocCopy(_ bytes: Data, outLen: UnsafeMutablePointer<Int32>?) -> UnsafeMutablePointer<UInt8>? {
    guard bytes.count <= Int(Int32.max), !bytes.isEmpty else { return nil }
    let ptr = UnsafeMutablePointer<UInt8>.allocate(capacity: bytes.count)
    bytes.copyBytes(to: ptr, count: bytes.count)
    outLen?.pointee = Int32(bytes.count)
    return ptr
}

@_cdecl("folio_pdf_open")
public func folio_pdf_open(_ pathUtf8: UnsafePointer<CChar>?) -> UnsafeMutableRawPointer? {
    guard let pathUtf8 = pathUtf8, let path = String(validatingUTF8: pathUtf8) else { return nil }
    let url = URL(fileURLWithPath: path)
    guard let doc = PDFDocument(url: url) else { return nil }
    return Unmanaged.passRetained(FolioPdfDoc(doc)).toOpaque()
}

@_cdecl("folio_pdf_close")
public func folio_pdf_close(_ handle: UnsafeMutableRawPointer?) {
    guard let handle = handle else { return }
    Unmanaged<FolioPdfDoc>.fromOpaque(handle).release()
}

@_cdecl("folio_pdf_page_count")
public func folio_pdf_page_count(_ handle: UnsafeMutableRawPointer?) -> Int32 {
    guard let handle = handle else { return -1 }
    return Int32(Unmanaged<FolioPdfDoc>.fromOpaque(handle).takeUnretainedValue().document.pageCount)
}

@_cdecl("folio_pdf_page_info")
public func folio_pdf_page_info(
    _ handle: UnsafeMutableRawPointer?, _ pageIdx: Int32,
    _ outW: UnsafeMutablePointer<Float>?, _ outH: UnsafeMutablePointer<Float>?, _ outRot: UnsafeMutablePointer<Int32>?
) -> Int32 {
    guard let handle = handle, pageIdx >= 0 else { return -1 }
    let doc = Unmanaged<FolioPdfDoc>.fromOpaque(handle).takeUnretainedValue().document
    guard let page = doc.page(at: Int(pageIdx)) else { return -1 }
    let box = page.bounds(for: .mediaBox)
    let rot = ((page.rotation % 360) + 360) % 360
    let swapsAxes = (rot == 90 || rot == 270)
    outW?.pointee = Float(swapsAxes ? box.height : box.width)
    outH?.pointee = Float(swapsAxes ? box.width : box.height)
    outRot?.pointee = Int32(rot)
    return 0
}

@_cdecl("folio_pdf_render_tile")
public func folio_pdf_render_tile(
    _ handle: UnsafeMutableRawPointer?, _ pageIdx: Int32,
    _ nx: Float, _ ny: Float, _ nw: Float, _ nh: Float, _ scale: Float, _ darkPreserveImages: Bool,
    _ outW: UnsafeMutablePointer<Int32>?, _ outH: UnsafeMutablePointer<Int32>?, _ outLen: UnsafeMutablePointer<Int32>?
) -> UnsafeMutablePointer<UInt8>? {
    guard let handle = handle, pageIdx >= 0 else { return nil }
    guard nx.isFinite, ny.isFinite, nw.isFinite, nh.isFinite, scale.isFinite,
          nx >= 0, ny >= 0, nw > 0, nh > 0, nx + nw <= 1.0001, ny + nh <= 1.0001,
          scale >= 0.25, scale <= 4.0 else { return nil }
    let doc = Unmanaged<FolioPdfDoc>.fromOpaque(handle).takeUnretainedValue().document
    guard let page = doc.page(at: Int(pageIdx)) else { return nil }
    let box = page.bounds(for: .mediaBox)
    let rot = ((page.rotation % 360) + 360) % 360
    let swapsAxes = (rot == 90 || rot == 270)
    let effW = swapsAxes ? box.height : box.width
    let effH = swapsAxes ? box.width : box.height
    let pxW = Int(ceil(Float(effW) * nw * scale))
    let pxH = Int(ceil(Float(effH) * nh * scale))
    guard pxW >= 1, pxH >= 1, pxW <= 2048, pxH <= 2048 else { return nil }
    let byteCount = pxW * pxH * 4
    guard byteCount <= 16 * 1024 * 1024 else { return nil }

    let ptr = UnsafeMutablePointer<UInt8>.allocate(capacity: byteCount)
    ptr.initialize(repeating: 255, count: byteCount)
    let colorSpace = CGColorSpaceCreateDeviceRGB()
    let bitmapInfo = CGImageAlphaInfo.premultipliedLast.rawValue
    guard let ctx = CGContext(data: ptr, width: pxW, height: pxH, bitsPerComponent: 8, bytesPerRow: pxW * 4, space: colorSpace, bitmapInfo: bitmapInfo) else {
        ptr.deallocate(); return nil
    }
    ctx.setFillColor(red: 1, green: 1, blue: 1, alpha: 1)
    ctx.fill(CGRect(x: 0, y: 0, width: pxW, height: pxH))
    ctx.scaleBy(x: CGFloat(scale), y: CGFloat(scale))
    let cropOriginX = (swapsAxes ? 0 : box.origin.x) + CGFloat(nx) * effW
    let cropOriginY = (swapsAxes ? 0 : box.origin.y) + CGFloat(1.0 - ny - nh) * effH
    ctx.translateBy(x: -cropOriginX, y: -cropOriginY)
    page.draw(with: .mediaBox, to: ctx)
    if darkPreserveImages { applyDarkPreserveImages(ptr, width: pxW, height: pxH) }
    outW?.pointee = Int32(pxW)
    outH?.pointee = Int32(pxH)
    outLen?.pointee = Int32(byteCount)
    return ptr
}

@_cdecl("folio_pdf_extract_line_rects_json")
public func folio_pdf_extract_line_rects_json(_ handle: UnsafeMutableRawPointer?, _ pageIdx: Int32, _ outLen: UnsafeMutablePointer<Int32>?) -> UnsafeMutablePointer<UInt8>? {
    guard let handle = handle, pageIdx >= 0 else { return nil }
    let doc = Unmanaged<FolioPdfDoc>.fromOpaque(handle).takeUnretainedValue().document
    guard let page = doc.page(at: Int(pageIdx)), let fullSel = page.selection(for: page.bounds(for: .mediaBox)) else { return nil }
    let box = page.bounds(for: .mediaBox)
    let lines: [FolioLineRect] = fullSel.selectionsByLine().compactMap { sel in
        let text = sel.string?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
        guard !text.isEmpty, let r = normalizeRect(sel.bounds(for: page), box: box, rotation: page.rotation) else { return nil }
        return FolioLineRect(text: text, x0: r.0, y0: r.1, x1: r.2, y1: r.3)
    }
    guard let data = try? JSONEncoder().encode(lines) else { return nil }
    return allocCopy(data, outLen: outLen)
}

private let maxOutlineDepth = 32

private func walkOutline(_ node: PDFOutline, doc: PDFDocument, level: Int, visited: inout Set<ObjectIdentifier>) -> FolioTocItem? {
    guard level <= maxOutlineDepth else { return nil }
    let nodeId = ObjectIdentifier(node)
    guard visited.insert(nodeId).inserted else { return nil }
    let pageIdx = node.destination?.page.map { doc.index(for: $0) }.flatMap { $0 == NSNotFound ? nil : $0 }
    let children = (0..<node.numberOfChildren)
        .compactMap { node.child(at: $0) }
        .compactMap { walkOutline($0, doc: doc, level: level + 1, visited: &visited) }
    return FolioTocItem(title: node.label ?? "", page_idx: pageIdx, level: level, children: children)
}

@_cdecl("folio_pdf_extract_toc_json")
public func folio_pdf_extract_toc_json(_ handle: UnsafeMutableRawPointer?, _ outLen: UnsafeMutablePointer<Int32>?) -> UnsafeMutablePointer<UInt8>? {
    guard let handle = handle else { return nil }
    let doc = Unmanaged<FolioPdfDoc>.fromOpaque(handle).takeUnretainedValue().document
    let root = doc.outlineRoot
    var visited = Set<ObjectIdentifier>()
    let items: [FolioTocItem] = root.map { r in
        (0..<r.numberOfChildren)
            .compactMap { r.child(at: $0) }
            .compactMap { walkOutline($0, doc: doc, level: 0, visited: &visited) }
    } ?? []
    guard let data = try? JSONEncoder().encode(items) else { return nil }
    return allocCopy(data, outLen: outLen)
}

@_cdecl("folio_pdf_free_buffer")
public func folio_pdf_free_buffer(_ ptr: UnsafeMutableRawPointer?, _ len: Int32) {
    guard let ptr = ptr, len > 0 else { return }
    ptr.deallocate()
}

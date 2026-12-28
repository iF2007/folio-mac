import Foundation
import CoreGraphics
import ImageIO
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
    guard box.origin.x.isFinite, box.origin.y.isFinite,
          box.width.isFinite, box.height.isFinite,
          rect.minX.isFinite, rect.maxX.isFinite,
          rect.minY.isFinite, rect.maxY.isFinite,
          box.width > 0, box.height > 0, rect.width > 0, rect.height > 0 else { return nil }
    let ux0 = Float((rect.minX - box.origin.x) / box.width), ux1 = Float((rect.maxX - box.origin.x) / box.width)
    let uy0 = Float(1.0 - (rect.maxY - box.origin.y) / box.height), uy1 = Float(1.0 - (rect.minY - box.origin.y) / box.height)
    guard ux0.isFinite, ux1.isFinite, uy0.isFinite, uy1.isFinite else { return nil }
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

private func allocCopy(_ bytes: Data, outLen: UnsafeMutablePointer<Int32>?) -> UnsafeMutablePointer<UInt8>? {
    guard bytes.count <= Int(Int32.max), !bytes.isEmpty else { return nil }
    let ptr = UnsafeMutablePointer<UInt8>.allocate(capacity: bytes.count)
    bytes.copyBytes(to: ptr, count: bytes.count)
    outLen?.pointee = Int32(bytes.count)
    return ptr
}

@_cdecl("folio_pdf_open")
public func folio_pdf_open(_ pathUtf8: UnsafePointer<CChar>?) -> UnsafeMutableRawPointer? {
    autoreleasepool {
        guard let pathUtf8 = pathUtf8, let path = String(validatingCString: pathUtf8) else { return nil }
        let url = URL(fileURLWithPath: path)
        guard let doc = PDFDocument(url: url) else { return nil }
        return Unmanaged.passRetained(FolioPdfDoc(doc)).toOpaque()
    }
}

@_cdecl("folio_pdf_close")
public func folio_pdf_close(_ handle: UnsafeMutableRawPointer?) {
    autoreleasepool {
        guard let handle = handle else { return }
        Unmanaged<FolioPdfDoc>.fromOpaque(handle).release()
    }
}

@_cdecl("folio_pdf_page_count")
public func folio_pdf_page_count(_ handle: UnsafeMutableRawPointer?) -> Int32 {
    autoreleasepool {
        guard let handle = handle else { return -1 }
        return Int32(Unmanaged<FolioPdfDoc>.fromOpaque(handle).takeUnretainedValue().document.pageCount)
    }
}

@_cdecl("folio_pdf_page_info")
public func folio_pdf_page_info(
    _ handle: UnsafeMutableRawPointer?, _ pageIdx: Int32,
    _ outW: UnsafeMutablePointer<Float>?, _ outH: UnsafeMutablePointer<Float>?, _ outRot: UnsafeMutablePointer<Int32>?
) -> Int32 {
    autoreleasepool {
        guard let handle = handle, pageIdx >= 0 else { return -1 }
        let doc = Unmanaged<FolioPdfDoc>.fromOpaque(handle).takeUnretainedValue().document
        guard let page = doc.page(at: Int(pageIdx)) else { return -1 }
        let box = page.bounds(for: .mediaBox)
        guard box.width.isFinite, box.height.isFinite else { return -1 }
        let rot = ((page.rotation % 360) + 360) % 360
        let swapsAxes = (rot == 90 || rot == 270)
        outW?.pointee = Float(swapsAxes ? box.height : box.width)
        outH?.pointee = Float(swapsAxes ? box.width : box.height)
        outRot?.pointee = Int32(rot)
        return 0
    }
}

@_cdecl("folio_pdf_render_tile")
public func folio_pdf_render_tile(
    _ handle: UnsafeMutableRawPointer?, _ pageIdx: Int32,
    _ nx: Float, _ ny: Float, _ nw: Float, _ nh: Float, _ scale: Float,
    _ outW: UnsafeMutablePointer<Int32>?, _ outH: UnsafeMutablePointer<Int32>?, _ outLen: UnsafeMutablePointer<Int32>?
) -> UnsafeMutablePointer<UInt8>? {
    autoreleasepool {
        guard let handle = handle, pageIdx >= 0 else { return nil }
        guard nx.isFinite, ny.isFinite, nw.isFinite, nh.isFinite, scale.isFinite,
              nx >= 0, ny >= 0, nw > 0, nh > 0, nx + nw <= 1.0001, ny + nh <= 1.0001,
              scale >= 0.25, scale <= 4.0 else { return nil }
        let doc = Unmanaged<FolioPdfDoc>.fromOpaque(handle).takeUnretainedValue().document
        guard let page = doc.page(at: Int(pageIdx)) else { return nil }
        let box = page.bounds(for: .mediaBox)
        let rot = ((page.rotation % 360) + 360) % 360
        let swapsAxes = (rot == 90 || rot == 270)
        let effW = swapsAxes ? Double(box.height) : Double(box.width)
        let effH = swapsAxes ? Double(box.width) : Double(box.height)
        guard effW.isFinite, effH.isFinite, effW > 0, effH > 0 else { return nil }
        let rawW = ceil(effW * Double(nw) * Double(scale))
        let rawH = ceil(effH * Double(nh) * Double(scale))
        guard rawW.isFinite, rawH.isFinite,
              rawW >= 1, rawH >= 1, rawW <= 2048, rawH <= 2048 else { return nil }
        let pxW = Int(rawW)
        let pxH = Int(rawH)
        let byteCount = pxW * pxH * 4
        guard byteCount <= 16 * 1024 * 1024 else { return nil }
        let cropOriginX = Double(nx) * effW
        let cropOriginY = Double(1.0 - ny - nh) * effH
        guard cropOriginX.isFinite, cropOriginY.isFinite else { return nil }

        let ptr = UnsafeMutablePointer<UInt8>.allocate(capacity: byteCount)
        // Single opaque white RGBA (255, 255, 255, 255) fill avoids a second full-tile CGContext fill pass.
        ptr.initialize(repeating: 255, count: byteCount)
        let colorSpace = CGColorSpaceCreateDeviceRGB()
        let bitmapInfo = CGImageAlphaInfo.premultipliedLast.rawValue
        guard let ctx = CGContext(data: ptr, width: pxW, height: pxH, bitsPerComponent: 8, bytesPerRow: pxW * 4, space: colorSpace, bitmapInfo: bitmapInfo) else {
            ptr.deallocate(); return nil
        }
        ctx.scaleBy(x: CGFloat(scale), y: CGFloat(scale))
        // `PDFPage.draw(with: .mediaBox, to:)` already applies `page.transform(for: .mediaBox)`
        // internally (handling both `page.rotation` and non-zero `mediaBox.origin`) so the page
        // lands in `(0, 0, effW, effH)`. Only apply the normalized tile crop offset here.
        ctx.translateBy(x: -CGFloat(cropOriginX), y: -CGFloat(cropOriginY))
        page.draw(with: .mediaBox, to: ctx)
        outW?.pointee = Int32(pxW)
        outH?.pointee = Int32(pxH)
        outLen?.pointee = Int32(byteCount)
        return ptr
    }
}

@_cdecl("folio_pdf_render_page_jpeg")
public func folio_pdf_render_page_jpeg(
    _ handle: UnsafeMutableRawPointer?, _ pageIdx: Int32,
    _ dpi: Float, _ maxEdgePx: Int32, _ quality: Float,
    _ outW: UnsafeMutablePointer<Int32>?, _ outH: UnsafeMutablePointer<Int32>?, _ outLen: UnsafeMutablePointer<Int32>?
) -> UnsafeMutablePointer<UInt8>? {
    autoreleasepool {
        guard let handle = handle, pageIdx >= 0, dpi.isFinite, quality.isFinite else { return nil }
        let doc = Unmanaged<FolioPdfDoc>.fromOpaque(handle).takeUnretainedValue().document
        guard let page = doc.page(at: Int(pageIdx)) else { return nil }
        let box = page.bounds(for: .mediaBox)
        let rot = ((page.rotation % 360) + 360) % 360
        let swapsAxes = (rot == 90 || rot == 270)
        let effW = swapsAxes ? Double(box.height) : Double(box.width)
        let effH = swapsAxes ? Double(box.width) : Double(box.height)
        guard effW.isFinite, effH.isFinite, effW > 0, effH > 0,
              effW <= 100_000.0, effH <= 100_000.0 else { return nil }

        let clampedDpi = Double(max(72.0, min(300.0, dpi)))
        let maxEdge = Double(max(64, min(2048, Int(maxEdgePx))))
        var scale = clampedDpi / 72.0
        let maxRaw = max(effW, effH) * scale
        guard maxRaw.isFinite, maxRaw > 0 else { return nil }
        if maxRaw > maxEdge {
            scale = maxEdge / max(effW, effH)
        }
        let rawW = min(maxEdge, ceil(effW * scale))
        let rawH = min(maxEdge, ceil(effH * scale))
        guard rawW.isFinite, rawH.isFinite,
              rawW >= 1, rawH >= 1, rawW <= maxEdge, rawH <= maxEdge else { return nil }
        let pxW = Int(rawW)
        let pxH = Int(rawH)
        let byteCount = pxW * pxH * 4
        guard byteCount <= 16 * 1024 * 1024 else { return nil }

        let buffer = UnsafeMutablePointer<UInt8>.allocate(capacity: byteCount)
        defer { buffer.deallocate() }
        buffer.initialize(repeating: 255, count: byteCount)
        let colorSpace = CGColorSpaceCreateDeviceRGB()
        let bitmapInfo = CGImageAlphaInfo.noneSkipLast.rawValue
        guard let ctx = CGContext(
            data: buffer,
            width: pxW,
            height: pxH,
            bitsPerComponent: 8,
            bytesPerRow: pxW * 4,
            space: colorSpace,
            bitmapInfo: bitmapInfo
        ) else { return nil }
        ctx.interpolationQuality = .high
        ctx.scaleBy(x: CGFloat(scale), y: CGFloat(scale))
        page.draw(with: .mediaBox, to: ctx)
        guard let image = ctx.makeImage() else { return nil }

        guard let jpegData = CFDataCreateMutable(nil, 0),
              let dest = CGImageDestinationCreateWithData(jpegData, "public.jpeg" as CFString, 1, nil) else {
            return nil
        }
        let clampedQuality = max(0.1, min(1.0, Double(quality)))
        let options: [CFString: Any] = [kCGImageDestinationLossyCompressionQuality: clampedQuality]
        CGImageDestinationAddImage(dest, image, options as CFDictionary)
        guard CGImageDestinationFinalize(dest) else { return nil }

        let data = jpegData as Data
        guard let ptr = allocCopy(data, outLen: outLen) else { return nil }
        outW?.pointee = Int32(pxW)
        outH?.pointee = Int32(pxH)
        return ptr
    }
}

@_cdecl("folio_pdf_extract_line_rects_json")
public func folio_pdf_extract_line_rects_json(_ handle: UnsafeMutableRawPointer?, _ pageIdx: Int32, _ outLen: UnsafeMutablePointer<Int32>?) -> UnsafeMutablePointer<UInt8>? {
    autoreleasepool {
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
    autoreleasepool {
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
}

@_cdecl("folio_pdf_free_buffer")
public func folio_pdf_free_buffer(_ ptr: UnsafeMutableRawPointer?, _ len: Int32) {
    guard let ptr = ptr, len > 0 else { return }
    ptr.deallocate()
}

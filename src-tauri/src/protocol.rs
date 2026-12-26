use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

use folio_core::{
    guess_mime_type, parse_tile_query, plan_protocol_response, resolve_safe_path,
    NativePdfBackend, PdfNativeError, ProtocolUtilError, RangeResponsePlan, TileCache,
    MAX_PROTOCOL_CHUNK_BYTES,
};
use tauri::http::{header, Method, Request, Response, StatusCode};

/// Serve local library/asset files and native PDF tiles over `folio://`:
/// - `folio://tile/<doc_id>/<page_idx>?x=0&y=0&w=1&h=1&scale=1.5&dark=1`
/// - `folio://localhost/<relative-path>` (bounded Range `206` + symlink/traversal guard)
pub fn handle_folio_protocol(
    asset_root: &Path,
    pdf_backend: &dyn NativePdfBackend,
    tile_cache: &TileCache,
    request: Request<Vec<u8>>,
) -> Response<Vec<u8>> {
    if request.uri().host() == Some("tile") {
        return handle_tile_request(pdf_backend, tile_cache, &request);
    }

    let is_head = request.method() == Method::HEAD;
    let raw_path = request.uri().path();
    let decoded = percent_decode(raw_path);
    // Strip exactly one URI root slash so `folio://localhost/book1/page.webp` maps
    // to relative path `book1/page.webp`, while `//etc/passwd` is still rejected.
    let relative_path = decoded.strip_prefix('/').unwrap_or(&decoded);

    let safe_path = match resolve_safe_path(asset_root, relative_path) {
        Ok(p) => p,
        Err(ProtocolUtilError::NotFound(_)) => {
            return plain_response(StatusCode::NOT_FOUND, "未找到文件。");
        }
        Err(ProtocolUtilError::PathTraversal(_)) => {
            return plain_response(StatusCode::FORBIDDEN, "路径越界，已拒绝访问。");
        }
        Err(ProtocolUtilError::Io(_)) => {
            return plain_response(StatusCode::INTERNAL_SERVER_ERROR, "无法读取文件路径。");
        }
    };

    let mut file = match File::open(&safe_path) {
        Ok(f) => f,
        Err(_) => return plain_response(StatusCode::NOT_FOUND, "无法打开文件。"),
    };

    let total_size = match file.metadata() {
        Ok(m) if m.is_file() => m.len(),
        _ => return plain_response(StatusCode::FORBIDDEN, "目标不是常规文件。"),
    };

    let mime = guess_mime_type(&safe_path);
    let range_val = request.headers().get(header::RANGE).and_then(|v| v.to_str().ok());

    match plan_protocol_response(range_val, total_size, MAX_PROTOCOL_CHUNK_BYTES) {
        RangeResponsePlan::NotSatisfiable { total_size } => Response::builder()
            .status(StatusCode::RANGE_NOT_SATISFIABLE)
            .header(header::CONTENT_RANGE, format!("bytes */{total_size}"))
            .header(header::ACCEPT_RANGES, "bytes")
            .header("X-Content-Type-Options", "nosniff")
            .body(Vec::new())
            .unwrap_or_else(|_| plain_response(StatusCode::RANGE_NOT_SATISFIABLE, "")),
        RangeResponsePlan::Partial { range, total_size } => {
            let chunk_len = range.len() as usize;
            let body = if is_head {
                Vec::new()
            } else {
                if file.seek(SeekFrom::Start(range.start)).is_err() {
                    return plain_response(StatusCode::INTERNAL_SERVER_ERROR, "文件定位失败。");
                }
                let mut buf = vec![0u8; chunk_len];
                if file.read_exact(&mut buf).is_err() {
                    return plain_response(StatusCode::INTERNAL_SERVER_ERROR, "读取文件分段失败。");
                }
                buf
            };
            Response::builder()
                .status(StatusCode::PARTIAL_CONTENT)
                .header(header::CONTENT_TYPE, mime)
                .header(header::ACCEPT_RANGES, "bytes")
                .header(header::CONTENT_RANGE, range.content_range_header(total_size))
                .header(header::CONTENT_LENGTH, chunk_len.to_string())
                .header("X-Content-Type-Options", "nosniff")
                .body(body)
                .unwrap_or_else(|_| plain_response(StatusCode::INTERNAL_SERVER_ERROR, "响应构建失败。"))
        }
        RangeResponsePlan::Full { total_size } => {
            if !is_head && total_size > 64 * 1024 * 1024 {
                return plain_response(
                    StatusCode::PAYLOAD_TOO_LARGE,
                    "文件超过 64 MiB，请使用 HTTP Range 分段读取。",
                );
            }
            let body = if is_head {
                Vec::new()
            } else {
                let mut buf = Vec::with_capacity(total_size as usize);
                if file.read_to_end(&mut buf).is_err() {
                    return plain_response(StatusCode::INTERNAL_SERVER_ERROR, "读取文件失败。");
                }
                buf
            };
            Response::builder()
                .status(StatusCode::OK)
                .header(header::CONTENT_TYPE, mime)
                .header(header::ACCEPT_RANGES, "bytes")
                .header(header::CONTENT_LENGTH, total_size.to_string())
                .header("X-Content-Type-Options", "nosniff")
                .body(body)
                .unwrap_or_else(|_| plain_response(StatusCode::INTERNAL_SERVER_ERROR, "响应构建失败。"))
        }
    }
}

fn handle_tile_request(
    pdf_backend: &dyn NativePdfBackend,
    tile_cache: &TileCache,
    request: &Request<Vec<u8>>,
) -> Response<Vec<u8>> {
    if !pdf_backend.is_available() {
        return plain_response(StatusCode::NOT_IMPLEMENTED, "当前平台未启用原生 PDF 桥接。");
    }
    let path = request.uri().path().trim_matches('/');
    let mut parts = path.split('/');
    let Some(doc_id) = parts.next() else {
        return plain_response(StatusCode::BAD_REQUEST, "缺少文档标识。");
    };
    let Some(page_str) = parts.next() else {
        return plain_response(StatusCode::BAD_REQUEST, "缺少页码。");
    };
    if parts.next().is_some() {
        return plain_response(StatusCode::BAD_REQUEST, "瓦片路径格式无效。");
    }
    let Ok(page_idx) = page_str.parse::<u32>() else {
        return plain_response(StatusCode::BAD_REQUEST, "页码格式无效。");
    };
    let req = match parse_tile_query(doc_id, page_idx, request.uri().query()) {
        Ok(r) => r,
        Err(err) => return plain_response(StatusCode::BAD_REQUEST, &err.to_string()),
    };
    let key = req.cache_key();
    let tile = if let Some(hit) = tile_cache.get(&key) {
        hit
    } else {
        match pdf_backend.render_tile(&req) {
            Ok(rendered) => {
                tile_cache.insert(key, rendered.clone());
                rendered
            }
            Err(PdfNativeError::UnsupportedPlatform) => {
                return plain_response(StatusCode::NOT_IMPLEMENTED, "当前平台未启用原生 PDF 桥接。");
            }
            Err(PdfNativeError::DocumentNotOpen(_)) => {
                return plain_response(StatusCode::NOT_FOUND, "文档未打开。");
            }
            Err(err) => return plain_response(StatusCode::INTERNAL_SERVER_ERROR, &err.to_string()),
        }
    };

    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "image/png")
        .header(header::CACHE_CONTROL, "private, max-age=3600")
        .header("X-Content-Type-Options", "nosniff")
        .header(header::CONTENT_LENGTH, tile.png_bytes.len().to_string())
        .body(tile.png_bytes)
        .unwrap_or_else(|_| plain_response(StatusCode::INTERNAL_SERVER_ERROR, "响应构建失败。"))
}

fn plain_response(status: StatusCode, msg: &str) -> Response<Vec<u8>> {
    Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, "text/plain; charset=utf-8")
        .header("X-Content-Type-Options", "nosniff")
        .body(msg.as_bytes().to_vec())
        .expect("valid static response")
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2])) {
                out.push((hi << 4) | lo);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

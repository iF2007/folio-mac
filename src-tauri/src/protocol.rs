use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

use folio_core::{
    guess_mime_type, parse_tile_query, percent_decode, plan_protocol_response, resolve_safe_path,
    NativePdfBackend, PdfNativeError, ProtocolUtilError, RangeResponsePlan, TileCache,
    MAX_PROTOCOL_CHUNK_BYTES,
};
use tauri::http::{header, Method, Request, Response, StatusCode};

pub fn handle_folio_protocol(
    asset_root: &Path,
    pdf_backend: &dyn NativePdfBackend,
    tile_cache: &TileCache,
    request: Request<Vec<u8>>,
) -> Response<Vec<u8>> {
    handle_folio_protocol_with_opener(asset_root, pdf_backend, tile_cache, request, None)
}

pub fn handle_folio_protocol_with_opener(
    asset_root: &Path,
    pdf_backend: &dyn NativePdfBackend,
    tile_cache: &TileCache,
    request: Request<Vec<u8>>,
    opener: Option<&dyn Fn(&str)>,
) -> Response<Vec<u8>> {
    if request.uri().host() == Some("tile") {
        return handle_tile_request(pdf_backend, tile_cache, &request, opener);
    }
    let is_head = request.method() == Method::HEAD;
    let decoded = percent_decode(request.uri().path());
    // Strip one leading slash so `//etc/passwd` stays rejected.
    let rel = decoded.strip_prefix('/').unwrap_or(&decoded);
    let safe_path = match resolve_safe_path(asset_root, rel) {
        Ok(p) => p,
        Err(ProtocolUtilError::NotFound(_)) => return plain(StatusCode::NOT_FOUND, "未找到文件。"),
        Err(ProtocolUtilError::PathTraversal(_)) => {
            return plain(StatusCode::FORBIDDEN, "路径越界，已拒绝访问。")
        }
        Err(ProtocolUtilError::Io(_)) => {
            return plain(StatusCode::INTERNAL_SERVER_ERROR, "无法读取文件路径。")
        }
    };
    let Ok(mut file) = File::open(&safe_path) else {
        return plain(StatusCode::NOT_FOUND, "无法打开文件。");
    };
    let total = match file.metadata() {
        Ok(m) if m.is_file() => m.len(),
        _ => return plain(StatusCode::FORBIDDEN, "目标不是常规文件。"),
    };
    let mime = guess_mime_type(&safe_path);
    let range_hdr = request
        .headers()
        .get(header::RANGE)
        .and_then(|v| v.to_str().ok());
    match plan_protocol_response(range_hdr, total, MAX_PROTOCOL_CHUNK_BYTES) {
        RangeResponsePlan::NotSatisfiable { total_size } => Response::builder()
            .status(StatusCode::RANGE_NOT_SATISFIABLE)
            .header(header::CONTENT_RANGE, format!("bytes */{total_size}"))
            .header(header::ACCEPT_RANGES, "bytes")
            .header("X-Content-Type-Options", "nosniff")
            .body(Vec::new())
            .unwrap_or_else(|_| plain(StatusCode::RANGE_NOT_SATISFIABLE, "")),
        RangeResponsePlan::Partial { range, total_size } => {
            let body = if is_head {
                Vec::new()
            } else {
                if file.seek(SeekFrom::Start(range.start)).is_err() {
                    return plain(StatusCode::INTERNAL_SERVER_ERROR, "文件定位失败。");
                }
                let mut buf = vec![0u8; range.len() as usize];
                if file.read_exact(&mut buf).is_err() {
                    return plain(StatusCode::INTERNAL_SERVER_ERROR, "读取文件分段失败。");
                }
                buf
            };
            file_resp(
                StatusCode::PARTIAL_CONTENT,
                mime,
                range.len(),
                body,
                Some(range.content_range_header(total_size)),
            )
        }
        RangeResponsePlan::Full { total_size } => {
            let body = if is_head {
                Vec::new()
            } else {
                let mut buf = Vec::with_capacity(total_size as usize);
                if file.read_to_end(&mut buf).is_err() {
                    return plain(StatusCode::INTERNAL_SERVER_ERROR, "读取文件失败。");
                }
                buf
            };
            file_resp(StatusCode::OK, mime, total_size, body, None)
        }
    }
}

fn file_resp(
    status: StatusCode,
    mime: &str,
    content_len: u64,
    body: Vec<u8>,
    content_range: Option<String>,
) -> Response<Vec<u8>> {
    let mut b = Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, mime)
        .header(header::ACCEPT_RANGES, "bytes")
        .header(header::CONTENT_LENGTH, content_len.to_string())
        .header("X-Content-Type-Options", "nosniff");
    if let Some(cr) = content_range {
        b = b.header(header::CONTENT_RANGE, cr);
    }
    let lower = mime.to_ascii_lowercase();
    if lower.contains("svg")
        || lower.starts_with("text/html")
        || lower.contains("javascript")
        || lower.contains("ecmascript")
    {
        b = b.header("Content-Security-Policy", "sandbox");
    }
    b.body(body)
        .unwrap_or_else(|_| plain(StatusCode::INTERNAL_SERVER_ERROR, "响应构建失败。"))
}

fn handle_tile_request(
    pdf_backend: &dyn NativePdfBackend,
    tile_cache: &TileCache,
    request: &Request<Vec<u8>>,
    opener: Option<&dyn Fn(&str)>,
) -> Response<Vec<u8>> {
    if !pdf_backend.is_available() {
        return plain(StatusCode::NOT_IMPLEMENTED, "当前平台未启用原生 PDF 桥接。");
    }
    let mut parts = request.uri().path().trim_matches('/').split('/');
    let (Some(doc_id), Some(page_str), None) = (parts.next(), parts.next(), parts.next()) else {
        return plain(StatusCode::BAD_REQUEST, "瓦片路径格式无效。");
    };
    let Ok(page_idx) = page_str.parse::<u32>() else {
        return plain(StatusCode::BAD_REQUEST, "页码格式无效。");
    };
    let req = match parse_tile_query(doc_id, page_idx, request.uri().query()) {
        Ok(r) => r,
        Err(err) => return plain(StatusCode::BAD_REQUEST, &err.to_string()),
    };
    let key = req.cache_key();
    let tile = if let Some(hit) = tile_cache.get(&key) {
        hit
    } else {
        let res = match pdf_backend.render_display_tile(&req) {
            Err(PdfNativeError::DocumentNotOpen(_)) => match opener {
                Some(open) => {
                    open(&req.doc_id);
                    pdf_backend.render_display_tile(&req)
                }
                None => Err(PdfNativeError::DocumentNotOpen(req.doc_id.clone())),
            },
            other => other,
        };
        match res {
            Ok(rendered) => {
                tile_cache.insert(key, rendered.clone());
                rendered
            }
            Err(PdfNativeError::UnsupportedPlatform) => {
                return plain(StatusCode::NOT_IMPLEMENTED, "当前平台未启用原生 PDF 桥接。");
            }
            Err(PdfNativeError::DocumentNotOpen(_)) => {
                return plain(StatusCode::NOT_FOUND, "文档未打开。");
            }
            Err(err) => return plain(StatusCode::INTERNAL_SERVER_ERROR, &err.to_string()),
        }
    };
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, tile.content_type())
        .header(header::CACHE_CONTROL, "private, max-age=3600")
        .header("X-Content-Type-Options", "nosniff")
        .header(header::CONTENT_LENGTH, tile.png_bytes.len().to_string())
        .body(tile.png_bytes)
        .unwrap_or_else(|_| plain(StatusCode::INTERNAL_SERVER_ERROR, "响应构建失败。"))
}

fn plain(status: StatusCode, msg: &str) -> Response<Vec<u8>> {
    Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, "text/plain; charset=utf-8")
        .header("X-Content-Type-Options", "nosniff")
        .body(msg.as_bytes().to_vec())
        .expect("valid static response")
}

#[cfg(test)]
mod tests {
    use super::*;
    use folio_core::FallbackPdfBackend;

    #[test]
    fn folio_protocol_sets_nosniff_and_sandbox_csp_for_active_content() {
        let dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../target/test_tmp")
            .join(format!("proto_{}", folio_core::new_uuid()));
        std::fs::create_dir_all(dir.join("bk1")).unwrap();
        std::fs::write(dir.join("bk1/fig.svg"), b"<svg></svg>").unwrap();
        std::fs::write(dir.join("bk1/page.html"), b"<html></html>").unwrap();
        std::fs::write(dir.join("bk1/note.txt"), b"hello world").unwrap();

        let backend = FallbackPdfBackend;
        let cache = TileCache::default();

        let svg_req = Request::builder()
            .uri("folio://localhost/bk1/fig.svg")
            .body(Vec::new())
            .unwrap();
        let svg_resp = handle_folio_protocol(&dir, &backend, &cache, svg_req);
        assert_eq!(svg_resp.status(), StatusCode::OK);
        assert_eq!(
            svg_resp
                .headers()
                .get("X-Content-Type-Options")
                .and_then(|v| v.to_str().ok()),
            Some("nosniff")
        );
        assert_eq!(
            svg_resp
                .headers()
                .get("Content-Security-Policy")
                .and_then(|v| v.to_str().ok()),
            Some("sandbox")
        );

        let html_req = Request::builder()
            .uri("folio://localhost/bk1/page.html")
            .body(Vec::new())
            .unwrap();
        let html_resp = handle_folio_protocol(&dir, &backend, &cache, html_req);
        assert_eq!(
            html_resp
                .headers()
                .get("Content-Security-Policy")
                .and_then(|v| v.to_str().ok()),
            Some("sandbox")
        );

        let txt_req = Request::builder()
            .uri("folio://localhost/bk1/note.txt")
            .header(header::RANGE, "bytes=0-4")
            .body(Vec::new())
            .unwrap();
        let txt_resp = handle_folio_protocol(&dir, &backend, &cache, txt_req);
        assert_eq!(txt_resp.status(), StatusCode::PARTIAL_CONTENT);
        assert_eq!(txt_resp.body(), b"hello");
        assert!(txt_resp.headers().get("Content-Security-Policy").is_none());

        let trav_req = Request::builder()
            .uri("folio://localhost/%2e%2e/secret")
            .body(Vec::new())
            .unwrap();
        let trav_resp = handle_folio_protocol(&dir, &backend, &cache, trav_req);
        assert_eq!(trav_resp.status(), StatusCode::FORBIDDEN);

        let tile_req = Request::builder()
            .uri("folio://tile/bk1/0?x=0&y=0&w=1&h=1&scale=1")
            .body(Vec::new())
            .unwrap();
        let tile_resp = handle_folio_protocol(&dir, &backend, &cache, tile_req);
        assert_eq!(tile_resp.status(), StatusCode::NOT_IMPLEMENTED);

        let _ = std::fs::remove_dir_all(&dir);
    }
}

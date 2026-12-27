use std::borrow::Cow;
use std::path::{Component, Path, PathBuf};
use thiserror::Error;

/// Maximum single response chunk served by `folio://` (8 MiB) to bound memory
/// on the 16GB M1 Pro baseline.
pub const MAX_PROTOCOL_CHUNK_BYTES: u64 = 8 * 1024 * 1024;

/// Parsed single HTTP byte range (inclusive `start..=end`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ByteRange {
    pub start: u64,
    pub end: u64,
}

impl ByteRange {
    #[inline]
    pub fn len(&self) -> u64 {
        self.end - self.start + 1
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn content_range_header(&self, total_size: u64) -> String {
        format!("bytes {}-{}/{}", self.start, self.end, total_size)
    }
}

#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum RangeParseError {
    #[error("Range 头格式无效")]
    Malformed,
    #[error("请求范围超出文件大小")]
    Unsatisfiable,
}

/// Response plan computed for a `folio://` file request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RangeResponsePlan {
    /// Serve the entire file (`200 OK`) because `total_size <= max_chunk_bytes`.
    Full { total_size: u64 },
    /// Serve a bounded byte range (`206 Partial Content`).
    Partial { range: ByteRange, total_size: u64 },
    /// Requested range is unsatisfiable (`416 Range Not Satisfiable`).
    NotSatisfiable { total_size: u64 },
}

/// Plan a bounded `folio://` response following RFC 9110 §14.1.2:
/// - `RangeParseError::Malformed` is ignored and falls through to full-file handling.
/// - `RangeParseError::Unsatisfiable` yields `NotSatisfiable` (`416`).
/// - Open-ended ranges and full GETs exceeding `max_chunk_bytes` are capped to a
///   `206 Partial Content` chunk of at most `max_chunk_bytes` bytes.
pub fn plan_protocol_response(
    range_header: Option<&str>,
    total_size: u64,
    max_chunk_bytes: u64,
) -> RangeResponsePlan {
    let chunk_cap = max_chunk_bytes.max(1);

    if let Some(raw_range) = range_header {
        match parse_range_header(raw_range, total_size) {
            Ok(range) => {
                let capped_end = range
                    .end
                    .min(range.start.saturating_add(chunk_cap - 1))
                    .min(total_size - 1);
                return RangeResponsePlan::Partial {
                    range: ByteRange {
                        start: range.start,
                        end: capped_end,
                    },
                    total_size,
                };
            }
            Err(RangeParseError::Unsatisfiable) => {
                return RangeResponsePlan::NotSatisfiable { total_size };
            }
            Err(RangeParseError::Malformed) => {
                // RFC 9110 §14.1.2: ignore syntactically invalid Range header.
            }
        }
    }

    if total_size <= chunk_cap {
        RangeResponsePlan::Full { total_size }
    } else {
        RangeResponsePlan::Partial {
            range: ByteRange {
                start: 0,
                end: chunk_cap - 1,
            },
            total_size,
        }
    }
}

#[inline]
fn parse_ascii_digits_u64(s: &str) -> Result<u64, RangeParseError> {
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
        return Err(RangeParseError::Malformed);
    }
    s.parse::<u64>().map_err(|_| RangeParseError::Malformed)
}

/// Parse an HTTP `Range: bytes=...` header against `total_size`.
///
/// Strictly follows RFC 9110 grammar for single byte ranges:
/// - `bytes` unit is matched case-insensitively (`eq_ignore_ascii_case`)
/// - Only pure ASCII digits are accepted (rejects leading `+` and inner whitespace)
/// - Supports `bytes=start-end`, `bytes=start-`, `bytes=-suffix`
pub fn parse_range_header(header: &str, total_size: u64) -> Result<ByteRange, RangeParseError> {
    let trimmed = header.trim_matches(|c| c == ' ' || c == '\t');
    let (unit, spec) = trimmed.split_once('=').ok_or(RangeParseError::Malformed)?;
    if !unit.eq_ignore_ascii_case("bytes") {
        return Err(RangeParseError::Malformed);
    }

    // Only single range serving is needed for PDF/tile streaming.
    if spec.contains(',') {
        return Err(RangeParseError::Malformed);
    }

    let (start_s, end_s) = spec.split_once('-').ok_or(RangeParseError::Malformed)?;

    let parsed = match (start_s.is_empty(), end_s.is_empty()) {
        (true, true) => return Err(RangeParseError::Malformed),
        (true, false) => {
            // Suffix range: bytes=-N
            let suffix = parse_ascii_digits_u64(end_s)?;
            if total_size == 0 || suffix == 0 {
                return Err(RangeParseError::Unsatisfiable);
            }
            let len = suffix.min(total_size);
            ByteRange {
                start: total_size - len,
                end: total_size - 1,
            }
        }
        (false, true) => {
            // Open-ended range: bytes=N-
            let start = parse_ascii_digits_u64(start_s)?;
            if total_size == 0 || start >= total_size {
                return Err(RangeParseError::Unsatisfiable);
            }
            ByteRange {
                start,
                end: total_size - 1,
            }
        }
        (false, false) => {
            let start = parse_ascii_digits_u64(start_s)?;
            let end = parse_ascii_digits_u64(end_s)?;
            if total_size == 0 || start > end || start >= total_size {
                return Err(RangeParseError::Unsatisfiable);
            }
            ByteRange {
                start,
                end: end.min(total_size - 1),
            }
        }
    };

    Ok(parsed)
}

#[derive(Debug, Error)]
pub enum ProtocolUtilError {
    #[error("路径非法或包含越界访问: {0}")]
    PathTraversal(String),
    #[error("文件不存在: {0}")]
    NotFound(String),
    #[error("路径解析失败: {0}")]
    Io(#[from] std::io::Error),
}

/// Safely resolve a relative URI path under `root_dir`, rejecting absolute paths,
/// leading `/`, null bytes, backslashes, `..` traversal, and symlinks escaping `root_dir`.
pub fn resolve_safe_path(
    root_dir: &Path,
    relative_path: &str,
) -> Result<PathBuf, ProtocolUtilError> {
    if relative_path.is_empty()
        || relative_path.starts_with('/')
        || relative_path.contains('\0')
        || relative_path.contains('\\')
    {
        return Err(ProtocolUtilError::PathTraversal(relative_path.to_string()));
    }

    let rel = Path::new(relative_path);
    let mut normalized = PathBuf::new();

    for comp in rel.components() {
        match comp {
            Component::Normal(part) => normalized.push(part),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(ProtocolUtilError::PathTraversal(relative_path.to_string()));
            }
        }
    }

    if normalized.as_os_str().is_empty() {
        return Err(ProtocolUtilError::PathTraversal(relative_path.to_string()));
    }

    let canonical_root = std::fs::canonicalize(root_dir)?;
    let candidate = canonical_root.join(normalized);
    if !candidate.exists() {
        return Err(ProtocolUtilError::NotFound(relative_path.to_string()));
    }

    let canonical_target = std::fs::canonicalize(&candidate)?;
    if !canonical_target.starts_with(&canonical_root) {
        return Err(ProtocolUtilError::PathTraversal(relative_path.to_string()));
    }
    Ok(canonical_target)
}

/// Decode percent-encoded URI path/href segments (`%XX`), borrowing input
/// with zero allocation when no `%` is present.
pub fn percent_decode(input: &str) -> Cow<'_, str> {
    if !input.as_bytes().contains(&b'%') {
        return Cow::Borrowed(input);
    }
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(hi), Some(lo)) = (hex_nibble(bytes[i + 1]), hex_nibble(bytes[i + 2])) {
                out.push((hi << 4) | lo);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    Cow::Owned(
        String::from_utf8(out)
            .unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned()),
    )
}

#[inline]
fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// Guess MIME type for local assets served via `folio://`.
pub fn guess_mime_type(path: &Path) -> &'static str {
    match path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .as_deref()
    {
        Some("pdf") => "application/pdf",
        Some("epub") => "application/epub+zip",
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("webp") => "image/webp",
        Some("svg") => "image/svg+xml",
        Some("json") => "application/json",
        Some("html" | "htm") => "text/html; charset=utf-8",
        Some("css") => "text/css; charset=utf-8",
        Some("js" | "mjs") => "text/javascript; charset=utf-8",
        Some("wasm") => "application/wasm",
        _ => "application/octet-stream",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn parse_range_handles_bounded_open_suffix_and_errors() {
        assert_eq!(
            parse_range_header("bytes=0-9", 100),
            Ok(ByteRange { start: 0, end: 9 })
        );
        assert_eq!(
            parse_range_header("bytes=90-999", 100),
            Ok(ByteRange { start: 90, end: 99 })
        );
        assert_eq!(
            parse_range_header("bytes=50-", 100),
            Ok(ByteRange { start: 50, end: 99 })
        );
        assert_eq!(
            parse_range_header("bytes=-16", 100),
            Ok(ByteRange { start: 84, end: 99 })
        );
        assert_eq!(
            parse_range_header("bytes=-500", 100),
            Ok(ByteRange { start: 0, end: 99 })
        );
        assert_eq!(
            ByteRange { start: 0, end: 9 }.content_range_header(100),
            "bytes 0-9/100"
        );
        assert_eq!(
            parse_range_header("bytes=100-", 100),
            Err(RangeParseError::Unsatisfiable)
        );
        assert_eq!(
            parse_range_header("bytes=20-10", 100),
            Err(RangeParseError::Unsatisfiable)
        );
        assert_eq!(
            parse_range_header("bytes=0-5", 0),
            Err(RangeParseError::Unsatisfiable)
        );
        assert_eq!(
            parse_range_header("items=0-5", 100),
            Err(RangeParseError::Malformed)
        );
        assert_eq!(
            parse_range_header("bytes=0-1,2-3", 100),
            Err(RangeParseError::Malformed)
        );
    }

    #[test]
    fn resolve_safe_path_blocks_traversal_and_symlink_escape() {
        let base = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/test_tmp")
            .join(format!("folio_proto_test_{}", uuid::Uuid::new_v4()));
        let root = base.join("library");
        let outside = base.join("outside.txt");
        fs::create_dir_all(root.join("book1")).unwrap();
        fs::write(root.join("book1/page.webp"), b"ok").unwrap();
        fs::write(&outside, b"secret").unwrap();

        let resolved = resolve_safe_path(&root, "book1/page.webp").unwrap();
        assert!(resolved.ends_with("book1/page.webp"));

        assert!(matches!(
            resolve_safe_path(&root, "../outside.txt"),
            Err(ProtocolUtilError::PathTraversal(_))
        ));
        assert!(matches!(
            resolve_safe_path(&root, "book1/../../outside.txt"),
            Err(ProtocolUtilError::PathTraversal(_))
        ));
        assert!(matches!(
            resolve_safe_path(&root, "book1\\page.webp"),
            Err(ProtocolUtilError::PathTraversal(_))
        ));

        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&outside, root.join("escape.txt")).unwrap();
            assert!(matches!(
                resolve_safe_path(&root, "escape.txt"),
                Err(ProtocolUtilError::PathTraversal(_))
            ));
        }

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn parse_range_strictly_follows_rfc_9110() {
        assert_eq!(
            parse_range_header("Bytes=0-4", 100),
            Ok(ByteRange { start: 0, end: 4 })
        );
        assert_eq!(
            parse_range_header("bYtEs=10-19", 100),
            Ok(ByteRange { start: 10, end: 19 })
        );
        assert_eq!(
            parse_range_header("bytes=0-5 ", 100),
            Ok(ByteRange { start: 0, end: 5 })
        );
        for malformed in [
            "bytes=+0-+5",
            "bytes=-+5",
            "bytes= 0 - 5 ",
            "bytes=0 -5",
            "bytes=0- 5",
            "bytes= 0-5",
            "bytes =0-5",
            "\nbytes=0-5",
            "bytes=0-5\r",
            "\u{00a0}bytes=0-5",
        ] {
            assert_eq!(
                parse_range_header(malformed, 100),
                Err(RangeParseError::Malformed),
                "expected Malformed for {malformed:?}"
            );
        }
    }

    #[test]
    fn resolve_safe_path_rejects_leading_slash() {
        let base = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/test_tmp")
            .join(format!("folio_proto_slash_{}", uuid::Uuid::new_v4()));
        let root = base.join("library");
        fs::create_dir_all(root.join("book1")).unwrap();
        fs::write(root.join("book1/page.webp"), b"ok").unwrap();

        assert!(matches!(
            resolve_safe_path(&root, "/etc/passwd"),
            Err(ProtocolUtilError::PathTraversal(_))
        ));
        assert!(matches!(
            resolve_safe_path(&root, "/book1/page.webp"),
            Err(ProtocolUtilError::PathTraversal(_))
        ));
        assert!(matches!(
            resolve_safe_path(&root, "//book1/page.webp"),
            Err(ProtocolUtilError::PathTraversal(_))
        ));

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn plan_protocol_response_handles_malformed_and_chunk_cap() {
        let cap = MAX_PROTOCOL_CHUNK_BYTES; // 8 MiB
        let big = cap * 3 + 10;

        // Small full GET -> 200 OK
        assert_eq!(
            plan_protocol_response(None, 1024, cap),
            RangeResponsePlan::Full { total_size: 1024 }
        );

        // Huge full GET -> 206 capped to first 8 MiB
        assert_eq!(
            plan_protocol_response(None, big, cap),
            RangeResponsePlan::Partial {
                range: ByteRange {
                    start: 0,
                    end: cap - 1
                },
                total_size: big
            }
        );

        // Open-ended range on huge file -> 206 capped to 8 MiB chunk
        assert_eq!(
            plan_protocol_response(Some("bytes=100-"), big, cap),
            RangeResponsePlan::Partial {
                range: ByteRange {
                    start: 100,
                    end: 100 + cap - 1
                },
                total_size: big
            }
        );

        // Malformed Range ignored per RFC 9110 §14.1.2 (falls through to full/capped)
        assert_eq!(
            plan_protocol_response(Some("bytes=+0-+5"), 1024, cap),
            RangeResponsePlan::Full { total_size: 1024 }
        );
        assert_eq!(
            plan_protocol_response(Some("bytes=+0-+5"), big, cap),
            RangeResponsePlan::Partial {
                range: ByteRange {
                    start: 0,
                    end: cap - 1
                },
                total_size: big
            }
        );

        // Unsatisfiable Range -> 416
        assert_eq!(
            plan_protocol_response(Some("bytes=9999-"), 1024, cap),
            RangeResponsePlan::NotSatisfiable { total_size: 1024 }
        );
    }

    #[test]
    fn percent_decode_borrows_plain_and_decodes_utf8_and_malformed() {
        assert!(matches!(
            percent_decode("books/plain-name.pdf"),
            Cow::Borrowed("books/plain-name.pdf")
        ));
        assert_eq!(
            percent_decode("Text/ch%201%2B%E4%B8%AD%E6%96%87.xhtml"),
            "Text/ch 1+中文.xhtml"
        );
        // Malformed or incomplete `%` sequences are preserved verbatim.
        assert_eq!(percent_decode("100%25_%ZZ_%2_%"), "100%_%ZZ_%2_%");
        // Invalid UTF-8 bytes fall back lossily without panicking.
        assert_eq!(percent_decode("a%FFb"), "a\u{FFFD}b");
    }
}

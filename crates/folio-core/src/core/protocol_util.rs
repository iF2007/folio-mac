use std::path::{Component, Path, PathBuf};
use thiserror::Error;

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

/// Parse an HTTP `Range: bytes=...` header against `total_size`.
///
/// Supports:
/// - `bytes=start-end`
/// - `bytes=start-`
/// - `bytes=-suffix`
pub fn parse_range_header(header: &str, total_size: u64) -> Result<ByteRange, RangeParseError> {
    if total_size == 0 {
        return Err(RangeParseError::Unsatisfiable);
    }

    let trimmed = header.trim();
    let spec = trimmed
        .strip_prefix("bytes=")
        .or_else(|| trimmed.strip_prefix("BYTES="))
        .ok_or(RangeParseError::Malformed)?
        .trim();

    // Only single range serving is needed for PDF/tile streaming.
    if spec.contains(',') {
        return Err(RangeParseError::Malformed);
    }

    let (start_s, end_s) = spec.split_once('-').ok_or(RangeParseError::Malformed)?;
    let start_s = start_s.trim();
    let end_s = end_s.trim();

    match (start_s.is_empty(), end_s.is_empty()) {
        (true, true) => Err(RangeParseError::Malformed),
        (true, false) => {
            // Suffix range: bytes=-N
            let suffix: u64 = end_s.parse().map_err(|_| RangeParseError::Malformed)?;
            if suffix == 0 {
                return Err(RangeParseError::Unsatisfiable);
            }
            let len = suffix.min(total_size);
            Ok(ByteRange {
                start: total_size - len,
                end: total_size - 1,
            })
        }
        (false, true) => {
            // Open-ended range: bytes=N-
            let start: u64 = start_s.parse().map_err(|_| RangeParseError::Malformed)?;
            if start >= total_size {
                return Err(RangeParseError::Unsatisfiable);
            }
            Ok(ByteRange {
                start,
                end: total_size - 1,
            })
        }
        (false, false) => {
            let start: u64 = start_s.parse().map_err(|_| RangeParseError::Malformed)?;
            let end: u64 = end_s.parse().map_err(|_| RangeParseError::Malformed)?;
            if start > end || start >= total_size {
                return Err(RangeParseError::Unsatisfiable);
            }
            Ok(ByteRange {
                start,
                end: end.min(total_size - 1),
            })
        }
    }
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
/// null bytes, `..` traversal, and symlinks escaping `root_dir`.
pub fn resolve_safe_path(root_dir: &Path, relative_path: &str) -> Result<PathBuf, ProtocolUtilError> {
    if relative_path.is_empty() || relative_path.contains('\0') {
        return Err(ProtocolUtilError::PathTraversal(relative_path.to_string()));
    }
    if relative_path.contains('\\') {
        return Err(ProtocolUtilError::PathTraversal(relative_path.to_string()));
    }

    let trimmed = relative_path.trim_start_matches('/');
    let rel = Path::new(trimmed);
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
}

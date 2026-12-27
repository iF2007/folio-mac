//! Minimal EPUB 2/3 chapter extractor for local reading and search.
//!
//! Folio stores the original `.epub` and extracts spine XHTML into chapter HTML
//! plus plain text. No network access and no JavaScript execution.

use std::borrow::Cow;
use std::collections::HashMap;
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use zip::ZipArchive;

use crate::core::{decode_entity_at, decode_html_entities};

/// Hard upper bound for a single decompressed EPUB entry / chapter (16 MiB, prevents zip bombs).
pub const MAX_EPUB_CHAPTER_BYTES: usize = 16 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EpubChapter {
    pub index: u32,
    pub href: String,
    pub title: String,
    pub html: String,
    pub text: String,
}

#[derive(Debug, thiserror::Error)]
pub enum EpubError {
    #[error("无法打开 EPUB：{0}")]
    Io(#[from] std::io::Error),
    #[error("EPUB 压缩包无效：{0}")]
    Zip(#[from] zip::result::ZipError),
    #[error("{0}")]
    Invalid(String),
}

/// Extract spine chapters from an EPUB file.
pub fn extract_epub_chapters(path: &Path) -> Result<Vec<EpubChapter>, EpubError> {
    let file = File::open(path)?;
    let mut archive = ZipArchive::new(file)?;
    let (opf_dir, opf) = read_opf(&mut archive)?;

    let mut manifest: HashMap<Cow<'_, str>, Cow<'_, str>> = HashMap::new();
    for_each_tag_named(&opf, "item", |tag| {
        if let (Some(id), Some(href)) = (attr_in_tag(tag, "id"), attr_in_tag(tag, "href")) {
            manifest.insert(id, href);
        }
    });

    let mut spine: Vec<Cow<'_, str>> = Vec::new();
    for_each_tag_named(&opf, "itemref", |tag| {
        if let Some(idref) = attr_in_tag(tag, "idref") {
            spine.push(idref);
        }
    });
    if spine.is_empty() {
        return Err(EpubError::Invalid("EPUB 目录为空，无法阅读。".into()));
    }

    let mut chapters = Vec::with_capacity(spine.len());
    for (index, idref) in spine.iter().enumerate() {
        let Some(href) = manifest.get(idref) else {
            continue;
        };
        let zip_path = join_opf_href(&opf_dir, href);
        let html = match read_zip_string(&mut archive, &zip_path) {
            Ok(s) => s,
            Err(EpubError::Zip(zip::result::ZipError::FileNotFound)) => continue,
            Err(err) => return Err(err),
        };
        let text = html_to_text(&html);
        let title = chapter_title(&html).unwrap_or_else(|| format!("第 {} 章", index + 1));
        chapters.push(EpubChapter {
            index: index as u32,
            href: href.as_ref().to_string(),
            title,
            html,
            text,
        });
    }
    if chapters.is_empty() {
        return Err(EpubError::Invalid("EPUB 未能抽出任何章节。".into()));
    }
    Ok(chapters)
}

/// Extract a single spine chapter at `chapter_idx` without decompressing the rest of the book.
pub fn extract_epub_chapter_at(path: &Path, chapter_idx: u32) -> Result<EpubChapter, EpubError> {
    let file = File::open(path)?;
    let mut archive = ZipArchive::new(file)?;
    let (opf_dir, opf) = read_opf(&mut archive)?;

    let mut target_idref: Option<Cow<'_, str>> = None;
    let mut spine_seen = 0_u32;
    for_each_tag_named(&opf, "itemref", |tag| {
        if target_idref.is_some() {
            return;
        }
        if let Some(idref) = attr_in_tag(tag, "idref") {
            if spine_seen == chapter_idx {
                target_idref = Some(idref);
            }
            spine_seen += 1;
        }
    });
    if spine_seen == 0 {
        return Err(EpubError::Invalid("EPUB 目录为空，无法阅读。".into()));
    }
    let idref = target_idref
        .ok_or_else(|| EpubError::Invalid(format!("未找到第 {} 章。", chapter_idx + 1)))?;

    let mut target_href: Option<Cow<'_, str>> = None;
    for_each_tag_named(&opf, "item", |tag| {
        if target_href.is_some() {
            return;
        }
        if attr_in_tag(tag, "id").as_deref() == Some(idref.as_ref()) {
            target_href = attr_in_tag(tag, "href");
        }
    });
    let href = target_href
        .ok_or_else(|| EpubError::Invalid(format!("第 {} 章缺少清单路径。", chapter_idx + 1)))?;

    let zip_path = join_opf_href(&opf_dir, &href);
    let html = read_zip_string(&mut archive, &zip_path)?;
    let text = html_to_text(&html);
    let title = chapter_title(&html).unwrap_or_else(|| format!("第 {} 章", chapter_idx + 1));
    Ok(EpubChapter {
        index: chapter_idx,
        href: href.into_owned(),
        title,
        html,
        text,
    })
}

fn read_opf<R: Read + std::io::Seek>(
    archive: &mut ZipArchive<R>,
) -> Result<(PathBuf, String), EpubError> {
    let container = read_zip_string(archive, "META-INF/container.xml")?;
    let mut opf_path = None;
    for_each_tag_named(&container, "rootfile", |tag| {
        if opf_path.is_none() {
            opf_path = attr_in_tag(tag, "full-path").map(Cow::into_owned);
        }
    });
    let opf_path = opf_path
        .ok_or_else(|| EpubError::Invalid("EPUB 缺少 META-INF/container.xml 根文件。".into()))?;
    let opf = read_zip_string(archive, &opf_path)?;
    let opf_dir = Path::new(&opf_path)
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_default();
    Ok((opf_dir, opf))
}

fn read_zip_string<R: Read + std::io::Seek>(
    archive: &mut ZipArchive<R>,
    name: &str,
) -> Result<String, EpubError> {
    let file = archive.by_name(name)?;
    let cap = (file.size() as usize).min(MAX_EPUB_CHAPTER_BYTES);
    let mut buf = Vec::with_capacity(cap);
    file.take((MAX_EPUB_CHAPTER_BYTES + 1) as u64)
        .read_to_end(&mut buf)?;
    if buf.len() > MAX_EPUB_CHAPTER_BYTES {
        return Err(EpubError::Invalid(format!(
            "EPUB 条目 {name} 解压超过 {} MiB 上限。",
            MAX_EPUB_CHAPTER_BYTES / (1024 * 1024)
        )));
    }
    Ok(String::from_utf8(buf)
        .unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned()))
}

fn percent_decode(input: &str) -> Cow<'_, str> {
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

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn join_opf_href(opf_dir: &Path, href: &str) -> String {
    let no_frag = href.split(['#', '?']).next().unwrap_or(href);
    let decoded = percent_decode(no_frag);
    let normalized: Cow<'_, str> = if decoded.as_bytes().contains(&b'\\') {
        Cow::Owned(decoded.replace('\\', "/"))
    } else {
        decoded
    };

    let mut segments: Vec<Cow<'_, str>> = Vec::new();
    if !normalized.starts_with('/') {
        for comp in opf_dir.components() {
            if let std::path::Component::Normal(s) = comp {
                segments.push(s.to_string_lossy());
            }
        }
    }
    for seg in normalized.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                segments.pop();
            }
            normal => segments.push(Cow::Borrowed(normal)),
        }
    }
    let mut joined = String::with_capacity(normalized.len() + 16);
    for (idx, seg) in segments.iter().enumerate() {
        if idx > 0 {
            joined.push('/');
        }
        joined.push_str(seg);
    }
    joined
}

fn for_each_tag_named<'a>(xml: &'a str, name: &str, mut f: impl FnMut(&'a str)) {
    let bytes = xml.as_bytes();
    let name_bytes = name.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let Some(rel) = bytes[i..].iter().position(|&b| b == b'<') else {
            break;
        };
        i += rel;
        let after = i + 1 + name_bytes.len();
        if after <= bytes.len() && bytes[i + 1..after].eq_ignore_ascii_case(name_bytes) {
            let boundary_ok = after == bytes.len()
                || bytes[after].is_ascii_whitespace()
                || bytes[after] == b'>'
                || bytes[after] == b'/';
            if boundary_ok {
                if let Some(end_rel) = bytes[after..].iter().position(|&b| b == b'>') {
                    let end = after + end_rel;
                    f(&xml[i..=end]);
                    i = end + 1;
                    continue;
                } else {
                    break;
                }
            }
        }
        i += 1;
    }
}

fn attr_in_tag<'a>(tag: &'a str, attr: &str) -> Option<Cow<'a, str>> {
    let bytes = tag.as_bytes();
    let attr_bytes = attr.as_bytes();
    if attr_bytes.is_empty() || bytes.len() <= attr_bytes.len() + 2 {
        return None;
    }
    let mut i = 1; // skip leading '<'
    while i + attr_bytes.len() < bytes.len() {
        if bytes[i] == b'"' || bytes[i] == b'\'' {
            let quote = bytes[i];
            i += 1;
            while i < bytes.len() && bytes[i] != quote {
                i += 1;
            }
            if i < bytes.len() {
                i += 1;
            }
            continue;
        }
        if bytes[i - 1].is_ascii_whitespace()
            && bytes[i..i + attr_bytes.len()].eq_ignore_ascii_case(attr_bytes)
        {
            let mut pos = i + attr_bytes.len();
            while pos < bytes.len() && bytes[pos].is_ascii_whitespace() {
                pos += 1;
            }
            if pos < bytes.len() && bytes[pos] == b'=' {
                pos += 1;
                while pos < bytes.len() && bytes[pos].is_ascii_whitespace() {
                    pos += 1;
                }
                if pos < bytes.len() && (bytes[pos] == b'"' || bytes[pos] == b'\'') {
                    let quote = bytes[pos];
                    let val_start = pos + 1;
                    let mut val_end = val_start;
                    while val_end < bytes.len() && bytes[val_end] != quote {
                        val_end += 1;
                    }
                    if val_end < bytes.len() {
                        return Some(decode_html_entities(&tag[val_start..val_end]));
                    }
                }
            }
        }
        i += 1;
    }
    None
}

fn chapter_title(html: &str) -> Option<String> {
    for tag in ["h1", "h2", "title"] {
        if let Some(inner) = first_tag_inner(html, tag) {
            let text = html_to_text(inner);
            if !text.is_empty() {
                return Some(text);
            }
        }
    }
    None
}

fn first_tag_inner<'a>(html: &'a str, tag: &str) -> Option<&'a str> {
    let bytes = html.as_bytes();
    let tag_bytes = tag.as_bytes();
    let mut i = 0;
    while i + 1 + tag_bytes.len() < bytes.len() {
        let Some(rel) = bytes[i..].iter().position(|&b| b == b'<') else {
            break;
        };
        i += rel;
        let after = i + 1 + tag_bytes.len();
        if after < bytes.len()
            && bytes[i + 1..after].eq_ignore_ascii_case(tag_bytes)
            && (bytes[after].is_ascii_whitespace() || bytes[after] == b'>')
        {
            let close_open = bytes[after..].iter().position(|&b| b == b'>')? + after;
            let content_start = close_open + 1;
            let mut j = content_start;
            while j + 2 + tag_bytes.len() < bytes.len() {
                let Some(end_rel) = bytes[j..].iter().position(|&b| b == b'<') else {
                    break;
                };
                j += end_rel;
                let end_after = j + 2 + tag_bytes.len();
                if end_after < bytes.len()
                    && bytes[j + 1] == b'/'
                    && bytes[j + 2..end_after].eq_ignore_ascii_case(tag_bytes)
                    && (bytes[end_after].is_ascii_whitespace() || bytes[end_after] == b'>')
                {
                    return Some(&html[content_start..j]);
                }
                j += 1;
            }
            return None;
        }
        i += 1;
    }
    None
}

#[inline]
fn match_skip_open_tag(bytes: &[u8], i: usize) -> Option<(&'static [u8], usize)> {
    const SKIP_TAGS: [&[u8]; 3] = [b"head", b"script", b"style"];
    let name_start = i + 1;
    for &tag in &SKIP_TAGS {
        let end = name_start + tag.len();
        if end <= bytes.len() && bytes[name_start..end].eq_ignore_ascii_case(tag) {
            let next = bytes.get(end).copied();
            if next.is_none_or(|b| b == b'>' || b == b'/' || b.is_ascii_whitespace()) {
                return Some((tag, end));
            }
        }
    }
    None
}

/// Find the closing `>` of an opening/self-closing tag starting at `start`,
/// skipping any `>` characters inside quoted attribute values (`"..."` or `'...'`).
#[inline]
fn find_tag_end(bytes: &[u8], start: usize) -> Option<usize> {
    let mut i = start;
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'>' {
            return Some(i);
        }
        if b == b'"' || b == b'\'' {
            let quote = b;
            i += 1;
            while i < bytes.len() && bytes[i] != quote {
                i += 1;
            }
            if i >= bytes.len() {
                return None;
            }
        }
        i += 1;
    }
    None
}

/// Return true if the opening tag ending at `gt_pos` is XHTML self-closing (`.../>`).
#[inline]
fn is_self_closing_tag(bytes: &[u8], after_name: usize, gt_pos: usize) -> bool {
    let mut k = gt_pos;
    while k > after_name {
        k -= 1;
        let b = bytes[k];
        if !b.is_ascii_whitespace() {
            return b == b'/';
        }
    }
    false
}

/// Scan from `start` for `</tag` + optional ASCII whitespace + `>`, returning the byte
/// index immediately after `>`.
fn find_closing_tag_end(bytes: &[u8], start: usize, tag_name: &[u8]) -> Option<usize> {
    let mut scan = start;
    let min_len = 2 + tag_name.len() + 1; // "</" + tag + ">"
    while scan + min_len <= bytes.len() {
        let rel = bytes[scan..].iter().position(|&c| c == b'<')?;
        scan += rel;
        let after_name = scan + 2 + tag_name.len();
        if after_name < bytes.len()
            && bytes[scan + 1] == b'/'
            && bytes[scan + 2..after_name].eq_ignore_ascii_case(tag_name)
        {
            let mut pos = after_name;
            while pos < bytes.len() && bytes[pos].is_ascii_whitespace() {
                pos += 1;
            }
            if pos < bytes.len() && bytes[pos] == b'>' {
                return Some(pos + 1);
            }
        }
        scan += 1;
    }
    None
}

/// Scan from `start` (right after `<!--`) for `-->`, returning the byte index immediately after `-->`.
#[inline]
fn find_html_comment_end(bytes: &[u8], start: usize) -> Option<usize> {
    let mut scan = start;
    while scan + 3 <= bytes.len() {
        let rel = bytes[scan..].iter().position(|&c| c == b'-')?;
        scan += rel;
        if scan + 3 <= bytes.len() && bytes[scan + 1] == b'-' && bytes[scan + 2] == b'>' {
            return Some(scan + 3);
        }
        scan += 1;
    }
    None
}

/// Single-pass UTF-8 state machine converting XHTML to whitespace-collapsed plain text,
/// skipping HTML comments and `<head>`, `<script>`, and `<style>` blocks (including
/// XHTML self-closing tags and closing tags with trailing whitespace) and decoding
/// HTML/XML entities inline.
fn html_to_text(html: &str) -> String {
    let bytes = html.as_bytes();
    let mut out = String::with_capacity(bytes.len() / 2);
    let mut need_space = false;
    let mut i = 0;

    while i < bytes.len() {
        let b = bytes[i];
        if b == b'<' {
            // HTML comment: `<!-- ... -->`
            if bytes[i..].starts_with(b"<!--") {
                match find_html_comment_end(bytes, i + 4) {
                    Some(next_i) => {
                        i = next_i;
                        need_space = true;
                        continue;
                    }
                    None => break,
                }
            }
            // Skip blocks: `<head>`, `<script>`, `<style>` (supporting self-closing XHTML `<tag .../>`)
            if let Some((tag_name, after_name)) = match_skip_open_tag(bytes, i) {
                let Some(gt_pos) = find_tag_end(bytes, after_name) else {
                    break;
                };
                if is_self_closing_tag(bytes, after_name, gt_pos) {
                    i = gt_pos + 1;
                    need_space = true;
                    continue;
                }
                match find_closing_tag_end(bytes, gt_pos + 1, tag_name) {
                    Some(next_i) => {
                        i = next_i;
                        need_space = true;
                        continue;
                    }
                    None => break,
                }
            }
            if let Some(gt_pos) = find_tag_end(bytes, i + 1) {
                i = gt_pos + 1;
                need_space = true;
                continue;
            }
            break;
        }
        if b == b'&' {
            if let Some((ch, consumed)) = decode_entity_at(&html[i + 1..]) {
                if ch.is_whitespace() {
                    need_space = true;
                } else {
                    if need_space && !out.is_empty() {
                        out.push(' ');
                    }
                    need_space = false;
                    out.push(ch);
                }
                i += 1 + consumed;
                continue;
            }
            if need_space && !out.is_empty() {
                out.push(' ');
            }
            need_space = false;
            out.push('&');
            i += 1;
            continue;
        }
        if b.is_ascii_whitespace() {
            need_space = true;
            i += 1;
            while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            continue;
        }

        // Fast-copy a contiguous run of non-whitespace plain text bytes (ASCII + UTF-8).
        let start = i;
        let mut run_end = i;
        let mut hit_unicode_ws = false;
        while i < bytes.len() {
            let c = bytes[i];
            if c < 0x80 {
                if c == b'<' || c == b'&' || c.is_ascii_whitespace() {
                    run_end = i;
                    break;
                }
                i += 1;
                run_end = i;
            } else {
                let ch = html[i..].chars().next().unwrap();
                if ch.is_whitespace() {
                    run_end = i;
                    i += ch.len_utf8();
                    hit_unicode_ws = true;
                    break;
                }
                i += ch.len_utf8();
                run_end = i;
            }
        }
        if run_end > start {
            if need_space && !out.is_empty() {
                out.push(' ');
            }
            out.push_str(&html[start..run_end]);
            need_space = false;
        }
        if hit_unicode_ws {
            need_space = true;
        }
    }

    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use zip::write::SimpleFileOptions;
    use zip::ZipWriter;

    fn write_fixture(path: &Path) {
        let file = File::create(path).unwrap();
        let mut zip = ZipWriter::new(file);
        let stored =
            SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
        let deflated =
            SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
        zip.start_file("mimetype", stored).unwrap();
        zip.write_all(b"application/epub+zip").unwrap();
        zip.start_file("META-INF/container.xml", deflated).unwrap();
        zip.write_all(
            br#"<?xml version="1.0"?><container><rootfiles><rootfile full-path="OEBPS/content.opf"/></rootfiles></container>"#,
        )
        .unwrap();
        zip.start_file("OEBPS/content.opf", deflated).unwrap();
        zip.write_all(
            br#"<?xml version="1.0"?><package><manifest>
              <item id="c1" href="chap1.xhtml" media-type="application/xhtml+xml"/>
              <item id="c2" href="chap2.xhtml" media-type="application/xhtml+xml"/>
            </manifest><spine><itemref idref="c1"/><itemref idref="c2"/></spine></package>"#,
        )
        .unwrap();
        zip.start_file("OEBPS/chap1.xhtml", deflated).unwrap();
        zip.write_all(
            "<html><head><title>Chapter</title></head><body><h1>Chapter One</h1><p>EPUB-MARKER-CH1</p></body></html>".as_bytes(),
        )
        .unwrap();
        zip.start_file("OEBPS/chap2.xhtml", deflated).unwrap();
        zip.write_all(
            "<html><head><title>Chapter</title></head><body><h1>Chapter Two</h1><p>EPUB-MARKER-CH2</p></body></html>".as_bytes(),
        )
        .unwrap();
        zip.finish().unwrap();
    }

    #[test]
    fn extract_epub_chapters_reads_spine_order_and_text() {
        let dir = std::env::temp_dir().join(format!("folio_epub_{}", crate::new_uuid()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("fixture.epub");
        write_fixture(&path);
        let chapters = extract_epub_chapters(&path).unwrap();
        assert_eq!(chapters.len(), 2);
        assert_eq!(chapters[0].title, "Chapter One");
        assert!(chapters[0].text.contains("EPUB-MARKER-CH1"));
        assert!(chapters[0].text.starts_with("Chapter One"));
        assert!(!chapters[0].text.starts_with("Chapter Chapter"));
        assert!(chapters[1].text.contains("EPUB-MARKER-CH2"));
        let ch2 = extract_epub_chapter_at(&path, 1).unwrap();
        assert_eq!(ch2, chapters[1]);
        assert!(extract_epub_chapter_at(&path, 99).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn epub_handles_parent_traversal_percent_encoding_style_tags_and_attr_boundaries() {
        assert_eq!(
            join_opf_href(Path::new("OEBPS/meta"), "../Text/ch%201%2Bintro.xhtml#sec1"),
            "OEBPS/Text/ch 1+intro.xhtml"
        );
        assert_eq!(
            join_opf_href(Path::new("OEBPS"), "../root.xhtml"),
            "root.xhtml"
        );

        let tag = "<item data-id=\"wrong\" title=\"中文İ\" id=\"real-id\" href=\"ch1.xhtml\"/>";
        assert_eq!(attr_in_tag(tag, "id").as_deref(), Some("real-id"));
        assert_eq!(attr_in_tag(tag, "href").as_deref(), Some("ch1.xhtml"));

        let html = "<html><head><title>T</title><style>body { color: red; }</style></head><body><style>.x{display:none}</style><script>var a=1;</script><p>正文内容</p></body></html>";
        assert_eq!(html_to_text(html), "正文内容");
    }

    #[test]
    fn html_to_text_handles_xhtml_self_closing_skip_tags_whitespace_close_and_comments() {
        // 1. HTML comment containing `<p>` and `>` must not leak comment text
        assert_eq!(
            html_to_text("<!-- secret <p> 1 > 0 --> <p>可见正文</p>"),
            "可见正文"
        );
        // 2. Self-closing XHTML `<script src="app.js"/>` must NOT swallow the body
        assert_eq!(
            html_to_text(
                r#"<html><head><script src="app.js"/></head><body><script src="x.js" /><p>正文甲</p></body></html>"#
            ),
            "正文甲"
        );
        // 3. Self-closing `<style/>` and `<head/>`
        assert_eq!(
            html_to_text("<html><head/><body><style/><p>正文乙</p></body></html>"),
            "正文乙"
        );
        // 4. Closing tags with ASCII whitespace (`</style >`, `</script\n>`)
        assert_eq!(
            html_to_text("<style>.a{color:red}</style ><script>alert(1)</script\n><p>正文丙</p>"),
            "正文丙"
        );
        // 5. Quoted `>` inside self-closing skip tag attribute & unclosed comment termination
        assert_eq!(
            html_to_text(r#"<script data-expr="a>b"/><p>正文丁</p><!-- unterminated comment"#),
            "正文丁"
        );
    }

    #[test]
    fn epub_rejects_chapter_exceeding_16_mib_cap() {
        let dir = std::env::temp_dir().join(format!("folio_epub_bomb_{}", crate::new_uuid()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("bomb.epub");
        {
            let file = File::create(&path).unwrap();
            let mut zip = ZipWriter::new(file);
            let deflated =
                SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
            zip.start_file("META-INF/container.xml", deflated).unwrap();
            zip.write_all(
                br#"<container><rootfiles><rootfile full-path="content.opf"/></rootfiles></container>"#,
            )
            .unwrap();
            zip.start_file("content.opf", deflated).unwrap();
            zip.write_all(
                br#"<package><manifest><item id="c1" href="big.xhtml"/></manifest><spine><itemref idref="c1"/></spine></package>"#,
            )
            .unwrap();
            zip.start_file("big.xhtml", deflated).unwrap();
            // 17 MiB of spaces compresses tightly via deflate but must trigger 16 MiB cap.
            let chunk = vec![b'a'; 1024 * 1024];
            for _ in 0..17 {
                zip.write_all(&chunk).unwrap();
            }
            zip.finish().unwrap();
        }
        assert!(matches!(
            extract_epub_chapter_at(&path, 0),
            Err(EpubError::Invalid(_))
        ));
        assert!(matches!(
            extract_epub_chapters(&path),
            Err(EpubError::Invalid(_))
        ));
        let _ = std::fs::remove_dir_all(&dir);
    }
}

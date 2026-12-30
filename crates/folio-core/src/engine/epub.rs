//! Minimal EPUB 2/3 chapter & TOC extractor for local reading and search.

use std::borrow::Cow;
use std::collections::HashMap;
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::SystemTime;

use serde::{Deserialize, Serialize};
use zip::ZipArchive;

use crate::core::protocol_util::percent_decode;
use crate::core::{decode_entity_at, decode_html_entities};
use crate::engine::pdf_native::PdfTocEntry;

pub const MAX_EPUB_CHAPTER_BYTES: usize = 16 * 1024 * 1024;
const MAX_EPUB_INDEX_CACHE: usize = 8;

type EpubCacheKey = (PathBuf, u64, Option<SystemTime>);

#[derive(Clone)]
struct CachedEpubIndex {
    key: EpubCacheKey,
    spine: Vec<(String, String)>, // (zip_path, raw_href)
    nav_path: Option<String>,
    ncx_path: Option<String>,
}

static EPUB_INDEX_CACHE: OnceLock<Mutex<Vec<CachedEpubIndex>>> = OnceLock::new();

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

fn load_epub_index(
    path: &Path,
    archive: &mut ZipArchive<File>,
) -> Result<CachedEpubIndex, EpubError> {
    let meta = std::fs::metadata(path)?;
    let key = (path.to_path_buf(), meta.len(), meta.modified().ok());
    let cell = EPUB_INDEX_CACHE.get_or_init(|| Mutex::new(Vec::new()));
    {
        let mut cache = cell.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(pos) = cache.iter().position(|c| c.key == key) {
            let entry = cache.remove(pos);
            cache.push(entry.clone());
            return Ok(entry);
        }
    }

    let container = read_zip_string(archive, "META-INF/container.xml")?;
    let mut opf_path = None;
    for_each_tag(&container, "rootfile", |tag| {
        if opf_path.is_none() {
            opf_path = attr_in_tag(tag, "full-path").map(Cow::into_owned);
        }
    });
    let opf_path =
        opf_path.ok_or_else(|| EpubError::Invalid("EPUB 缺少 container.xml 根文件。".into()))?;
    let opf = read_zip_string(archive, &opf_path)?;
    let opf_dir = Path::new(&opf_path).parent().unwrap_or(Path::new(""));

    let (mut manifest, mut nav_path, mut ncx_path, mut toc_id) = (HashMap::new(), None, None, None);
    for_each_tag(&opf, "spine", |t| {
        if toc_id.is_none() {
            toc_id = attr_in_tag(t, "toc").map(Cow::into_owned);
        }
    });
    for_each_tag(&opf, "item", |t| {
        let (Some(id), Some(href)) = (attr_in_tag(t, "id"), attr_in_tag(t, "href")) else {
            return;
        };
        let zp = join_opf_href(opf_dir, &href);
        if nav_path.is_none()
            && attr_in_tag(t, "properties")
                .is_some_and(|p| p.split_whitespace().any(|w| w == "nav"))
        {
            nav_path = Some(zp.clone());
        }
        if ncx_path.is_none()
            && (attr_in_tag(t, "media-type").as_deref() == Some("application/x-dtbncx+xml")
                || toc_id.as_deref() == Some(id.as_ref()))
        {
            ncx_path = Some(zp);
        }
        manifest.insert(id.into_owned(), href.into_owned());
    });
    let mut spine = Vec::new();
    for_each_tag(&opf, "itemref", |t| {
        if let Some(href) = attr_in_tag(t, "idref").and_then(|r| manifest.get(r.as_ref())) {
            spine.push((join_opf_href(opf_dir, href), href.clone()));
        }
    });
    if spine.is_empty() {
        return Err(EpubError::Invalid("EPUB 目录为空，无法阅读。".into()));
    }
    let idx = CachedEpubIndex {
        key,
        spine,
        nav_path,
        ncx_path,
    };
    let mut cache = cell.lock().unwrap_or_else(|e| e.into_inner());
    cache.retain(|c| c.key.0 != idx.key.0);
    if cache.len() >= MAX_EPUB_INDEX_CACHE {
        cache.remove(0);
    }
    cache.push(idx.clone());
    Ok(idx)
}

/// Extract EPUB TOC from `nav.xhtml`, `toc.ncx`, or spine hrefs without decompressing chapters.
pub fn extract_epub_toc_fast(path: &Path) -> Result<Vec<PdfTocEntry>, EpubError> {
    let mut archive = ZipArchive::new(File::open(path)?)?;
    let idx = load_epub_index(path, &mut archive)?;
    let page_map: HashMap<&str, u32> = idx
        .spine
        .iter()
        .enumerate()
        .map(|(i, (zp, _))| (zp.as_str(), i as u32))
        .collect();
    for (cand, is_nav) in [
        (idx.nav_path.as_deref(), true),
        (idx.ncx_path.as_deref(), false),
    ] {
        if let Some(zp) = cand {
            if let Ok(xml) = read_zip_string(&mut archive, zp) {
                let dir = Path::new(zp).parent().unwrap_or(Path::new(""));
                let entries = if is_nav {
                    parse_nav_toc(&xml, dir, &page_map)
                } else {
                    parse_ncx_toc(&xml, dir, &page_map)
                };
                if !entries.is_empty() {
                    return Ok(entries);
                }
            }
        }
    }
    Ok(idx
        .spine
        .iter()
        .enumerate()
        .map(|(i, (_, href))| PdfTocEntry {
            title: Path::new(href.split(['#', '?']).next().unwrap_or(href))
                .file_stem()
                .and_then(|s| s.to_str())
                .filter(|s| !s.is_empty())
                .map_or_else(|| format!("第 {} 章", i + 1), str::to_string),
            page_idx: Some(i as u32),
            level: 0,
            children: Vec::new(),
        })
        .collect())
}

fn find_ci(haystack: &str, needle: &str) -> Option<usize> {
    haystack.to_ascii_lowercase().find(needle)
}

fn parse_nav_toc(xml: &str, dir: &Path, pages: &HashMap<&str, u32>) -> Vec<PdfTocEntry> {
    let mut stack: Vec<Vec<PdfTocEntry>> = vec![Vec::new()];
    let (bytes, mut pos) = (xml.as_bytes(), 0);
    while let Some(rel) = bytes[pos..].iter().position(|&b| b == b'<') {
        let i = pos + rel;
        let Some(gt) = find_tag_end(bytes, i + 1) else {
            break;
        };
        let (tag, low) = (&xml[i..=gt], xml[i..=gt].to_ascii_lowercase());
        pos = gt + 1;
        if low.starts_with("<li") && !low.starts_with("<link") {
            stack.push(Vec::new());
        } else if (low.starts_with("<a ") || low.starts_with("<a>"))
            && find_ci(&xml[pos..], "</a>").is_some()
        {
            let close = find_ci(&xml[pos..], "</a>").unwrap();
            let title = html_to_text(&xml[pos..pos + close]);
            let page_idx = attr_in_tag(tag, "href")
                .and_then(|h| pages.get(join_opf_href(dir, &h).as_str()).copied());
            if !title.is_empty() {
                let level = stack.len().saturating_sub(2) as u8;
                if let Some(cur) = stack.last_mut() {
                    cur.push(PdfTocEntry {
                        title,
                        page_idx,
                        level,
                        children: Vec::new(),
                    });
                }
            }
            pos += close + 4;
        } else if low.starts_with("</li") && stack.len() > 1 {
            let mut items = stack.pop().unwrap_or_default();
            if let Some(parent) = stack.last_mut() {
                if !items.is_empty() {
                    let mut head = items.remove(0);
                    head.children = items;
                    parent.push(head);
                }
            }
        }
    }
    stack.into_iter().next().unwrap_or_default()
}

fn parse_ncx_toc(xml: &str, dir: &Path, pages: &HashMap<&str, u32>) -> Vec<PdfTocEntry> {
    let (mut stack, mut roots, bytes, mut pos) =
        (Vec::<PdfTocEntry>::new(), Vec::new(), xml.as_bytes(), 0);
    while let Some(rel) = bytes[pos..].iter().position(|&b| b == b'<') {
        let i = pos + rel;
        let Some(gt) = find_tag_end(bytes, i + 1) else {
            break;
        };
        let (tag, low) = (&xml[i..=gt], xml[i..=gt].to_ascii_lowercase());
        pos = gt + 1;
        if low.starts_with("<navpoint") {
            stack.push(PdfTocEntry {
                title: String::new(),
                page_idx: None,
                level: stack.len() as u8,
                children: Vec::new(),
            });
        } else if low.starts_with("<text") {
            if let Some(close) = find_ci(&xml[pos..], "</text>") {
                if let Some(top) = stack.last_mut().filter(|t| t.title.is_empty()) {
                    top.title = html_to_text(&xml[pos..pos + close]);
                }
                pos += close + 7;
            }
        } else if low.starts_with("<content") {
            if let (Some(top), Some(src)) = (stack.last_mut(), attr_in_tag(tag, "src")) {
                top.page_idx = pages.get(join_opf_href(dir, &src).as_str()).copied();
            }
        } else if low.starts_with("</navpoint") {
            if let Some(done) = stack.pop().filter(|d| !d.title.is_empty()) {
                match stack.last_mut() {
                    Some(p) => p.children.push(done),
                    None => roots.push(done),
                }
            }
        }
    }
    roots
}

fn read_chapter(
    archive: &mut ZipArchive<File>,
    index: u32,
    zip_path: &str,
    href: &str,
) -> Result<EpubChapter, EpubError> {
    let html = read_zip_string(archive, zip_path)?;
    let text = html_to_text(&html);
    let title = chapter_title(&html).unwrap_or_else(|| format!("第 {} 章", index + 1));
    Ok(EpubChapter {
        index,
        href: href.into(),
        title,
        html,
        text,
    })
}

/// Extract spine chapters from an EPUB file.
pub fn extract_epub_chapters(path: &Path) -> Result<Vec<EpubChapter>, EpubError> {
    let mut archive = ZipArchive::new(File::open(path)?)?;
    let idx = load_epub_index(path, &mut archive)?;
    let mut chapters = Vec::with_capacity(idx.spine.len());
    for (i, (zip_path, href)) in idx.spine.iter().enumerate() {
        match read_chapter(&mut archive, i as u32, zip_path, href) {
            Ok(ch) => chapters.push(ch),
            Err(EpubError::Zip(zip::result::ZipError::FileNotFound)) => {}
            Err(err) => return Err(err),
        }
    }
    if chapters.is_empty() {
        return Err(EpubError::Invalid("EPUB 未能抽出任何章节。".into()));
    }
    Ok(chapters)
}

/// Extract a single spine chapter at `chapter_idx` using the cached EPUB index.
pub fn extract_epub_chapter_at(path: &Path, chapter_idx: u32) -> Result<EpubChapter, EpubError> {
    let mut archive = ZipArchive::new(File::open(path)?)?;
    let idx = load_epub_index(path, &mut archive)?;
    let (zip_path, href) = idx
        .spine
        .get(chapter_idx as usize)
        .ok_or_else(|| EpubError::Invalid(format!("未找到第 {} 章。", chapter_idx + 1)))?;
    read_chapter(&mut archive, chapter_idx, zip_path, href)
}

fn read_zip_string<R: Read + std::io::Seek>(
    archive: &mut ZipArchive<R>,
    name: &str,
) -> Result<String, EpubError> {
    let file = archive.by_name(name)?;
    let mut buf = Vec::with_capacity((file.size() as usize).min(MAX_EPUB_CHAPTER_BYTES));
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

fn join_opf_href(opf_dir: &Path, href: &str) -> String {
    let decoded = percent_decode(href.split(['#', '?']).next().unwrap_or(href));
    let norm: Cow<'_, str> = if decoded.contains('\\') {
        Cow::Owned(decoded.replace('\\', "/"))
    } else {
        decoded
    };
    let mut segs: Vec<Cow<'_, str>> = Vec::new();
    if !norm.starts_with('/') {
        for c in opf_dir.components() {
            if let std::path::Component::Normal(s) = c {
                segs.push(s.to_string_lossy());
            }
        }
    }
    for s in norm.split('/') {
        match s {
            "" | "." => {}
            ".." => {
                segs.pop();
            }
            n => segs.push(Cow::Borrowed(n)),
        }
    }
    segs.join("/")
}

fn for_each_tag<'a>(xml: &'a str, name: &str, mut f: impl FnMut(&'a str)) {
    let (bytes, nb, mut i) = (xml.as_bytes(), name.as_bytes(), 0);
    while let Some(rel) = bytes[i..].iter().position(|&b| b == b'<') {
        i += rel;
        let after = i + 1 + nb.len();
        if after <= bytes.len()
            && bytes[i + 1..after].eq_ignore_ascii_case(nb)
            && bytes
                .get(after)
                .is_none_or(|b| b.is_ascii_whitespace() || matches!(b, b'>' | b'/'))
        {
            let Some(end) = find_tag_end(bytes, after) else {
                break;
            };
            f(&xml[i..=end]);
            i = end + 1;
            continue;
        }
        i += 1;
    }
}

fn attr_in_tag<'a>(tag: &'a str, attr: &str) -> Option<Cow<'a, str>> {
    let (bytes, ab, mut i) = (tag.as_bytes(), attr.as_bytes(), 1);
    while i + ab.len() < bytes.len() {
        if matches!(bytes[i], b'"' | b'\'') {
            let q = bytes[i];
            i = bytes[i + 1..]
                .iter()
                .position(|&b| b == q)
                .map_or(bytes.len(), |r| i + 2 + r);
            continue;
        }
        if bytes[i - 1].is_ascii_whitespace() && bytes[i..i + ab.len()].eq_ignore_ascii_case(ab) {
            let mut p = i + ab.len();
            while bytes.get(p).is_some_and(u8::is_ascii_whitespace) {
                p += 1;
            }
            if bytes.get(p) == Some(&b'=') {
                p += 1;
                while bytes.get(p).is_some_and(u8::is_ascii_whitespace) {
                    p += 1;
                }
                if let Some(&q @ (b'"' | b'\'')) = bytes.get(p) {
                    let s = p + 1;
                    let e = s + bytes[s..].iter().position(|&b| b == q)?;
                    return Some(decode_html_entities(&tag[s..e]));
                }
            }
        }
        i += 1;
    }
    None
}

fn chapter_title(html: &str) -> Option<String> {
    let bytes = html.as_bytes();
    for tag in ["h1", "h2", "title"] {
        let (tb, mut i) = (tag.as_bytes(), 0);
        while let Some(rel) = bytes[i..].iter().position(|&b| b == b'<') {
            i += rel;
            let after = i + 1 + tb.len();
            if after < bytes.len()
                && bytes[i + 1..after].eq_ignore_ascii_case(tb)
                && (bytes[after].is_ascii_whitespace() || bytes[after] == b'>')
            {
                let start = find_tag_end(bytes, after)? + 1;
                let mut j = start;
                while let Some(er) = bytes[j..].iter().position(|&b| b == b'<') {
                    j += er;
                    let ea = j + 2 + tb.len();
                    if ea < bytes.len()
                        && bytes[j + 1] == b'/'
                        && bytes[j + 2..ea].eq_ignore_ascii_case(tb)
                        && (bytes[ea].is_ascii_whitespace() || bytes[ea] == b'>')
                    {
                        let text = html_to_text(&html[start..j]);
                        if !text.is_empty() {
                            return Some(text);
                        }
                        break;
                    }
                    j += 1;
                }
                break;
            }
            i += 1;
        }
    }
    None
}

#[inline]
fn find_tag_end(bytes: &[u8], mut i: usize) -> Option<usize> {
    while i < bytes.len() {
        match bytes[i] {
            b'>' => return Some(i),
            q @ (b'"' | b'\'') => {
                i = bytes[i + 1..]
                    .iter()
                    .position(|&b| b == q)
                    .map(|r| i + 1 + r)?;
            }
            _ => {}
        }
        i += 1;
    }
    None
}

fn find_closing_tag_end(bytes: &[u8], mut scan: usize, tag: &[u8]) -> Option<usize> {
    while scan + tag.len() + 3 <= bytes.len() {
        scan += bytes[scan..].iter().position(|&c| c == b'<')?;
        let mut p = scan + 2 + tag.len();
        if p < bytes.len()
            && bytes[scan + 1] == b'/'
            && bytes[scan + 2..p].eq_ignore_ascii_case(tag)
        {
            while bytes.get(p).is_some_and(u8::is_ascii_whitespace) {
                p += 1;
            }
            if bytes.get(p) == Some(&b'>') {
                return Some(p + 1);
            }
        }
        scan += 1;
    }
    None
}

fn html_to_text(html: &str) -> String {
    const SKIP: [&[u8]; 3] = [b"head", b"script", b"style"];
    let (bytes, mut out, mut need_space, mut i) = (
        html.as_bytes(),
        String::with_capacity(html.len() / 2),
        false,
        0,
    );
    let push_sp = |o: &mut String, ns: &mut bool| {
        if *ns && !o.is_empty() {
            o.push(' ');
        }
        *ns = false;
    };
    while i < bytes.len() {
        match bytes[i] {
            b'<' => {
                if bytes[i..].starts_with(b"<!--") {
                    let Some(rel) = html[i + 4..].find("-->") else {
                        break;
                    };
                    i += 4 + rel + 3;
                } else if let Some((tag, after)) = SKIP.iter().find_map(|&t| {
                    let e = i + 1 + t.len();
                    (e <= bytes.len()
                        && bytes[i + 1..e].eq_ignore_ascii_case(t)
                        && bytes
                            .get(e)
                            .is_none_or(|b| matches!(b, b'>' | b'/') || b.is_ascii_whitespace()))
                    .then_some((t, e))
                }) {
                    let Some(gt) = find_tag_end(bytes, after) else {
                        break;
                    };
                    let self_close = bytes[after..gt]
                        .iter()
                        .rev()
                        .find(|b| !b.is_ascii_whitespace())
                        == Some(&b'/');
                    i = if self_close {
                        gt + 1
                    } else {
                        let Some(next) = find_closing_tag_end(bytes, gt + 1, tag) else {
                            break;
                        };
                        next
                    };
                } else {
                    let Some(gt) = find_tag_end(bytes, i + 1) else {
                        break;
                    };
                    i = gt + 1;
                }
                need_space = true;
            }
            b'&' => {
                if let Some((ch, n)) = decode_entity_at(&html[i + 1..]) {
                    if ch.is_whitespace() {
                        need_space = true;
                    } else {
                        push_sp(&mut out, &mut need_space);
                        out.push(ch);
                    }
                    i += 1 + n;
                } else {
                    push_sp(&mut out, &mut need_space);
                    out.push('&');
                    i += 1;
                }
            }
            b if b.is_ascii_whitespace() => {
                need_space = true;
                while bytes.get(i).is_some_and(u8::is_ascii_whitespace) {
                    i += 1;
                }
            }
            _ => {
                let (start, mut end, mut uws) = (i, i, false);
                while i < bytes.len() {
                    if bytes[i] < 0x80 {
                        if matches!(bytes[i], b'<' | b'&') || bytes[i].is_ascii_whitespace() {
                            break;
                        }
                        i += 1;
                        end = i;
                    } else {
                        let ch = html[i..].chars().next().unwrap();
                        i += ch.len_utf8();
                        if ch.is_whitespace() {
                            uws = true;
                            break;
                        }
                        end = i;
                    }
                }
                if end > start {
                    push_sp(&mut out, &mut need_space);
                    out.push_str(&html[start..end]);
                }
                need_space |= uws;
            }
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

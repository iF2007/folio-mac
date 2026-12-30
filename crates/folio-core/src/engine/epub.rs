//! Minimal EPUB 2/3 chapter & TOC extractor for local reading and search.

use std::borrow::Cow;
use std::collections::HashMap;
use std::fs::File;
use std::io::Read;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::SystemTime;

use base64::{engine::general_purpose::STANDARD as BASE64, Engine};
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
    let opf_path = tags_named(&container, "rootfile")
        .find_map(|tag| attr_in_tag(tag, "full-path"))
        .ok_or_else(|| EpubError::Invalid("EPUB 缺少 container.xml 根文件。".into()))?;
    let opf = read_zip_string(archive, &opf_path)?;
    let opf_dir = Path::new(opf_path.as_ref())
        .parent()
        .unwrap_or(Path::new(""));

    let (mut manifest, mut nav_path, mut ncx_path) = (HashMap::new(), None, None);
    let toc_id = tags_named(&opf, "spine").find_map(|tag| attr_in_tag(tag, "toc"));
    for t in tags_named(&opf, "item") {
        let (Some(id), Some(href)) = (attr_in_tag(t, "id"), attr_in_tag(t, "href")) else {
            continue;
        };
        let Some(zp) = resolve_archive_href(opf_dir, &href) else {
            continue;
        };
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
            ncx_path = Some(zp.clone());
        }
        manifest.insert(id.into_owned(), (zp, href.into_owned()));
    }
    let spine: Vec<_> = tags_named(&opf, "itemref")
        .filter_map(|tag| attr_in_tag(tag, "idref"))
        .filter_map(|id| manifest.get(id.as_ref()).cloned())
        .collect();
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
                let entries = parse_toc(&xml, dir, &page_map, is_nav);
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

fn parse_toc(xml: &str, dir: &Path, pages: &HashMap<&str, u32>, is_nav: bool) -> Vec<PdfTocEntry> {
    let mut pos = 0;
    if is_nav
        && !std::iter::from_fn(|| next_tag(xml, &mut pos)).any(|tag| {
            tag_name(tag).eq_ignore_ascii_case("nav")
                && !tag.ends_with("/>")
                && attr_in_tag(tag, "epub:type")
                    .is_some_and(|t| t.split_ascii_whitespace().any(|v| v == "toc"))
        })
    {
        return Vec::new();
    }
    let (entry_tag, close_tag, link_tag, link_attr) = if is_nav {
        ("li", "/li", "a", "href")
    } else {
        ("navpoint", "/navpoint", "content", "src")
    };
    let (mut roots, mut stack) = (Vec::new(), Vec::<PdfTocEntry>::new());
    while let Some(tag) = next_tag(xml, &mut pos) {
        let name = tag_name(tag);
        if is_nav && name.eq_ignore_ascii_case("/nav") {
            break;
        }
        if name.eq_ignore_ascii_case(entry_tag) && !tag.ends_with("/>") {
            stack.push(PdfTocEntry {
                title: String::new(),
                page_idx: None,
                level: stack.len().min(u8::MAX as usize) as u8,
                children: Vec::new(),
            });
        } else if name.eq_ignore_ascii_case(close_tag) {
            if let Some(done) = stack.pop() {
                let siblings = stack
                    .last_mut()
                    .map_or(&mut roots, |parent| &mut parent.children);
                if done.title.is_empty() {
                    siblings.extend(done.children);
                } else {
                    siblings.push(done);
                }
            }
        } else if let Some(item) = stack.last_mut() {
            let is_link = name.eq_ignore_ascii_case(link_tag);
            if is_link && (!is_nav || item.title.is_empty()) {
                item.page_idx = attr_in_tag(tag, link_attr)
                    .and_then(|href| resolve_archive_href(dir, &href))
                    .and_then(|path| pages.get(path.as_str()).copied());
            }
            let is_label = if is_nav {
                is_link || name.eq_ignore_ascii_case("span")
            } else {
                name.eq_ignore_ascii_case("text")
            };
            if is_label && item.title.is_empty() && !tag.ends_with("/>") {
                item.title = element_text(xml, &mut pos, name).unwrap_or_default();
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
    let mut chapter = read_chapter(&mut archive, chapter_idx, zip_path, href)?;
    if let Some(html) = inline_chapter_images(&mut archive, zip_path, &chapter.html) {
        chapter.html = html;
    }
    Ok(chapter)
}

fn inline_chapter_images(
    archive: &mut ZipArchive<File>,
    chapter: &str,
    html: &str,
) -> Option<String> {
    let dir = Path::new(chapter).parent()?;
    let (mut pos, mut written, mut output) = (0, 0, None::<String>);
    let mut remaining = MAX_EPUB_CHAPTER_BYTES.saturating_sub(html.len());
    while let Some(tag) = next_tag(html, &mut pos) {
        let name = tag_name(tag).rsplit(':').next().unwrap();
        let attr = if name.eq_ignore_ascii_case("img") {
            attr_value_range(tag, "src")
        } else if name.eq_ignore_ascii_case("image") {
            attr_value_range(tag, "href").or_else(|| attr_value_range(tag, "xlink:href"))
        } else {
            None
        };
        let Some(attr) = attr else {
            continue;
        };
        let href = decode_html_entities(&tag[attr.clone()]);
        let Some(path) = resolve_archive_href(dir, &href) else {
            continue;
        };
        let mime = match path
            .rsplit_once('.')
            .map(|(_, ext)| ext.to_ascii_lowercase())
            .as_deref()
        {
            Some("jpg" | "jpeg") => "data:image/jpeg;base64,",
            Some("png") => "data:image/png;base64,",
            Some("gif") => "data:image/gif;base64,",
            Some("webp") => "data:image/webp;base64,",
            Some("svg") => "data:image/svg+xml;base64,",
            _ => continue,
        };
        let cap = remaining.saturating_sub(mime.len()) / 4 * 3;
        let Ok(data) = read_zip_bytes(archive, &path, cap) else {
            continue;
        };
        if data.is_empty() {
            continue;
        }
        let tag_start = pos - tag.len();
        let out = output.get_or_insert_with(|| String::with_capacity(html.len()));
        out.push_str(&html[written..tag_start + attr.start]);
        let start = out.len();
        out.push_str(mime);
        BASE64.encode_string(&data, out);
        remaining -= out.len() - start;
        written = tag_start + attr.end;
    }
    output.map(|mut out| {
        out.push_str(&html[written..]);
        out
    })
}

fn read_zip_string<R: Read + std::io::Seek>(
    archive: &mut ZipArchive<R>,
    name: &str,
) -> Result<String, EpubError> {
    let buf = read_zip_bytes(archive, name, MAX_EPUB_CHAPTER_BYTES)?;
    Ok(String::from_utf8(buf)
        .unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned()))
}

fn read_zip_bytes<R: Read + std::io::Seek>(
    archive: &mut ZipArchive<R>,
    name: &str,
    cap: usize,
) -> Result<Vec<u8>, EpubError> {
    let file = archive.by_name(name)?;
    let too_large = || EpubError::Invalid(format!("EPUB 条目 {name} 解压超过 {cap} 字节上限。"));
    if file.is_symlink() {
        return Err(EpubError::Invalid(format!("EPUB 条目 {name} 是符号链接。")));
    }
    if file.size() > cap as u64 {
        return Err(too_large());
    }
    let mut buf = Vec::with_capacity(file.size() as usize);
    if file.take(cap as u64 + 1).read_to_end(&mut buf)? > cap {
        return Err(too_large());
    }
    Ok(buf)
}

fn resolve_archive_href(dir: &Path, href: &str) -> Option<String> {
    let decoded = percent_decode(href.trim().split(['#', '?']).next()?);
    let norm: Cow<'_, str> = if decoded.contains('\\') {
        Cow::Owned(decoded.replace('\\', "/"))
    } else {
        decoded
    };
    if norm.is_empty()
        || norm.starts_with("//")
        || norm.contains('\0')
        || norm
            .split('/')
            .next()
            .is_some_and(|head| head.contains(':'))
    {
        return None;
    }
    let mut segs: Vec<Cow<'_, str>> = Vec::new();
    if !norm.starts_with('/') {
        for c in dir.components() {
            if let std::path::Component::Normal(s) = c {
                segs.push(s.to_string_lossy());
            }
        }
    }
    for s in norm.split('/') {
        match s {
            "" | "." => {}
            ".." => {
                segs.pop()?;
            }
            n => segs.push(Cow::Borrowed(n)),
        }
    }
    Some(segs.join("/"))
}

fn next_tag<'a>(xml: &'a str, pos: &mut usize) -> Option<&'a str> {
    let bytes = xml.as_bytes();
    loop {
        let i = *pos + bytes[*pos..].iter().position(|&b| b == b'<')?;
        if bytes[i..].starts_with(b"<!--") {
            *pos = i + 7 + xml[i + 4..].find("-->")?;
        } else if bytes[i..].starts_with(b"<![CDATA[") {
            *pos = i + 12 + xml[i + 9..].find("]]>")?;
        } else {
            *pos = find_tag_end(bytes, i + 1)? + 1;
            return Some(&xml[i..*pos]);
        }
    }
}

fn tag_name(tag: &str) -> &str {
    tag[1..]
        .split_ascii_whitespace()
        .next()
        .unwrap_or_default()
        .trim_end_matches(['>', '/'])
}

fn element_text(xml: &str, pos: &mut usize, name: &str) -> Option<String> {
    let start = *pos;
    let mut depth = 1usize;
    while let Some(tag) = next_tag(xml, pos) {
        let kind = tag_name(tag);
        if kind.eq_ignore_ascii_case(name) && !tag.ends_with("/>") {
            depth += 1;
        } else if kind
            .strip_prefix('/')
            .is_some_and(|s| s.eq_ignore_ascii_case(name))
        {
            depth -= 1;
            if depth == 0 {
                return Some(html_to_text(&xml[start..*pos - tag.len()]));
            }
        }
    }
    None
}

fn tags_named<'a>(xml: &'a str, name: &'static str) -> impl Iterator<Item = &'a str> {
    let mut pos = 0;
    std::iter::from_fn(move || next_tag(xml, &mut pos))
        .filter(move |tag| tag_name(tag).eq_ignore_ascii_case(name))
}

fn attr_in_tag<'a>(tag: &'a str, attr: &str) -> Option<Cow<'a, str>> {
    attr_value_range(tag, attr).map(|range| decode_html_entities(&tag[range]))
}

fn attr_value_range(tag: &str, attr: &str) -> Option<Range<usize>> {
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
                    return Some(s..e);
                }
            }
        }
        i += 1;
    }
    None
}

fn chapter_title(html: &str) -> Option<String> {
    for name in ["h1", "h2", "title"] {
        let mut pos = 0;
        while let Some(tag) = next_tag(html, &mut pos) {
            if tag_name(tag).eq_ignore_ascii_case(name) && !tag.ends_with("/>") {
                if let Some(title) = element_text(html, &mut pos, name).filter(|s| !s.is_empty()) {
                    return Some(title);
                }
                break;
            }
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
              <item id="nav" href="nav.xhtml" media-type="application/xhtml+xml" properties="nav"/>
            </manifest><spine><itemref idref="c1"/><itemref idref="c2"/></spine></package>"#,
        )
        .unwrap();
        zip.start_file("OEBPS/nav.xhtml", deflated).unwrap();
        zip.write_all(
            br#"<html xmlns:epub="http://www.idpf.org/2007/ops"><body>
            <!-- <nav epub:type="toc"><ol><li><a href="chap2.xhtml">Comment</a></li></ol></nav> -->
            <nav epub:type="landmarks"><ol><li><a href="chap2.xhtml">Landmark</a></li></ol></nav>
            <nav epub:type="toc"><ol><li><span><span>Part</span> One</span><ol>
              <li><a href="chap1.xhtml#anchor">Chapter One</a></li>
              <li><a href="chap2.xhtml">Chapter Two</a></li>
            </ol></li></ol></nav>
            <nav epub:type="page-list"><ol><li><a href="chap1.xhtml">Page 1</a></li></ol></nav>
            </body></html>"#,
        )
        .unwrap();
        zip.start_file("OEBPS/chap1.xhtml", deflated).unwrap();
        zip.write_all(
            br#"<html><head><title>Chapter</title></head><body><h1>Chapter One</h1><p>EPUB-MARKER-CH1</p>
              <img data-src="../Images/cover%20image.png" src='../Images/cover%20image.png' alt="cover"/>
              <svg xmlns:xlink="http://www.w3.org/1999/xlink"><image xlink:href="../Images/cover%20image.png"/></svg>
              <img src="../../outside.png"/><img src="https://example.invalid/cover.png"/>
              <img src="../Images/link.png"/>
            </body></html>"#,
        )
        .unwrap();
        for name in ["Images/cover image.png", "outside.png"] {
            zip.start_file(name, stored).unwrap();
            zip.write_all(&base64::Engine::decode(&base64::engine::general_purpose::STANDARD, "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+jR1UAAAAASUVORK5CYII=").unwrap()).unwrap();
        }
        zip.add_symlink("Images/link.png", "cover image.png", stored)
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
        let ch1 = extract_epub_chapter_at(&path, 0).unwrap();
        assert_eq!(ch1.text, chapters[0].text);
        assert!(!chapters[0].html.contains("data:image/"));
        assert_eq!(ch1.html.matches("data:image/png;base64,").count(), 2);
        assert!(ch1
            .html
            .contains(r#"data-src="../Images/cover%20image.png""#));
        assert!(ch1.html.contains("src='data:image/png;base64,iVBORw0KGgo"));
        assert!(ch1
            .html
            .contains(r#"xlink:href="data:image/png;base64,iVBORw0KGgo"#));
        assert!(ch1.html.contains(r#"src="../../outside.png""#));
        assert!(ch1
            .html
            .contains(r#"src="https://example.invalid/cover.png""#));
        assert!(ch1.html.contains(r#"src="../Images/link.png""#));
        let toc = extract_epub_toc_fast(&path).unwrap();
        assert_eq!(toc.len(), 1);
        assert_eq!(toc[0].title, "Part One");
        assert_eq!(toc[0].page_idx, None);
        assert_eq!(toc[0].children.len(), 2);
        assert_eq!(toc[0].children[0].page_idx, Some(0));
        assert_eq!(toc[0].children[1].page_idx, Some(1));
        assert!(extract_epub_chapter_at(&path, 99).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn epub_handles_parent_traversal_percent_encoding_style_tags_and_attr_boundaries() {
        assert_eq!(
            resolve_archive_href(Path::new("OEBPS/meta"), "../Text/ch%201%2Bintro.xhtml#sec1")
                .as_deref(),
            Some("OEBPS/Text/ch 1+intro.xhtml")
        );
        assert_eq!(
            resolve_archive_href(Path::new("OEBPS"), "../root.xhtml").as_deref(),
            Some("root.xhtml")
        );

        let tag = "<item data-id=\"wrong\" title=\"中文İ\" id=\"real-id\" href=\"ch1.xhtml\"/>";
        assert_eq!(attr_in_tag(tag, "id").as_deref(), Some("real-id"));
        assert_eq!(attr_in_tag(tag, "href").as_deref(), Some("ch1.xhtml"));

        let html = "<html><head><title>T</title><style>body { color: red; }</style></head><body><style>.x{display:none}</style><script>var a=1;</script><p>正文内容</p></body></html>";
        assert_eq!(html_to_text(html), "正文内容");
    }

    #[test]
    fn epub_ncx_preserves_hierarchy_and_fragments() {
        let ncx = r#"<ncx><navMap><navPoint><navLabel><text>Part</text ></navLabel>
           <content src="ch1.xhtml#start"/><navPoint><navLabel><text>Section</text></navLabel>
           <content src="ch2.xhtml"/></navPoint></navPoint></navMap></ncx>"#;
        let path = std::env::temp_dir().join(format!("folio_ncx_{}.epub", crate::new_uuid()));
        let mut zip = ZipWriter::new(File::create(&path).unwrap());
        for (name, contents) in [
            (
                "META-INF/container.xml",
                r#"<container><rootfile full-path="OPS/book.opf"/></container>"#,
            ),
            (
                "OPS/book.opf",
                r#"<package><manifest><item id="nav" href="nav.xhtml" properties="nav"/>
             <item id="c1" href="ch1.xhtml"/><item id="c2" href="ch2.xhtml"/><item id="ncx" href="toc.ncx"/>
             </manifest><spine toc="ncx"><itemref idref="c1"/><itemref idref="c2"/></spine></package>"#,
            ),
            (
                "OPS/nav.xhtml",
                r#"<nav epub:type="landmarks"><ol><li><a href="ch1.xhtml">Ignored</a></li></ol></nav>"#,
            ),
            ("OPS/ch1.xhtml", "<h1>Part</h1>"),
            ("OPS/ch2.xhtml", "<h1>Section</h1>"),
            ("OPS/toc.ncx", ncx),
        ] {
            zip.start_file(name, SimpleFileOptions::default()).unwrap();
            zip.write_all(contents.as_bytes()).unwrap();
        }
        zip.finish().unwrap();
        let toc = extract_epub_toc_fast(&path).unwrap();
        assert_eq!((&*toc[0].title, toc[0].page_idx), ("Part", Some(0)));
        assert_eq!(
            (&*toc[0].children[0].title, toc[0].children[0].page_idx),
            ("Section", Some(1))
        );
        assert_eq!(extract_epub_chapter_at(&path, 1).unwrap().title, "Section");
        std::fs::remove_file(path).unwrap();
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
        let toc = extract_epub_toc_fast(&path).unwrap();
        assert_eq!((&*toc[0].title, toc[0].page_idx), ("big", Some(0)));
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

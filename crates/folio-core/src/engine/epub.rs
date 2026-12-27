//! Minimal EPUB 2/3 chapter extractor for local reading and search.
//!
//! Folio stores the original `.epub` and extracts spine XHTML into chapter HTML
//! plus plain text. No network access and no JavaScript execution.

use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use zip::ZipArchive;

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
    let container = read_zip_string(&mut archive, "META-INF/container.xml")?;
    let opf_path = rootfile_path(&container)
        .ok_or_else(|| EpubError::Invalid("EPUB 缺少 META-INF/container.xml 根文件。".into()))?;
    let opf = read_zip_string(&mut archive, &opf_path)?;
    let opf_dir = Path::new(&opf_path)
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_default();

    let manifest = parse_manifest(&opf);
    let spine = parse_spine(&opf);
    if spine.is_empty() {
        return Err(EpubError::Invalid("EPUB 目录为空，无法阅读。".into()));
    }

    let mut chapters = Vec::new();
    for (index, idref) in spine.into_iter().enumerate() {
        let Some(href) = manifest
            .iter()
            .find(|(id, _)| id == &idref)
            .map(|(_, href)| href)
        else {
            continue;
        };
        let zip_path = join_opf_href(&opf_dir, href);
        let html = match read_zip_string(&mut archive, &zip_path) {
            Ok(s) => s,
            Err(_) => continue,
        };
        let text = html_to_text(&html);
        let title = chapter_title(&html).unwrap_or_else(|| format!("第 {} 章", index + 1));
        chapters.push(EpubChapter {
            index: index as u32,
            href: href.clone(),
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

fn read_zip_string<R: Read + std::io::Seek>(
    archive: &mut ZipArchive<R>,
    name: &str,
) -> Result<String, EpubError> {
    let mut file = archive.by_name(name)?;
    let mut buf = String::new();
    file.read_to_string(&mut buf)?;
    Ok(buf)
}

fn rootfile_path(container_xml: &str) -> Option<String> {
    attr_after(container_xml, "rootfile", "full-path")
}

fn parse_manifest(opf: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for tag in tags_named(opf, "item") {
        if let (Some(id), Some(href)) = (attr_in_tag(&tag, "id"), attr_in_tag(&tag, "href")) {
            out.push((id, href));
        }
    }
    out
}

fn parse_spine(opf: &str) -> Vec<String> {
    tags_named(opf, "itemref")
        .into_iter()
        .filter_map(|tag| attr_in_tag(&tag, "idref"))
        .collect()
}

fn join_opf_href(opf_dir: &Path, href: &str) -> String {
    let cleaned = href.split('#').next().unwrap_or(href).replace('\\', "/");
    let joined: PathBuf = if opf_dir.as_os_str().is_empty() {
        PathBuf::from(&cleaned)
    } else {
        opf_dir.join(&cleaned)
    };
    joined
        .components()
        .filter_map(|c| match c {
            std::path::Component::Normal(s) => Some(s.to_string_lossy().into_owned()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("/")
}

fn tags_named(xml: &str, name: &str) -> Vec<String> {
    let lower = xml.to_ascii_lowercase();
    let needle = format!("<{name}");
    let mut out = Vec::new();
    let mut search_from = 0;
    while let Some(rel) = lower[search_from..].find(&needle) {
        let start = search_from + rel;
        let after = start + needle.len();
        let next = lower[after..].chars().next().unwrap_or(' ');
        if !(next.is_ascii_whitespace() || next == '>' || next == '/') {
            search_from = after;
            continue;
        }
        if let Some(end_rel) = xml[start..].find('>') {
            out.push(xml[start..=start + end_rel].to_string());
            search_from = start + end_rel + 1;
        } else {
            break;
        }
    }
    out
}

fn attr_after(xml: &str, tag: &str, attr: &str) -> Option<String> {
    tags_named(xml, tag)
        .into_iter()
        .find_map(|t| attr_in_tag(&t, attr))
}

fn attr_in_tag(tag: &str, attr: &str) -> Option<String> {
    let lower = tag.to_ascii_lowercase();
    let key = format!("{attr}=");
    let idx = lower.find(&key)?;
    let rest = tag[idx + key.len()..].trim_start();
    let quote = rest.chars().next()?;
    if quote != '"' && quote != '\'' {
        return None;
    }
    let body = &rest[1..];
    let end = body.find(quote)?;
    Some(xml_unescape(&body[..end]))
}

fn chapter_title(html: &str) -> Option<String> {
    for tag in ["h1", "h2", "title"] {
        if let Some(inner) = first_tag_inner(html, tag) {
            let text = html_to_text(&inner);
            if !text.is_empty() {
                return Some(text);
            }
        }
    }
    None
}

fn first_tag_inner(html: &str, tag: &str) -> Option<String> {
    let lower = html.to_ascii_lowercase();
    let open = format!("<{tag}");
    let close = format!("</{tag}>");
    let start = lower.find(&open)?;
    let after_open = html[start..].find('>')? + start + 1;
    let end = lower[after_open..].find(&close)? + after_open;
    Some(html[after_open..end].to_string())
}

fn html_to_text(html: &str) -> String {
    let mut out = String::new();
    let mut in_tag = false;
    let mut in_script = false;
    let mut in_head = false;
    let lower = html.to_ascii_lowercase();
    let chars: Vec<char> = html.chars().collect();
    let lower_chars: Vec<char> = lower.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        if !in_tag && starts_with_at(&lower_chars, i, "<head") {
            let next = lower_chars.get(i + 5).copied().unwrap_or('>');
            if next == '>' || next == '/' || next.is_whitespace() {
                in_head = true;
            }
        }
        if in_head && starts_with_at(&lower_chars, i, "</head>") {
            in_head = false;
            i += "</head>".len();
            continue;
        }
        if in_head {
            i += 1;
            continue;
        }
        if !in_tag && starts_with_at(&lower_chars, i, "<script") {
            in_script = true;
        }
        if in_script && starts_with_at(&lower_chars, i, "</script>") {
            in_script = false;
            i += "</script>".len();
            continue;
        }
        let ch = chars[i];
        if ch == '<' {
            in_tag = true;
        } else if ch == '>' {
            in_tag = false;
            if out.chars().last().is_some_and(|c| !c.is_whitespace()) {
                out.push(' ');
            }
        } else if !in_tag && !in_script {
            out.push(ch);
        }
        i += 1;
    }
    xml_unescape(&out)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn starts_with_at(chars: &[char], idx: usize, needle: &str) -> bool {
    let n: Vec<char> = needle.chars().collect();
    chars.get(idx..idx + n.len()) == Some(n.as_slice())
}

fn xml_unescape(input: &str) -> String {
    input
        .replace("&nbsp;", " ")
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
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
        let _ = std::fs::remove_dir_all(&dir);
    }
}

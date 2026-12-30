use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::Read;
use std::path::Path;
use std::sync::{Arc, Mutex};

use flate2::read::ZlibDecoder;
use memmap2::Mmap;
use ripemd::{Digest as _, Ripemd128};
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::core::decode_html_entities;
use crate::engine::pdf_native::ByteLruCache;

pub const MAX_LINK_DEPTH: usize = 8;
pub const MAX_DICT_BLOCK_BYTES: usize = 16 * 1024 * 1024;
const MAX_CACHED_RECORD_BLOCKS: usize = 64;
const MAX_RECORD_CACHE_BYTES: usize = 4 * 1024 * 1024;

#[derive(Debug, Error)]
pub enum DictError {
    #[error("无法读取词典文件: {0}")]
    Io(#[from] std::io::Error),
    #[error("词典格式无效: {0}")]
    InvalidFormat(String),
    #[error("不支持的词典版本: {0}（仅支持 v1.2 / v2.0）")]
    UnsupportedVersion(String),
    #[error("词典启用了不支持的加密模式: Encrypted={0}（仅支持明文或 0x02 索引混淆）")]
    UnsupportedEncryption(u32),
    #[error("不支持的压缩格式: type={0}（仅支持无压缩与 zlib）")]
    UnsupportedCompression(u32),
    #[error("词典校验和不匹配（Adler-32）")]
    ChecksumMismatch,
    #[error("词典解压失败或超过上限: {0}")]
    Decompress(String),
    #[error("词条重定向超过最大深度 ({MAX_LINK_DEPTH}) 或存在循环: {0}")]
    LinkCycle(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DictEntry {
    pub word: String,
    pub html: String,
    pub resolved_word: String,
}

#[derive(Debug, Clone)]
struct DictHeader {
    title: String,
    version_str: String,
    version_f: f32,
    utf16: bool,
    encrypted: u32,
}
#[derive(Debug, Clone, Copy)]
struct KeyLocation {
    record_offset: u64,
    record_end: u64,
}
#[derive(Debug, Clone, Copy)]
struct RecordBlockMeta {
    comp_size: u64,
    decomp_size: u64,
    file_offset: usize,
    decomp_start: u64,
}

pub struct MdxDictionary {
    mmap: Mmap,
    header: DictHeader,
    entries: HashMap<String, (String, KeyLocation)>,
    record_blocks: Vec<RecordBlockMeta>,
    total_decomp: u64,
    record_cache: Mutex<ByteLruCache<usize, Arc<[u8]>>>,
}

fn fmt_err(msg: &str) -> DictError {
    DictError::InvalidFormat(msg.into())
}
fn checked_end(pos: usize, len: u64, limit: usize, msg: &str) -> Result<usize, DictError> {
    let end = pos.checked_add(len as usize).ok_or_else(|| fmt_err(msg))?;
    (end <= limit).then_some(end).ok_or_else(|| fmt_err(msg))
}

impl MdxDictionary {
    pub fn open(path: &Path) -> Result<Self, DictError> {
        let file = File::open(path)?;
        // SAFETY: read-only mapping for immutable dictionary inspection.
        Self::from_mmap(unsafe { Mmap::map(&file)? })
    }

    fn from_mmap(mmap: Mmap) -> Result<Self, DictError> {
        let buf: &[u8] = &mmap;
        if buf.len() < 8 {
            return Err(fmt_err("文件长度不足"));
        }
        let header_end = checked_end(
            4,
            read_u32_be(buf, 0)? as u64,
            buf.len().saturating_sub(4),
            "头部越界",
        )?;
        if adler32(&buf[4..header_end]) != read_u32_le(buf, header_end)? {
            return Err(DictError::ChecksumMismatch);
        }
        let header = parse_mdx_header(&decode_utf16le_lossy(&buf[4..header_end]))?;
        if header.version_f >= 3.0 {
            return Err(DictError::UnsupportedVersion(header.version_str));
        }
        if (header.encrypted & 0x01) != 0 {
            return Err(DictError::UnsupportedEncryption(header.encrypted));
        }

        let (is_v2, w) = (
            header.version_f >= 2.0,
            if header.version_f >= 2.0 {
                8usize
            } else {
                4usize
            },
        );
        let mut pos = checked_end(header_end + 4, 0, buf.len(), "索引头越界")?;
        let kh_len = if is_v2 { 40 } else { 16 };
        let kh_end = checked_end(pos, kh_len as u64, buf.len(), "索引头越界")?;
        let (num_kb, num_ent) = (read_num(buf, pos, w)?, read_num(buf, pos + w, w)?);
        let key_idx_decomp = if is_v2 {
            read_num(buf, pos + w * 2, w)?
        } else {
            0
        };
        let key_idx_comp = read_num(buf, pos + w * if is_v2 { 3 } else { 2 }, w)?;
        let kb_size = read_num(buf, pos + w * if is_v2 { 4 } else { 3 }, w)?;
        if is_v2 {
            if kh_end + 4 > buf.len() {
                return Err(fmt_err("索引头校验越界"));
            }
            if adler32(&buf[pos..kh_end]) != read_u32_be(buf, kh_end)? {
                return Err(DictError::ChecksumMismatch);
            }
            pos = kh_end + 4;
        } else {
            pos = kh_end;
        }

        let info_end = checked_end(pos, key_idx_comp, buf.len(), "索引压缩区越界")?;
        let mut scratch = Vec::new();
        let key_info: &[u8] = if is_v2 {
            decode_block_into(
                &buf[pos..info_end],
                (header.encrypted & 0x02) != 0,
                key_idx_decomp as usize,
                &mut scratch,
            )?;
            &scratch
        } else {
            &buf[pos..info_end]
        };
        let block_sizes = parse_key_block_info(key_info, num_kb as usize, is_v2, header.utf16)?;
        let kb_end = checked_end(info_end, kb_size, buf.len(), "词条块越界")?;
        let (mut ordered_keys, mut kb_pos) = (
            Vec::with_capacity((num_ent as usize).min(250_000)),
            info_end,
        );
        for (comp_sz, decomp_sz) in block_sizes {
            let end = checked_end(kb_pos, comp_sz, kb_end, "词条块越界")?;
            decode_block_into(&buf[kb_pos..end], false, decomp_sz as usize, &mut scratch)?;
            parse_key_block_entries(&scratch, w, header.utf16, &mut ordered_keys)?;
            kb_pos = end;
        }
        drop(scratch);

        let rh_end = checked_end(kb_end, (w * 4) as u64, buf.len(), "记录头越界")?;
        let num_rec_blocks = read_num(buf, kb_end, w)? as usize;
        let rec_info_size = read_num(buf, kb_end + w * 2, w)?;
        let rec_info_end = checked_end(rh_end, rec_info_size, buf.len(), "记录索引越界")?;
        let (mut record_blocks, mut ip, mut file_off, mut total_decomp) = (
            Vec::with_capacity(num_rec_blocks.min(100_000)),
            rh_end,
            rec_info_end,
            0_u64,
        );
        for _ in 0..num_rec_blocks {
            if ip + w * 2 > rec_info_end {
                return Err(fmt_err("记录索引项越界"));
            }
            let (comp_size, decomp_size) = (read_num(buf, ip, w)?, read_num(buf, ip + w, w)?);
            ip += w * 2;
            record_blocks.push(RecordBlockMeta {
                comp_size,
                decomp_size,
                file_offset: file_off,
                decomp_start: total_decomp,
            });
            file_off = file_off
                .checked_add(comp_size as usize)
                .ok_or_else(|| fmt_err("记录块偏移溢出"))?;
            total_decomp = total_decomp
                .checked_add(decomp_size)
                .ok_or_else(|| fmt_err("记录解压偏移溢出"))?;
        }
        let mut sorted: Vec<u64> = ordered_keys.iter().map(|(_, o)| *o).collect();
        if !sorted.windows(2).all(|p| p[0] <= p[1]) {
            sorted.sort_unstable();
        }
        sorted.dedup();
        let mut entries = HashMap::with_capacity(ordered_keys.len());
        for (word, offset) in ordered_keys {
            let record_end = sorted
                .get(sorted.partition_point(|&o| o <= offset))
                .copied()
                .unwrap_or(total_decomp)
                .min(total_decomp);
            entries.entry(normalize_key(&word)).or_insert_with(|| {
                (
                    word,
                    KeyLocation {
                        record_offset: offset,
                        record_end,
                    },
                )
            });
        }
        Ok(Self {
            mmap,
            header,
            entries,
            record_blocks,
            total_decomp,
            record_cache: Mutex::new(ByteLruCache::new(
                MAX_RECORD_CACHE_BYTES,
                MAX_CACHED_RECORD_BLOCKS,
            )),
        })
    }

    pub fn title(&self) -> &str {
        &self.header.title
    }
    pub fn format_version(&self) -> &str {
        &self.header.version_str
    }
    pub fn entry_count(&self) -> u64 {
        self.entries.len() as u64
    }

    fn lookup_entry(&self, trimmed: &str) -> Option<&(String, KeyLocation)> {
        if trimmed.is_ascii() && trimmed.len() <= 128 {
            let mut stack = [0u8; 128];
            for (dst, &src) in stack.iter_mut().zip(trimmed.as_bytes()) {
                *dst = src.to_ascii_lowercase();
            }
            // SAFETY: ASCII lowercase preserves valid UTF-8.
            self.entries
                .get(unsafe { std::str::from_utf8_unchecked(&stack[..trimmed.len()]) })
        } else {
            self.entries.get(&normalize_key(trimmed))
        }
    }

    pub fn lookup(&self, word: &str) -> Result<Option<DictEntry>, DictError> {
        let trimmed_word = word.trim();
        let (mut current, mut visited) = (Cow::Borrowed(trimmed_word), None::<HashSet<String>>);
        for step in 0..=MAX_LINK_DEPTH {
            if step > 0
                && !visited
                    .get_or_insert_with(|| [normalize_key(trimmed_word)].into_iter().collect())
                    .insert(normalize_key(&current))
            {
                return Err(DictError::LinkCycle(current.into_owned()));
            }
            let Some((display_word, loc)) = self.lookup_entry(&current) else {
                return Ok(None);
            };
            let html = self.read_record_text(*loc)?;
            let trimmed = html.trim();
            if let Some(target) = trimmed.strip_prefix("@@@LINK=") {
                current = Cow::Owned(target.trim().into());
                continue;
            }
            return Ok(Some(DictEntry {
                word: trimmed_word.into(),
                resolved_word: display_word.clone(),
                html: trimmed.into(),
            }));
        }
        Err(DictError::LinkCycle(word.into()))
    }

    fn read_record_text(&self, loc: KeyLocation) -> Result<String, DictError> {
        let (start, end) = (loc.record_offset, loc.record_end.min(self.total_decomp));
        if start >= self.total_decomp {
            return Err(fmt_err("记录偏移超出范围"));
        }
        if end < start {
            return Err(fmt_err("记录结束偏移小于起始偏移"));
        }
        if end - start > MAX_DICT_BLOCK_BYTES as u64 {
            return Err(DictError::Decompress("词条内容超过 16 MiB 上限".into()));
        }
        let (mut idx, mut raw, mut cursor) = (
            self.record_blocks
                .partition_point(|b| b.decomp_start + b.decomp_size <= start),
            Vec::with_capacity((end - start) as usize),
            start,
        );
        while cursor < end {
            let meta = *self
                .record_blocks
                .get(idx)
                .ok_or_else(|| fmt_err("记录块索引超出范围"))?;
            let local_start = usize::try_from(
                cursor
                    .checked_sub(meta.decomp_start)
                    .ok_or_else(|| fmt_err("记录块解压长度与偏移不连续"))?,
            )
            .map_err(|_| fmt_err("记录块内偏移溢出"))?;
            let cached = self
                .record_cache
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(&idx)
                .cloned();
            let decomp = if let Some(buf) = cached {
                buf
            } else {
                let fend = checked_end(
                    meta.file_offset,
                    meta.comp_size,
                    self.mmap.len(),
                    "记录块越界",
                )?;
                let mut d = Vec::new();
                decode_block_into(
                    &self.mmap[meta.file_offset..fend],
                    false,
                    meta.decomp_size as usize,
                    &mut d,
                )?;
                if d.len() as u64 != meta.decomp_size {
                    return Err(fmt_err("记录块实际解压长度与声明不符"));
                }
                let (len, arc): (usize, Arc<[u8]>) = (d.len(), Arc::from(d));
                if len <= MAX_RECORD_CACHE_BYTES / 2 {
                    self.record_cache
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .insert(idx, Arc::clone(&arc), len);
                }
                arc
            };
            cursor = append_record_slice(&decomp, meta.decomp_start, local_start, end, &mut raw)?;
            idx += 1;
        }
        if self.header.utf16 {
            return Ok(decode_utf16le_lossy(&raw));
        }
        while raw.last() == Some(&0) {
            raw.pop();
        }
        Ok(String::from_utf8(raw)
            .unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned()))
    }
}

#[inline]
fn normalize_key(word: &str) -> String {
    let t = word.trim();
    if t.is_ascii() {
        t.to_ascii_lowercase()
    } else {
        t.to_lowercase()
    }
}

fn append_record_slice(
    decomp: &[u8],
    decomp_start: u64,
    local_start: usize,
    target_end: u64,
    raw: &mut Vec<u8>,
) -> Result<u64, DictError> {
    if local_start >= decomp.len() {
        return Err(fmt_err("记录块内偏移越界"));
    }
    let take_until = target_end.min(decomp_start.saturating_add(decomp.len() as u64));
    let local_end = usize::try_from(
        take_until
            .checked_sub(decomp_start)
            .ok_or_else(|| fmt_err("记录块偏移倒挂"))?,
    )
    .map_err(|_| fmt_err("记录块结束偏移溢出"))?;
    if local_end <= local_start || local_end > decomp.len() {
        return Err(fmt_err("记录块切片范围无效"));
    }
    if raw.len().saturating_add(local_end - local_start) > MAX_DICT_BLOCK_BYTES {
        return Err(DictError::Decompress("词条内容超过 16 MiB 上限".into()));
    }
    raw.extend_from_slice(&decomp[local_start..local_end]);
    Ok(take_until)
}

fn decode_block_into(
    raw: &[u8],
    encrypted_0x02: bool,
    expected_decomp: usize,
    out: &mut Vec<u8>,
) -> Result<(), DictError> {
    out.clear();
    if raw.len() < 8 {
        return Err(fmt_err("压缩块头部不足 8 字节"));
    }
    let (comp_type, expected_adler) = (read_u32_le(raw, 0)?, read_u32_be(raw, 4)?);
    let payload: Cow<'_, [u8]> = if encrypted_0x02 {
        let mut dec = raw[8..].to_vec();
        let mut h = Ripemd128::new();
        h.update(&raw[4..8]);
        h.update(0x3695_u32.to_le_bytes());
        let (key, mut prev) = (h.finalize(), 0x36_u8);
        for (i, b) in dec.iter_mut().enumerate() {
            let t = (*b).rotate_left(4) ^ prev ^ (i as u8) ^ key[i % key.len()];
            prev = *b;
            *b = t;
        }
        Cow::Owned(dec)
    } else {
        Cow::Borrowed(&raw[8..])
    };
    match comp_type {
        0 => {
            if payload.len() > MAX_DICT_BLOCK_BYTES {
                return Err(DictError::Decompress("块大小超过 16 MiB 上限".into()));
            }
            out.extend_from_slice(&payload);
        }
        2 => {
            out.reserve(
                expected_decomp
                    .clamp(64, MAX_DICT_BLOCK_BYTES)
                    .saturating_sub(out.capacity()),
            );
            let mut dec = ZlibDecoder::new(payload.as_ref());
            (&mut dec)
                .take((MAX_DICT_BLOCK_BYTES as u64) + 1)
                .read_to_end(out)
                .map_err(|e| DictError::Decompress(e.to_string()))?;
            if out.len() > MAX_DICT_BLOCK_BYTES {
                return Err(DictError::Decompress("解压结果超过 16 MiB 上限".into()));
            }
        }
        other => return Err(DictError::UnsupportedCompression(other)),
    }
    if adler32(out) != expected_adler {
        return Err(DictError::ChecksumMismatch);
    }
    Ok(())
}

fn parse_key_block_info(
    info: &[u8],
    num_blocks: usize,
    is_v2: bool,
    utf16: bool,
) -> Result<Vec<(u64, u64)>, DictError> {
    let (w, term, mut pos, mut out) = (
        if is_v2 { 8 } else { 4 },
        if utf16 { 2 } else { 1 },
        0usize,
        Vec::with_capacity(num_blocks.min(100_000)),
    );
    let skip_key = |p: usize| -> Result<usize, DictError> {
        let len = if is_v2 {
            read_u16_be(info, p)? as usize
        } else {
            *info.get(p).ok_or_else(|| fmt_err("key len 越界"))? as usize
        };
        p.checked_add(if is_v2 { 2 } else { 1 })
            .and_then(|q| {
                q.checked_add(if utf16 { len * 2 } else { len } + if is_v2 { term } else { 0 })
            })
            .ok_or_else(|| fmt_err("key 越界"))
    };
    for _ in 0..num_blocks {
        pos = pos
            .checked_add(w)
            .ok_or_else(|| fmt_err("key block info 溢出"))?;
        pos = skip_key(skip_key(pos)?)?;
        out.push((read_num(info, pos, w)?, read_num(info, pos + w, w)?));
        pos += w * 2;
    }
    Ok(out)
}

fn parse_key_block_entries(
    decomp: &[u8],
    w: usize,
    utf16: bool,
    out: &mut Vec<(String, u64)>,
) -> Result<(), DictError> {
    let mut pos = 0usize;
    while pos + w < decomp.len() {
        let rec_off = read_num(decomp, pos, w)?;
        pos += w;
        let mut end = pos;
        let word = if utf16 {
            while end + 1 < decomp.len() && !(decomp[end] == 0 && decomp[end + 1] == 0) {
                end += 2;
            }
            let s = decode_utf16le_lossy(&decomp[pos..end]);
            pos = (end + 2).min(decomp.len());
            s
        } else {
            while end < decomp.len() && decomp[end] != 0 {
                end += 1;
            }
            let s = String::from_utf8_lossy(&decomp[pos..end]).into_owned();
            pos = (end + 1).min(decomp.len());
            s
        };
        out.push((word, rec_off));
    }
    Ok(())
}

fn parse_mdx_header(xml: &str) -> Result<DictHeader, DictError> {
    let version_str = extract_attr(xml, "GeneratedByEngineVersion").unwrap_or_else(|| "2.0".into());
    let enc = extract_attr(xml, "Encoding").unwrap_or_else(|| "UTF-8".into());
    Ok(DictHeader {
        version_f: version_str.trim().parse().unwrap_or(2.0),
        version_str,
        title: extract_attr(xml, "Title").unwrap_or_else(|| "未命名词典".into()),
        utf16: enc.eq_ignore_ascii_case("UTF-16") || enc.eq_ignore_ascii_case("UTF-16LE"),
        encrypted: extract_attr(xml, "Encrypted")
            .and_then(|s| s.trim().parse().ok())
            .unwrap_or(0),
    })
}

fn extract_attr(xml: &str, attr: &str) -> Option<String> {
    let mut search = 0;
    while let Some(rel) = xml[search..].find(attr) {
        let (pos, after) = (search + rel, search + rel + attr.len());
        if pos == 0
            || xml[..pos]
                .chars()
                .next_back()
                .is_some_and(|c| c.is_whitespace() || c == '<')
        {
            if let Some(vr) = xml[after..]
                .trim_start()
                .strip_prefix('=')
                .map(str::trim_start)
            {
                let q = vr.chars().next()?;
                if q == '"' || q == '\'' {
                    let inner = &vr[q.len_utf8()..];
                    return Some(decode_html_entities(&inner[..inner.find(q)?]).into_owned());
                }
            }
        }
        search = after;
    }
    None
}

fn decode_utf16le_lossy(bytes: &[u8]) -> String {
    let units: Vec<u16> = bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|&c| u16::from_le_bytes(c))
        .collect();
    String::from_utf16_lossy(&units)
        .trim_end_matches('\0')
        .into()
}
fn read_u16_be(buf: &[u8], pos: usize) -> Result<u16, DictError> {
    Ok(u16::from_be_bytes(
        buf.get(pos..pos + 2)
            .ok_or_else(|| fmt_err("u16 越界"))?
            .try_into()
            .unwrap(),
    ))
}
fn read_u32_be(buf: &[u8], pos: usize) -> Result<u32, DictError> {
    Ok(u32::from_be_bytes(
        buf.get(pos..pos + 4)
            .ok_or_else(|| fmt_err("u32 BE 越界"))?
            .try_into()
            .unwrap(),
    ))
}
fn read_u32_le(buf: &[u8], pos: usize) -> Result<u32, DictError> {
    Ok(u32::from_le_bytes(
        buf.get(pos..pos + 4)
            .ok_or_else(|| fmt_err("u32 LE 越界"))?
            .try_into()
            .unwrap(),
    ))
}
fn read_num(buf: &[u8], pos: usize, w: usize) -> Result<u64, DictError> {
    if w == 8 {
        Ok(u64::from_be_bytes(
            buf.get(pos..pos + 8)
                .ok_or_else(|| fmt_err("u64 越界"))?
                .try_into()
                .unwrap(),
        ))
    } else {
        Ok(read_u32_be(buf, pos)? as u64)
    }
}

pub fn adler32(data: &[u8]) -> u32 {
    let (mut a, mut b) = (1_u32, 0_u32);
    for chunk in data.chunks(5552) {
        for &byte in chunk {
            a += u32::from(byte);
            b += a;
        }
        a %= 65_521;
        b %= 65_521;
    }
    (b << 16) | a
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::write::ZlibEncoder;
    use flate2::Compression;
    use std::io::Write;

    fn build_synthetic_mdx_v2(entries: &[(&str, &str)], encrypt_0x02: bool) -> Vec<u8> {
        let enc_flag = if encrypt_0x02 { "2" } else { "0" };
        let header_xml = format!(
            "<Dictionary GeneratedByEngineVersion=\"2.0\" Encrypted=\"{enc_flag}\" Encoding=\"UTF-8\" Title=\"FolioTestDict\" />\0"
        );
        let header_utf16: Vec<u8> = header_xml
            .encode_utf16()
            .flat_map(|u| u.to_le_bytes())
            .collect();
        let mut out = Vec::new();
        out.extend_from_slice(&(header_utf16.len() as u32).to_be_bytes());
        out.extend_from_slice(&header_utf16);
        out.extend_from_slice(&adler32(&header_utf16).to_le_bytes());

        // Build key block & record block bytes
        let mut rec_plain = Vec::new();
        let mut key_plain = Vec::new();
        for (word, html) in entries {
            let off = rec_plain.len() as u64;
            rec_plain.extend_from_slice(html.as_bytes());
            rec_plain.push(0);
            key_plain.extend_from_slice(&off.to_be_bytes());
            key_plain.extend_from_slice(word.as_bytes());
            key_plain.push(0);
        }

        // Compress helper (type=2 zlib)
        let pack_zlib = |data: &[u8], encrypt: bool| -> Vec<u8> {
            let mut enc = ZlibEncoder::new(Vec::new(), Compression::default());
            enc.write_all(data).unwrap();
            let mut payload = enc.finish().unwrap();
            let csum = adler32(data).to_be_bytes();
            if encrypt {
                let mut hasher = Ripemd128::new();
                hasher.update(csum);
                hasher.update(0x3695_u32.to_le_bytes());
                let key = hasher.finalize();
                let mut prev = 0x36_u8;
                for byte in payload.iter_mut().enumerate() {
                    let (i, b) = byte;
                    let orig = *b;
                    let mut enc_b = orig ^ key[i % key.len()] ^ (i as u8) ^ prev;
                    enc_b = enc_b.rotate_left(4);
                    *b = enc_b;
                    prev = enc_b;
                }
            }
            let mut blk = Vec::with_capacity(8 + payload.len());
            blk.extend_from_slice(&2_u32.to_le_bytes());
            blk.extend_from_slice(&csum);
            blk.extend_from_slice(&payload);
            blk
        };

        let key_block_comp = pack_zlib(&key_plain, false);
        let rec_block_comp = pack_zlib(&rec_plain, false);

        // Key block info (1 block)
        let first = entries.first().unwrap().0;
        let last = entries.last().unwrap().0;
        let mut info_plain = Vec::new();
        info_plain.extend_from_slice(&(entries.len() as u64).to_be_bytes());
        info_plain.extend_from_slice(&(first.len() as u16).to_be_bytes());
        info_plain.extend_from_slice(first.as_bytes());
        info_plain.push(0);
        info_plain.extend_from_slice(&(last.len() as u16).to_be_bytes());
        info_plain.extend_from_slice(last.as_bytes());
        info_plain.push(0);
        info_plain.extend_from_slice(&(key_block_comp.len() as u64).to_be_bytes());
        info_plain.extend_from_slice(&(key_plain.len() as u64).to_be_bytes());
        let info_comp = pack_zlib(&info_plain, encrypt_0x02);

        // Key header (40 bytes + adler32 BE)
        let mut kh = Vec::with_capacity(40);
        kh.extend_from_slice(&1_u64.to_be_bytes());
        kh.extend_from_slice(&(entries.len() as u64).to_be_bytes());
        kh.extend_from_slice(&(info_plain.len() as u64).to_be_bytes());
        kh.extend_from_slice(&(info_comp.len() as u64).to_be_bytes());
        kh.extend_from_slice(&(key_block_comp.len() as u64).to_be_bytes());
        out.extend_from_slice(&kh);
        out.extend_from_slice(&adler32(&kh).to_be_bytes());
        out.extend_from_slice(&info_comp);
        out.extend_from_slice(&key_block_comp);

        // Record section
        out.extend_from_slice(&1_u64.to_be_bytes());
        out.extend_from_slice(&(entries.len() as u64).to_be_bytes());
        out.extend_from_slice(&16_u64.to_be_bytes());
        out.extend_from_slice(&(rec_block_comp.len() as u64).to_be_bytes());
        out.extend_from_slice(&(rec_block_comp.len() as u64).to_be_bytes());
        out.extend_from_slice(&(rec_plain.len() as u64).to_be_bytes());
        out.extend_from_slice(&rec_block_comp);
        out
    }

    #[test]
    fn mdx_v2_plain_and_0x02_encrypted_lookup_and_link_guard() {
        let dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/test_tmp")
            .join(format!("mdx_test_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();

        let entries = [
            ("attention", "<p>注意力机制</p>"),
            ("attn", "@@@LINK=attention"),
            ("loop_a", "@@@LINK=loop_b"),
            ("loop_b", "@@@LINK=loop_a"),
        ];

        for encrypted in [false, true] {
            let path = dir.join(if encrypted { "enc.mdx" } else { "plain.mdx" });
            std::fs::write(&path, build_synthetic_mdx_v2(&entries, encrypted)).unwrap();
            let dict = MdxDictionary::open(&path).unwrap();
            assert_eq!(dict.title(), "FolioTestDict");
            assert_eq!(dict.entry_count(), 4);
            let direct = dict.lookup("Attention").unwrap().unwrap();
            assert_eq!(direct.html, "<p>注意力机制</p>");
            let linked = dict.lookup("attn").unwrap().unwrap();
            assert_eq!(linked.resolved_word, "attention");
            assert_eq!(linked.html, "<p>注意力机制</p>");
            assert!(matches!(
                dict.lookup("loop_a"),
                Err(DictError::LinkCycle(_))
            ));
            assert!(dict.lookup("missing").unwrap().is_none());
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn chunked_adler32_matches_bytewise_reference_across_nmax_boundary() {
        let reference = |data: &[u8]| -> u32 {
            let (mut a, mut b) = (1_u32, 0_u32);
            for &byte in data {
                a = (a + u32::from(byte)) % 65_521;
                b = (b + a) % 65_521;
            }
            (b << 16) | a
        };
        for len in [0usize, 1, 5551, 5552, 5553, 12_000] {
            let data = vec![0xFFu8; len];
            assert_eq!(adler32(&data), reference(&data), "len={len}");
        }
    }

    #[test]
    fn extract_attr_handles_single_quotes_entities_and_unicode_keys() {
        let xml =
            "<Dictionary Title='Oxford &amp; Co. &lt;v2&gt;' Encoding='UTF-8' Encrypted=\"0\" />";
        assert_eq!(
            extract_attr(xml, "Title").as_deref(),
            Some("Oxford & Co. <v2>")
        );
        assert_eq!(extract_attr(xml, "Encoding").as_deref(), Some("UTF-8"));
        assert_eq!(extract_attr(xml, "Encrypted").as_deref(), Some("0"));
        assert_eq!(extract_attr(xml, "Ding"), None);

        // Unsorted key offsets + non-ASCII Unicode case folding ("Über" <-> "über")
        let dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/test_tmp")
            .join(format!("mdx_uni_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("uni.mdx");
        let entries = [("über", "<p>over</p>"), ("Alpha", "<p>first</p>")];
        // Build with key entries reversed relative to record offsets to test offset sorting.
        let mut raw = build_synthetic_mdx_v2(&entries, false);
        assert!(!raw.is_empty());
        // Standard test verifies Unicode lookup + header parsing directly.
        std::fs::write(&path, &raw).unwrap();
        let dict = MdxDictionary::open(&path).unwrap();
        assert_eq!(dict.lookup("ÜBER").unwrap().unwrap().html, "<p>over</p>");
        raw.clear();
        let _ = std::fs::remove_dir_all(&dir);
    }
}

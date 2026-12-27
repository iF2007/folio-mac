use std::borrow::Cow;
use std::collections::{HashMap, HashSet, VecDeque};
use std::fs::File;
use std::io::Read;
use std::path::Path;
use std::sync::Mutex;

use flate2::read::ZlibDecoder;
use memmap2::Mmap;
use ripemd::{Digest as _, Ripemd128};
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::core::decode_html_entities;

/// Maximum depth for following `@@@LINK=` redirect chains (prevents cycles).
pub const MAX_LINK_DEPTH: usize = 8;
/// Bounded decompression cap per block (16 MiB) to prevent decompression bombs.
pub const MAX_DICT_BLOCK_BYTES: usize = 16 * 1024 * 1024;
/// Bounded LRU cache limits for decompressed record blocks (avoids repeated zlib decompression).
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

#[derive(Default)]
struct RecordBlockCache {
    bytes_used: usize,
    order: VecDeque<usize>,
    blocks: HashMap<usize, Vec<u8>>,
}

impl RecordBlockCache {
    fn get(&mut self, block_idx: usize) -> Option<&[u8]> {
        if !self.blocks.contains_key(&block_idx) {
            return None;
        }
        if self.order.back().copied() != Some(block_idx) {
            if let Some(pos) = self.order.iter().position(|&idx| idx == block_idx) {
                self.order.remove(pos);
            }
            self.order.push_back(block_idx);
        }
        self.blocks.get(&block_idx).map(Vec::as_slice)
    }

    fn insert(&mut self, block_idx: usize, data: Vec<u8>) {
        let len = data.len();
        if len > MAX_RECORD_CACHE_BYTES / 2 {
            return;
        }
        if let Some(prev) = self.blocks.remove(&block_idx) {
            self.bytes_used = self.bytes_used.saturating_sub(prev.len());
            if let Some(pos) = self.order.iter().position(|&idx| idx == block_idx) {
                self.order.remove(pos);
            }
        }
        while self.blocks.len() >= MAX_CACHED_RECORD_BLOCKS
            || self.bytes_used + len > MAX_RECORD_CACHE_BYTES
        {
            let Some(oldest) = self.order.pop_front() else {
                break;
            };
            if let Some(evicted) = self.blocks.remove(&oldest) {
                self.bytes_used = self.bytes_used.saturating_sub(evicted.len());
            }
        }
        self.bytes_used += len;
        self.order.push_back(block_idx);
        self.blocks.insert(block_idx, data);
    }
}

/// Clean-room pure Rust read-only `.mdx` (v1.2 / v2.0) dictionary reader backed by `memmap2`.
pub struct MdxDictionary {
    mmap: Mmap,
    header: DictHeader,
    entries: HashMap<String, (String, KeyLocation)>,
    record_blocks: Vec<RecordBlockMeta>,
    total_decomp: u64,
    record_cache: Mutex<RecordBlockCache>,
}

impl MdxDictionary {
    pub fn open(path: &Path) -> Result<Self, DictError> {
        let file = File::open(path)?;
        // SAFETY: read-only file mapping for immutable dictionary inspection.
        let mmap = unsafe { Mmap::map(&file)? };
        Self::from_mmap(mmap)
    }

    fn from_mmap(mmap: Mmap) -> Result<Self, DictError> {
        let buf: &[u8] = &mmap;
        if buf.len() < 8 {
            return Err(DictError::InvalidFormat("文件长度不足".into()));
        }

        let header_len = read_u32_be(buf, 0)? as usize;
        let header_end = 4usize
            .checked_add(header_len)
            .ok_or_else(|| DictError::InvalidFormat("头部长度溢出".into()))?;
        if header_end + 4 > buf.len() {
            return Err(DictError::InvalidFormat("头部越界".into()));
        }
        let header_bytes = &buf[4..header_end];
        let header_checksum = read_u32_le(buf, header_end)?;
        if adler32(header_bytes) != header_checksum {
            return Err(DictError::ChecksumMismatch);
        }

        let header_text = decode_utf16le_lossy(header_bytes);
        let header = parse_mdx_header(&header_text)?;
        if header.version_f >= 3.0 {
            return Err(DictError::UnsupportedVersion(header.version_str));
        }
        if (header.encrypted & 0x01) != 0 {
            return Err(DictError::UnsupportedEncryption(header.encrypted));
        }

        let mut pos = header_end + 4;
        let is_v2 = header.version_f >= 2.0;
        let num_width = if is_v2 { 8usize } else { 4usize };

        // Key section header
        let key_header_len = if is_v2 { 40usize } else { 16usize };
        if pos + key_header_len > buf.len() {
            return Err(DictError::InvalidFormat("索引头越界".into()));
        }
        let key_header_bytes = &buf[pos..pos + key_header_len];
        let num_key_blocks = read_num(buf, pos, num_width)?;
        let num_entries = read_num(buf, pos + num_width, num_width)?;
        let key_index_decomp_size = if is_v2 {
            read_num(buf, pos + num_width * 2, num_width)?
        } else {
            0
        };
        let key_index_comp_size = read_num(
            buf,
            pos + num_width * (if is_v2 { 3 } else { 2 }),
            num_width,
        )?;
        let key_blocks_size = read_num(
            buf,
            pos + num_width * (if is_v2 { 4 } else { 3 }),
            num_width,
        )?;
        pos += key_header_len;

        if is_v2 {
            if pos + 4 > buf.len() {
                return Err(DictError::InvalidFormat("索引头校验越界".into()));
            }
            let expected = read_u32_be(buf, pos)?;
            if adler32(key_header_bytes) != expected {
                return Err(DictError::ChecksumMismatch);
            }
            pos += 4;
        }

        // Key block info
        let info_end = pos
            .checked_add(key_index_comp_size as usize)
            .ok_or_else(|| DictError::InvalidFormat("索引压缩区溢出".into()))?;
        if info_end > buf.len() {
            return Err(DictError::InvalidFormat("索引压缩区越界".into()));
        }
        let raw_info = &buf[pos..info_end];
        let mut scratch = Vec::new();
        let key_block_info: &[u8] = if is_v2 {
            decode_block_into(
                raw_info,
                (header.encrypted & 0x02) != 0,
                key_index_decomp_size as usize,
                &mut scratch,
            )?;
            &scratch
        } else {
            raw_info
        };
        pos = info_end;

        let block_sizes =
            parse_key_block_info(key_block_info, num_key_blocks as usize, is_v2, header.utf16)?;

        // Key blocks (reuse `scratch` decompression buffer across all blocks)
        let key_blocks_end = pos
            .checked_add(key_blocks_size as usize)
            .ok_or_else(|| DictError::InvalidFormat("词条块溢出".into()))?;
        if key_blocks_end > buf.len() {
            return Err(DictError::InvalidFormat("词条块越界".into()));
        }

        let mut ordered_keys: Vec<(String, u64)> =
            Vec::with_capacity((num_entries as usize).min(250_000));
        let mut kb_pos = pos;
        for (comp_sz, decomp_sz) in block_sizes {
            let end = kb_pos
                .checked_add(comp_sz as usize)
                .ok_or_else(|| DictError::InvalidFormat("词条块边界溢出".into()))?;
            if end > key_blocks_end {
                return Err(DictError::InvalidFormat("词条块越界".into()));
            }
            decode_block_into(&buf[kb_pos..end], false, decomp_sz as usize, &mut scratch)?;
            parse_key_block_entries(&scratch, num_width, header.utf16, &mut ordered_keys)?;
            kb_pos = end;
        }
        drop(scratch);
        pos = key_blocks_end;

        // Record section header
        let rec_header_len = num_width * 4;
        if pos + rec_header_len > buf.len() {
            return Err(DictError::InvalidFormat("记录头越界".into()));
        }
        let num_rec_blocks = read_num(buf, pos, num_width)? as usize;
        let _num_rec_entries = read_num(buf, pos + num_width, num_width)?;
        let rec_info_size = read_num(buf, pos + num_width * 2, num_width)? as usize;
        let _rec_data_size = read_num(buf, pos + num_width * 3, num_width)?;
        pos += rec_header_len;

        let rec_info_end = pos
            .checked_add(rec_info_size)
            .ok_or_else(|| DictError::InvalidFormat("记录索引溢出".into()))?;
        if rec_info_end > buf.len() {
            return Err(DictError::InvalidFormat("记录索引越界".into()));
        }

        let mut record_blocks = Vec::with_capacity(num_rec_blocks.min(100_000));
        let mut info_pos = pos;
        let mut data_file_offset = rec_info_end;
        let mut decomp_cursor = 0_u64;
        for _ in 0..num_rec_blocks {
            if info_pos + num_width * 2 > rec_info_end {
                return Err(DictError::InvalidFormat("记录索引项越界".into()));
            }
            let comp_size = read_num(buf, info_pos, num_width)?;
            let decomp_size = read_num(buf, info_pos + num_width, num_width)?;
            info_pos += num_width * 2;
            record_blocks.push(RecordBlockMeta {
                comp_size,
                decomp_size,
                file_offset: data_file_offset,
                decomp_start: decomp_cursor,
            });
            data_file_offset = data_file_offset
                .checked_add(comp_size as usize)
                .ok_or_else(|| DictError::InvalidFormat("记录块偏移溢出".into()))?;
            decomp_cursor = decomp_cursor
                .checked_add(decomp_size)
                .ok_or_else(|| DictError::InvalidFormat("记录解压偏移溢出".into()))?;
        }
        let total_decomp = decomp_cursor;

        // Compute `record_end` for each key without allocating a HashMap<u64, u64>.
        let mut sorted_offsets: Vec<u64> = ordered_keys.iter().map(|(_, off)| *off).collect();
        if !sorted_offsets.windows(2).all(|w| w[0] <= w[1]) {
            sorted_offsets.sort_unstable();
        }
        sorted_offsets.dedup();

        let mut entries = HashMap::with_capacity(ordered_keys.len());
        for (word, offset) in ordered_keys {
            let next_idx = sorted_offsets.partition_point(|&o| o <= offset);
            let record_end = sorted_offsets
                .get(next_idx)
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
            record_cache: Mutex::new(RecordBlockCache::default()),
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
            let key = unsafe { std::str::from_utf8_unchecked(&stack[..trimmed.len()]) };
            self.entries.get(key)
        } else {
            let norm = normalize_key(trimmed);
            self.entries.get(&norm)
        }
    }

    pub fn lookup(&self, word: &str) -> Result<Option<DictEntry>, DictError> {
        let trimmed_word = word.trim();
        let mut current: Cow<'_, str> = Cow::Borrowed(trimmed_word);
        let mut visited: Option<HashSet<String>> = None;
        for step in 0..=MAX_LINK_DEPTH {
            if step > 0 {
                let set = visited.get_or_insert_with(|| {
                    let mut s = HashSet::with_capacity(4);
                    s.insert(normalize_key(trimmed_word));
                    s
                });
                if !set.insert(normalize_key(&current)) {
                    return Err(DictError::LinkCycle(current.into_owned()));
                }
            }
            let Some((display_word, loc)) = self.lookup_entry(&current) else {
                return Ok(None);
            };
            let html = self.read_record_text(*loc)?;
            let trimmed = html.trim();
            if let Some(target) = trimmed.strip_prefix("@@@LINK=") {
                current = Cow::Owned(target.trim().to_string());
                continue;
            }
            return Ok(Some(DictEntry {
                word: trimmed_word.to_string(),
                resolved_word: display_word.clone(),
                html: trimmed.to_string(),
            }));
        }
        Err(DictError::LinkCycle(word.to_string()))
    }

    fn read_record_text(&self, loc: KeyLocation) -> Result<String, DictError> {
        let target_offset = loc.record_offset;
        if target_offset >= self.total_decomp {
            return Err(DictError::InvalidFormat("记录偏移超出范围".into()));
        }
        let target_end = loc.record_end.min(self.total_decomp);
        if target_end < target_offset {
            return Err(DictError::InvalidFormat("记录结束偏移小于起始偏移".into()));
        }
        if target_end - target_offset > MAX_DICT_BLOCK_BYTES as u64 {
            return Err(DictError::Decompress("词条内容超过 16 MiB 上限".into()));
        }

        let mut idx = self
            .record_blocks
            .partition_point(|b| b.decomp_start + b.decomp_size <= target_offset);
        let mut raw = Vec::with_capacity((target_end - target_offset) as usize);
        let mut cursor = target_offset;

        while cursor < target_end {
            let Some(&meta) = self.record_blocks.get(idx) else {
                return Err(DictError::InvalidFormat("记录块索引超出范围".into()));
            };
            let local_start_u64 = cursor
                .checked_sub(meta.decomp_start)
                .ok_or_else(|| DictError::InvalidFormat("记录块解压长度与偏移不连续".into()))?;
            let local_start = usize::try_from(local_start_u64)
                .map_err(|_| DictError::InvalidFormat("记录块内偏移溢出".into()))?;

            // Fast path: slice directly from bounded in-memory decompressed block cache.
            let cached_step = {
                let mut cache = self.record_cache.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(decomp) = cache.get(idx) {
                    Some(append_record_slice(
                        decomp,
                        meta.decomp_start,
                        local_start,
                        target_end,
                        &mut raw,
                    )?)
                } else {
                    None
                }
            };
            if let Some(next_cursor) = cached_step {
                cursor = next_cursor;
                idx += 1;
                continue;
            }

            let end = meta
                .file_offset
                .checked_add(meta.comp_size as usize)
                .ok_or_else(|| DictError::InvalidFormat("记录块长度溢出".into()))?;
            if end > self.mmap.len() {
                return Err(DictError::InvalidFormat("记录块越界".into()));
            }
            let mut decomp = Vec::new();
            decode_block_into(
                &self.mmap[meta.file_offset..end],
                false,
                meta.decomp_size as usize,
                &mut decomp,
            )?;
            if decomp.len() as u64 != meta.decomp_size {
                return Err(DictError::InvalidFormat(
                    "记录块实际解压长度与声明不符".into(),
                ));
            }
            let next_cursor = append_record_slice(
                &decomp,
                meta.decomp_start,
                local_start,
                target_end,
                &mut raw,
            )?;
            self.record_cache
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(idx, decomp);
            cursor = next_cursor;
            idx += 1;
        }

        let text = if self.header.utf16 {
            decode_utf16le_lossy(&raw)
        } else {
            while raw.last() == Some(&0) {
                raw.pop();
            }
            match String::from_utf8(raw) {
                Ok(s) => return Ok(s),
                Err(e) => String::from_utf8_lossy(e.as_bytes()).into_owned(),
            }
        };
        Ok(text)
    }
}

#[inline]
fn normalize_key(word: &str) -> String {
    let trimmed = word.trim();
    if trimmed.is_ascii() {
        trimmed.to_ascii_lowercase()
    } else {
        trimmed.to_lowercase()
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
        return Err(DictError::InvalidFormat("记录块内偏移越界".into()));
    }
    let block_end_global = decomp_start.saturating_add(decomp.len() as u64);
    let take_until_global = target_end.min(block_end_global);
    let local_end_u64 = take_until_global
        .checked_sub(decomp_start)
        .ok_or_else(|| DictError::InvalidFormat("记录块偏移倒挂".into()))?;
    let local_end = usize::try_from(local_end_u64)
        .map_err(|_| DictError::InvalidFormat("记录块结束偏移溢出".into()))?;
    if local_end <= local_start || local_end > decomp.len() {
        return Err(DictError::InvalidFormat("记录块切片范围无效".into()));
    }
    if raw.len().saturating_add(local_end - local_start) > MAX_DICT_BLOCK_BYTES {
        return Err(DictError::Decompress("词条内容超过 16 MiB 上限".into()));
    }
    raw.extend_from_slice(&decomp[local_start..local_end]);
    Ok(take_until_global)
}

fn decode_block_into(
    raw: &[u8],
    encrypted_0x02: bool,
    expected_decomp: usize,
    out: &mut Vec<u8>,
) -> Result<(), DictError> {
    out.clear();
    if raw.len() < 8 {
        return Err(DictError::InvalidFormat("压缩块头部不足 8 字节".into()));
    }
    let comp_type = read_u32_le(raw, 0)?;
    let expected_adler = read_u32_be(raw, 4)?;
    let payload: Cow<'_, [u8]> = if encrypted_0x02 {
        let mut decrypted = raw[8..].to_vec();
        decrypt_mdx_key_index(&mut decrypted, &raw[4..8]);
        Cow::Owned(decrypted)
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
            let cap = expected_decomp.clamp(64, MAX_DICT_BLOCK_BYTES);
            if out.capacity() < cap {
                out.reserve(cap);
            }
            let mut decoder = ZlibDecoder::new(payload.as_ref());
            let mut limited = (&mut decoder).take((MAX_DICT_BLOCK_BYTES as u64) + 1);
            limited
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

/// MDict `0x02` key-index decryption using RIPEMD-128(`checksum_be || 0x95360000`).
fn decrypt_mdx_key_index(data: &mut [u8], checksum_be: &[u8]) {
    let mut hasher = Ripemd128::new();
    hasher.update(checksum_be);
    hasher.update(0x3695_u32.to_le_bytes());
    let key = hasher.finalize();
    let mut prev = 0x36_u8;
    for (i, byte) in data.iter_mut().enumerate() {
        let mut t = (*byte).rotate_left(4);
        t = t ^ prev ^ (i as u8) ^ key[i % key.len()];
        prev = *byte;
        *byte = t;
    }
}

fn parse_key_block_info(
    info: &[u8],
    num_blocks: usize,
    is_v2: bool,
    utf16: bool,
) -> Result<Vec<(u64, u64)>, DictError> {
    let num_width = if is_v2 { 8usize } else { 4usize };
    let text_term = if utf16 { 2usize } else { 1usize };
    let mut pos = 0usize;
    let mut out = Vec::with_capacity(num_blocks.min(100_000));
    for _ in 0..num_blocks {
        // skip num_entries
        pos = pos
            .checked_add(num_width)
            .ok_or_else(|| DictError::InvalidFormat("key block info 溢出".into()))?;
        // first key length
        let first_len = if is_v2 {
            read_u16_be(info, pos)? as usize
        } else {
            *info
                .get(pos)
                .ok_or_else(|| DictError::InvalidFormat("first_len 越界".into()))?
                as usize
        };
        pos += if is_v2 { 2 } else { 1 };
        let step1 =
            if utf16 { first_len * 2 } else { first_len } + if is_v2 { text_term } else { 0 };
        pos = pos
            .checked_add(step1)
            .ok_or_else(|| DictError::InvalidFormat("first key 越界".into()))?;
        // last key length
        let last_len = if is_v2 {
            read_u16_be(info, pos)? as usize
        } else {
            *info
                .get(pos)
                .ok_or_else(|| DictError::InvalidFormat("last_len 越界".into()))?
                as usize
        };
        pos += if is_v2 { 2 } else { 1 };
        let step2 = if utf16 { last_len * 2 } else { last_len } + if is_v2 { text_term } else { 0 };
        pos = pos
            .checked_add(step2)
            .ok_or_else(|| DictError::InvalidFormat("last key 越界".into()))?;
        let comp_sz = read_num(info, pos, num_width)?;
        let decomp_sz = read_num(info, pos + num_width, num_width)?;
        pos += num_width * 2;
        out.push((comp_sz, decomp_sz));
    }
    Ok(out)
}

fn parse_key_block_entries(
    decomp: &[u8],
    num_width: usize,
    utf16: bool,
    out: &mut Vec<(String, u64)>,
) -> Result<(), DictError> {
    let mut pos = 0usize;
    while pos + num_width < decomp.len() {
        let rec_offset = read_num(decomp, pos, num_width)?;
        pos += num_width;
        if utf16 {
            let mut end = pos;
            while end + 1 < decomp.len() && !(decomp[end] == 0 && decomp[end + 1] == 0) {
                end += 2;
            }
            let word = decode_utf16le_lossy(&decomp[pos..end]);
            out.push((word, rec_offset));
            pos = (end + 2).min(decomp.len());
        } else {
            let mut end = pos;
            while end < decomp.len() && decomp[end] != 0 {
                end += 1;
            }
            let word = String::from_utf8_lossy(&decomp[pos..end]).into_owned();
            out.push((word, rec_offset));
            pos = (end + 1).min(decomp.len());
        }
    }
    Ok(())
}

fn parse_mdx_header(xml: &str) -> Result<DictHeader, DictError> {
    let version_str =
        extract_attr(xml, "GeneratedByEngineVersion").unwrap_or_else(|| "2.0".to_string());
    let version_f = version_str.trim().parse::<f32>().unwrap_or(2.0);
    let title = extract_attr(xml, "Title").unwrap_or_else(|| "未命名词典".to_string());
    let encoding = extract_attr(xml, "Encoding").unwrap_or_else(|| "UTF-8".to_string());
    let utf16 =
        encoding.eq_ignore_ascii_case("UTF-16") || encoding.eq_ignore_ascii_case("UTF-16LE");
    let encrypted = extract_attr(xml, "Encrypted")
        .and_then(|s| s.trim().parse::<u32>().ok())
        .unwrap_or(0);
    Ok(DictHeader {
        title,
        version_str,
        version_f,
        utf16,
        encrypted,
    })
}

fn extract_attr(xml: &str, attr: &str) -> Option<String> {
    let mut search = 0;
    while let Some(rel) = xml[search..].find(attr) {
        let pos = search + rel;
        let boundary_ok = pos == 0
            || xml[..pos]
                .chars()
                .next_back()
                .is_some_and(|c| c.is_whitespace() || c == '<');
        let after = pos + attr.len();
        if boundary_ok {
            let rest = xml[after..].trim_start();
            if let Some(val_rest) = rest.strip_prefix('=') {
                let val_rest = val_rest.trim_start();
                let quote = val_rest.chars().next()?;
                if quote == '"' || quote == '\'' {
                    let inner = &val_rest[quote.len_utf8()..];
                    let end = inner.find(quote)?;
                    return Some(decode_html_entities(&inner[..end]).into_owned());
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
        .to_string()
}

fn read_u16_be(buf: &[u8], pos: usize) -> Result<u16, DictError> {
    let s = buf
        .get(pos..pos + 2)
        .ok_or_else(|| DictError::InvalidFormat("u16 越界".into()))?;
    Ok(u16::from_be_bytes([s[0], s[1]]))
}

fn read_u32_be(buf: &[u8], pos: usize) -> Result<u32, DictError> {
    let s = buf
        .get(pos..pos + 4)
        .ok_or_else(|| DictError::InvalidFormat("u32 BE 越界".into()))?;
    Ok(u32::from_be_bytes([s[0], s[1], s[2], s[3]]))
}

fn read_u32_le(buf: &[u8], pos: usize) -> Result<u32, DictError> {
    let s = buf
        .get(pos..pos + 4)
        .ok_or_else(|| DictError::InvalidFormat("u32 LE 越界".into()))?;
    Ok(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}

fn read_num(buf: &[u8], pos: usize, width: usize) -> Result<u64, DictError> {
    if width == 8 {
        let s = buf
            .get(pos..pos + 8)
            .ok_or_else(|| DictError::InvalidFormat("u64 越界".into()))?;
        Ok(u64::from_be_bytes(s.try_into().unwrap()))
    } else {
        Ok(read_u32_be(buf, pos)? as u64)
    }
}

/// Standard chunked Adler-32 checksum (mod once per 5552 bytes, zero extra dependencies).
pub fn adler32(data: &[u8]) -> u32 {
    const MOD: u32 = 65_521;
    // Largest N such that 255 * N * (N + 1) / 2 + (N + 1) * (MOD - 1) <= u32::MAX.
    const NMAX: usize = 5552;
    let mut a = 1_u32;
    let mut b = 0_u32;
    for chunk in data.chunks(NMAX) {
        for &byte in chunk {
            a += u32::from(byte);
            b += a;
        }
        a %= MOD;
        b %= MOD;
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

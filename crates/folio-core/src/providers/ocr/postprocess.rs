//! Shared OCR post-processing: `BboxAligner`, `MarginCropTransform`,
//! vertical-slice interpolation, code/URL/identifier-safe CJK punctuation/spacing repair,
//! and native PDF inline-math recovery.

use std::collections::{HashMap, HashSet};

use crate::core::types::{BlockType, DocumentBlock, InlineSpan, NormalizedRect, ParsedDocument};

/// Normalized margin crop box `[x0, y0, x1, y1]` in full-page `[0, 1]` coordinates.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MarginCropTransform {
    pub x0: f32,
    pub y0: f32,
    pub x1: f32,
    pub y1: f32,
    pub orig_w: u32,
    pub orig_h: u32,
    pub crop_x: u32,
    pub crop_y: u32,
    pub crop_w: u32,
    pub crop_h: u32,
    pub saved_area_ratio: f32,
}
impl MarginCropTransform {
    /// Map a normalized `[0, 1]` rect in cropped-image space back to full-page `[0, 1]` space.
    pub fn map_rect_to_full_page(&self, r: NormalizedRect) -> NormalizedRect {
        let (w, h) = ((self.x1 - self.x0).max(1e-4), (self.y1 - self.y0).max(1e-4));
        let (x0, y0) = (
            (self.x0 + r.x0 * w).clamp(0.0, 1.0),
            (self.y0 + r.y0 * h).clamp(0.0, 1.0),
        );
        let x1 = (self.x0 + r.x1 * w)
            .clamp(0.0, 1.0)
            .max((x0 + 0.001).min(1.0));
        let y1 = (self.y0 + r.y1 * h)
            .clamp(0.0, 1.0)
            .max((y0 + 0.001).min(1.0));
        NormalizedRect::clamped(x0, y0, x1, y1).unwrap_or(r)
    }
    pub fn map_blocks_to_full_page(&self, blocks: &mut [DocumentBlock]) {
        for blk in blocks.iter_mut().filter(|b| !is_placeholder_rect(b.bbox)) {
            blk.bbox = self.map_rect_to_full_page(blk.bbox);
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct NativeLineRect {
    pub text: String,
    pub bbox: NormalizedRect,
}

fn is_han(c: char) -> bool {
    matches!(c, '\u{3400}'..='\u{9FFF}' | '\u{F900}'..='\u{FAFF}')
}
fn is_cjk(c: char) -> bool {
    is_han(c)
        || matches!(c, '\u{3000}'..='\u{30FF}' | '\u{31F0}'..='\u{31FF}' | '\u{1100}'..='\u{11FF}' | '\u{AC00}'..='\u{D7AF}')
}

fn tokenize_normalized(s: &str) -> HashSet<String> {
    let (mut toks, mut lat, mut prev) = (HashSet::new(), String::new(), None::<char>);
    for ch in s.chars() {
        if is_cjk(ch) && !('\u{3000}'..='\u{303F}').contains(&ch) {
            if !lat.is_empty() {
                toks.insert(std::mem::take(&mut lat));
            }
            toks.insert(ch.to_string());
            if let Some(p) = prev {
                toks.insert(format!("{p}{ch}"));
            }
            prev = Some(ch);
        } else if ch.is_alphanumeric() {
            prev = None;
            lat.extend(ch.to_lowercase());
        } else {
            prev = None;
            if !lat.is_empty() {
                toks.insert(std::mem::take(&mut lat));
            }
        }
    }
    if !lat.is_empty() {
        toks.insert(lat);
    }
    toks
}
fn token_overlap(a: &HashSet<String>, b: &HashSet<String>) -> f32 {
    if a.is_empty() || b.is_empty() {
        return 0.0;
    }
    let (inter, m) = (a.intersection(b).count() as f32, a.len().min(b.len()));
    if m < 2 {
        inter / (a.len() as f32 + b.len() as f32 - inter).max(1.0)
    } else {
        inter / m as f32
    }
}

pub struct BboxAligner;
impl BboxAligner {
    pub fn align_texts(texts: &[&str], lines: &[NativeLineRect]) -> Vec<Option<NormalizedRect>> {
        let lt: Vec<_> = lines.iter().map(|l| tokenize_normalized(&l.text)).collect();
        let bt: Vec<_> = texts.iter().map(|t| tokenize_normalized(t)).collect();
        let (mut cur, mut out) = (0, Vec::with_capacity(texts.len()));
        for (bi, toks) in bt.iter().enumerate() {
            if toks.is_empty() || cur >= lines.len() {
                out.push(None);
                continue;
            }
            let (mut best, mut bs) = (None, 0.0_f32);
            for (i, l) in lt.iter().enumerate().skip(cur) {
                let s = token_overlap(toks, l);
                if s > bs {
                    (best, bs) = (Some(i), s);
                    if s >= 0.85 && l.len() >= 2 && toks.len() >= 2 {
                        break;
                    }
                }
            }
            let Some(start) = best.filter(|_| bs >= 0.35) else {
                out.push(None);
                continue;
            };
            let (mut mg, mut cov, mut end) = (
                lines[start].bbox,
                lt[start]
                    .intersection(toks)
                    .cloned()
                    .collect::<HashSet<_>>(),
                start,
            );
            while end + 1 < lines.len() && cov.len() < toks.len() {
                let nl = &lt[end + 1];
                if nl.is_empty() {
                    break;
                }
                let (mut hits, mut strong) = (0, 0);
                for t in nl.iter().filter(|t| toks.contains(*t) && !cov.contains(*t)) {
                    hits += 1;
                    strong += usize::from(t.chars().nth(1).is_some());
                }
                let cv = hits as f32 / nl.len() as f32;
                if hits == 0 || !((strong >= 1 && cv >= 0.30) || (hits >= 2 && cv >= 0.50)) {
                    break;
                }
                if bt[bi + 1..]
                    .iter()
                    .find(|t| !t.is_empty())
                    .is_some_and(|nt| {
                        let ns = token_overlap(nt, nl);
                        ns >= 0.35 && ns > cv
                    })
                {
                    break;
                }
                end += 1;
                let nb = lines[end].bbox;
                mg = NormalizedRect {
                    x0: mg.x0.min(nb.x0),
                    y0: mg.y0.min(nb.y0),
                    x1: mg.x1.max(nb.x1),
                    y1: mg.y1.max(nb.y1),
                };
                cov.extend(nl.intersection(toks).cloned());
            }
            cur = end + 1;
            out.push(Some(mg));
        }
        out
    }
    pub fn align_blocks(blocks: &mut [DocumentBlock], native_lines: &[NativeLineRect]) -> usize {
        let aligned = Self::align_texts(
            &blocks.iter().map(|b| b.text.as_str()).collect::<Vec<_>>(),
            native_lines,
        );
        let mut updated = 0;
        let flags: Vec<bool> = blocks
            .iter_mut()
            .zip(aligned)
            .map(|(b, r)| match r {
                Some(x) => {
                    b.bbox = x;
                    updated += 1;
                    true
                }
                None => is_fixed_image_block(b),
            })
            .collect();
        if flags.iter().any(|&f| f) && flags.iter().any(|&f| !f) {
            interpolate_unaligned_bboxes(blocks, &flags);
        }
        updated
    }
}

fn is_fixed_image_block(b: &DocumentBlock) -> bool {
    matches!(b.block_type, BlockType::Image | BlockType::Chart) && !is_placeholder_rect(b.bbox)
}

/// Assign non-overlapping vertical slices between neighboring aligned blocks so unaligned
/// formulas/tables never stack on an overlapping `[0.05, 0.05, 0.95, 0.95]` rectangle.
pub fn interpolate_unaligned_bboxes(blocks: &mut [DocumentBlock], aligned: &[bool]) {
    let (n, mut i) = (blocks.len(), 0);
    if n == 0 || aligned.len() != n {
        return;
    }
    while i < n {
        if aligned[i] {
            i += 1;
            continue;
        }
        let s = i;
        while i < n && !aligned[i] {
            i += 1;
        }
        let y_lo = if s > 0 && aligned[s - 1] {
            blocks[s - 1].bbox.y1.clamp(0.0, 0.995)
        } else {
            0.02
        };
        let y_hi = (if i < n && aligned[i] {
            blocks[i].bbox.y0.clamp(0.0, 0.999)
        } else {
            0.98
        })
        .max(y_lo + 0.002)
        .min(0.999);
        let step = (y_hi - y_lo).max(1e-4) / (i - s) as f32;
        for (k, blk) in blocks[s..i].iter_mut().enumerate() {
            let y0 = (y_lo + step * k as f32).clamp(y_lo, y_hi - 1e-5);
            let y1 = if k + 1 == i - s {
                y_hi
            } else {
                (y_lo + step * (k + 1) as f32).clamp(y0 + 1e-5, y_hi)
            };
            if let Ok(r) = NormalizedRect::clamped(0.05, y0, 0.95, y1) {
                blk.bbox = r;
            }
        }
    }
}

fn is_esc(bytes: &[u8], pos: usize) -> bool {
    bytes[..pos]
        .iter()
        .rev()
        .take_while(|&&b| b == b'\\')
        .count()
        % 2
        == 1
}
fn single_dollar_close(b: &[u8], from: usize) -> Option<usize> {
    for j in from..b.len() {
        if b[j] == b'\n' && b.get(j + 1) == Some(&b'\n') {
            return None;
        }
        if b[j] == b'$' && !is_esc(b, j) {
            return (b.get(j + 1) != Some(&b'$') && j > from).then_some(j);
        }
    }
    None
}
fn math_seg_end(b: &[u8], s: usize) -> Option<usize> {
    if b.get(s) != Some(&b'$') || is_esc(b, s) {
        return None;
    }
    if b.get(s + 1) == Some(&b'$') {
        (s + 2..b.len().saturating_sub(1))
            .find(|&j| b[j] == b'$' && b[j + 1] == b'$' && !is_esc(b, j))
            .filter(|&j| j > s + 2)
            .map(|j| j + 2)
    } else {
        single_dollar_close(b, s + 1).map(|c| c + 1)
    }
}

pub fn is_placeholder_rect(r: NormalizedRect) -> bool {
    (r.x1 - r.x0) >= 0.90 && (r.y1 - r.y0) >= 0.90
}

const COMMON_UNITS: &str = " px pt em rem vh vw ch ex ms ns us hz khz mhz ghz kb mb gb tb pb kib mib gib tib kbps mbps gbps dpi ppi fps rpm db kg mg ug cm mm um nm km ml kv mv ma kw mw gw wh kwh mah ";

fn is_common_unit(cs: &[char], idx: usize, len: usize) -> bool {
    if len == 0 || len > 4 || idx + len > cs.len() {
        return false;
    }
    let mut pat = [b' '; 6];
    for (i, ch) in cs[idx..idx + len].iter().enumerate() {
        if !ch.is_ascii_alphabetic() {
            return false;
        }
        pat[i + 1] = (*ch as u8).to_ascii_lowercase();
    }
    std::str::from_utf8(&pat[..len + 2]).is_ok_and(|p| COMMON_UNITS.contains(p))
}

fn url_span_end(cs: &[char], idx: usize) -> Option<usize> {
    let min_len = if cs[idx..].starts_with(&['h', 't', 't', 'p', 's', ':', '/', '/']) {
        8
    } else if cs[idx..].starts_with(&['h', 't', 't', 'p', ':', '/', '/']) {
        7
    } else {
        return None;
    };
    let mut end = idx + min_len;
    let (mut open_p, mut close_p) = (0usize, 0usize);
    while end < cs.len() {
        let c = cs[end];
        if c.is_whitespace()
            || is_cjk(c)
            || matches!(
                c,
                '`' | '<' | '>' | '"' | '\'' | '，' | '。' | '；' | '：' | '、' | '）' | '】'
            )
        {
            break;
        }
        if c == '(' {
            open_p += 1;
        } else if c == ')' {
            if close_p == open_p {
                break;
            }
            close_p += 1;
        }
        end += 1;
    }
    while end > idx + min_len {
        match cs[end - 1] {
            ';' | ',' => end -= 1,
            _ => break,
        }
    }
    (end > idx + min_len).then_some(end)
}

fn build_paren_index(cs: &[char]) -> (Vec<usize>, Vec<usize>, Vec<usize>) {
    let n = cs.len();
    let mut close_at = vec![usize::MAX; n];
    let mut cjk_pf = vec![0usize; n + 1];
    let mut delim_pf = vec![0usize; n + 1];
    for (i, &c) in cs.iter().enumerate() {
        cjk_pf[i + 1] = cjk_pf[i] + usize::from(is_cjk(c));
        delim_pf[i + 1] = delim_pf[i] + usize::from(matches!(c, ',' | ';' | ':' | '=' | '|'));
    }
    let mut stack: Vec<usize> = Vec::new();
    let mut has_more_tick = true;
    let mut i = 0usize;
    while i < n {
        let c = cs[i];
        if c == '`' && has_more_tick {
            if let Some(rel) = cs[i + 1..].iter().position(|&x| x == '`') {
                i += 2 + rel;
                continue;
            }
            has_more_tick = false;
        }
        if c == 'h' {
            if let Some(end) = url_span_end(cs, i) {
                i = end;
                continue;
            }
        }
        match c {
            '(' => stack.push(i),
            ')' => {
                if let Some(open) = stack.pop() {
                    close_at[open] = i;
                }
            }
            _ => {}
        }
        i += 1;
    }
    (close_at, cjk_pf, delim_pf)
}

fn needs_space(prev: char, ch: char, cs: &[char], idx: usize) -> bool {
    if (is_han(prev) && ch.is_ascii_alphanumeric()) || (prev.is_ascii_alphanumeric() && is_han(ch))
    {
        return true;
    }
    if prev.is_ascii_alphabetic() && ch.is_ascii_digit() {
        let lb = cs[..idx]
            .iter()
            .rev()
            .take_while(|c| c.is_ascii_alphabetic())
            .count();
        let d = cs[idx..].iter().take_while(|c| c.is_ascii_digit()).count();
        return lb >= 2
            && d > 0
            && cs.get(idx + d) == Some(&'.')
            && cs.get(idx + d + 1).is_some_and(|c| c.is_ascii_digit());
    }
    if prev.is_ascii_digit() && ch.is_ascii_alphabetic() {
        let run = cs[idx..]
            .iter()
            .take_while(|c| c.is_ascii_alphabetic())
            .count();
        if run >= 2 && !is_common_unit(cs, idx, run) {
            let s = idx
                - cs[..idx]
                    .iter()
                    .rev()
                    .take_while(|c| c.is_ascii_digit() || **c == '.')
                    .count();
            return s == 0 || cs[s - 1].is_whitespace() || is_han(cs[s - 1]);
        }
    }
    false
}

/// Single-pass O(N) CJK punctuation & spacing normalizer preserving inline code, URLs, and call parens.
fn repair_prose_into(text: &str, out: &mut String) {
    if !text.chars().any(is_cjk) {
        out.push_str(text);
        return;
    }
    let cs: Vec<char> = text.chars().collect();
    let paren_idx = (text.contains('(') && text.contains(')')).then(|| build_paren_index(&cs));
    let mut paren_stack: Vec<bool> = Vec::new();
    let mut has_more_tick = true;
    let mut idx = 0usize;
    while idx < cs.len() {
        let ch = cs[idx];
        let prev = idx.checked_sub(1).map(|i| cs[i]);
        let next = cs.get(idx + 1).copied();
        // Protect inline backtick code spans verbatim.
        if ch == '`' && has_more_tick {
            if let Some(rel) = cs[idx + 1..].iter().position(|&c| c == '`') {
                out.extend(&cs[idx..=idx + 1 + rel]);
                idx += 2 + rel;
                continue;
            }
            has_more_tick = false;
        }
        // Protect http:// and https:// URLs (including :port and balanced parens) verbatim.
        if ch == 'h' {
            if let Some(end) = url_span_end(&cs, idx) {
                if prev.is_some_and(|p| needs_space(p, ch, &cs, idx)) {
                    out.push(' ');
                }
                out.extend(&cs[idx..end]);
                idx = end;
                continue;
            }
        }
        // Protect identifier calls ident(...) and ASCII arg lists like 调用(x, y)函数.
        if ch == '(' {
            let is_ident_call = prev.is_some_and(|p| p.is_ascii_alphanumeric() || p == '_');
            if let Some((ref close_at, ref cjk_pf, ref delim_pf)) = paren_idx {
                let close = close_at[idx];
                if close != usize::MAX {
                    let ascii_arg_list =
                        cjk_pf[close] == cjk_pf[idx + 1] && delim_pf[close] > delim_pf[idx + 1];
                    if is_ident_call || ascii_arg_list {
                        out.extend(&cs[idx..=close]);
                        idx = close + 1;
                        continue;
                    }
                }
            }
        }
        let wide = match ch {
            ',' => Some('，'),
            ';' => Some('；'),
            ':' => Some('：'),
            '(' => Some('（'),
            ')' => Some('）'),
            _ => None,
        };
        let is_wide = if ch == ')' {
            paren_stack.pop().unwrap_or(false)
        } else {
            prev.is_some_and(is_cjk) || next.is_some_and(is_cjk)
        };
        let emit = match wide {
            Some(w) if is_wide => w,
            _ => ch,
        };
        if ch == '(' {
            paren_stack.push(emit == '（');
        }
        if prev.is_some_and(|p| needs_space(p, emit, &cs, idx)) {
            out.push(' ');
        }
        out.push(emit);
        idx += 1;
    }
}
fn map_outside(
    s: &str,
    mut find_end: impl FnMut(&[u8], usize) -> Option<usize>,
    mut on_gap: impl FnMut(&str, &mut String),
    mut on_span: impl FnMut(&str, &mut String),
) -> String {
    let (b, mut out, mut seg, mut i) = (s.as_bytes(), String::with_capacity(s.len()), 0, 0);
    while i < b.len() {
        if let Some(end) = find_end(b, i) {
            if seg < i {
                on_gap(&s[seg..i], &mut out);
            }
            on_span(&s[i..end], &mut out);
            (i, seg) = (end, end);
        } else {
            i += 1;
        }
    }
    if seg < s.len() {
        on_gap(&s[seg..], &mut out);
    }
    out
}

pub fn repair_ocr_recognition_text(text: &str) -> String {
    if !text.chars().any(is_cjk) {
        return text.into();
    }
    if !text.contains('$') {
        let mut out = String::with_capacity(text.len());
        repair_prose_into(text, &mut out);
        return out;
    }
    map_outside(
        text,
        |b, i| (b[i] == b'$').then(|| math_seg_end(b, i)).flatten(),
        repair_prose_into,
        |s, out| out.push_str(s),
    )
}
fn repair_text_entities(text: &str) -> String {
    if !text.contains('&') {
        return repair_ocr_recognition_text(text);
    }
    map_outside(
        text,
        |b, i| {
            if b[i] != b'&' {
                return None;
            }
            let mut j = i + 1;
            while j < b.len() && j - i <= 16 && (b[j].is_ascii_alphanumeric() || b[j] == b'#') {
                j += 1;
            }
            (j > i + 1 && b.get(j) == Some(&b';')).then_some(j + 1)
        },
        |g, out| out.push_str(&repair_ocr_recognition_text(g)),
        |s, out| out.push_str(s),
    )
}
fn repair_html(html: &str) -> String {
    if !html.chars().any(is_cjk) {
        return html.into();
    }
    let depth = std::cell::Cell::new(0usize);
    map_outside(
        html,
        |b, i| {
            if b[i] != b'<' {
                return None;
            }
            let (mut j, mut q) = (i + 1, None);
            while j < b.len() {
                if q == Some(b[j]) {
                    q = None;
                } else if q.is_none() && (b[j] == b'"' || b[j] == b'\'') {
                    q = Some(b[j]);
                } else if q.is_none() && b[j] == b'>' {
                    return Some(j + 1);
                }
                j += 1;
            }
            None
        },
        |n, out| {
            out.push_str(&if depth.get() > 0 {
                n.into()
            } else {
                repair_text_entities(n)
            })
        },
        |tag, out| {
            out.push_str(tag);
            let inner = tag.trim_start_matches('<').trim_end_matches('>').trim();
            if !inner.ends_with('/') {
                let (close, rest) = inner
                    .strip_prefix('/')
                    .map_or((false, inner), |r| (true, r.trim_start()));
                let name: String = rest
                    .chars()
                    .take_while(|c| c.is_ascii_alphanumeric())
                    .map(|c| c.to_ascii_lowercase())
                    .collect();
                if matches!(name.as_str(), "code" | "pre") {
                    depth.set(if close {
                        depth.get().saturating_sub(1)
                    } else {
                        depth.get().saturating_add(1)
                    });
                }
            }
        },
    )
}
fn is_non_prose(bt: BlockType) -> bool {
    matches!(
        bt,
        BlockType::Code | BlockType::CodeBody | BlockType::AlgorithmBody | BlockType::Equation
    )
}
fn repair_spans(spans: &mut [InlineSpan]) {
    for s in spans {
        match s {
            InlineSpan::Text { content, .. } => *content = repair_ocr_recognition_text(content),
            InlineSpan::Hyperlink { content, .. } => repair_spans(content),
            _ => {}
        }
    }
}
pub fn repair_parsed_document_ocr_text(doc: &mut ParsedDocument) {
    for p in &mut doc.pages {
        for blk in p.blocks.iter_mut().filter(|b| !is_non_prose(b.block_type)) {
            blk.text = repair_ocr_recognition_text(&blk.text);
            if let Some(h) = blk.content_html.as_mut() {
                *h = repair_html(h);
            }
            repair_spans(&mut blk.spans);
        }
    }
}

struct NativePageIndex {
    chars: Vec<char>,
    compact: Vec<char>,
    map: Vec<usize>,
}
impl NativePageIndex {
    fn build(native: &str) -> Option<Self> {
        if native.chars().filter(|c| c.is_alphanumeric()).count() < 12 {
            return None;
        }
        let chars: Vec<char> = native.chars().collect();
        let (compact, map) = chars
            .iter()
            .enumerate()
            .filter(|(_, c)| !c.is_whitespace())
            .map(|(i, &c)| (c, i))
            .unzip();
        Some(Self {
            chars,
            compact,
            map,
        })
    }
    fn replace_math(&self, before: &str, after: &str, latex: &str) -> Option<String> {
        let (bnw, anw): (Vec<char>, Vec<char>) = (
            before.chars().filter(|c| !c.is_whitespace()).collect(),
            after.chars().filter(|c| !c.is_whitespace()).collect(),
        );
        if bnw.is_empty() || anw.is_empty() {
            return None;
        }
        let (ll, la, ra) = (2..=4).rev().find_map(|w| {
            let (l, r) = (
                &bnw[bnw.len().saturating_sub(w)..],
                &anw[..anw.len().min(w)],
            );
            let la = self.compact.windows(l.len()).position(|win| win == l)?;
            let ra = la
                + l.len()
                + self
                    .compact
                    .get(la + l.len()..)?
                    .windows(r.len())
                    .position(|win| win == r)?;
            Some((l.len(), la, ra))
        })?;
        let gap: String = self
            .chars
            .get(self.map[la + ll - 1] + 1..self.map[ra])?
            .iter()
            .collect();
        let t = gap.trim();
        (!t.is_empty()
            && t.chars().count() <= 16
            && !t.chars().any(|c| c.is_alphanumeric())
            && latex.chars().any(|c| c.is_alphanumeric()))
        .then(|| t.chars().filter(|c| !c.is_whitespace()).collect())
    }
}
fn repair_math_with_index(text: &str, idx: &NativePageIndex) -> String {
    if !text.contains('$') {
        return text.into();
    }
    let (b, mut out, mut i) = (text.as_bytes(), String::with_capacity(text.len()), 0);
    while i < b.len() {
        if b[i] == b'$' && !is_esc(b, i) && b.get(i + 1) != Some(&b'$') {
            if let Some(end) = single_dollar_close(b, i + 1) {
                if let Some(rep) = idx.replace_math(&text[..i], &text[end + 1..], &text[i + 1..end])
                {
                    out.push_str(&rep);
                    i = end + 1;
                    continue;
                }
            }
        }
        let ch = text[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}
pub fn repair_inline_math_from_native(text: &str, native: &str) -> String {
    NativePageIndex::build(native).map_or_else(|| text.into(), |i| repair_math_with_index(text, &i))
}
fn flatten_spans(spans: &[InlineSpan], out: &mut String) {
    for s in spans {
        match s {
            InlineSpan::Text { content, .. }
            | InlineSpan::CodeInline { content }
            | InlineSpan::EquationInline { content } => out.push_str(content),
            InlineSpan::Hyperlink { content, .. } => flatten_spans(content, out),
        }
    }
}
fn repair_spans_native(
    spans: &mut [InlineSpan],
    idx: &NativePageIndex,
    prefix: &str,
    suffix: &str,
) {
    for i in 0..spans.len() {
        let (mut before, mut after) = (String::from(prefix), String::new());
        flatten_spans(&spans[..i], &mut before);
        flatten_spans(&spans[i + 1..], &mut after);
        after.push_str(suffix);
        match &mut spans[i] {
            InlineSpan::EquationInline { content } => {
                if let Some(r) = idx.replace_math(&before, &after, content) {
                    spans[i] = InlineSpan::Text {
                        content: r,
                        styles: vec![],
                    };
                }
            }
            InlineSpan::Hyperlink { content, .. } => {
                repair_spans_native(content, idx, &before, &after)
            }
            _ => {}
        }
    }
}
pub fn repair_parsed_document_from_native(
    doc: &mut ParsedDocument,
    native_by_page: &HashMap<u32, String>,
) {
    for p in &mut doc.pages {
        let Some(idx) = native_by_page
            .get(&p.page_idx)
            .and_then(|s| NativePageIndex::build(s))
        else {
            continue;
        };
        for blk in p.blocks.iter_mut().filter(|b| !is_non_prose(b.block_type)) {
            blk.text = repair_math_with_index(&blk.text, &idx);
            if !blk.spans.is_empty() {
                repair_spans_native(&mut blk.spans, &idx, "", "");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::types::{ParseMode, ParseTier, ParsedPage};

    #[test]
    fn bbox_aligner_maps_english_cjk_and_skips_empty_separators() {
        let lines = vec![
            NativeLineRect {
                text: "1. Introduction to Local Reflow".into(),
                bbox: NormalizedRect::new(0.1, 0.1, 0.6, 0.14).unwrap(),
            },
            NativeLineRect {
                text: "Modern deep reading workflows require".into(),
                bbox: NormalizedRect::new(0.1, 0.2, 0.8, 0.24).unwrap(),
            },
            NativeLineRect {
                text: "accurate layout reconstruction across PDFs.".into(),
                bbox: NormalizedRect::new(0.1, 0.25, 0.78, 0.29).unwrap(),
            },
        ];
        let aligned = BboxAligner::align_texts(
            &[
                "Introduction to Local Reflow",
                "Modern deep reading workflows require accurate layout reconstruction across PDFs.",
            ],
            &lines,
        );
        assert_eq!(aligned[0], Some(lines[0].bbox));
        assert_eq!(
            aligned[1],
            Some(NormalizedRect::new(0.1, 0.2, 0.8, 0.29).unwrap())
        );

        let cjk = vec![
            NativeLineRect {
                text: "深度学习模型需要".into(),
                bbox: NormalizedRect::new(0.1, 0.1, 0.5, 0.14).unwrap(),
            },
            NativeLineRect {
                text: "高效的局部重排。".into(),
                bbox: NormalizedRect::new(0.1, 0.15, 0.48, 0.19).unwrap(),
            },
            NativeLineRect {
                text: "你好，世界！".into(),
                bbox: NormalizedRect::new(0.1, 0.3, 0.35, 0.34).unwrap(),
            },
        ];
        assert_eq!(
            BboxAligner::align_texts(&["深度学习模型需要高效的局部重排"], &cjk)[0],
            Some(NormalizedRect::new(0.1, 0.1, 0.5, 0.19).unwrap())
        );
        assert_eq!(
            BboxAligner::align_texts(&["深刁学习模型需要"], &cjk)[0],
            Some(cjk[0].bbox)
        );
        assert_eq!(
            BboxAligner::align_texts(&["你好世界"], &cjk)[0],
            Some(cjk[2].bbox)
        );
        assert_eq!(
            BboxAligner::align_texts(&["天体物理学观测报告"], &cjk)[0],
            None
        );

        let de_lines = vec![
            NativeLineRect {
                text: "量子计算正在改变密码学".into(),
                bbox: NormalizedRect::new(0.1, 0.40, 0.9, 0.44).unwrap(),
            },
            NativeLineRect {
                text: "农业灌溉依赖稳定的季节性降水".into(),
                bbox: NormalizedRect::new(0.1, 0.50, 0.9, 0.54).unwrap(),
            },
        ];
        let de_res = BboxAligner::align_texts(
            &[
                "量子计算正在改变密码学的未来",
                "农业灌溉依赖稳定的季节性降水",
            ],
            &de_lines,
        );
        assert_eq!(de_res[0], Some(de_lines[0].bbox));
        assert_eq!(de_res[1], Some(de_lines[1].bbox));

        let sep_lines = vec![
            NativeLineRect {
                text: "第一章 绪论".into(),
                bbox: NormalizedRect::new(0.1, 0.1, 0.5, 0.15).unwrap(),
            },
            NativeLineRect {
                text: "实验结果表明 精度显著提升 并保持稳定".into(),
                bbox: NormalizedRect::new(0.1, 0.2, 0.9, 0.26).unwrap(),
            },
        ];
        let sep = BboxAligner::align_texts(
            &[
                "第一章 绪论 精度",
                "   ",
                "实验结果表明 精度显著提升 并保持稳定",
            ],
            &sep_lines,
        );
        assert!(
            sep[0].unwrap().y1 <= 0.16
                && sep[1].is_none()
                && (sep[2].unwrap().y0 - 0.2).abs() < 1e-5
        );
    }

    #[test]
    fn interpolate_unaligned_bboxes_produces_non_overlapping_vertical_slices() {
        let full = NormalizedRect::new(0.05, 0.05, 0.95, 0.95).unwrap();
        let make = |i: u32, y0: f32, y1: f32| DocumentBlock {
            id: format!("b{i}"),
            page_idx: 0,
            index: i,
            block_type: BlockType::Text,
            bbox: NormalizedRect::new(0.1, y0, 0.9, y1).unwrap(),
            content_html: None,
            text: format!("blk {i}"),
            latex: None,
            image_path: None,
            level: None,
            rotation_deg: 0.0,
            spans: Vec::new(),
        };
        let mut blocks = vec![
            make(0, 0.10, 0.20),
            DocumentBlock {
                bbox: full,
                block_type: BlockType::Equation,
                ..make(1, 0.05, 0.95)
            },
            DocumentBlock {
                bbox: full,
                block_type: BlockType::Table,
                ..make(2, 0.05, 0.95)
            },
            make(3, 0.60, 0.70),
        ];
        interpolate_unaligned_bboxes(&mut blocks, &[true, false, false, true]);
        assert!((blocks[1].bbox.y0 - 0.20).abs() < 1e-4 && (blocks[1].bbox.y1 - 0.40).abs() < 1e-4);
        assert!((blocks[2].bbox.y0 - 0.40).abs() < 1e-4 && (blocks[2].bbox.y1 - 0.60).abs() < 1e-4);
    }

    #[test]
    fn native_pdf_and_ocr_text_repair_preserve_math_html_and_units() {
        let native = "文档解析器需要同时处理中文标点（如逗号「，」、句号「。 」、分号「；」）以及英文专业术语。版面模型 PP-DocLayoutV4 会输出归一化坐标 bbox ∈ [0, 1]。";
        let parsed = "文档解析器需要同时处理中文标点（如逗号「，」、句号 $\\Gamma _ { \\circ \\perp \\circ }$ 分号「；」）以及英文专业术语。版面模型 PP-DocLayoutV4 会输出归一化坐标 $\\mathtt { b b o x } \\in [ 0 , 1 ]$ 。";
        let rep = repair_inline_math_from_native(parsed, native);
        assert!(
            rep.contains("「。」")
                && rep.contains("$\\mathtt { b b o x }")
                && !rep.contains("Gamma")
        );
        assert_eq!(
            repair_inline_math_from_native("面积 $x^2$ 保持不变", ""),
            "面积 $x^2$ 保持不变"
        );

        let raw = "本测试图片基于 MinerU 4.5.3 与 ONNX Runtime1.32.0 评估中文识别质量。常见全角标点包括逗号「，」、句号「。」和分号「;」，并混合出现英文版本号（如Q8_0、v2.0）与括号注记。 在16GB内存设备上";
        let fixed = repair_ocr_recognition_text(raw);
        assert!(
            fixed.contains("「；」")
                && fixed.contains("ONNX Runtime 1.32.0")
                && fixed.contains("如 Q8_0、v2.0")
                && fixed.contains("在 16GB 内存")
        );
        assert_eq!(
            repair_ocr_recognition_text("字号12px、行高14pt、延迟50ms、显存256MiB"),
            "字号 12px、行高 14pt、延迟 50ms、显存 256MiB"
        );
        assert_eq!(
            repair_ocr_recognition_text("条件概率 p(y | x) 与 O(n log n)"),
            "条件概率 p(y | x) 与 O(n log n)"
        );

        let mut doc = ParsedDocument {
            schema_version: "docvortex.middle 2.0".into(), doc_id: "d-html".into(), tier: ParseTier::Standard, parse_mode: ParseMode::Ocr, engine_id: "mineru_local".into(),
            pages: vec![ParsedPage {
                page_idx: 0, width_pt: None, height_pt: None,
                blocks: vec![DocumentBlock {
                    id: "b0".into(), page_idx: 0, index: 0, block_type: BlockType::Table,
                    bbox: NormalizedRect::new(0.1, 0.1, 0.9, 0.3).unwrap(),
                    content_html: Some("<table data-note=\"中文,属性\"><tr><td>中文&amp;中文,字号12px</td></tr></table>".into()),
                    text: "中文,字号12px".into(), latex: None, image_path: None, level: None, rotation_deg: 0.0,
                    spans: vec![
                        InlineSpan::Text { content: "中文,字号12px".into(), styles: Vec::new() },
                        InlineSpan::EquationInline { content: "p(x,y)".into() },
                    ],
                }],
            }],
        };
        repair_parsed_document_ocr_text(&mut doc);
        let blk = &doc.pages[0].blocks[0];
        assert_eq!(blk.text, "中文，字号 12px");
        assert_eq!(
            blk.content_html.as_deref(),
            Some(
                "<table data-note=\"中文,属性\"><tr><td>中文&amp;中文，字号 12px</td></tr></table>"
            )
        );
        assert_eq!(
            blk.spans[0],
            InlineSpan::Text {
                content: "中文，字号 12px".into(),
                styles: Vec::new()
            }
        );
        assert_eq!(
            blk.spans[1],
            InlineSpan::EquationInline {
                content: "p(x,y)".into()
            }
        );

        // Restored native-math semicolon & scanned punctuation regressions
        let ocr_mode = "句号 $\\Gamma _ { \\circ \\perp \\circ }$ 分号「;」）以及英文专业术语。";
        let ocr_fixed = repair_inline_math_from_native(ocr_mode, native);
        assert!(ocr_fixed.contains("「。」") && !ocr_fixed.contains("Gamma"));

        let scanned = "预期读取编号:SCAN-2026-03;精度评估采用归一化字符错误率(CER)与关键词召回率。";
        let scanned_fixed = repair_ocr_recognition_text(scanned);
        assert!(
            scanned_fixed.contains("编号：SCAN-2026-03；精度") && scanned_fixed.contains("（CER）")
        );
        assert!(repair_ocr_recognition_text("错误率(CER).").contains("（CER）"));
        let intentional = "若 OCR 将「。」误识别为「.」，或丢失「；」后的英文缩写 API";
        assert_eq!(repair_ocr_recognition_text(intentional), intentional);
    }

    #[test]
    fn bbox_aligner_does_not_short_circuit_on_single_char_native_line() {
        let lines = vec![
            NativeLineRect {
                text: "的".into(),
                bbox: NormalizedRect::new(0.05, 0.05, 0.08, 0.08).unwrap(),
            },
            NativeLineRect {
                text: "深度学习模型的训练".into(),
                bbox: NormalizedRect::new(0.1, 0.2, 0.7, 0.25).unwrap(),
            },
        ];
        let aligned = BboxAligner::align_texts(&["深度学习模型的训练"], &lines);
        assert_eq!(aligned[0], Some(lines[1].bbox));
    }

    #[test]
    fn align_blocks_preserves_exact_image_bbox_and_interpolation_never_overlaps_upward() {
        let full = NormalizedRect::new(0.05, 0.05, 0.95, 0.95).unwrap();
        let exact_img = NormalizedRect::new(0.15, 0.30, 0.85, 0.60).unwrap();
        let mk = |i: u32, bt: BlockType, bbox: NormalizedRect, text: &str| DocumentBlock {
            id: format!("b{i}"),
            page_idx: 0,
            index: i,
            block_type: bt,
            bbox,
            content_html: None,
            text: text.into(),
            latex: None,
            image_path: None,
            level: None,
            rotation_deg: 0.0,
            spans: Vec::new(),
        };
        let native = vec![
            NativeLineRect {
                text: "Opening heading paragraph".into(),
                bbox: NormalizedRect::new(0.1, 0.1, 0.8, 0.18).unwrap(),
            },
            NativeLineRect {
                text: "Closing footer text".into(),
                bbox: NormalizedRect::new(0.1, 0.70, 0.8, 0.76).unwrap(),
            },
        ];
        let mut blocks = vec![
            mk(0, BlockType::Text, full, "Opening heading paragraph"),
            mk(1, BlockType::Equation, full, "E = mc^2"),
            mk(2, BlockType::Image, exact_img, ""),
            mk(3, BlockType::Text, full, "Closing footer text"),
        ];
        BboxAligner::align_blocks(&mut blocks, &native);
        // Exact Image bbox MUST remain untouched!
        assert_eq!(blocks[2].bbox, exact_img);
        // Unaligned Equation between Opening (y1=0.18) and Image (y0=0.30) fits strictly in [0.18, 0.30].
        assert!(blocks[1].bbox.y0 >= 0.18 - 1e-4 && blocks[1].bbox.y1 <= 0.30 + 1e-4);

        // High-density tail: 100 unaligned blocks after y1=0.95 must stay >= 0.95 and monotonically ordered.
        let mut dense = vec![mk(
            0,
            BlockType::Text,
            NormalizedRect::new(0.1, 0.90, 0.9, 0.95).unwrap(),
            "anchor",
        )];
        let mut flags = vec![true];
        for i in 1..=100 {
            dense.push(mk(i, BlockType::Text, full, "unaligned"));
            flags.push(false);
        }
        interpolate_unaligned_bboxes(&mut dense, &flags);
        for k in 1..dense.len() {
            assert!(
                dense[k].bbox.y0 >= 0.95 - 1e-5,
                "block {k} jumped above anchor y1=0.95: {:?}",
                dense[k].bbox
            );
            assert!(dense[k].bbox.y1 > dense[k].bbox.y0);
            if k > 1 {
                assert!(
                    dense[k].bbox.y0 >= dense[k - 1].bbox.y1 - 1e-5,
                    "overlap between {k}-1 and {k}: {:?} vs {:?}",
                    dense[k - 1].bbox,
                    dense[k].bbox
                );
            }
        }
    }

    #[test]
    fn cjk_normalizer_protects_backticks_urls_and_identifier_calls() {
        assert_eq!(
            repair_ocr_recognition_text("调用 `parse_page(x, y)` 解析"),
            "调用 `parse_page(x, y)` 解析"
        );
        assert_eq!(
            repair_ocr_recognition_text("配置地址:https://folio.app/v2:8080 完成"),
            "配置地址：https://folio.app/v2:8080 完成"
        );
        assert_eq!(
            repair_ocr_recognition_text("示例调用(x, y)函数与 ident(a, b) 返回"),
            "示例调用(x, y)函数与 ident(a, b) 返回"
        );
        assert!(repair_ocr_recognition_text(",得到结果(如图1所示).")
            .contains("，得到结果（如图 1 所示）"));
        assert_eq!(
            repair_ocr_recognition_text("配置地址:https://folio.app/v2:8080;说明"),
            "配置地址：https://folio.app/v2:8080；说明"
        );
        assert_eq!(
            repair_ocr_recognition_text("参考https://folio.app/a,说明"),
            "参考 https://folio.app/a，说明"
        );
        assert_eq!(
            repair_ocr_recognition_text("(见https://folio.app/a)说明"),
            "（见 https://folio.app/a）说明"
        );
        assert_eq!(
            repair_ocr_recognition_text(
                "见https://en.wikipedia.org/wiki/Rust_(programming_language) 说明"
            ),
            "见 https://en.wikipedia.org/wiki/Rust_(programming_language) 说明"
        );
        assert_eq!(
            repair_ocr_recognition_text("函数 `foo(` 调用(x, y)函数"),
            "函数 `foo(` 调用(x, y)函数"
        );
        let unmatched = format!("中文{}{}", "(".repeat(20_000), "a)");
        let unmatched_out = repair_ocr_recognition_text(&unmatched);
        assert!(unmatched_out.starts_with("中文（") && unmatched_out.ends_with("(a)"));
        let nested = format!("{}中{}", "(".repeat(5_000), ")".repeat(5_000));
        let nested_out = repair_ocr_recognition_text(&nested);
        assert!(
            nested_out.contains("（中）") && nested_out.chars().count() == nested.chars().count()
        );
        let url_chars: Vec<char> = "https://foo.com/a)(b".chars().collect();
        assert_eq!(url_span_end(&url_chars, 0), Some(17));
        assert_eq!(
            repair_ocr_recognition_text("中文(参考https://a.com/doc)."),
            "中文（参考 https://a.com/doc）."
        );
        assert_eq!(
            repair_ocr_recognition_text("中文(参考http://localhost:8080/api).结束"),
            "中文（参考 http://localhost:8080/api）.结束"
        );
        assert_eq!(
            repair_ocr_recognition_text("中文(https://foo.com/a)(中文)说明"),
            "中文(https://foo.com/a)（中文）说明"
        );
        assert_eq!(
            repair_ocr_recognition_text(
                "中文(参考https://en.wikipedia.org/wiki/Rust_(programming_language))."
            ),
            "中文（参考 https://en.wikipedia.org/wiki/Rust_(programming_language)）."
        );
    }
}

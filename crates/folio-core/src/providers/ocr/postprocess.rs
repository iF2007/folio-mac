//! Shared OCR post-processing: `BboxAligner`, vertical-slice interpolation,
//! CJK punctuation/spacing repair, and native PDF inline-math recovery.

use std::collections::{HashMap, HashSet};

use crate::core::types::{BlockType, DocumentBlock, InlineSpan, NormalizedRect, ParsedDocument};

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
        || matches!(
            c,
            '\u{3000}'..='\u{30FF}' | '\u{31F0}'..='\u{31FF}' | '\u{1100}'..='\u{11FF}' | '\u{AC00}'..='\u{D7AF}'
        )
}

fn tokenize_normalized(s: &str) -> HashSet<String> {
    let (mut tokens, mut latin, mut prev_cjk) = (HashSet::new(), String::new(), None::<char>);
    for ch in s.chars() {
        if is_cjk(ch) && !('\u{3000}'..='\u{303F}').contains(&ch) {
            if !latin.is_empty() {
                tokens.insert(std::mem::take(&mut latin));
            }
            tokens.insert(ch.to_string());
            if let Some(prev) = prev_cjk {
                tokens.insert(format!("{prev}{ch}"));
            }
            prev_cjk = Some(ch);
        } else if ch.is_alphanumeric() {
            prev_cjk = None;
            latin.extend(ch.to_lowercase());
        } else {
            prev_cjk = None;
            if !latin.is_empty() {
                tokens.insert(std::mem::take(&mut latin));
            }
        }
    }
    if !latin.is_empty() {
        tokens.insert(latin);
    }
    tokens
}

fn token_overlap(a: &HashSet<String>, b: &HashSet<String>) -> f32 {
    if a.is_empty() || b.is_empty() {
        return 0.0;
    }
    let inter = a.intersection(b).count() as f32;
    let m = a.len().min(b.len());
    if m < 2 {
        inter / (a.len() as f32 + b.len() as f32 - inter).max(1.0)
    } else {
        inter / m as f32
    }
}

pub struct BboxAligner;

impl BboxAligner {
    pub fn align_texts(
        texts: &[&str],
        native_lines: &[NativeLineRect],
    ) -> Vec<Option<NormalizedRect>> {
        let line_toks: Vec<HashSet<String>> = native_lines
            .iter()
            .map(|l| tokenize_normalized(&l.text))
            .collect();
        let blk_toks: Vec<HashSet<String>> = texts.iter().map(|t| tokenize_normalized(t)).collect();
        let (mut cursor, mut results) = (0_usize, Vec::with_capacity(texts.len()));

        for (bi, bt) in blk_toks.iter().enumerate() {
            if bt.is_empty() || cursor >= native_lines.len() {
                results.push(None);
                continue;
            }
            let (mut best, mut best_score) = (None, 0.0_f32);
            for (i, lt) in line_toks.iter().enumerate().skip(cursor) {
                let s = token_overlap(bt, lt);
                if s > best_score {
                    best_score = s;
                    best = Some(i);
                    if s >= 0.85 && lt.len() >= 2 && bt.len() >= 2 {
                        break;
                    }
                }
            }
            let Some(start) = best.filter(|_| best_score >= 0.35) else {
                results.push(None);
                continue;
            };
            let mut merged = native_lines[start].bbox;
            let mut covered: HashSet<String> = line_toks[start].intersection(bt).cloned().collect();
            let mut end = start;
            while end + 1 < native_lines.len() && covered.len() < bt.len() {
                let nl = &line_toks[end + 1];
                if nl.is_empty() {
                    break;
                }
                let (mut hits, mut strong) = (0_usize, 0_usize);
                for t in nl
                    .iter()
                    .filter(|t| bt.contains(*t) && !covered.contains(*t))
                {
                    hits += 1;
                    strong += usize::from(t.chars().nth(1).is_some());
                }
                let cov = hits as f32 / nl.len() as f32;
                if hits == 0 || !((strong >= 1 && cov >= 0.30) || (hits >= 2 && cov >= 0.50)) {
                    break;
                }
                if blk_toks[bi + 1..]
                    .iter()
                    .find(|t| !t.is_empty())
                    .is_some_and(|nt| {
                        let ns = token_overlap(nt, nl);
                        ns >= 0.35 && ns > cov
                    })
                {
                    break;
                }
                end += 1;
                let nb = native_lines[end].bbox;
                merged = NormalizedRect {
                    x0: merged.x0.min(nb.x0),
                    y0: merged.y0.min(nb.y0),
                    x1: merged.x1.max(nb.x1),
                    y1: merged.y1.max(nb.y1),
                };
                covered.extend(nl.intersection(bt).cloned());
            }
            cursor = end + 1;
            results.push(Some(merged));
        }
        results
    }

    pub fn align_blocks(blocks: &mut [DocumentBlock], native_lines: &[NativeLineRect]) -> usize {
        let aligned = {
            let texts: Vec<&str> = blocks.iter().map(|b| b.text.as_str()).collect();
            Self::align_texts(&texts, native_lines)
        };
        let is_placeholder = |r: NormalizedRect| {
            (r.x0 - 0.05).abs() < 1e-4
                && (r.y0 - 0.05).abs() < 1e-4
                && (r.x1 - 0.95).abs() < 1e-4
                && (r.y1 - 0.95).abs() < 1e-4
        };
        let mut updated = 0;
        let flags: Vec<bool> = blocks
            .iter_mut()
            .zip(aligned)
            .map(|(blk, rect)| match rect {
                Some(r) => {
                    blk.bbox = r;
                    updated += 1;
                    true
                }
                None => {
                    matches!(blk.block_type, BlockType::Image | BlockType::Chart)
                        && !is_placeholder(blk.bbox)
                }
            })
            .collect();
        if flags.iter().any(|&f| f) && flags.iter().any(|&f| !f) {
            interpolate_unaligned_bboxes(blocks, &flags);
        }
        updated
    }
}

/// Assign non-overlapping vertical slices between neighboring aligned blocks so unaligned
/// formulas/tables never stack on an overlapping `[0.05, 0.05, 0.95, 0.95]` rectangle.
pub fn interpolate_unaligned_bboxes(blocks: &mut [DocumentBlock], aligned: &[bool]) {
    let n = blocks.len();
    if n == 0 || aligned.len() != n {
        return;
    }
    let mut i = 0;
    while i < n {
        if aligned[i] {
            i += 1;
            continue;
        }
        let s = i;
        while i < n && !aligned[i] {
            i += 1;
        }
        let cnt = (i - s) as f32;
        let y_lo = if s > 0 && aligned[s - 1] {
            blocks[s - 1].bbox.y1.clamp(0.0, 0.995)
        } else {
            0.02
        };
        let raw_bot = if i < n && aligned[i] {
            blocks[i].bbox.y0.clamp(0.0, 0.999)
        } else {
            0.98
        };
        let y_hi = raw_bot.max(y_lo + 0.002).min(0.999);
        let span = (y_hi - y_lo).max(0.0001);
        let step = span / cnt;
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

fn is_escaped_dollar(bytes: &[u8], pos: usize) -> bool {
    bytes[..pos]
        .iter()
        .rev()
        .take_while(|&&b| b == b'\\')
        .count()
        % 2
        == 1
}

fn find_single_dollar_close(bytes: &[u8], from: usize) -> Option<usize> {
    for j in from..bytes.len() {
        if bytes[j] == b'\n' && bytes.get(j + 1) == Some(&b'\n') {
            return None;
        }
        if bytes[j] == b'$' && !is_escaped_dollar(bytes, j) {
            return (bytes.get(j + 1) != Some(&b'$') && j > from).then_some(j);
        }
    }
    None
}

fn find_math_segment_end(bytes: &[u8], start: usize) -> Option<usize> {
    if bytes.get(start) != Some(&b'$') || is_escaped_dollar(bytes, start) {
        return None;
    }
    if bytes.get(start + 1) == Some(&b'$') {
        (start + 2..bytes.len().saturating_sub(1))
            .find(|&j| bytes[j] == b'$' && bytes[j + 1] == b'$' && !is_escaped_dollar(bytes, j))
            .filter(|&j| j > start + 2)
            .map(|j| j + 2)
    } else {
        find_single_dollar_close(bytes, start + 1).map(|c| c + 1)
    }
}

const COMMON_UNITS: &str = " px pt em rem vh vw ch ex ms ns us hz khz mhz ghz kb mb gb tb pb kib mib gib tib kbps mbps gbps dpi ppi fps rpm db kg mg ug cm mm um nm km ml kv mv ma kw mw gw wh kwh mah ";

fn is_common_unit(chars: &[char], idx: usize, len: usize) -> bool {
    if len == 0 || len > 4 || idx + len > chars.len() {
        return false;
    }
    let mut pat = [b' '; 6];
    for (i, ch) in chars[idx..idx + len].iter().enumerate() {
        if !ch.is_ascii_alphabetic() {
            return false;
        }
        pat[i + 1] = (*ch as u8).to_ascii_lowercase();
    }
    std::str::from_utf8(&pat[..len + 2]).is_ok_and(|p| COMMON_UNITS.contains(p))
}

fn needs_ocr_space(prev: char, ch: char, chars: &[char], idx: usize) -> bool {
    if (is_han(prev) && ch.is_ascii_alphanumeric()) || (prev.is_ascii_alphanumeric() && is_han(ch))
    {
        return true;
    }
    if prev.is_ascii_alphabetic() && ch.is_ascii_digit() {
        let lb = chars[..idx]
            .iter()
            .rev()
            .take_while(|c| c.is_ascii_alphabetic())
            .count();
        let d = chars[idx..]
            .iter()
            .take_while(|c| c.is_ascii_digit())
            .count();
        return lb >= 2
            && d > 0
            && chars.get(idx + d) == Some(&'.')
            && chars.get(idx + d + 1).is_some_and(|c| c.is_ascii_digit());
    }
    if prev.is_ascii_digit() && ch.is_ascii_alphabetic() {
        let run = chars[idx..]
            .iter()
            .take_while(|c| c.is_ascii_alphabetic())
            .count();
        if run >= 2 && !is_common_unit(chars, idx, run) {
            let s = idx
                - chars[..idx]
                    .iter()
                    .rev()
                    .take_while(|c| c.is_ascii_digit() || **c == '.')
                    .count();
            return s == 0 || chars[s - 1].is_whitespace() || is_han(chars[s - 1]);
        }
    }
    false
}

fn repair_ocr_prose_into(text: &str, out: &mut String) {
    if !text.chars().any(is_cjk) {
        out.push_str(text);
        return;
    }
    let norm = text
        .replace("「;」", "「；」")
        .replace("「:」", "「：」")
        .replace("「,」", "「，」");
    let chars: Vec<char> = norm.chars().collect();
    for (idx, &ch) in chars.iter().enumerate() {
        let prev = idx.checked_sub(1).map(|i| chars[i]);
        let next = chars.get(idx + 1).copied();
        let wide = match ch {
            ',' => Some('，'),
            ';' => Some('；'),
            ':' => Some('：'),
            '(' => Some('（'),
            ')' => Some('）'),
            _ => None,
        };
        let closes_wide = || {
            let mut d = 0usize;
            for c in out.chars().rev() {
                match c {
                    ')' | '）' => d += 1,
                    '(' | '（' if d == 0 => return c == '（',
                    '(' | '（' => d -= 1,
                    _ => {}
                }
            }
            false
        };
        let emit = match wide {
            Some(w)
                if prev.is_some_and(is_cjk)
                    || next.is_some_and(is_cjk)
                    || (ch == ')' && closes_wide()) =>
            {
                w
            }
            _ => ch,
        };
        if prev.is_some_and(|p| needs_ocr_space(p, emit, &chars, idx)) {
            out.push(' ');
        }
        out.push(emit);
    }
}

pub fn repair_ocr_recognition_text(text: &str) -> String {
    if !text.chars().any(is_cjk) {
        return text.into();
    }
    let mut out = String::with_capacity(text.len());
    if !text.contains('$') {
        repair_ocr_prose_into(text, &mut out);
        return out;
    }
    let (bytes, mut seg, mut i) = (text.as_bytes(), 0, 0);
    while i < bytes.len() {
        if let Some(end) = (bytes[i] == b'$')
            .then(|| find_math_segment_end(bytes, i))
            .flatten()
        {
            if seg < i {
                repair_ocr_prose_into(&text[seg..i], &mut out);
            }
            out.push_str(&text[i..end]);
            i = end;
            seg = i;
            continue;
        }
        i += 1;
    }
    if seg < text.len() {
        repair_ocr_prose_into(&text[seg..], &mut out);
    }
    out
}

fn repair_text_preserving_entities(text: &str) -> String {
    if !text.contains('&') {
        return repair_ocr_recognition_text(text);
    }
    let (b, mut out, mut seg, mut i) = (text.as_bytes(), String::with_capacity(text.len()), 0, 0);
    while i < b.len() {
        if b[i] == b'&' {
            let mut j = i + 1;
            while j < b.len() && j - i <= 16 && (b[j].is_ascii_alphanumeric() || b[j] == b'#') {
                j += 1;
            }
            if j > i + 1 && j < b.len() && b[j] == b';' {
                if seg < i {
                    out.push_str(&repair_ocr_recognition_text(&text[seg..i]));
                }
                out.push_str(&text[i..=j]);
                i = j + 1;
                seg = i;
                continue;
            }
        }
        i += 1;
    }
    if seg < text.len() {
        out.push_str(&repair_ocr_recognition_text(&text[seg..]));
    }
    out
}

fn repair_ocr_recognition_html(html: &str) -> String {
    if !html.chars().any(is_cjk) {
        return html.into();
    }
    let (b, mut out, mut start, mut code_depth, mut i) = (
        html.as_bytes(),
        String::with_capacity(html.len()),
        0,
        0usize,
        0,
    );
    let push_node = |out: &mut String, node: &str, depth: usize| {
        if depth > 0 {
            out.push_str(node);
        } else {
            out.push_str(&repair_text_preserving_entities(node));
        }
    };
    while i < b.len() {
        if b[i] == b'<' {
            let (mut j, mut q, mut end) = (i + 1, None, None);
            while j < b.len() {
                if q == Some(b[j]) {
                    q = None;
                } else if q.is_none() && (b[j] == b'"' || b[j] == b'\'') {
                    q = Some(b[j]);
                } else if q.is_none() && b[j] == b'>' {
                    end = Some(j);
                    break;
                }
                j += 1;
            }
            if let Some(te) = end {
                if start < i {
                    push_node(&mut out, &html[start..i], code_depth);
                }
                let tag = &html[i..=te];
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
                        code_depth = if close {
                            code_depth.saturating_sub(1)
                        } else {
                            code_depth.saturating_add(1)
                        };
                    }
                }
                i = te + 1;
                start = i;
                continue;
            }
        }
        i += 1;
    }
    if start < html.len() {
        push_node(&mut out, &html[start..], code_depth);
    }
    out
}

fn is_non_prose(bt: BlockType) -> bool {
    matches!(
        bt,
        BlockType::Code | BlockType::CodeBody | BlockType::AlgorithmBody | BlockType::Equation
    )
}

fn repair_inline_spans(spans: &mut [InlineSpan]) {
    for s in spans {
        match s {
            InlineSpan::Text { content, .. } => *content = repair_ocr_recognition_text(content),
            InlineSpan::Hyperlink { content, .. } => repair_inline_spans(content),
            _ => {}
        }
    }
}

pub fn repair_parsed_document_ocr_text(doc: &mut ParsedDocument) {
    for p in &mut doc.pages {
        for blk in p.blocks.iter_mut().filter(|b| !is_non_prose(b.block_type)) {
            blk.text = repair_ocr_recognition_text(&blk.text);
            if let Some(h) = blk.content_html.as_mut() {
                *h = repair_ocr_recognition_html(h);
            }
            repair_inline_spans(&mut blk.spans);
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
        let (compact, map): (Vec<char>, Vec<usize>) = chars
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
        let bnw: Vec<char> = before.chars().filter(|c| !c.is_whitespace()).collect();
        let anw: Vec<char> = after.chars().filter(|c| !c.is_whitespace()).collect();
        if bnw.is_empty() || anw.is_empty() {
            return None;
        }
        let (ll, la, ra) = (2..=4).rev().find_map(|w| {
            let (l, r) = (
                &bnw[bnw.len().saturating_sub(w)..],
                &anw[..anw.len().min(w)],
            );
            let la = self.compact.windows(l.len()).position(|win| win == l)?;
            let from = la + l.len();
            let ra = from
                + self
                    .compact
                    .get(from..)?
                    .windows(r.len())
                    .position(|win| win == r)?;
            Some((l.len(), la, ra))
        })?;
        let (gs, ge) = (self.map[la + ll - 1] + 1, self.map[ra]);
        let gap: String = self.chars.get(gs..ge)?.iter().collect();
        let t = gap.trim();
        let ok = !t.is_empty()
            && t.chars().count() <= 16
            && !t.chars().any(|c| c.is_alphanumeric())
            && latex.chars().any(|c| c.is_alphanumeric());
        ok.then(|| t.chars().filter(|c| !c.is_whitespace()).collect())
    }
}

fn repair_math_with_index(text: &str, index: &NativePageIndex) -> String {
    if !text.contains('$') {
        return text.into();
    }
    let (b, mut out, mut i) = (text.as_bytes(), String::with_capacity(text.len()), 0);
    while i < b.len() {
        if b[i] == b'$' && !is_escaped_dollar(b, i) && b.get(i + 1) != Some(&b'$') {
            if let Some(end) = find_single_dollar_close(b, i + 1) {
                if let Some(rep) =
                    index.replace_math(&text[..i], &text[end + 1..], &text[i + 1..end])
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
    NativePageIndex::build(native)
        .map_or_else(|| text.into(), |idx| repair_math_with_index(text, &idx))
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

fn repair_spans_from_native(
    spans: &mut [InlineSpan],
    index: &NativePageIndex,
    prefix: &str,
    suffix: &str,
) {
    for idx in 0..spans.len() {
        let (mut before, mut after) = (String::from(prefix), String::new());
        flatten_spans(&spans[..idx], &mut before);
        flatten_spans(&spans[idx + 1..], &mut after);
        after.push_str(suffix);
        match &mut spans[idx] {
            InlineSpan::EquationInline { content } => {
                if let Some(r) = index.replace_math(&before, &after, content) {
                    spans[idx] = InlineSpan::Text {
                        content: r,
                        styles: Vec::new(),
                    };
                }
            }
            InlineSpan::Hyperlink { content, .. } => {
                repair_spans_from_native(content, index, &before, &after)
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
        let Some(index) = native_by_page
            .get(&p.page_idx)
            .and_then(|s| NativePageIndex::build(s))
        else {
            continue;
        };
        for blk in p.blocks.iter_mut().filter(|b| !is_non_prose(b.block_type)) {
            blk.text = repair_math_with_index(&blk.text, &index);
            if !blk.spans.is_empty() {
                repair_spans_from_native(&mut blk.spans, &index, "", "");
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
}

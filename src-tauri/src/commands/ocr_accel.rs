//! Multi-layer PDF/image OCR acceleration:
//! - Layer 1: Born-digital PDF native extraction / hybrid selective-region VLM.
//! - Layer 2: Apple Vision ANE fast-path with zero-loss escalation to Metal VLM.
//! - Layer 3: Single-pass Swift render+crop+JPEG helper.

use std::sync::Arc;
#[cfg(target_os = "macos")]
use std::time::Duration;

#[cfg(target_os = "macos")]
use folio_core::{
    ensure_local_vlm_ready, expand_user_path, AppSettings, BlockType, BookRecord, DocumentBlock,
    LocalVlmRuntimeManager, ParseMode, ParseTier, ParsedDocument, ParsedPage, ProviderProtocol,
    TileRequest, VlmOcrDriver, VlmOcrProfile,
};
use folio_core::{NativeLineRect, NormalizedRect};
use tokio::task::spawn_blocking;
#[cfg(target_os = "macos")]
use tokio::task::JoinSet;
#[cfg(target_os = "macos")]
use tokio_util::sync::CancellationToken;

#[cfg(target_os = "macos")]
use crate::pdf_bridge::{InspectedLine, InspectedPdfPage, MacOsPdfBridge, VisionOcrPage};
#[cfg(target_os = "macos")]
use folio_core::PdfNativeError;

#[cfg(target_os = "macos")]
use super::stop_idle_mineru_for_16gb;
use super::workspace::ensure_pdf_open;
#[cfg(target_os = "macos")]
use super::workspace::{build_native_flash_document, is_two_column_prose_band};
use super::AppState;

type Rect = [f32; 4];

#[cfg(target_os = "macos")]
fn rect_arr(b: NormalizedRect) -> Rect {
    [b.x0, b.y0, b.x1, b.y1]
}

pub(crate) fn map_crop_bbox(b: NormalizedRect, c: Rect) -> NormalizedRect {
    let (cw, ch) = ((c[2] - c[0]).max(1e-4), (c[3] - c[1]).max(1e-4));
    let (x0, y0) = (c[0] + b.x0 * cw, c[1] + b.y0 * ch);
    NormalizedRect::clamped(x0, y0, c[0] + b.x1 * cw, c[1] + b.y1 * ch).unwrap_or(b)
}

pub(crate) struct PageInspectionBundle {
    #[cfg(target_os = "macos")]
    pub inspected: Option<InspectedPdfPage>,
    pub native_lines: Vec<NativeLineRect>,
}

#[cfg(target_os = "macos")]
fn to_native_line(text: &str, x0: f32, y0: f32, x1: f32, y1: f32) -> Option<NativeLineRect> {
    NormalizedRect::clamped(x0, y0, x1, y1)
        .ok()
        .map(|bbox| NativeLineRect {
            text: text.into(),
            bbox,
        })
}

pub(crate) async fn inspect_pdf_page_once(
    state: &AppState,
    book_id: &str,
    page_idx: u32,
    is_pdf: bool,
    needs_structure: bool,
) -> PageInspectionBundle {
    #[cfg(target_os = "macos")]
    let mut inspected = None;
    let mut native_lines = Vec::new();
    if is_pdf && state.pdf_backend.is_available() && ensure_pdf_open(state, book_id).await.is_ok() {
        #[cfg(target_os = "macos")]
        if let Some(bridge) = state.macos_pdf.as_ref().filter(|_| needs_structure) {
            let (b, id) = (Arc::clone(bridge), book_id.to_string());
            if let Ok(Ok(ins)) = spawn_blocking(move || b.inspect_page(&id, page_idx)).await {
                native_lines = ins
                    .lines
                    .iter()
                    .filter_map(|l| to_native_line(&l.text, l.x0, l.y0, l.x1, l.y1))
                    .collect();
                inspected = Some(ins);
            }
        }
        #[cfg(target_os = "macos")]
        let fallback = inspected.is_none();
        #[cfg(not(target_os = "macos"))]
        let fallback = {
            let _ = needs_structure;
            true
        };
        if fallback {
            let (pdf, id) = (Arc::clone(&state.pdf_backend), book_id.to_string());
            native_lines =
                spawn_blocking(move || pdf.extract_line_rects(&id, page_idx).unwrap_or_default())
                    .await
                    .unwrap_or_default();
        }
    }
    PageInspectionBundle {
        #[cfg(target_os = "macos")]
        inspected,
        native_lines,
    }
}

#[cfg(target_os = "macos")]
fn is_math_char(ch: char, include_greek: bool) -> bool {
    matches!(ch as u32, 0x2200..=0x22FF | 0x2A00..=0x2AFF | 0x1D400..=0x1D7FF)
        || matches!(
            ch,
            '±' | '×' | '÷' | '¬' | '√' | '∑' | '∫' | '∏' | '∂' | '∇' | '∞'
        )
        || (include_greek && matches!(ch as u32, 0x2100..=0x214F | 0x0391..=0x03C9))
}

#[cfg(target_os = "macos")]
fn has_math_text(s: &str) -> bool {
    s.chars().any(|c| is_math_char(c, true))
}

#[cfg(target_os = "macos")]
fn has_valid_unicode_text(lines: &[NativeLineRect]) -> bool {
    let (mut alnum, mut total, mut pua, mut ctrl) = (0usize, 0usize, 0usize, 0usize);
    for ch in lines.iter().flat_map(|l| l.text.chars()) {
        if ch == '\u{FFFD}' {
            return false;
        }
        total += 1;
        match ch as u32 {
            0xE000..=0xF8FF => pua += 1,
            _ if ch.is_control() && !ch.is_whitespace() => ctrl += 1,
            _ if ch.is_alphanumeric() => alnum += 1,
            _ => {}
        }
    }
    alnum >= 40 && total > 0 && pua * 200 <= total && ctrl * 50 <= total
}

#[cfg(target_os = "macos")]
#[inline]
fn rect_norm(a: Rect) -> Option<Rect> {
    let r = a.map(|v| v.clamp(0.0, 1.0));
    (r[2] > r[0] && r[3] > r[1]).then_some(r)
}

#[cfg(target_os = "macos")]
#[inline]
fn rect_area(r: Rect) -> f32 {
    (r[2] - r[0]).max(0.0) * (r[3] - r[1]).max(0.0)
}

#[cfg(target_os = "macos")]
#[inline]
fn rect_pad(r: Rect, px: f32, py: f32) -> Rect {
    [r[0] - px, r[1] - py, r[2] + px, r[3] + py].map(|v| v.clamp(0.0, 1.0))
}

#[cfg(target_os = "macos")]
#[inline]
fn rect_ioa(a: Rect, b: Rect) -> f32 {
    let area = rect_area(a);
    let iw = (a[2].min(b[2]) - a[0].max(b[0])).max(0.0);
    let ih = (a[3].min(b[3]) - a[1].max(b[1])).max(0.0);
    if area <= 1e-6 {
        0.0
    } else {
        iw * ih / area
    }
}

#[cfg(target_os = "macos")]
fn merge_items<K: Copy>(
    mut items: Vec<(K, Rect, usize)>,
    tol: f32,
    can_merge: impl Fn(K, K) -> bool,
) -> Vec<(K, Rect, usize)> {
    let mut changed = true;
    while changed {
        changed = false;
        let mut i = 0;
        while i < items.len() {
            let mut j = i + 1;
            while j < items.len() {
                let (a, b) = (items[i].1, items[j].1);
                let hit = a[0] <= b[2] + tol
                    && b[0] <= a[2] + tol
                    && a[1] <= b[3] + tol
                    && b[1] <= a[3] + tol;
                if can_merge(items[i].0, items[j].0) && hit {
                    items[i].1 = [
                        a[0].min(b[0]),
                        a[1].min(b[1]),
                        a[2].max(b[2]),
                        a[3].max(b[3]),
                    ];
                    items[i].2 += items[j].2;
                    items.remove(j);
                    changed = true;
                } else {
                    j += 1;
                }
            }
            i += 1;
        }
    }
    items
}

#[cfg(target_os = "macos")]
fn make_block(
    id: String,
    page_idx: u32,
    block_type: BlockType,
    bbox: NormalizedRect,
    text: String,
) -> DocumentBlock {
    DocumentBlock {
        id,
        page_idx,
        index: 0,
        block_type,
        bbox,
        content_html: None,
        text,
        latex: None,
        image_path: None,
        level: None,
        rotation_deg: 0.0,
        spans: Vec::new(),
    }
}

#[cfg(target_os = "macos")]
fn finish_doc(
    schema: &str,
    id: &str,
    tier: ParseTier,
    mode: ParseMode,
    engine: &str,
    page_idx: u32,
    blocks: Vec<DocumentBlock>,
) -> Option<ParsedDocument> {
    if blocks.is_empty() {
        return None;
    }
    let page = ParsedPage {
        page_idx,
        width_pt: None,
        height_pt: None,
        blocks,
    };
    Some(ParsedDocument {
        schema_version: schema.into(),
        doc_id: id.into(),
        tier,
        parse_mode: mode,
        engine_id: engine.into(),
        pages: vec![page],
    })
}

#[cfg(target_os = "macos")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ComplexKind {
    Table,
    Formula,
    Image,
}

#[cfg(target_os = "macos")]
fn detect_complex_regions(ins: &InspectedPdfPage) -> Vec<(ComplexKind, Rect)> {
    let rules = ins
        .vector_rule_rects
        .iter()
        .filter_map(|&a| rect_norm(a))
        .filter(|&r| rect_area(r) < 0.40 && !(r[2] - r[0] >= 0.55 && r[3] - r[1] >= 0.45))
        .map(|r| (ComplexKind::Table, r, 1))
        .collect();
    let mut out: Vec<(ComplexKind, Rect, usize)> = merge_items(rules, 0.018, |_, _| true)
        .into_iter()
        .filter(|&(_, b, c)| c >= 4 || (c >= 3 && b[2] - b[0] >= 0.12 && b[3] - b[1] >= 0.03))
        .map(|(k, b, _)| (k, rect_pad(b, 0.010, 0.005), 1))
        .collect();

    let lr: Vec<Option<Rect>> = ins
        .lines
        .iter()
        .map(|l| rect_norm([l.x0, l.y0, l.x1, l.y1]))
        .collect();
    let mut hs: Vec<f32> = lr
        .iter()
        .filter_map(|r| r.map(|r| r[3] - r[1]))
        .filter(|&h| h > 0.004)
        .collect();
    hs.sort_by(f32::total_cmp);
    let med_h = hs.get(hs.len() / 2).copied().unwrap_or(0.015);
    let math_font = ins.lines.iter().any(|l| l.has_math_font);
    let mut is_math: Vec<bool> = ins
        .lines
        .iter()
        .zip(&lr)
        .map(|(l, r)| {
            let Some(r) = *r else { return false };
            if out.iter().any(|(_, tr, _)| rect_ioa(r, *tr) >= 0.4) {
                return false;
            }
            let (w, h) = (r[2] - r[0], r[3] - r[1]);
            let strong = l.text.chars().filter(|&c| is_math_char(c, false)).count();
            let short_eq = l.text.contains('=') && w < 0.44 && l.text.chars().count() <= 48;
            let odd_h = h < med_h * 0.62 || h > med_h * 1.9;
            strong >= 2
                || (math_font
                    && (strong >= 1 || (has_math_text(&l.text) && (short_eq || w < 0.42 || odd_h))))
        })
        .collect();

    if is_math.iter().any(|&v| v) {
        for _ in 0..2 {
            let mut hits = Vec::new();
            for (i, (line, r)) in ins.lines.iter().zip(&lr).enumerate() {
                let Some(r) = (*r).filter(|_| !is_math[i]) else {
                    continue;
                };
                let (t, len) = (line.text.trim(), line.text.trim().chars().count());
                let (dy, dx) = if t.starts_with('(') && t.ends_with(')') && len <= 6 {
                    (0.015, 0.35)
                } else if len <= 18 && r[2] - r[0] < 0.28 {
                    (0.028, 0.08)
                } else {
                    continue;
                };
                if lr.iter().enumerate().any(|(j, or)| {
                    is_math[j]
                        && or.is_some_and(|o| {
                            (r[1] - o[3]).max(o[1] - r[3]).max(0.0) <= dy
                                && (r[0] - o[2]).max(o[0] - r[2]).max(0.0) <= dx
                        })
                }) {
                    hits.push(i);
                }
            }
            for i in hits {
                is_math[i] = true;
            }
        }
        let seeds = lr
            .iter()
            .enumerate()
            .filter(|(i, _)| is_math[*i])
            .filter_map(|(_, r)| r.map(|r| (ComplexKind::Formula, r, 1)))
            .collect();
        out.extend(
            merge_items(seeds, 0.025, |_, _| true)
                .into_iter()
                .map(|(k, b, _)| (k, rect_pad(b, 0.018, 0.008), 1)),
        );
    }
    for r in ins.image_rects.iter().filter_map(|&a| rect_norm(a)) {
        if r[2] - r[0] >= 0.04
            && r[3] - r[1] >= 0.04
            && rect_area(r) < 0.65
            && !out.iter().any(|(_, cr, _)| rect_ioa(r, *cr) >= 0.5)
        {
            out.push((ComplexKind::Image, r, 1));
        }
    }
    merge_items(out, 0.01, |a, b| {
        a != ComplexKind::Image && b != ComplexKind::Image
    })
    .into_iter()
    .map(|(k, r, _)| (k, r))
    .collect()
}

#[cfg(target_os = "macos")]
fn promote_native_headings(blocks: &mut [DocumentBlock], lines: &[InspectedLine]) {
    let mut sizes: Vec<f32> = lines
        .iter()
        .map(|l| l.font_size)
        .filter(|s| s.is_finite() && *s > 2.0)
        .collect();
    if sizes.is_empty() {
        return;
    }
    sizes.sort_by(f32::total_cmp);
    let med = sizes[sizes.len() / 2];
    let mut doc_title_fs: Option<f32> = None;
    for blk in blocks
        .iter_mut()
        .filter(|b| b.block_type == BlockType::Text && b.text.chars().count() <= 140)
    {
        let b = rect_arr(blk.bbox);
        let max_fs = lines
            .iter()
            .filter(|l| rect_norm([l.x0, l.y0, l.x1, l.y1]).is_some_and(|r| rect_ioa(r, b) >= 0.5))
            .map(|l| l.font_size)
            .fold(0.0_f32, f32::max);
        let t = blk.text.trim();
        if has_math_text(t) || t.contains('=') {
            continue;
        }
        let is_short_heading_line = !t.contains('\n')
            && t.chars().count() <= 80
            && !matches!(
                t.chars().last(),
                Some('.' | '。' | '!' | '！' | '?' | '？' | ';' | '；' | ':' | '：')
            );
        let is_smaller_subtitle = doc_title_fs.is_some_and(|tfs| max_fs <= tfs * 0.80);
        if max_fs >= med * 1.32 && blk.index == 0 {
            (blk.block_type, blk.level) = (BlockType::DocTitle, Some(1));
            doc_title_fs = Some(max_fs);
        } else if max_fs >= med * 1.48 && blk.index <= 1 && !is_smaller_subtitle {
            (blk.block_type, blk.level) = (BlockType::DocTitle, Some(1));
            doc_title_fs = Some(doc_title_fs.map_or(max_fs, |prev| prev.max(max_fs)));
        } else if max_fs >= med * 1.25 || (max_fs >= med * 1.07 && is_short_heading_line) {
            (blk.block_type, blk.level) = (BlockType::ParagraphTitle, Some(2));
        }
    }
}

#[cfg(target_os = "macos")]
fn sort_blocks_in_reading_order(blocks: &mut Vec<DocumentBlock>) {
    let to_lines: Vec<NativeLineRect> = blocks
        .iter()
        .map(|b| NativeLineRect {
            text: String::new(),
            bbox: b.bbox,
        })
        .collect();
    let two_col = is_two_column_prose_band(&to_lines.iter().collect::<Vec<_>>());
    blocks.sort_by(|a, b| {
        a.bbox
            .y0
            .total_cmp(&b.bbox.y0)
            .then_with(|| a.bbox.x0.total_cmp(&b.bbox.x0))
    });
    let (mut out, mut band) = (Vec::with_capacity(blocks.len()), Vec::new());
    let flush = |band: &mut Vec<DocumentBlock>, out: &mut Vec<DocumentBlock>| {
        if two_col {
            band.sort_by(|a, b| {
                u8::from(a.bbox.center().0 >= 0.5)
                    .cmp(&u8::from(b.bbox.center().0 >= 0.5))
                    .then_with(|| a.bbox.y0.total_cmp(&b.bbox.y0))
                    .then_with(|| a.bbox.x0.total_cmp(&b.bbox.x0))
            });
        }
        out.append(band);
    };
    for blk in blocks.drain(..) {
        if blk.bbox.width() >= 0.55 || (blk.bbox.x0 < 0.46 && blk.bbox.x1 > 0.54) {
            flush(&mut band, &mut out);
            out.push(blk);
        } else {
            band.push(blk);
        }
    }
    flush(&mut band, &mut out);
    for (i, blk) in out.iter_mut().enumerate() {
        blk.index = i as u32;
    }
    *blocks = out;
}

#[cfg(target_os = "macos")]
fn build_table_block(
    id: String,
    page_idx: u32,
    bbox: NormalizedRect,
    rows: &[Vec<(String, u32, u32)>],
) -> DocumentBlock {
    let esc = |s: &str| {
        s.replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
            .replace('"', "&quot;")
            .replace('\'', "&#39;")
    };
    let (mut html, mut text) = (String::from("<table><tbody>"), Vec::new());
    for row in rows {
        html.push_str("<tr>");
        let mut rtxt = Vec::new();
        for (cell, rs, cs) in row {
            let mut attrs = String::new();
            if *rs > 1 {
                attrs.push_str(&format!(" rowspan=\"{rs}\""));
            }
            if *cs > 1 {
                attrs.push_str(&format!(" colspan=\"{cs}\""));
            }
            html.push_str(&format!("<td{attrs}>{}</td>", esc(cell)));
            if !cell.is_empty() {
                rtxt.push(cell.as_str());
            }
        }
        html.push_str("</tr>");
        if !rtxt.is_empty() {
            text.push(rtxt.join(" | "));
        }
    }
    html.push_str("</tbody></table>");
    let mut blk = make_block(id, page_idx, BlockType::Table, bbox, text.join("\n"));
    blk.content_html = Some(html);
    blk
}

#[cfg(target_os = "macos")]
fn grid_bands(
    mut segs: Vec<(f32, f32)>,
    mut lines: Vec<(f32, f32)>,
    tol: f32,
    min_cov: f32,
    min_span: f32,
) -> Vec<(f32, f32)> {
    segs.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut cuts: Vec<(f32, f32, f32)> = Vec::new(); // (pos, weight_sum, cov_sum)
    for (pos, span) in segs {
        match cuts.last_mut().filter(|(m, _, _)| (pos - *m).abs() <= tol) {
            Some((m, w, cov)) => {
                *m = (*m * *w + pos * span) / (*w + span);
                *w += span;
                *cov += span;
            }
            None => cuts.push((pos, span, span)),
        }
    }
    let kept: Vec<f32> = cuts
        .into_iter()
        .filter(|(_, _, cov)| *cov >= min_cov)
        .map(|(m, _, _)| m)
        .collect();
    if kept.len() >= 3 {
        return kept
            .windows(2)
            .filter(|w| w[1] - w[0] >= min_span)
            .map(|w| (w[0], w[1]))
            .collect();
    }
    lines.sort_by(|a, b| a.0.total_cmp(&b.0));
    lines
        .into_iter()
        .fold(Vec::new(), |mut out: Vec<(f32, f32)>, (s, e)| {
            match out.last_mut().filter(|(_, pe)| s <= *pe + 0.004) {
                Some(last) => last.1 = last.1.max(e),
                None => out.push((s, e)),
            }
            out
        })
}

/// Layer 1A+: Deterministic born-digital vector-grid table reconstruction via PDFKit cell rects.
#[cfg(target_os = "macos")]
fn reconstruct_native_vector_table(
    bridge: &MacOsPdfBridge,
    doc_id: &str,
    page_idx: u32,
    ins: &InspectedPdfPage,
    rect: Rect,
) -> Option<DocumentBlock> {
    let (rw, rh) = (rect[2] - rect[0], rect[3] - rect[1]);
    let has_img = ins
        .image_rects
        .iter()
        .filter_map(|&a| rect_norm(a))
        .any(|ir| rect_ioa(ir, rect) >= 0.05 || rect_ioa(rect, ir) >= 0.05);
    if rw <= 0.04 || rh <= 0.02 || has_img {
        return None;
    }
    let inside: Vec<&InspectedLine> = ins
        .lines
        .iter()
        .filter(|l| {
            rect_norm([l.x0, l.y0, l.x1, l.y1]).is_some_and(|lr| rect_ioa(lr, rect) >= 0.30)
        })
        .collect();
    if inside.iter().any(|l| has_math_text(&l.text)) {
        return None;
    }
    let p = rect_pad(rect, 0.004, 0.004);
    let (mut h_segs, mut v_segs) = (Vec::new(), Vec::new());
    for r in ins.vector_rule_rects.iter().filter_map(|&a| rect_norm(a)) {
        let (cx, cy, w, h) = (
            (r[0] + r[2]) * 0.5,
            (r[1] + r[3]) * 0.5,
            r[2] - r[0],
            r[3] - r[1],
        );
        if cx < p[0] || cx > p[2] || cy < p[1] || cy > p[3] {
            continue;
        }
        if h <= 0.012 && w >= 0.05 * rw {
            h_segs.push((cy, w));
        } else if w <= 0.012 && h >= 0.05 * rh {
            v_segs.push((cx, h));
        } else if w > 0.012 && h > 0.012 && w <= 1.02 * rw && h <= 0.65 * rh {
            // Cell or header box rect (stroked `re S` or shaded `th` background `re f`).
            h_segs.push((r[1], w));
            h_segs.push((r[3], w));
            v_segs.push((r[0], h));
            v_segs.push((r[2], h));
        }
    }
    let rb = grid_bands(
        h_segs,
        inside.iter().map(|l| (l.y0, l.y1)).collect(),
        0.008,
        0.35 * rw,
        0.008,
    );
    let cb = grid_bands(
        v_segs,
        inside.iter().map(|l| (l.x0, l.x1)).collect(),
        0.008,
        0.35 * rh,
        0.015,
    );
    let (nr, nc) = (rb.len(), cb.len());
    if nr < 2 || nc < 2 || nr * nc > 512 {
        return None;
    }
    let cells: Vec<Rect> = rb
        .iter()
        .flat_map(|&(y0, y1)| cb.iter().map(move |&(x0, x1)| [x0, y0, x1, y1]))
        .collect();
    let texts = bridge
        .extract_text_in_rects(doc_id, page_idx, &cells)
        .ok()?;
    let filled = texts.iter().filter(|t| !t.is_empty()).count();
    if texts.len() != nr * nc
        || texts.iter().any(|t| has_math_text(t))
        || texts[..nc].iter().any(String::is_empty)
        || filled * 100 < texts.len() * 70
    {
        return None;
    }
    let rows: Vec<Vec<(String, u32, u32)>> = texts
        .chunks_exact(nc)
        .map(|c| c.iter().map(|t| (t.clone(), 1, 1)).collect())
        .collect();
    let bbox = NormalizedRect::clamped(cb[0].0, rb[0].0, cb[nc - 1].1, rb[nr - 1].1).ok()?;
    Some(build_table_block(
        format!("{doc_id}-p{page_idx}-tbl-n{}", (bbox.y0 * 1000.0) as u32),
        page_idx,
        bbox,
        &rows,
    ))
}

#[cfg(target_os = "macos")]
fn is_duplicate_text_block(text: &str, prose_norm: &[String]) -> bool {
    let words: Vec<String> = text
        .to_ascii_lowercase()
        .split_whitespace()
        .map(|w| {
            w.chars()
                .filter(|c| c.is_alphanumeric())
                .collect::<String>()
        })
        .filter(|w| w.len() >= 3)
        .collect();
    !words.is_empty()
        && words
            .iter()
            .filter(|w| prose_norm.iter().any(|p| p.contains(w.as_str())))
            .count()
            * 2
            >= words.len()
}

/// Layer 1: Born-digital PDF hybrid router (pure native extraction or native prose + parallel VLM crops).
#[cfg(target_os = "macos")]
#[allow(clippy::too_many_arguments)]
pub(crate) async fn try_hybrid_born_digital_parse(
    state: &AppState,
    settings: &AppSettings,
    book: &BookRecord,
    page_idx: u32,
    tier: ParseTier,
    mode: ParseMode,
    chosen_provider: &str,
    protocol: ProviderProtocol,
    vlm_profile: Option<&VlmOcrProfile>,
    model_override: Option<&str>,
    base_override: Option<&str>,
    api_key: Option<String>,
    bundle: &PageInspectionBundle,
    cancel: CancellationToken,
) -> Option<ParsedDocument> {
    if book.file_format != "pdf"
        || mode == ParseMode::Ocr
        || matches!(tier, ParseTier::Advanced)
        || !has_valid_unicode_text(&bundle.native_lines)
    {
        return None;
    }
    let (ins, bridge) = (bundle.inspected.as_ref()?, state.macos_pdf.as_ref()?);
    if ins.vector_curve_count >= 120
        || ins
            .image_rects
            .iter()
            .filter_map(|&a| rect_norm(a))
            .any(|r| rect_area(r) >= 0.65)
    {
        return None;
    }
    let complex = detect_complex_regions(ins);
    let build_promoted = |lines: &[NativeLineRect]| {
        let mut doc = build_native_flash_document(&book.id, page_idx, chosen_provider, lines)?;
        if let Some(p) = doc.pages.first_mut() {
            promote_native_headings(&mut p.blocks, &ins.lines);
        }
        Some(doc)
    };
    if complex.is_empty() {
        let mut doc = build_promoted(&bundle.native_lines)?;
        doc.schema_version = "folio-native-digital-1.0".into();
        (doc.tier, doc.parse_mode) = (tier, mode);
        return Some(doc);
    }

    let (non_img, img_regions): (Vec<_>, Vec<_>) = complex
        .into_iter()
        .partition(|(k, _)| *k != ComplexKind::Image);
    let (mut blocks, mut exclude, mut vlm_regions) = (Vec::new(), Vec::new(), Vec::new());
    for (kind, rect) in non_img {
        if kind == ComplexKind::Table {
            if let Some(tbl) =
                reconstruct_native_vector_table(bridge, &book.id, page_idx, ins, rect)
            {
                exclude.push(rect_arr(tbl.bbox));
                blocks.push(tbl);
                continue;
            }
        }
        exclude.push(rect);
        vlm_regions.push((kind, rect));
    }
    if vlm_regions.len() > 5
        || vlm_regions.iter().map(|(_, r)| rect_area(*r)).sum::<f32>() > 0.55
        || (!vlm_regions.is_empty() && protocol != ProviderProtocol::LocalVlmOcr)
    {
        return None;
    }
    let prose: Vec<NativeLineRect> = bundle
        .native_lines
        .iter()
        .filter(|l| {
            !exclude
                .iter()
                .any(|cr| rect_ioa(rect_arr(l.bbox), *cr) >= 0.30)
        })
        .cloned()
        .collect();
    if let Some(mut d) = (!prose.is_empty())
        .then(|| build_promoted(&prose))
        .flatten()
    {
        let mut pblocks = d.pages.pop().map(|p| p.blocks).unwrap_or_default();
        pblocks.append(&mut blocks);
        blocks = pblocks;
    }

    if !vlm_regions.is_empty() {
        let vp = vlm_profile?;
        if LocalVlmRuntimeManager::external_endpoint_override(vp, base_override).is_none() {
            let running = {
                let mut mgr = state.local_vlm.lock().await;
                mgr.set_network_policy(
                    settings.service_hub.offline_lock,
                    state.http.subprocess_proxy_env(),
                );
                mgr.set_parallel_override(Some(settings.service_hub.memory_budget.llama_parallel));
                mgr.is_running()
            };
            if !running {
                stop_idle_mineru_for_16gb(state).await;
            }
        }
        let model_dir = expand_user_path(&settings.service_hub.model_dir);
        let (ep, wt, _vlm_guard) = ensure_local_vlm_ready(
            &state.local_vlm,
            vp,
            model_override,
            base_override,
            &model_dir,
            &state.http,
            Duration::from_secs(90),
            cancel.clone(),
        )
        .await
        .ok()?;
        let drv = Arc::new(VlmOcrDriver::local_endpoint(
            *vp,
            ep,
            wt.active_model_id,
            api_key,
        ));
        let mut js = JoinSet::new();
        for (kind, rect) in vlm_regions {
            let (bc, dc, hc, sc, idc, cc) = (
                Arc::clone(bridge),
                Arc::clone(&drv),
                state.http.clone(),
                Arc::clone(&state.local_vlm_sem),
                book.id.clone(),
                cancel.clone(),
            );
            let hint = if kind == ComplexKind::Table {
                "table"
            } else {
                "formula"
            };
            let [x, y, x1, y1] = rect;
            js.spawn(async move {
                let img = spawn_blocking(move || {
                    bc.render_region_jpeg(&idc, page_idx, x, y, x1 - x, y1 - y, 144, 1024, 0.85)
                })
                .await
                .ok()?
                .ok()?;
                let _permit = sc.acquire_owned().await.ok()?;
                let mut rblocks = dc.parse_region_crop(img.bytes, hint, &hc, cc).await.ok()?;
                if rblocks.is_empty() {
                    return None;
                }
                for blk in &mut rblocks {
                    (blk.page_idx, blk.bbox) = (page_idx, map_crop_bbox(blk.bbox, rect));
                }
                Some(rblocks)
            });
        }
        let prose_norm: Vec<String> = blocks
            .iter()
            .filter(|b| b.block_type != BlockType::Table)
            .map(|b| {
                b.text
                    .to_ascii_lowercase()
                    .chars()
                    .filter(|c| c.is_alphanumeric() || c.is_whitespace())
                    .collect()
            })
            .collect();
        while let Some(res) = js.join_next().await {
            let Ok(Some(rblocks)) = res else { return None };
            blocks.extend(rblocks.into_iter().filter(|b| {
                b.block_type != BlockType::Text || !is_duplicate_text_block(&b.text, &prose_norm)
            }));
        }
        // Keep `_vlm_guard` alive until all spawned VLM crop tasks finish draining above.
    }

    for (idx, (_, rect)) in img_regions.into_iter().enumerate() {
        let Ok(bbox) = NormalizedRect::clamped(rect[0], rect[1], rect[2], rect[3]) else {
            continue;
        };
        let req = TileRequest {
            doc_id: book.id.clone(),
            page_idx,
            x: bbox.x0,
            y: bbox.y0,
            width: bbox.width(),
            height: bbox.height(),
            scale: 1.5,
            dark_mode_preserve_images: false,
        };
        let pdf = Arc::clone(&state.pdf_backend);
        if let Ok(Ok(tile)) = spawn_blocking(move || pdf.render_tile(&req)).await {
            let rel = format!("images/hybrid_p{page_idx}_img{idx}.png");
            let target = state.asset_root.join(&book.id).join(&rel);
            if target
                .parent()
                .is_some_and(|p| std::fs::create_dir_all(p).is_ok())
                && tokio::fs::write(&target, &tile.png_bytes).await.is_ok()
            {
                let mut blk = make_block(
                    format!("{}-p{page_idx}-img{idx}", book.id),
                    page_idx,
                    BlockType::Image,
                    bbox,
                    String::new(),
                );
                blk.image_path = Some(rel);
                blocks.push(blk);
            }
        }
    }
    if blocks.is_empty() {
        return None;
    }
    sort_blocks_in_reading_order(&mut blocks);
    finish_doc(
        "folio-hybrid-digital-1.0",
        &book.id,
        tier,
        mode,
        chosen_provider,
        page_idx,
        blocks,
    )
}

#[cfg(target_os = "macos")]
fn vision_page_is_zero_loss_safe(v: &VisionOcrPage, has_grid: bool) -> bool {
    if !v.used_documents_api {
        if has_grid
            || v.tables_count > 0
            || v.blocks.is_empty()
            || v.avg_conf < 0.85
            || v.min_conf < 0.60
            || v.blocks.len() > 25
        {
            return false;
        }
        let lines: Vec<NativeLineRect> = v
            .blocks
            .iter()
            .filter_map(|b| to_native_line(&b.text, b.x0, b.y0, b.x1, b.y1))
            .collect();
        if is_two_column_prose_band(&lines.iter().collect::<Vec<_>>()) {
            return false;
        }
    } else {
        if (has_grid && v.tables.is_empty())
            || v.tables_count as usize != v.tables.len()
            || (v.blocks.is_empty() && v.tables.is_empty())
        {
            return false;
        }
        for tbl in &v.tables {
            if tbl.rows.len() < 2
                || tbl.rows[0]
                    .iter()
                    .filter(|c| !c.text.trim().is_empty())
                    .count()
                    < 2
            {
                return false;
            }
            let (mut total, mut filled) = (0usize, 0usize);
            for row in &tbl.rows {
                if row.iter().map(|c| c.col_span.max(1)).sum::<u32>() < 2 {
                    return false;
                }
                for cell in row {
                    if has_math_text(&cell.text) {
                        return false;
                    }
                    total += 1;
                    filled += usize::from(!cell.text.trim().is_empty());
                }
            }
            if total == 0 || filled * 100 < total * 75 {
                return false;
            }
        }
        if !v.blocks.is_empty()
            && (v.avg_conf < 0.48
                || (v.min_long_conf != 0.0 && v.min_long_conf < 0.20)
                || v.min_conf < 0.13)
        {
            return false;
        }
    }
    let mut cjk = 0usize;
    for ch in v.blocks.iter().flat_map(|b| b.text.chars()) {
        if is_math_char(ch, true) {
            return false;
        }
        cjk += usize::from(matches!(ch as u32, 0x4E00..=0x9FFF | 0x3400..=0x4DBF));
    }
    !(cjk > 120 && v.blocks.len() > 8)
}

#[cfg(target_os = "macos")]
fn repair_vision_identifier_spaces(s: &str) -> String {
    let chars: Vec<char> = s.chars().collect();
    let mut out = String::with_capacity(s.len());
    let is_id = |c: char| c.is_ascii_alphanumeric();
    for (i, &c) in chars.iter().enumerate() {
        if c == ' ' && i > 0 && i + 1 < chars.len() {
            let (prev, next) = (chars[i - 1], chars[i + 1]);
            if (is_id(prev) && next == '_' && chars.get(i + 2).copied().is_some_and(is_id))
                || (prev == '_' && i >= 2 && is_id(chars[i - 2]) && is_id(next))
            {
                continue;
            }
        }
        out.push(c);
    }
    out
}

/// Layer 2: Apple Vision ANE fast-path (zero-copy CGImage on PDFs) with zero-loss VLM escalation.
#[cfg(target_os = "macos")]
#[allow(clippy::too_many_arguments)]
pub(crate) async fn try_vision_ane_fast_path(
    state: &AppState,
    book_id: &str,
    page_idx: u32,
    tier: ParseTier,
    mode: ParseMode,
    chosen_provider: &str,
    img_bytes: Arc<Vec<u8>>,
    pre_cropped: Option<Rect>,
    precomputed_vision: Option<Option<VisionOcrPage>>,
) -> Option<ParsedDocument> {
    if matches!(tier, ParseTier::Advanced) {
        return None;
    }
    let (vision, zero_copy) = if let Some(result) = precomputed_vision {
        (result?, true)
    } else {
        let (b, id, bytes_c) = (
            Arc::clone(state.macos_pdf.as_ref()?),
            book_id.to_string(),
            Arc::clone(&img_bytes),
        );
        spawn_blocking(
            move || match b.vision_ocr_pdf_page(&id, page_idx, 120, 1536) {
                Ok(v) => Some((v, true)),
                // Only fall back to JPEG OCR when this isn't an open PDF document; never double-wait a Vision timeout.
                Err(PdfNativeError::DocumentNotOpen(_)) => {
                    crate::pdf_bridge::vision_ocr_image_bytes(&bytes_c)
                        .ok()
                        .map(|v| (v, false))
                }
                Err(_) => None,
            },
        )
        .await
        .ok()??
    };
    if !vision_page_is_zero_loss_safe(&vision, false) {
        return None;
    }
    let to_img_rect = |r: Rect| -> Rect {
        if zero_copy {
            if let Some(c) = pre_cropped {
                let (cw, ch) = ((c[2] - c[0]).max(1e-4), (c[3] - c[1]).max(1e-4));
                return [
                    ((r[0] - c[0]) / cw).clamp(0.0, 1.0),
                    ((r[1] - c[1]) / ch).clamp(0.0, 1.0),
                    ((r[2] - c[0]) / cw).clamp(0.0, 1.0),
                    ((r[3] - c[1]) / ch).clamp(0.0, 1.0),
                ];
            }
        }
        r
    };
    let covered: Vec<Rect> = vision
        .tables
        .iter()
        .map(|t| to_img_rect([t.x0, t.y0, t.x1, t.y1]))
        .chain(
            vision
                .blocks
                .iter()
                .map(|b| to_img_rect([b.x0, b.y0, b.x1, b.y1])),
        )
        .collect();
    let check_grid = !vision.used_documents_api || vision.tables.is_empty();
    if spawn_blocking(move || {
        folio_core::providers::ocr::postprocess::has_vision_ink_conflict(
            &img_bytes, check_grid, &covered,
        )
    })
    .await
    .unwrap_or(true)
    {
        return None;
    }
    let crop = (!zero_copy).then_some(pre_cropped).flatten();
    let map_r = |x0, y0, x1, y1| {
        NormalizedRect::clamped(x0, y0, x1, y1)
            .ok()
            .map(|r| crop.map_or(r, |c| map_crop_bbox(r, c)))
    };
    let mut blocks = Vec::with_capacity(vision.blocks.len() + vision.tables.len());
    for (i, tbl) in vision.tables.into_iter().enumerate() {
        let Some(bbox) = map_r(tbl.x0, tbl.y0, tbl.x1, tbl.y1) else {
            continue;
        };
        let rows: Vec<Vec<(String, u32, u32)>> = tbl
            .rows
            .into_iter()
            .map(|r| {
                r.into_iter()
                    .map(|c| {
                        (
                            repair_vision_identifier_spaces(&c.text),
                            c.row_span.max(1),
                            c.col_span.max(1),
                        )
                    })
                    .collect()
            })
            .collect();
        blocks.push(build_table_block(
            format!("{book_id}-p{page_idx}-t{i}"),
            page_idx,
            bbox,
            &rows,
        ));
    }
    for (i, vb) in vision.blocks.into_iter().enumerate() {
        let t = repair_vision_identifier_spaces(vb.text.trim());
        let Some(bbox) = (!t.is_empty())
            .then(|| map_r(vb.x0, vb.y0, vb.x1, vb.y1))
            .flatten()
        else {
            continue;
        };
        let is_title = vb.kind == "title";
        let mut blk = make_block(
            format!("{book_id}-p{page_idx}-b{i}"),
            page_idx,
            if is_title {
                BlockType::DocTitle
            } else {
                BlockType::Text
            },
            bbox,
            t,
        );
        blk.level = is_title.then_some(1);
        blocks.push(blk);
    }
    if blocks.is_empty() {
        return None;
    }
    let non_tbl = blocks
        .iter()
        .filter(|b| b.block_type != BlockType::Table)
        .count();
    let upright = blocks
        .iter()
        .filter(|b| b.block_type != BlockType::Table && b.bbox.width() >= b.bbox.height())
        .count();
    if non_tbl == 0 || upright * 2 >= non_tbl {
        sort_blocks_in_reading_order(&mut blocks);
    } else {
        for (i, blk) in blocks.iter_mut().enumerate() {
            blk.index = i as u32;
        }
    }
    finish_doc(
        "apple-vision-ane-1.0",
        book_id,
        tier,
        mode,
        chosen_provider,
        page_idx,
        blocks,
    )
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;
    use folio_core::NativePdfBackend;
    use std::path::PathBuf;

    #[test]
    fn detect_complex_regions_and_visual_grid_invariants() {
        let cases = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../tests/ocr_cases/inputs");
        let bridge = crate::pdf_bridge::MacOsPdfBridge::default();

        // Born-digital academic paper: table reconstructed deterministically, only formula left for VLM.
        let p1 = cases.join("01_en_two_col_academic.pdf");
        assert_eq!(bridge.open_document("01", &p1).unwrap(), 1);
        let ins1 = bridge.inspect_page("01", 0).unwrap();
        let r1 = detect_complex_regions(&ins1);
        let tbl1_rect = r1.iter().find(|(k, _)| *k == ComplexKind::Table).unwrap().1;
        let tbl1 = reconstruct_native_vector_table(&bridge, "01", 0, &ins1, tbl1_rect).unwrap();
        assert_eq!(tbl1.block_type, BlockType::Table);
        let html1 = tbl1.content_html.unwrap();
        assert_eq!(html1.matches("<tr>").count(), 5);
        assert!(
            html1.contains("DocVortex") && html1.contains("ONNX/Torch") && html1.contains("1.2B")
        );
        assert!(r1.iter().any(|(k, _)| *k == ComplexKind::Formula));
        assert!(ins1.lines.iter().any(|l| l.has_math_font));
        assert!(ins1
            .lines
            .iter()
            .any(|l| !l.has_math_font && l.text.contains("Introduction")));
        bridge.close_document("01");

        // Multi-page handout p1 (page 2 of 3): deterministic 5x3 table, zero math flags.
        let p4 = cases.join("04_multipage_reading_order.pdf");
        assert_eq!(bridge.open_document("04", &p4).unwrap(), 3);
        let ins4 = bridge.inspect_page("04", 1).unwrap();
        let r4 = detect_complex_regions(&ins4);
        let tbl4_rect = r4.iter().find(|(k, _)| *k == ComplexKind::Table).unwrap().1;
        let tbl4 = reconstruct_native_vector_table(&bridge, "04", 1, &ins4, tbl4_rect).unwrap();
        let html4 = tbl4.content_html.unwrap();
        assert_eq!(html4.matches("<tr>").count(), 5);
        assert!(
            html4.contains("PDF Viewer")
                && html4.contains("PP-DocLayoutV4")
                && html4.contains("128")
        );
        assert!(ins4.lines.iter().all(|l| !l.has_math_font));
        bridge.close_document("04");

        // Clean bilingual born-digital PDF must stay pure Layer 1A (zero VLM regions).
        let p2 = cases.join("02_zh_en_bilingual.pdf");
        assert_eq!(bridge.open_document("02", &p2).unwrap(), 1);
        let r2 = detect_complex_regions(&bridge.inspect_page("02", 0).unwrap());
        assert!(
            r2.is_empty(),
            "clean bilingual page should need zero VLM crops: {r2:?}"
        );
        bridge.close_document("02");

        // Visual-grid cross-check: boxed math escalates while structured 6x4 table passes Vision Documents API.
        let math_bytes = std::fs::read(cases.join("06_img_math_block.png")).unwrap();
        let tbl_bytes = std::fs::read(cases.join("07_img_table_grid.png")).unwrap();
        assert!(folio_core::has_visual_table_grid(&math_bytes));
        assert!(folio_core::has_visual_table_grid(&tbl_bytes));
        let v_math = crate::pdf_bridge::vision_ocr_image_bytes(&math_bytes).unwrap();
        assert!(!vision_page_is_zero_loss_safe(&v_math, true));
        let v_tbl = crate::pdf_bridge::vision_ocr_image_bytes(&tbl_bytes).unwrap();
        if v_tbl.used_documents_api {
            assert!(
                vision_page_is_zero_loss_safe(&v_tbl, true),
                "07 table should pass: {v_tbl:?}"
            );
        }
        assert!(is_math_char('∑', true));
        assert!(is_math_char('α', true));
        assert!(!is_math_char('α', false));
    }

    #[test]
    fn native_digital_layout_preserves_paragraphs_and_heading_hierarchy_across_fixtures() {
        let cases = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../tests/ocr_cases/inputs");
        let bridge = crate::pdf_bridge::MacOsPdfBridge::default();

        let inspect_doc = |id: &str, path: &std::path::Path, page_idx: u32| {
            let pages = bridge.open_document(id, path).unwrap();
            assert!(page_idx < pages);
            let ins = bridge.inspect_page(id, page_idx).unwrap();
            let native_lines: Vec<NativeLineRect> = ins
                .lines
                .iter()
                .filter_map(|l| to_native_line(&l.text, l.x0, l.y0, l.x1, l.y1))
                .collect();
            let mut doc =
                build_native_flash_document(id, page_idx, "ovis_ocr3", &native_lines).unwrap();
            promote_native_headings(&mut doc.pages[0].blocks, &ins.lines);
            bridge.close_document(id);
            doc.pages.pop().unwrap().blocks
        };

        // 01: two-column academic paper separates title, subtitle, abstract, section headings, and paragraphs.
        let b1 = inspect_doc("lay_01", &cases.join("01_en_two_col_academic.pdf"), 0);
        assert_eq!(b1[0].block_type, BlockType::DocTitle);
        assert!(b1[0].text.contains("Attention and Optimization"));
        let intro_pos = b1
            .iter()
            .position(|b| b.text == "1. Introduction")
            .unwrap_or_else(|| panic!("1. Introduction merged: {b1:?}"));
        assert_eq!(b1[intro_pos].block_type, BlockType::ParagraphTitle);
        assert!(
            b1.iter()
                .any(|b| b.text.starts_with("Two-column scientific layouts")),
            "left column second paragraph must be its own block: {b1:?}"
        );
        assert!(
            b1.iter().any(|b| b.text == "3. Parsing Tier Comparison"
                && b.block_type == BlockType::ParagraphTitle),
            "right column heading must stay separate: {b1:?}"
        );
        assert!(
            b1.iter()
                .any(|b| b.text.starts_with("Given page tokens") && b.text.ends_with("decay:")),
            "short trailing line 'decay:' must stay joined: {b1:?}"
        );
        assert!(
            b1.iter()
                .any(|b| b.text.starts_with("Here the scalar") && b.text.ends_with("prose.")),
            "short trailing line 'prose.' must stay joined: {b1:?}"
        );
        assert!(
            !b1.iter().any(|b| b.block_type == BlockType::ParagraphTitle
                && (has_math_text(&b.text) || b.text.contains('='))),
            "formula fragments must never be promoted to headings: {b1:?}"
        );
        assert!(
            b1.iter()
                .any(|b| b.text == "4. Layout Summary" && b.block_type == BlockType::ParagraphTitle),
            "section 4 heading must stay separate: {b1:?}"
        );

        // 02: bilingual Chinese/English fixture separates title, sections, paragraphs, and tier items.
        let b2 = inspect_doc("lay_02", &cases.join("02_zh_en_bilingual.pdf"), 0);
        assert_eq!(b2[0].block_type, BlockType::DocTitle);
        assert!(
            b2.iter()
                .any(|b| b.text == "1. 版面分析与检索分块"
                    && b.block_type == BlockType::ParagraphTitle),
            "b2={b2:?}"
        );
        assert!(
            b2.iter()
                .any(|b| b.text.starts_with("对于长度超过 128 个字符的长段落")),
            "second paragraph must not merge into first: {b2:?}"
        );
        assert!(b2.iter().any(|b| b.text.starts_with("预览档（flash）")));
        assert!(b2.iter().any(|b| b.text.starts_with("基础档（basic）")));
        assert!(b2.iter().any(|b| b.text.starts_with("标准档（standard）")));

        // 04: multi-page handout preserves headings and separate paragraphs across all 3 pages.
        let p4 = cases.join("04_multipage_reading_order.pdf");
        let b4_0 = inspect_doc("lay_04_p0", &p4, 0);
        assert_eq!(b4_0[0].block_type, BlockType::DocTitle);
        assert!(b4_0
            .iter()
            .any(|b| b.text == "1. Overview and Page Pipeline"
                && b.block_type == BlockType::ParagraphTitle));
        assert!(b4_0
            .iter()
            .any(|b| b.text.starts_with("This handout spans three pages")));
        assert!(b4_0
            .iter()
            .any(|b| b.text == "2. Paragraph Continuation"
                && b.block_type == BlockType::ParagraphTitle));
        let b4_1 = inspect_doc("lay_04_p1", &p4, 1);
        assert!(b4_1
            .iter()
            .any(|b| b.text == "3. Runtime Memory Budget"
                && b.block_type == BlockType::ParagraphTitle));
        assert!(b4_1
            .iter()
            .any(|b| b.text == "4. Partial Range Verification"
                && b.block_type == BlockType::ParagraphTitle));
        assert!(b4_1
            .iter()
            .any(|b| b.text.starts_with("Marker token for page-two verification")));
        let b4_2 = inspect_doc("lay_04_p2", &p4, 2);
        assert!(b4_2
            .iter()
            .any(|b| b.text == "5. Validation Checklist"
                && b.block_type == BlockType::ParagraphTitle));
        assert!(b4_2
            .iter()
            .any(|b| b.text == "6. Conclusion" && b.block_type == BlockType::ParagraphTitle));
    }
}

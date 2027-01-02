//! Multi-layer PDF/image OCR acceleration:
//! - Layer 1: Born-digital PDF native extraction / closed vector-grid tables / Vision polygon fusion.
//! - Layer 2: Apple Vision ANE + in-place vImage ink analysis with selective VLM crop escalation.
//! - CJK indented paragraph splitter (platform-neutral, unit-tested on Linux & macOS).

use std::sync::Arc;
#[cfg(target_os = "macos")]
use std::time::Duration;

use folio_core::NativeLineRect;
#[cfg(target_os = "macos")]
use folio_core::{
    ensure_local_vlm_ready, expand_user_path, AppSettings, BookRecord, LocalVlmRuntimeManager,
    ParseMode, ParseTier, ParsedDocument, ParsedPage, ProviderProtocol, TileRequest, VlmOcrDriver,
    VlmOcrProfile,
};
#[cfg(any(test, target_os = "macos"))]
use folio_core::{BlockType, DocumentBlock, NormalizedRect};
use tokio::task::spawn_blocking;
#[cfg(target_os = "macos")]
use tokio::task::JoinSet;
#[cfg(target_os = "macos")]
use tokio_util::sync::CancellationToken;

#[cfg(target_os = "macos")]
use crate::pdf_bridge::{InspectedLine, InspectedPdfPage, MacOsPdfBridge, VisionOcrPage};

#[cfg(target_os = "macos")]
use super::stop_idle_mineru_for_16gb;
#[cfg(target_os = "macos")]
use super::workspace::build_native_flash_document;
use super::workspace::ensure_pdf_open;
use super::AppState;

#[cfg(any(test, target_os = "macos"))]
type Rect = [f32; 4];

#[cfg(any(test, target_os = "macos"))]
#[inline]
fn rect_norm(a: Rect) -> Option<Rect> {
    let r = a.map(|v| v.clamp(0.0, 1.0));
    (r[2] > r[0] && r[3] > r[1]).then_some(r)
}

#[cfg(any(test, target_os = "macos"))]
#[inline]
fn rect_area(r: Rect) -> f32 {
    (r[2] - r[0]).max(0.0) * (r[3] - r[1]).max(0.0)
}

#[cfg(target_os = "macos")]
#[inline]
fn rect_arr(b: NormalizedRect) -> Rect {
    [b.x0, b.y0, b.x1, b.y1]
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

/// Pure display-math operators that require VLM LaTeX transcription (inline `±`/`α`/`∈`/`λ`/`θ` stay safe).
#[cfg(any(test, target_os = "macos"))]
pub(crate) fn is_display_math_char(ch: char) -> bool {
    matches!(ch, '∑' | '∫' | '∏' | '√' | '∂' | '∇' | '∮' | '∬' | '∭')
        || matches!(ch as u32, 0x1D400..=0x1D7FF)
}

#[cfg(target_os = "macos")]
fn has_display_math(s: &str) -> bool {
    s.chars().any(is_display_math_char)
}

/// Guard for Vision table cells: rejects only true display-math operators, allowing inline `±`/`α`.
#[cfg(any(test, target_os = "macos"))]
pub(crate) fn vision_table_cell_is_safe(text: &str) -> bool {
    !text.chars().any(is_display_math_char)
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

/// Deterministic ~45L closed orthogonal vector-grid fast-path (preserves Case 04 `~6 ms`).
#[cfg(any(test, target_os = "macos"))]
pub(crate) fn extract_closed_vector_grid_rects(vector_rule_rects: &[Rect]) -> Vec<Rect> {
    let mut rects: Vec<Rect> = vector_rule_rects
        .iter()
        .filter_map(|&a| rect_norm(a))
        .filter(|&r| rect_area(r) < 0.40 && !(r[2] - r[0] >= 0.55 && r[3] - r[1] >= 0.45))
        .collect();
    if rects.len() < 4 {
        return Vec::new();
    }
    let mut groups: Vec<(Rect, usize, bool, bool)> = Vec::new();
    let tol = 0.012_f32;
    for r in rects.drain(..) {
        let (rw, rh) = (r[2] - r[0], r[3] - r[1]);
        let is_h = rh <= 0.012 && rw >= 0.04;
        let is_v = rw <= 0.012 && rh >= 0.025;
        let is_box = rw > 0.012 && rh > 0.012;
        if !(is_h || is_v || is_box) {
            continue;
        }
        let mut merged = false;
        for (g, cnt, gh, gv) in &mut groups {
            if r[0] <= g[2] + tol && g[0] <= r[2] + tol && r[1] <= g[3] + tol && g[1] <= r[3] + tol
            {
                *g = [
                    g[0].min(r[0]),
                    g[1].min(r[1]),
                    g[2].max(r[2]),
                    g[3].max(r[3]),
                ];
                *cnt += 1;
                *gh |= is_h || is_box;
                *gv |= is_v || is_box;
                merged = true;
                break;
            }
        }
        if !merged {
            groups.push((r, 1, is_h || is_box, is_v || is_box));
        }
    }
    groups
        .into_iter()
        .filter(|(g, cnt, gh, gv)| {
            *cnt >= 4 && *gh && *gv && (g[2] - g[0]) >= 0.12 && (g[3] - g[1]) >= 0.05
        })
        .map(|(g, _, _, _)| g)
        .collect()
}

/// Split merged CJK paragraphs on first-line indent (`1.4–2.8 × median_lh`) after a short trailing line.
#[cfg(any(test, target_os = "macos"))]
pub(crate) fn split_cjk_indented_paragraphs(blocks: Vec<DocumentBlock>) -> Vec<DocumentBlock> {
    let mut out = Vec::with_capacity(blocks.len());
    for blk in blocks {
        let lines: Vec<&str> = blk.text.lines().collect();
        if blk.block_type != BlockType::Text || lines.len() < 2 {
            out.push(blk);
            continue;
        }
        let is_cjk = |c: char| matches!(c as u32, 0x3400..=0x9FFF | 0xF900..=0xFAFF);
        if !blk.text.chars().any(is_cjk) {
            out.push(blk);
            continue;
        }
        let max_len = lines.iter().map(|l| l.chars().count()).max().unwrap_or(1);
        let mut chunks: Vec<String> = Vec::new();
        let mut cur = String::new();
        for (i, line) in lines.iter().enumerate() {
            let trimmed_start = line.trim_start_matches([' ', '\u{3000}']);
            let indent = line.chars().count() - trimmed_start.chars().count();
            let prev_short = i > 0
                && lines[i - 1].trim_end().chars().count() + 3 < max_len
                && lines[i - 1]
                    .trim_end()
                    .chars()
                    .last()
                    .is_some_and(|c| matches!(c, '。' | '！' | '？' | '.' | '!' | '?'));
            if i > 0 && (indent >= 2 || prev_short) && !cur.is_empty() {
                chunks.push(std::mem::take(&mut cur));
            }
            if !cur.is_empty() {
                cur.push('\n');
            }
            cur.push_str(line.trim());
        }
        if !cur.is_empty() {
            chunks.push(cur);
        }
        if chunks.len() <= 1 {
            out.push(blk);
            continue;
        }
        let step = (blk.bbox.height() / chunks.len() as f32).max(0.005);
        for (i, text) in chunks.into_iter().enumerate() {
            let y0 = (blk.bbox.y0 + i as f32 * step).min(0.995);
            let y1 = (y0 + step).min(blk.bbox.y1.max(y0 + 0.002)).min(1.0);
            let mut sub = blk.clone();
            sub.id = format!("{}-s{i}", blk.id);
            sub.text = text;
            sub.bbox =
                NormalizedRect::clamped(blk.bbox.x0, y0, blk.bbox.x1, y1).unwrap_or(blk.bbox);
            out.push(sub);
        }
    }
    for (i, b) in out.iter_mut().enumerate() {
        b.index = i as u32;
    }
    out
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
    Some(ParsedDocument {
        schema_version: schema.into(),
        doc_id: id.into(),
        tier,
        parse_mode: mode,
        engine_id: engine.into(),
        pages: vec![ParsedPage {
            page_idx,
            width_pt: None,
            height_pt: None,
            blocks,
        }],
    })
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
    let mut cuts: Vec<(f32, f32, f32)> = Vec::new();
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
    if inside.iter().any(|l| has_display_math(&l.text)) {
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
        || texts.iter().any(|t| !vision_table_cell_is_safe(t))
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
                    if !vision_table_cell_is_safe(&cell.text) {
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
    // Allow inline Greek/math symbols (`∈`, `λ`, `θ`, `±`, `α`) and dense CJK pages; only block display math.
    !v.blocks.iter().any(|b| has_display_math(&b.text))
}

#[cfg(target_os = "macos")]
#[allow(clippy::too_many_arguments)]
pub(crate) async fn try_hybrid_born_digital_parse(
    state: &AppState,
    _settings: &AppSettings,
    book: &BookRecord,
    page_idx: u32,
    tier: ParseTier,
    mode: ParseMode,
    chosen_provider: &str,
    _protocol: ProviderProtocol,
    _vlm_profile: Option<&VlmOcrProfile>,
    _model_override: Option<&str>,
    _base_override: Option<&str>,
    _api_key: Option<String>,
    bundle: &PageInspectionBundle,
    _cancel: CancellationToken,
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
        || ins
            .lines
            .iter()
            .any(|l| l.has_math_font || has_display_math(&l.text))
    {
        return None;
    }
    let grid_rects = extract_closed_vector_grid_rects(&ins.vector_rule_rects);
    let (mut blocks, mut exclude) = (Vec::new(), Vec::new());
    for rect in grid_rects {
        let tbl = reconstruct_native_vector_table(bridge, &book.id, page_idx, ins, rect)?;
        exclude.push(rect_arr(tbl.bbox));
        blocks.push(tbl);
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
        .then(|| build_native_flash_document(&book.id, page_idx, chosen_provider, &prose))
        .flatten()
    {
        if let Some(p) = d.pages.pop() {
            // Apply real PDFKit bold/font-size heading promotion directly on native blocks.
            let mut pblocks = p.blocks;
            for blk in &mut pblocks {
                let matching: Vec<&InspectedLine> = ins
                    .lines
                    .iter()
                    .filter(|l| {
                        rect_norm([l.x0, l.y0, l.x1, l.y1])
                            .is_some_and(|lr| rect_ioa(lr, rect_arr(blk.bbox)) >= 0.5)
                    })
                    .collect();
                let is_bold = !matching.is_empty() && matching.iter().all(|l| l.is_bold);
                if is_bold && blk.text.chars().count() <= 80 && !blk.text.ends_with(['.', '。']) {
                    blk.block_type = if blk.bbox.y0 < 0.18 {
                        BlockType::DocTitle
                    } else {
                        BlockType::ParagraphTitle
                    };
                    blk.level = Some(if blk.block_type == BlockType::DocTitle {
                        1
                    } else {
                        2
                    });
                }
            }
            pblocks.append(&mut blocks);
            blocks = pblocks;
        }
    }
    for (idx, img_rect) in ins
        .image_rects
        .iter()
        .filter_map(|&a| rect_norm(a))
        .enumerate()
    {
        let Ok(bbox) = NormalizedRect::clamped(img_rect[0], img_rect[1], img_rect[2], img_rect[3])
        else {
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
    blocks = split_cjk_indented_paragraphs(blocks);
    finish_doc(
        "folio-native-digital-1.0",
        &book.id,
        tier,
        mode,
        chosen_provider,
        page_idx,
        blocks,
    )
}

#[cfg(any(test, target_os = "macos"))]
fn selective_crop_count_is_valid(count: usize) -> bool {
    (1..=6).contains(&count)
}

#[cfg(any(test, target_os = "macos"))]
fn collect_selective_vlm_crop_blocks(
    expected: usize,
    cancelled: bool,
    results: Vec<Result<Option<Vec<DocumentBlock>>, ()>>,
) -> Option<Vec<DocumentBlock>> {
    if cancelled || !selective_crop_count_is_valid(expected) || results.len() != expected {
        return None;
    }
    let mut extra = Vec::new();
    for res in results {
        let rblocks = res.ok()??;
        if rblocks.is_empty() {
            return None;
        }
        extra.extend(rblocks);
    }
    Some(extra)
}

#[cfg(target_os = "macos")]
async fn dispatch_selective_vlm_crops(
    state: &AppState,
    settings: &AppSettings,
    book_id: &str,
    page_idx: u32,
    vlm_profile: &VlmOcrProfile,
    model_override: Option<&str>,
    base_override: Option<&str>,
    api_key: Option<String>,
    uncovered: Vec<crate::pdf_bridge::UncoveredBox>,
    img_bytes: Option<Arc<Vec<u8>>>,
    cancel: CancellationToken,
) -> Option<Vec<DocumentBlock>> {
    let expected = uncovered.len();
    if cancel.is_cancelled() || !selective_crop_count_is_valid(expected) {
        return None;
    }
    if LocalVlmRuntimeManager::external_endpoint_override(vlm_profile, base_override).is_none() {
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
        vlm_profile,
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
        *vlm_profile,
        ep,
        wt.active_model_id,
        api_key,
    ));
    let mut js = JoinSet::new();
    for ub in uncovered {
        let (dc, hc, sc, cc) = (
            Arc::clone(&drv),
            state.http.clone(),
            Arc::clone(&state.local_vlm_sem),
            cancel.clone(),
        );
        let br = state.macos_pdf.as_ref().map(Arc::clone);
        let bytes_c = img_bytes.clone();
        let idc = book_id.to_string();
        js.spawn(async move {
            let jpeg = spawn_blocking(move || {
                if let Some(b) = bytes_c {
                    crate::pdf_bridge::crop_image_region_jpeg(
                        &b,
                        ub.x0,
                        ub.y0,
                        (ub.x1 - ub.x0).max(0.01),
                        (ub.y1 - ub.y0).max(0.01),
                        1024,
                        0.85,
                    )
                    .ok()
                    .map(|(_, _, jpg)| jpg)
                } else {
                    br?.render_region_jpeg(
                        &idc,
                        page_idx,
                        ub.x0,
                        ub.y0,
                        (ub.x1 - ub.x0).max(0.01),
                        (ub.y1 - ub.y0).max(0.01),
                        144,
                        1024,
                        0.85,
                    )
                    .ok()
                    .map(|img| img.bytes)
                }
            })
            .await
            .ok()??;
            let _permit = sc.acquire_owned().await.ok()?;
            let mut rblocks = dc.parse_region_crop(jpeg, &ub.hint, &hc, cc).await.ok()?;
            if rblocks.is_empty() {
                return None;
            }
            let rect = [ub.x0, ub.y0, ub.x1, ub.y1];
            for blk in &mut rblocks {
                (blk.page_idx, blk.bbox) = (page_idx, map_crop_bbox(blk.bbox, rect));
            }
            Some(rblocks)
        });
    }
    let mut results = Vec::with_capacity(expected);
    while let Some(res) = js.join_next().await {
        if cancel.is_cancelled() {
            js.abort_all();
            return None;
        }
        match res {
            Ok(Some(rblocks)) if !rblocks.is_empty() => results.push(Ok(Some(rblocks))),
            _ => {
                js.abort_all();
                return None;
            }
        }
    }
    collect_selective_vlm_crop_blocks(expected, cancel.is_cancelled(), results)
}

/// Layer 2: Apple Vision ANE + in-place vImage ink analysis with optional selective VLM crops.
#[cfg(target_os = "macos")]
#[allow(clippy::too_many_arguments)]
pub(crate) async fn try_vision_ane_fast_path(
    state: &AppState,
    settings: Option<&AppSettings>,
    book_id: &str,
    page_idx: u32,
    tier: ParseTier,
    mode: ParseMode,
    chosen_provider: &str,
    is_pdf: bool,
    img_bytes: Option<Arc<Vec<u8>>>,
    vlm_profile: Option<&VlmOcrProfile>,
    model_override: Option<&str>,
    base_override: Option<&str>,
    api_key: Option<String>,
    cancel: CancellationToken,
) -> Option<ParsedDocument> {
    if matches!(tier, ParseTier::Advanced) || cancel.is_cancelled() {
        return None;
    }
    let _ane_permit = state.vision_ane_sem.acquire().await.ok()?;
    let vision = if is_pdf {
        let (b, id) = (Arc::clone(state.macos_pdf.as_ref()?), book_id.to_string());
        spawn_blocking(move || b.vision_and_ink_pdf_page(&id, page_idx, 120, 1536).ok())
            .await
            .ok()??
    } else {
        let bytes_c = img_bytes.clone()?;
        spawn_blocking(move || crate::pdf_bridge::vision_and_ink_image_bytes(&bytes_c).ok())
            .await
            .ok()??
    };
    if !vision_page_is_zero_loss_safe(&vision, false) {
        return None;
    }
    let mut blocks = Vec::with_capacity(vision.blocks.len() + vision.tables.len());
    for (i, tbl) in vision.tables.into_iter().enumerate() {
        let Ok(bbox) = NormalizedRect::clamped(tbl.x0, tbl.y0, tbl.x1, tbl.y1) else {
            continue;
        };
        let rows: Vec<Vec<(String, u32, u32)>> = tbl
            .rows
            .into_iter()
            .map(|r| {
                r.into_iter()
                    .map(|c| (c.text, c.row_span.max(1), c.col_span.max(1)))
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
        let t = vb.text.trim();
        let Ok(bbox) = NormalizedRect::clamped(vb.x0, vb.y0, vb.x1, vb.y1) else {
            continue;
        };
        if t.is_empty() {
            continue;
        }
        let bt = match vb.kind.as_str() {
            "title" if bbox.y0 < 0.20 => BlockType::DocTitle,
            "title" => BlockType::ParagraphTitle,
            "list_item" => BlockType::List,
            "code" => BlockType::Code,
            _ => BlockType::Text,
        };
        let mut blk = make_block(
            format!("{book_id}-p{page_idx}-b{i}"),
            page_idx,
            bt,
            bbox,
            t.into(),
        );
        blk.level = match bt {
            BlockType::DocTitle => Some(1),
            BlockType::ParagraphTitle => Some(2),
            _ => None,
        };
        blocks.push(blk);
    }
    if !vision.uncovered.is_empty() {
        let (Some(st_cfg), Some(vp)) = (settings, vlm_profile) else {
            return None;
        };
        let extra = dispatch_selective_vlm_crops(
            state,
            st_cfg,
            book_id,
            page_idx,
            vp,
            model_override,
            base_override,
            api_key,
            vision.uncovered,
            (!is_pdf).then_some(img_bytes).flatten(),
            cancel.clone(),
        )
        .await?;
        blocks.extend(extra);
    }
    if cancel.is_cancelled() || blocks.is_empty() {
        return None;
    }
    blocks = split_cjk_indented_paragraphs(blocks);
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vector_grid_fast_path_detects_closed_table_rules_and_rejects_sparse() {
        let sparse = vec![[0.1, 0.1, 0.9, 0.105], [0.1, 0.2, 0.9, 0.205]];
        assert!(extract_closed_vector_grid_rects(&sparse).is_empty());
        let table = vec![
            [0.1, 0.2, 0.9, 0.204],
            [0.1, 0.3, 0.9, 0.304],
            [0.1, 0.4, 0.9, 0.404],
            [0.1, 0.2, 0.104, 0.404],
            [0.5, 0.2, 0.504, 0.404],
            [0.9, 0.2, 0.904, 0.404],
        ];
        let grids = extract_closed_vector_grid_rects(&table);
        assert_eq!(grids.len(), 1);
        assert!((grids[0][0] - 0.1).abs() < 1e-3 && (grids[0][2] - 0.904).abs() < 1e-3);
    }

    #[test]
    fn vision_table_cell_guard_allows_inline_greek_and_rejects_display_math() {
        assert!(vision_table_cell_is_safe("误差 ±0.2%，系数 α=0.5，λ∈[0,1]"));
        assert!(!vision_table_cell_is_safe("∑_{i=1}^n x_i"));
        assert!(!vision_table_cell_is_safe("∫ f(x) dx"));
    }

    #[test]
    fn split_cjk_indented_paragraphs_splits_on_fullwidth_indent() {
        let blk = DocumentBlock {
            id: "p0".into(),
            page_idx: 0,
            index: 0,
            block_type: BlockType::Text,
            bbox: NormalizedRect::new(0.08, 0.10, 0.92, 0.22).unwrap(),
            content_html: None,
            text: "第一段内容到这里结束。\n　　第二段开头缩进两个全角空格。".into(),
            latex: None,
            image_path: None,
            level: None,
            rotation_deg: 0.0,
            spans: Vec::new(),
        };
        let split = split_cjk_indented_paragraphs(vec![blk]);
        assert_eq!(split.len(), 2);
        assert!(split[0].text.contains("第一段"));
        assert!(split[1].text.contains("第二段"));
    }

    fn dummy_block(id: &str) -> DocumentBlock {
        DocumentBlock {
            id: id.into(),
            page_idx: 0,
            index: 0,
            block_type: BlockType::Text,
            bbox: NormalizedRect::new(0.1, 0.1, 0.5, 0.2).unwrap(),
            content_html: None,
            text: id.into(),
            latex: None,
            image_path: None,
            level: None,
            rotation_deg: 0.0,
            spans: Vec::new(),
        }
    }

    #[test]
    fn selective_crop_count_validation_rejects_empty_and_over_limit() {
        assert!(!selective_crop_count_is_valid(0));
        assert!(!selective_crop_count_is_valid(7));
        for n in 1..=6 {
            assert!(selective_crop_count_is_valid(n), "expected {n} to be valid");
        }
    }

    #[test]
    fn collect_selective_vlm_crop_blocks_enforces_zero_loss_contract() {
        assert!(collect_selective_vlm_crop_blocks(0, false, vec![]).is_none());
        assert!(collect_selective_vlm_crop_blocks(
            7,
            false,
            (0..7)
                .map(|i| Ok(Some(vec![dummy_block(&format!("b{i}"))])))
                .collect()
        )
        .is_none());
        assert!(collect_selective_vlm_crop_blocks(
            2,
            false,
            vec![Ok(Some(vec![dummy_block("b0")])), Err(())]
        )
        .is_none());
        assert!(collect_selective_vlm_crop_blocks(
            2,
            false,
            vec![Ok(Some(vec![dummy_block("b0")])), Ok(None)]
        )
        .is_none());
        assert!(collect_selective_vlm_crop_blocks(
            2,
            false,
            vec![Ok(Some(vec![dummy_block("b0")])), Ok(Some(vec![]))]
        )
        .is_none());
        assert!(collect_selective_vlm_crop_blocks(
            2,
            false,
            vec![Ok(Some(vec![dummy_block("b0")]))]
        )
        .is_none());
        assert!(collect_selective_vlm_crop_blocks(
            1,
            true,
            vec![Ok(Some(vec![dummy_block("b0")]))]
        )
        .is_none());

        for n in 1..=6 {
            let results: Vec<_> = (0..n)
                .map(|i| Ok(Some(vec![dummy_block(&format!("c{i}"))])))
                .collect();
            let merged = collect_selective_vlm_crop_blocks(n, false, results)
                .expect("all valid crops must succeed");
            assert_eq!(merged.len(), n);
            assert_eq!(merged[0].id, "c0");
            assert_eq!(merged[n - 1].id, format!("c{}", n - 1));
        }
    }
}

//! Multi-layer PDF/image OCR acceleration:
//! - Layer 1: Born-digital PDF native extraction / hybrid selective-region VLM.
//! - Layer 2: Apple Vision ANE fast-path with zero-loss escalation to Metal VLM.
//! - Layer 3: Single-pass Swift render+crop+JPEG helper.

use std::sync::Arc;
use std::time::Duration;

use folio_core::{
    ensure_local_vlm_ready, expand_user_path, has_visual_table_grid, AppSettings, BlockType,
    BookRecord, DocumentBlock, LocalVlmRuntimeManager, NativeLineRect, NormalizedRect, ParseMode,
    ParseTier, ParsedDocument, ParsedPage, ProviderProtocol, TileRequest, VlmOcrDriver,
    VlmOcrProfile,
};
use tokio_util::sync::CancellationToken;

#[cfg(target_os = "macos")]
use crate::pdf_bridge::{InspectedLine, InspectedPdfPage, VisionOcrPage};

use super::workspace::{build_native_flash_document, ensure_pdf_open, is_two_column_prose_band};
use super::{stop_idle_mineru_for_16gb, AppState};

type Rect = [f32; 4];

fn map_crop_bbox(bbox: NormalizedRect, crop: Rect) -> NormalizedRect {
    let (cw, ch) = ((crop[2] - crop[0]).max(1e-4), (crop[3] - crop[1]).max(1e-4));
    NormalizedRect::clamped(
        crop[0] + bbox.x0 * cw,
        crop[1] + bbox.y0 * ch,
        crop[0] + bbox.x1 * cw,
        crop[1] + bbox.y1 * ch,
    )
    .unwrap_or(bbox)
}

pub(crate) struct PageInspectionBundle {
    #[cfg(target_os = "macos")]
    pub inspected: Option<InspectedPdfPage>,
    pub native_lines: Vec<NativeLineRect>,
}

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
) -> PageInspectionBundle {
    #[cfg(target_os = "macos")]
    let mut inspected = None;
    let mut native_lines = Vec::new();
    if is_pdf && state.pdf_backend.is_available() && ensure_pdf_open(state, book_id).await.is_ok() {
        #[cfg(target_os = "macos")]
        if let Some(ref bridge) = state.macos_pdf {
            let (b, id) = (Arc::clone(bridge), book_id.to_string());
            if let Ok(Ok(ins)) =
                tokio::task::spawn_blocking(move || b.inspect_page(&id, page_idx)).await
            {
                native_lines = ins
                    .lines
                    .iter()
                    .filter_map(|l| to_native_line(&l.text, l.x0, l.y0, l.x1, l.y1))
                    .collect();
                inspected = Some(ins);
            }
        }
        #[cfg(target_os = "macos")]
        let need_fallback = inspected.is_none();
        #[cfg(not(target_os = "macos"))]
        let need_fallback = true;
        if need_fallback {
            let (pdf, id) = (Arc::clone(&state.pdf_backend), book_id.to_string());
            native_lines = tokio::task::spawn_blocking(move || {
                pdf.extract_line_rects(&id, page_idx).unwrap_or_default()
            })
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

fn is_math_char(ch: char, include_greek: bool) -> bool {
    matches!(ch as u32, 0x2200..=0x22FF | 0x2A00..=0x2AFF | 0x1D400..=0x1D7FF)
        || matches!(
            ch,
            '±' | '×' | '÷' | '¬' | '√' | '∑' | '∫' | '∏' | '∂' | '∇' | '∞'
        )
        || (include_greek && matches!(ch as u32, 0x2100..=0x214F | 0x0391..=0x03C9))
}

fn is_any_math_or_greek(ch: char) -> bool {
    is_math_char(ch, true)
}

fn has_valid_unicode_text(lines: &[NativeLineRect]) -> bool {
    let (mut alnum, mut total, mut pua, mut ctrl) = (0usize, 0usize, 0usize, 0usize);
    for ch in lines.iter().flat_map(|l| l.text.chars()) {
        if ch == '\u{FFFD}' {
            return false;
        }
        total += 1;
        if (0xE000..=0xF8FF).contains(&(ch as u32)) {
            pua += 1;
        } else if ch.is_control() && !ch.is_whitespace() {
            ctrl += 1;
        } else if ch.is_alphanumeric() {
            alnum += 1;
        }
    }
    alnum >= 40 && total > 0 && pua * 200 <= total && ctrl * 50 <= total
}

#[inline]
fn rect_norm(a: Rect) -> Option<Rect> {
    let r = [
        a[0].clamp(0.0, 1.0),
        a[1].clamp(0.0, 1.0),
        a[2].clamp(0.0, 1.0),
        a[3].clamp(0.0, 1.0),
    ];
    (r[2] > r[0] && r[3] > r[1]).then_some(r)
}

#[inline]
fn rect_area(r: Rect) -> f32 {
    (r[2] - r[0]).max(0.0) * (r[3] - r[1]).max(0.0)
}

#[inline]
fn rect_pad(r: Rect, px: f32, py: f32) -> Rect {
    [
        (r[0] - px).clamp(0.0, 1.0),
        (r[1] - py).clamp(0.0, 1.0),
        (r[2] + px).clamp(0.0, 1.0),
        (r[3] + py).clamp(0.0, 1.0),
    ]
}

#[inline]
fn rect_ioa(a: Rect, b: Rect) -> f32 {
    let area = rect_area(a);
    if area <= 1e-6 {
        return 0.0;
    }
    let iw = (a[2].min(b[2]) - a[0].max(b[0])).max(0.0);
    let ih = (a[3].min(b[3]) - a[1].max(b[1])).max(0.0);
    (iw * ih) / area
}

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

fn make_block(
    id: String,
    page_idx: u32,
    index: u32,
    block_type: BlockType,
    bbox: NormalizedRect,
    text: String,
    image_path: Option<String>,
) -> DocumentBlock {
    DocumentBlock {
        id,
        page_idx,
        index,
        block_type,
        bbox,
        content_html: None,
        text,
        latex: None,
        image_path,
        level: None,
        rotation_deg: 0.0,
        spans: Vec::new(),
    }
}

fn finish_doc(
    schema: &str,
    book_id: &str,
    tier: ParseTier,
    mode: ParseMode,
    engine_id: &str,
    page_idx: u32,
    blocks: Vec<DocumentBlock>,
) -> Option<(ParsedDocument, Vec<u8>)> {
    if blocks.is_empty() {
        return None;
    }
    let doc = ParsedDocument {
        schema_version: schema.into(),
        doc_id: book_id.into(),
        tier,
        parse_mode: mode,
        engine_id: engine_id.into(),
        pages: vec![ParsedPage {
            page_idx,
            width_pt: None,
            height_pt: None,
            blocks,
        }],
    };
    let raw = serde_json::to_vec(&doc).ok()?;
    Some((doc, raw))
}

#[cfg(target_os = "macos")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ComplexKind {
    Table,
    Formula,
    Image,
}

#[cfg(target_os = "macos")]
fn detect_complex_regions(inspected: &InspectedPdfPage) -> Vec<(ComplexKind, Rect)> {
    let mut out: Vec<(ComplexKind, Rect, usize)> = Vec::new();
    let rules = inspected
        .vector_rule_rects
        .iter()
        .filter_map(|&a| rect_norm(a))
        .filter(|&r| rect_area(r) < 0.40 && !(r[2] - r[0] >= 0.55 && r[3] - r[1] >= 0.45))
        .map(|r| (ComplexKind::Table, r, 1))
        .collect();
    for (k, bbox, count) in merge_items(rules, 0.018, |_, _| true) {
        if count >= 4 || (count >= 3 && bbox[2] - bbox[0] >= 0.12 && bbox[3] - bbox[1] >= 0.03) {
            out.push((k, rect_pad(bbox, 0.010, 0.005), 1));
        }
    }

    let line_rects: Vec<Option<Rect>> = inspected
        .lines
        .iter()
        .map(|l| rect_norm([l.x0, l.y0, l.x1, l.y1]))
        .collect();
    let mut heights: Vec<f32> = line_rects
        .iter()
        .filter_map(|r| r.map(|r| r[3] - r[1]))
        .filter(|&h| h > 0.004)
        .collect();
    heights.sort_by(f32::total_cmp);
    let med_h = heights.get(heights.len() / 2).copied().unwrap_or(0.015);
    let has_math_font = inspected.lines.iter().any(|l| l.has_math_font);

    let mut is_math: Vec<bool> = inspected
        .lines
        .iter()
        .zip(&line_rects)
        .map(|(l, r)| {
            let Some(r) = *r else { return false };
            if out.iter().any(|(_, tr, _)| rect_ioa(r, *tr) >= 0.4) {
                return false;
            }
            let (w, h) = (r[2] - r[0], r[3] - r[1]);
            let strong = l.text.chars().filter(|&c| is_math_char(c, false)).count();
            let any_m = l.text.chars().filter(|&c| is_any_math_or_greek(c)).count();
            let short_eq = l.text.contains('=') && w < 0.44 && l.text.chars().count() <= 48;
            let odd_h = h < med_h * 0.62 || h > med_h * 1.9;
            strong >= 2
                || (has_math_font
                    && (strong >= 1 || (any_m >= 1 && (short_eq || w < 0.42 || odd_h))))
        })
        .collect();

    if is_math.iter().any(|&v| v) {
        for _ in 0..2 {
            let mut hits = Vec::new();
            for (i, (line, r)) in inspected.lines.iter().zip(&line_rects).enumerate() {
                if is_math[i] {
                    continue;
                }
                let Some(r) = *r else { continue };
                let trimmed = line.text.trim();
                let len = trimmed.chars().count();
                let is_eq = trimmed.starts_with('(') && trimmed.ends_with(')') && len <= 6;
                let (max_dy, max_dx) = if is_eq {
                    (0.015, 0.35)
                } else if len <= 18 && r[2] - r[0] < 0.28 {
                    (0.028, 0.08)
                } else {
                    continue;
                };
                if line_rects.iter().enumerate().any(|(j, or)| {
                    is_math[j]
                        && or.is_some_and(|or| {
                            (r[1] - or[3]).max(or[1] - r[3]).max(0.0) <= max_dy
                                && (r[0] - or[2]).max(or[0] - r[2]).max(0.0) <= max_dx
                        })
                }) {
                    hits.push(i);
                }
            }
            for i in hits {
                is_math[i] = true;
            }
        }
        let seeds = line_rects
            .iter()
            .enumerate()
            .filter(|(i, _)| is_math[*i])
            .filter_map(|(_, r)| r.map(|r| (ComplexKind::Formula, r, 1)))
            .collect();
        for (k, bbox, _) in merge_items(seeds, 0.025, |_, _| true) {
            out.push((k, rect_pad(bbox, 0.018, 0.008), 1));
        }
    }

    for &arr in &inspected.image_rects {
        if let Some(r) = rect_norm(arr) {
            if r[2] - r[0] >= 0.04
                && r[3] - r[1] >= 0.04
                && rect_area(r) < 0.65
                && !out.iter().any(|(_, cr, _)| rect_ioa(r, *cr) >= 0.5)
            {
                out.push((ComplexKind::Image, r, 1));
            }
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
    for blk in blocks.iter_mut() {
        if blk.block_type != BlockType::Text || blk.text.chars().count() > 140 {
            continue;
        }
        let b = [blk.bbox.x0, blk.bbox.y0, blk.bbox.x1, blk.bbox.y1];
        let max_fs = lines
            .iter()
            .filter(|l| rect_norm([l.x0, l.y0, l.x1, l.y1]).is_some_and(|r| rect_ioa(r, b) >= 0.5))
            .map(|l| l.font_size)
            .fold(0.0_f32, f32::max);
        if max_fs >= med * 1.48 && blk.index <= 1 {
            (blk.block_type, blk.level) = (BlockType::DocTitle, Some(1));
        } else if max_fs >= med * 1.25 {
            (blk.block_type, blk.level) = (BlockType::ParagraphTitle, Some(2));
        }
    }
}

fn sort_blocks_in_reading_order(blocks: &mut Vec<DocumentBlock>) {
    let to_lines: Vec<NativeLineRect> = blocks
        .iter()
        .map(|b| NativeLineRect {
            text: String::new(),
            bbox: b.bbox,
        })
        .collect();
    let refs: Vec<&NativeLineRect> = to_lines.iter().collect();
    let two_col = is_two_column_prose_band(&refs);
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
        let spans_gutter = blk.bbox.width() >= 0.55 || (blk.bbox.x0 < 0.46 && blk.bbox.x1 > 0.54);
        if spans_gutter {
            flush(&mut band, &mut out);
            out.push(blk);
        } else {
            band.push(blk);
        }
    }
    flush(&mut band, &mut out);
    for (idx, blk) in out.iter_mut().enumerate() {
        blk.index = idx as u32;
    }
    *blocks = out;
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
) -> Option<(ParsedDocument, Vec<u8>)> {
    if book.file_format != "pdf"
        || mode == ParseMode::Ocr
        || matches!(tier, ParseTier::Advanced)
        || !has_valid_unicode_text(&bundle.native_lines)
    {
        return None;
    }
    let inspected = bundle.inspected.as_ref()?;
    let bridge = state.macos_pdf.as_ref()?;
    if inspected.vector_curve_count >= 120
        || inspected
            .image_rects
            .iter()
            .filter_map(|&a| rect_norm(a))
            .any(|r| rect_area(r) >= 0.65)
    {
        return None;
    }

    let complex = detect_complex_regions(inspected);
    let build_promoted = |lines: &[NativeLineRect]| {
        let mut doc = build_native_flash_document(&book.id, page_idx, chosen_provider, lines)?;
        if let Some(page) = doc.pages.first_mut() {
            promote_native_headings(&mut page.blocks, &inspected.lines);
        }
        Some(doc)
    };
    if complex.is_empty() {
        let mut doc = build_promoted(&bundle.native_lines)?;
        doc.schema_version = "folio-native-digital-1.0".into();
        (doc.tier, doc.parse_mode) = (tier, mode);
        let raw = serde_json::to_vec(&doc).ok()?;
        return Some((doc, raw));
    }

    if protocol != ProviderProtocol::LocalVlmOcr {
        return None;
    }
    let vp = vlm_profile?;
    let (vlm_regions, img_regions): (Vec<_>, Vec<_>) = complex
        .into_iter()
        .partition(|(k, _)| *k != ComplexKind::Image);
    let total_vlm_area: f32 = vlm_regions.iter().map(|(_, r)| rect_area(*r)).sum();
    if vlm_regions.is_empty() || vlm_regions.len() > 5 || total_vlm_area > 0.55 {
        return None;
    }

    let prose_lines: Vec<NativeLineRect> = bundle
        .native_lines
        .iter()
        .filter(|l| {
            let lr = [l.bbox.x0, l.bbox.y0, l.bbox.x1, l.bbox.y1];
            !vlm_regions.iter().any(|(_, cr)| rect_ioa(lr, *cr) >= 0.30)
        })
        .cloned()
        .collect();
    let mut blocks = if prose_lines.is_empty() {
        Vec::new()
    } else {
        build_promoted(&prose_lines)
            .and_then(|mut doc| Some(std::mem::take(&mut doc.pages.first_mut()?.blocks)))
            .unwrap_or_default()
    };

    if LocalVlmRuntimeManager::external_endpoint_override(vp, base_override).is_none() {
        let running = {
            let mut mgr = state.local_vlm.lock().await;
            mgr.set_network_policy(
                settings.service_hub.offline_lock,
                state.http.subprocess_proxy_env(),
            );
            mgr.is_running()
        };
        if !running {
            stop_idle_mineru_for_16gb(state).await;
        }
    }
    let model_dir = expand_user_path(&settings.service_hub.model_dir);
    let (endpoint, weights, _vlm_guard) = ensure_local_vlm_ready(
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
        endpoint,
        weights.active_model_id,
        api_key,
    ));

    let mut join_set = tokio::task::JoinSet::new();
    for (kind, rect) in vlm_regions {
        let (bridge_c, drv_c, http_c, sem_c, book_id_c, cancel_c) = (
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
        join_set.spawn(async move {
            let rendered = tokio::task::spawn_blocking(move || {
                bridge_c.render_region_jpeg(
                    &book_id_c,
                    page_idx,
                    rect[0],
                    rect[1],
                    rect[2] - rect[0],
                    rect[3] - rect[1],
                    144,
                    1024,
                    0.85,
                )
            })
            .await
            .ok()?
            .ok()?;
            let _permit = sem_c.acquire_owned().await.ok()?;
            let mut rblocks = drv_c
                .parse_region_crop(rendered.bytes, hint, &http_c, cancel_c)
                .await
                .ok()?;
            if rblocks.is_empty() {
                return None;
            }
            for blk in &mut rblocks {
                blk.page_idx = page_idx;
                blk.bbox = map_crop_bbox(blk.bbox, rect);
            }
            Some(rblocks)
        });
    }

    let prose_norm: Vec<String> = blocks
        .iter()
        .map(|b| {
            b.text
                .to_ascii_lowercase()
                .chars()
                .filter(|c| c.is_alphanumeric() || c.is_whitespace())
                .collect()
        })
        .collect();
    while let Some(res) = join_set.join_next().await {
        let Ok(Some(region_blocks)) = res else {
            return None;
        };
        for blk in region_blocks {
            if blk.block_type != BlockType::Text || !is_duplicate_text_block(&blk.text, &prose_norm)
            {
                blocks.push(blk);
            }
        }
    }

    for (img_idx, (_, rect)) in img_regions.into_iter().enumerate() {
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
        if let Ok(Ok(tile)) = tokio::task::spawn_blocking(move || pdf.render_tile(&req)).await {
            let rel = format!("images/hybrid_p{page_idx}_img{img_idx}.png");
            let target = state.asset_root.join(&book.id).join(&rel);
            if target
                .parent()
                .is_some_and(|p| std::fs::create_dir_all(p).is_ok())
                && tokio::fs::write(&target, &tile.png_bytes).await.is_ok()
            {
                blocks.push(make_block(
                    format!("{}-p{page_idx}-img{img_idx}", book.id),
                    page_idx,
                    0,
                    BlockType::Image,
                    bbox,
                    String::new(),
                    Some(rel),
                ));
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
fn vision_page_is_zero_loss_safe(vision: &VisionOcrPage) -> bool {
    // RecognizeDocumentsRequest reports ~0.50 avg on clean CJK/code lines and ~0.24 on snake_case.
    let (min_avg, min_line) = if vision.used_documents_api {
        (0.48, 0.20)
    } else {
        (0.85, 0.60)
    };
    if vision.tables_count > 0
        || vision.blocks.is_empty()
        || vision.avg_conf < min_avg
        || vision.min_conf < min_line
    {
        return false;
    }
    let mut cjk_chars = 0usize;
    for ch in vision.blocks.iter().flat_map(|b| b.text.chars()) {
        if is_any_math_or_greek(ch) {
            return false;
        }
        if matches!(ch as u32, 0x4E00..=0x9FFF | 0x3400..=0x4DBF) {
            cjk_chars += 1;
        }
    }
    if cjk_chars > 120 && vision.blocks.len() > 8 {
        return false;
    }
    if !vision.used_documents_api {
        if vision.blocks.len() > 25 {
            return false;
        }
        let lines: Vec<NativeLineRect> = vision
            .blocks
            .iter()
            .filter_map(|b| to_native_line(&b.text, b.x0, b.y0, b.x1, b.y1))
            .collect();
        let refs: Vec<&NativeLineRect> = lines.iter().collect();
        if is_two_column_prose_band(&refs) {
            return false;
        }
    }
    true
}

/// Layer 2: Apple Vision ANE fast-path with zero-loss escalation back to Metal VLM.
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
) -> Option<(ParsedDocument, Vec<u8>)> {
    if matches!(tier, ParseTier::Advanced) || state.macos_pdf.is_none() {
        return None;
    }
    let check_bytes = Arc::clone(&img_bytes);
    if tokio::task::spawn_blocking(move || has_visual_table_grid(&check_bytes))
        .await
        .unwrap_or(true)
    {
        return None;
    }
    let vision = tokio::task::spawn_blocking(move || {
        crate::pdf_bridge::vision_ocr_image_bytes(&img_bytes).ok()
    })
    .await
    .ok()??;
    if !vision_page_is_zero_loss_safe(&vision) {
        return None;
    }
    let blocks: Vec<DocumentBlock> = vision
        .blocks
        .into_iter()
        .enumerate()
        .filter_map(|(idx, vb)| {
            let text = vb.text.trim();
            if text.is_empty() {
                return None;
            }
            let mut bbox = NormalizedRect::clamped(vb.x0, vb.y0, vb.x1, vb.y1).ok()?;
            if let Some(crop) = pre_cropped {
                bbox = map_crop_bbox(bbox, crop);
            }
            Some(make_block(
                format!("{book_id}-p{page_idx}-b{idx}"),
                page_idx,
                idx as u32,
                BlockType::Text,
                bbox,
                text.into(),
                None,
            ))
        })
        .collect();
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

        // Born-digital academic paper with table + equation must isolate tight complex regions.
        let p1 = cases.join("01_en_two_col_academic.pdf");
        assert_eq!(bridge.open_document("01", &p1).unwrap(), 1);
        let r1 = detect_complex_regions(&bridge.inspect_page("01", 0).unwrap());
        assert!(r1.iter().any(|(k, _)| *k == ComplexKind::Table));
        assert!(r1.iter().any(|(k, _)| *k == ComplexKind::Formula));
        bridge.close_document("01");

        // Clean bilingual born-digital PDF must stay pure Layer 1A (zero VLM regions).
        let p2 = cases.join("02_zh_en_bilingual.pdf");
        assert_eq!(bridge.open_document("02", &p2).unwrap(), 1);
        let r2 = detect_complex_regions(&bridge.inspect_page("02", 0).unwrap());
        assert!(
            r2.is_empty(),
            "clean bilingual page should need zero VLM crops: {r2:?}"
        );
        bridge.close_document("02");

        // Bordered table & boxed-equation raster images must trip the fast visual-grid gate.
        assert!(has_visual_table_grid(
            &std::fs::read(cases.join("06_img_math_block.png")).unwrap()
        ));
        assert!(has_visual_table_grid(
            &std::fs::read(cases.join("07_img_table_grid.png")).unwrap()
        ));
        assert!(is_math_char('∑', true));
        assert!(is_math_char('α', true));
        assert!(!is_math_char('α', false));
    }
}

use std::fs;
use std::path::PathBuf;

use folio_core::{
    parse_docvortex_middle_json, parse_mineru_profile_stages, BlockType, InlineSpan, ParseTier,
    ParsedDocument,
};
use serde_json::Value;

const MODES: [(&str, &str, ParseTier); 3] = [
    ("mineru_4_5_3_flash", "mineru_flash", ParseTier::Flash),
    (
        "mineru_4_5_3_basic_auto",
        "mineru_basic_auto",
        ParseTier::Medium,
    ),
    (
        "mineru_4_5_3_basic_ocr",
        "mineru_basic_ocr",
        ParseTier::Medium,
    ),
];

const CASE_IDS: [&str; 10] = [
    "01_en_two_col_academic",
    "02_zh_en_bilingual",
    "03_scanned_en_zh_raster",
    "04_multipage_reading_order",
    "05_img_clean_printed",
    "06_img_math_block",
    "07_img_table_grid",
    "08_img_bilingual_para",
    "09_img_rotated_90",
    "10_img_low_contrast_small",
];

fn ocr_cases_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tests/ocr_cases")
}

fn load_gt(case_id: &str) -> Value {
    let path = ocr_cases_dir().join("gt").join(format!("{case_id}.json"));
    let raw = fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("failed to read GT {}: {e}", path.display()));
    serde_json::from_str(&raw)
        .unwrap_or_else(|e| panic!("failed to parse GT {}: {e}", path.display()))
}

fn load_and_parse_golden(mode_dir: &str, engine_id: &str, case_id: &str) -> ParsedDocument {
    let path = ocr_cases_dir()
        .join("golden")
        .join(mode_dir)
        .join(format!("{case_id}.json"));
    let bytes =
        fs::read(&path).unwrap_or_else(|e| panic!("failed to read golden {}: {e}", path.display()));
    parse_docvortex_middle_json(case_id, engine_id, &bytes).unwrap_or_else(|e| {
        panic!("parse_docvortex_middle_json failed for {mode_dir}/{case_id}: {e}")
    })
}

fn collapse_ws_lower(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut prev_space = false;
    for ch in input.chars().flat_map(char::to_lowercase) {
        if ch.is_whitespace() {
            if !prev_space && !out.is_empty() {
                out.push(' ');
                prev_space = true;
            }
        } else {
            out.push(ch);
            prev_space = false;
        }
    }
    if out.ends_with(' ') {
        out.pop();
    }
    out
}

fn collect_doc_text(doc: &ParsedDocument) -> String {
    let mut parts = Vec::new();
    for page in &doc.pages {
        for block in &page.blocks {
            if !block.text.is_empty() {
                parts.push(block.text.as_str());
            }
            if let Some(html) = &block.content_html {
                parts.push(html.as_str());
            }
        }
    }
    parts.join(" ")
}

fn collect_table_html(doc: &ParsedDocument) -> Vec<String> {
    doc.pages
        .iter()
        .flat_map(|p| p.blocks.iter())
        .filter(|b| matches!(b.block_type, BlockType::Table | BlockType::TableBody))
        .filter_map(|b| b.content_html.clone())
        .filter(|h| h.to_ascii_lowercase().contains("<table"))
        .collect()
}

#[test]
fn parses_all_30_mineru_453_golden_outputs_and_validates_invariants() {
    let mut verified_runs = 0usize;

    for (mode_dir, engine_id, expected_tier) in MODES {
        for case_id in CASE_IDS {
            let gt = load_gt(case_id);
            let gt_pages = gt["pages"]
                .as_u64()
                .unwrap_or_else(|| panic!("GT {case_id} missing numeric pages"))
                as usize;

            let doc = load_and_parse_golden(mode_dir, engine_id, case_id);

            assert_eq!(
                doc.schema_version, "docvortex.middle 2.0",
                "{mode_dir}/{case_id}"
            );
            assert_eq!(doc.doc_id, case_id, "{mode_dir}/{case_id}");
            assert_eq!(doc.engine_id, engine_id, "{mode_dir}/{case_id}");
            assert_eq!(doc.tier, expected_tier, "{mode_dir}/{case_id}");
            assert_eq!(
                doc.pages.len(),
                gt_pages,
                "page count mismatch for {mode_dir}/{case_id}"
            );

            for (idx, page) in doc.pages.iter().enumerate() {
                assert_eq!(
                    page.page_idx as usize, idx,
                    "unexpected page_idx in {mode_dir}/{case_id}"
                );
                assert!(
                    !page.blocks.is_empty(),
                    "empty blocks on page {idx} in {mode_dir}/{case_id}"
                );

                for block in &page.blocks {
                    let b = block.bbox;
                    assert!(
                        b.x0.is_finite()
                            && b.y0.is_finite()
                            && b.x1.is_finite()
                            && b.y1.is_finite(),
                        "non-finite bbox in {mode_dir}/{case_id} p{idx} blk{}: {b:?}",
                        block.index
                    );
                    assert!(
                        (0.0..=1.0).contains(&b.x0)
                            && (0.0..=1.0).contains(&b.y0)
                            && (0.0..=1.0).contains(&b.x1)
                            && (0.0..=1.0).contains(&b.y1),
                        "out-of-range bbox in {mode_dir}/{case_id} p{idx} blk{}: {b:?}",
                        block.index
                    );
                    assert!(
                        b.x1 > b.x0 && b.y1 > b.y0,
                        "degenerate bbox in {mode_dir}/{case_id} p{idx} blk{}: {b:?}",
                        block.index
                    );
                    assert!(
                        block.rotation_deg.is_finite(),
                        "non-finite rotation_deg in {mode_dir}/{case_id} p{idx} blk{}",
                        block.index
                    );
                }
            }
            verified_runs += 1;
        }
    }

    assert_eq!(verified_runs, 30);
}

#[test]
fn basic_auto_extracts_key_terms_and_html_table_cells() {
    let table_cases = [
        "01_en_two_col_academic",
        "03_scanned_en_zh_raster",
        "04_multipage_reading_order",
        "07_img_table_grid",
    ];

    for case_id in table_cases {
        let gt = load_gt(case_id);
        let doc = load_and_parse_golden("mineru_4_5_3_basic_auto", "mineru_basic_auto", case_id);

        let full_text = collapse_ws_lower(&collect_doc_text(&doc));
        let key_terms = gt["expected_key_terms"]
            .as_array()
            .unwrap_or_else(|| panic!("GT {case_id} missing expected_key_terms"));
        for term_val in key_terms {
            let term = term_val.as_str().expect("key term must be string");
            let needle = collapse_ws_lower(term);
            assert!(
                full_text.contains(&needle),
                "missing key term {term:?} in basic_auto/{case_id}"
            );
        }

        let tables = collect_table_html(&doc);
        assert!(
            !tables.is_empty(),
            "expected HTML table block in basic_auto/{case_id}"
        );
        let combined_html = collapse_ws_lower(&tables.join(" "));
        assert!(
            combined_html.contains("<td"),
            "expected <td> cells in basic_auto/{case_id}: {combined_html}"
        );

        let expected_rows = gt["expected_table_cells"]
            .as_array()
            .unwrap_or_else(|| panic!("GT {case_id} missing expected_table_cells"));
        for row in expected_rows {
            for cell_val in row.as_array().expect("table row must be array") {
                let cell = cell_val.as_str().expect("table cell must be string");
                let cell_norm = collapse_ws_lower(cell);
                assert!(
                    combined_html.contains(&cell_norm),
                    "missing table cell {cell:?} in basic_auto/{case_id}"
                );
            }
        }
    }

    // Verify ascending reading order across the 3-page handout.
    let multipage = load_and_parse_golden(
        "mineru_4_5_3_basic_auto",
        "mineru_basic_auto",
        "04_multipage_reading_order",
    );
    let gt04 = load_gt("04_multipage_reading_order");
    let ordered_text = collapse_ws_lower(&collect_doc_text(&multipage));
    let mut prev_pos = 0usize;
    for marker in gt04["expected_reading_order"]
        .as_array()
        .expect("expected_reading_order array")
    {
        let needle = collapse_ws_lower(marker.as_str().expect("marker string"));
        let found = ordered_text[prev_pos..].find(&needle).unwrap_or_else(|| {
            panic!("reading order marker {marker:?} not found after offset {prev_pos}")
        });
        prev_pos += found + needle.len();
    }
}

#[test]
fn handles_real_mineru_edge_cases_without_panic() {
    // 1. Real 「。」 false-positive inline equation in 02_zh_en_bilingual.
    for (mode_dir, engine_id) in [
        ("mineru_4_5_3_basic_auto", "mineru_basic_auto"),
        ("mineru_4_5_3_basic_ocr", "mineru_basic_ocr"),
    ] {
        let doc = load_and_parse_golden(mode_dir, engine_id, "02_zh_en_bilingual");
        let inline_eqs: Vec<&str> = doc
            .pages
            .iter()
            .flat_map(|p| p.blocks.iter())
            .flat_map(|b| b.spans.iter())
            .filter_map(|span| match span {
                InlineSpan::EquationInline { content } => Some(content.as_str()),
                _ => None,
            })
            .collect();
        assert!(
            inline_eqs.iter().any(|eq| eq.contains("\\Gamma")),
            "expected real false-positive \\Gamma inline equation in {mode_dir}/02_zh_en_bilingual, got {inline_eqs:?}"
        );
    }

    // 2. HTML tables both with <tbody> (basic_auto native PDF) and without <tbody> (LynxTSR & basic_ocr).
    let auto_01 = load_and_parse_golden(
        "mineru_4_5_3_basic_auto",
        "mineru_basic_auto",
        "01_en_two_col_academic",
    );
    let auto_01_html = collect_table_html(&auto_01).join(" ");
    assert!(
        auto_01_html.contains("<tbody>"),
        "expected <tbody> in basic_auto/01"
    );

    for (mode_dir, engine_id, case_id) in [
        (
            "mineru_4_5_3_basic_auto",
            "mineru_basic_auto",
            "03_scanned_en_zh_raster",
        ),
        (
            "mineru_4_5_3_basic_auto",
            "mineru_basic_auto",
            "07_img_table_grid",
        ),
        (
            "mineru_4_5_3_basic_ocr",
            "mineru_basic_ocr",
            "01_en_two_col_academic",
        ),
        (
            "mineru_4_5_3_basic_ocr",
            "mineru_basic_ocr",
            "07_img_table_grid",
        ),
    ] {
        let doc = load_and_parse_golden(mode_dir, engine_id, case_id);
        let html = collect_table_html(&doc).join(" ");
        assert!(
            html.contains("<table") && html.contains("<td") && !html.contains("<tbody>"),
            "expected <tbody>-less HTML table in {mode_dir}/{case_id}, got: {html}"
        );
    }

    // 3. Equation blocks: flash keeps image_path with empty LaTeX; basic modes populate LaTeX.
    let flash_06 = load_and_parse_golden("mineru_4_5_3_flash", "mineru_flash", "06_img_math_block");
    let flash_eqs: Vec<_> = flash_06.pages[0]
        .blocks
        .iter()
        .filter(|b| b.block_type == BlockType::Equation)
        .collect();
    assert_eq!(flash_eqs.len(), 4);
    for eq in flash_eqs {
        assert!(
            eq.image_path.is_some(),
            "flash equation must preserve image_path"
        );
        assert!(
            eq.latex.as_deref().unwrap_or("").is_empty(),
            "flash equation should have empty latex"
        );
    }

    for (mode_dir, engine_id) in [
        ("mineru_4_5_3_basic_auto", "mineru_basic_auto"),
        ("mineru_4_5_3_basic_ocr", "mineru_basic_ocr"),
    ] {
        let doc = load_and_parse_golden(mode_dir, engine_id, "06_img_math_block");
        let eqs: Vec<_> = doc.pages[0]
            .blocks
            .iter()
            .filter(|b| b.block_type == BlockType::Equation)
            .collect();
        assert_eq!(eqs.len(), 4, "{mode_dir}/06 equation count");
        for eq in eqs {
            assert!(
                !eq.latex.as_deref().unwrap_or("").trim().is_empty(),
                "expected non-empty latex in {mode_dir}/06"
            );
        }
    }

    // 4. Rotated (90 deg) and low-contrast JPEG stress fixtures keep all GT key terms.
    for case_id in ["09_img_rotated_90", "10_img_low_contrast_small"] {
        let gt = load_gt(case_id);
        let terms = gt["expected_key_terms"]
            .as_array()
            .expect("expected_key_terms array");
        for (mode_dir, engine_id, _) in MODES {
            let doc = load_and_parse_golden(mode_dir, engine_id, case_id);
            let text = collapse_ws_lower(&collect_doc_text(&doc));
            for term_val in terms {
                let term = term_val.as_str().expect("term string");
                assert!(
                    text.contains(&collapse_ws_lower(term)),
                    "missing {term:?} in {mode_dir}/{case_id}"
                );
            }
        }
    }
}

#[test]
fn parses_real_mineru_453_profile_stages_log() {
    let path = ocr_cases_dir()
        .join("golden")
        .join("sample_profile_stages.log");
    let raw = fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("failed to read {}: {e}", path.display()));

    let stages = parse_mineru_profile_stages(&raw);
    assert_eq!(
        stages.len(),
        16,
        "expected 15 MinerU stage lines + 1 model_list infer summary, got {}: {stages:?}",
        stages.len()
    );

    for timing in &stages {
        assert!(!timing.stage.is_empty());
        assert!(
            timing.duration_ms.is_finite() && timing.duration_ms > 0.0,
            "expected positive finite duration for {}, got {}",
            timing.stage,
            timing.duration_ms
        );
    }

    let find_ms = |name: &str| -> f64 {
        stages
            .iter()
            .find(|s| s.stage == name)
            .unwrap_or_else(|| panic!("missing stage {name} in {stages:?}"))
            .duration_ms
    };

    assert!((find_ms("pdf.prepare") - 16.312).abs() < 1e-3);
    assert!((find_ms("pdf.layout") - 1_053.663).abs() < 1e-3);
    assert!((find_ms("model.initialize") - 28_140.970).abs() < 1e-3);
    assert!((find_ms("pdf.formulas") - 28_831.569).abs() < 1e-3);
    assert!((find_ms("model_list_infer") - 30_617.949).abs() < 1e-3);
}

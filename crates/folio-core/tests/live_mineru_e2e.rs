//! Live end-to-end integration test against a running local `mineru-api` HTTP server.
//!
//! Environment variables:
//! - `MINERU_LIVE_URL`: Base URL ending in `/v1` (default: `http://127.0.0.1:8000/v1`)
//! - `MINERU_LIVE_API_KEY`: Optional Bearer API key for `mineru-api`
//! - `MINERU_LIVE_TIERS`: Comma-separated tiers to test (default: `flash,basic`; e.g. `standard`)
//! - `MINERU_LIVE_CASES`: Optional comma-separated case IDs overriding defaults
//!
//! Run:
//! ```bash
//! MINERU_LIVE_URL=http://127.0.0.1:8000/v1 \
//!   cargo test -p folio-core --test live_mineru_e2e -- --ignored --nocapture
//! ```

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::time::{Duration, Instant};

use folio_core::{
    hybrid_retrieve, persist_parsed_document, repair_parsed_document_ocr_text, BlockType,
    BookRecord, DbHandle, HttpClient, MinerUV1Driver, OcrRequest, ParseMode, ParseTier,
    ParsedDocument,
};
use serde_json::Value;
use tokio_util::sync::CancellationToken;

const ALL_CASES: [&str; 10] = [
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

const SIMPLE_STANDARD_CASES: [&str; 2] = ["05_img_clean_printed", "08_img_bilingual_para"];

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

fn guess_mime(path: &std::path::Path) -> &'static str {
    match path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .as_deref()
    {
        Some("pdf") => "application/pdf",
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("webp") => "image/webp",
        _ => "application/octet-stream",
    }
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

fn validate_doc_invariants(doc: &ParsedDocument, expected_pages: usize, label: &str) {
    assert_eq!(
        doc.pages.len(),
        expected_pages,
        "page count mismatch for {label}"
    );
    for (idx, page) in doc.pages.iter().enumerate() {
        assert!(
            !page.blocks.is_empty(),
            "empty blocks on page {idx} for {label}"
        );
        for blk in &page.blocks {
            let b = blk.bbox;
            assert!(
                b.x0.is_finite() && b.y0.is_finite() && b.x1.is_finite() && b.y1.is_finite(),
                "non-finite bbox in {label}: {b:?}"
            );
            assert!(
                (0.0..=1.0).contains(&b.x0)
                    && (0.0..=1.0).contains(&b.y0)
                    && (0.0..=1.0).contains(&b.x1)
                    && (0.0..=1.0).contains(&b.y1),
                "out-of-range bbox in {label}: {b:?}"
            );
            assert!(
                b.x1 > b.x0 && b.y1 > b.y0,
                "degenerate bbox in {label}: {b:?}"
            );
        }
    }
}

fn build_request(
    case_id: &str,
    tier: ParseTier,
    page_range: Option<String>,
) -> (OcrRequest, Value) {
    let gt = load_gt(case_id);
    let rel_input = gt["input"]
        .as_str()
        .unwrap_or_else(|| panic!("GT {case_id} missing input path"));
    let input_path = ocr_cases_dir().join(rel_input);
    let file_bytes = fs::read(&input_path)
        .unwrap_or_else(|e| panic!("failed to read input {}: {e}", input_path.display()));
    let file_name = input_path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("input.pdf")
        .to_string();
    let mime_type = guess_mime(&input_path).to_string();

    let req = OcrRequest {
        doc_id: format!("live-{}-{case_id}", tier.as_str()),
        file_name,
        file_bytes: Arc::new(file_bytes),
        mime_type,
        tier,
        parse_mode: ParseMode::Auto,
        page_range,
        dpi: None,
        model_override: None,
        version_override: None,
    };
    (req, gt)
}

#[tokio::test]
#[ignore]
async fn live_mineru_http_v1_tasks_and_fts5_e2e() {
    let live_url =
        std::env::var("MINERU_LIVE_URL").unwrap_or_else(|_| "http://127.0.0.1:8000/v1".to_string());
    let api_key = std::env::var("MINERU_LIVE_API_KEY")
        .ok()
        .filter(|s| !s.trim().is_empty());
    let tiers_raw =
        std::env::var("MINERU_LIVE_TIERS").unwrap_or_else(|_| "flash,basic".to_string());
    let tiers: Vec<ParseTier> = tiers_raw
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|raw| {
            ParseTier::from_mineru_wire(raw)
                .unwrap_or_else(|| panic!("invalid MINERU_LIVE_TIERS entry: {raw}"))
        })
        .collect();
    assert!(!tiers.is_empty(), "MINERU_LIVE_TIERS must not be empty");

    let custom_cases: Option<Vec<String>> = std::env::var("MINERU_LIVE_CASES")
        .ok()
        .map(|raw| {
            raw.split(',')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .collect::<Vec<_>>()
        })
        .filter(|v| !v.is_empty());

    // Keep offline_lock ON to prove loopback mineru-api works under strict offline mode.
    let http = HttpClient::new(Arc::new(AtomicBool::new(true))).unwrap();
    let health_url = format!("{}/health", live_url.trim_end_matches('/'));
    let health_resp = http
        .get(&health_url)
        .await
        .unwrap_or_else(|e| panic!("mineru-api health check failed at {health_url}: {e}"));
    assert!(
        health_resp.status().is_success(),
        "mineru-api unhealthy: HTTP {}",
        health_resp.status().as_u16()
    );

    let mut driver = MinerUV1Driver::local(&live_url, api_key);
    driver.timeout = Duration::from_secs(300);

    let db = DbHandle::open_in_memory().unwrap();

    for tier in &tiers {
        let cases: Vec<String> = match &custom_cases {
            Some(list) => list.clone(),
            None if matches!(tier, ParseTier::Standard | ParseTier::Advanced) => {
                SIMPLE_STANDARD_CASES
                    .iter()
                    .map(|s| (*s).to_string())
                    .collect()
            }
            None => ALL_CASES.iter().map(|s| (*s).to_string()).collect(),
        };

        for case_id in &cases {
            let (req, gt) = build_request(case_id, *tier, None);
            let doc_id = req.doc_id.clone();
            let gt_pages = gt["pages"].as_u64().unwrap() as usize;

            let started = Instant::now();
            let (mut doc, extracted) = driver
                .parse_with_assets(req, &http, CancellationToken::new())
                .await
                .unwrap_or_else(|e| {
                    panic!("MinerUV1Driver failed for {}/{case_id}: {e}", tier.as_str())
                });
            let elapsed_ms = started.elapsed().as_secs_f64() * 1_000.0;

            repair_parsed_document_ocr_text(&mut doc);
            let label = format!("{}/{case_id}", tier.as_str());
            validate_doc_invariants(&doc, gt_pages, &label);

            if *tier == ParseTier::Flash && case_id == "06_img_math_block" {
                let eqs: Vec<_> = doc.pages[0]
                    .blocks
                    .iter()
                    .filter(|b| b.block_type == BlockType::Equation)
                    .collect();
                assert!(!eqs.is_empty(), "flash/06 must emit equation blocks");
                for eq in eqs {
                    assert!(
                        eq.image_path.is_some(),
                        "flash/06 equation must keep image_path"
                    );
                }
            }

            // Persist into SQLite + FTS5 and verify retrieval.
            db.upsert_book(BookRecord {
                id: doc_id.clone(),
                title: label.clone(),
                authors_json: "[]".into(),
                file_path: format!("/tmp/{case_id}"),
                file_sha256: folio_core::sha256_hex(doc_id.as_bytes()),
                file_format: "pdf".into(),
                page_count: doc.pages.len() as u32,
                last_page_idx: 0,
                parse_tier: doc.tier.as_str().to_string(),
                parse_mode: "auto".into(),
                engine_id: Some(doc.engine_id.clone()),
                added_at: 1,
                updated_at: 1,
            })
            .await
            .unwrap();
            let stored = persist_parsed_document(&db, &doc, &extracted.middle_json)
                .await
                .unwrap();
            assert!(stored > 0, "expected persisted blocks for {label}");

            if let Some(first_term) = gt["expected_key_terms"]
                .as_array()
                .and_then(|arr| arr.iter().find_map(|v| v.as_str()))
            {
                let hits = hybrid_retrieve(&db, Some(doc_id.clone()), first_term, None, 5)
                    .await
                    .unwrap();
                assert!(
                    !hits.is_empty(),
                    "FTS5 hybrid_retrieve missed key term {first_term:?} for {label}"
                );
            }

            println!(
                "[LIVE-E2E] tier={} case={} pages={} blocks={} elapsed_ms={:.1}",
                tier.as_str(),
                case_id,
                doc.pages.len(),
                stored,
                elapsed_ms
            );
        }
    }

    // Verify `--pages 2` slice on 04_multipage_reading_order.pdf whenever flash or basic is tested.
    let slice_tier = if tiers.contains(&ParseTier::Basic) {
        Some(ParseTier::Basic)
    } else if tiers.contains(&ParseTier::Flash) {
        Some(ParseTier::Flash)
    } else {
        None
    };

    if let Some(tier) = slice_tier {
        let (mut req, _) = build_request("04_multipage_reading_order", tier, Some("2".into()));
        req.doc_id = format!("live-{}-04-page2", tier.as_str());
        let doc_id = req.doc_id.clone();

        let (mut doc, extracted) = driver
            .parse_with_assets(req, &http, CancellationToken::new())
            .await
            .expect("page_range=2 slice failed");
        repair_parsed_document_ocr_text(&mut doc);
        validate_doc_invariants(&doc, 1, "04_page_range_2");

        let text = collect_doc_text(&doc);
        assert!(
            text.contains("MULTIPAGE-MARKER-P2"),
            "page_range=2 output missing MULTIPAGE-MARKER-P2: {text}"
        );
        assert!(
            !text.contains("MULTIPAGE-MARKER-P1") && !text.contains("MULTIPAGE-MARKER-P3"),
            "page_range=2 leaked out-of-range pages: {text}"
        );

        db.upsert_book(BookRecord {
            id: doc_id.clone(),
            title: "04 page 2 slice".into(),
            authors_json: "[]".into(),
            file_path: "/tmp/04.pdf".into(),
            file_sha256: folio_core::sha256_hex(doc_id.as_bytes()),
            file_format: "pdf".into(),
            page_count: 1,
            last_page_idx: 0,
            parse_tier: doc.tier.as_str().to_string(),
            parse_mode: "auto".into(),
            engine_id: Some(doc.engine_id.clone()),
            added_at: 1,
            updated_at: 1,
        })
        .await
        .unwrap();
        persist_parsed_document(&db, &doc, &extracted.middle_json)
            .await
            .unwrap();
        let hits = hybrid_retrieve(&db, Some(doc_id), "MULTIPAGE-MARKER-P2", None, 5)
            .await
            .unwrap();
        assert!(
            !hits.is_empty(),
            "FTS5 hybrid_retrieve missed MULTIPAGE-MARKER-P2"
        );
        println!(
            "[LIVE-E2E] tier={} case=04_multipage_reading_order(pages=2) OK",
            tier.as_str()
        );
    }
}

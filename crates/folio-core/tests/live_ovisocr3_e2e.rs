//! Live end-to-end integration test exercising `LocalVlmRuntimeManager` + `VlmOcrDriver`
//! (`OvisOCR 3.0`) + SQLite WAL/FTS5 on the 6 real image cases in `tests/ocr_cases/inputs/`.
//!
//! Model directory defaults to `~/Library/Application Support/com.folio-mac.app/models`
//! (or `FOLIO_MODEL_DIR` env override). Never reads or touches `~/.cache/huggingface/hub`.
//!
//! Run:
//! ```bash
//! cargo test -p folio-core --test live_ovisocr3_e2e -- --ignored --nocapture
//! ```

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::time::{Duration, Instant};

use folio_core::{
    default_folio_model_dir, ensure_local_vlm_ready, expand_user_path, hybrid_retrieve,
    persist_parsed_document, BookRecord, DbHandle, DocumentParser, HttpClient,
    LocalVlmRuntimeManager, OcrRequest, ParseMode, ParseTier, ParsedDocument, VlmOcrDriver,
    OVIS_OCR3_PROFILE,
};
use serde_json::Value;
use tokio_util::sync::CancellationToken;

const IMAGE_CASES: [&str; 6] = [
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

fn guess_mime(path: &Path) -> &'static str {
    match path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .as_deref()
    {
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("webp") => "image/webp",
        _ => "application/octet-stream",
    }
}

fn validate_doc_invariants(doc: &ParsedDocument, label: &str) {
    assert_eq!(doc.pages.len(), 1, "expected 1 page for {label}");
    let page = &doc.pages[0];
    assert!(!page.blocks.is_empty(), "empty blocks for {label}");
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
        if page.blocks.len() > 1 {
            let is_placeholder = (b.x0 - 0.05).abs() < 1e-4
                && (b.y0 - 0.05).abs() < 1e-4
                && (b.x1 - 0.95).abs() < 1e-4
                && (b.y1 - 0.95).abs() < 1e-4;
            assert!(
                !is_placeholder,
                "placeholder bbox [0.05,0.05,0.95,0.95] leaked in {label}: {b:?}"
            );
        }
        assert!(
            blk.image_path.is_none(),
            "VlmOcrDriver must never emit dangling image_path in {label}: {:?}",
            blk.image_path
        );
    }
}

#[tokio::test]
#[ignore]
async fn live_ovisocr3_local_metal_images_and_fts5_e2e() {
    let model_dir = std::env::var("FOLIO_MODEL_DIR")
        .ok()
        .map(|s| expand_user_path(s.trim()))
        .unwrap_or_else(default_folio_model_dir);

    // Keep offline_lock ON to prove managed loopback llama-server runs 100% offline.
    let http = HttpClient::new(Arc::new(AtomicBool::new(true))).unwrap();
    let manager = Arc::new(tokio::sync::Mutex::new(LocalVlmRuntimeManager::new()));
    let requested_model = std::env::var("OVIS_MODEL_ID")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "OvisOCR3-Q4_K_M".to_string());

    let t_start = Instant::now();
    let (base_url, weights, _ready_guard) = ensure_local_vlm_ready(
        &manager,
        &OVIS_OCR3_PROFILE,
        Some(&requested_model),
        None,
        &model_dir,
        &http,
        Duration::from_secs(90),
        CancellationToken::new(),
    )
    .await
    .unwrap_or_else(|e| {
        panic!(
            "ensure_local_vlm_ready failed (model_dir={}): {e}",
            model_dir.display()
        )
    });
    let active_model = weights.active_model_id;
    let cold_ms = t_start.elapsed().as_secs_f64() * 1_000.0;
    println!("[LIVE-OVISOCR3] ready at {base_url} model={active_model} cold_ms={cold_ms:.1}");

    let driver = VlmOcrDriver::local_endpoint(OVIS_OCR3_PROFILE, &base_url, &active_model, None);
    let db = DbHandle::open_in_memory().unwrap();

    let run_result: Result<(), String> = async {
        for case_id in IMAGE_CASES {
            let gt = load_gt(case_id);
            let rel_input = gt["input"]
                .as_str()
                .ok_or_else(|| format!("GT {case_id} missing input"))?;
            let input_path = ocr_cases_dir().join(rel_input);
            let bytes = fs::read(&input_path)
                .map_err(|e| format!("failed to read {}: {e}", input_path.display()))?;
            let file_name = input_path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("page.png")
                .to_string();

            let req = OcrRequest {
                doc_id: format!("live-ovis-{case_id}"),
                file_name,
                file_bytes: Arc::new(bytes),
                mime_type: guess_mime(&input_path).to_string(),
                tier: ParseTier::Standard,
                parse_mode: ParseMode::Ocr,
                page_range: None,
                dpi: None,
                model_override: Some(active_model.clone()),
                version_override: None,
            };

            let _guard = { manager.lock().await.acquire_in_flight() };
            let t0 = Instant::now();
            let doc = driver
                .parse(req, &http, CancellationToken::new())
                .await
                .map_err(|e| format!("VlmOcrDriver failed on {case_id}: {e}"))?;
            let elapsed_ms = t0.elapsed().as_secs_f64() * 1_000.0;

            validate_doc_invariants(&doc, case_id);

            let doc_id = doc.doc_id.clone();
            db.upsert_book(BookRecord {
                id: doc_id.clone(),
                title: format!("OvisOCR 3.0 {case_id}"),
                authors_json: "[]".into(),
                file_path: input_path.display().to_string(),
                file_sha256: folio_core::sha256_hex(doc_id.as_bytes()),
                file_format: "png".into(),
                page_count: 1,
                last_page_idx: 0,
                parse_tier: doc.tier.as_str().to_string(),
                parse_mode: "ocr".into(),
                engine_id: Some(doc.engine_id.clone()),
                added_at: 1,
                updated_at: 1,
            })
            .await
            .map_err(|e| e.to_string())?;
            let raw_snapshot = serde_json::to_vec(&doc).map_err(|e| e.to_string())?;
            let stored = persist_parsed_document(&db, &doc, &raw_snapshot)
                .await
                .map_err(|e| e.to_string())?;
            assert!(stored > 0, "expected persisted blocks for {case_id}");

            if let Some(first_term) = gt["expected_key_terms"]
                .as_array()
                .and_then(|arr| arr.iter().find_map(|v| v.as_str()))
            {
                let hits = hybrid_retrieve(&db, Some(doc_id.clone()), first_term, None, 5)
                    .await
                    .map_err(|e| e.to_string())?;
                assert!(
                    !hits.is_empty(),
                    "FTS5 hybrid_retrieve missed key term {first_term:?} for {case_id}"
                );
            }

            println!("[LIVE-OVISOCR3] case={case_id} blocks={stored} elapsed_ms={elapsed_ms:.1}");
        }
        Ok(())
    }
    .await;

    manager.lock().await.stop().await;
    run_result.unwrap();
}

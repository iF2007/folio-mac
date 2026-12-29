//! Background parse worker: dynamically sized to `OVIS_OCR3_PROFILE.default_parallel`
//! gated by per-engine semaphores (`mineru_local = 1`, `ovis_ocr3 = default_parallel`),
//! overlapping CPU CoreGraphics JPEG rendering with concurrent Metal VLM slots, plus 15s
//! idle VLM unloader.

use std::sync::Arc;
use std::time::Duration;

use folio_core::{
    enqueue_flash_then_refine, inspect_local_runtime_for_mirror, load_or_create_engine_config,
    normalize_tier_for_engine, sync_mineru_packs, ParseTier,
};
use tauri::{AppHandle, Emitter, Manager};

use crate::commands::workspace::reparse_page_inner;
use crate::commands::{apply_runtime_settings, load_app_settings, start_mineru_and_wait, AppState};

#[derive(Clone, serde::Serialize)]
struct ParseJobEvent {
    book_id: String,
    page_idx: Option<u32>,
    status: String,
    error: Option<String>,
}

fn emit_job(app: &AppHandle, book_id: String, page_idx: u32, status: &str, error: Option<String>) {
    let _ = app.emit(
        "parse-job-updated",
        ParseJobEvent {
            book_id,
            page_idx: Some(page_idx),
            status: status.into(),
            error,
        },
    );
}

pub async fn bootstrap_runtime(app: AppHandle) {
    let state = app.state::<AppState>();
    if let Ok(settings) = load_app_settings(&state).await {
        apply_runtime_settings(&state, &settings).await;
    }
    let books = match state.db_handle().await {
        Ok(db) => db.list_books().await.unwrap_or_default(),
        Err(_) => Vec::new(),
    };
    insert_book_paths(&state, &books);

    let (mineru_app, idle_app) = (app.clone(), app.clone());
    tokio::spawn(async move { auto_start_mineru_if_ready(&mineru_app).await });
    tokio::spawn(async move { run_vlm_idle_unloader(idle_app).await });

    tokio::join!(
        restore_mcp_config(&app),
        refresh_library_runtime_with_books(&app, books)
    );
    let worker_count = (folio_core::OVIS_OCR3_PROFILE.default_parallel as usize).max(2);
    for _ in 1..worker_count {
        let worker_app = app.clone();
        tokio::spawn(async move { run_parse_worker(worker_app).await });
    }
    run_parse_worker(app).await;
}

async fn run_vlm_idle_unloader(app: AppHandle) {
    let mut tick = tokio::time::interval(Duration::from_secs(15));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        tick.tick().await;
        let state = app.state::<AppState>();
        let idle = load_app_settings(&state)
            .await
            .map(|s| u64::from(s.service_hub.memory_budget.vlm_idle_unload_secs))
            .unwrap_or(folio_core::DEFAULT_VLM_IDLE_UNLOAD_SECS);
        if state.local_vlm.lock().await.stop_if_idle(idle).await {
            tracing::info!(idle, "本地 VLM OCR 进程空闲超时，已自动卸载释放统一内存");
        }
    }
}

fn insert_book_paths(state: &AppState, books: &[folio_core::BookRecord]) {
    let mut paths = state.book_paths.lock().unwrap_or_else(|e| e.into_inner());
    for book in books {
        paths.insert(book.id.clone(), std::path::PathBuf::from(&book.file_path));
    }
}

fn should_auto_start_local_mineru(s: &folio_core::AppSettings) -> bool {
    s.setup.auto_start_mineru
        && s.setup.mineru_choice != folio_core::MinerUSetupChoice::Later
        && s.service_hub.routes.iter().any(|r| {
            r.capability == folio_core::CapabilityId::Ocr
                && r.enabled
                && r.provider_id.as_deref() == Some("mineru_local")
        })
}

async fn auto_start_mineru_if_ready(app: &AppHandle) {
    let state = app.state::<AppState>();
    let Ok(s) = load_app_settings(&state).await else {
        return;
    };
    if !should_auto_start_local_mineru(&s) {
        return;
    }
    let model_dir = folio_core::expand_user_path(&s.service_hub.model_dir);
    let (data_dir, mineru_models, sync) = (
        state.data_dir.clone(),
        state.mineru_models_root.clone(),
        Arc::clone(&state.pack_sync),
    );
    let (tier, pack, mirror) = (
        s.service_hub.default_parse_tier,
        s.setup.pack_choice,
        s.service_hub.pypi_mirror,
    );
    let ready = tokio::task::spawn_blocking(move || {
        let engine = load_or_create_engine_config(&data_dir).unwrap_or_default();
        let _g = sync.lock().unwrap_or_else(|e| e.into_inner());
        let _ = sync_mineru_packs(&mineru_models, &model_dir);
        inspect_local_runtime_for_mirror(&model_dir, &engine, tier, pack, mirror, false)
            .runtime_ready
    })
    .await
    .unwrap_or(false);
    if ready {
        if let Ok(latest) = load_app_settings(&state).await {
            if should_auto_start_local_mineru(&latest) && !state.mineru.lock().await.is_running() {
                apply_runtime_settings(&state, &latest).await;
                if let Err(err) =
                    start_mineru_and_wait(&state, Duration::from_secs(120), "MinerU 健康检查未通过")
                        .await
                {
                    tracing::warn!(error = %err, "启动时未能自动拉起 MinerU");
                }
            }
        }
    }
}

pub async fn refresh_library_runtime(app: &AppHandle) {
    let state = app.state::<AppState>();
    if let Ok(db) = state.db_handle().await {
        if let Ok(books) = db.list_books().await {
            insert_book_paths(&state, &books);
            refresh_library_runtime_with_books(app, books).await;
        }
    }
}

async fn refresh_library_runtime_with_books(app: &AppHandle, books: Vec<folio_core::BookRecord>) {
    let state = app.state::<AppState>();
    let Ok(db) = state.db_handle().await else {
        return;
    };
    let settings = load_app_settings(&state).await.ok();
    let raw_tier = settings
        .as_ref()
        .map(|s| s.service_hub.default_parse_tier)
        .unwrap_or(ParseTier::Standard);
    let ocr = settings
        .as_ref()
        .and_then(|s| {
            s.service_hub
                .routes
                .iter()
                .find(|r| r.capability == folio_core::CapabilityId::Ocr)
                .and_then(|r| r.provider_id.clone())
        })
        .unwrap_or_else(|| "mineru_local".into());
    let tier = normalize_tier_for_engine(&ocr, raw_tier);

    for mut book in books {
        if book.file_format == "pdf" && state.pdf_backend.is_available() {
            let (pdf, id, path) = (
                Arc::clone(&state.pdf_backend),
                book.id.clone(),
                std::path::PathBuf::from(&book.file_path),
            );
            if let Ok(Ok(n)) =
                tokio::task::spawn_blocking(move || pdf.open_document(&id, &path)).await
            {
                if n > 0 && book.page_count != n {
                    book.page_count = n;
                    let _ = db.upsert_book(book.clone()).await;
                }
            }
        }
        if book.file_format == "epub" {
            let _ = crate::commands::workspace::ensure_epub_indexed(&state, &book).await;
            continue;
        }
        if !matches!(
            book.file_format.as_str(),
            "pdf" | "png" | "jpg" | "jpeg" | "webp"
        ) {
            continue;
        }
        let indexed = db
            .list_indexed_pages(book.id.clone())
            .await
            .unwrap_or_default();
        let pages = book.page_count.max(1);
        if (0..pages).any(|p| !indexed.contains(&p)) {
            let vis = [book.last_page_idx.min(pages.saturating_sub(1))];
            enqueue_flash_then_refine(&state.scheduler, &book.id, pages, &vis, tier, &ocr);
        }
    }
}

async fn restore_mcp_config(app: &AppHandle) {
    let state = app.state::<AppState>();
    let Ok(db) = state.db_handle().await else {
        return;
    };
    let Ok(Some(raw)) = db
        .get_setting(crate::commands::MCP_CONFIG_DB_KEY.into())
        .await
    else {
        return;
    };
    let Ok(cfg) = serde_json::from_str::<folio_core::McpServerConfig>(&raw) else {
        return;
    };
    if !folio_core::is_loopback_bind_addr(&cfg.bind_addr) {
        return;
    }
    let enforced = folio_core::McpServerConfig {
        read_only: true,
        ..cfg
    };
    if enforced.enabled {
        if let Ok(h) = folio_core::start_mcp_http_server(db, enforced.clone()).await {
            *state.mcp_server.lock().await = Some(h);
        }
    }
    *state.mcp_config.lock().unwrap_or_else(|e| e.into_inner()) = enforced;
}

async fn run_parse_worker(app: AppHandle) {
    loop {
        let state = app.state::<AppState>();
        let lease = state.scheduler.claim_next_leased().await;
        if lease.cancel_token.is_cancelled() {
            lease.release();
            continue;
        }
        let (book_id, page_idx, tier, engine_id) = (
            lease.snapshot.book_id.clone(),
            lease.snapshot.page_idx.unwrap_or(0),
            lease.snapshot.tier.unwrap_or(ParseTier::Flash),
            lease.snapshot.engine_id.clone(),
        );
        let _permit = match engine_id.as_str() {
            "mineru_local" => state.mineru_sem.acquire().await.ok(),
            id if folio_core::vlm_ocr_profile(id).is_some() => {
                state.local_vlm_sem.acquire().await.ok()
            }
            _ => None,
        };
        match reparse_page_inner(
            &state,
            book_id.clone(),
            page_idx,
            tier,
            None,
            Some(engine_id),
            lease.cancel_token.clone(),
            false,
        )
        .await
        {
            Ok(_) => {
                emit_job(&app, book_id, page_idx, "completed", None);
                lease.mark_completed();
            }
            Err(_) if lease.cancel_token.is_cancelled() => {
                emit_job(&app, book_id, page_idx, "canceled", None);
                lease.release();
            }
            Err(err) => {
                emit_job(&app, book_id, page_idx, "failed", Some(err.clone()));
                lease.mark_failed(err);
            }
        }
    }
}

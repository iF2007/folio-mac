//! Background parse worker: claim scheduler jobs and run page-level OCR/reflow.

use std::sync::Arc;
use std::time::Duration;

use folio_core::{
    check_mineru_health_endpoint, enqueue_flash_then_refine, inspect_local_runtime_for_mirror,
    list_mineru_tiers_endpoint, load_or_create_engine_config, sync_mineru_packs, ParseTier,
};
use tauri::{AppHandle, Emitter, Manager};

use crate::commands::workspace::reparse_page_inner;
use crate::commands::{
    apply_runtime_settings, compute_effective_mineru_ceiling, load_app_settings,
    restart_mineru_and_wait, start_mineru_and_wait, AppState,
};

#[derive(Clone, serde::Serialize)]
struct ParseJobEvent {
    book_id: String,
    page_idx: Option<u32>,
    status: String,
    error: Option<String>,
}

pub async fn bootstrap_runtime(app: AppHandle) {
    let state = app.state::<AppState>();
    if let Ok(settings) = load_app_settings(&state).await {
        apply_runtime_settings(&state, &settings).await;
    }

    // Fetch library books once and populate `book_paths` immediately so `folio://tile`
    // never returns 404 while MinerU startup, MCP restore, or library scanning runs (B2/L3).
    let initial_books = match state.db_handle().await {
        Ok(db) => db.list_books().await.unwrap_or_default(),
        Err(_) => Vec::new(),
    };
    insert_book_paths(&state, &initial_books);

    let mineru_app = app.clone();
    tokio::spawn(async move {
        auto_start_mineru_if_ready(&mineru_app).await;
    });

    tokio::join!(
        restore_mcp_config(&app),
        refresh_library_runtime_with_books(&app, initial_books)
    );
    run_parse_worker(app).await;
}

fn insert_book_paths(state: &AppState, books: &[folio_core::BookRecord]) {
    let mut paths = state.book_paths.lock().unwrap_or_else(|e| e.into_inner());
    for book in books {
        paths.insert(book.id.clone(), std::path::PathBuf::from(&book.file_path));
    }
}

fn should_auto_start_local_mineru(settings: &folio_core::AppSettings) -> bool {
    if !settings.setup.auto_start_mineru
        || settings.setup.mineru_choice == folio_core::MinerUSetupChoice::Later
    {
        return false;
    }
    settings.service_hub.routes.iter().any(|route| {
        route.capability == folio_core::CapabilityId::Ocr
            && route.enabled
            && route.provider_id.as_deref() == Some("mineru_local")
    })
}

async fn auto_start_mineru_if_ready(app: &AppHandle) {
    let state = app.state::<AppState>();
    let Ok(settings) = load_app_settings(&state).await else {
        return;
    };
    if !should_auto_start_local_mineru(&settings) {
        return;
    }

    let model_dir = folio_core::expand_user_path(&settings.service_hub.model_dir);
    let data_dir = state.data_dir.clone();
    let mineru_models = state.mineru_models_root.clone();
    let pack_sync = Arc::clone(&state.pack_sync);
    let default_tier = settings.service_hub.default_parse_tier;
    let pack_choice = settings.setup.pack_choice;
    let pypi_mirror = settings.service_hub.pypi_mirror;

    let runtime_ready = tokio::task::spawn_blocking(move || {
        let engine = load_or_create_engine_config(&data_dir).unwrap_or_default();
        {
            let _sync = pack_sync.lock().unwrap_or_else(|e| e.into_inner());
            let _ = sync_mineru_packs(&mineru_models, &model_dir);
        }
        inspect_local_runtime_for_mirror(
            &model_dir,
            &engine,
            default_tier,
            pack_choice,
            pypi_mirror,
            false,
        )
        .runtime_ready
    })
    .await
    .unwrap_or(false);

    if !runtime_ready {
        return;
    }

    // Re-read fresh settings after the blocking probe so user edits during startup
    // are never overwritten by a stale pre-probe snapshot (M3).
    let Ok(latest) = load_app_settings(&state).await else {
        return;
    };
    if !should_auto_start_local_mineru(&latest) {
        return;
    }

    if let Err(err) = ensure_mineru_ready(&state).await {
        tracing::warn!(error = %err, "启动时未能自动拉起 MinerU");
    }
}

pub async fn refresh_library_runtime(app: &AppHandle) {
    let state = app.state::<AppState>();
    let Ok(db) = state.db_handle().await else {
        return;
    };
    let Ok(books) = db.list_books().await else {
        return;
    };
    insert_book_paths(&state, &books);
    refresh_library_runtime_with_books(app, books).await;
}

async fn refresh_library_runtime_with_books(app: &AppHandle, books: Vec<folio_core::BookRecord>) {
    let state = app.state::<AppState>();
    let Ok(db) = state.db_handle().await else {
        return;
    };

    let settings = load_app_settings(&state).await.ok();
    let default_tier = settings
        .as_ref()
        .map(|s| s.service_hub.default_parse_tier)
        .unwrap_or(ParseTier::Standard);
    let ocr_provider = settings
        .as_ref()
        .and_then(|s| {
            s.service_hub
                .routes
                .iter()
                .find(|r| r.capability == folio_core::CapabilityId::Ocr)
                .and_then(|r| r.provider_id.clone())
        })
        .unwrap_or_else(|| "mineru_local".to_string());

    for mut book in books {
        if book.file_format == "pdf" && state.pdf_backend.is_available() {
            let pdf_backend = Arc::clone(&state.pdf_backend);
            let doc_id = book.id.clone();
            let path = std::path::PathBuf::from(&book.file_path);
            if let Ok(Ok(count)) =
                tokio::task::spawn_blocking(move || pdf_backend.open_document(&doc_id, &path)).await
            {
                if count > 0 && book.page_count != count {
                    book.page_count = count;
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
        let page_count = book.page_count.max(1);
        let mut missing_page = false;
        for page in 0..page_count {
            if !indexed.contains(&page) {
                missing_page = true;
                break;
            }
        }
        if !missing_page {
            continue;
        }
        let visible = [book.last_page_idx.min(page_count.saturating_sub(1))];
        enqueue_flash_then_refine(
            &state.scheduler,
            &book.id,
            page_count,
            &visible,
            default_tier,
            &ocr_provider,
        );
    }
}

async fn restore_mcp_config(app: &AppHandle) {
    let state = app.state::<AppState>();
    let Ok(db) = state.db_handle().await else {
        return;
    };
    let Ok(Some(raw)) = db
        .get_setting(crate::commands::MCP_CONFIG_DB_KEY.to_string())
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
        if let Ok(handle) = folio_core::start_mcp_http_server(db, enforced.clone()).await {
            *state.mcp_server.lock().await = Some(handle);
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
        let book_id = lease.snapshot.book_id.clone();
        let page_idx = lease.snapshot.page_idx.unwrap_or(0);
        let tier = lease.snapshot.tier.unwrap_or(ParseTier::Flash);
        let engine_id = lease.snapshot.engine_id.clone();

        if engine_id == "mineru_local" {
            if let Err(err) = ensure_mineru_ready(&state).await {
                let _ = app.emit(
                    "parse-job-updated",
                    ParseJobEvent {
                        book_id: book_id.clone(),
                        page_idx: Some(page_idx),
                        status: "failed".into(),
                        error: Some(err.clone()),
                    },
                );
                lease.mark_failed(err);
                continue;
            }
        }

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
                let _ = app.emit(
                    "parse-job-updated",
                    ParseJobEvent {
                        book_id,
                        page_idx: Some(page_idx),
                        status: "completed".into(),
                        error: None,
                    },
                );
                lease.mark_completed();
            }
            Err(_) if lease.cancel_token.is_cancelled() => {
                let _ = app.emit(
                    "parse-job-updated",
                    ParseJobEvent {
                        book_id,
                        page_idx: Some(page_idx),
                        status: "canceled".into(),
                        error: None,
                    },
                );
                lease.release();
            }
            Err(err) => {
                let _ = app.emit(
                    "parse-job-updated",
                    ParseJobEvent {
                        book_id,
                        page_idx: Some(page_idx),
                        status: "failed".into(),
                        error: Some(err.clone()),
                    },
                );
                lease.mark_failed(err);
            }
        }
    }
}

async fn ensure_mineru_ready(state: &AppState) -> Result<(), String> {
    let settings = load_app_settings(state).await.ok();
    let needed = if let Some(ref s) = settings {
        let (ceiling, _, _, _) =
            compute_effective_mineru_ceiling(state, s, s.service_hub.default_parse_tier).await;
        s.service_hub
            .default_parse_tier
            .min(ceiling)
            .mineru_tier()
            .to_string()
    } else {
        "standard".to_string()
    };

    let base_url = state.mineru_base_url();
    let health = check_mineru_health_endpoint(&state.http, &base_url).await;
    let is_running = { state.mineru.lock().await.is_running() };
    if health.reachable && is_running {
        let tiers = list_mineru_tiers_endpoint(&state.http, &base_url).await;
        // Flash is enough to index and search. Higher tiers fall back in reparse
        // when the running server does not advertise them.
        if needed == "flash"
            || tiers.iter().any(|tier| tier == &needed)
            || tiers.iter().any(|tier| tier == "flash")
        {
            return Ok(());
        }
        if let Some(ref s) = settings {
            apply_runtime_settings(state, s).await;
        }
        return restart_mineru_and_wait(
            state,
            None,
            Duration::from_secs(120),
            "MinerU 健康检查未通过",
        )
        .await
        .map(|_| ());
    }

    if let Some(ref s) = settings {
        apply_runtime_settings(state, s).await;
    }
    start_mineru_and_wait(state, Duration::from_secs(120), "MinerU 健康检查未通过")
        .await
        .map(|_| ())
}

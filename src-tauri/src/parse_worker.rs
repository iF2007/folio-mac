//! Background parse worker: claim scheduler jobs and run page-level OCR/reflow.

use folio_core::{enqueue_flash_then_refine, ParseTier};
use tauri::{AppHandle, Emitter, Manager};

use crate::commands::workspace::reparse_page_inner;
use crate::commands::{load_app_settings, AppState};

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
        crate::commands::apply_runtime_settings(&state, &settings).await;
    }
    restore_mcp_config(&app).await;
    auto_start_mineru_if_ready(&app).await;
    refresh_library_runtime(&app).await;
    run_parse_worker(app).await;
}

async fn auto_start_mineru_if_ready(app: &AppHandle) {
    let state = app.state::<AppState>();
    let Ok(settings) = load_app_settings(&state).await else {
        return;
    };
    if !settings.setup.auto_start_mineru {
        return;
    }
    if settings.setup.mineru_choice == folio_core::MinerUSetupChoice::Later {
        return;
    }
    let ocr_local = settings.service_hub.routes.iter().any(|route| {
        route.capability == folio_core::CapabilityId::Ocr
            && route.enabled
            && route.provider_id.as_deref() == Some("mineru_local")
    });
    if !ocr_local {
        return;
    }
    let model_dir = folio_core::expand_user_path(&settings.service_hub.model_dir);
    let engine = folio_core::load_or_create_engine_config(&state.data_dir).unwrap_or_default();
    {
        let _sync = state.pack_sync.lock().unwrap_or_else(|e| e.into_inner());
        let _ = folio_core::sync_mineru_packs(&folio_core::mineru_models_dir(), &model_dir);
    }
    let status = folio_core::inspect_local_runtime_with_sync(
        &model_dir,
        &engine,
        settings.service_hub.default_parse_tier,
        settings.setup.pack_choice,
        false,
    );
    if !status.runtime_ready {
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
    {
        let mut paths = state.book_paths.lock().unwrap_or_else(|e| e.into_inner());
        paths.clear();
        for book in &books {
            paths.insert(book.id.clone(), std::path::PathBuf::from(&book.file_path));
        }
    }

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
            if let Ok(count) = state
                .pdf_backend
                .open_document(&book.id, std::path::Path::new(&book.file_path))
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
    let needed = load_app_settings(state)
        .await
        .ok()
        .map(|s| s.service_hub.default_parse_tier.mineru_tier().to_string())
        .unwrap_or_else(|| "standard".to_string());
    {
        let mut mgr = state.mineru.lock().await;
        let health = mgr.check_health(&state.http).await;
        if health.reachable && mgr.is_running() {
            let tiers = mgr.list_tiers(&state.http).await;
            // Flash is enough to index and search. Higher tiers fall back in reparse
            // when the running server does not advertise them.
            if needed == "flash"
                || tiers.iter().any(|tier| tier == &needed)
                || tiers.iter().any(|tier| tier == "flash")
            {
                return Ok(());
            }
            mgr.stop().await;
        }
    }
    let mut mgr = state.mineru.lock().await;
    crate::commands::start_mineru_and_wait(
        state,
        &mut mgr,
        std::time::Duration::from_secs(120),
        "MinerU 健康检查未通过",
    )
    .await
    .map(|_| ())
}

//! Background parse worker sized to `recommended_vlm_parallel + 2`.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use folio_core::providers::local_server::detected_host_memory_mb;
use folio_core::*;
use tauri::{AppHandle, Emitter, Manager};

use crate::commands::workspace::*;
use crate::commands::*;

#[derive(Clone, serde::Serialize)]
struct ParseJobEvent {
    book_id: String,
    page_idx: Option<u32>,
    status: String,
    error: Option<String>,
}

fn ocr_provider(s: &AppSettings) -> Option<&str> {
    find_enabled_route(s, CapabilityId::Ocr).and_then(|r| r.provider_id.as_deref())
}

fn auto_start_ok(s: &AppSettings) -> bool {
    s.setup.auto_start_mineru
        && s.setup.mineru_choice != MinerUSetupChoice::Later
        && ocr_provider(s) == Some("mineru_local")
}

pub async fn bootstrap_runtime(app: AppHandle) {
    let _ = std::thread::Builder::new()
        .name("vision-warmup".into())
        .spawn(crate::pdf_bridge::vision_warmup);
    let st = app.state::<AppState>();
    if let Ok(s) = load_app_settings_cached(&st).await {
        apply_runtime_settings(&st, &s).await;
    }
    let books = match st.db_handle().await {
        Ok(db) => db.list_books().await.unwrap_or_default(),
        Err(_) => Vec::new(),
    };
    {
        let mut p = lock_unpoison(&st.book_paths);
        books.iter().for_each(|b| {
            p.insert(b.id.clone(), PathBuf::from(&b.file_path));
        });
    }
    tokio::spawn(auto_start_mineru_if_ready(app.clone()));
    tokio::spawn(run_vlm_idle_unloader(app.clone()));
    tokio::join!(restore_mcp(&app), refresh_books(&app, books));
    let workers = (recommended_vlm_parallel(detected_host_memory_mb()).max(2) as usize) + 2;
    for _ in 1..workers {
        tokio::spawn(run_parse_worker(app.clone()));
    }
    run_parse_worker(app).await;
}

async fn run_vlm_idle_unloader(app: AppHandle) {
    let mut tick = tokio::time::interval(Duration::from_secs(15));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        tick.tick().await;
        let st = app.state::<AppState>();
        let idle = load_app_settings_cached(&st)
            .await
            .map(|s| u64::from(s.service_hub.memory_budget.vlm_idle_unload_secs))
            .unwrap_or(DEFAULT_VLM_IDLE_UNLOAD_SECS);
        if st.local_vlm.lock().await.stop_if_idle(idle).await {
            tracing::info!(idle, "本地 VLM OCR 空闲超时，已卸载释放统一内存");
        }
    }
}

async fn auto_start_mineru_if_ready(app: AppHandle) {
    let st = app.state::<AppState>();
    let Ok(s) = load_app_settings_cached(&st).await else {
        return;
    };
    if !auto_start_ok(&s) {
        return;
    }
    let (eng, md, mm, sync) = (
        cached_engine_config(&st),
        expand_user_path(&s.service_hub.model_dir),
        st.mineru_models_root.clone(),
        Arc::clone(&st.pack_sync),
    );
    let (tier, pack, mir) = (
        s.service_hub.default_parse_tier,
        s.setup.pack_choice,
        s.service_hub.pypi_mirror,
    );
    let ready = tokio::task::spawn_blocking(move || {
        let _g = lock_unpoison(&sync);
        let _ = sync_mineru_packs(&mm, &md);
        inspect_local_runtime_for_mirror(&md, &eng, tier, pack, mir, false).runtime_ready
    })
    .await
    .unwrap_or(false);
    if !ready {
        return;
    }
    if let Ok(latest) = load_app_settings_cached(&st).await {
        if auto_start_ok(&latest) && !st.mineru.lock().await.is_running() {
            apply_runtime_settings(&st, &latest).await;
            if let Err(e) =
                start_mineru_and_wait(&st, Duration::from_secs(120), "MinerU 健康检查未通过").await
            {
                tracing::warn!(error = %e, "启动时未能自动拉起 MinerU");
            }
        }
    }
}

pub async fn refresh_library_runtime(app: &AppHandle) {
    let st = app.state::<AppState>();
    if let Ok(db) = st.db_handle().await {
        if let Ok(books) = db.list_books().await {
            {
                let mut p = lock_unpoison(&st.book_paths);
                books.iter().for_each(|b| {
                    p.insert(b.id.clone(), PathBuf::from(&b.file_path));
                });
            }
            refresh_books(app, books).await;
        }
    }
}

async fn refresh_books(app: &AppHandle, books: Vec<BookRecord>) {
    let st = app.state::<AppState>();
    let Ok(db) = st.db_handle().await else { return };
    let settings = load_app_settings_cached(&st).await.ok();
    let ocr = settings.as_ref().and_then(ocr_provider).map(str::to_string);
    let tier = ocr.as_deref().map(|eng| {
        normalize_tier_for_engine(
            eng,
            settings
                .as_ref()
                .map(|s| s.service_hub.default_parse_tier)
                .unwrap_or(ParseTier::Standard),
        )
    });
    // Never eagerly open PDFs here; `folio://` opener and `ensure_pdf_open` open them lazily.
    for b in books {
        if b.file_format == "epub" {
            let _ = ensure_epub_indexed(&st, &b).await;
            continue;
        }
        let (Some(ocr), Some(tier)) = (ocr.as_deref(), tier) else {
            continue;
        };
        if !matches!(
            b.file_format.as_str(),
            "pdf" | "png" | "jpg" | "jpeg" | "webp"
        ) {
            continue;
        }
        let idx = db
            .list_indexed_pages(b.id.clone())
            .await
            .unwrap_or_default();
        let pages = b.page_count.max(1);
        if (0..pages).any(|p| !idx.contains(&p)) {
            let vis = [b.last_page_idx.min(pages.saturating_sub(1))];
            enqueue_pages_smart(
                &st.scheduler,
                &b.id,
                pages,
                &vis,
                tier,
                ocr,
                b.file_format == "pdf",
            );
        }
    }
}

async fn restore_mcp(app: &AppHandle) {
    let st = app.state::<AppState>();
    let Ok(db) = st.db_handle().await else { return };
    let Ok(Some(raw)) = db.get_setting(MCP_CONFIG_DB_KEY.into()).await else {
        return;
    };
    let Ok(cfg) = serde_json::from_str::<McpServerConfig>(&raw) else {
        return;
    };
    if !is_loopback_bind_addr(&cfg.bind_addr) {
        return;
    }
    let enforced = McpServerConfig {
        read_only: true,
        ..cfg
    };
    if enforced.enabled {
        if let Ok(h) = start_mcp_http_server(db, enforced.clone()).await {
            *st.mcp_server.lock().await = Some(h);
        }
    }
    *lock_unpoison(&st.mcp_config) = enforced;
}

fn finish_lease(app: &AppHandle, l: JobLease, book_id: &str, status: &str, err: Option<String>) {
    let _ = app.emit(
        "parse-job-updated",
        ParseJobEvent {
            book_id: book_id.into(),
            page_idx: Some(l.snapshot.page_idx.unwrap_or(0)),
            status: status.into(),
            error: err.clone(),
        },
    );
    match (status, err) {
        ("completed", _) => {
            l.mark_completed();
        }
        ("failed", Some(e)) => {
            l.mark_failed(e);
        }
        _ => {
            l.release();
        }
    }
}

async fn run_mineru_batch(
    app: &AppHandle,
    st: &AppState,
    first: JobLease,
    extra: Vec<JobLease>,
    book_id: &str,
    tier: ParseTier,
) {
    let mut leases = Vec::with_capacity(1 + extra.len());
    leases.push(first);
    leases.extend(extra);
    let pages: Vec<u32> = leases.iter().filter_map(|l| l.snapshot.page_idx).collect();
    let cancel = leases[0].cancel_token.clone();
    let res = reparse_mineru_batch_inner(st, book_id.into(), &pages, tier, cancel.clone()).await;
    for l in leases {
        let (status, err) = match &res {
            Ok(done) if done.contains(&l.snapshot.page_idx.unwrap_or(0)) => ("completed", None),
            Ok(_) => ("failed", Some("批量解析未返回该页结果。".into())),
            Err(_) if cancel.is_cancelled() => ("canceled", None),
            Err(e) => ("failed", Some(e.clone())),
        };
        finish_lease(app, l, book_id, status, err);
    }
}

async fn run_parse_worker(app: AppHandle) {
    loop {
        let st = app.state::<AppState>();
        let lease = st.scheduler.claim_next_leased().await;
        if lease.cancel_token.is_cancelled() {
            lease.release();
            continue;
        }
        let (bid, pidx, tier, eng, prio) = (
            lease.snapshot.book_id.clone(),
            lease.snapshot.page_idx.unwrap_or(0),
            lease.snapshot.tier.unwrap_or(ParseTier::Flash),
            lease.snapshot.engine_id.clone(),
            lease.snapshot.priority,
        );
        let is_mineru = eng == "mineru_local";
        let _permit = if is_mineru {
            st.mineru_sem.acquire().await.ok()
        } else {
            None
        };
        if is_mineru && prio != JobPriority::P1VisiblePage {
            let win = cached_engine_config(&st).mineru.processing_window_size;
            let max_extra = (win.saturating_sub(1)).clamp(1, 31) as usize;
            let extra =
                st.scheduler
                    .claim_contiguous_pending_pages(&bid, &eng, tier, pidx + 1, max_extra);
            if !extra.is_empty() {
                run_mineru_batch(&app, &st, lease, extra, &bid, tier).await;
                continue;
            }
        }
        let cancel = lease.cancel_token.clone();
        let (status, err) = match reparse_page_inner(
            &st,
            bid.clone(),
            pidx,
            tier,
            None,
            Some(eng),
            cancel.clone(),
            false,
        )
        .await
        {
            Ok(_) => ("completed", None),
            Err(_) if cancel.is_cancelled() => ("canceled", None),
            Err(e) => ("failed", Some(e)),
        };
        finish_lease(&app, lease, &bid, status, err);
    }
}

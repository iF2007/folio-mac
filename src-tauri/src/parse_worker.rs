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

fn auto_start_ok(s: &AppSettings) -> bool {
    s.setup.auto_start_mineru
        && s.setup.mineru_choice != MinerUSetupChoice::Later
        && current_ocr_provider(s) == Some("mineru_local")
}

pub async fn bootstrap_runtime(app: AppHandle) {
    let _ = std::thread::Builder::new()
        .name("vision-warmup".into())
        .spawn(crate::pdf_bridge::vision_warmup);
    let st = app.state::<AppState>();
    if let Ok(s) = load_app_settings_cached(&st).await {
        apply_runtime_settings(&st, &s).await;
    }
    tokio::spawn(auto_start_mineru_if_ready(app.clone()));
    tokio::spawn(run_vlm_idle_unloader(app.clone()));
    tokio::join!(restore_mcp(&app), refresh_library_runtime(&app));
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
    let _library = st.library_ops.read().await;
    let Ok(db) = st.db_handle().await else { return };
    let Ok(books) = db.list_books().await else {
        return;
    };
    {
        let mut paths = lock_unpoison(&st.book_paths);
        paths.extend(
            books
                .iter()
                .map(|b| (b.id.clone(), PathBuf::from(&b.file_path))),
        );
    }
    let settings = load_app_settings_cached(&st).await.ok();
    for b in books {
        if b.file_format == "epub" {
            let _ = ensure_epub_indexed(&st, &b).await;
        } else if let Some(s) = &settings {
            if let Err(e) = enqueue_book_ocr(&st, &db, &b, s).await {
                tracing::warn!(error = %e, "恢复文档解析队列失败");
            }
        }
    }
}

async fn restore_mcp(app: &AppHandle) {
    let st = app.state::<AppState>();
    let _library = st.library_ops.read().await;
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
    if let Err(e) = apply_mcp_config(&st, db, cfg, false).await {
        tracing::warn!(error = %e, "启动时恢复 MCP 监听失败");
    }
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

async fn run_page_lease(app: &AppHandle, st: &AppState, lease: JobLease) {
    let job = &lease.snapshot;
    let cancel = lease.cancel_token.clone();
    let book = job.book_id.clone();
    let result = reparse_page_inner(
        st,
        book.clone(),
        job.page_idx.unwrap_or(0),
        job.tier.unwrap_or(ParseTier::Flash),
        None,
        Some(job.engine_id.clone()),
        cancel.clone(),
        false,
    )
    .await;
    let (status, error) = match result {
        _ if cancel.is_cancelled() => ("canceled", None),
        Ok(_) => ("completed", None),
        Err(e) if e == OcrError::Canceled.to_string() => ("canceled", None),
        Err(e) => ("failed", Some(e)),
    };
    finish_lease(app, lease, &book, status, error);
}

async fn run_ocr_batch(app: &AppHandle, st: &AppState, leases: Vec<JobLease>) {
    let book = leases[0].snapshot.book_id.clone();
    let tier = leases[0].snapshot.tier.unwrap_or(ParseTier::Flash);
    let pages: Vec<_> = leases
        .iter()
        .filter_map(|l| Some((l.snapshot.page_idx?, l.cancel_token.clone())))
        .collect();
    let cancel = tokio_util::sync::CancellationToken::new();
    let all_canceled = async {
        for (_, token) in &pages {
            token.cancelled().await;
        }
        cancel.cancel();
    };
    let result = {
        let work = reparse_batch_inner(
            st,
            &book,
            &pages,
            tier,
            &leases[0].snapshot.engine_id,
            cancel.clone(),
        );
        tokio::pin!(work);
        tokio::select! {
            result = &mut work => result,
            () = all_canceled => work.await,
        }
    };
    for lease in leases {
        if matches!(result, Ok(None)) {
            run_page_lease(app, st, lease).await;
            continue;
        }
        let (status, err) = match &result {
            _ if lease.cancel_token.is_cancelled() => ("canceled", None),
            Ok(Some(done)) if done.contains(&lease.snapshot.page_idx.unwrap_or(0)) => {
                ("completed", None)
            }
            Ok(_) => ("failed", Some("批量解析未返回该页结果。".into())),
            Err(e) if e == &OcrError::Canceled.to_string() => ("canceled", None),
            Err(e) => ("failed", Some(e.clone())),
        };
        finish_lease(app, lease, &book, status, err);
    }
}

async fn run_parse_worker(app: AppHandle) {
    loop {
        let st = app.state::<AppState>();
        let lease = st.scheduler.claim_next_leased().await;
        let job = &lease.snapshot;
        let tier = job.tier.unwrap_or(ParseTier::Flash);
        let is_mineru = job.engine_id == "mineru_local";
        if lease.cancel_token.is_cancelled() {
            lease.release();
            continue;
        }
        if (is_mineru || structured_ocr_kind_for_provider(&job.engine_id).is_some())
            && tier != ParseTier::Flash
            && job.priority > JobPriority::P1VisiblePage
        {
            let win = cached_engine_config(&st).mineru.processing_window_size;
            let extra = st.scheduler.claim_contiguous_pending_pages(
                &job.book_id,
                &job.engine_id,
                tier,
                job.page_idx.unwrap_or(0).saturating_add(1),
                win.saturating_sub(1).min(31) as usize,
            );
            if !extra.is_empty() {
                run_ocr_batch(&app, &st, std::iter::once(lease).chain(extra).collect()).await;
                continue;
            }
        }
        run_page_lease(&app, &st, lease).await;
    }
}

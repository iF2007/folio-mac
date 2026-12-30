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

#[derive(Debug, Clone, PartialEq, Eq)]
enum StartupOcrAutoload {
    None,
    Mineru,
    LocalVlm {
        provider_id: &'static str,
        model_id: Option<String>,
    },
}

fn startup_ocr_autoload_plan(s: &AppSettings) -> StartupOcrAutoload {
    let Some(route) = find_enabled_route(s, CapabilityId::Ocr) else {
        return StartupOcrAutoload::None;
    };
    if route.target != RouteTargetKind::Local {
        return StartupOcrAutoload::None;
    }
    let provider_id =
        canonical_ocr_provider_id(route.provider_id.as_deref().unwrap_or("mineru_local"));
    if provider_id == "mineru_local" {
        return if s.setup.auto_start_mineru && s.setup.mineru_choice != MinerUSetupChoice::Later {
            StartupOcrAutoload::Mineru
        } else {
            StartupOcrAutoload::None
        };
    }
    if let Some(vp) = vlm_ocr_profile(provider_id) {
        let base_ov = s
            .service_hub
            .provider_overrides
            .get(vp.id)
            .and_then(|o| o.base_url.as_deref());
        if LocalVlmRuntimeManager::external_endpoint_override(vp, base_ov).is_none() {
            let model_id = route
                .model_id
                .as_deref()
                .map(str::trim)
                .filter(|m| !m.is_empty())
                .map(str::to_string);
            return StartupOcrAutoload::LocalVlm {
                provider_id: vp.id,
                model_id,
            };
        }
    }
    StartupOcrAutoload::None
}

pub async fn bootstrap_runtime(app: AppHandle) {
    let _ = std::thread::Builder::new()
        .name("vision-warmup".into())
        .spawn(crate::pdf_bridge::vision_warmup);
    let st = app.state::<AppState>();
    if let Ok(s) = load_app_settings_cached(&st).await {
        apply_runtime_settings(&st, &s).await;
    }
    tokio::spawn(auto_start_selected_ocr_if_ready(app.clone()));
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

async fn auto_start_selected_ocr_if_ready(app: AppHandle) {
    let st = app.state::<AppState>();
    let Ok(s) = load_app_settings_cached(&st).await else {
        return;
    };
    match startup_ocr_autoload_plan(&s) {
        StartupOcrAutoload::None => {}
        StartupOcrAutoload::Mineru => auto_start_mineru_if_ready(&st, s).await,
        StartupOcrAutoload::LocalVlm {
            provider_id,
            model_id,
        } => auto_start_local_vlm_if_ready(&st, s, provider_id, model_id).await,
    }
}

async fn auto_start_mineru_if_ready(st: &AppState, s: AppSettings) {
    let (eng, md, mm, sync) = (
        cached_engine_config(st),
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
    if let Ok(latest) = load_app_settings_cached(st).await {
        if startup_ocr_autoload_plan(&latest) == StartupOcrAutoload::Mineru
            && !st.mineru.lock().await.is_running()
        {
            apply_runtime_settings(st, &latest).await;
            match start_mineru_and_wait(st, Duration::from_secs(120), "MinerU 健康检查未通过").await
            {
                Ok(h) => {
                    tracing::info!(endpoint = %h.endpoint, "启动时已自动加载本地 MinerU 服务");
                }
                Err(e) => {
                    tracing::warn!(error = %e, "启动时未能自动拉起 MinerU");
                }
            }
        }
    }
}

async fn auto_start_local_vlm_if_ready(
    st: &AppState,
    s: AppSettings,
    provider_id: &'static str,
    model_id: Option<String>,
) {
    let Some(vp) = vlm_ocr_profile(provider_id) else {
        return;
    };
    let (md, req_model) = (expand_user_path(&s.service_hub.model_dir), model_id.clone());
    let ready = tokio::task::spawn_blocking(move || {
        resolve_llama_server_binary().is_some()
            && resolve_local_vlm_weights(vp, req_model.as_deref(), &md).is_ok()
    })
    .await
    .unwrap_or(false);
    if !ready {
        return;
    }
    let Ok(latest) = load_app_settings_cached(st).await else {
        return;
    };
    let expected = StartupOcrAutoload::LocalVlm {
        provider_id,
        model_id: model_id.clone(),
    };
    if startup_ocr_autoload_plan(&latest) != expected {
        return;
    }
    {
        let mut mgr = st.local_vlm.lock().await;
        if mgr.is_running() {
            return;
        }
        mgr.set_network_policy(
            latest.service_hub.offline_lock,
            st.http.subprocess_proxy_env(),
        );
        mgr.set_parallel_override(Some(latest.service_hub.memory_budget.llama_parallel));
    }
    stop_idle_mineru_for_16gb(st).await;
    let model_dir = expand_user_path(&latest.service_hub.model_dir);
    let base_ov = latest
        .service_hub
        .provider_overrides
        .get(vp.id)
        .and_then(|o| o.base_url.as_deref());
    match ensure_local_vlm_ready(
        &st.local_vlm,
        vp,
        model_id.as_deref(),
        base_ov,
        &model_dir,
        &st.http,
        Duration::from_secs(90),
        tokio_util::sync::CancellationToken::new(),
    )
    .await
    {
        Ok((endpoint, weights, _guard)) => {
            tracing::info!(
                provider = vp.id,
                model = %weights.active_model_id,
                endpoint = %endpoint,
                "启动时已自动加载本地视觉 OCR 服务"
            );
        }
        Err(e) => {
            tracing::warn!(provider = vp.id, error = %e, "启动时未能自动拉起本地视觉 OCR");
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

#[cfg(test)]
mod tests {
    use super::*;

    fn set_ocr_route(
        s: &mut AppSettings,
        enabled: bool,
        target: RouteTargetKind,
        provider_id: Option<&str>,
        model_id: Option<&str>,
    ) {
        if let Some(r) = s
            .service_hub
            .routes
            .iter_mut()
            .find(|r| r.capability == CapabilityId::Ocr)
        {
            r.enabled = enabled;
            r.target = target;
            r.provider_id = provider_id.map(str::to_string);
            r.model_id = model_id.map(str::to_string);
        }
    }

    #[test]
    fn fresh_install_defaults_to_autoloading_mineru() {
        let s = default_app_settings();
        assert_eq!(startup_ocr_autoload_plan(&s), StartupOcrAutoload::Mineru);
    }

    #[test]
    fn mineru_respects_disabled_auto_start_and_later_choice() {
        let mut disabled = default_app_settings();
        disabled.setup.auto_start_mineru = false;
        assert_eq!(
            startup_ocr_autoload_plan(&disabled),
            StartupOcrAutoload::None
        );

        let mut later = default_app_settings();
        later.setup.mineru_choice = MinerUSetupChoice::Later;
        assert_eq!(startup_ocr_autoload_plan(&later), StartupOcrAutoload::None);
    }

    #[test]
    fn saved_ovis_ocr3_autoloads_even_when_mineru_deferred() {
        let mut s = default_app_settings();
        s.setup.auto_start_mineru = false;
        s.setup.mineru_choice = MinerUSetupChoice::Later;
        set_ocr_route(
            &mut s,
            true,
            RouteTargetKind::Local,
            Some("ovis_ocr3"),
            Some("OvisOCR3-Q8_0"),
        );
        assert_eq!(
            startup_ocr_autoload_plan(&s),
            StartupOcrAutoload::LocalVlm {
                provider_id: "ovis_ocr3",
                model_id: Some("OvisOCR3-Q8_0".into()),
            }
        );

        s.service_hub.provider_overrides.insert(
            "ovis_ocr3".into(),
            ProviderOverride {
                base_url: Some("http://127.0.0.1:47140/v1".into()),
                ..ProviderOverride::default()
            },
        );
        assert_eq!(
            startup_ocr_autoload_plan(&s),
            StartupOcrAutoload::LocalVlm {
                provider_id: "ovis_ocr3",
                model_id: Some("OvisOCR3-Q8_0".into()),
            }
        );

        s.service_hub.provider_overrides.insert(
            "ovis_ocr3".into(),
            ProviderOverride {
                base_url: Some("http://127.0.0.1:18090/v1".into()),
                ..ProviderOverride::default()
            },
        );
        assert_eq!(startup_ocr_autoload_plan(&s), StartupOcrAutoload::None);
    }

    #[test]
    fn cloud_external_disabled_and_malformed_cloud_routes_do_not_autoload() {
        let mut cloud = default_app_settings();
        set_ocr_route(
            &mut cloud,
            true,
            RouteTargetKind::Cloud,
            Some("mineru_cloud"),
            Some("vlm"),
        );
        assert_eq!(startup_ocr_autoload_plan(&cloud), StartupOcrAutoload::None);

        let mut cloud_missing_id = default_app_settings();
        set_ocr_route(
            &mut cloud_missing_id,
            true,
            RouteTargetKind::Cloud,
            None,
            None,
        );
        assert_eq!(
            startup_ocr_autoload_plan(&cloud_missing_id),
            StartupOcrAutoload::None
        );

        let mut ext_local = default_app_settings();
        set_ocr_route(
            &mut ext_local,
            true,
            RouteTargetKind::Local,
            Some("mlx_vlm"),
            Some("MinerU2.5-Pro-2605-1.2B-8bit"),
        );
        assert_eq!(
            startup_ocr_autoload_plan(&ext_local),
            StartupOcrAutoload::None
        );

        let mut disabled = default_app_settings();
        set_ocr_route(&mut disabled, false, RouteTargetKind::Disabled, None, None);
        assert_eq!(
            startup_ocr_autoload_plan(&disabled),
            StartupOcrAutoload::None
        );
    }
}

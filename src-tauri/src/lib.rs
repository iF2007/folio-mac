pub mod commands;
pub mod parse_worker;
pub mod pdf_bridge;
pub mod protocol;

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU16, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use commands::*;
use folio_core::providers::local_server::detected_host_memory_mb;
use folio_core::{
    default_app_settings, recommended_app_safe_limit_mb, recommended_tile_cache_bytes,
    recommended_vlm_parallel, AppSettings, DbHandle, FileDekStore, HttpClient,
    LocalVlmRuntimeManager, McpServerConfig, MemoryGuard, MinerULaunchConfig, MinerUManager,
    PriorityScheduler, SecretVault, TileCache,
};
use tauri::Manager;

pub fn run() {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .register_asynchronous_uri_scheme_protocol("folio", |ctx, req, responder| {
            let app = ctx.app_handle().clone();
            tauri::async_runtime::spawn_blocking(move || {
                let st = app.state::<AppState>();
                let open = |id: &str| {
                    if let Some(p) = lock_unpoison(&st.book_paths).get(id).cloned() {
                        let _ = st.pdf_backend.open_document(id, &p);
                    }
                };
                responder.respond(protocol::handle_folio_protocol_with_opener(
                    &st.asset_root,
                    st.pdf_backend.as_ref(),
                    &st.tile_cache,
                    req,
                    Some(&open),
                ));
            });
        })
        .setup(|app| {
            let state = build_app_state(app.path().app_data_dir()?)?;
            app.manage(state);
            #[cfg(unix)]
            spawn_signal_shutdown(app.handle().clone());
            let h = app.handle().clone();
            tauri::async_runtime::spawn(async move { parse_worker::bootstrap_runtime(h).await });
            fit_main_window_to_work_area(app.handle(), false);
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            get_settings,
            save_settings,
            set_offline_lock,
            get_presets,
            list_providers,
            list_ocr_engine_descriptors,
            get_secret_status,
            set_secret,
            delete_secret,
            get_app_info,
            check_app_update,
            install_app_update,
            open_release_page,
            get_memory_budget,
            list_model_catalog,
            set_model_source,
            set_pypi_mirror,
            open_model_dir,
            reveal_model_in_finder,
            install_mineru,
            cancel_mineru_install,
            download_model,
            delete_model,
            cancel_model_download,
            list_parse_jobs,
            cancel_parse_job,
            update_viewport_priority,
            get_setup_status,
            check_mineru_health,
            start_mineru,
            stop_mineru,
            get_native_pdf_available,
            list_books,
            import_book,
            delete_book,
            update_book_progress,
            get_book_blocks,
            list_page_snapshots,
            get_snapshot_payload,
            reparse_page,
            get_book_native_blocks,
            crop_image_region_jpeg,
            get_book_toc,
            get_epub_chapter,
            test_provider_connection,
            check_local_vlm_status,
            start_local_vlm,
            check_chat_readiness,
            list_conversations,
            list_messages,
            delete_conversation,
            ask_companion,
            cancel_companion,
            translate_blocks,
            list_excerpts,
            save_excerpt,
            delete_excerpt,
            export_excerpts_to_file,
            list_dictionaries,
            add_dictionary,
            remove_dictionary,
            lookup_word,
            export_backup,
            restore_backup,
            get_mcp_config,
            set_mcp_config,
        ])
        .build(tauri::generate_context!())
        .expect("Folio 启动失败")
        .run(|app, event| {
            if matches!(event, tauri::RunEvent::Ready) {
                fit_main_window_to_work_area(app, true);
                #[cfg(target_os = "macos")]
                acknowledge_app_update();
            } else if matches!(event, tauri::RunEvent::Exit) {
                let st = app.state::<AppState>();
                tauri::async_runtime::block_on(async {
                    let _ =
                        tokio::time::timeout(Duration::from_millis(2_000), shutdown_app_state(&st))
                            .await;
                });
            }
        });
}

fn build_app_state(data_dir: std::path::PathBuf) -> Result<AppState, Box<dyn std::error::Error>> {
    commands::workspace::recover_interrupted_restore(&data_dir)?;
    let asset_root = data_dir.join("library");
    std::fs::create_dir_all(&asset_root)?;
    let db = DbHandle::open(data_dir.join("folio.db"))?;
    let init = tauri::async_runtime::block_on(async {
        db.get_setting(SETTINGS_DB_KEY.into())
            .await
            .ok()
            .flatten()
            .and_then(|r| {
                let mut v = serde_json::from_str::<serde_json::Value>(&r).ok()?;
                commands::scrub_legacy_postprocess_json(&mut v);
                serde_json::from_value::<AppSettings>(v).ok()
            })
            .unwrap_or_else(default_app_settings)
    });
    let offline = init.service_hub.offline_lock;
    let secrets = init_secret_vault(db.clone(), &data_dir)?;
    let pw = tauri::async_runtime::block_on(async {
        secrets
            .get_key(folio_core::PROXY_PASSWORD_SECRET_ID)
            .await
            .ok()
            .flatten()
    });
    let http = HttpClient::with_proxy(Arc::new(AtomicBool::new(offline)), init.proxy.clone(), pw)
        .or_else(|e| {
            tracing::warn!(error = %folio_core::redact_proxy_credentials(&e.to_string()), "代理配置无效，回退为系统代理");
            HttpClient::new(Arc::new(AtomicBool::new(offline)))
        })?;
    let mut mcfg = MinerULaunchConfig::default_m1_pro_16gb(data_dir.join("mineru"), String::new());
    mcfg.model_dir = folio_core::default_folio_model_dir();
    mcfg.offline_lock = offline;
    mcfg.proxy_env = http.subprocess_proxy_env();
    let (m_url, m_port) = (mcfg.base_url(), mcfg.port);
    let mut vlm_mgr = LocalVlmRuntimeManager::new();
    vlm_mgr.set_network_policy(offline, http.subprocess_proxy_env());
    let vlm_port = vlm_mgr.active_port_handle();
    #[cfg(target_os = "macos")]
    let (pdf_backend, macos_pdf) = {
        let b = Arc::new(pdf_bridge::MacOsPdfBridge::default());
        (
            Arc::clone(&b) as Arc<dyn folio_core::NativePdfBackend>,
            Some(b),
        )
    };
    #[cfg(not(target_os = "macos"))]
    let pdf_backend: Arc<dyn folio_core::NativePdfBackend> =
        Arc::from(pdf_bridge::create_platform_pdf_backend());
    let host_mb = detected_host_memory_mb();
    let vlm_par = recommended_vlm_parallel(host_mb).max(2) as usize;
    let mut mem_guard = memory_guard_for_host_mb(host_mb);
    mem_guard.set_vlm_idle_unload_secs(u64::from(
        init.service_hub.memory_budget.vlm_idle_unload_secs,
    ));
    vlm_mgr.set_parallel_override(Some(init.service_hub.memory_budget.llama_parallel));
    Ok(AppState {
        db: Arc::new(tokio::sync::RwLock::new(Some(db))),
        library_ops: tokio::sync::RwLock::new(()),
        http,
        secrets: Arc::new(secrets),
        data_dir,
        asset_root,
        mineru_models_root: folio_core::mineru_models_dir(),
        memory_guard: Arc::new(Mutex::new(mem_guard)),
        scheduler: PriorityScheduler::new(vlm_par + 2),
        mineru: Arc::new(tokio::sync::Mutex::new(MinerUManager::new(mcfg))),
        local_vlm: Arc::new(tokio::sync::Mutex::new(vlm_mgr)),
        local_vlm_port: vlm_port,
        mineru_sem: Arc::new(tokio::sync::Semaphore::new(1)),
        local_vlm_sem: Arc::new(tokio::sync::Semaphore::new(vlm_par)),
        vision_ane_sem: Arc::new(tokio::sync::Semaphore::new(
            if pdf_bridge::hardware_profile().ane_count >= 2 {
                4
            } else {
                2
            },
        )),
        mineru_base_url: Arc::new(Mutex::new(m_url)),
        mineru_port: Arc::new(AtomicU16::new(m_port)),
        mineru_lifecycle: Arc::new(tokio::sync::Mutex::new(())),
        mineru_lifecycle_epoch: Arc::new(AtomicU64::new(0)),
        mineru_start_cancel: Arc::new(Mutex::new(None)),
        mineru_install_state: Arc::new(Mutex::new(None)),
        shutdown_once: Arc::new(tokio::sync::OnceCell::new()),
        update_install: tokio::sync::Mutex::new(()),
        pdf_backend,
        #[cfg(target_os = "macos")]
        macos_pdf,
        tile_cache: Arc::new(TileCache::new(recommended_tile_cache_bytes(u64::from(
            host_mb,
        )))),
        dict_cache: Arc::new(Mutex::new(HashMap::new())),
        mcp_config: Arc::new(Mutex::new(McpServerConfig::default())),
        mcp_server: Arc::new(tokio::sync::Mutex::new(None)),
        download_tokens: Arc::new(Mutex::new(HashMap::new())),
        companion_cancels: Arc::new(Mutex::new(HashMap::new())),
        model_ops_lock: Arc::new(Mutex::new(HashMap::new())),
        pack_sync: Arc::new(Mutex::new(())),
        book_paths: Arc::new(Mutex::new(HashMap::new())),
        source_bytes: Mutex::new(None),
        settings_write: tokio::sync::Mutex::new(()),
        settings_cache: Arc::new(tokio::sync::RwLock::new(None)),
        engine_cfg_cache: Arc::new(Mutex::new(None)),
        mineru_tiers_cache: Arc::new(Mutex::new(None)),
    })
}

#[cfg(unix)]
fn spawn_signal_shutdown(sig_handle: tauri::AppHandle) {
    tauri::async_runtime::spawn(async move {
        use tokio::signal::unix::{signal, SignalKind};
        let (t, i) = (
            signal(SignalKind::terminate()).ok(),
            signal(SignalKind::interrupt()).ok(),
        );
        match (t, i) {
            (Some(mut t), Some(mut i)) => tokio::select! {
                _ = t.recv() => tracing::info!("收到 SIGTERM，开始清理子进程并退出"),
                _ = i.recv() => tracing::info!("收到 SIGINT，开始清理子进程并退出"),
            },
            (Some(mut s), None) | (None, Some(mut s)) => {
                let _ = s.recv().await;
            }
            (None, None) => return,
        }
        let st = sig_handle.state::<AppState>();
        let _ = tokio::time::timeout(Duration::from_millis(2_000), shutdown_app_state(&st)).await;
        std::process::exit(0);
    });
}

static COLD_LAUNCH_WINDOW_FITTED: AtomicBool = AtomicBool::new(false);

#[allow(clippy::too_many_arguments)]
pub(crate) fn compute_initial_window_frame_phys(
    wx: i32,
    wy: i32,
    ww: u32,
    wh: u32,
    cur_iw: u32,
    cur_x: i32,
    cw: u32,
    ch: u32,
) -> (i32, i32, u32, u32) {
    let iw = cur_iw.clamp(1, ww.saturating_sub(cw).max(1));
    let max_x = wx.saturating_add(ww.saturating_sub(iw.saturating_add(cw).min(ww.max(1))) as i32);
    (
        cur_x.clamp(wx, max_x.max(wx)),
        wy,
        iw,
        wh.saturating_sub(ch).max(1),
    )
}

fn fit_main_window_to_work_area(app: &tauri::AppHandle, mark_done: bool) {
    if mark_done && COLD_LAUNCH_WINDOW_FITTED.load(Ordering::Acquire) {
        return;
    }
    let Some(win) = app.get_webview_window("main") else {
        return;
    };
    let Some(mon) = win
        .current_monitor()
        .ok()
        .flatten()
        .or_else(|| win.primary_monitor().ok().flatten())
    else {
        return;
    };
    let w = mon.work_area();
    if w.size.width < 320 || w.size.height < 240 {
        return;
    }
    let (Ok(out), Ok(inn), Ok(pos)) = (win.outer_size(), win.inner_size(), win.outer_position())
    else {
        return;
    };
    let (nx, ny, nw, nh) = compute_initial_window_frame_phys(
        w.position.x,
        w.position.y,
        w.size.width,
        w.size.height,
        inn.width,
        pos.x,
        out.width.saturating_sub(inn.width),
        out.height.saturating_sub(inn.height),
    );
    let tp = tauri::PhysicalPosition::new(nx, ny);
    // Move to work-area top before resizing so AppKit does not clamp height against centered `y`.
    if win.set_position(tp).is_ok()
        && win.set_size(tauri::PhysicalSize::new(nw, nh)).is_ok()
        && win.set_position(tp).is_ok()
        && mark_done
    {
        COLD_LAUNCH_WINDOW_FITTED.store(true, Ordering::Release);
    }
}

fn memory_guard_for_host_mb(total_mb: u32) -> MemoryGuard {
    MemoryGuard::with_budget(
        device_profile_for_host_mb(total_mb),
        total_mb,
        recommended_app_safe_limit_mb(total_mb),
        90,
    )
}

fn init_secret_vault(
    db: DbHandle,
    data_dir: &std::path::Path,
) -> Result<SecretVault, folio_core::SecretError> {
    let file = FileDekStore::new(data_dir.join("master.dek"));
    #[cfg(all(target_os = "macos", not(debug_assertions)))]
    {
        let marker = data_dir.join(".keychain_vault");
        let store = folio_core::KeychainDekStore::new("com.folio-mac.app", "master-dek-v1");
        let allow = std::env::var("FOLIO_ALLOW_FILE_DEK").ok().as_deref() == Some("1");
        tauri::async_runtime::block_on(open_release_vault(db, &file, &store, &marker, allow))
    }
    #[cfg(not(all(target_os = "macos", not(debug_assertions))))]
    tauri::async_runtime::block_on(async {
        let ids = db.list_secret_ids().await?;
        if ids.is_empty() {
            SecretVault::open(db, &file)
        } else {
            SecretVault::open_existing(db, &file, &ids).await
        }
    })
}

#[cfg(any(test, all(target_os = "macos", not(debug_assertions))))]
async fn open_release_vault(
    db: DbHandle,
    file: &FileDekStore,
    primary: &dyn folio_core::DekStore,
    marker: &std::path::Path,
    allow_file: bool,
) -> Result<SecretVault, folio_core::SecretError> {
    let ids = db.list_secret_ids().await?;
    let previously_primary = marker.exists();
    let existing_file = || SecretVault::open_existing(db.clone(), file, &ids);
    if !ids.is_empty() && !previously_primary {
        if let Ok(vault) = existing_file().await {
            return Ok(vault);
        }
    }
    let primary_vault = if ids.is_empty() {
        SecretVault::open(db.clone(), primary)
    } else {
        SecretVault::open_existing(db.clone(), primary, &ids).await
    };
    match primary_vault {
        Ok(vault) => {
            let _ = std::fs::write(marker, b"1");
            Ok(vault)
        }
        Err(err) if !ids.is_empty() && previously_primary => {
            let vault = existing_file().await.map_err(|_| err)?;
            let _ = std::fs::remove_file(marker);
            Ok(vault)
        }
        Err(err) if ids.is_empty() && (!previously_primary || allow_file) => {
            tracing::warn!(error = %err, "钥匙串不可用，使用文件主密钥");
            SecretVault::open(db, file)
        }
        Err(err) => Err(err),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn release_vault_keeps_the_file_dek_that_decrypts_saved_keys() {
        let dir = std::env::temp_dir().join(format!("folio-dek-{}", folio_core::new_uuid()));
        let file = FileDekStore::new(dir.join("master.dek"));
        let marker = dir.join(".keychain_vault");
        let absent_primary = FileDekStore::new(dir.join("fake-keychain.dek"));
        let db = DbHandle::open_in_memory().unwrap();
        SecretVault::open(db.clone(), &file)
            .unwrap()
            .set_key("fixture", "synthetic value")
            .await
            .unwrap();
        let vault = open_release_vault(db.clone(), &file, &absent_primary, &marker, false)
            .await
            .unwrap();
        assert_eq!(
            vault.get_key("fixture").await.unwrap().as_deref(),
            Some("synthetic value")
        );
        assert!(!absent_primary.path().exists());
        assert!(!marker.exists());

        std::fs::write(&marker, b"1").unwrap();
        let wrong_primary = folio_core::InMemoryDekStore::new_random();
        let vault = open_release_vault(db.clone(), &file, &wrong_primary, &marker, false)
            .await
            .unwrap();
        assert_eq!(
            vault.get_key("fixture").await.unwrap().as_deref(),
            Some("synthetic value")
        );
        assert!(!marker.exists());

        let missing_file = FileDekStore::new(dir.join("missing.dek"));
        assert!(
            open_release_vault(db, &missing_file, &absent_primary, &marker, true)
                .await
                .is_err()
        );
        assert!(!missing_file.path().exists());
        assert!(!absent_primary.path().exists());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn memory_guard_16gb_uses_recommended_8704_mb_safe_limit() {
        let guard = memory_guard_for_host_mb(16_384);
        let settings = default_app_settings();
        let providers = folio_core::provider_presets();
        let report = guard.calculate_budget_report(&settings.service_hub, &providers);
        assert_eq!(report.total_unified_memory_mb, 16_384);
        assert_eq!(report.app_safe_limit_mb, 8_704);
        assert_eq!(report.device_profile, "M1 Pro 16GB");

        let guard_24 = memory_guard_for_host_mb(24_576);
        let report_24 = guard_24.calculate_budget_report(&settings.service_hub, &providers);
        assert_eq!(report_24.device_profile, "24 GB");

        let guard_32 = memory_guard_for_host_mb(32_768);
        let report_32 = guard_32.calculate_budget_report(&settings.service_hub, &providers);
        assert_eq!(report_32.device_profile, "32 GB");
        assert_eq!(
            report_32.app_safe_limit_mb,
            folio_core::recommended_app_safe_limit_mb(32_768)
        );
    }

    #[test]
    fn compute_initial_window_frame_phys_fills_full_vertical_work_area() {
        // Retina displays: 14" / 16" MacBook Pro, 5K Studio Display, non-zero menu bar offset & chrome deltas
        for (
            work_x,
            work_y,
            work_w,
            work_h,
            cur_inner_w,
            cur_x,
            chrome_w,
            chrome_h,
            exp_x,
            exp_w,
        ) in [
            (0, 74, 2880, 1750, 2560, 160, 0, 0, 160, 2560),
            (0, 74, 3024, 1890, 2560, 200, 16, 56, 200, 2560),
            (0, 62, 3456, 2160, 2560, 1200, 0, 0, 896, 2560),
            (0, 50, 5120, 2780, 2560, -100, 0, 44, 0, 2560),
            (1920, 50, 2560, 1390, 3000, 2100, 20, 0, 1920, 2540),
        ] {
            let (x, y, w, h) = compute_initial_window_frame_phys(
                work_x,
                work_y,
                work_w,
                work_h,
                cur_inner_w,
                cur_x,
                chrome_w,
                chrome_h,
            );
            assert_eq!(
                x, exp_x,
                "x mismatch for work=({work_x},{work_y},{work_w},{work_h})"
            );
            assert_eq!(y, work_y, "y must align with top of work area");
            assert_eq!(w, exp_w, "inner width mismatch");
            assert_eq!(
                h,
                work_h - chrome_h,
                "inner height + chrome_h must fill 100% of vertical work area"
            );
        }
    }
}

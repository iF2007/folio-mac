pub mod commands;
pub mod parse_worker;
pub mod pdf_bridge;
pub mod protocol;

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU16, AtomicU64};
use std::sync::{Arc, Mutex};

use commands::AppState;
use folio_core::{
    default_app_settings, AppSettings, DbHandle, FileDekStore, HttpClient, LocalVlmRuntimeManager,
    MemoryGuard, MinerULaunchConfig, MinerUManager, PriorityScheduler, SecretVault, TileCache,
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
        .register_asynchronous_uri_scheme_protocol("folio", |ctx, request, responder| {
            let app_handle = ctx.app_handle().clone();
            tauri::async_runtime::spawn_blocking(move || {
                let state = app_handle.state::<AppState>();
                let opener = |doc_id: &str| {
                    let path = state
                        .book_paths
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .get(doc_id)
                        .cloned();
                    if let Some(path) = path {
                        let _ = state.pdf_backend.open_document(doc_id, &path);
                    }
                };
                let resp = protocol::handle_folio_protocol_with_opener(
                    &state.asset_root,
                    state.pdf_backend.as_ref(),
                    &state.tile_cache,
                    request,
                    Some(&opener),
                );
                responder.respond(resp);
            });
        })
        .setup(|app| {
            let data_dir = app.path().app_data_dir()?;
            std::fs::create_dir_all(&data_dir)?;
            let asset_root = data_dir.join("library");
            std::fs::create_dir_all(&asset_root)?;

            let db = DbHandle::open(data_dir.join("folio.db"))
                .map_err(|e| Box::new(e) as Box<dyn std::error::Error>)?;

            let initial_settings = tauri::async_runtime::block_on(async {
                match db.get_setting(commands::SETTINGS_DB_KEY.to_string()).await {
                    Ok(Some(raw)) => serde_json::from_str::<AppSettings>(&raw)
                        .unwrap_or_else(|_| default_app_settings()),
                    _ => default_app_settings(),
                }
            });
            let initial_offline = initial_settings.service_hub.offline_lock;

            // Single-DEK envelope encryption: Keychain on macOS release builds,
            // 0600 restricted file fallback for dev/ad-hoc/Linux.
            let secrets = init_secret_vault(db.clone(), &data_dir)
                .map_err(|e| Box::new(e) as Box<dyn std::error::Error>)?;

            let initial_proxy_password = tauri::async_runtime::block_on(async {
                secrets
                    .get_key(folio_core::PROXY_PASSWORD_SECRET_ID)
                    .await
                    .ok()
                    .flatten()
            });

            let http = match HttpClient::with_proxy(
                Arc::new(AtomicBool::new(initial_offline)),
                initial_settings.proxy.clone(),
                initial_proxy_password,
            ) {
                Ok(client) => client,
                Err(err) => {
                    tracing::warn!(
                        error = %folio_core::redact_proxy_credentials(&err.to_string()),
                        "已保存的自定义代理配置无效，启动时回退为系统代理模式"
                    );
                    HttpClient::new(Arc::new(AtomicBool::new(initial_offline)))
                        .map_err(|e| Box::new(e) as Box<dyn std::error::Error>)?
                }
            };

            let mineru_home = data_dir.join("mineru");
            let mut mineru_cfg =
                MinerULaunchConfig::default_m1_pro_16gb(mineru_home, String::new());
            mineru_cfg.model_dir = folio_core::default_folio_model_dir();
            mineru_cfg.offline_lock = initial_offline;
            mineru_cfg.proxy_env = http.subprocess_proxy_env();
            let mineru_base_url = mineru_cfg.base_url();
            let mineru_port = mineru_cfg.port;
            let mut local_vlm_mgr = LocalVlmRuntimeManager::new();
            local_vlm_mgr.set_network_policy(initial_offline, http.subprocess_proxy_env());
            let local_vlm_port = local_vlm_mgr.active_port_handle();
            let pdf_backend: Arc<dyn folio_core::NativePdfBackend> =
                Arc::from(pdf_bridge::create_platform_pdf_backend());

            app.manage(AppState {
                db: Arc::new(tokio::sync::RwLock::new(Some(db))),
                http,
                secrets: Arc::new(secrets),
                data_dir,
                asset_root,
                mineru_models_root: folio_core::mineru_models_dir(),
                memory_guard: Arc::new(Mutex::new(detect_memory_guard())),
                scheduler: PriorityScheduler::new(2),
                mineru: Arc::new(tokio::sync::Mutex::new(MinerUManager::new(mineru_cfg))),
                local_vlm: Arc::new(tokio::sync::Mutex::new(local_vlm_mgr)),
                local_vlm_port,
                mineru_sem: Arc::new(tokio::sync::Semaphore::new(1)),
                local_vlm_sem: Arc::new(tokio::sync::Semaphore::new(2)),
                mineru_base_url: Arc::new(Mutex::new(mineru_base_url)),
                mineru_port: Arc::new(AtomicU16::new(mineru_port)),
                mineru_lifecycle: Arc::new(tokio::sync::Mutex::new(())),
                mineru_lifecycle_epoch: Arc::new(AtomicU64::new(0)),
                mineru_start_cancel: Arc::new(Mutex::new(None)),
                mineru_install_state: Arc::new(Mutex::new(None)),
                shutdown_once: Arc::new(tokio::sync::OnceCell::new()),
                pdf_backend,
                tile_cache: Arc::new(TileCache::default()),
                dict_cache: Arc::new(Mutex::new(HashMap::new())),
                mcp_config: Arc::new(Mutex::new(folio_core::McpServerConfig::default())),
                mcp_server: Arc::new(tokio::sync::Mutex::new(None)),
                download_tokens: Arc::new(Mutex::new(HashMap::new())),
                model_ops_lock: Arc::new(Mutex::new(HashMap::new())),
                pack_sync: Arc::new(Mutex::new(())),
                book_paths: Arc::new(Mutex::new(HashMap::new())),
                source_bytes: Mutex::new(None),
            });
            #[cfg(unix)]
            {
                let sig_handle = app.handle().clone();
                tauri::async_runtime::spawn(async move {
                    use tokio::signal::unix::{signal, SignalKind};
                    let mut sigterm = signal(SignalKind::terminate()).ok();
                    let mut sigint = signal(SignalKind::interrupt()).ok();
                    match (sigterm.as_mut(), sigint.as_mut()) {
                        (Some(term), Some(int)) => {
                            tokio::select! {
                                _ = term.recv() => {
                                    tracing::info!("收到 SIGTERM，开始清理子进程并退出");
                                }
                                _ = int.recv() => {
                                    tracing::info!("收到 SIGINT，开始清理子进程并退出");
                                }
                            }
                        }
                        (Some(term), None) => {
                            let _ = term.recv().await;
                        }
                        (None, Some(int)) => {
                            let _ = int.recv().await;
                        }
                        (None, None) => return,
                    }
                    let state = sig_handle.state::<AppState>();
                    let _ = tokio::time::timeout(
                        std::time::Duration::from_millis(2_000),
                        commands::shutdown_app_state(&state),
                    )
                    .await;
                    std::process::exit(0);
                });
            }
            let handle = app.handle().clone();
            tauri::async_runtime::spawn(async move {
                parse_worker::bootstrap_runtime(handle).await;
            });
            fit_main_window_to_work_area(app.handle());
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            commands::get_settings,
            commands::save_settings,
            commands::set_offline_lock,
            commands::get_presets,
            commands::list_providers,
            commands::list_ocr_engine_descriptors,
            commands::get_secret_status,
            commands::set_secret,
            commands::delete_secret,
            commands::get_app_info,
            commands::get_memory_budget,
            commands::list_model_catalog,
            commands::set_model_source,
            commands::set_pypi_mirror,
            commands::open_model_dir,
            commands::reveal_model_in_finder,
            commands::install_mineru,
            commands::cancel_mineru_install,
            commands::download_model,
            commands::delete_model,
            commands::preview_hf_model_variant,
            commands::download_hf_model_file,
            commands::cancel_model_download,
            commands::list_parse_jobs,
            commands::cancel_parse_job,
            commands::update_viewport_priority,
            commands::get_setup_status,
            commands::check_mineru_health,
            commands::start_mineru,
            commands::stop_mineru,
            commands::workspace::get_native_pdf_available,
            commands::workspace::list_books,
            commands::workspace::import_book,
            commands::workspace::delete_book,
            commands::workspace::update_book_progress,
            commands::workspace::get_book_blocks,
            commands::workspace::list_page_snapshots,
            commands::workspace::get_snapshot_payload,
            commands::workspace::reparse_page,
            commands::workspace::get_pdf_page_info,
            commands::workspace::get_book_native_blocks,
            commands::workspace::get_book_toc,
            commands::workspace::get_epub_chapter,
            commands::workspace::index_page_blocks,
            commands::workspace::test_provider_connection,
            commands::workspace::check_chat_readiness,
            commands::workspace::list_conversations,
            commands::workspace::list_messages,
            commands::workspace::delete_conversation,
            commands::workspace::list_embedding_spaces,
            commands::workspace::ask_companion,
            commands::workspace::translate_blocks,
            commands::workspace::list_excerpts,
            commands::workspace::save_excerpt,
            commands::workspace::delete_excerpt,
            commands::workspace::export_excerpts_markdown,
            commands::workspace::export_excerpts_to_file,
            commands::workspace::list_dictionaries,
            commands::workspace::add_dictionary,
            commands::workspace::remove_dictionary,
            commands::workspace::lookup_word,
            commands::workspace::parse_benchmark_log,
            commands::workspace::compare_benchmark_reports,
            commands::workspace::export_backup,
            commands::workspace::restore_backup,
            commands::workspace::get_mcp_config,
            commands::workspace::set_mcp_config,
            commands::workspace::mcp_handle_request,
        ])
        .build(tauri::generate_context!())
        .expect("Folio 启动失败")
        .run(|app, event| {
            if matches!(event, tauri::RunEvent::Ready) {
                fit_main_window_to_work_area(app);
            }
            if matches!(event, tauri::RunEvent::Exit) {
                let state = app.state::<AppState>();
                tauri::async_runtime::block_on(async {
                    let _ = tokio::time::timeout(
                        std::time::Duration::from_millis(2_000),
                        commands::shutdown_app_state(&state),
                    )
                    .await;
                });
            }
        });
}

fn fit_main_window_to_work_area(app: &tauri::AppHandle) {
    let Some(window) = app.get_webview_window("main") else {
        return;
    };
    let Ok(Some(monitor)) = window.current_monitor() else {
        return;
    };
    let scale = monitor.scale_factor().max(1.0);
    let work = monitor.work_area();
    let work_w = f64::from(work.size.width) / scale;
    let work_h = f64::from(work.size.height) / scale;
    if work_w < 320.0 || work_h < 240.0 {
        return;
    }
    let Ok(outer) = window.outer_size() else {
        return;
    };
    let Ok(pos) = window.outer_position() else {
        return;
    };
    let next_w = (f64::from(outer.width) / scale).min(work_w);
    let next_h = (f64::from(outer.height) / scale).min(work_h);
    let _ = window.set_size(tauri::LogicalSize::new(next_w, next_h));

    let work_x = f64::from(work.position.x) / scale;
    let work_y = f64::from(work.position.y) / scale;
    let mut x = f64::from(pos.x) / scale;
    let mut y = f64::from(pos.y) / scale;
    if x < work_x {
        x = work_x;
    }
    if y < work_y {
        y = work_y;
    }
    if x + next_w > work_x + work_w {
        x = (work_x + work_w - next_w).max(work_x);
    }
    if y + next_h > work_y + work_h {
        y = (work_y + work_h - next_h).max(work_y);
    }
    let _ = window.set_position(tauri::LogicalPosition::new(x, y));
}

fn detect_memory_guard() -> MemoryGuard {
    let total_mb = commands::host_memory_mb().unwrap_or(16_384);
    memory_guard_for_host_mb(total_mb)
}

fn memory_guard_for_host_mb(total_mb: u32) -> MemoryGuard {
    let safe_mb = folio_core::recommended_app_safe_limit_mb(total_mb);
    let profile = commands::device_profile_for_host_mb(total_mb);
    MemoryGuard::with_budget(profile, total_mb, safe_mb, 90)
}

fn init_secret_vault(
    db: DbHandle,
    data_dir: &std::path::Path,
) -> Result<SecretVault, folio_core::SecretError> {
    #[cfg(all(target_os = "macos", not(debug_assertions)))]
    {
        let store = folio_core::KeychainDekStore::new("com.folio-mac.app", "master-dek-v1");
        match SecretVault::open(db.clone(), &store) {
            Ok(vault) => return Ok(vault),
            Err(err) => {
                tracing::error!(
                    error = %err,
                    "macOS 钥匙串访问失败，无法加载主密钥（DEK）"
                );
                let has_existing_secrets =
                    match tauri::async_runtime::block_on(db.list_secret_ids()) {
                        Ok(ids) => !ids.is_empty(),
                        Err(db_err) => {
                            tracing::error!(
                                error = %db_err,
                                "检查 secrets 表状态失败，拒绝回退到文件主密钥"
                            );
                            return Err(err);
                        }
                    };
                let file_dek_path = data_dir.join("master.dek");
                let allow_file_dek =
                    std::env::var("FOLIO_ALLOW_FILE_DEK").ok().as_deref() == Some("1");
                if has_existing_secrets && !file_dek_path.is_file() && !allow_file_dek {
                    tracing::error!(
                        "数据库已存在加密密钥，拒绝生成新的文件主密钥以免造成混合 DEK 损坏"
                    );
                    return Err(err);
                }
                // Ad-hoc signed alpha builds change identity across installs, so Keychain
                // often rejects the previous item. Reuse an existing master.dek, honor
                // FOLIO_ALLOW_FILE_DEK=1, or create a file DEK when the secrets table is empty.
                tracing::warn!("钥匙串不可用，回退到受限权限文件主密钥");
                let _ = err;
            }
        }
    }
    let file_store = FileDekStore::new(data_dir.join("master.dek"));
    SecretVault::open(db, &file_store)
}

#[cfg(test)]
mod tests {
    use super::*;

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
}

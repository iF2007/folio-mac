pub mod commands;
pub mod protocol;

use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};

use commands::AppState;
use folio_core::{
    default_app_settings, AppSettings, DbHandle, FileDekStore, HttpClient, MemoryGuard,
    MinerULaunchConfig, MinerUManager, PriorityScheduler, SecretVault,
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
        .register_uri_scheme_protocol("folio", |ctx, request| {
            let state = ctx.app_handle().state::<AppState>();
            protocol::handle_folio_protocol(&state.asset_root, request)
        })
        .setup(|app| {
            let data_dir = app.path().app_data_dir()?;
            std::fs::create_dir_all(&data_dir)?;
            let asset_root = data_dir.join("library");
            std::fs::create_dir_all(&asset_root)?;

            let db = DbHandle::open(data_dir.join("folio.db"))
                .map_err(|e| Box::new(e) as Box<dyn std::error::Error>)?;

            let initial_offline = tauri::async_runtime::block_on(async {
                match db.get_setting(commands::SETTINGS_DB_KEY.to_string()).await {
                    Ok(Some(raw)) => serde_json::from_str::<AppSettings>(&raw)
                        .map(|s| s.service_hub.offline_lock)
                        .unwrap_or_else(|_| default_app_settings().service_hub.offline_lock),
                    _ => default_app_settings().service_hub.offline_lock,
                }
            });

            let http = HttpClient::new(Arc::new(AtomicBool::new(initial_offline)))
                .map_err(|e| Box::new(e) as Box<dyn std::error::Error>)?;

            // Single-DEK envelope encryption: Keychain on macOS release builds,
            // 0600 restricted file fallback for dev/ad-hoc/Linux.
            let secrets = init_secret_vault(db.clone(), &data_dir)
                .map_err(|e| Box::new(e) as Box<dyn std::error::Error>)?;

            let mineru_home = data_dir.join("mineru");
            let mineru_cfg = MinerULaunchConfig::default_m1_pro_16gb(mineru_home, String::new());

            app.manage(AppState {
                db,
                http,
                secrets: Arc::new(secrets),
                asset_root,
                memory_guard: Arc::new(Mutex::new(MemoryGuard::new_m1_pro_16gb())),
                scheduler: PriorityScheduler::default(),
                mineru: Arc::new(tokio::sync::Mutex::new(MinerUManager::new(mineru_cfg))),
            });
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            commands::get_settings,
            commands::save_settings,
            commands::set_offline_lock,
            commands::get_presets,
            commands::list_providers,
            commands::get_secret_status,
            commands::set_secret,
            commands::delete_secret,
            commands::get_app_info,
            commands::get_memory_budget,
            commands::list_model_catalog,
            commands::set_model_source,
            commands::download_model,
            commands::list_parse_jobs,
            commands::cancel_parse_job,
            commands::update_viewport_priority,
            commands::check_mineru_health,
        ])
        .run(tauri::generate_context!())
        .expect("Folio 启动失败");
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
                let has_existing_secrets = match tauri::async_runtime::block_on(db.list_secret_ids())
                {
                    Ok(ids) => !ids.is_empty(),
                    Err(db_err) => {
                        tracing::error!(
                            error = %db_err,
                            "检查 secrets 表状态失败，拒绝回退到文件主密钥"
                        );
                        return Err(err);
                    }
                };
                if has_existing_secrets {
                    tracing::error!(
                        "数据库已存在加密密钥，拒绝生成新的文件主密钥以免造成混合 DEK 损坏"
                    );
                    return Err(err);
                }
                let allow_file_dek = std::env::var("FOLIO_ALLOW_FILE_DEK")
                    .map(|v| v == "1")
                    .unwrap_or(false);
                if !allow_file_dek {
                    return Err(err);
                }
                tracing::warn!(
                    "已显式设置 FOLIO_ALLOW_FILE_DEK=1 且 secrets 表为空，回退到受限权限文件主密钥"
                );
            }
        }
    }
    let file_store = FileDekStore::new(data_dir.join("master.dek"));
    SecretVault::open(db, &file_store)
}

pub mod commands;
pub mod protocol;

use std::sync::atomic::AtomicBool;
use std::sync::Arc;

use commands::AppState;
use folio_core::{default_app_settings, AppSettings, DbHandle, FileDekStore, HttpClient, SecretVault};
use tauri::Manager;

#[cfg_attr(mobile, tauri::mobile_entry_point)]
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

            app.manage(AppState {
                db,
                http,
                secrets: Arc::new(secrets),
                asset_root,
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
        if let Ok(vault) = SecretVault::open(db.clone(), &store) {
            return Ok(vault);
        }
    }
    let file_store = FileDekStore::new(data_dir.join("master.dek"));
    SecretVault::open(db, &file_store)
}

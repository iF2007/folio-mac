use std::path::PathBuf;
use std::sync::Arc;

use folio_core::{
    active_cloud_count, default_app_settings, provider_presets, scene_preset_config, AppSettings,
    DbHandle, HttpClient, KeyStatus, PresetId, ProviderProfile, SecretVault, ServiceHubConfig,
};
use serde::Serialize;
use tauri::State;

pub const SETTINGS_DB_KEY: &str = "app_settings_v1";

pub struct AppState {
    pub db: DbHandle,
    pub http: HttpClient,
    pub secrets: Arc<SecretVault>,
    pub asset_root: PathBuf,
}

#[derive(Debug, Clone, Serialize)]
pub struct AppInfo {
    pub name: String,
    pub version: String,
    pub platform: String,
    pub arch: String,
    pub target_baseline: String,
    pub active_cloud_count: usize,
    pub offline_lock: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct PresetBundle {
    pub local_offline: ServiceHubConfig,
    pub hybrid_fast: ServiceHubConfig,
    pub cloud_lite: ServiceHubConfig,
}

#[tauri::command]
pub async fn get_settings(state: State<'_, AppState>) -> Result<AppSettings, String> {
    match state
        .db
        .get_setting(SETTINGS_DB_KEY.to_string())
        .await
        .map_err(|e| e.to_string())?
    {
        Some(raw) => serde_json::from_str(&raw).map_err(|e| e.to_string()),
        None => Ok(default_app_settings()),
    }
}

#[tauri::command]
pub async fn save_settings(
    state: State<'_, AppState>,
    settings: AppSettings,
) -> Result<AppSettings, String> {
    let target_lock = settings.service_hub.offline_lock;
    if target_lock {
        state.http.set_offline_lock(true);
    }
    let json = serde_json::to_string(&settings).map_err(|e| e.to_string())?;
    state
        .db
        .set_setting(SETTINGS_DB_KEY.to_string(), json)
        .await
        .map_err(|e| e.to_string())?;
    if !target_lock {
        state.http.set_offline_lock(false);
    }
    Ok(settings)
}

#[tauri::command]
pub async fn set_offline_lock(
    state: State<'_, AppState>,
    locked: bool,
) -> Result<bool, String> {
    if locked {
        state.http.set_offline_lock(true);
    }
    let mut settings = get_settings(state.clone()).await?;
    settings.service_hub.offline_lock = locked;
    let json = serde_json::to_string(&settings).map_err(|e| e.to_string())?;
    state
        .db
        .set_setting(SETTINGS_DB_KEY.to_string(), json)
        .await
        .map_err(|e| e.to_string())?;
    if !locked {
        state.http.set_offline_lock(false);
    }
    Ok(locked)
}

#[tauri::command]
pub fn get_presets() -> PresetBundle {
    PresetBundle {
        local_offline: scene_preset_config(PresetId::LocalOffline),
        hybrid_fast: scene_preset_config(PresetId::HybridFast),
        cloud_lite: scene_preset_config(PresetId::CloudLite),
    }
}

#[tauri::command]
pub fn list_providers() -> Vec<ProviderProfile> {
    provider_presets()
}

#[tauri::command]
pub async fn get_secret_status(
    state: State<'_, AppState>,
    key_ids: Vec<String>,
) -> Result<Vec<KeyStatus>, String> {
    state
        .secrets
        .key_status(&key_ids)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn set_secret(
    state: State<'_, AppState>,
    key_id: String,
    value: String,
) -> Result<KeyStatus, String> {
    let trimmed_id = key_id.trim();
    if trimmed_id.is_empty() {
        return Err("密钥标识不能为空。".to_string());
    }
    if value.trim().is_empty() {
        return Err("密钥值不能为空。".to_string());
    }
    state
        .secrets
        .set_key(trimmed_id, &value)
        .await
        .map_err(|e| e.to_string())?;
    Ok(KeyStatus {
        key_id: trimmed_id.to_string(),
        configured: true,
    })
}

#[tauri::command]
pub async fn delete_secret(
    state: State<'_, AppState>,
    key_id: String,
) -> Result<bool, String> {
    state
        .secrets
        .delete_key(key_id.trim())
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn get_app_info(state: State<'_, AppState>) -> Result<AppInfo, String> {
    let settings = get_settings(state.clone()).await?;
    Ok(AppInfo {
        name: "Folio".to_string(),
        version: env!("CARGO_PKG_VERSION").to_string(),
        platform: std::env::consts::OS.to_string(),
        arch: std::env::consts::ARCH.to_string(),
        target_baseline: "M1 Pro 16GB".to_string(),
        active_cloud_count: active_cloud_count(&settings.service_hub),
        offline_lock: state.http.is_offline_locked(),
    })
}

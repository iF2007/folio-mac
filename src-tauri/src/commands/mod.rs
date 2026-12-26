pub mod workspace;
pub use workspace::*;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use folio_core::{
    active_cloud_count, default_app_settings, download_verified_file, find_model_entry,
    list_model_catalog_status, provider_presets, resolve_download_url, resolve_model_target_path,
    sample_system_pressure, scene_preset_config, validate_model_filename, AppSettings, DbHandle,
    DownloadOutcome, HttpClient, JobSnapshot, KeyStatus, McpServerConfig, MdxDictionary,
    MemoryBudgetReport, MemoryGuard, MinerUHealthStatus, MinerUManager, ModelCatalogStatus,
    ModelSource, NativePdfBackend, PresetId, PriorityScheduler, ProviderProfile, SecretVault,
    ServiceHubConfig, TileCache,
};
use serde::Serialize;
use tauri::State;
use tokio_util::sync::CancellationToken;

pub const SETTINGS_DB_KEY: &str = "app_settings_v1";

pub struct AppState {
    pub db: DbHandle,
    pub http: HttpClient,
    pub secrets: Arc<SecretVault>,
    pub data_dir: PathBuf,
    pub asset_root: PathBuf,
    pub memory_guard: Arc<Mutex<MemoryGuard>>,
    pub scheduler: PriorityScheduler,
    pub mineru: Arc<tokio::sync::Mutex<MinerUManager>>,
    pub pdf_backend: Arc<dyn NativePdfBackend>,
    pub tile_cache: Arc<TileCache>,
    pub dict_cache: Arc<Mutex<HashMap<String, Arc<MdxDictionary>>>>,
    pub mcp_config: Arc<Mutex<McpServerConfig>>,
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

fn expand_model_dir(raw: &str) -> PathBuf {
    if let Some(rest) = raw.strip_prefix("~/") {
        if let Some(home) = std::env::var_os("HOME") {
            return PathBuf::from(home).join(rest);
        }
    }
    PathBuf::from(raw)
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

#[tauri::command]
pub async fn get_memory_budget(state: State<'_, AppState>) -> Result<MemoryBudgetReport, String> {
    let settings = get_settings(state.clone()).await?;
    let providers = provider_presets();
    let pressure = sample_system_pressure(settings.service_hub.memory_budget.total_unified_memory_mb);
    let mut guard = state
        .memory_guard
        .lock()
        .map_err(|_| "内存预算状态锁异常。".to_string())?;
    guard.set_pressure_level(pressure);
    Ok(guard.calculate_budget_report(&settings.service_hub, &providers))
}

#[tauri::command]
pub async fn list_model_catalog(
    state: State<'_, AppState>,
) -> Result<Vec<ModelCatalogStatus>, String> {
    let settings = get_settings(state.clone()).await?;
    let dir = expand_model_dir(&settings.service_hub.model_dir);
    Ok(list_model_catalog_status(&dir, settings.service_hub.model_source))
}

#[tauri::command]
pub async fn set_model_source(
    state: State<'_, AppState>,
    source: ModelSource,
) -> Result<ServiceHubConfig, String> {
    let mut settings = get_settings(state.clone()).await?;
    settings.service_hub.model_source = source;
    let saved = save_settings(state, settings).await?;
    Ok(saved.service_hub)
}

#[tauri::command]
pub async fn download_model(
    state: State<'_, AppState>,
    model_id: String,
    filename: String,
) -> Result<DownloadOutcome, String> {
    let _validated = validate_model_filename(&filename).map_err(|e| e.to_string())?;
    let settings = get_settings(state.clone()).await?;
    let entry = find_model_entry(&model_id)
        .ok_or_else(|| format!("未知模型标识：{model_id}。"))?;
    let url = resolve_download_url(&entry, &filename, settings.service_hub.model_source)
        .map_err(|e| e.to_string())?;

    let spec = entry
        .default_files
        .iter()
        .find(|f| f.filename == filename);
    let model_dir = expand_model_dir(&settings.service_hub.model_dir);
    let target = resolve_model_target_path(&model_dir, &entry.id, &filename)
        .map_err(|e| e.to_string())?;

    download_verified_file(
        &state.http,
        settings.service_hub.model_source,
        &url,
        &target,
        spec.and_then(|s| s.size_bytes),
        spec.and_then(|s| s.sha256.as_deref()),
        CancellationToken::new(),
    )
    .await
    .map_err(|e| e.to_string())
}

#[tauri::command]
pub fn list_parse_jobs(state: State<'_, AppState>) -> Vec<JobSnapshot> {
    state.scheduler.list_jobs()
}

#[tauri::command]
pub fn cancel_parse_job(state: State<'_, AppState>, job_id: String) -> bool {
    state.scheduler.cancel(&job_id)
}

#[tauri::command]
pub fn update_viewport_priority(
    state: State<'_, AppState>,
    book_id: String,
    visible_pages: Vec<u32>,
) {
    state.scheduler.update_viewport(&book_id, &visible_pages);
}

#[tauri::command]
pub async fn check_mineru_health(state: State<'_, AppState>) -> Result<MinerUHealthStatus, String> {
    let mgr = state.mineru.lock().await;
    Ok(mgr.check_health(&state.http).await)
}

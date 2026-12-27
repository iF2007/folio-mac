pub mod workspace;
pub use workspace::*;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use folio_core::{
    active_cloud_count, default_app_settings, download_verified_file, existing_download_outcome,
    expand_user_path, find_model_entry, inspect_local_runtime_with_sync, is_mineru_pack,
    list_hf_repo_files, list_model_catalog_status_with_mineru, load_or_create_engine_config,
    loose_series_match, migrate_legacy_model_id, mineru_models_dir, normalize_hf_repo,
    provider_presets, recommended_app_safe_limit_mb, resolve_download_url,
    resolve_hf_repo_file_url, resolve_model_target_path, sample_system_pressure,
    save_engine_config, scene_preset_config, sync_mineru_packs, validate_model_filename,
    AppSettings, DbHandle, DownloadOutcome, HfModelPreview, HttpClient, JobSnapshot, KeyStatus,
    LocalRuntimeStatus, McpServerConfig, McpServerHandle, MdxDictionary, MemoryBudgetReport,
    MemoryGuard, MinerUHealthStatus, MinerUManager, MinerUPackChoice, ModelCatalogStatus,
    ModelSource, NativePdfBackend, PresetId, PriorityScheduler, ProviderProfile, SecretVault,
    ServiceHubConfig, TileCache,
};
use serde::Serialize;
use tauri::State;
use tokio_util::sync::CancellationToken;

pub const SETTINGS_DB_KEY: &str = "app_settings_v1";

pub struct AppState {
    pub db: Arc<tokio::sync::RwLock<Option<DbHandle>>>,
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
    pub mcp_server: Arc<tokio::sync::Mutex<Option<McpServerHandle>>>,
    pub download_tokens: Arc<Mutex<HashMap<String, CancellationToken>>>,
    /// Serializes MinerU pack sync so parallel downloads cannot race on hard links.
    pub pack_sync: Arc<Mutex<()>>,
    /// book_id -> absolute source path, used by `folio://tile` to reopen PDFs after restart.
    pub book_paths: Arc<Mutex<HashMap<String, PathBuf>>>,
    /// Last source file read for page parse. Keyed by path, mtime, and length.
    pub source_bytes: Mutex<Option<SourceBytesCache>>,
}

#[derive(Clone)]
pub struct SourceBytesCache {
    pub path: PathBuf,
    pub mtime_secs: u64,
    pub len: u64,
    pub bytes: std::sync::Arc<Vec<u8>>,
}

pub const MCP_CONFIG_DB_KEY: &str = "mcp_config_v1";

impl AppState {
    pub async fn db_handle(&self) -> Result<DbHandle, String> {
        self.db
            .read()
            .await
            .clone()
            .ok_or_else(|| "数据库正在恢复切换中，请稍后重试。".to_string())
    }
}

fn download_key(model_id: &str, filename: &str) -> String {
    serde_json::json!([model_id, filename]).to_string()
}

fn migrate_legacy_route_models(settings: &mut AppSettings) -> bool {
    let mut changed = false;
    for route in &mut settings.service_hub.routes {
        let Some(model_id) = route.model_id.as_deref() else {
            continue;
        };
        let mapped = migrate_legacy_model_id(model_id);
        if let Some(next) = mapped {
            route.model_id = Some(next.to_string());
            changed = true;
        }
    }
    changed
}

struct DownloadTokenGuard {
    tokens: Arc<Mutex<HashMap<String, CancellationToken>>>,
    key: String,
}

impl Drop for DownloadTokenGuard {
    fn drop(&mut self) {
        if let Ok(mut map) = self.tokens.lock() {
            map.remove(&self.key);
        }
    }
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
    load_app_settings(&state).await
}

pub async fn load_app_settings(state: &AppState) -> Result<AppSettings, String> {
    let db = state.db_handle().await?;
    let mut settings = match db
        .get_setting(SETTINGS_DB_KEY.to_string())
        .await
        .map_err(|e| e.to_string())?
    {
        Some(raw) => match serde_json::from_str::<AppSettings>(&raw) {
            Ok(mut parsed) => {
                if migrate_legacy_route_models(&mut parsed) {
                    let json = serde_json::to_string(&parsed).map_err(|e| e.to_string())?;
                    db.set_setting(SETTINGS_DB_KEY.to_string(), json)
                        .await
                        .map_err(|e| e.to_string())?;
                }
                parsed
            }
            Err(err) => {
                tracing::warn!(error = %err, "设置 JSON 损坏，回退到默认设置以免阻塞书库加载");
                default_app_settings()
            }
        },
        None => default_app_settings(),
    };
    overlay_live_memory_budget(&mut settings);
    overlay_engine_config(state, &mut settings);
    Ok(settings)
}

fn overlay_live_memory_budget(settings: &mut AppSettings) {
    let Some(total) = host_memory_mb() else {
        return;
    };
    overlay_memory_budget_for_host(settings, total);
}

pub(crate) fn device_profile_for_host_mb(total_mb: u32) -> String {
    if (15_000..=17_500).contains(&total_mb) {
        "M1 Pro 16GB".to_string()
    } else {
        format!("{:.0} GB", (total_mb as f64) / 1024.0)
    }
}

fn overlay_memory_budget_for_host(settings: &mut AppSettings, total: u32) {
    let budget = &mut settings.service_hub.memory_budget;
    let previous_total = budget.total_unified_memory_mb;
    let legacy_85pct = (((total as u64) * 85 / 100) as u32).max(2_048);
    budget.total_unified_memory_mb = total;
    if previous_total != total
        || budget.app_safe_limit_mb > total
        || budget.app_safe_limit_mb == legacy_85pct
    {
        budget.app_safe_limit_mb = recommended_app_safe_limit_mb(total);
    }
    budget.device_profile = device_profile_for_host_mb(total);
}

#[tauri::command]
pub async fn save_settings(
    state: State<'_, AppState>,
    settings: AppSettings,
) -> Result<AppSettings, String> {
    save_settings_inner(&state, settings).await
}

pub(crate) async fn save_settings_inner(
    state: &AppState,
    settings: AppSettings,
) -> Result<AppSettings, String> {
    let db = state.db_handle().await?;
    let was_locked = state.http.is_offline_locked();
    let prev_tier_ceiling = { state.mineru.lock().await.config().tier_ceiling };
    let target_lock = settings.service_hub.offline_lock;
    let json = serde_json::to_string(&settings).map_err(|e| e.to_string())?;
    // Validate and persist engine fields BEFORE mutating SQLite or offline-lock state so
    // out-of-range values fail atomically without polluting `app_settings_v1`.
    persist_engine_fields_from_settings(state, &settings)?;
    if target_lock {
        state.http.set_offline_lock(true);
    }
    if let Err(err) = db.set_setting(SETTINGS_DB_KEY.to_string(), json).await {
        state.http.set_offline_lock(was_locked);
        return Err(err.to_string());
    }
    if !target_lock {
        state.http.set_offline_lock(false);
    }
    apply_runtime_settings(state, &settings).await;
    let locked_now = !was_locked && target_lock;
    let tier_upgraded = settings.service_hub.default_parse_tier > prev_tier_ceiling;
    if locked_now || tier_upgraded {
        restart_running_mineru_if_active(state).await;
    }
    Ok(settings)
}

pub async fn apply_runtime_settings(state: &AppState, settings: &AppSettings) {
    state
        .scheduler
        .set_preload_radius(u32::from(settings.typography.preload_pages));
    let mineru_home = state.data_dir.join("mineru");
    let cfg = mineru_launch_config(mineru_home, settings, &state.data_dir);
    let mut mgr = state.mineru.lock().await;
    mgr.set_config(cfg);
}

pub(crate) async fn restart_running_mineru_if_active(state: &AppState) {
    let mut mgr = state.mineru.lock().await;
    if !mgr.is_running() {
        return;
    }
    mgr.stop().await;
    let start_res = {
        let _sync = state.pack_sync.lock().unwrap_or_else(|e| e.into_inner());
        mgr.start()
    };
    if let Err(err) = start_res {
        tracing::warn!(error = %err, "配置变更后重启本地 MinerU 失败");
    }
}

fn overlay_engine_config(state: &AppState, settings: &mut AppSettings) {
    let Ok(engine) = load_or_create_engine_config(&state.data_dir) else {
        return;
    };
    settings.service_hub.image_analysis_enabled = engine.mineru.image_analysis;
    settings.service_hub.memory_budget.pdf_render_dpi = engine.mineru.pdf_render_dpi;
    settings.service_hub.memory_budget.auto_upscale = engine.mineru.auto_upscale;
    settings.service_hub.memory_budget.processing_window_size =
        engine.mineru.processing_window_size;
    settings.service_hub.memory_budget.max_concurrent_windows =
        engine.mineru.max_concurrent_windows;
}

fn persist_engine_fields_from_settings(
    state: &AppState,
    settings: &AppSettings,
) -> Result<(), String> {
    let mut engine = load_or_create_engine_config(&state.data_dir).map_err(|e| e.to_string())?;
    engine.mineru.tier_ceiling = engine
        .mineru
        .tier_ceiling
        .max(settings.service_hub.default_parse_tier);
    engine.mineru.image_analysis = settings.service_hub.image_analysis_enabled;
    engine.mineru.pdf_render_dpi = settings.service_hub.memory_budget.pdf_render_dpi;
    engine.mineru.auto_upscale = settings.service_hub.memory_budget.auto_upscale;
    engine.mineru.processing_window_size =
        settings.service_hub.memory_budget.processing_window_size;
    engine.mineru.max_concurrent_windows =
        settings.service_hub.memory_budget.max_concurrent_windows;
    save_engine_config(&state.data_dir, &engine).map_err(|e| e.to_string())
}

pub fn mineru_launch_config(
    mineru_home: std::path::PathBuf,
    settings: &AppSettings,
    data_dir: &std::path::Path,
) -> folio_core::MinerULaunchConfig {
    let mut cfg = folio_core::MinerULaunchConfig::default_m1_pro_16gb(mineru_home, String::new());
    cfg.binary_path = folio_core::resolve_mineru_api_binary();
    cfg.tier = settings.service_hub.default_parse_tier;
    cfg.model_dir = expand_user_path(&settings.service_hub.model_dir);
    cfg.model_source = settings.service_hub.model_source;
    cfg.offline_lock = settings.service_hub.offline_lock;
    cfg.disable_image_analysis = !settings.service_hub.image_analysis_enabled;
    cfg.pdf_render_dpi = settings.service_hub.memory_budget.pdf_render_dpi;
    cfg.auto_upscale = settings.service_hub.memory_budget.auto_upscale;
    cfg.processing_window_size = settings.service_hub.memory_budget.processing_window_size;
    cfg.max_concurrent_windows = settings.service_hub.memory_budget.max_concurrent_windows;
    match load_or_create_engine_config(data_dir) {
        Ok(engine) => cfg.apply_engine_config(&engine),
        Err(err) => tracing::warn!(error = %err, "folio.yaml 无效，继续使用内置 MinerU 默认值"),
    }
    cfg.tier_ceiling = cfg
        .tier_ceiling
        .max(settings.service_hub.default_parse_tier);
    cfg
}

#[tauri::command]
pub async fn set_offline_lock(state: State<'_, AppState>, locked: bool) -> Result<bool, String> {
    let db = state.db_handle().await?;
    let mut settings = load_app_settings(&state).await?;
    let was_locked = state.http.is_offline_locked() || settings.service_hub.offline_lock;
    if locked {
        state.http.set_offline_lock(true);
    }
    settings.service_hub.offline_lock = locked;
    let json = serde_json::to_string(&settings).map_err(|e| e.to_string())?;
    db.set_setting(SETTINGS_DB_KEY.to_string(), json)
        .await
        .map_err(|e| e.to_string())?;
    if !locked {
        state.http.set_offline_lock(false);
    }
    apply_runtime_settings(&state, &settings).await;
    if !was_locked && locked {
        restart_running_mineru_if_active(&state).await;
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
pub async fn delete_secret(state: State<'_, AppState>, key_id: String) -> Result<bool, String> {
    state
        .secrets
        .delete_key(key_id.trim())
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn get_app_info(state: State<'_, AppState>) -> Result<AppInfo, String> {
    let settings = load_app_settings(&state).await?;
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
    let settings = load_app_settings(&state).await?;
    let providers = provider_presets();
    let host_mb =
        host_memory_mb().unwrap_or(settings.service_hub.memory_budget.total_unified_memory_mb);
    let pressure = sample_system_pressure(host_mb);
    let mut guard = state.memory_guard.lock().unwrap_or_else(|e| e.into_inner());
    guard.set_pressure_level(pressure);
    Ok(guard.calculate_budget_report(&settings.service_hub, &providers))
}

pub fn host_memory_mb() -> Option<u32> {
    #[cfg(target_os = "macos")]
    {
        let output = std::process::Command::new("sysctl")
            .args(["-n", "hw.memsize"])
            .output()
            .ok()?;
        let raw = String::from_utf8_lossy(&output.stdout);
        let bytes: u64 = raw.trim().parse().ok()?;
        Some((bytes / (1024 * 1024)) as u32)
    }
    #[cfg(not(target_os = "macos"))]
    {
        None
    }
}

#[tauri::command]
pub async fn list_model_catalog(
    state: State<'_, AppState>,
) -> Result<Vec<ModelCatalogStatus>, String> {
    let settings = load_app_settings(&state).await?;
    let dir = expand_user_path(&settings.service_hub.model_dir);
    let mineru_models = mineru_models_dir();
    {
        let _sync = state.pack_sync.lock().unwrap_or_else(|e| e.into_inner());
        let _ = sync_mineru_packs(&mineru_models, &dir);
    }
    Ok(list_model_catalog_status_with_mineru(
        &dir,
        &mineru_models,
        settings.service_hub.model_source,
    ))
}

#[tauri::command]
pub async fn set_model_source(
    state: State<'_, AppState>,
    source: ModelSource,
) -> Result<ServiceHubConfig, String> {
    let mut settings = load_app_settings(&state).await?;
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
    let settings = load_app_settings(&state).await?;
    let entry = find_model_entry(&model_id).ok_or_else(|| format!("未知模型标识：{model_id}。"))?;
    let url = resolve_download_url(&entry, &filename, settings.service_hub.model_source)
        .map_err(|e| e.to_string())?;

    let spec = entry.default_files.iter().find(|f| f.filename == filename);
    let model_dir = expand_user_path(&settings.service_hub.model_dir);
    if is_mineru_pack(&entry.id) {
        let _sync = state.pack_sync.lock().unwrap_or_else(|e| e.into_inner());
        let _ = sync_mineru_packs(&mineru_models_dir(), &model_dir);
    }
    let target =
        resolve_model_target_path(&model_dir, &entry.id, &filename).map_err(|e| e.to_string())?;
    if let Some(existing) = existing_download_outcome(&target, spec.and_then(|s| s.size_bytes)) {
        return Ok(existing);
    }

    let key = download_key(&model_id, &filename);
    let cancel = CancellationToken::new();
    {
        let mut map = state
            .download_tokens
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if let Some(prev) = map.insert(key.clone(), cancel.clone()) {
            prev.cancel();
        }
    }
    let _guard = DownloadTokenGuard {
        tokens: Arc::clone(&state.download_tokens),
        key,
    };

    let outcome = download_verified_file(
        &state.http,
        settings.service_hub.model_source,
        &url,
        &target,
        spec.and_then(|s| s.size_bytes),
        spec.and_then(|s| s.sha256.as_deref()),
        cancel,
    )
    .await
    .map_err(|e| e.to_string())?;

    Ok(outcome)
}

#[tauri::command]
pub async fn preview_hf_model_variant(
    state: State<'_, AppState>,
    catalog_model_id: String,
    repo: String,
) -> Result<HfModelPreview, String> {
    let settings = load_app_settings(&state).await?;
    let repo = normalize_hf_repo(&repo).map_err(|e| e.to_string())?;
    let files = list_hf_repo_files(&state.http, settings.service_hub.model_source, &repo)
        .await
        .map_err(|e| e.to_string())?;
    Ok(HfModelPreview {
        series_match: loose_series_match(&catalog_model_id, &repo),
        repo,
        files,
    })
}

#[tauri::command]
pub async fn download_hf_model_file(
    state: State<'_, AppState>,
    catalog_model_id: String,
    repo: String,
    filename: String,
    confirmed: bool,
) -> Result<DownloadOutcome, String> {
    let _validated = validate_model_filename(&filename).map_err(|e| e.to_string())?;
    let settings = load_app_settings(&state).await?;
    let repo = normalize_hf_repo(&repo).map_err(|e| e.to_string())?;
    if !confirmed && !loose_series_match(&catalog_model_id, &repo) {
        return Err(folio_core::ModelHubError::SeriesNeedsConfirm.to_string());
    }
    let url = resolve_hf_repo_file_url(settings.service_hub.model_source, &repo, &filename)
        .map_err(|e| e.to_string())?;
    let model_dir = expand_user_path(&settings.service_hub.model_dir);
    let target =
        resolve_model_target_path(&model_dir, &repo, &filename).map_err(|e| e.to_string())?;
    if let Some(existing) = existing_download_outcome(&target, None) {
        return Ok(existing);
    }

    let key = download_key(&repo, &filename);
    let cancel = CancellationToken::new();
    {
        let mut map = state
            .download_tokens
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if let Some(prev) = map.insert(key.clone(), cancel.clone()) {
            prev.cancel();
        }
    }
    let _guard = DownloadTokenGuard {
        tokens: Arc::clone(&state.download_tokens),
        key,
    };

    download_verified_file(
        &state.http,
        settings.service_hub.model_source,
        &url,
        &target,
        None,
        None,
        cancel,
    )
    .await
    .map_err(|e| e.to_string())
}

#[tauri::command]
pub fn cancel_model_download(
    state: State<'_, AppState>,
    model_id: String,
    filename: String,
) -> bool {
    let key = download_key(&model_id, &filename);
    let mut map = state
        .download_tokens
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if let Some(token) = map.remove(&key) {
        token.cancel();
        true
    } else {
        false
    }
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

#[derive(Debug, Clone, serde::Serialize)]
pub struct SetupStatus {
    pub runtime: LocalRuntimeStatus,
    pub setup: folio_core::SetupPreferences,
    pub mineru_reachable: bool,
    pub local_ocr: bool,
    pub show_setup: bool,
}

#[tauri::command]
pub async fn get_setup_status(
    state: State<'_, AppState>,
    pack_choice: Option<MinerUPackChoice>,
) -> Result<SetupStatus, String> {
    let settings = load_app_settings(&state).await?;
    let engine = load_or_create_engine_config(&state.data_dir).unwrap_or_default();
    let model_dir = expand_user_path(&settings.service_hub.model_dir);
    {
        let _sync = state.pack_sync.lock().unwrap_or_else(|e| e.into_inner());
        let _ = sync_mineru_packs(&mineru_models_dir(), &model_dir);
    }
    let runtime = inspect_local_runtime_with_sync(
        &model_dir,
        &engine,
        settings.service_hub.default_parse_tier,
        pack_choice.unwrap_or(settings.setup.pack_choice),
        false,
    );
    let mineru_reachable = {
        let mgr = state.mineru.lock().await;
        mgr.check_health(&state.http).await.reachable
    };
    let local_ocr = settings.service_hub.routes.iter().any(|route| {
        route.capability == folio_core::CapabilityId::Ocr
            && route.enabled
            && route.provider_id.as_deref() == Some("mineru_local")
    });
    let show_setup = local_ocr
        && !runtime.runtime_ready
        && !settings.setup.completed
        && !settings.setup.deferred;
    Ok(SetupStatus {
        runtime,
        setup: settings.setup,
        mineru_reachable,
        local_ocr,
        show_setup,
    })
}

#[tauri::command]
pub async fn check_mineru_health(state: State<'_, AppState>) -> Result<MinerUHealthStatus, String> {
    let mgr = state.mineru.lock().await;
    let mut health = mgr.check_health(&state.http).await;
    if !health.reachable {
        health.status = localize_mineru_status(&health.status);
    }
    Ok(health)
}

pub(crate) fn format_mineru_start_error(err: &folio_core::MinerUError) -> String {
    let msg = err.to_string();
    if msg.contains("No such file") || msg.contains("not found") || msg.contains("os error 2") {
        "未找到 mineru-api。请先安装 MinerU 4.5.6，并确认 mineru-api 在 PATH 中。".to_string()
    } else {
        format!("MinerU 启动失败：{msg}")
    }
}

pub(crate) fn localize_mineru_status(status: &str) -> String {
    if status.contains("error sending request") || status.contains("Connection refused") {
        "本地服务未响应，请确认 MinerU 已安装并成功启动。".to_string()
    } else {
        status.to_string()
    }
}

pub(crate) async fn start_mineru_and_wait(
    state: &AppState,
    mgr: &mut MinerUManager,
    timeout: std::time::Duration,
    fail_prefix: &str,
) -> Result<MinerUHealthStatus, String> {
    {
        let _sync = state.pack_sync.lock().unwrap_or_else(|e| e.into_inner());
        mgr.start().map_err(|e| format_mineru_start_error(&e))?;
    }
    match mgr.wait_ready(&state.http, timeout).await {
        Ok(health) => Ok(health),
        Err(err) => {
            let health = mgr.check_health(&state.http).await;
            if health.reachable {
                return Ok(health);
            }
            let tail = mgr.last_stderr_tail();
            let stderr_note = if tail.is_empty() {
                String::new()
            } else {
                format!("；{}", tail.join(" | "))
            };
            Err(format!(
                "{fail_prefix}：{}{}（{}）",
                localize_mineru_status(&health.status),
                stderr_note,
                err
            ))
        }
    }
}

#[tauri::command]
pub async fn start_mineru(state: State<'_, AppState>) -> Result<MinerUHealthStatus, String> {
    let mut mgr = state.mineru.lock().await;
    start_mineru_and_wait(
        &state,
        &mut mgr,
        std::time::Duration::from_secs(90),
        "MinerU 已尝试启动，但健康检查未通过",
    )
    .await
}

#[tauri::command]
pub async fn stop_mineru(state: State<'_, AppState>) -> Result<(), String> {
    let mut mgr = state.mineru.lock().await;
    mgr.stop().await;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expand_model_dir_expands_tilde_prefix_only() {
        let expanded = expand_user_path("~/Library/Application Support/Folio/models");
        if let Some(home) = std::env::var_os("HOME") {
            assert_eq!(
                expanded,
                PathBuf::from(home).join("Library/Application Support/Folio/models")
            );
        }
        assert_eq!(
            expand_user_path("/opt/models"),
            PathBuf::from("/opt/models")
        );
        assert_eq!(
            expand_user_path("~other/models"),
            PathBuf::from("~other/models")
        );
    }

    #[test]
    fn download_key_namespaces_model_and_filename() {
        assert_eq!(
            download_key("MinerU-4.5_models_onnx", "Table/unet.onnx"),
            "[\"MinerU-4.5_models_onnx\",\"Table/unet.onnx\"]"
        );
        assert_ne!(download_key("a", "b::c"), download_key("a::b", "c"));
    }

    #[test]
    fn overlay_memory_budget_uses_recommended_8704_mb_for_16gb_and_heals_legacy_85pct() {
        let mut settings = default_app_settings();
        settings.service_hub.memory_budget.total_unified_memory_mb = 16_384;
        settings.service_hub.memory_budget.app_safe_limit_mb = 13_926; // legacy buggy 85%
        overlay_memory_budget_for_host(&mut settings, 16_384);
        assert_eq!(settings.service_hub.memory_budget.app_safe_limit_mb, 8_704);

        // Preserve intentional custom limit below host total.
        settings.service_hub.memory_budget.app_safe_limit_mb = 7_168;
        overlay_memory_budget_for_host(&mut settings, 16_384);
        assert_eq!(settings.service_hub.memory_budget.app_safe_limit_mb, 7_168);

        // Host change recalculates via recommended_app_safe_limit_mb.
        overlay_memory_budget_for_host(&mut settings, 32_768);
        assert_eq!(
            settings.service_hub.memory_budget.app_safe_limit_mb,
            recommended_app_safe_limit_mb(32_768)
        );
    }

    #[test]
    fn mineru_launch_config_links_tier_ceiling_and_strict_offline_lock() {
        let dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../target/test_tmp")
            .join(format!("mineru_cfg_{}", folio_core::new_uuid()));
        std::fs::create_dir_all(&dir).unwrap();

        let mut engine = folio_core::FolioEngineConfig::default();
        engine.mineru.tier_ceiling = folio_core::ParseTier::Basic;
        save_engine_config(&dir, &engine).unwrap();

        let mut settings = default_app_settings();
        settings.service_hub.default_parse_tier = folio_core::ParseTier::Advanced;
        settings.service_hub.model_source = ModelSource::Huggingface;
        settings.service_hub.offline_lock = true;

        let cfg = mineru_launch_config(dir.join("mineru"), &settings, &dir);
        assert_eq!(cfg.tier_ceiling, folio_core::ParseTier::Advanced);
        assert!(cfg.offline_lock);
        assert_eq!(cfg.effective_model_source(), ModelSource::Local);

        let env = folio_core::build_mineru_env(&cfg);
        assert_eq!(
            env.get("MINERU_MODEL_SOURCE").map(String::as_str),
            Some("local")
        );
        assert_eq!(env.get("HF_HUB_OFFLINE").map(String::as_str), Some("1"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn save_settings_rejects_invalid_engine_fields_before_touching_sqlite_or_offline_lock() {
        let dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../target/test_tmp")
            .join(format!("save_settings_atomic_{}", folio_core::new_uuid()));
        let asset_root = dir.join("library");
        std::fs::create_dir_all(&asset_root).unwrap();

        let db = DbHandle::open(dir.join("folio.db")).unwrap();
        let http = HttpClient::new(Arc::new(std::sync::atomic::AtomicBool::new(false))).unwrap();
        let secrets =
            SecretVault::open(db.clone(), &folio_core::InMemoryDekStore::new_random()).unwrap();
        let mineru_cfg =
            folio_core::MinerULaunchConfig::default_m1_pro_16gb(dir.join("mineru"), String::new());
        let state = AppState {
            db: Arc::new(tokio::sync::RwLock::new(Some(db))),
            http,
            secrets: Arc::new(secrets),
            data_dir: dir.clone(),
            asset_root,
            memory_guard: Arc::new(Mutex::new(MemoryGuard::new_m1_pro_16gb())),
            scheduler: PriorityScheduler::default(),
            mineru: Arc::new(tokio::sync::Mutex::new(MinerUManager::new(mineru_cfg))),
            pdf_backend: Arc::new(folio_core::FallbackPdfBackend),
            tile_cache: Arc::new(TileCache::default()),
            dict_cache: Arc::new(Mutex::new(HashMap::new())),
            mcp_config: Arc::new(Mutex::new(McpServerConfig::default())),
            mcp_server: Arc::new(tokio::sync::Mutex::new(None)),
            download_tokens: Arc::new(Mutex::new(HashMap::new())),
            pack_sync: Arc::new(Mutex::new(())),
            book_paths: Arc::new(Mutex::new(HashMap::new())),
            source_bytes: Mutex::new(None),
        };

        // Seed valid baseline settings first.
        let mut baseline = default_app_settings();
        baseline.service_hub.offline_lock = false;
        baseline.service_hub.memory_budget.pdf_render_dpi = 168;
        save_settings_inner(&state, baseline.clone()).await.unwrap();

        // Attempt to save invalid DPI + toggled offline_lock: must fail BEFORE writing SQLite.
        let mut invalid = baseline.clone();
        invalid.service_hub.offline_lock = true;
        invalid.service_hub.memory_budget.pdf_render_dpi = 999;
        let err = save_settings_inner(&state, invalid).await.unwrap_err();
        assert!(err.contains("pdf_render_dpi"), "unexpected err: {err}");

        assert!(!state.http.is_offline_locked());
        let persisted: AppSettings = serde_json::from_str(
            &state
                .db_handle()
                .await
                .unwrap()
                .get_setting(SETTINGS_DB_KEY.to_string())
                .await
                .unwrap()
                .unwrap(),
        )
        .unwrap();
        assert_eq!(persisted.service_hub.memory_budget.pdf_render_dpi, 168);
        assert!(!persisted.service_hub.offline_lock);

        // Saving a higher default_parse_tier updates mineru config ceiling.
        let mut upgraded = baseline;
        upgraded.service_hub.default_parse_tier = folio_core::ParseTier::Advanced;
        save_settings_inner(&state, upgraded).await.unwrap();
        assert_eq!(
            state.mineru.lock().await.config().tier_ceiling,
            folio_core::ParseTier::Advanced
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}

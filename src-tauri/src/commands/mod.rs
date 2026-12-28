pub mod workspace;
pub use workspace::*;

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU16, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use folio_core::{
    active_cloud_count, build_mineru_api_args, check_mineru_health_endpoint, default_app_settings,
    download_verified_file_with_progress, effective_mineru_tier_ceiling,
    ensure_mineru_complete_manifests, existing_download_outcome_checked, expand_user_path,
    find_model_entry, inspect_local_runtime_for_mirror, is_mineru_pack, is_model_installed,
    legacy_folio_model_dir, list_hf_repo_files, list_model_catalog_status_with_mineru,
    load_or_create_engine_config, loose_series_match, migrate_legacy_model_id, mineru_models_dir,
    mineru_version_near, mineru_version_supported, normalize_hf_repo, provider_presets,
    proxy_subprocess_env, reclaim_mineru_listener, recommended_app_safe_limit_mb,
    required_mineru_model_ids, resolve_download_url, resolve_hf_repo_file_url,
    resolve_install_command_spec, resolve_installed_model_dir, resolve_model_target_path,
    sample_system_pressure, save_engine_config, scene_preset_config, sync_mineru_packs,
    validate_custom_headers, validate_model_filename, validate_proxy_config,
    wait_mineru_ready_unlocked, AppSettings, CapabilityId, DbHandle, DownloadOutcome,
    FolioEngineConfig, HfModelPreview, HttpClient, JobSnapshot, KeyStatus, LocalRuntimeStatus,
    McpServerConfig, McpServerHandle, MdxDictionary, MemoryBudgetReport, MemoryGuard, MinerUError,
    MinerUHealthStatus, MinerUInstallPlan, MinerULaunchConfig, MinerUManager, MinerUPackChoice,
    MinerUSmallBackend, MinerUVlmEngine, ModelCatalogStatus, ModelEntry, ModelSource,
    NativePdfBackend, ParseTier, PresetId, PriorityScheduler, ProviderProfile, ProxyConfig,
    ProxyEnvPlan, PypiMirror, RouteTargetKind, SecretVault, ServiceHubConfig, TileCache,
    PROXY_PASSWORD_SECRET_KEY,
};
use serde::Serialize;
use tauri::{Emitter, State};
use tauri_plugin_opener::OpenerExt;
use tokio::io::{AsyncBufReadExt, AsyncRead, BufReader};
use tokio::process::Command;
use tokio_util::sync::CancellationToken;

pub const SETTINGS_DB_KEY: &str = "app_settings_v1";
pub const MCP_CONFIG_DB_KEY: &str = "mcp_config_v1";

const MODEL_PROGRESS_MIN_BYTES: u64 = 256 * 1024;
const MODEL_PROGRESS_MIN_INTERVAL: Duration = Duration::from_millis(150);
const MAX_INSTALL_LINE_CHARS: usize = 300;
const MAX_INSTALL_RAW_LINE_BYTES: usize = 16 * 1024;
const MAX_INSTALL_TAIL_LINES: usize = 24;

#[derive(Clone)]
pub struct ActiveInstallControl {
    pub cancel: CancellationToken,
    pub active_pgid: Arc<Mutex<Option<u32>>>,
}

pub struct AppState {
    pub db: Arc<tokio::sync::RwLock<Option<DbHandle>>>,
    pub http: HttpClient,
    pub secrets: Arc<SecretVault>,
    pub data_dir: PathBuf,
    pub asset_root: PathBuf,
    pub mineru_models_root: PathBuf,
    pub memory_guard: Arc<Mutex<MemoryGuard>>,
    pub scheduler: PriorityScheduler,
    pub mineru: Arc<tokio::sync::Mutex<MinerUManager>>,
    /// Cached base URL (`http://127.0.0.1:<port>/v1`) so health/tier probes never lock `mineru`.
    pub mineru_base_url: Arc<Mutex<String>>,
    /// Cached port so shutdown can reclaim an unowned listener even if `mineru` lock is busy.
    pub mineru_port: Arc<AtomicU16>,
    /// Serializes MinerU start/stop/restart without holding `mineru` across readiness waits.
    pub mineru_lifecycle: Arc<tokio::sync::Mutex<()>>,
    /// Monotonic epoch bumped by stop/restart/shutdown to preempt queued starts (M1).
    pub mineru_lifecycle_epoch: Arc<AtomicU64>,
    /// Preempts an active `wait_mineru_ready_unlocked` on stop, restart, or shutdown.
    pub mineru_start_cancel: Arc<Mutex<Option<Arc<CancellationToken>>>>,
    /// Re-entrancy guard + cancellation + active child process group for `install_mineru`.
    pub mineru_install_state: Arc<Mutex<Option<ActiveInstallControl>>>,
    /// Coordinates concurrent `SIGTERM`/`SIGINT`/`RunEvent::Exit` shutdown so callers wait
    /// for cleanup completion instead of racing to `exit(0)` early (H1).
    pub shutdown_once: Arc<tokio::sync::OnceCell<()>>,
    pub pdf_backend: Arc<dyn NativePdfBackend>,
    pub tile_cache: Arc<TileCache>,
    pub dict_cache: Arc<Mutex<HashMap<String, Arc<MdxDictionary>>>>,
    pub mcp_config: Arc<Mutex<McpServerConfig>>,
    pub mcp_server: Arc<tokio::sync::Mutex<Option<McpServerHandle>>>,
    pub download_tokens: Arc<Mutex<HashMap<String, Arc<CancellationToken>>>>,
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

impl AppState {
    pub async fn db_handle(&self) -> Result<DbHandle, String> {
        self.db
            .read()
            .await
            .clone()
            .ok_or_else(|| "数据库正在恢复切换中，请稍后重试。".to_string())
    }

    pub fn mineru_base_url(&self) -> String {
        self.mineru_base_url
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub fn set_mineru_endpoint(&self, base_url: String, port: u16) {
        self.mineru_port.store(port, Ordering::SeqCst);
        *self
            .mineru_base_url
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = base_url;
    }

    pub fn cancel_mineru_start(&self) {
        let token = self
            .mineru_start_cancel
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        if let Some(tok) = token {
            tok.cancel();
        }
    }

    /// Bump lifecycle epoch and cancel any active readiness wait so queued starts and
    /// in-flight probes both yield immediately (M1).
    pub fn preempt_mineru_lifecycle(&self) -> u64 {
        let next = self.mineru_lifecycle_epoch.fetch_add(1, Ordering::SeqCst) + 1;
        self.cancel_mineru_start();
        next
    }

    pub fn cancel_mineru_install(&self) -> bool {
        let control = self
            .mineru_install_state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        if let Some(ctrl) = control {
            ctrl.cancel.cancel();
            #[cfg(unix)]
            if let Some(pgid) = *ctrl.active_pgid.lock().unwrap_or_else(|e| e.into_inner()) {
                signal_process_group(pgid, "-TERM");
            }
            true
        } else {
            false
        }
    }

    pub fn cancel_all_downloads(&self) {
        let tokens: Vec<Arc<CancellationToken>> = self
            .download_tokens
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .drain()
            .map(|(_, tok)| tok)
            .collect();
        for tok in tokens {
            tok.cancel();
        }
    }
}

#[cfg(unix)]
fn signal_process_group(pgid: u32, signal: &str) {
    if pgid == 0 {
        return;
    }
    let target = format!("-{pgid}");
    let _ = std::process::Command::new("/bin/kill")
        .args([signal, "--", &target])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

async fn kill_child_process_group(child: &mut tokio::process::Child, pgid: Option<u32>) {
    #[cfg(unix)]
    {
        if let Some(g) = pgid {
            signal_process_group(g, "-TERM");
        }
        let waited = tokio::time::timeout(Duration::from_millis(800), child.wait()).await;
        if let Some(g) = pgid {
            signal_process_group(g, "-KILL");
        }
        if waited.is_err() {
            let _ = child.kill().await;
            let _ = tokio::time::timeout(Duration::from_millis(300), child.wait()).await;
        }
    }
    #[cfg(not(unix))]
    {
        let _ = pgid;
        let _ = child.kill().await;
        let _ = tokio::time::timeout(Duration::from_millis(500), child.wait()).await;
    }
}

/// Ordered, idempotent shutdown cleanup for `SIGTERM`, `SIGINT`, and `RunEvent::Exit` (B5 / H1):
/// Concurrent callers await the same `OnceCell` so a second signal or `RunEvent::Exit`
/// never returns early and calls `exit(0)` mid-cleanup.
pub(crate) async fn shutdown_app_state(state: &AppState) {
    state
        .shutdown_once
        .get_or_init(|| async {
            shutdown_app_state_inner(state).await;
        })
        .await;
}

async fn shutdown_app_state_inner(state: &AppState) {
    state.cancel_all_downloads();

    let install_ctrl = state
        .mineru_install_state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    if let Some(ctrl) = install_ctrl {
        ctrl.cancel.cancel();
        #[cfg(unix)]
        {
            let pgid = { *ctrl.active_pgid.lock().unwrap_or_else(|e| e.into_inner()) };
            if let Some(pgid) = pgid {
                signal_process_group(pgid, "-TERM");
                tokio::time::sleep(Duration::from_millis(150)).await;
                signal_process_group(pgid, "-KILL");
            }
        }
    }

    state.preempt_mineru_lifecycle();

    // `MinerUManager::stop()` uses an 800ms TERM grace + KILL + async `spawn_blocking` reclaim
    // (total <= 1.25s), so a 1.6s budget completes `-pgid` SIGKILL without premature cancellation.
    match tokio::time::timeout(Duration::from_millis(250), state.mineru.lock()).await {
        Ok(mut mgr) => {
            let _ = tokio::time::timeout(Duration::from_millis(1_600), mgr.stop()).await;
        }
        Err(_) => {
            tracing::warn!("退出清理时等待 MinerU 状态锁超时，改用端口进程组回收");
            let port = state.mineru_port.load(Ordering::SeqCst);
            let _ = tokio::time::timeout(
                Duration::from_millis(1_400),
                tokio::task::spawn_blocking(move || reclaim_mineru_listener(port)),
            )
            .await;
        }
    }

    if let Ok(mut mcp_guard) =
        tokio::time::timeout(Duration::from_millis(100), state.mcp_server.lock()).await
    {
        if let Some(handle) = mcp_guard.take() {
            handle.stop();
        }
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

const DEFAULT_MODEL_DIR_DISPLAY: &str = "~/Library/Application Support/com.folio-mac.app/models";
const LEGACY_MODEL_DIR_DISPLAY: &str = "~/Library/Application Support/Folio/models";

/// Normalize empty or legacy pre-alpha.7 default `model_dir` onto the unified bundle path
/// without disturbing explicit custom or isolated test directories.
fn normalize_legacy_model_dir(settings: &mut AppSettings) -> bool {
    let trimmed = settings.service_hub.model_dir.trim();
    let is_legacy = trimmed.is_empty()
        || trimmed == LEGACY_MODEL_DIR_DISPLAY
        || expand_user_path(trimmed) == legacy_folio_model_dir();
    if is_legacy && settings.service_hub.model_dir != DEFAULT_MODEL_DIR_DISPLAY {
        settings.service_hub.model_dir = DEFAULT_MODEL_DIR_DISPLAY.to_string();
        true
    } else {
        false
    }
}

/// Keep local `mineru_local` OCR route's `model_id` aligned with `default_parse_tier`
/// when it uses the canonical `MinerU-4.5-*` naming (G1-N1).
fn sync_local_ocr_route_model_id(settings: &mut AppSettings) -> bool {
    let expected = format!(
        "MinerU-4.5-{}",
        settings.service_hub.default_parse_tier.as_str()
    );
    let mut changed = false;
    for route in &mut settings.service_hub.routes {
        if route.capability == CapabilityId::Ocr
            && route.target == RouteTargetKind::Local
            && route.provider_id.as_deref() == Some("mineru_local")
        {
            let is_mineru_tier_model = route
                .model_id
                .as_deref()
                .map(str::trim)
                .is_none_or(|id| id.is_empty() || id.starts_with("MinerU-4.5-"));
            if is_mineru_tier_model && route.model_id.as_deref() != Some(expected.as_str()) {
                route.model_id = Some(expected.clone());
                changed = true;
            }
        }
    }
    changed
}

struct DownloadTokenGuard {
    tokens: Arc<Mutex<HashMap<String, Arc<CancellationToken>>>>,
    key: String,
    token: Arc<CancellationToken>,
}

impl Drop for DownloadTokenGuard {
    fn drop(&mut self) {
        let mut map = self.tokens.lock().unwrap_or_else(|e| e.into_inner());
        if map
            .get(&self.key)
            .is_some_and(|current| Arc::ptr_eq(current, &self.token))
        {
            map.remove(&self.key);
        }
    }
}

struct StartCancelGuard {
    slot: Arc<Mutex<Option<Arc<CancellationToken>>>>,
    token: Arc<CancellationToken>,
}

impl Drop for StartCancelGuard {
    fn drop(&mut self) {
        let mut guard = self.slot.lock().unwrap_or_else(|e| e.into_inner());
        if guard
            .as_ref()
            .is_some_and(|current| Arc::ptr_eq(current, &self.token))
        {
            *guard = None;
        }
    }
}

struct InstallStateGuard {
    slot: Arc<Mutex<Option<ActiveInstallControl>>>,
}

impl Drop for InstallStateGuard {
    fn drop(&mut self) {
        let mut guard = self.slot.lock().unwrap_or_else(|e| e.into_inner());
        *guard = None;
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

#[derive(Debug, Clone, Serialize)]
pub struct MineruInstallProgressEvent {
    pub stage: String,
    pub message: String,
    pub line: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ModelDownloadProgressEvent {
    pub model_id: String,
    pub filename: String,
    pub downloaded_bytes: u64,
    pub total_bytes: Option<u64>,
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
                let migrated = migrate_legacy_route_models(&mut parsed);
                let synced = sync_local_ocr_route_model_id(&mut parsed);
                let normalized_dir = normalize_legacy_model_dir(&mut parsed);
                if migrated || synced || normalized_dir {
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

fn mineru_pack_availability(
    model_dir: &Path,
    mineru_models: &Path,
    engine: &FolioEngineConfig,
) -> (bool, bool) {
    let required =
        required_mineru_model_ids(engine, ParseTier::Standard, MinerUPackChoice::Recommended);
    let pack_ready = |id: Option<&&str>| {
        id.and_then(|model_id| find_model_entry(model_id))
            .is_some_and(|entry| {
                is_model_installed(model_dir, &entry) || is_model_installed(mineru_models, &entry)
            })
    };
    (pack_ready(required.first()), pack_ready(required.get(1)))
}

fn has_allowed_external_vlm_url(vlm_server_url: Option<&str>, offline_lock: bool) -> bool {
    let Some(url) = vlm_server_url.map(str::trim).filter(|s| !s.is_empty()) else {
        return false;
    };
    if !offline_lock {
        return true;
    }
    // Zero-scan probe config delegates exact loopback/unix URL validation to `build_mineru_api_args` (L1).
    let probe = MinerULaunchConfig {
        binary_path: PathBuf::new(),
        host: "127.0.0.1".into(),
        port: 8000,
        tier: ParseTier::Standard,
        concurrency: 1,
        preload_models: false,
        api_key: String::new(),
        mineru_home: PathBuf::new(),
        model_dir: PathBuf::new(),
        model_source: ModelSource::Local,
        vlm_server_url: Some(url.to_string()),
        disable_image_analysis: false,
        p_cores: 1,
        pdf_render_dpi: 168,
        auto_upscale: true,
        processing_window_size: 16,
        max_concurrent_windows: 1,
        tier_ceiling: ParseTier::Standard,
        proxy_env: None,
        small_backend: MinerUSmallBackend::Onnx,
        vlm_engine: MinerUVlmEngine::LlamaCpp,
        offline_lock: true,
    };
    build_mineru_api_args(&probe)
        .iter()
        .any(|arg| arg == "--vlm-server-url")
}

#[allow(clippy::too_many_arguments)]
fn compute_ceiling_from_engine(
    mineru_models_root: &Path,
    model_dir: &Path,
    engine: &FolioEngineConfig,
    target_tier: ParseTier,
    pack_choice: MinerUPackChoice,
    offline_lock: bool,
    vlm_server_url: Option<&str>,
) -> (ParseTier, bool, bool, bool) {
    let (small_installed, vlm_installed) =
        mineru_pack_availability(model_dir, mineru_models_root, engine);
    let has_external_vlm_url = has_allowed_external_vlm_url(vlm_server_url, offline_lock);
    let ceiling = effective_mineru_tier_ceiling(
        engine.mineru.tier_ceiling,
        target_tier,
        pack_choice,
        vlm_installed,
        small_installed,
        has_external_vlm_url,
        offline_lock,
    );
    (
        ceiling,
        small_installed,
        vlm_installed,
        has_external_vlm_url,
    )
}

pub(crate) async fn compute_effective_mineru_ceiling(
    state: &AppState,
    settings: &AppSettings,
    target_tier: ParseTier,
) -> (ParseTier, bool, bool, bool) {
    let existing_vlm_url = { state.mineru.lock().await.config().vlm_server_url.clone() };
    let data_dir = state.data_dir.clone();
    let mineru_models_root = state.mineru_models_root.clone();
    let model_dir = expand_user_path(&settings.service_hub.model_dir);
    let pack_choice = settings.setup.pack_choice;
    let offline_lock = settings.service_hub.offline_lock || state.http.is_offline_locked();
    tokio::task::spawn_blocking(move || {
        let engine = load_or_create_engine_config(&data_dir).unwrap_or_default();
        compute_ceiling_from_engine(
            &mineru_models_root,
            &model_dir,
            &engine,
            target_tier,
            pack_choice,
            offline_lock,
            existing_vlm_url.as_deref(),
        )
    })
    .await
    .unwrap_or((ParseTier::Flash, false, false, false))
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
    mut settings: AppSettings,
) -> Result<AppSettings, String> {
    let db = state.db_handle().await?;
    let was_locked = state.http.is_offline_locked();
    let (prev_tier_ceiling, existing_vlm_url) = {
        let mgr = state.mineru.lock().await;
        let cfg = mgr.config();
        (cfg.tier_ceiling, cfg.vlm_server_url.clone())
    };
    sync_local_ocr_route_model_id(&mut settings);
    // Validate proxy & custom gateway headers BEFORE touching folio.yaml, SQLite, or offline-lock.
    validate_proxy_config(&settings.service_hub.proxy).map_err(|e| e.to_string())?;
    for (provider_id, ov) in &settings.service_hub.provider_overrides {
        if !ov.custom_headers.is_empty() {
            validate_custom_headers(&ov.custom_headers)
                .map_err(|e| format!("供应商 {provider_id} 自定义请求头无效：{e}"))?;
        }
    }
    let target_lock = settings.service_hub.offline_lock;
    let json = serde_json::to_string(&settings).map_err(|e| e.to_string())?;
    // Validate and persist engine fields BEFORE mutating SQLite or offline-lock state so
    // out-of-range values fail atomically without polluting `app_settings_v1`.
    let data_dir = state.data_dir.clone();
    let mineru_models_root = state.mineru_models_root.clone();
    let settings_for_engine = settings.clone();
    tokio::task::spawn_blocking(move || {
        persist_engine_fields_from_settings(
            &data_dir,
            &mineru_models_root,
            &settings_for_engine,
            existing_vlm_url,
        )
    })
    .await
    .map_err(|e| format!("保存引擎配置任务失败：{e}"))??;

    if target_lock {
        state.http.set_offline_lock(true);
        // Immediately preempt any in-progress network installation or model download (B4).
        state.cancel_mineru_install();
        state.cancel_all_downloads();
    }
    if let Err(err) = db.set_setting(SETTINGS_DB_KEY.to_string(), json).await {
        state.http.set_offline_lock(was_locked);
        return Err(err.to_string());
    }
    if !target_lock {
        state.http.set_offline_lock(false);
    }
    apply_runtime_settings(state, &settings).await;
    let next_tier_ceiling = { state.mineru.lock().await.config().tier_ceiling };
    let locked_now = !was_locked && target_lock;
    let tier_changed = next_tier_ceiling != prev_tier_ceiling;
    if locked_now || tier_changed {
        restart_running_mineru_if_active(state).await;
    }
    Ok(settings)
}

pub async fn reload_http_proxy(state: &AppState, proxy: &ProxyConfig) {
    let password = state
        .secrets
        .get_key(PROXY_PASSWORD_SECRET_KEY)
        .await
        .ok()
        .flatten();
    if let Err(err) = state.http.set_proxy_config(proxy, password.as_deref()) {
        tracing::warn!(
            error = %err,
            "应用全局代理配置失败，回退至系统代理模式"
        );
        let _ = state.http.set_proxy_config(&ProxyConfig::default(), None);
    }
}

pub async fn apply_runtime_settings(state: &AppState, settings: &AppSettings) {
    reload_http_proxy(state, &settings.service_hub.proxy).await;
    let proxy_password = state
        .secrets
        .get_key(PROXY_PASSWORD_SECRET_KEY)
        .await
        .ok()
        .flatten();
    let proxy_env = proxy_subprocess_env(&settings.service_hub.proxy, proxy_password.as_deref());
    state
        .scheduler
        .set_preload_radius(u32::from(settings.typography.preload_pages));
    let existing_vlm_url = { state.mineru.lock().await.config().vlm_server_url.clone() };
    let mineru_home = state.data_dir.join("mineru");
    let data_dir = state.data_dir.clone();
    let mineru_models_root = state.mineru_models_root.clone();
    let settings_owned = settings.clone();
    let mut cfg = match tokio::task::spawn_blocking(move || {
        mineru_launch_config_with_context(
            mineru_home,
            &settings_owned,
            &data_dir,
            existing_vlm_url,
            &mineru_models_root,
        )
    })
    .await
    {
        Ok(cfg) => cfg,
        Err(err) => {
            tracing::warn!(error = %err, "构建 MinerU 运行配置任务失败");
            return;
        }
    };
    cfg.proxy_env = Some(proxy_env);
    state.set_mineru_endpoint(cfg.base_url(), cfg.port);
    let mut mgr = state.mineru.lock().await;
    mgr.set_config(cfg);
}

pub(crate) async fn restart_running_mineru_if_active(state: &AppState) {
    state.preempt_mineru_lifecycle();
    let _lifecycle = state.mineru_lifecycle.lock().await;
    let running = {
        let mut mgr = state.mineru.lock().await;
        if !mgr.is_running() {
            false
        } else {
            mgr.stop().await;
            true
        }
    };
    if !running {
        return;
    }
    if let Err(err) = start_mineru_subprocess_blocking(state).await {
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
    data_dir: &Path,
    mineru_models_root: &Path,
    settings: &AppSettings,
    existing_vlm_url: Option<String>,
) -> Result<(), String> {
    let mut engine = load_or_create_engine_config(data_dir).map_err(|e| e.to_string())?;
    let model_dir = expand_user_path(&settings.service_hub.model_dir);
    let (effective_ceiling, _, _, _) = compute_ceiling_from_engine(
        mineru_models_root,
        &model_dir,
        &engine,
        settings.service_hub.default_parse_tier,
        settings.setup.pack_choice,
        settings.service_hub.offline_lock,
        existing_vlm_url.as_deref(),
    );
    engine.mineru.tier_ceiling = effective_ceiling;
    engine.mineru.image_analysis = settings.service_hub.image_analysis_enabled;
    engine.mineru.pdf_render_dpi = settings.service_hub.memory_budget.pdf_render_dpi;
    engine.mineru.auto_upscale = settings.service_hub.memory_budget.auto_upscale;
    engine.mineru.processing_window_size =
        settings.service_hub.memory_budget.processing_window_size;
    engine.mineru.max_concurrent_windows =
        settings.service_hub.memory_budget.max_concurrent_windows;
    save_engine_config(data_dir, &engine).map_err(|e| e.to_string())
}

pub fn mineru_launch_config(
    mineru_home: std::path::PathBuf,
    settings: &AppSettings,
    data_dir: &std::path::Path,
) -> MinerULaunchConfig {
    mineru_launch_config_with_context(mineru_home, settings, data_dir, None, &mineru_models_dir())
}

pub(crate) fn mineru_launch_config_with_context(
    mineru_home: std::path::PathBuf,
    settings: &AppSettings,
    data_dir: &std::path::Path,
    vlm_server_url: Option<String>,
    mineru_models_root: &std::path::Path,
) -> MinerULaunchConfig {
    let mut cfg = MinerULaunchConfig::default_m1_pro_16gb(mineru_home, String::new());
    cfg.tier = settings.service_hub.default_parse_tier;
    cfg.model_dir = expand_user_path(&settings.service_hub.model_dir);
    cfg.model_source = settings.service_hub.model_source;
    cfg.offline_lock = settings.service_hub.offline_lock;
    cfg.vlm_server_url = vlm_server_url;
    cfg.disable_image_analysis = !settings.service_hub.image_analysis_enabled;
    cfg.pdf_render_dpi = settings.service_hub.memory_budget.pdf_render_dpi;
    cfg.auto_upscale = settings.service_hub.memory_budget.auto_upscale;
    cfg.processing_window_size = settings.service_hub.memory_budget.processing_window_size;
    cfg.max_concurrent_windows = settings.service_hub.memory_budget.max_concurrent_windows;

    let engine = match load_or_create_engine_config(data_dir) {
        Ok(engine) => {
            cfg.apply_engine_config(&engine);
            engine
        }
        Err(err) => {
            tracing::warn!(error = %err, "folio.yaml 无效，继续使用内置 MinerU 默认值");
            FolioEngineConfig::default()
        }
    };

    let (effective_ceiling, _, _, _) = compute_ceiling_from_engine(
        mineru_models_root,
        &cfg.model_dir,
        &engine,
        settings.service_hub.default_parse_tier,
        settings.setup.pack_choice,
        cfg.offline_lock,
        cfg.vlm_server_url.as_deref(),
    );
    cfg.tier_ceiling = effective_ceiling;
    cfg.tier = settings
        .service_hub
        .default_parse_tier
        .min(effective_ceiling);
    cfg
}

#[tauri::command]
pub async fn set_offline_lock(state: State<'_, AppState>, locked: bool) -> Result<bool, String> {
    let mut settings = load_app_settings(&state).await?;
    settings.service_hub.offline_lock = locked;
    let saved = save_settings_inner(&state, settings).await?;
    Ok(saved.service_hub.offline_lock)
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
    set_secret_inner(&state, &key_id, &value).await
}

pub(crate) async fn set_secret_inner(
    state: &AppState,
    key_id: &str,
    value: &str,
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
        .set_key(trimmed_id, value)
        .await
        .map_err(|e| e.to_string())?;
    if trimmed_id == PROXY_PASSWORD_SECRET_KEY {
        if let Ok(settings) = load_app_settings(state).await {
            reload_http_proxy(state, &settings.service_hub.proxy).await;
        }
    }
    Ok(KeyStatus {
        key_id: trimmed_id.to_string(),
        configured: true,
    })
}

#[tauri::command]
pub async fn delete_secret(state: State<'_, AppState>, key_id: String) -> Result<bool, String> {
    delete_secret_inner(&state, &key_id).await
}

pub(crate) async fn delete_secret_inner(state: &AppState, key_id: &str) -> Result<bool, String> {
    let trimmed_id = key_id.trim();
    let deleted = state
        .secrets
        .delete_key(trimmed_id)
        .await
        .map_err(|e| e.to_string())?;
    if trimmed_id == PROXY_PASSWORD_SECRET_KEY {
        if let Ok(settings) = load_app_settings(state).await {
            reload_http_proxy(state, &settings.service_hub.proxy).await;
        }
    }
    Ok(deleted)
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
    let pressure = tokio::task::spawn_blocking(move || sample_system_pressure(host_mb))
        .await
        .unwrap_or(folio_core::MemoryPressureLevel::Normal);
    let mut guard = state.memory_guard.lock().unwrap_or_else(|e| e.into_inner());
    guard.set_pressure_level(pressure);
    Ok(guard.calculate_budget_report(&settings.service_hub, &providers))
}

pub fn host_memory_mb() -> Option<u32> {
    static CACHED: OnceLock<Option<u32>> = OnceLock::new();
    *CACHED.get_or_init(|| {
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
    })
}

#[tauri::command]
pub async fn list_model_catalog(
    state: State<'_, AppState>,
) -> Result<Vec<ModelCatalogStatus>, String> {
    let settings = load_app_settings(&state).await?;
    let dir = expand_user_path(&settings.service_hub.model_dir);
    let mineru_models = state.mineru_models_root.clone();
    let pack_sync = Arc::clone(&state.pack_sync);
    let source = settings.service_hub.model_source;
    tokio::task::spawn_blocking(move || {
        {
            let _sync = pack_sync.lock().unwrap_or_else(|e| e.into_inner());
            let _ = sync_mineru_packs(&mineru_models, &dir);
        }
        list_model_catalog_status_with_mineru(&dir, &mineru_models, source)
    })
    .await
    .map_err(|e| format!("读取模型目录失败：{e}"))
}

#[tauri::command]
pub async fn set_model_source(
    state: State<'_, AppState>,
    source: ModelSource,
) -> Result<ServiceHubConfig, String> {
    let mut settings = load_app_settings(&state).await?;
    settings.service_hub.model_source = source;
    let saved = save_settings_inner(&state, settings).await?;
    Ok(saved.service_hub)
}

#[tauri::command]
pub async fn set_pypi_mirror(
    state: State<'_, AppState>,
    mirror: PypiMirror,
) -> Result<ServiceHubConfig, String> {
    let mut settings = load_app_settings(&state).await?;
    settings.service_hub.pypi_mirror = mirror;
    let saved = save_settings_inner(&state, settings).await?;
    Ok(saved.service_hub)
}

fn is_disallowed_bundle_extension(path: &Path) -> bool {
    let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
        return false;
    };
    matches!(
        ext.to_ascii_lowercase().as_str(),
        "app"
            | "bundle"
            | "workflow"
            | "pkg"
            | "mpkg"
            | "command"
            | "action"
            | "prefpane"
            | "scpt"
            | "scptd"
            | "dmg"
            | "tool"
            | "sh"
    )
}

fn prepare_safe_model_dir(raw_model_dir: &str) -> Result<PathBuf, String> {
    let trimmed = raw_model_dir.trim();
    if trimmed.is_empty() || trimmed.contains('\0') {
        return Err("模型目录路径无效。".to_string());
    }
    let dir = if trimmed == "~" {
        std::env::var_os("HOME")
            .map(PathBuf::from)
            .ok_or_else(|| "无法解析用户主目录。".to_string())?
    } else {
        expand_user_path(trimmed)
    };
    if !dir.is_absolute() {
        return Err("模型目录必须是绝对路径（或以 ~/ 开头）。".to_string());
    }
    if is_disallowed_bundle_extension(&dir) {
        return Err("出于安全限制，拒绝打开应用程序包或可执行脚本目录。".to_string());
    }
    if let Ok(meta) = std::fs::symlink_metadata(&dir) {
        if meta.file_type().is_symlink() {
            return Err("出于安全限制，拒绝直接打开符号链接作为模型目录。".to_string());
        }
        if !meta.is_dir() {
            return Err("模型目录路径指向普通文件而非目录。".to_string());
        }
    }
    std::fs::create_dir_all(&dir).map_err(|e| format!("创建模型目录失败：{e}"))?;
    let meta = std::fs::symlink_metadata(&dir).map_err(|e| format!("校验模型目录失败：{e}"))?;
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return Err("模型目录校验失败：目标不是常规目录。".to_string());
    }
    let canonical = std::fs::canonicalize(&dir).map_err(|e| format!("解析模型目录失败：{e}"))?;
    if is_disallowed_bundle_extension(&canonical) {
        return Err("出于安全限制，拒绝打开应用程序包或可执行脚本目录。".to_string());
    }
    Ok(canonical)
}

#[tauri::command]
pub async fn open_model_dir(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
) -> Result<String, String> {
    let settings = load_app_settings(&state).await?;
    let raw_dir = settings.service_hub.model_dir;
    let dir = tokio::task::spawn_blocking(move || prepare_safe_model_dir(&raw_dir))
        .await
        .map_err(|e| format!("校验模型目录任务失败：{e}"))??;
    let dir_str = dir.to_string_lossy().into_owned();
    #[cfg(target_os = "macos")]
    let open_res = app.opener().open_path(&dir_str, Some("Finder"));
    #[cfg(not(target_os = "macos"))]
    let open_res = app.opener().open_path(&dir_str, None::<&str>);
    open_res.map_err(|e| format!("无法在访达中打开模型目录：{e}"))?;
    Ok(dir_str)
}

fn validate_reveal_root(root: &Path) -> Result<Option<PathBuf>, String> {
    if is_disallowed_bundle_extension(root) {
        return Err("出于安全限制，拒绝访问应用程序包或可执行脚本目录。".to_string());
    }
    match std::fs::symlink_metadata(root) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                return Err("出于安全限制，拒绝在符号链接目录中定位模型。".to_string());
            }
            if !meta.is_dir() {
                return Ok(None);
            }
            let canonical =
                std::fs::canonicalize(root).map_err(|e| format!("解析模型根目录失败：{e}"))?;
            if is_disallowed_bundle_extension(&canonical) {
                return Err("出于安全限制，拒绝访问应用程序包或可执行脚本目录。".to_string());
            }
            Ok(Some(canonical))
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(format!("读取模型根目录失败：{err}")),
    }
}

/// Pure path resolver shared by `reveal_model_in_finder`: verifies that `entry` is genuinely
/// installed under `model_dir` (or `mineru_models_root` for MinerU packs), rejects symlinks,
/// path escapes, and disallowed macOS bundle extensions.
pub(crate) fn resolve_installed_model_dir_for_reveal(
    model_dir: &Path,
    mineru_models_root: &Path,
    entry: &ModelEntry,
) -> Result<PathBuf, String> {
    let canonical_model_root = validate_reveal_root(model_dir)?;
    let canonical_mineru_root = if is_mineru_pack(&entry.id) && mineru_models_root != model_dir {
        validate_reveal_root(mineru_models_root)?
    } else {
        None
    };

    let mut allowed_roots = Vec::new();
    if let Some(ref root) = canonical_model_root {
        allowed_roots.push(root.clone());
    }
    if let Some(ref root) = canonical_mineru_root {
        allowed_roots.push(root.clone());
    }
    if allowed_roots.is_empty() {
        return Err(format!("模型 {} 尚未下载到本地目录。", entry.id));
    }

    let safe_mineru_root = canonical_mineru_root.as_deref().unwrap_or(model_dir);
    let safe_model_root = canonical_model_root.as_deref().unwrap_or(model_dir);
    let Some(resolved) = resolve_installed_model_dir(safe_model_root, safe_mineru_root, entry)
    else {
        return Err(format!("模型 {} 尚未下载到本地目录。", entry.id));
    };

    let meta =
        std::fs::symlink_metadata(&resolved).map_err(|e| format!("校验已下载模型目录失败：{e}"))?;
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return Err("出于安全限制，拒绝定位符号链接或非目录目标。".to_string());
    }
    if is_disallowed_bundle_extension(&resolved) {
        return Err("出于安全限制，拒绝定位应用程序包或可执行脚本目录。".to_string());
    }
    let canonical_resolved =
        std::fs::canonicalize(&resolved).map_err(|e| format!("解析模型目录路径失败：{e}"))?;
    if is_disallowed_bundle_extension(&canonical_resolved) {
        return Err("出于安全限制，拒绝定位应用程序包或可执行脚本目录。".to_string());
    }
    if !allowed_roots
        .iter()
        .any(|root| canonical_resolved.starts_with(root))
    {
        return Err("出于安全限制，拒绝定位超出模型目录范围的路径。".to_string());
    }
    Ok(canonical_resolved)
}

#[tauri::command]
pub async fn reveal_model_in_finder(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    model_id: String,
) -> Result<String, String> {
    let entry = find_model_entry(&model_id).ok_or_else(|| format!("未知模型标识：{model_id}。"))?;
    let settings = load_app_settings(&state).await?;
    let model_dir = expand_user_path(&settings.service_hub.model_dir);
    let mineru_models_root = state.mineru_models_root.clone();
    let resolved = tokio::task::spawn_blocking(move || {
        resolve_installed_model_dir_for_reveal(&model_dir, &mineru_models_root, &entry)
    })
    .await
    .map_err(|e| format!("校验已下载模型目录任务失败：{e}"))??;
    app.opener()
        .reveal_item_in_dir(&resolved)
        .map_err(|e| format!("无法在访达中定位模型目录：{e}"))?;
    Ok(resolved.to_string_lossy().into_owned())
}

struct TrackedDownloadSpec<'a> {
    source: ModelSource,
    token_model_id: &'a str,
    filename: &'a str,
    url: &'a str,
    target: PathBuf,
    expected_size: Option<u64>,
    expected_sha256: Option<String>,
    is_mineru: bool,
    model_dir: PathBuf,
}

async fn run_tracked_download<F>(
    state: &AppState,
    spec: TrackedDownloadSpec<'_>,
    emit_progress: F,
) -> Result<DownloadOutcome, String>
where
    F: Fn(ModelDownloadProgressEvent) + Send + Sync + 'static,
{
    let target_for_check = spec.target.clone();
    let expected_size = spec.expected_size;
    let expected_sha_for_check = spec.expected_sha256.clone();
    let is_mineru = spec.is_mineru;
    let model_dir_for_check = spec.model_dir.clone();
    let mineru_models = state.mineru_models_root.clone();
    let pack_sync = Arc::clone(&state.pack_sync);

    let existing = tokio::task::spawn_blocking(move || {
        if is_mineru {
            let _sync = pack_sync.lock().unwrap_or_else(|e| e.into_inner());
            let _ = sync_mineru_packs(&mineru_models, &model_dir_for_check);
        }
        let outcome = existing_download_outcome_checked(
            &target_for_check,
            expected_size,
            expected_sha_for_check.as_deref(),
        );
        if outcome.is_some() && is_mineru {
            let _sync = pack_sync.lock().unwrap_or_else(|e| e.into_inner());
            let _ = ensure_mineru_complete_manifests(&model_dir_for_check);
        }
        outcome
    })
    .await
    .map_err(|e| format!("检查本地模型文件失败：{e}"))?;

    if let Some(existing) = existing {
        emit_progress(ModelDownloadProgressEvent {
            model_id: spec.token_model_id.to_string(),
            filename: spec.filename.to_string(),
            downloaded_bytes: existing.bytes_written,
            total_bytes: spec.expected_size.or(Some(existing.bytes_written)),
        });
        return Ok(existing);
    }

    let key = download_key(spec.token_model_id, spec.filename);
    let cancel = Arc::new(CancellationToken::new());
    {
        let mut map = state
            .download_tokens
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if let Some(prev) = map.insert(key.clone(), Arc::clone(&cancel)) {
            prev.cancel();
        }
    }
    let _guard = DownloadTokenGuard {
        tokens: Arc::clone(&state.download_tokens),
        key,
        token: Arc::clone(&cancel),
    };

    let emit_arc = Arc::new(emit_progress);
    let emit_cb = Arc::clone(&emit_arc);
    let model_id_owned = spec.token_model_id.to_string();
    let filename_owned = spec.filename.to_string();
    let mut last_emitted_bytes: u64 = 0;
    let mut last_emitted_at: Option<Instant> = None;

    let outcome = download_verified_file_with_progress(
        &state.http,
        spec.source,
        spec.url,
        &spec.target,
        spec.expected_size,
        spec.expected_sha256.as_deref(),
        (*cancel).clone(),
        move |downloaded, total| {
            let now = Instant::now();
            let completed = total.is_some_and(|tot| downloaded >= tot);
            let should_emit = last_emitted_at.is_none()
                || completed
                || downloaded.saturating_sub(last_emitted_bytes) >= MODEL_PROGRESS_MIN_BYTES
                || last_emitted_at
                    .is_some_and(|prev| now.duration_since(prev) >= MODEL_PROGRESS_MIN_INTERVAL);
            if should_emit {
                last_emitted_bytes = downloaded;
                last_emitted_at = Some(now);
                emit_cb(ModelDownloadProgressEvent {
                    model_id: model_id_owned.clone(),
                    filename: filename_owned.clone(),
                    downloaded_bytes: downloaded,
                    total_bytes: total.or(expected_size),
                });
            }
        },
    )
    .await
    .map_err(|e| e.to_string())?;

    if spec.is_mineru {
        let model_dir_done = spec.model_dir.clone();
        let pack_sync_done = Arc::clone(&state.pack_sync);
        let _ = tokio::task::spawn_blocking(move || {
            let _sync = pack_sync_done.lock().unwrap_or_else(|e| e.into_inner());
            let _ = ensure_mineru_complete_manifests(&model_dir_done);
        })
        .await;
    }

    emit_arc(ModelDownloadProgressEvent {
        model_id: spec.token_model_id.to_string(),
        filename: spec.filename.to_string(),
        downloaded_bytes: outcome.bytes_written,
        total_bytes: spec.expected_size.or(Some(outcome.bytes_written)),
    });

    Ok(outcome)
}

#[tauri::command]
pub async fn download_model(
    app: tauri::AppHandle,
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
    let target =
        resolve_model_target_path(&model_dir, &entry.id, &filename).map_err(|e| e.to_string())?;

    run_tracked_download(
        &state,
        TrackedDownloadSpec {
            source: settings.service_hub.model_source,
            token_model_id: &model_id,
            filename: &filename,
            url: &url,
            target,
            expected_size: spec.and_then(|s| s.size_bytes),
            expected_sha256: spec.and_then(|s| s.sha256.clone()),
            is_mineru: is_mineru_pack(&entry.id),
            model_dir,
        },
        move |evt| {
            let _ = app.emit("model-download-progress", evt);
        },
    )
    .await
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
    app: tauri::AppHandle,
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

    run_tracked_download(
        &state,
        TrackedDownloadSpec {
            source: settings.service_hub.model_source,
            token_model_id: &repo,
            filename: &filename,
            url: &url,
            target,
            expected_size: None,
            expected_sha256: None,
            is_mineru: false,
            model_dir,
        },
        move |evt| {
            let _ = app.emit("model-download-progress", evt);
        },
    )
    .await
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
    get_setup_status_inner(&state, pack_choice).await
}

pub(crate) async fn get_setup_status_inner(
    state: &AppState,
    pack_choice: Option<MinerUPackChoice>,
) -> Result<SetupStatus, String> {
    let settings = load_app_settings(state).await?;
    let chosen_pack = pack_choice.unwrap_or(settings.setup.pack_choice);
    let data_dir = state.data_dir.clone();
    let model_dir = expand_user_path(&settings.service_hub.model_dir);
    let mineru_models = state.mineru_models_root.clone();
    let pack_sync = Arc::clone(&state.pack_sync);
    let default_tier = settings.service_hub.default_parse_tier;
    let pypi_mirror = settings.service_hub.pypi_mirror;

    let runtime_fut = tokio::task::spawn_blocking(move || {
        let engine = load_or_create_engine_config(&data_dir).unwrap_or_default();
        {
            let _sync = pack_sync.lock().unwrap_or_else(|e| e.into_inner());
            let _ = sync_mineru_packs(&mineru_models, &model_dir);
        }
        inspect_local_runtime_for_mirror(
            &model_dir,
            &engine,
            default_tier,
            chosen_pack,
            pypi_mirror,
            false,
        )
    });
    let base_url = state.mineru_base_url();
    let health_fut = check_mineru_health_endpoint(&state.http, &base_url);

    let (runtime_res, health) = tokio::join!(runtime_fut, health_fut);
    let runtime = runtime_res.map_err(|e| format!("检查本地运行环境失败：{e}"))?;
    let mineru_reachable = health.reachable;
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
    let base_url = state.mineru_base_url();
    let mut health = check_mineru_health_endpoint(&state.http, &base_url).await;
    if !health.reachable {
        health.status = localize_mineru_status(&health.status);
    }
    Ok(health)
}

enum InstallStepError {
    Canceled,
    Failed(String),
}

fn mirror_display_name(mirror: PypiMirror) -> &'static str {
    match mirror {
        PypiMirror::Aliyun => "阿里云 PyPI 镜像",
        PypiMirror::Tsinghua => "清华 TUNA PyPI 镜像",
        PypiMirror::Official => "PyPI 官方源",
    }
}

fn sanitize_install_line(raw: &str) -> Option<String> {
    let trimmed = raw.trim().trim_matches('\r').trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.chars().count() > MAX_INSTALL_LINE_CHARS {
        let mut s: String = trimmed.chars().take(MAX_INSTALL_LINE_CHARS).collect();
        s.push('…');
        Some(s)
    } else {
        Some(trimmed.to_string())
    }
}

fn spawn_install_output_reader<R, F>(
    reader: R,
    stage: &'static str,
    stage_message: String,
    tail: Arc<Mutex<VecDeque<String>>>,
    emit: Arc<F>,
) -> tokio::task::JoinHandle<()>
where
    R: AsyncRead + Unpin + Send + 'static,
    F: Fn(MineruInstallProgressEvent) + Send + Sync + 'static,
{
    tokio::spawn(async move {
        let mut buf_reader = BufReader::new(reader);
        let mut raw = Vec::with_capacity(256);
        let mut discarding = false;
        let record_line = |bytes: &[u8]| {
            let decoded = String::from_utf8_lossy(bytes);
            if let Some(clean) = sanitize_install_line(&decoded) {
                {
                    let mut buf = tail.lock().unwrap_or_else(|e| e.into_inner());
                    if buf.len() >= MAX_INSTALL_TAIL_LINES {
                        buf.pop_front();
                    }
                    buf.push_back(clean.clone());
                }
                emit(MineruInstallProgressEvent {
                    stage: stage.to_string(),
                    message: stage_message.clone(),
                    line: Some(clean),
                });
            }
        };

        // Drain pipe lossily to EOF with bounded line buffering so non-UTF-8 output
        // or huge no-newline bursts never drop the reader and trigger child SIGPIPE (M5).
        loop {
            let available = match buf_reader.fill_buf().await {
                Ok([]) => break,
                Ok(chunk) => chunk,
                Err(_) => break,
            };
            let consumed = if let Some(nl) = available.iter().position(|&b| b == b'\n') {
                if !discarding {
                    let take = MAX_INSTALL_RAW_LINE_BYTES.saturating_sub(raw.len()).min(nl);
                    raw.extend_from_slice(&available[..take]);
                }
                record_line(&raw);
                raw.clear();
                discarding = false;
                nl + 1
            } else {
                if !discarding {
                    let room = MAX_INSTALL_RAW_LINE_BYTES.saturating_sub(raw.len());
                    if room > 0 {
                        let take = room.min(available.len());
                        raw.extend_from_slice(&available[..take]);
                    }
                    if raw.len() >= MAX_INSTALL_RAW_LINE_BYTES {
                        discarding = true;
                    }
                }
                available.len()
            };
            buf_reader.consume(consumed);
        }
        if !raw.is_empty() {
            record_line(&raw);
        }
    })
}

#[allow(clippy::too_many_arguments)]
async fn run_install_step<F>(
    control: &ActiveInstallControl,
    stage: &'static str,
    stage_message: &str,
    program: &Path,
    args: &[String],
    envs: &[(&str, &str)],
    proxy_env: Option<&ProxyEnvPlan>,
    emit: &Arc<F>,
) -> Result<(), InstallStepError>
where
    F: Fn(MineruInstallProgressEvent) + Send + Sync + 'static,
{
    if control.cancel.is_cancelled() {
        return Err(InstallStepError::Canceled);
    }

    emit(MineruInstallProgressEvent {
        stage: stage.to_string(),
        message: stage_message.to_string(),
        line: None,
    });

    let mut cmd = Command::new(program);
    cmd.args(args)
        .envs(envs.iter().copied())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    if let Some(plan) = proxy_env {
        for key in &plan.vars_to_remove {
            cmd.env_remove(key);
        }
        for (key, val) in &plan.vars_to_set {
            cmd.env(key, val);
        }
    }
    #[cfg(unix)]
    cmd.process_group(0);

    let mut child = cmd.spawn().map_err(|err| {
        InstallStepError::Failed(format!("无法启动安装进程（{}）：{err}", program.display()))
    })?;
    let pgid = child.id();
    *control
        .active_pgid
        .lock()
        .unwrap_or_else(|e| e.into_inner()) = pgid;

    // Close the race window if cancel arrived right as `spawn()` returned.
    if control.cancel.is_cancelled() {
        kill_child_process_group(&mut child, pgid).await;
        *control
            .active_pgid
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = None;
        return Err(InstallStepError::Canceled);
    }

    let tail: Arc<Mutex<VecDeque<String>>> = Arc::new(Mutex::new(VecDeque::new()));
    let mut reader_handles = Vec::new();
    if let Some(stdout) = child.stdout.take() {
        reader_handles.push(spawn_install_output_reader(
            stdout,
            stage,
            stage_message.to_string(),
            Arc::clone(&tail),
            Arc::clone(emit),
        ));
    }
    if let Some(stderr) = child.stderr.take() {
        reader_handles.push(spawn_install_output_reader(
            stderr,
            stage,
            stage_message.to_string(),
            Arc::clone(&tail),
            Arc::clone(emit),
        ));
    }

    let wait_res = tokio::select! {
        biased;
        _ = control.cancel.cancelled() => {
            kill_child_process_group(&mut child, pgid).await;
            Err(InstallStepError::Canceled)
        }
        status = child.wait() => {
            if control.cancel.is_cancelled() {
                #[cfg(unix)]
                if let Some(g) = pgid {
                    signal_process_group(g, "-KILL");
                }
                Err(InstallStepError::Canceled)
            } else {
                match status {
                    Ok(exit) if exit.success() => Ok(()),
                    Ok(exit) => {
                        for handle in &mut reader_handles {
                            let _ = tokio::time::timeout(Duration::from_millis(300), handle).await;
                        }
                        let tail_lines: Vec<String> = tail
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .iter()
                            .rev()
                            .take(4)
                            .cloned()
                            .collect::<Vec<_>>()
                            .into_iter()
                            .rev()
                            .collect();
                        let detail = if tail_lines.is_empty() {
                            format!("安装命令退出异常（{exit}）。")
                        } else {
                            format!("安装命令退出异常（{exit}）：{}", tail_lines.join(" | "))
                        };
                        Err(InstallStepError::Failed(detail))
                    }
                    Err(err) => Err(InstallStepError::Failed(format!("等待安装进程失败：{err}"))),
                }
            }
        }
    };

    *control
        .active_pgid
        .lock()
        .unwrap_or_else(|e| e.into_inner()) = None;

    for handle in reader_handles {
        if wait_res.is_ok() {
            let _ = tokio::time::timeout(Duration::from_millis(300), handle).await;
        } else {
            handle.abort();
        }
    }

    wait_res
}

async fn install_mineru_with_plan<F>(
    state: &AppState,
    plan: MinerUInstallPlan,
    emit: F,
) -> Result<(), String>
where
    F: Fn(MineruInstallProgressEvent) + Send + Sync + 'static,
{
    let emit = Arc::new(emit);
    let emit_stage = |stage: &str, msg: &str| {
        emit(MineruInstallProgressEvent {
            stage: stage.to_string(),
            message: msg.to_string(),
            line: None,
        });
    };
    let finish_step_err = |err: InstallStepError| -> String {
        match err {
            InstallStepError::Canceled => {
                let msg = "已取消 MinerU 安装。".to_string();
                emit_stage("canceled", &msg);
                msg
            }
            InstallStepError::Failed(msg) => {
                emit_stage("failed", &msg);
                msg
            }
        }
    };

    let current_settings = load_app_settings(state).await.ok();
    let initial_offline = current_settings
        .as_ref()
        .map(|s| s.service_hub.offline_lock)
        .unwrap_or(false)
        || state.http.is_offline_locked();
    if initial_offline {
        let msg = "离线锁已开启，无法联网安装 MinerU。".to_string();
        emit_stage("failed", &msg);
        return Err(msg);
    }
    let proxy_cfg = current_settings
        .as_ref()
        .map(|s| s.service_hub.proxy.clone())
        .unwrap_or_default();
    let proxy_password = state
        .secrets
        .get_key(PROXY_PASSWORD_SECRET_KEY)
        .await
        .ok()
        .flatten();
    let proxy_env = proxy_subprocess_env(&proxy_cfg, proxy_password.as_deref());

    // Re-entrancy protection: allow at most one concurrent install_mineru task.
    let control = ActiveInstallControl {
        cancel: CancellationToken::new(),
        active_pgid: Arc::new(Mutex::new(None)),
    };
    {
        let mut slot = state
            .mineru_install_state
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if slot.is_some() {
            return Err("MinerU 正在安装中，请等待当前安装完成或先取消。".to_string());
        }
        *slot = Some(control.clone());
    }
    let _install_guard = InstallStateGuard {
        slot: Arc::clone(&state.mineru_install_state),
    };

    let Some(python_bin) = plan.python_bin.clone().filter(|_| plan.python_ok) else {
        let msg = "未找到受支持的宿主 Python（需要 3.11–3.14，推荐 3.12）。请先运行 brew install python@3.12 安装后重新检查。".to_string();
        emit_stage("failed", &msg);
        return Err(msg);
    };

    if let Err(err) = state.http.parse_and_check(plan.pypi_mirror.index_url()) {
        let msg = err.to_string();
        emit_stage("failed", &msg);
        return Err(msg);
    }

    // Stop any running mineru-api before `--clear` recreates `~/mineru-venv`.
    stop_mineru_inner(state).await;

    let venv_str = plan.venv_dir.to_string_lossy().into_owned();
    let py_str = python_bin.to_string_lossy().into_owned();
    let pkg_spec = format!("mineru=={}", plan.mineru_version);
    let common_envs = [
        ("MINERU_TELEMETRY_DISABLED", "1"),
        ("PYTHONUNBUFFERED", "1"),
        ("PIP_DISABLE_PIP_VERSION_CHECK", "1"),
        ("UV_PYTHON_DOWNLOADS", "never"),
    ];

    let (venv_prog, venv_args): (PathBuf, Vec<String>) = if let Some(ref uv_bin) = plan.uv_bin {
        (
            uv_bin.clone(),
            vec![
                "venv".into(),
                "--clear".into(),
                "--python".into(),
                py_str,
                "--no-python-downloads".into(),
                venv_str.clone(),
            ],
        )
    } else {
        (
            python_bin.clone(),
            vec!["-m".into(), "venv".into(), "--clear".into(), venv_str],
        )
    };

    run_install_step(
        &control,
        "creating_venv",
        "正在创建独立 Python 虚拟环境 ~/mineru-venv…",
        &venv_prog,
        &venv_args,
        &common_envs,
        Some(&proxy_env),
        &emit,
    )
    .await
    .map_err(finish_step_err)?;

    // Re-check offline lock before installing packages from PyPI mirror.
    if state.http.is_offline_locked() || control.cancel.is_cancelled() {
        let msg = if state.http.is_offline_locked() {
            "离线锁已开启，已中止联网安装 MinerU。".to_string()
        } else {
            "已取消 MinerU 安装。".to_string()
        };
        emit_stage("canceled", &msg);
        return Err(msg);
    }

    let venv_python = plan.venv_dir.join("bin").join("python");
    let venv_pip = plan.venv_dir.join("bin").join("pip");
    let (pip_prog, mut pip_args): (PathBuf, Vec<String>) = if let Some(ref uv_bin) = plan.uv_bin {
        (
            uv_bin.clone(),
            vec![
                "pip".into(),
                "install".into(),
                "--python".into(),
                venv_python.to_string_lossy().into_owned(),
            ],
        )
    } else {
        (venv_pip, vec!["install".into()])
    };
    if plan.pypi_mirror != PypiMirror::Official {
        pip_args.push("-i".into());
        pip_args.push(plan.pypi_mirror.index_url().to_string());
    }
    pip_args.push("-U".into());
    pip_args.push(pkg_spec);

    let install_msg = format!(
        "正在通过{}安装 mineru=={}…",
        mirror_display_name(plan.pypi_mirror),
        plan.mineru_version
    );
    run_install_step(
        &control,
        "installing_packages",
        &install_msg,
        &pip_prog,
        &pip_args,
        &common_envs,
        Some(&proxy_env),
        &emit,
    )
    .await
    .map_err(finish_step_err)?;

    if control.cancel.is_cancelled() {
        let msg = "已取消 MinerU 安装。".to_string();
        emit_stage("canceled", &msg);
        return Err(msg);
    }

    emit_stage("verifying", "正在校验 mineru-api 与安装版本…");

    let api_bin = plan.venv_dir.join("bin").join("mineru-api");
    let verified = tokio::task::spawn_blocking(move || {
        if !api_bin.is_file() {
            return Err("安装完成，但未在目标虚拟环境中找到 mineru-api。".to_string());
        }
        let version = mineru_version_near(&api_bin);
        if !mineru_version_supported(version.as_deref()) {
            return Err(format!(
                "已安装 mineru-api，但版本不受支持（检测到：{}，需要 4.5.0 及以上）。",
                version.as_deref().unwrap_or("未知")
            ));
        }
        Ok(version)
    })
    .await
    .map_err(|e| format!("校验 MinerU 安装任务失败：{e}"))?;

    if let Err(msg) = verified {
        emit_stage("failed", &msg);
        return Err(msg);
    }

    // Reload latest settings after the long install so user edits during installation
    // are never clobbered by a stale pre-install snapshot (M3).
    if let Ok(latest_settings) = load_app_settings(state).await {
        apply_runtime_settings(state, &latest_settings).await;
    }
    emit_stage(
        "done",
        &format!("MinerU {} 安装完成。", plan.mineru_version),
    );
    Ok(())
}

#[tauri::command]
pub async fn install_mineru(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
) -> Result<SetupStatus, String> {
    let settings = load_app_settings(&state).await?;
    let mirror = settings.service_hub.pypi_mirror;
    let plan = tokio::task::spawn_blocking(move || resolve_install_command_spec(mirror))
        .await
        .map_err(|e| format!("解析 MinerU 安装方案失败：{e}"))?;

    let app_for_evt = app.clone();
    install_mineru_with_plan(&state, plan, move |evt| {
        let _ = app_for_evt.emit("mineru-install-progress", evt);
    })
    .await?;

    get_setup_status_inner(&state, None).await
}

#[tauri::command]
pub fn cancel_mineru_install(state: State<'_, AppState>) -> Result<bool, String> {
    Ok(state.cancel_mineru_install())
}

pub(crate) fn format_mineru_start_error(err: &MinerUError) -> String {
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

async fn start_mineru_subprocess_blocking(state: &AppState) -> Result<String, String> {
    let pack_sync = Arc::clone(&state.pack_sync);
    let mineru = Arc::clone(&state.mineru);
    let (base_url, port) =
        tokio::task::spawn_blocking(move || -> Result<(String, u16), MinerUError> {
            let _sync = pack_sync.lock().unwrap_or_else(|e| e.into_inner());
            let mut mgr = mineru.blocking_lock();
            mgr.start()?;
            let cfg = mgr.config();
            Ok((cfg.base_url(), cfg.port))
        })
        .await
        .map_err(|e| format!("MinerU 启动任务异常：{e}"))?
        .map_err(|e| format_mineru_start_error(&e))?;
    state.set_mineru_endpoint(base_url.clone(), port);
    Ok(base_url)
}

async fn wait_for_mineru_ready(
    state: &AppState,
    base_url: &str,
    timeout: Duration,
    fail_prefix: &str,
    cancel: CancellationToken,
) -> Result<MinerUHealthStatus, String> {
    match wait_mineru_ready_unlocked(&state.mineru, &state.http, base_url, timeout, cancel).await {
        Ok(health) => Ok(health),
        Err(MinerUError::Canceled) => Err("MinerU 启动已取消。".to_string()),
        Err(err) => {
            let health = check_mineru_health_endpoint(&state.http, base_url).await;
            if health.reachable {
                return Ok(health);
            }
            let tail = { state.mineru.lock().await.last_stderr_tail() };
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

async fn launch_mineru_and_wait(
    state: &AppState,
    stop_first: bool,
    next_cfg: Option<MinerULaunchConfig>,
    timeout: Duration,
    fail_prefix: &str,
) -> Result<MinerUHealthStatus, String> {
    let expected_epoch = if stop_first {
        state.preempt_mineru_lifecycle()
    } else {
        state.mineru_lifecycle_epoch.load(Ordering::SeqCst)
    };
    let _lifecycle = state.mineru_lifecycle.lock().await;
    if state.mineru_lifecycle_epoch.load(Ordering::SeqCst) != expected_epoch {
        return Err("MinerU 启动已取消。".to_string());
    }
    if stop_first || next_cfg.is_some() {
        let mut mgr = state.mineru.lock().await;
        if let Some(cfg) = next_cfg {
            state.set_mineru_endpoint(cfg.base_url(), cfg.port);
            mgr.set_config(cfg);
        }
        if stop_first {
            mgr.stop().await;
        }
    }

    let cancel = Arc::new(CancellationToken::new());
    {
        let mut slot = state
            .mineru_start_cancel
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if let Some(prev) = slot.replace(Arc::clone(&cancel)) {
            prev.cancel();
        }
    }
    let _cancel_guard = StartCancelGuard {
        slot: Arc::clone(&state.mineru_start_cancel),
        token: Arc::clone(&cancel),
    };

    // Re-check epoch AFTER registering `mineru_start_cancel` to close the preemption window (M1).
    if state.mineru_lifecycle_epoch.load(Ordering::SeqCst) != expected_epoch {
        return Err("MinerU 启动已取消。".to_string());
    }

    let base_url = start_mineru_subprocess_blocking(state).await?;
    if state.mineru_lifecycle_epoch.load(Ordering::SeqCst) != expected_epoch
        || cancel.is_cancelled()
    {
        state.mineru.lock().await.stop().await;
        return Err("MinerU 启动已取消。".to_string());
    }
    wait_for_mineru_ready(state, &base_url, timeout, fail_prefix, (*cancel).clone()).await
}

pub(crate) async fn start_mineru_and_wait(
    state: &AppState,
    timeout: Duration,
    fail_prefix: &str,
) -> Result<MinerUHealthStatus, String> {
    launch_mineru_and_wait(state, false, None, timeout, fail_prefix).await
}

pub(crate) async fn restart_mineru_and_wait(
    state: &AppState,
    next_cfg: Option<MinerULaunchConfig>,
    timeout: Duration,
    fail_prefix: &str,
) -> Result<MinerUHealthStatus, String> {
    launch_mineru_and_wait(state, true, next_cfg, timeout, fail_prefix).await
}

pub(crate) async fn stop_mineru_inner(state: &AppState) {
    state.preempt_mineru_lifecycle();
    let _lifecycle = state.mineru_lifecycle.lock().await;
    let mut mgr = state.mineru.lock().await;
    mgr.stop().await;
}

#[tauri::command]
pub async fn start_mineru(state: State<'_, AppState>) -> Result<MinerUHealthStatus, String> {
    if let Ok(settings) = load_app_settings(&state).await {
        apply_runtime_settings(&state, &settings).await;
    }
    start_mineru_and_wait(
        &state,
        Duration::from_secs(90),
        "MinerU 已尝试启动，但健康检查未通过",
    )
    .await
}

#[tauri::command]
pub async fn stop_mineru(state: State<'_, AppState>) -> Result<(), String> {
    stop_mineru_inner(&state).await;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicBool;

    pub(crate) fn build_isolated_test_state(
        data_dir: &Path,
        pdf_backend: Arc<dyn NativePdfBackend>,
    ) -> AppState {
        let asset_root = data_dir.join("library");
        let mineru_models_root = data_dir.join("mineru_models");
        std::fs::create_dir_all(&asset_root).unwrap();
        let db = DbHandle::open(data_dir.join("folio.db")).unwrap();
        let http = HttpClient::new(Arc::new(AtomicBool::new(false))).unwrap();
        let secrets =
            SecretVault::open(db.clone(), &folio_core::InMemoryDekStore::new_random()).unwrap();
        let mineru_cfg =
            MinerULaunchConfig::default_m1_pro_16gb(data_dir.join("mineru"), String::new());
        let base_url = mineru_cfg.base_url();
        let port = mineru_cfg.port;
        AppState {
            db: Arc::new(tokio::sync::RwLock::new(Some(db))),
            http,
            secrets: Arc::new(secrets),
            data_dir: data_dir.to_path_buf(),
            asset_root,
            mineru_models_root,
            memory_guard: Arc::new(Mutex::new(MemoryGuard::new_m1_pro_16gb())),
            scheduler: PriorityScheduler::default(),
            mineru: Arc::new(tokio::sync::Mutex::new(MinerUManager::new(mineru_cfg))),
            mineru_base_url: Arc::new(Mutex::new(base_url)),
            mineru_port: Arc::new(AtomicU16::new(port)),
            mineru_lifecycle: Arc::new(tokio::sync::Mutex::new(())),
            mineru_lifecycle_epoch: Arc::new(AtomicU64::new(0)),
            mineru_start_cancel: Arc::new(Mutex::new(None)),
            mineru_install_state: Arc::new(Mutex::new(None)),
            shutdown_once: Arc::new(tokio::sync::OnceCell::new()),
            pdf_backend,
            tile_cache: Arc::new(TileCache::default()),
            dict_cache: Arc::new(Mutex::new(HashMap::new())),
            mcp_config: Arc::new(Mutex::new(McpServerConfig::default())),
            mcp_server: Arc::new(tokio::sync::Mutex::new(None)),
            download_tokens: Arc::new(Mutex::new(HashMap::new())),
            pack_sync: Arc::new(Mutex::new(())),
            book_paths: Arc::new(Mutex::new(HashMap::new())),
            source_bytes: Mutex::new(None),
        }
    }

    fn seed_model_pack(model_dir: &Path, model_id: &str) {
        let entry = find_model_entry(model_id).expect("known model entry");
        let pack_dir = model_dir.join(&entry.id);
        for spec in &entry.default_files {
            let path = pack_dir.join(&spec.filename);
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent).unwrap();
            }
            let len = spec.size_bytes.unwrap_or(2048);
            std::fs::File::create(&path).unwrap().set_len(len).unwrap();
        }
        let _ = ensure_mineru_complete_manifests(model_dir);
    }

    #[test]
    fn expand_model_dir_expands_tilde_prefix_only() {
        let expanded = expand_user_path("~/Library/Application Support/com.folio-mac.app/models");
        if let Some(home) = std::env::var_os("HOME") {
            assert_eq!(
                expanded,
                PathBuf::from(home).join("Library/Application Support/com.folio-mac.app/models")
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
    fn start_cancel_guard_clears_slot_on_normal_drop_and_preserves_newer_token() {
        let slot: Arc<Mutex<Option<Arc<CancellationToken>>>> = Arc::new(Mutex::new(None));
        let first = Arc::new(CancellationToken::new());
        *slot.lock().unwrap() = Some(Arc::clone(&first));
        {
            let _guard = StartCancelGuard {
                slot: Arc::clone(&slot),
                token: Arc::clone(&first),
            };
            assert!(slot.lock().unwrap().is_some());
        }
        assert!(slot.lock().unwrap().is_none());

        // If a newer start replaced the slot, dropping the older guard must not clear it.
        let older = Arc::new(CancellationToken::new());
        let newer = Arc::new(CancellationToken::new());
        *slot.lock().unwrap() = Some(Arc::clone(&newer));
        {
            let _old_guard = StartCancelGuard {
                slot: Arc::clone(&slot),
                token: older,
            };
        }
        assert!(slot
            .lock()
            .unwrap()
            .as_ref()
            .is_some_and(|cur| Arc::ptr_eq(cur, &newer)));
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
        let empty_mineru_models = dir.join("empty_mineru_models");
        let model_dir = dir.join("models");
        std::fs::create_dir_all(&model_dir).unwrap();

        let mut engine = FolioEngineConfig::default();
        engine.mineru.tier_ceiling = ParseTier::Basic;
        save_engine_config(&dir, &engine).unwrap();

        // 1) Offline + no local VLM + no external VLM URL: degrades to Flash when no small pack,
        //    or Basic when ONNX small pack is installed (B3 Blocker-2).
        let mut settings = default_app_settings();
        settings.service_hub.model_dir = model_dir.to_string_lossy().into_owned();
        settings.service_hub.default_parse_tier = ParseTier::Advanced;
        settings.service_hub.model_source = ModelSource::Huggingface;
        settings.service_hub.offline_lock = true;

        let cfg_empty = mineru_launch_config_with_context(
            dir.join("mineru"),
            &settings,
            &dir,
            None,
            &empty_mineru_models,
        );
        assert_eq!(cfg_empty.tier_ceiling, ParseTier::Flash);
        assert_eq!(cfg_empty.tier, ParseTier::Flash);
        assert!(cfg_empty.offline_lock);
        assert_eq!(cfg_empty.effective_model_source(), ModelSource::Local);
        let env = folio_core::build_mineru_env(&cfg_empty);
        assert_eq!(
            env.get("MINERU_MODEL_SOURCE").map(String::as_str),
            Some("local")
        );
        assert_eq!(env.get("HF_HUB_OFFLINE").map(String::as_str), Some("1"));

        // 2) SmallOnly + ONNX pack installed (even when online) stays capped at Basic.
        seed_model_pack(&model_dir, "MinerU-4.5_models_onnx");
        let mut small_settings = settings.clone();
        small_settings.service_hub.offline_lock = false;
        small_settings.setup.pack_choice = MinerUPackChoice::SmallOnly;
        small_settings.service_hub.default_parse_tier = ParseTier::Standard;
        let cfg_small = mineru_launch_config_with_context(
            dir.join("mineru"),
            &small_settings,
            &dir,
            None,
            &empty_mineru_models,
        );
        assert_eq!(cfg_small.tier_ceiling, ParseTier::Basic);
        assert_eq!(cfg_small.tier, ParseTier::Basic);

        // 3) Offline + ONNX small pack + NO VLM stays capped at Basic.
        let cfg_offline_basic = mineru_launch_config_with_context(
            dir.join("mineru"),
            &settings,
            &dir,
            None,
            &empty_mineru_models,
        );
        assert_eq!(cfg_offline_basic.tier_ceiling, ParseTier::Basic);

        // 4) Offline + loopback external vlm_server_url allows upgrading to Advanced.
        let cfg_loopback_vlm = mineru_launch_config_with_context(
            dir.join("mineru"),
            &settings,
            &dir,
            Some("http://127.0.0.1:18080/v1".into()),
            &empty_mineru_models,
        );
        assert_eq!(cfg_loopback_vlm.tier_ceiling, ParseTier::Advanced);

        // 5) Offline + non-loopback vlm_server_url is blocked by offline lock, so ceiling stays Basic.
        let cfg_remote_vlm = mineru_launch_config_with_context(
            dir.join("mineru"),
            &settings,
            &dir,
            Some("https://vlm.example.com/v1".into()),
            &empty_mineru_models,
        );
        assert_eq!(cfg_remote_vlm.tier_ceiling, ParseTier::Basic);

        // 6) Offline + local GGUF VLM pack installed allows upgrading to Advanced.
        seed_model_pack(&model_dir, "MinerU2.5-Pro-2605-1.2B-GGUF");
        let cfg_local_vlm = mineru_launch_config_with_context(
            dir.join("mineru"),
            &settings,
            &dir,
            None,
            &empty_mineru_models,
        );
        assert_eq!(cfg_local_vlm.tier_ceiling, ParseTier::Advanced);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn save_settings_rejects_invalid_engine_fields_before_touching_sqlite_or_offline_lock() {
        let dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../target/test_tmp")
            .join(format!("save_settings_atomic_{}", folio_core::new_uuid()));
        let state = build_isolated_test_state(&dir, Arc::new(folio_core::FallbackPdfBackend));

        // Seed valid baseline settings first.
        let mut baseline = default_app_settings();
        baseline.service_hub.model_dir = dir.join("models").to_string_lossy().into_owned();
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
        upgraded.service_hub.default_parse_tier = ParseTier::Advanced;
        save_settings_inner(&state, upgraded).await.unwrap();
        assert_eq!(
            state.mineru.lock().await.config().tier_ceiling,
            ParseTier::Advanced
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn get_setup_status_stays_unlocked_during_mineru_readiness_wait() {
        let dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../target/test_tmp")
            .join(format!("setup_unlocked_{}", folio_core::new_uuid()));
        let state = Arc::new(build_isolated_test_state(
            &dir,
            Arc::new(folio_core::FallbackPdfBackend),
        ));
        // Point MinerU health probe at an unbound loopback port so probes fail fast (<5ms).
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let unused_port = listener.local_addr().unwrap().port();
        drop(listener);
        {
            let mut mgr = state.mineru.lock().await;
            let mut cfg = mgr.config().clone();
            cfg.port = unused_port;
            let url = cfg.base_url();
            mgr.set_config(cfg);
            state.set_mineru_endpoint(url, unused_port);
        }

        let cancel = CancellationToken::new();
        let state_wait = Arc::clone(&state);
        let cancel_wait = cancel.clone();
        let base_url = state.mineru_base_url();
        let waiter = tokio::spawn(async move {
            wait_mineru_ready_unlocked(
                &state_wait.mineru,
                &state_wait.http,
                &base_url,
                Duration::from_secs(10),
                cancel_wait,
            )
            .await
        });

        tokio::time::sleep(Duration::from_millis(50)).await;
        let t0 = Instant::now();
        let status = get_setup_status_inner(&state, None).await.unwrap();
        assert!(!status.mineru_reachable);
        assert!(
            t0.elapsed() < Duration::from_secs(2),
            "get_setup_status blocked during readiness wait: {:?}",
            t0.elapsed()
        );

        cancel.cancel();
        let wait_res = waiter.await.unwrap();
        assert!(matches!(wait_res, Err(MinerUError::Canceled)));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn install_mineru_handles_missing_python_reentrancy_cancel_and_offline_preempt() {
        use std::os::unix::fs::PermissionsExt;

        let dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../target/test_tmp")
            .join(format!("install_mineru_{}", folio_core::new_uuid()));
        let state = Arc::new(build_isolated_test_state(
            &dir,
            Arc::new(folio_core::FallbackPdfBackend),
        ));
        let mut settings = default_app_settings();
        settings.service_hub.model_dir = dir.join("models").to_string_lossy().into_owned();
        settings.service_hub.offline_lock = false;
        save_settings_inner(&state, settings.clone()).await.unwrap();

        // 1) Missing supported host Python is rejected cleanly without spawning.
        let bad_plan = MinerUInstallPlan {
            venv_dir: dir.join("venv_missing_py"),
            uv_bin: None,
            python_bin: None,
            python_version: Some("3.9.6".into()),
            python_ok: false,
            pypi_mirror: PypiMirror::Aliyun,
            mineru_version: "4.5.6",
            shell_command: String::new(),
        };
        let err = install_mineru_with_plan(&state, bad_plan, |_| {})
            .await
            .unwrap_err();
        assert!(err.contains("brew install python@3.12"), "err: {err}");

        // 2) Fake slow `uv` spawning a background child in the same process group:
        //    verify re-entrancy guard + cancellation kills the whole process group.
        let fake_bin = dir.join("bin");
        std::fs::create_dir_all(&fake_bin).unwrap();
        let child_pid_file = dir.join("grandchild.pid");
        let fake_py = fake_bin.join("python3.12");
        std::fs::write(&fake_py, "#!/bin/sh\necho '3.12.12'\n").unwrap();
        std::fs::set_permissions(&fake_py, std::fs::Permissions::from_mode(0o755)).unwrap();

        let slow_uv = fake_bin.join("uv_slow");
        std::fs::write(
            &slow_uv,
            format!(
                "#!/bin/sh\nsleep 30 &\necho $! > '{}'\necho 'creating slow venv'\nwait\n",
                child_pid_file.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&slow_uv, std::fs::Permissions::from_mode(0o755)).unwrap();

        let slow_plan = MinerUInstallPlan {
            venv_dir: dir.join("venv_slow"),
            uv_bin: Some(slow_uv),
            python_bin: Some(fake_py.clone()),
            python_version: Some("3.12.12".into()),
            python_ok: true,
            pypi_mirror: PypiMirror::Aliyun,
            mineru_version: "4.5.6",
            shell_command: String::new(),
        };

        let events = Arc::new(Mutex::new(Vec::<String>::new()));
        let events_cb = Arc::clone(&events);
        let state_bg = Arc::clone(&state);
        let plan_bg = slow_plan.clone();
        let task = tokio::spawn(async move {
            install_mineru_with_plan(&state_bg, plan_bg, move |evt| {
                events_cb.lock().unwrap().push(evt.stage);
            })
            .await
        });

        // Wait until grandchild pid is written so the subprocess group is definitely alive.
        let mut grandchild_pid: Option<u32> = None;
        for _ in 0..40 {
            if let Ok(raw) = std::fs::read_to_string(&child_pid_file) {
                if let Ok(pid) = raw.trim().parse::<u32>() {
                    grandchild_pid = Some(pid);
                    break;
                }
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        let gpid = grandchild_pid.expect("grandchild pid should be recorded");

        // Second concurrent install must fail with re-entrancy guard.
        let reentrant_err = install_mineru_with_plan(&state, slow_plan.clone(), |_| {})
            .await
            .unwrap_err();
        assert!(
            reentrant_err.contains("正在安装中"),
            "unexpected re-entrancy error: {reentrant_err}"
        );

        // Enabling offline_lock immediately preempts the running install and kills the process group.
        let mut locked = settings.clone();
        locked.service_hub.offline_lock = true;
        save_settings_inner(&state, locked).await.unwrap();

        let install_res = task.await.unwrap();
        assert!(install_res.is_err());
        assert!(install_res.unwrap_err().contains("取消"));
        assert!(events.lock().unwrap().iter().any(|s| s == "canceled"));

        // Verify grandchild in the process group was terminated.
        tokio::time::sleep(Duration::from_millis(100)).await;
        let still_alive = std::process::Command::new("/bin/kill")
            .args(["-0", &gpid.to_string()])
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        assert!(
            !still_alive,
            "grandchild PID {gpid} leaked after preemption"
        );

        // 3) Happy path with fake fast `uv` producing `mineru-api` + 4.5.6 METADATA.
        let mut unlocked = settings.clone();
        unlocked.service_hub.offline_lock = false;
        save_settings_inner(&state, unlocked.clone()).await.unwrap();

        let ok_uv = fake_bin.join("uv_ok");
        let ok_venv = dir.join("venv_ok");
        std::fs::write(
            &ok_uv,
            format!(
                "#!/bin/sh\nif [ \"$1\" = \"venv\" ]; then\n  mkdir -p '{venv}/bin' '{venv}/lib/python3.12/site-packages/mineru-4.5.6.dist-info'\n  echo '#!/bin/sh' > '{venv}/bin/python'\n  chmod +x '{venv}/bin/python'\n  echo 'venv created'\n  exit 0\nfi\nif [ \"$1\" = \"pip\" ]; then\n  echo '#!/bin/sh' > '{venv}/bin/mineru-api'\n  chmod +x '{venv}/bin/mineru-api'\n  printf 'Name: mineru\\nVersion: 4.5.6\\n' > '{venv}/lib/python3.12/site-packages/mineru-4.5.6.dist-info/METADATA'\n  echo 'installed mineru 4.5.6'\n  exit 0\nfi\nexit 1\n",
                venv = ok_venv.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&ok_uv, std::fs::Permissions::from_mode(0o755)).unwrap();

        let ok_plan = MinerUInstallPlan {
            venv_dir: ok_venv,
            uv_bin: Some(ok_uv),
            python_bin: Some(fake_py),
            python_version: Some("3.12.12".into()),
            python_ok: true,
            pypi_mirror: PypiMirror::Tsinghua,
            mineru_version: "4.5.6",
            shell_command: String::new(),
        };
        let ok_stages = Arc::new(Mutex::new(Vec::<String>::new()));
        let ok_stages_cb = Arc::clone(&ok_stages);
        install_mineru_with_plan(&state, ok_plan, move |evt| {
            ok_stages_cb.lock().unwrap().push(evt.stage);
        })
        .await
        .unwrap();
        let stages = ok_stages.lock().unwrap().clone();
        assert!(stages.contains(&"creating_venv".to_string()));
        assert!(stages.contains(&"installing_packages".to_string()));
        assert!(stages.contains(&"verifying".to_string()));
        assert_eq!(stages.last().map(String::as_str), Some("done"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn run_tracked_download_writes_mineru_complete_manifest_on_existing_pack_hit() {
        let dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../target/test_tmp")
            .join(format!("tracked_dl_manifest_{}", folio_core::new_uuid()));
        let state = build_isolated_test_state(&dir, Arc::new(folio_core::FallbackPdfBackend));
        let model_dir = dir.join("models");
        let entry = find_model_entry("MinerU2.5-Pro-2605-1.2B-GGUF").unwrap();
        let pack_dir = model_dir.join(&entry.id);
        for spec in &entry.default_files {
            let p = pack_dir.join(&spec.filename);
            if let Some(parent) = p.parent() {
                std::fs::create_dir_all(parent).unwrap();
            }
            std::fs::File::create(&p)
                .unwrap()
                .set_len(spec.size_bytes.unwrap_or(2048))
                .unwrap();
        }
        let marker = pack_dir.join(folio_core::MINERU_COMPLETE_MARKER);
        assert!(!marker.exists());

        let first = &entry.default_files[0];
        let target = pack_dir.join(&first.filename);
        let progress_events = Arc::new(Mutex::new(Vec::<ModelDownloadProgressEvent>::new()));
        let progress_cb = Arc::clone(&progress_events);
        let out = run_tracked_download(
            &state,
            TrackedDownloadSpec {
                source: ModelSource::Modelscope,
                token_model_id: &entry.id,
                filename: &first.filename,
                url: "https://modelscope.cn/models/unused",
                target,
                expected_size: first.size_bytes,
                expected_sha256: None,
                is_mineru: true,
                model_dir: model_dir.clone(),
            },
            move |evt| progress_cb.lock().unwrap().push(evt),
        )
        .await
        .unwrap();

        assert_eq!(out.bytes_written, first.size_bytes.unwrap());
        // S3: no sha256 pinned -> skipped full-file hashing on existing hit, and wrote `.mineru_complete`.
        assert!(out.sha256.is_empty());
        assert!(marker.is_file(), ".mineru_complete should be created");
        assert_eq!(progress_events.lock().unwrap().len(), 1);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn shutdown_app_state_kills_install_process_group_and_is_idempotent() {
        use std::os::unix::fs::PermissionsExt;

        let dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../target/test_tmp")
            .join(format!("shutdown_cleanup_{}", folio_core::new_uuid()));
        let state = Arc::new(build_isolated_test_state(
            &dir,
            Arc::new(folio_core::FallbackPdfBackend),
        ));
        let mut settings = default_app_settings();
        settings.service_hub.model_dir = dir.join("models").to_string_lossy().into_owned();
        save_settings_inner(&state, settings.clone()).await.unwrap();

        let fake_bin = dir.join("bin");
        std::fs::create_dir_all(&fake_bin).unwrap();
        let pid_file = dir.join("child.pid");
        let fake_py = fake_bin.join("python3.12");
        std::fs::write(&fake_py, "#!/bin/sh\necho '3.12.12'\n").unwrap();
        std::fs::set_permissions(&fake_py, std::fs::Permissions::from_mode(0o755)).unwrap();
        let slow_uv = fake_bin.join("uv");
        std::fs::write(
            &slow_uv,
            format!(
                "#!/bin/sh\nsleep 30 &\necho $! > '{}'\nwait\n",
                pid_file.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&slow_uv, std::fs::Permissions::from_mode(0o755)).unwrap();

        let plan = MinerUInstallPlan {
            venv_dir: dir.join("venv"),
            uv_bin: Some(slow_uv),
            python_bin: Some(fake_py),
            python_version: Some("3.12.12".into()),
            python_ok: true,
            pypi_mirror: PypiMirror::Aliyun,
            mineru_version: "4.5.6",
            shell_command: String::new(),
        };
        let state_bg = Arc::clone(&state);
        let install_task =
            tokio::spawn(async move { install_mineru_with_plan(&state_bg, plan, |_| {}).await });

        let mut gpid: Option<u32> = None;
        for _ in 0..40 {
            if let Ok(raw) = std::fs::read_to_string(&pid_file) {
                if let Ok(pid) = raw.trim().parse::<u32>() {
                    gpid = Some(pid);
                    break;
                }
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        let gpid = gpid.expect("install child pid");

        // H1: two concurrent shutdown callers must BOTH wait for cleanup to finish instead
        // of the second caller early-returning mid-cleanup.
        let t0 = Instant::now();
        let ((), ()) = tokio::join!(shutdown_app_state(&state), shutdown_app_state(&state));
        assert!(t0.elapsed() < Duration::from_secs(2));
        // Subsequent call after completion is an immediate idempotent no-op.
        shutdown_app_state(&state).await;

        let _ = install_task.await;
        tokio::time::sleep(Duration::from_millis(100)).await;
        let alive = std::process::Command::new("/bin/kill")
            .args(["-0", &gpid.to_string()])
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        assert!(!alive, "grandchild PID {gpid} survived shutdown_app_state");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn download_token_guard_preserves_newer_token_on_concurrent_replace() {
        let map: Arc<Mutex<HashMap<String, Arc<CancellationToken>>>> =
            Arc::new(Mutex::new(HashMap::new()));
        let key = download_key("MinerU-4.5_models_onnx", "Table/unet.onnx");
        let older = Arc::new(CancellationToken::new());
        let newer = Arc::new(CancellationToken::new());
        map.lock().unwrap().insert(key.clone(), Arc::clone(&newer));
        {
            let _old_guard = DownloadTokenGuard {
                tokens: Arc::clone(&map),
                key: key.clone(),
                token: older,
            };
        }
        assert!(
            map.lock()
                .unwrap()
                .get(&key)
                .is_some_and(|cur| Arc::ptr_eq(cur, &newer)),
            "dropping stale guard must not remove newer concurrent download token (M2)"
        );
        {
            let _new_guard = DownloadTokenGuard {
                tokens: Arc::clone(&map),
                key: key.clone(),
                token: newer,
            };
        }
        assert!(map.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn stop_mineru_inner_preempts_queued_start_without_blocking() {
        let dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../target/test_tmp")
            .join(format!("m1_epoch_preempt_{}", folio_core::new_uuid()));
        let state = Arc::new(build_isolated_test_state(
            &dir,
            Arc::new(folio_core::FallbackPdfBackend),
        ));

        // Hold `mineru_lifecycle` to simulate an active startup, then queue a start behind it.
        let held = Arc::clone(&state.mineru_lifecycle).lock_owned().await;
        let state_start = Arc::clone(&state);
        let queued_start = tokio::spawn(async move {
            start_mineru_and_wait(&state_start, Duration::from_secs(90), "failed").await
        });
        tokio::time::sleep(Duration::from_millis(30)).await;

        let state_stop = Arc::clone(&state);
        let stop_task = tokio::spawn(async move {
            stop_mineru_inner(&state_stop).await;
        });
        tokio::time::sleep(Duration::from_millis(30)).await;
        drop(held);

        let t0 = Instant::now();
        let start_res = queued_start.await.unwrap();
        stop_task.await.unwrap();
        assert!(
            t0.elapsed() < Duration::from_secs(2),
            "queued start must abort immediately after stop preemption (M1)"
        );
        assert_eq!(start_res.unwrap_err(), "MinerU 启动已取消。");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn prepare_safe_model_dir_rejects_bundles_symlinks_and_relative_paths() {
        let dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../target/test_tmp")
            .join(format!("m4_model_dir_{}", folio_core::new_uuid()));
        std::fs::create_dir_all(&dir).unwrap();

        let ok_dir = dir.join("models");
        let resolved = prepare_safe_model_dir(&format!("  {}  ", ok_dir.display())).unwrap();
        assert!(resolved.is_dir());

        assert!(prepare_safe_model_dir("").is_err());
        assert!(prepare_safe_model_dir("relative/models").is_err());
        assert!(prepare_safe_model_dir(&format!("{}/bad\0dir", dir.display())).is_err());
        assert!(prepare_safe_model_dir(&dir.join("Evil.app").to_string_lossy()).is_err());
        assert!(prepare_safe_model_dir(&dir.join("run.command").to_string_lossy()).is_err());

        let file_path = dir.join("regular.txt");
        std::fs::write(&file_path, b"not a dir").unwrap();
        assert!(prepare_safe_model_dir(&file_path.to_string_lossy()).is_err());

        #[cfg(unix)]
        {
            let link_dir = dir.join("link_models");
            std::os::unix::fs::symlink(&ok_dir, &link_dir).unwrap();
            assert!(prepare_safe_model_dir(&link_dir.to_string_lossy()).is_err());
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn spawn_install_output_reader_handles_non_utf8_and_long_lines_to_eof() {
        let (mut writer, reader) = tokio::io::duplex(256);
        let tail = Arc::new(Mutex::new(VecDeque::new()));
        let lines = Arc::new(Mutex::new(Vec::<String>::new()));
        let lines_cb = Arc::clone(&lines);
        let handle = spawn_install_output_reader(
            reader,
            "installing_packages",
            "installing".into(),
            Arc::clone(&tail),
            Arc::new(move |evt: MineruInstallProgressEvent| {
                if let Some(line) = evt.line {
                    lines_cb.lock().unwrap().push(line);
                }
            }),
        );

        use tokio::io::AsyncWriteExt;
        writer.write_all(b"prefix \xff\xfe suffix\n").await.unwrap();
        writer.write_all(&vec![b'x'; 24 * 1024]).await.unwrap();
        writer
            .write_all(b"\nafter_invalid_and_huge\n")
            .await
            .unwrap();
        drop(writer);

        handle.await.unwrap();
        let captured = lines.lock().unwrap().clone();
        assert_eq!(captured.len(), 3);
        assert!(captured[0].contains("prefix") && captured[0].contains("suffix"));
        assert_eq!(captured[2], "after_invalid_and_huge");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn install_mineru_cancel_reports_canceled_and_kills_sigterm_ignoring_grandchild() {
        use std::os::unix::fs::PermissionsExt;

        let dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../target/test_tmp")
            .join(format!("h2_cancel_race_{}", folio_core::new_uuid()));
        let state = Arc::new(build_isolated_test_state(
            &dir,
            Arc::new(folio_core::FallbackPdfBackend),
        ));
        let mut settings = default_app_settings();
        settings.service_hub.model_dir = dir.join("models").to_string_lossy().into_owned();
        save_settings_inner(&state, settings).await.unwrap();

        let fake_bin = dir.join("bin");
        std::fs::create_dir_all(&fake_bin).unwrap();
        let fake_py = fake_bin.join("python3.12");
        std::fs::write(&fake_py, "#!/bin/sh\necho '3.12.12'\n").unwrap();
        std::fs::set_permissions(&fake_py, std::fs::Permissions::from_mode(0o755)).unwrap();

        // Child exits immediately on SIGTERM, while grandchild traps SIGTERM and sleeps.
        // H2 guarantees `stage: "canceled"` (never `"failed"`) AND grandchild killed via -KILL.
        let pid_file = dir.join("stubborn_grandchild.pid");
        let uv_race = fake_bin.join("uv_race");
        std::fs::write(
            &uv_race,
            format!(
                "#!/bin/sh\n/bin/sh -c \"trap '' TERM; sleep 30\" &\necho $! > '{}'\nwhile true; do sleep 1; done\n",
                pid_file.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&uv_race, std::fs::Permissions::from_mode(0o755)).unwrap();

        let plan = MinerUInstallPlan {
            venv_dir: dir.join("venv"),
            uv_bin: Some(uv_race),
            python_bin: Some(fake_py),
            python_version: Some("3.12.12".into()),
            python_ok: true,
            pypi_mirror: PypiMirror::Aliyun,
            mineru_version: "4.5.6",
            shell_command: String::new(),
        };
        let stages = Arc::new(Mutex::new(Vec::<String>::new()));
        let stages_cb = Arc::clone(&stages);
        let state_bg = Arc::clone(&state);
        let task = tokio::spawn(async move {
            install_mineru_with_plan(&state_bg, plan, move |evt| {
                stages_cb.lock().unwrap().push(evt.stage);
            })
            .await
        });

        let mut gpid: Option<u32> = None;
        for _ in 0..40 {
            if let Ok(raw) = std::fs::read_to_string(&pid_file) {
                if let Ok(pid) = raw.trim().parse::<u32>() {
                    gpid = Some(pid);
                    break;
                }
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        let gpid = gpid.expect("stubborn grandchild pid");

        assert!(state.cancel_mineru_install());
        let err = task.await.unwrap().unwrap_err();
        assert_eq!(err, "已取消 MinerU 安装。");
        let observed = stages.lock().unwrap().clone();
        assert_eq!(observed.last().map(String::as_str), Some("canceled"));
        assert!(
            !observed.iter().any(|s| s == "failed"),
            "stages: {observed:?}"
        );

        tokio::time::sleep(Duration::from_millis(120)).await;
        let still_alive = std::process::Command::new("/bin/kill")
            .args(["-0", &gpid.to_string()])
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        assert!(
            !still_alive,
            "SIGTERM-ignoring grandchild PID {gpid} leaked after cancel (H2)"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn save_settings_syncs_local_mineru_ocr_route_model_id_with_default_tier() {
        let dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../target/test_tmp")
            .join(format!("g1_n1_sync_model_id_{}", folio_core::new_uuid()));
        let state = build_isolated_test_state(&dir, Arc::new(folio_core::FallbackPdfBackend));

        let mut settings = default_app_settings();
        settings.service_hub.model_dir = dir.join("models").to_string_lossy().into_owned();
        settings.service_hub.default_parse_tier = ParseTier::Basic;
        let saved = save_settings_inner(&state, settings).await.unwrap();
        let ocr_route = saved
            .service_hub
            .routes
            .iter()
            .find(|r| r.capability == CapabilityId::Ocr)
            .expect("ocr route");
        assert_eq!(ocr_route.model_id.as_deref(), Some("MinerU-4.5-basic"));

        let loaded = load_app_settings(&state).await.unwrap();
        let loaded_ocr = loaded
            .service_hub
            .routes
            .iter()
            .find(|r| r.capability == CapabilityId::Ocr)
            .expect("loaded ocr route");
        assert_eq!(loaded_ocr.model_id.as_deref(), Some("MinerU-4.5-basic"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn load_app_settings_normalizes_empty_and_legacy_model_dir_without_altering_custom() {
        let dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../target/test_tmp")
            .join(format!("legacy_model_dir_{}", folio_core::new_uuid()));
        let state = build_isolated_test_state(&dir, Arc::new(folio_core::FallbackPdfBackend));
        let db = state.db_handle().await.unwrap();

        // 1. Legacy pre-alpha.7 default path is migrated onto com.folio-mac.app/models.
        let mut legacy = default_app_settings();
        legacy.service_hub.model_dir = LEGACY_MODEL_DIR_DISPLAY.to_string();
        db.set_setting(
            SETTINGS_DB_KEY.to_string(),
            serde_json::to_string(&legacy).unwrap(),
        )
        .await
        .unwrap();
        let loaded = load_app_settings(&state).await.unwrap();
        assert_eq!(loaded.service_hub.model_dir, DEFAULT_MODEL_DIR_DISPLAY);

        // 2. Empty string is normalized to the unified default path.
        let mut empty = default_app_settings();
        empty.service_hub.model_dir = "   ".to_string();
        db.set_setting(
            SETTINGS_DB_KEY.to_string(),
            serde_json::to_string(&empty).unwrap(),
        )
        .await
        .unwrap();
        let loaded_empty = load_app_settings(&state).await.unwrap();
        assert_eq!(
            loaded_empty.service_hub.model_dir,
            DEFAULT_MODEL_DIR_DISPLAY
        );

        // 3. Explicit custom / isolated test directory is preserved verbatim.
        let custom_dir = dir.join("custom_models").to_string_lossy().into_owned();
        let mut custom = default_app_settings();
        custom.service_hub.model_dir = custom_dir.clone();
        db.set_setting(
            SETTINGS_DB_KEY.to_string(),
            serde_json::to_string(&custom).unwrap(),
        )
        .await
        .unwrap();
        let loaded_custom = load_app_settings(&state).await.unwrap();
        assert_eq!(loaded_custom.service_hub.model_dir, custom_dir);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn resolve_installed_model_dir_for_reveal_enforces_installation_and_security_boundaries() {
        let dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../target/test_tmp")
            .join(format!("reveal_model_{}", folio_core::new_uuid()));
        let model_dir = dir.join("models");
        let mineru_dir = dir.join("mineru_models");
        let outside = dir.join("outside");
        std::fs::create_dir_all(&model_dir).unwrap();
        std::fs::create_dir_all(&mineru_dir).unwrap();
        std::fs::create_dir_all(&outside).unwrap();

        // 1. Missing model returns clear Chinese error.
        let gemma = find_model_entry("google/embeddinggemma-2").unwrap();
        let err_missing =
            resolve_installed_model_dir_for_reveal(&model_dir, &mineru_dir, &gemma).unwrap_err();
        assert!(
            err_missing.contains("尚未下载"),
            "unexpected missing err: {err_missing}"
        );

        // 2. Installed under safe `--` name under model_dir succeeds.
        let gemma_dir = model_dir.join("google--embeddinggemma-2");
        std::fs::create_dir_all(&gemma_dir).unwrap();
        std::fs::write(gemma_dir.join("model.safetensors"), vec![7u8; 2048]).unwrap();
        let resolved_gemma =
            resolve_installed_model_dir_for_reveal(&model_dir, &mineru_dir, &gemma).unwrap();
        assert_eq!(resolved_gemma, std::fs::canonicalize(&gemma_dir).unwrap());

        // 3. MinerU pack installed under mineru_models_root succeeds.
        let gguf = find_model_entry("MinerU2.5-Pro-2605-1.2B-GGUF").unwrap();
        seed_model_pack(&mineru_dir, &gguf.id);
        let resolved_gguf =
            resolve_installed_model_dir_for_reveal(&model_dir, &mineru_dir, &gguf).unwrap();
        assert_eq!(
            resolved_gguf,
            std::fs::canonicalize(mineru_dir.join(&gguf.id)).unwrap()
        );

        // 4. Disallowed bundle extension root is rejected.
        let app_root = dir.join("Fake.app");
        std::fs::create_dir_all(&app_root).unwrap();
        let err_bundle =
            resolve_installed_model_dir_for_reveal(&app_root, &mineru_dir, &gemma).unwrap_err();
        assert!(
            err_bundle.contains("安全限制"),
            "unexpected bundle err: {err_bundle}"
        );

        // 5. Symlinked root and symlinked model directory escaping root are rejected.
        #[cfg(unix)]
        {
            let link_root = dir.join("link_models");
            std::os::unix::fs::symlink(&model_dir, &link_root).unwrap();
            assert!(
                resolve_installed_model_dir_for_reveal(&link_root, &mineru_dir, &gemma).is_err()
            );

            let qwen = find_model_entry("Qwen/Qwen3-Embedding-0.6B").unwrap();
            let outside_qwen = outside.join("qwen");
            std::fs::create_dir_all(&outside_qwen).unwrap();
            std::fs::write(outside_qwen.join("weights.bin"), vec![3u8; 4096]).unwrap();
            std::os::unix::fs::symlink(&outside_qwen, model_dir.join("Qwen--Qwen3-Embedding-0.6B"))
                .unwrap();
            assert!(
                resolve_installed_model_dir_for_reveal(&model_dir, &mineru_dir, &qwen).is_err()
            );
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn save_settings_rejects_invalid_proxy_and_custom_headers_before_mutating_db() {
        let dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../target/test_tmp")
            .join(format!(
                "save_settings_proxy_val_{}",
                folio_core::new_uuid()
            ));
        let state = build_isolated_test_state(&dir, Arc::new(folio_core::FallbackPdfBackend));

        let mut baseline = default_app_settings();
        baseline.service_hub.model_dir = dir.join("models").to_string_lossy().into_owned();
        save_settings_inner(&state, baseline.clone()).await.unwrap();

        // 1. Invalid custom proxy (empty host)
        let mut bad_host = baseline.clone();
        bad_host.service_hub.proxy = ProxyConfig {
            mode: folio_core::ProxyMode::Custom,
            protocol: folio_core::ProxyProtocol::Http,
            host: "   ".into(),
            port: 7890,
            username: None,
        };
        let err = save_settings_inner(&state, bad_host).await.unwrap_err();
        assert!(
            err.contains("主机") || err.contains("代理"),
            "unexpected err: {err}"
        );
        assert_eq!(
            state.http.proxy_config().mode,
            folio_core::ProxyMode::System
        );

        // 2. Invalid custom proxy (port 0)
        let mut bad_port = baseline.clone();
        bad_port.service_hub.proxy = ProxyConfig {
            mode: folio_core::ProxyMode::Custom,
            protocol: folio_core::ProxyProtocol::Socks5,
            host: "127.0.0.1".into(),
            port: 0,
            username: None,
        };
        let err = save_settings_inner(&state, bad_port).await.unwrap_err();
        assert!(
            err.contains("端口") || err.contains("代理"),
            "unexpected err: {err}"
        );
        assert_eq!(
            state.http.proxy_config().mode,
            folio_core::ProxyMode::System
        );

        // 3. Invalid custom header (forbidden Host)
        let mut bad_header = baseline.clone();
        let mut headers = folio_core::CustomHeadersMap::new();
        headers.insert("Host".into(), "evil.example".into());
        bad_header.service_hub.provider_overrides.insert(
            "custom_local".into(),
            folio_core::ProviderOverride {
                custom_headers: headers,
                ..Default::default()
            },
        );
        let err = save_settings_inner(&state, bad_header).await.unwrap_err();
        assert!(err.contains("custom_local"), "unexpected err: {err}");

        // 4. Case-insensitive duplicate custom header
        let mut dup_header = baseline.clone();
        let mut headers = folio_core::CustomHeadersMap::new();
        headers.insert("X-Token".into(), "abc12345".into());
        headers.insert("x-token".into(), "def67890".into());
        dup_header.service_hub.provider_overrides.insert(
            "custom_local".into(),
            folio_core::ProviderOverride {
                custom_headers: headers,
                ..Default::default()
            },
        );
        let err = save_settings_inner(&state, dup_header).await.unwrap_err();
        assert!(err.contains("custom_local"), "unexpected err: {err}");

        // Verify DB still holds baseline unchanged.
        let persisted = load_app_settings(&state).await.unwrap();
        assert_eq!(
            persisted.service_hub.proxy.mode,
            folio_core::ProxyMode::System
        );
        assert!(!persisted
            .service_hub
            .provider_overrides
            .contains_key("custom_local"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn save_settings_and_proxy_password_secret_hot_reload_http_proxy() {
        let dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../target/test_tmp")
            .join(format!(
                "save_settings_proxy_hot_{}",
                folio_core::new_uuid()
            ));
        let state = build_isolated_test_state(&dir, Arc::new(folio_core::FallbackPdfBackend));

        let mut settings = default_app_settings();
        settings.service_hub.model_dir = dir.join("models").to_string_lossy().into_owned();
        settings.service_hub.proxy = ProxyConfig {
            mode: folio_core::ProxyMode::Custom,
            protocol: folio_core::ProxyProtocol::Socks5,
            host: "127.0.0.1".into(),
            port: 1080,
            username: Some("alice".into()),
        };
        save_settings_inner(&state, settings).await.unwrap();

        let live = state.http.proxy_config();
        assert_eq!(live.mode, folio_core::ProxyMode::Custom);
        assert_eq!(live.protocol, folio_core::ProxyProtocol::Socks5);
        assert_eq!(live.host, "127.0.0.1");
        assert_eq!(live.port, 1080);

        // Hot-reload on set_secret / delete_secret for PROXY_PASSWORD_SECRET_KEY.
        let status = set_secret_inner(&state, PROXY_PASSWORD_SECRET_KEY, "s3cr3t-pass")
            .await
            .unwrap();
        assert!(status.configured);
        assert_eq!(state.http.proxy_config().port, 1080);

        let deleted = delete_secret_inner(&state, PROXY_PASSWORD_SECRET_KEY)
            .await
            .unwrap();
        assert!(deleted);
        assert_eq!(
            state.http.proxy_config().mode,
            folio_core::ProxyMode::Custom
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn restore_backup_reloads_proxy_config_cleanly() {
        let dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../target/test_tmp")
            .join(format!("restore_backup_proxy_{}", folio_core::new_uuid()));
        let state = build_isolated_test_state(&dir, Arc::new(folio_core::FallbackPdfBackend));

        // Save custom HTTP proxy and export backup.
        let mut settings = default_app_settings();
        settings.service_hub.model_dir = dir.join("models").to_string_lossy().into_owned();
        settings.service_hub.proxy = ProxyConfig {
            mode: folio_core::ProxyMode::Custom,
            protocol: folio_core::ProxyProtocol::Http,
            host: "127.0.0.1".into(),
            port: 7890,
            username: None,
        };
        save_settings_inner(&state, settings.clone()).await.unwrap();
        assert_eq!(
            state.http.proxy_config().mode,
            folio_core::ProxyMode::Custom
        );

        let backup_zip = dir.join("backup.zip");
        folio_core::export_library_backup(&dir.join("folio.db"), &state.asset_root, &backup_zip)
            .unwrap();

        // Switch live settings to Direct before restoring.
        settings.service_hub.proxy.mode = folio_core::ProxyMode::Direct;
        save_settings_inner(&state, settings).await.unwrap();
        assert_eq!(
            state.http.proxy_config().mode,
            folio_core::ProxyMode::Direct
        );

        // Restoring the backup must hot-reload the Custom HTTP proxy from the restored DB.
        workspace::restore_backup_inner(&state, &backup_zip)
            .await
            .unwrap();
        let restored = state.http.proxy_config();
        assert_eq!(restored.mode, folio_core::ProxyMode::Custom);
        assert_eq!(restored.protocol, folio_core::ProxyProtocol::Http);
        assert_eq!(restored.port, 7890);

        let _ = std::fs::remove_dir_all(&dir);
    }
}

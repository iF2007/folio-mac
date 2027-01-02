pub mod ocr_accel;
pub mod workspace;
pub use workspace::*;

use std::collections::{HashMap, HashSet, VecDeque};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::process::{Command as StdCommand, Stdio};
use std::sync::atomic::{AtomicU16, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use folio_core::core::ocr_engine::ocr_engine_descriptors_for;
use folio_core::core::presets::{
    migrate_removed_providers, migrate_removed_providers_with_secret_ids,
    validate_custom_cloud_gateways, RETIRED_LEGACY_PROVIDER_IDS,
};
use folio_core::providers::local_server::detected_host_memory_mb;
#[cfg(unix)]
use folio_core::providers::local_server::signal_process_group;
use folio_core::providers::model_hub::is_disallowed_reveal_extension;
use folio_core::*;
use serde::Serialize;
use tauri::{AppHandle, Emitter, State};
use tauri_plugin_opener::OpenerExt;
use tokio::io::{AsyncBufReadExt, AsyncRead, BufReader};
use tokio::process::Command;
use tokio_util::sync::CancellationToken;

pub const SETTINGS_DB_KEY: &str = "app_settings_v1";
pub const MCP_CONFIG_DB_KEY: &str = "mcp_config_v1";
pub const DEFAULT_MODEL_DIR_DISPLAY: &str =
    "~/Library/Application Support/com.folio-mac.app/models";
const PROGRESS_MIN_INTERVAL: Duration = Duration::from_millis(150);
const MAX_LINE_CHARS: usize = 300;
const MAX_RAW_LINE_BYTES: usize = 16 * 1024;
const MAX_TAIL_LINES: usize = 24;
const CANCELED_START: &str = "MinerU 启动已取消。";
const CANCELED_INSTALL: &str = "已取消 MinerU 安装。";

#[derive(Clone)]
pub struct ActiveInstallControl {
    pub cancel: CancellationToken,
    pub active_pgid: Arc<Mutex<Option<u32>>>,
}
pub type MinerUTiersCache = Arc<Mutex<Option<(u64, Vec<String>)>>>;

pub struct AppState {
    pub db: Arc<tokio::sync::RwLock<Option<DbHandle>>>,
    pub(crate) library_ops: tokio::sync::RwLock<()>,
    pub http: HttpClient,
    pub secrets: Arc<SecretVault>,
    pub data_dir: PathBuf,
    pub asset_root: PathBuf,
    pub mineru_models_root: PathBuf,
    pub memory_guard: Arc<Mutex<MemoryGuard>>,
    pub scheduler: PriorityScheduler,
    pub mineru: Arc<tokio::sync::Mutex<MinerUManager>>,
    pub local_vlm: Arc<tokio::sync::Mutex<LocalVlmRuntimeManager>>,
    pub local_vlm_port: Arc<AtomicU16>,
    pub mineru_sem: Arc<tokio::sync::Semaphore>,
    pub local_vlm_sem: Arc<tokio::sync::Semaphore>,
    pub vision_ane_sem: Arc<tokio::sync::Semaphore>,
    pub mineru_base_url: Arc<Mutex<String>>,
    pub mineru_port: Arc<AtomicU16>,
    pub mineru_lifecycle: Arc<tokio::sync::Mutex<()>>,
    pub mineru_lifecycle_epoch: Arc<AtomicU64>,
    pub mineru_start_cancel: Arc<Mutex<Option<Arc<CancellationToken>>>>,
    pub mineru_install_state: Arc<Mutex<Option<ActiveInstallControl>>>,
    pub shutdown_once: Arc<tokio::sync::OnceCell<()>>,
    pub update_install: tokio::sync::Mutex<()>,
    pub pdf_backend: Arc<dyn NativePdfBackend>,
    #[cfg(target_os = "macos")]
    pub macos_pdf: Option<Arc<crate::pdf_bridge::MacOsPdfBridge>>,
    pub tile_cache: Arc<TileCache>,
    pub dict_cache: Arc<Mutex<HashMap<String, Arc<MdxDictionary>>>>,
    pub mcp_config: Arc<Mutex<McpServerConfig>>,
    pub mcp_server: Arc<tokio::sync::Mutex<Option<McpServerHandle>>>,
    pub download_tokens: Arc<Mutex<HashMap<String, Arc<CancellationToken>>>>,
    pub companion_cancels: Arc<Mutex<HashMap<String, Arc<CancellationToken>>>>,
    pub model_ops_lock: Arc<Mutex<HashMap<String, std::sync::Weak<tokio::sync::RwLock<()>>>>>,
    pub pack_sync: Arc<Mutex<()>>,
    pub book_paths: Arc<Mutex<HashMap<String, PathBuf>>>,
    pub source_bytes: Mutex<Option<SourceBytesCache>>,
    pub settings_write: tokio::sync::Mutex<()>,
    pub settings_cache: Arc<tokio::sync::RwLock<Option<(AppSettings, Instant)>>>,
    pub engine_cfg_cache: Arc<Mutex<Option<FolioEngineConfig>>>,
    pub mineru_tiers_cache: MinerUTiersCache,
}
#[derive(Clone)]
pub struct SourceBytesCache {
    pub path: PathBuf,
    pub mtime_secs: u64,
    pub len: u64,
    pub bytes: Arc<Vec<u8>>,
}

pub(crate) fn lock_unpoison<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}
pub(crate) fn to_err(e: impl std::fmt::Display) -> String {
    e.to_string()
}
pub(crate) fn ec<E: std::fmt::Display>(p: &'static str) -> impl FnOnce(E) -> String {
    move |e| format!("{p}：{e}")
}
pub(crate) fn ensure(ok: bool, msg: impl Into<String>) -> Result<(), String> {
    ok.then_some(()).ok_or_else(|| msg.into())
}
async fn timed<F: Future>(ms: u64, f: F) -> Result<F::Output, tokio::time::error::Elapsed> {
    tokio::time::timeout(Duration::from_millis(ms), f).await
}
pub(crate) async fn run_blocking<T: Send + 'static>(
    l: &'static str,
    f: impl FnOnce() -> T + Send + 'static,
) -> Result<T, String> {
    tokio::task::spawn_blocking(f).await.map_err(ec(l))
}
pub(crate) async fn run_blocking_res<T: Send + 'static, E: std::fmt::Display + Send + 'static>(
    l: &'static str,
    f: impl FnOnce() -> Result<T, E> + Send + 'static,
) -> Result<T, String> {
    run_blocking(l, f).await?.map_err(to_err)
}
pub(crate) fn find_route(s: &AppSettings, cap: CapabilityId) -> Option<&CapabilityRoute> {
    s.service_hub.routes.iter().find(|r| r.capability == cap)
}
pub(crate) fn find_enabled_route(s: &AppSettings, cap: CapabilityId) -> Option<&CapabilityRoute> {
    find_route(s, cap).filter(|r| r.enabled && r.target != RouteTargetKind::Disabled)
}
pub(crate) fn cached_engine_config(st: &AppState) -> FolioEngineConfig {
    if let Some(cfg) = lock_unpoison(&st.engine_cfg_cache).clone() {
        return cfg;
    }
    match load_or_create_engine_config(&st.data_dir) {
        Ok(cfg) => {
            *lock_unpoison(&st.engine_cfg_cache) = Some(cfg.clone());
            cfg
        }
        Err(e) => {
            tracing::warn!(error = %e, "folio.yaml 无效，继续使用内置 MinerU 默认值");
            FolioEngineConfig::default()
        }
    }
}
fn sync_packs_locked(sy: &Mutex<()>, mm: &Path, md: &Path) {
    let _g = lock_unpoison(sy);
    let _ = sync_mineru_packs(mm, md);
}
fn is_local_mineru_ocr_active(s: &AppSettings) -> bool {
    find_enabled_route(s, CapabilityId::Ocr).is_some_and(|r| {
        r.target == RouteTargetKind::Local && r.provider_id.as_deref() == Some("mineru_local")
    })
}
fn download_key(model_id: &str, filename: &str) -> String {
    serde_json::json!([model_id, filename]).to_string()
}
fn delete_model_lock_keys(e: &ModelEntry) -> Vec<String> {
    let mut ks = vec![e.id.clone()];
    (!e.hf_repo.is_empty() && e.hf_repo != e.id).then(|| ks.push(e.hf_repo.clone()));
    ks.sort();
    ks.dedup();
    ks
}

impl AppState {
    pub async fn db_handle(&self) -> Result<DbHandle, String> {
        self.db
            .read()
            .await
            .clone()
            .ok_or_else(|| "数据库正在恢复切换中，请稍后重试。".into())
    }
    pub fn mineru_base_url(&self) -> String {
        lock_unpoison(&self.mineru_base_url).clone()
    }
    pub fn set_mineru_endpoint(&self, url: String, port: u16) {
        self.mineru_port.store(port, Ordering::SeqCst);
        *lock_unpoison(&self.mineru_base_url) = url;
    }
    pub fn cancel_mineru_start(&self) {
        let _ = lock_unpoison(&self.mineru_start_cancel)
            .take()
            .map(|t| t.cancel());
    }
    pub fn preempt_mineru_lifecycle(&self) -> u64 {
        let next = self.mineru_lifecycle_epoch.fetch_add(1, Ordering::SeqCst) + 1;
        *lock_unpoison(&self.mineru_tiers_cache) = None;
        self.cancel_mineru_start();
        next
    }
    pub async fn invalidate_settings_cache(&self) {
        *self.settings_cache.write().await = None;
    }
    pub fn invalidate_engine_cfg_cache(&self) {
        *lock_unpoison(&self.engine_cfg_cache) = None;
    }
    pub fn cancel_mineru_install(&self) -> bool {
        let Some(ctrl) = lock_unpoison(&self.mineru_install_state).clone() else {
            return false;
        };
        ctrl.cancel.cancel();
        #[cfg(unix)]
        let _ = (*lock_unpoison(&ctrl.active_pgid)).map(|g| signal_process_group(g, "-TERM"));
        true
    }
    pub fn cancel_all_downloads(&self) {
        lock_unpoison(&self.download_tokens)
            .drain()
            .for_each(|(_, t)| t.cancel());
    }
    pub fn cancel_downloads_for_model(&self, model_id: &str) -> usize {
        let mut m = lock_unpoison(&self.download_tokens);
        let ks: Vec<_> = m
            .keys()
            .filter(|k| {
                serde_json::from_str::<(String, String)>(k).is_ok_and(|(i, _)| i == model_id)
            })
            .cloned()
            .collect();
        let toks: Vec<_> = ks.into_iter().filter_map(|k| m.remove(&k)).collect();
        drop(m);
        let n = toks.len();
        toks.into_iter().for_each(|t| t.cancel());
        n
    }
    pub fn model_op_lock(&self, id: &str) -> Arc<tokio::sync::RwLock<()>> {
        let mut m = lock_unpoison(&self.model_ops_lock);
        m.retain(|_, w| w.strong_count() > 0);
        m.get(id)
            .and_then(std::sync::Weak::upgrade)
            .unwrap_or_else(|| {
                let l = Arc::new(tokio::sync::RwLock::new(()));
                m.insert(id.into(), Arc::downgrade(&l));
                l
            })
    }
}

async fn kill_child_pg(child: &mut tokio::process::Child, pgid: Option<u32>) {
    #[cfg(unix)]
    let _ = pgid.map(|g| signal_process_group(g, "-TERM"));
    let waited = timed(800, child.wait()).await;
    #[cfg(unix)]
    let _ = pgid.map(|g| signal_process_group(g, "-KILL"));
    #[cfg(not(unix))]
    let _ = pgid;
    if waited.is_err() {
        let _ = child.kill().await;
        let _ = timed(300, child.wait()).await;
    }
}
pub(crate) async fn shutdown_app_state(st: &AppState) {
    st.shutdown_once
        .get_or_init(|| shutdown_app_state_inner(st))
        .await;
}
async fn shutdown_app_state_inner(st: &AppState) {
    st.cancel_all_downloads();
    let ctrl = lock_unpoison(&st.mineru_install_state).clone();
    if let Some(ctrl) = ctrl {
        ctrl.cancel.cancel();
        #[cfg(unix)]
        {
            let pgid = *lock_unpoison(&ctrl.active_pgid);
            if let Some(g) = pgid {
                signal_process_group(g, "-TERM");
                tokio::time::sleep(Duration::from_millis(150)).await;
                signal_process_group(g, "-KILL");
            }
        }
    }
    st.preempt_mineru_lifecycle();
    macro_rules! stop_managed {
        ($m:expr, $w:expr) => {
            async {
                match timed(250, $m.lock()).await {
                    Ok(mut g) => {
                        let _ = timed(1_500, g.stop()).await;
                    }
                    Err(_) => {
                        tracing::warn!($w);
                    }
                }
            }
        };
    }
    tokio::join!(
        stop_managed!(st.mineru, "退出时等待 Folio 托管的 MinerU 超时"),
        stop_managed!(st.local_vlm, "退出时等待 Folio 托管的本地 VLM 超时")
    );
    if let Ok(mut g) = timed(100, st.mcp_server.lock()).await {
        let server = g.take();
        drop(g);
        if let Some(server) = server {
            server.stop().await;
        }
    }
}

fn migrate_legacy_route_models(s: &mut AppSettings) -> bool {
    s.service_hub.routes.iter_mut().fold(false, |ch, r| {
        ch | r
            .model_id
            .as_deref()
            .and_then(migrate_legacy_model_id)
            .map(|n| r.model_id = Some(n.into()))
            .is_some()
    })
}
fn sync_ocr_tier_and_route_model(s: &mut AppSettings, prev: Option<&AppSettings>) -> bool {
    let mut ch = false;
    let active = find_enabled_route(s, CapabilityId::Ocr)
        .and_then(|r| r.provider_id.as_deref())
        .filter(|x| !x.trim().is_empty())
        .unwrap_or("mineru_local")
        .to_string();
    let mineru = is_local_mineru_ocr_active(s);
    if let (true, Some(p)) = (mineru, prev) {
        let cur = find_route(s, CapabilityId::Ocr).and_then(|r| r.model_id.as_deref());
        let old = find_route(p, CapabilityId::Ocr).and_then(|r| r.model_id.as_deref());
        if old != cur && p.service_hub.default_parse_tier == s.service_hub.default_parse_tier {
            if let Some(t) = cur
                .and_then(|id| ParseTier::from_mineru_wire(id.trim().strip_prefix("MinerU-4.5-")?))
                .filter(|&t| t != s.service_hub.default_parse_tier)
            {
                s.service_hub.default_parse_tier = t;
                ch = true;
            }
        }
    }
    let norm = normalize_tier_for_engine(&active, s.service_hub.default_parse_tier);
    if s.service_hub.default_parse_tier != norm {
        s.service_hub.default_parse_tier = norm;
        ch = true;
    }
    if mineru {
        let exp = format!("MinerU-4.5-{}", s.service_hub.default_parse_tier.as_str());
        for r in s.service_hub.routes.iter_mut().filter(|r| {
            r.capability == CapabilityId::Ocr
                && r.target == RouteTargetKind::Local
                && r.provider_id.as_deref() == Some("mineru_local")
        }) {
            let ok = r
                .model_id
                .as_deref()
                .map(str::trim)
                .is_none_or(|id| id.is_empty() || id.starts_with("MinerU-4.5-"));
            if ok && r.model_id.as_deref() != Some(exp.as_str()) {
                r.model_id = Some(exp.clone());
                ch = true;
            }
        }
    }
    ch
}

/// Generic RAII guard running a cleanup closure on drop.
pub(crate) struct SlotGuard(Option<Box<dyn FnOnce() + Send>>);
impl SlotGuard {
    pub(crate) fn map_remove_if_same<V: Send + Sync + 'static>(
        map: Arc<Mutex<HashMap<String, Arc<V>>>>,
        key: String,
        token: Arc<V>,
    ) -> Self {
        Self(Some(Box::new(move || {
            let mut m = lock_unpoison(&map);
            let _ = m
                .get(&key)
                .is_some_and(|c| Arc::ptr_eq(c, &token))
                .then(|| m.remove(&key));
        })))
    }
    pub(crate) fn option_clear_if_same<V: Send + Sync + 'static>(
        slot: Arc<Mutex<Option<Arc<V>>>>,
        token: Arc<V>,
    ) -> Self {
        Self(Some(Box::new(move || {
            let mut g = lock_unpoison(&slot);
            let _ = g
                .as_ref()
                .is_some_and(|c| Arc::ptr_eq(c, &token))
                .then(|| *g = None);
        })))
    }
    pub(crate) fn option_clear<V: Send + 'static>(slot: Arc<Mutex<Option<V>>>) -> Self {
        Self(Some(Box::new(move || {
            *lock_unpoison(&slot) = None;
        })))
    }
}
impl Drop for SlotGuard {
    fn drop(&mut self) {
        if let Some(f) = self.0.take() {
            f();
        }
    }
}

/// Remove retired v0.2.0 `"postprocess"` capability entries from raw `AppSettings` JSON.
pub fn scrub_legacy_postprocess_json(val: &mut serde_json::Value) -> bool {
    let Some(hub) = val
        .get_mut("service_hub")
        .and_then(serde_json::Value::as_object_mut)
    else {
        return false;
    };
    let mut scrubbed = false;
    if let Some(routes) = hub
        .get_mut("routes")
        .and_then(serde_json::Value::as_array_mut)
    {
        let before = routes.len();
        routes.retain(|r| {
            r.get("capability").and_then(serde_json::Value::as_str) != Some("postprocess")
        });
        scrubbed |= routes.len() != before;
    }
    if let Some(gateways) = hub
        .get_mut("custom_cloud_gateways")
        .and_then(serde_json::Value::as_array_mut)
    {
        for gw in gateways {
            if let Some(caps) = gw
                .get_mut("capabilities")
                .and_then(serde_json::Value::as_array_mut)
            {
                let before = caps.len();
                caps.retain(|c| c.as_str() != Some("postprocess"));
                scrubbed |= caps.len() != before;
            }
        }
    }
    scrubbed
}

struct MineruVenvUpgrade {
    venv: PathBuf,
    previous: Option<PathBuf>,
    finished: bool,
}

impl MineruVenvUpgrade {
    fn begin(venv: &Path) -> Result<Self, String> {
        let previous = match std::fs::symlink_metadata(venv) {
            Ok(_) => {
                ensure(
                    venv.join("pyvenv.cfg").is_file(),
                    "目标已存在且不是 Python 虚拟环境。",
                )?;
                let previous = venv.with_extension(format!("folio-prev-{}", new_uuid()));
                std::fs::rename(venv, &previous).map_err(ec("暂存原 MinerU 虚拟环境失败"))?;
                Some(previous)
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => return Err(ec("检查 MinerU 虚拟环境失败")(e)),
        };
        Ok(Self {
            venv: venv.to_path_buf(),
            previous,
            finished: false,
        })
    }

    fn rollback(&mut self) -> std::io::Result<()> {
        match std::fs::remove_dir_all(&self.venv) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e),
            _ => {}
        }
        if let Some(previous) = &self.previous {
            std::fs::rename(previous, &self.venv)?;
        }
        self.finished = true;
        Ok(())
    }

    fn commit(mut self) {
        self.finished = true;
        if let Some(previous) = self.previous.take() {
            if let Err(err) = std::fs::remove_dir_all(&previous) {
                tracing::warn!(error = %err, path = %previous.display(), "清理已替换的 MinerU 虚拟环境失败");
            }
        }
    }
}

impl Drop for MineruVenvUpgrade {
    fn drop(&mut self) {
        if !self.finished {
            if let Err(err) = self.rollback() {
                tracing::error!(error = %err, previous = ?self.previous, "恢复原 MinerU 虚拟环境失败");
            }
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
#[derive(Debug, Clone, Serialize)]
pub struct SetupStatus {
    pub runtime: LocalRuntimeStatus,
    pub setup: SetupPreferences,
    pub mineru_reachable: bool,
    pub local_ocr: bool,
    pub show_setup: bool,
}

#[tauri::command]
pub async fn get_settings(state: State<'_, AppState>) -> Result<AppSettings, String> {
    load_app_settings_cached(&state).await
}
pub async fn load_app_settings(st: &AppState) -> Result<AppSettings, String> {
    let mut cache = st.settings_cache.write().await;
    let db = st.db_handle().await?;
    let retired: Vec<String> = RETIRED_LEGACY_PROVIDER_IDS
        .iter()
        .map(|&s| s.into())
        .collect();
    let saved: Vec<String> = st
        .secrets
        .key_status(&retired)
        .await
        .unwrap_or_default()
        .into_iter()
        .filter(|s| s.configured)
        .map(|s| s.key_id)
        .collect();
    let raw = db
        .get_setting(SETTINGS_DB_KEY.into())
        .await
        .map_err(to_err)?;
    let (mut s, wb, strict) = match raw.map(|r| {
        serde_json::from_str::<serde_json::Value>(&r).and_then(|mut v| {
            let scrubbed = scrub_legacy_postprocess_json(&mut v);
            serde_json::from_value::<AppSettings>(v).map(|p| (p, scrubbed))
        })
    }) {
        Some(Ok((mut p, scrubbed))) => {
            let mut ch = scrubbed
                | migrate_legacy_route_models(&mut p)
                | migrate_removed_providers_with_secret_ids(&mut p.service_hub, &saved)
                | sync_ocr_tier_and_route_model(&mut p, None);
            if p.service_hub.model_dir.trim().is_empty() {
                p.service_hub.model_dir = DEFAULT_MODEL_DIR_DISPLAY.into();
                ch = true;
            }
            (p, ch, true)
        }
        other => {
            let is_err = matches!(other, Some(Err(_)));
            let _ = other.and_then(Result::err).map(
                |e| tracing::warn!(error = %e, "设置 JSON 损坏，回退到默认设置以免阻塞资源库加载"),
            );
            let mut d = default_app_settings();
            let ch = migrate_removed_providers_with_secret_ids(&mut d.service_hub, &saved);
            (d, !is_err && ch, false)
        }
    };
    if wb {
        match serde_json::to_string(&s).map_err(to_err) {
            Ok(j) if strict => db
                .set_setting(SETTINGS_DB_KEY.into(), j)
                .await
                .map_err(to_err)?,
            Ok(j) => {
                let _ = db.set_setting(SETTINGS_DB_KEY.into(), j).await;
            }
            Err(e) if strict => return Err(e),
            Err(_) => {}
        }
    }
    overlay_memory_budget_for_host(&mut s, detected_host_memory_mb());
    let eng = cached_engine_config(st);
    let m = &eng.mineru;
    let b = &mut s.service_hub.memory_budget;
    s.service_hub.image_analysis_enabled = m.image_analysis;
    b.pdf_render_dpi = m.pdf_render_dpi;
    b.auto_upscale = m.auto_upscale;
    b.processing_window_size = m.processing_window_size;
    b.max_concurrent_windows = m.max_concurrent_windows;
    *cache = Some((s.clone(), Instant::now()));
    Ok(s)
}
pub async fn load_app_settings_cached(st: &AppState) -> Result<AppSettings, String> {
    if let Some((c, _)) = st
        .settings_cache
        .read()
        .await
        .as_ref()
        .filter(|(_, at)| at.elapsed() < Duration::from_secs(3))
    {
        return Ok(c.clone());
    }
    load_app_settings(st).await
}
pub(crate) fn device_profile_for_host_mb(total_mb: u32) -> String {
    if (15_000..=17_500).contains(&total_mb) {
        "M1 Pro 16GB".into()
    } else {
        format!("{:.0} GB", (total_mb as f64) / 1024.0)
    }
}
fn overlay_memory_budget_for_host(s: &mut AppSettings, total: u32) {
    let b = &mut s.service_hub.memory_budget;
    let legacy_85 = (((total as u64) * 85 / 100) as u32).max(2_048);
    if b.total_unified_memory_mb != total
        || b.app_safe_limit_mb == 0
        || b.app_safe_limit_mb > total
        || b.app_safe_limit_mb == legacy_85
    {
        b.app_safe_limit_mb = recommended_app_safe_limit_mb(total);
    }
    b.total_unified_memory_mb = total;
    b.device_profile = device_profile_for_host_mb(total);
}
fn compute_ceiling(
    mm: &Path,
    md: &Path,
    eng: &FolioEngineConfig,
    s: &AppSettings,
    tier: ParseTier,
    off: bool,
    vlm_url: Option<&str>,
) -> (ParseTier, bool, bool, bool) {
    let req = required_mineru_model_ids(eng, ParseTier::Standard, MinerUPackChoice::Recommended);
    let ok = |i: usize| {
        req.get(i)
            .and_then(|m| find_model_entry(m))
            .is_some_and(|e| is_model_installed(md, &e) || is_model_installed(mm, &e))
    };
    let small_ok = ok(0);
    let vlm_ok = ok(1);
    let ext = vlm_url
        .map(str::trim)
        .filter(|u| !u.is_empty())
        .is_some_and(|u| {
            if !off {
                return true;
            }
            let mut p = MinerULaunchConfig::default_m1_pro_16gb(PathBuf::new(), String::new());
            p.vlm_server_url = Some(u.into());
            p.offline_lock = true;
            build_mineru_api_args(&p)
                .iter()
                .any(|a| a == "--vlm-server-url")
        });
    (
        effective_mineru_tier_ceiling(
            eng.mineru.tier_ceiling,
            tier,
            s.setup.pack_choice,
            vlm_ok,
            small_ok,
            ext,
            off,
        ),
        small_ok,
        vlm_ok,
        ext,
    )
}
pub(crate) async fn compute_effective_mineru_ceiling(
    st: &AppState,
    settings: &AppSettings,
    tier: ParseTier,
) -> (ParseTier, bool, bool, bool) {
    let vlm_url = st.mineru.lock().await.config().vlm_server_url.clone();
    let eng = cached_engine_config(st);
    let mm = st.mineru_models_root.clone();
    let s = settings.clone();
    let off = s.service_hub.offline_lock || st.http.is_offline_locked();
    run_blocking("计算 MinerU 档位上限失败", move || {
        compute_ceiling(
            &mm,
            &expand_user_path(&s.service_hub.model_dir),
            &eng,
            &s,
            tier,
            off,
            vlm_url.as_deref(),
        )
    })
    .await
    .unwrap_or((ParseTier::Flash, false, false, false))
}
fn engine_fields_changed(a: &AppSettings, b: &AppSettings) -> bool {
    let ab = &a.service_hub.memory_budget;
    let bb = &b.service_hub.memory_budget;
    (
        ab.pdf_render_dpi,
        ab.auto_upscale,
        ab.processing_window_size,
        ab.max_concurrent_windows,
        a.service_hub.image_analysis_enabled,
        a.service_hub.model_source,
    ) != (
        bb.pdf_render_dpi,
        bb.auto_upscale,
        bb.processing_window_size,
        bb.max_concurrent_windows,
        b.service_hub.image_analysis_enabled,
        b.service_hub.model_source,
    )
}
fn persist_engine_fields(
    dd: &Path,
    mm: &Path,
    s: &AppSettings,
    vlm_url: Option<String>,
    mineru: bool,
    strict: bool,
) -> Result<bool, String> {
    let mut eng = match load_or_create_engine_config(dd) {
        Ok(e) => e,
        Err(e) if !strict => {
            tracing::warn!(error = %e, "folio.yaml 无效，仅更新非引擎设置时跳过写回");
            return Ok(false);
        }
        Err(e) => return Err(e.to_string()),
    };
    if mineru {
        eng.mineru.tier_ceiling = compute_ceiling(
            mm,
            &expand_user_path(&s.service_hub.model_dir),
            &eng,
            s,
            s.service_hub.default_parse_tier,
            s.service_hub.offline_lock,
            vlm_url.as_deref(),
        )
        .0;
    }
    let b = &s.service_hub.memory_budget;
    eng.mineru.image_analysis = s.service_hub.image_analysis_enabled;
    eng.mineru.pdf_render_dpi = b.pdf_render_dpi;
    eng.mineru.auto_upscale = b.auto_upscale;
    eng.mineru.processing_window_size = b.processing_window_size;
    eng.mineru.max_concurrent_windows = b.max_concurrent_windows;
    save_engine_config(dd, &eng).map_err(to_err)?;
    Ok(true)
}
pub(crate) async fn reload_http_proxy_from_settings(
    st: &AppState,
    proxy: &ProxyConfig,
    fallback: bool,
) -> Result<(), String> {
    let pw = st
        .secrets
        .get_key(PROXY_PASSWORD_SECRET_ID)
        .await
        .map_err(to_err)?;
    match st.http.set_proxy(proxy.clone(), pw) {
        Ok(()) => Ok(()),
        Err(e) if fallback => {
            tracing::warn!(error = %redact_proxy_credentials(&e.to_string()), "代理配置无效，回退为系统代理模式");
            st.http
                .set_proxy(ProxyConfig::default(), None)
                .map_err(to_err)
        }
        Err(e) => Err(e.to_string()),
    }
}

#[tauri::command]
pub async fn save_settings(
    app: AppHandle,
    state: State<'_, AppState>,
    mut settings: serde_json::Value,
) -> Result<AppSettings, String> {
    scrub_legacy_postprocess_json(&mut settings);
    let parsed: AppSettings = serde_json::from_value(settings).map_err(to_err)?;
    let (saved, ocr_changed) = save_settings_inner(&state, parsed).await?;
    refresh_ocr_library(app, ocr_changed);
    Ok(saved)
}

fn refresh_ocr_library(app: AppHandle, ocr_changed: bool) {
    if ocr_changed {
        tauri::async_runtime::spawn(async move {
            crate::parse_worker::refresh_library_runtime(&app).await
        });
    }
}
pub(crate) async fn save_settings_inner(
    st: &AppState,
    settings: AppSettings,
) -> Result<(AppSettings, bool), String> {
    let _library = st.library_ops.read().await;
    let _write = st.settings_write.lock().await;
    save_settings_locked(st, settings).await
}

async fn save_settings_locked(
    st: &AppState,
    mut settings: AppSettings,
) -> Result<(AppSettings, bool), String> {
    let db = st.db_handle().await?;
    let prev: AppSettings = db
        .get_setting(SETTINGS_DB_KEY.into())
        .await
        .ok()
        .flatten()
        .and_then(|r| {
            let mut v = serde_json::from_str::<serde_json::Value>(&r).ok()?;
            scrub_legacy_postprocess_json(&mut v);
            serde_json::from_value(v).ok()
        })
        .unwrap_or_else(default_app_settings);
    let was_lock = st.http.is_offline_locked();
    let prev_proxy = st.http.proxy_config();
    let (prev_ceil, vlm_url) = {
        let m = st.mineru.lock().await;
        (m.config().tier_ceiling, m.config().vlm_server_url.clone())
    };
    if settings.service_hub.model_dir.trim().is_empty() {
        settings.service_hub.model_dir = DEFAULT_MODEL_DIR_DISPLAY.into();
    }
    migrate_legacy_route_models(&mut settings);
    migrate_removed_providers(&mut settings.service_hub);
    sync_ocr_tier_and_route_model(&mut settings, Some(&prev));
    let target_lock = settings.service_hub.offline_lock;
    let rebuild_proxy =
        settings.proxy != prev_proxy && (!target_lock || settings.proxy != prev.proxy);
    let pw = if rebuild_proxy {
        validate_proxy_config(&settings.proxy).map_err(to_err)?;
        if settings.proxy.mode == ProxyMode::Custom || prev_proxy.mode == ProxyMode::Custom {
            st.secrets
                .get_key(PROXY_PASSWORD_SECRET_ID)
                .await
                .map_err(to_err)?
        } else {
            None
        }
    } else {
        None
    };
    validate_custom_cloud_gateways(&settings.service_hub.custom_cloud_gateways)?;
    settings
        .service_hub
        .provider_overrides
        .iter()
        .try_for_each(|(id, ov)| {
            validate_custom_headers(&ov.custom_headers).map_err(|e| format!("供应商 {id} {e}"))
        })?;
    let mineru = is_local_mineru_ocr_active(&settings);
    let eng_chg = engine_fields_changed(&prev, &settings);
    let tier_chg =
        mineru && prev.service_hub.default_parse_tier != settings.service_hub.default_parse_tier;
    let active_kids: HashSet<_> = settings
        .service_hub
        .resolved_providers()
        .into_iter()
        .filter_map(|p| p.secret_key_id)
        .collect();
    let removed: Vec<_> = prev
        .service_hub
        .custom_cloud_gateways
        .iter()
        .filter(|old| {
            !settings
                .service_hub
                .custom_cloud_gateways
                .iter()
                .any(|c| c.id == old.id)
        })
        .map(|o| o.effective_secret_key_id())
        .filter(|k| !active_kids.contains(k))
        .collect();
    let json = serde_json::to_string(&settings).map_err(to_err)?;
    let dd = st.data_dir.clone();
    let mm = st.mineru_models_root.clone();
    let se = settings.clone();
    let yp = engine_config_path(&dd);
    let (prev_yaml, written) = run_blocking("保存引擎配置任务失败", move || {
        let py = std::fs::read(&yp).ok();
        persist_engine_fields(&dd, &mm, &se, vlm_url, mineru, eng_chg || tier_chg).map(|w| (py, w))
    })
    .await??;
    let rollback_yaml = || {
        if written {
            let p = engine_config_path(&st.data_dir);
            let _ = prev_yaml
                .as_ref()
                .map_or_else(|| std::fs::remove_file(&p), |b| std::fs::write(&p, b));
            st.invalidate_engine_cfg_cache();
        }
    };
    if rebuild_proxy {
        if let Err(err) = st.http.set_proxy(settings.proxy.clone(), pw.clone()) {
            rollback_yaml();
            return Err(err.to_string());
        }
    }
    if target_lock {
        st.http.set_offline_lock(true);
        st.cancel_mineru_install();
        st.cancel_all_downloads();
    }
    let mut cache = st.settings_cache.write().await;
    let active = cache.as_ref().map_or(&prev, |(settings, _)| settings);
    let ocr_config = |s: &AppSettings| {
        workspace::current_ocr_provider(s).map(|provider| {
            (
                workspace::ocr_settings_key(s, provider),
                s.service_hub.default_parse_tier,
                s.service_hub.offline_lock,
            )
        })
    };
    let ocr_changed = ocr_config(active) != ocr_config(&settings);
    if let Err(err) = db.set_setting(SETTINGS_DB_KEY.into(), json).await {
        st.http.set_offline_lock(was_lock);
        if rebuild_proxy {
            let _ = st.http.set_proxy(prev_proxy, pw);
        }
        rollback_yaml();
        return Err(err.to_string());
    }
    if ocr_changed {
        st.scheduler.cancel_ocr_jobs();
    }
    st.invalidate_engine_cfg_cache();
    *cache = None;
    drop(cache);
    if !target_lock {
        st.http.set_offline_lock(false);
    }
    for kid in removed {
        let _ = st.secrets.delete_key(&kid).await.map_err(
            |e| tracing::warn!(key_id = %kid, error = %e, "移除自定义云端网关后清理关联密钥失败"),
        );
    }
    apply_runtime_settings(st, &settings).await;
    if was_lock != target_lock
        || eng_chg
        || (mineru && st.mineru.lock().await.config().tier_ceiling != prev_ceil)
        || rebuild_proxy
    {
        restart_running_mineru_if_active(st).await;
    }
    Ok((settings, ocr_changed))
}
pub async fn apply_runtime_settings(st: &AppState, s: &AppSettings) {
    let mb = &s.service_hub.memory_budget;
    lock_unpoison(&st.memory_guard).set_vlm_idle_unload_secs(u64::from(mb.vlm_idle_unload_secs));
    st.scheduler
        .set_preload_radius(u32::from(s.typography.preload_pages));
    let vlm_url = st.mineru.lock().await.config().vlm_server_url.clone();
    let proxy = st.http.subprocess_proxy_env();
    {
        let mut vlm = st.local_vlm.lock().await;
        vlm.set_network_policy(s.service_hub.offline_lock, proxy.clone());
        vlm.set_parallel_override(Some(mb.llama_parallel));
    }
    let home = st.data_dir.join("mineru");
    let dd = st.data_dir.clone();
    let mm = st.mineru_models_root.clone();
    let sc = s.clone();
    let Ok(mut cfg) = run_blocking("构建 MinerU 运行配置任务失败", move || {
        let mut c = mineru_launch_config_with_context(home, &sc, &dd, vlm_url, &mm);
        c.proxy_env = proxy;
        c
    })
    .await
    .map_err(|e| tracing::warn!(error = %e, "构建 MinerU 运行配置任务失败")) else {
        return;
    };
    let mut m = st.mineru.lock().await;
    if m.is_running() {
        cfg.port = m.config().port;
    }
    st.set_mineru_endpoint(cfg.base_url(), cfg.port);
    m.set_config(cfg);
}
pub(crate) async fn restart_running_mineru_if_active(st: &AppState) {
    st.preempt_mineru_lifecycle();
    let _lc = st.mineru_lifecycle.lock().await;
    let running = {
        let mut m = st.mineru.lock().await;
        let r = m.is_running();
        if r {
            m.stop().await;
        }
        r
    };
    if running {
        let _ = start_mineru_subprocess_blocking(st)
            .await
            .map_err(|e| tracing::warn!(error = %e, "配置变更后重启本地 MinerU 失败"));
    }
}
pub fn mineru_launch_config(home: PathBuf, s: &AppSettings, dd: &Path) -> MinerULaunchConfig {
    mineru_launch_config_with_context(home, s, dd, None, &mineru_models_dir())
}
pub(crate) fn mineru_launch_config_with_context(
    home: PathBuf,
    s: &AppSettings,
    dd: &Path,
    vlm_url: Option<String>,
    mm: &Path,
) -> MinerULaunchConfig {
    let mut cfg = MinerULaunchConfig::default_m1_pro_16gb(home, String::new());
    let h = &s.service_hub;
    let b = &h.memory_budget;
    cfg.tier = h.default_parse_tier;
    cfg.model_dir = expand_user_path(&h.model_dir);
    cfg.model_source = h.model_source;
    cfg.offline_lock = h.offline_lock;
    cfg.vlm_server_url = vlm_url;
    cfg.disable_image_analysis = !h.image_analysis_enabled;
    cfg.pdf_render_dpi = b.pdf_render_dpi;
    cfg.auto_upscale = b.auto_upscale;
    cfg.processing_window_size = b.processing_window_size;
    cfg.max_concurrent_windows = b.max_concurrent_windows;
    let eng = load_or_create_engine_config(dd)
        .inspect(|e| cfg.apply_engine_config(e))
        .unwrap_or_else(|e| {
            tracing::warn!(error = %e, "folio.yaml 无效，继续使用内置 MinerU 默认值");
            FolioEngineConfig::default()
        });
    cfg.tier_ceiling = compute_ceiling(
        mm,
        &cfg.model_dir,
        &eng,
        s,
        h.default_parse_tier,
        cfg.offline_lock,
        cfg.vlm_server_url.as_deref(),
    )
    .0;
    cfg.tier = h.default_parse_tier.min(cfg.tier_ceiling);
    cfg
}

async fn update_hub(
    st: &AppState,
    f: impl FnOnce(&mut ServiceHubConfig),
) -> Result<(ServiceHubConfig, bool), String> {
    let _library = st.library_ops.read().await;
    let _write = st.settings_write.lock().await;
    let mut s = load_app_settings(st).await?;
    f(&mut s.service_hub);
    let (settings, ocr_changed) = save_settings_locked(st, s).await?;
    Ok((settings.service_hub, ocr_changed))
}
#[tauri::command]
pub async fn set_offline_lock(
    app: AppHandle,
    state: State<'_, AppState>,
    locked: bool,
) -> Result<bool, String> {
    let (hub, ocr_changed) = update_hub(&state, |h| h.offline_lock = locked).await?;
    refresh_ocr_library(app, ocr_changed);
    Ok(hub.offline_lock)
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
pub async fn list_providers(state: State<'_, AppState>) -> Result<Vec<ProviderProfile>, String> {
    Ok(load_app_settings_cached(&state)
        .await?
        .service_hub
        .resolved_providers())
}
#[tauri::command]
pub async fn list_ocr_engine_descriptors(
    state: State<'_, AppState>,
) -> Result<Vec<OcrEngineDescriptor>, String> {
    Ok(ocr_engine_descriptors_for(
        &load_app_settings_cached(&state)
            .await?
            .service_hub
            .resolved_providers(),
    ))
}
#[tauri::command]
pub async fn get_secret_status(
    state: State<'_, AppState>,
    key_ids: Vec<String>,
) -> Result<Vec<KeyStatus>, String> {
    state.secrets.key_status(&key_ids).await.map_err(to_err)
}
async fn write_proxy_password(st: &AppState, value: Option<&str>) -> Result<bool, String> {
    let _library = st.library_ops.read().await;
    let _write = st.settings_write.lock().await;
    let s = load_app_settings(st).await?;
    let custom = s.proxy.mode == ProxyMode::Custom;
    if custom {
        validate_proxy_config(&s.proxy).map_err(to_err)?;
        build_proxy_url(
            s.proxy.protocol,
            &s.proxy.host,
            s.proxy.port,
            s.proxy.username.as_deref(),
            value,
        )
        .map_err(to_err)?;
    }
    let id = PROXY_PASSWORD_SECRET_ID;
    let previous = if custom {
        st.secrets.get_key(id).await.map_err(to_err)?
    } else {
        None
    };
    let changed = match value {
        Some(password) => {
            st.secrets.set_key(id, password).await.map_err(to_err)?;
            true
        }
        None => st.secrets.delete_key(id).await.map_err(to_err)?,
    };
    if custom {
        if let Err(err) = st
            .http
            .set_proxy(s.proxy.clone(), value.map(str::to_string))
        {
            match previous {
                Some(password) => st.secrets.set_key(id, &password).await,
                None => st.secrets.delete_key(id).await.map(drop),
            }
            .map_err(|rollback| format!("{err}；恢复原有代理密码失败：{rollback}"))?;
            return Err(err.to_string());
        }
        apply_runtime_settings(st, &s).await;
        restart_running_mineru_if_active(st).await;
    }
    st.invalidate_settings_cache().await;
    Ok(changed)
}
pub(crate) async fn set_secret_inner(
    st: &AppState,
    key_id: &str,
    value: &str,
) -> Result<KeyStatus, String> {
    let id = key_id.trim();
    ensure(!id.is_empty(), "密钥标识不能为空。")?;
    ensure(!value.trim().is_empty(), "密钥值不能为空。")?;
    if id == PROXY_PASSWORD_SECRET_ID {
        write_proxy_password(st, Some(value)).await?;
    } else {
        st.secrets.set_key(id, value).await.map_err(to_err)?;
        st.invalidate_settings_cache().await;
    }
    Ok(KeyStatus {
        key_id: id.into(),
        configured: true,
    })
}
#[tauri::command]
pub async fn set_secret(
    state: State<'_, AppState>,
    key_id: String,
    value: String,
) -> Result<KeyStatus, String> {
    set_secret_inner(&state, &key_id, &value).await
}
pub(crate) async fn delete_secret_inner(st: &AppState, key_id: &str) -> Result<bool, String> {
    let id = key_id.trim();
    if id == PROXY_PASSWORD_SECRET_ID {
        return write_proxy_password(st, None).await;
    }
    let del = st.secrets.delete_key(id).await.map_err(to_err)?;
    st.invalidate_settings_cache().await;
    Ok(del)
}
#[tauri::command]
pub async fn delete_secret(state: State<'_, AppState>, key_id: String) -> Result<bool, String> {
    delete_secret_inner(&state, &key_id).await
}
#[tauri::command]
pub async fn get_app_info(state: State<'_, AppState>) -> Result<AppInfo, String> {
    let s = load_app_settings_cached(&state).await?;
    Ok(AppInfo {
        name: "Folio".into(),
        version: env!("CARGO_PKG_VERSION").into(),
        platform: std::env::consts::OS.into(),
        arch: std::env::consts::ARCH.into(),
        target_baseline: "M1 Pro 16GB".into(),
        active_cloud_count: active_cloud_count(&s.service_hub),
        offline_lock: state.http.is_offline_locked(),
    })
}

fn emit_update(
    app: &AppHandle,
    stage: &str,
    downloaded_bytes: u64,
    total_bytes: Option<u64>,
    msg: impl Into<String>,
) {
    let _ = app.emit(
        "app-update-progress",
        UpdateProgressEvent {
            stage: stage.into(),
            downloaded_bytes,
            total_bytes,
            message: msg.into(),
        },
    );
}
#[tauri::command]
pub async fn check_app_update(state: State<'_, AppState>) -> Result<UpdateCheckResult, String> {
    check_latest_github_release(&state.http, env!("CARGO_PKG_VERSION"), DEFAULT_GITHUB_REPO).await
}
#[tauri::command]
pub async fn open_release_page(app: AppHandle, url: String) -> Result<(), String> {
    validate_github_release_url(&url, DEFAULT_GITHUB_REPO)?;
    app.opener()
        .open_url(&url, None::<&str>)
        .map_err(ec("无法打开发布页面"))
}
#[cfg(target_os = "macos")]
fn running_app_bundle_path() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?.canonicalize().ok()?;
    let ok = |p: &Path, n: &str| p.file_name().and_then(|x| x.to_str()) == Some(n);
    exe.parent()
        .filter(|p| ok(p, "MacOS"))?
        .parent()
        .filter(|p| ok(p, "Contents"))?
        .parent()
        .filter(|p| p.extension().and_then(|e| e.to_str()) == Some("app"))
        .map(Path::to_path_buf)
}

struct UpdateStaging(PathBuf);
impl UpdateStaging {
    fn create(parent: &Path) -> std::io::Result<Self> {
        let path = parent.join(format!(".folio-update-{}", new_uuid()));
        let mut builder = std::fs::DirBuilder::new();
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
        builder.create(&path)?;
        Ok(Self(path))
    }

    fn keep(mut self) {
        self.0.clear();
    }
}
impl Drop for UpdateStaging {
    fn drop(&mut self) {
        if !self.0.as_os_str().is_empty() {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
}

#[cfg(target_os = "macos")]
const UPDATE_SWAP_SCRIPT: &str = r#"
pid=$1 target=$2 work=$3 staged=$4
backup="$work/Folio.prev.app"
ready="$work/ready"
i=0
while kill -0 "$pid" 2>/dev/null && [ "$i" -lt 100 ]; do sleep 0.1; i=$((i+1)); done
if kill -0 "$pid" 2>/dev/null || ! /bin/mv "$target" "$backup"; then
  /usr/bin/open "$target"; exit 1
fi
if ! /bin/mv "$staged" "$target"; then
  /bin/mv "$backup" "$target" && /usr/bin/open -n "$target"; exit 1
fi
/usr/bin/open -n -W "$target" --args --folio-update-ready "$ready" &
launcher=$!
i=0
while [ ! -f "$ready" ] && kill -0 "$launcher" 2>/dev/null && [ "$i" -lt 300 ]; do sleep 0.2; i=$((i+1)); done
if [ -f "$ready" ]; then /bin/rm -rf "$work"; exit 0; fi
if ! kill -0 "$launcher" 2>/dev/null; then
  /bin/mv "$target" "$staged" && /bin/mv "$backup" "$target" && /usr/bin/open -n "$target"
fi
exit 1
"#;

#[cfg(target_os = "macos")]
pub(crate) fn acknowledge_app_update() {
    let mut args = std::env::args_os().skip(1);
    if !args.any(|arg| arg == "--folio-update-ready") {
        return;
    }
    let (Some(marker), Some(target)) = (args.next().map(PathBuf::from), running_app_bundle_path())
    else {
        return;
    };
    if marker.file_name().is_some_and(|n| n == "ready")
        && marker.parent().is_some_and(|path| {
            path.parent() == target.parent()
                && path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.starts_with(".folio-update-"))
                && path.join("Folio.prev.app").is_dir()
        })
    {
        let _ = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(marker);
    }
}
fn unpack_and_verify_app(tb: &Path, staging: &Path, version: &str) -> Result<PathBuf, String> {
    ensure(
        StdCommand::new("/usr/bin/tar")
            .arg("-xzf")
            .arg(tb)
            .arg("-C")
            .arg(staging)
            .status()
            .map_err(ec("执行 tar 解压失败"))?
            .success(),
        "解压更新包失败。",
    )?;
    let app_dir = staging.join("Folio.app");
    let plist = app_dir.join("Contents/Info.plist");
    ensure(
        plist.is_file(),
        "更新包缺少有效的 Folio.app/Contents/Info.plist。",
    )?;
    #[cfg(target_os = "macos")]
    {
        for (key, expected) in [
            ("CFBundleIdentifier", "com.folio-mac.app"),
            ("CFBundleShortVersionString", version),
        ] {
            let out = StdCommand::new("/usr/bin/plutil")
                .args(["-extract", key, "raw", "-o", "-"])
                .arg(&plist)
                .output()
                .map_err(ec("读取更新包元数据失败"))?;
            ensure(
                out.status.success() && String::from_utf8_lossy(&out.stdout).trim() == expected,
                format!("更新包 {key} 校验不匹配。"),
            )?;
        }
        let _ = StdCommand::new("/usr/bin/xattr")
            .args(["-dr", "com.apple.quarantine"])
            .arg(&app_dir)
            .status();
        ensure(
            StdCommand::new("/usr/bin/codesign")
                .args(["--verify", "--deep", "--strict"])
                .arg(&app_dir)
                .status()
                .map_err(ec("更新包代码签名校验未通过"))?
                .success(),
            "更新包代码签名校验未通过。",
        )?;
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = version;
        ensure(
            std::fs::read_to_string(&plist)
                .is_ok_and(|r| r.contains("<string>com.folio-mac.app</string>")),
            "更新包 Bundle ID 校验不匹配。",
        )?;
    }
    Ok(app_dir)
}
#[tauri::command]
pub async fn install_app_update(
    app: AppHandle,
    state: State<'_, AppState>,
    tag: Option<String>,
) -> Result<String, String> {
    let _install = state
        .update_install
        .try_lock()
        .map_err(|_| "正在安装 Folio 更新。")?;
    let result = install_app_update_inner(&app, &state, tag).await;
    if let Err(err) = &result {
        emit_update(&app, "failed", 0, None, err.as_str());
    }
    result
}

async fn install_app_update_inner(
    app: &AppHandle,
    state: &AppState,
    tag: Option<String>,
) -> Result<String, String> {
    let info =
        check_latest_github_release(&state.http, env!("CARGO_PKG_VERSION"), DEFAULT_GITHUB_REPO)
            .await?;
    let req = tag.as_deref().map(str::trim).filter(|s| !s.is_empty());
    ensure(
        req.is_none_or(|r| r == info.latest_tag),
        format!(
            "最新版本已更新为 {}（请求版本为 {}），请重新检查后再安装。",
            info.latest_tag,
            req.unwrap_or("")
        ),
    )?;
    if !info.has_update {
        return Ok(format!("当前已是最新版本 v{}。", info.current_version));
    }
    let url = info
        .tarball_url
        .as_deref()
        .ok_or("该版本未包含 macOS arm64 更新包（.app.tar.gz），请前往发布页手动下载。")?;
    let name = info.tarball_name.as_deref().ok_or("更新包文件名缺失。")?;
    let sums = info
        .checksums_url
        .as_deref()
        .ok_or("该版本缺少 SHA256SUMS.txt 校验文件，为保障安全已中止自动更新。")?;
    validate_github_release_url(url, DEFAULT_GITHUB_REPO)?;
    validate_github_release_url(sums, DEFAULT_GITHUB_REPO)?;
    let udir = state.data_dir.join("updates");
    tokio::fs::create_dir_all(&udir)
        .await
        .map_err(ec("创建更新目录失败"))?;
    let work = UpdateStaging::create(&udir).map_err(ec("创建更新暂存目录失败"))?;
    let ua = format!("folio-mac/{}", env!("CARGO_PKG_VERSION"));
    emit_update(
        app,
        "downloading",
        0,
        info.tarball_size,
        "正在获取 SHA-256 校验清单…",
    );
    let expected = parse_sha256sums(
        &fetch_github_release_text(&state.http, sums, &ua).await?,
        name,
    )
    .ok_or_else(|| format!("SHA256SUMS.txt 中未找到 {name} 的校验值。"))?;
    let tb = work.0.join("download.tar.gz.part");
    let lt = info.latest_tag.clone();
    let ae = app.clone();
    let dl = download_github_release_asset(
        &state.http,
        url,
        &ua,
        &tb,
        info.tarball_size,
        move |d, t| emit_update(&ae, "downloading", d, t, format!("正在下载 {lt}…")),
    )
    .await?;
    let total = info.tarball_size.or(Some(dl));
    emit_update(app, "verifying", dl, total, "正在校验 SHA-256 与应用签名…");
    let tp = tb.clone();
    let sha = run_blocking_res("校验任务失败", move || sha256_file_hex(&tp))
        .await
        .map_err(ec("计算 SHA-256 失败"))?;
    ensure(
        sha.eq_ignore_ascii_case(&expected),
        "更新包 SHA-256 校验失败，已删除损坏文件。",
    )?;
    #[cfg(target_os = "macos")]
    let target = running_app_bundle_path().and_then(|path| {
        use std::os::unix::fs::MetadataExt;
        if path.starts_with("/Volumes") {
            return None;
        }
        let staging = UpdateStaging::create(path.parent()?).ok()?;
        (std::fs::metadata(&staging.0).ok()?.dev() == std::fs::metadata(&path).ok()?.dev())
            .then_some((path, staging))
    });
    let sd = work.0.clone();
    #[cfg(target_os = "macos")]
    let sd = target.as_ref().map_or(sd, |(_, staging)| staging.0.clone());
    emit_update(app, "extracting", dl, total, "正在解压更新包…");
    let archive = tb.clone();
    let version = info.latest_version.clone();
    let staged = run_blocking("解压校验任务失败", move || {
        unpack_and_verify_app(&archive, &sd, &version)
    })
    .await??;
    #[cfg(target_os = "macos")]
    if let Some((target_app, staging)) = target {
        emit_update(app, "installing", dl, total, "正在替换应用并准备重启…");
        StdCommand::new("/bin/sh")
            .args(["-c", UPDATE_SWAP_SCRIPT, "folio-updater"])
            .arg(std::process::id().to_string())
            .arg(&target_app)
            .arg(&staging.0)
            .arg(&staged)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(ec("启动更新替换脚本失败"))?;
        staging.keep();
        drop(work);
        shutdown_app_state(state).await;
        emit_update(app, "restarting", dl, total, "正在重启至新版本…");
        app.exit(0);
        return Ok(format!("已安装 {}，正在重启 Folio。", info.latest_tag));
    }
    emit_update(
        app,
        "completed",
        dl,
        total,
        format!("更新包 {} 已校验解压，请手动替换应用。", info.latest_tag),
    );
    let _ = app.opener().reveal_item_in_dir(&staged);
    let _ = tokio::fs::remove_file(tb).await;
    work.keep();
    Ok(format!(
        "已完成 {} 的 SHA-256 与签名校验，已在访达中显示可手动安装的 Folio.app。",
        info.latest_tag
    ))
}

#[tauri::command]
pub async fn get_memory_budget(state: State<'_, AppState>) -> Result<MemoryBudgetReport, String> {
    let s = load_app_settings_cached(&state).await?;
    let providers = s.service_hub.resolved_providers();
    let host = detected_host_memory_mb();
    let mineru_pid = state.mineru.lock().await.pid();
    let vlm_pid = state.local_vlm.lock().await.pid();
    let mut running_local_providers = Vec::new();
    let mut root_pids = vec![std::process::id()];
    if let Some(pid) = vlm_pid {
        running_local_providers.push("ovis_ocr3".into());
        root_pids.push(pid);
    }
    if let Some(pid) = mineru_pid {
        running_local_providers.push("mineru_local".into());
        root_pids.push(pid);
    }
    if !lock_unpoison(&state.dict_cache).is_empty() {
        running_local_providers.push("mdx_local".into());
    }
    let (p, live_rss_mb) = tokio::task::spawn_blocking(move || {
        (
            sample_system_pressure(host),
            sample_process_tree_rss_mb(&root_pids),
        )
    })
    .await
    .unwrap_or((MemoryPressureLevel::Normal, 0));
    let mut g = lock_unpoison(&state.memory_guard);
    g.set_vlm_idle_unload_secs(u64::from(s.service_hub.memory_budget.vlm_idle_unload_secs));
    g.set_pressure_level(p);
    let mut report = g.calculate_budget_report(&s.service_hub, &providers);
    report.resident_mb = live_rss_mb;
    report.running_local_providers = running_local_providers;
    Ok(report)
}
#[tauri::command]
pub async fn list_model_catalog(
    state: State<'_, AppState>,
) -> Result<Vec<ModelCatalogStatus>, String> {
    let s = load_app_settings_cached(&state).await?;
    let dir = expand_user_path(&s.service_hub.model_dir);
    let mm = state.mineru_models_root.clone();
    let sy = Arc::clone(&state.pack_sync);
    let src = s.service_hub.model_source;
    run_blocking("读取模型目录失败", move || {
        sync_packs_locked(&sy, &mm, &dir);
        list_model_catalog_status_with_mineru(&dir, &mm, src)
    })
    .await
}
#[tauri::command]
pub async fn set_model_source(
    state: State<'_, AppState>,
    source: ModelSource,
) -> Result<ServiceHubConfig, String> {
    Ok(update_hub(&state, |h| h.model_source = source).await?.0)
}
#[tauri::command]
pub async fn set_pypi_mirror(
    state: State<'_, AppState>,
    mirror: PypiMirror,
) -> Result<ServiceHubConfig, String> {
    Ok(update_hub(&state, |h| h.pypi_mirror = mirror).await?.0)
}

fn prepare_safe_model_dir(raw: &str) -> Result<PathBuf, String> {
    let t = raw.trim();
    ensure(!t.is_empty() && !t.contains('\0'), "模型目录路径无效。")?;
    let dir = if t == "~" {
        PathBuf::from(std::env::var_os("HOME").ok_or("无法解析用户主目录。")?)
    } else {
        expand_user_path(t)
    };
    ensure(
        dir.is_absolute(),
        "模型目录必须是绝对路径（或以 ~/ 开头）。",
    )?;
    let no_exec = |p: &Path| {
        ensure(
            !is_disallowed_reveal_extension(p),
            "出于安全限制，拒绝打开应用程序包或可执行脚本目录。",
        )
    };
    no_exec(&dir)?;
    if let Ok(m) = std::fs::symlink_metadata(&dir) {
        ensure(
            !m.file_type().is_symlink(),
            "出于安全限制，拒绝直接打开符号链接作为模型目录。",
        )?;
        ensure(m.is_dir(), "模型目录路径指向普通文件而非目录。")?;
    }
    std::fs::create_dir_all(&dir).map_err(ec("创建模型目录失败"))?;
    let m = std::fs::symlink_metadata(&dir).map_err(ec("校验模型目录失败"))?;
    ensure(
        !m.file_type().is_symlink() && m.is_dir(),
        "模型目录校验失败：目标不是常规目录。",
    )?;
    let canon = std::fs::canonicalize(&dir).map_err(ec("解析模型目录失败"))?;
    no_exec(&canon)?;
    Ok(canon)
}
#[tauri::command]
pub async fn open_model_dir(app: AppHandle, state: State<'_, AppState>) -> Result<String, String> {
    let raw = load_app_settings_cached(&state)
        .await?
        .service_hub
        .model_dir;
    let s = run_blocking("校验模型目录任务失败", move || {
        prepare_safe_model_dir(&raw)
    })
    .await??
    .to_string_lossy()
    .into_owned();
    app.opener()
        .open_path(
            &s,
            if cfg!(target_os = "macos") {
                Some("Finder")
            } else {
                None
            },
        )
        .map_err(ec("无法在访达中打开模型目录"))?;
    Ok(s)
}
#[tauri::command]
pub async fn reveal_model_in_finder(
    app: AppHandle,
    state: State<'_, AppState>,
    model_id: String,
) -> Result<String, String> {
    let s = load_app_settings_cached(&state).await?;
    let md = expand_user_path(&s.service_hub.model_dir);
    let mm = state.mineru_models_root.clone();
    let sy = Arc::clone(&state.pack_sync);
    let canon = run_blocking_res("解析模型目录任务失败", move || {
        let _ = is_mineru_pack(&model_id).then(|| sync_packs_locked(&sy, &mm, &md));
        resolve_installed_model_dir(&md, &mm, &model_id)
    })
    .await?;
    app.opener()
        .reveal_item_in_dir(&canon)
        .map_err(ec("无法在访达中显示模型目录"))?;
    Ok(canon.to_string_lossy().into_owned())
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
    force: bool,
}
fn dl_evt(
    model_id: &str,
    filename: &str,
    downloaded_bytes: u64,
    total_bytes: Option<u64>,
) -> ModelDownloadProgressEvent {
    ModelDownloadProgressEvent {
        model_id: model_id.into(),
        filename: filename.into(),
        downloaded_bytes,
        total_bytes,
    }
}
async fn mark_mineru_bg(st: &AppState, dir: PathBuf, mid: &str, manifest: bool) {
    let m = mid.to_string();
    let sy = Arc::clone(&st.pack_sync);
    let _ = tokio::task::spawn_blocking(move || {
        let _g = lock_unpoison(&sy);
        let _ = clear_mineru_deleted_marker(&dir, &m);
        let _ = manifest.then(|| ensure_mineru_complete_manifests(&dir));
    })
    .await;
}
async fn run_tracked_download<F: Fn(ModelDownloadProgressEvent) + Send + Sync + 'static>(
    st: &AppState,
    sp: TrackedDownloadSpec<'_>,
    emit: F,
) -> Result<DownloadOutcome, String> {
    let _op = st.model_op_lock(sp.token_model_id).read_owned().await;
    if sp.is_mineru {
        mark_mineru_bg(st, sp.model_dir.clone(), sp.token_model_id, false).await;
    }
    if !sp.force {
        let t = sp.target.clone();
        let sz = sp.expected_size;
        let sha = sp.expected_sha256.clone();
        let is_m = sp.is_mineru;
        let d = sp.model_dir.clone();
        let mm = st.mineru_models_root.clone();
        let sy = Arc::clone(&st.pack_sync);
        if let Some(ex) = run_blocking("检查本地模型文件失败", move || {
            let _ = is_m.then(|| sync_packs_locked(&sy, &mm, &d));
            let out = existing_download_outcome_checked(&t, sz, sha.as_deref());
            let _ = (out.is_some() && is_m).then(|| {
                let _g = lock_unpoison(&sy);
                ensure_mineru_complete_manifests(&d)
            });
            out
        })
        .await?
        {
            if sp.is_mineru {
                invalidate_runtime_probe_cache();
            }
            emit(dl_evt(
                sp.token_model_id,
                sp.filename,
                ex.bytes_written,
                sp.expected_size.or(Some(ex.bytes_written)),
            ));
            return Ok(ex);
        }
    }
    let key = download_key(sp.token_model_id, sp.filename);
    let token = Arc::new(CancellationToken::new());
    let _ = lock_unpoison(&st.download_tokens)
        .insert(key.clone(), Arc::clone(&token))
        .map(|p| p.cancel());
    let _guard =
        SlotGuard::map_remove_if_same(Arc::clone(&st.download_tokens), key, Arc::clone(&token));
    let mut last_emit: Option<Instant> = None;
    let out = download_verified_file_with_progress(
        &st.http,
        sp.source,
        sp.url,
        &sp.target,
        sp.expected_size,
        sp.expected_sha256.as_deref(),
        (*token).clone(),
        |done, tot| {
            if last_emit.is_none_or(|last| last.elapsed() >= PROGRESS_MIN_INTERVAL) {
                last_emit = Some(Instant::now());
                emit(dl_evt(
                    sp.token_model_id,
                    sp.filename,
                    done,
                    tot.or(sp.expected_size),
                ));
            }
        },
    )
    .await
    .map_err(to_err)?;
    if sp.is_mineru {
        mark_mineru_bg(st, sp.model_dir, sp.token_model_id, true).await;
    }
    invalidate_runtime_probe_cache();
    emit(dl_evt(
        sp.token_model_id,
        sp.filename,
        out.bytes_written,
        sp.expected_size.or(Some(out.bytes_written)),
    ));
    Ok(out)
}
#[tauri::command]
pub async fn download_model(
    app: AppHandle,
    state: State<'_, AppState>,
    model_id: String,
    filename: String,
    force: Option<bool>,
) -> Result<DownloadOutcome, String> {
    validate_model_filename(&filename).map_err(to_err)?;
    let s = load_app_settings(&state).await?;
    let entry = find_model_entry(&model_id).ok_or_else(|| format!("未知模型标识：{model_id}。"))?;
    let (ok, _, reason, _) = model_capability_meta(&entry.id);
    ensure(
        ok,
        reason.unwrap_or_else(|| format!("模型 {model_id} 当前不支持应用内下载。")),
    )?;
    let url =
        resolve_download_url(&entry, &filename, s.service_hub.model_source).map_err(to_err)?;
    let spec = entry.default_files.iter().find(|f| f.filename == filename);
    let md = expand_user_path(&s.service_hub.model_dir);
    let target = resolve_model_target_path(&md, &entry.id, &filename).map_err(to_err)?;
    run_tracked_download(
        &state,
        TrackedDownloadSpec {
            source: s.service_hub.model_source,
            token_model_id: &model_id,
            filename: &filename,
            url: &url,
            target,
            expected_size: spec.and_then(|f| f.size_bytes),
            expected_sha256: spec.and_then(|f| f.sha256.clone()),
            is_mineru: is_mineru_pack(&entry.id),
            model_dir: md,
            force: force.unwrap_or(false),
        },
        move |e| {
            let _ = app.emit("model-download-progress", e);
        },
    )
    .await
}
pub(crate) async fn delete_model_inner(
    st: &AppState,
    model_id: &str,
) -> Result<DeleteModelOutcome, String> {
    let entry = find_model_entry(model_id).ok_or_else(|| format!("未知模型标识：{model_id}。"))?;
    let ks = delete_model_lock_keys(&entry);
    ks.iter().for_each(|k| {
        st.cancel_downloads_for_model(k);
    });
    let mut _gs = Vec::with_capacity(ks.len());
    for k in &ks {
        _gs.push(st.model_op_lock(k).write_owned().await);
    }
    let s = load_app_settings(st).await?;
    let mineru_permit = if is_mineru_pack(&entry.id) {
        let permit = Arc::clone(&st.mineru_sem)
            .try_acquire_owned()
            .map_err(|_| "MinerU 正在解析文档，请等待当前页面完成后再删除模型。")?;
        stop_mineru_inner(st).await;
        Some(permit)
    } else {
        None
    };
    let vlm_guard = if entry.id == "OvisOCR3-GGUF" {
        let mut vlm = Arc::clone(&st.local_vlm).lock_owned().await;
        ensure(
            vlm.in_flight_count() == 0,
            "OvisOCR 3.0 正在解析文档，请等待当前页面完成后再删除模型。",
        )?;
        if vlm.is_running() {
            vlm.stop().await;
        }
        Some(vlm)
    } else {
        None
    };
    let md = expand_user_path(&s.service_hub.model_dir);
    let mm = st.mineru_models_root.clone();
    let sy = Arc::clone(&st.pack_sync);
    let mid = entry.id.clone();
    run_blocking_res(
        "删除本地模型任务失败",
        move || -> Result<DeleteModelOutcome, String> {
            let (_permit, _vlm) = (mineru_permit, vlm_guard);
            let _g = lock_unpoison(&sy);
            let mut out = delete_installed_model(&md, &mid).map_err(to_err)?;
            out.external_copy_present =
                is_mineru_pack(&mid) && mm != md && is_model_installed(&mm, &entry);
            invalidate_runtime_probe_cache();
            Ok(out)
        },
    )
    .await
}
#[tauri::command]
pub async fn delete_model(
    state: State<'_, AppState>,
    model_id: String,
) -> Result<DeleteModelOutcome, String> {
    delete_model_inner(&state, &model_id).await
}
#[tauri::command]
pub fn cancel_model_download(
    state: State<'_, AppState>,
    model_id: String,
    filename: String,
) -> bool {
    lock_unpoison(&state.download_tokens)
        .remove(&download_key(&model_id, &filename))
        .inspect(|t| t.cancel())
        .is_some()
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
pub async fn get_setup_status(
    state: State<'_, AppState>,
    pack_choice: Option<MinerUPackChoice>,
) -> Result<SetupStatus, String> {
    get_setup_status_inner(&state, pack_choice).await
}
pub(crate) async fn get_setup_status_inner(
    st: &AppState,
    pack_choice: Option<MinerUPackChoice>,
) -> Result<SetupStatus, String> {
    let s = load_app_settings_cached(st).await?;
    let url = st.mineru_base_url();
    let eng = cached_engine_config(st);
    let md = expand_user_path(&s.service_hub.model_dir);
    let mm = st.mineru_models_root.clone();
    let sy = Arc::clone(&st.pack_sync);
    let pack = pack_choice.unwrap_or(s.setup.pack_choice);
    let tier = s.service_hub.default_parse_tier;
    let mir = s.service_hub.pypi_mirror;
    let (rt, health) = tokio::join!(
        run_blocking("检查本地运行环境失败", move || {
            sync_packs_locked(&sy, &mm, &md);
            inspect_local_runtime_for_mirror(&md, &eng, tier, pack, mir, false)
        }),
        check_mineru_health_endpoint(&st.http, &url)
    );
    let runtime = rt?;
    let local_ocr = find_enabled_route(&s, CapabilityId::Ocr)
        .is_some_and(|r| r.provider_id.as_deref() == Some("mineru_local"));
    let show_setup = local_ocr && !runtime.runtime_ready && !s.setup.completed && !s.setup.deferred;
    Ok(SetupStatus {
        runtime,
        setup: s.setup,
        mineru_reachable: health.reachable,
        local_ocr,
        show_setup,
    })
}
#[tauri::command]
pub async fn check_mineru_health(state: State<'_, AppState>) -> Result<MinerUHealthStatus, String> {
    let mut h = check_mineru_health_endpoint(&state.http, &state.mineru_base_url()).await;
    if !h.reachable {
        let running = state.mineru.lock().await.is_running();
        if !running
            && (h.status.contains("Connection refused")
                || h.status.contains("error sending request"))
        {
            h.status = "stopped".into();
        } else {
            h.status = localize_mineru_status(&h.status);
        }
    }
    Ok(h)
}

enum InstallStepError {
    Canceled,
    Failed(String),
}
fn install_evt(stage: &str, msg: &str, line: Option<String>) -> MineruInstallProgressEvent {
    MineruInstallProgressEvent {
        stage: stage.into(),
        message: msg.into(),
        line,
    }
}
fn spawn_install_output_reader<
    R: AsyncRead + Unpin + Send + 'static,
    F: Fn(MineruInstallProgressEvent) + Send + Sync + 'static,
>(
    reader: R,
    stage: &'static str,
    msg: String,
    tail: Arc<Mutex<VecDeque<String>>>,
    emit: Arc<F>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut br = BufReader::new(reader);
        let mut raw = Vec::with_capacity(256);
        let mut disc = false;
        let push = |bytes: &[u8]| {
            let t = String::from_utf8_lossy(bytes)
                .trim()
                .trim_matches('\r')
                .trim()
                .to_string();
            if t.is_empty() {
                return;
            }
            let r = redact_proxy_credentials(&t);
            let clean = if r.chars().count() > MAX_LINE_CHARS {
                format!("{}…", r.chars().take(MAX_LINE_CHARS).collect::<String>())
            } else {
                r
            };
            {
                let mut buf = lock_unpoison(&tail);
                if buf.len() >= MAX_TAIL_LINES {
                    buf.pop_front();
                }
                buf.push_back(clean.clone());
            }
            emit(install_evt(stage, &msg, Some(clean)));
        };
        while let Ok(avail) = br.fill_buf().await {
            let len = avail.len();
            if len == 0 {
                break;
            }
            let nl = avail.iter().position(|&b| b == b'\n');
            if !disc {
                let sl = &avail[..nl.unwrap_or(len)];
                raw.extend_from_slice(
                    &sl[..MAX_RAW_LINE_BYTES.saturating_sub(raw.len()).min(sl.len())],
                );
                disc = nl.is_none() && raw.len() >= MAX_RAW_LINE_BYTES;
            }
            if nl.is_some() {
                push(&raw);
                raw.clear();
                disc = false;
            }
            br.consume(nl.map_or(len, |i| i + 1));
        }
        if !raw.is_empty() {
            push(&raw);
        }
    })
}
async fn run_install_step<F: Fn(MineruInstallProgressEvent) + Send + Sync + 'static>(
    ctrl: &ActiveInstallControl,
    stage: &'static str,
    msg: &str,
    prog: &Path,
    args: &[String],
    proxy: &SubprocessProxyEnv,
    emit: &Arc<F>,
) -> Result<(), InstallStepError> {
    if ctrl.cancel.is_cancelled() {
        return Err(InstallStepError::Canceled);
    }
    emit(install_evt(stage, msg, None));
    let mut cmd = Command::new(prog);
    proxy.remove_vars.iter().for_each(|v| {
        cmd.env_remove(v);
    });
    cmd.args(args)
        .envs([
            ("MINERU_TELEMETRY_DISABLED", "1"),
            ("PYTHONUNBUFFERED", "1"),
            ("PIP_DISABLE_PIP_VERSION_CHECK", "1"),
            ("UV_PYTHON_DOWNLOADS", "never"),
        ])
        .envs(proxy.set_vars.iter().map(|(k, v)| (k.as_str(), v.as_str())))
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    #[cfg(unix)]
    cmd.process_group(0);
    let mut child = cmd.spawn().map_err(|e| {
        InstallStepError::Failed(format!("无法启动安装进程（{}）：{e}", prog.display()))
    })?;
    let pgid = child.id();
    *lock_unpoison(&ctrl.active_pgid) = pgid;
    if ctrl.cancel.is_cancelled() {
        kill_child_pg(&mut child, pgid).await;
        *lock_unpoison(&ctrl.active_pgid) = None;
        return Err(InstallStepError::Canceled);
    }
    let tail = Arc::new(Mutex::new(VecDeque::new()));
    let mut hs = Vec::new();
    if let Some(s) = child.stdout.take() {
        hs.push(spawn_install_output_reader(
            s,
            stage,
            msg.into(),
            Arc::clone(&tail),
            Arc::clone(emit),
        ));
    }
    if let Some(s) = child.stderr.take() {
        hs.push(spawn_install_output_reader(
            s,
            stage,
            msg.into(),
            Arc::clone(&tail),
            Arc::clone(emit),
        ));
    }
    let res = tokio::select! {
        biased;
        _ = ctrl.cancel.cancelled() => { kill_child_pg(&mut child, pgid).await; Err(InstallStepError::Canceled) }
        st = child.wait() => if ctrl.cancel.is_cancelled() { #[cfg(unix)] let _ = pgid.map(|g| signal_process_group(g, "-KILL")); Err(InstallStepError::Canceled) }
        else { match st {
            Ok(ex) if ex.success() => Ok(()),
            Ok(ex) => {
                for h in &mut hs { let _ = timed(300, h).await; }
                let b = lock_unpoison(&tail); let ls: Vec<_> = b.iter().skip(b.len().saturating_sub(4)).cloned().collect();
                Err(InstallStepError::Failed(format!("安装命令退出异常（{ex}）{}。", if ls.is_empty() { String::new() } else { format!("：{}", ls.join(" | ")) })))
            }
            Err(e) => Err(InstallStepError::Failed(format!("等待安装进程失败：{e}"))),
        } }
    };
    *lock_unpoison(&ctrl.active_pgid) = None;
    if res.is_ok() {
        for h in &mut hs {
            let _ = timed(300, h).await;
        }
    } else {
        hs.iter().for_each(|h| h.abort());
    }
    res
}
async fn install_mineru_with_plan<F: Fn(MineruInstallProgressEvent) + Send + Sync + 'static>(
    st: &AppState,
    plan: MinerUInstallPlan,
    emit: F,
) -> Result<(), String> {
    let emit = Arc::new(emit);
    let fail = |s: &str, m: String| {
        emit(install_evt(s, &m, None));
        Err::<(), String>(m)
    };
    if load_app_settings_cached(st)
        .await
        .is_ok_and(|s| s.service_hub.offline_lock)
        || st.http.is_offline_locked()
    {
        return fail("failed", "离线锁已开启，无法联网安装 MinerU。".into());
    }
    let ctrl = ActiveInstallControl {
        cancel: CancellationToken::new(),
        active_pgid: Arc::new(Mutex::new(None)),
    };
    {
        let mut slot = lock_unpoison(&st.mineru_install_state);
        ensure(
            slot.is_none(),
            "MinerU 正在安装中，请等待当前安装完成或先取消。",
        )?;
        *slot = Some(ctrl.clone());
    }
    let _ig = SlotGuard::option_clear(Arc::clone(&st.mineru_install_state));
    let Some(py) = plan.python_bin.clone().filter(|_| plan.python_ok) else {
        return fail("failed", "未找到受支持的宿主 Python（需要 3.11–3.14，推荐 3.12）。请先运行 brew install python@3.12 安装后重新检查。".into());
    };
    if let Err(e) = st.http.parse_and_check(plan.pypi_mirror.index_url()) {
        return fail("failed", e.to_string());
    }
    st.preempt_mineru_lifecycle();
    let lifecycle = st.mineru_lifecycle.lock().await;
    st.mineru.lock().await.stop().await;
    let v = |xs: &[&str]| xs.iter().map(|&x| x.into()).collect::<Vec<String>>();
    let vs = plan.venv_dir.to_string_lossy().into_owned();
    let ps = py.to_string_lossy().into_owned();
    let vp_s = plan
        .venv_dir
        .join("bin/python")
        .to_string_lossy()
        .into_owned();
    let ((vp, va), (pp, mut pa)) = match plan.uv_bin {
        Some(ref uv) => (
            (
                uv.clone(),
                v(&["venv", "--python", &ps, "--no-python-downloads", &vs]),
            ),
            (uv.clone(), v(&["pip", "install", "--python", &vp_s])),
        ),
        None => (
            (py.clone(), v(&["-m", "venv", &vs])),
            (plan.venv_dir.join("bin/pip"), v(&["install"])),
        ),
    };
    if plan.pypi_mirror != PypiMirror::Official {
        pa.extend(["-i".into(), plan.pypi_mirror.index_url().into()]);
    }
    pa.extend(["-U".into(), format!("mineru=={}", plan.mineru_version)]);
    let mir = match plan.pypi_mirror {
        PypiMirror::Aliyun => "阿里云 PyPI 镜像",
        PypiMirror::Tsinghua => "清华 TUNA PyPI 镜像",
        PypiMirror::Official => "PyPI 官方源",
    };
    let proxy = st.http.subprocess_proxy_env();
    let mut upgrade =
        MineruVenvUpgrade::begin(&plan.venv_dir).map_err(|e| fail("failed", e).unwrap_err())?;
    let result = async {
        run_install_step(
            &ctrl,
            "creating_venv",
            "正在创建独立 Python 虚拟环境 ~/mineru-venv…",
            &vp,
            &va,
            &proxy,
            &emit,
        )
        .await?;
        if st.http.is_offline_locked() {
            return Err(InstallStepError::Canceled);
        }
        run_install_step(
            &ctrl,
            "installing_packages",
            &format!("正在通过{mir}安装 mineru=={}…", plan.mineru_version),
            &pp,
            &pa,
            &proxy,
            &emit,
        )
        .await?;
        let api = plan.venv_dir.join("bin/mineru-api");
        let version = plan.mineru_version;
        let check = api.clone();
        run_blocking_res("校验 MinerU 安装任务失败", move || {
            ensure(
                check.is_file(),
                "安装完成，但未在目标虚拟环境中找到 mineru-api。",
            )?;
            ensure(
                mineru_version_near(&check).as_deref() == Some(version),
                format!("新虚拟环境未安装预期的 MinerU {version}。"),
            )
        })
        .await
        .map_err(InstallStepError::Failed)?;
        run_install_step(
            &ctrl,
            "verifying",
            "正在校验 mineru-api 与安装版本…",
            &api,
            &["--help".into()],
            &proxy,
            &emit,
        )
        .await?;
        if ctrl.cancel.is_cancelled() {
            return Err(InstallStepError::Canceled);
        }
        Ok(())
    }
    .await;
    if let Err(err) = result {
        let (stage, message) = match err {
            InstallStepError::Canceled => ("canceled", CANCELED_INSTALL.to_string()),
            InstallStepError::Failed(message) => ("failed", message),
        };
        return match upgrade.rollback() {
            Ok(()) => fail(stage, message),
            Err(err) => fail(
                "failed",
                format!(
                    "{message} 恢复原虚拟环境失败（暂存位置 {:?}）：{err}",
                    upgrade.previous
                ),
            ),
        };
    }
    upgrade.commit();
    drop(lifecycle);
    invalidate_runtime_probe_cache();
    if let Ok(latest) = load_app_settings(st).await {
        apply_runtime_settings(st, &latest).await;
    }
    emit(install_evt(
        "done",
        &format!("MinerU {} 安装完成。", plan.mineru_version),
        None,
    ));
    Ok(())
}
#[tauri::command]
pub async fn install_mineru(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<SetupStatus, String> {
    let mir = load_app_settings_cached(&state)
        .await?
        .service_hub
        .pypi_mirror;
    let plan = run_blocking("解析 MinerU 安装方案失败", move || {
        resolve_install_command_spec(mir)
    })
    .await?;
    install_mineru_with_plan(&state, plan, move |e| {
        let _ = app.emit("mineru-install-progress", e);
    })
    .await?;
    get_setup_status_inner(&state, None).await
}
#[tauri::command]
pub fn cancel_mineru_install(state: State<'_, AppState>) -> Result<bool, String> {
    Ok(state.cancel_mineru_install())
}

pub(crate) fn format_mineru_start_error(err: &MinerUError) -> String {
    let m = err.to_string();
    if ["No such file", "not found", "os error 2"]
        .iter()
        .any(|k| m.contains(k))
    {
        "未找到 mineru-api。请先安装 MinerU 4.5.6，并确认 mineru-api 在 PATH 中。".into()
    } else {
        format!("MinerU 启动失败：{m}")
    }
}
pub(crate) fn localize_mineru_status(s: &str) -> String {
    if s.contains("error sending request") || s.contains("Connection refused") {
        "本地服务未响应，请确认 MinerU 已安装并成功启动。".into()
    } else {
        s.into()
    }
}
async fn start_mineru_subprocess_blocking(st: &AppState) -> Result<String, String> {
    let sy = Arc::clone(&st.pack_sync);
    let mineru = Arc::clone(&st.mineru);
    let (url, port) = run_blocking(
        "MinerU 启动任务异常",
        move || -> Result<(String, u16), MinerUError> {
            let _g = lock_unpoison(&sy);
            let mut m = mineru.blocking_lock();
            m.start()?;
            Ok((m.config().base_url(), m.config().port))
        },
    )
    .await?
    .map_err(|e| format_mineru_start_error(&e))?;
    st.set_mineru_endpoint(url.clone(), port);
    Ok(url)
}
async fn launch_mineru_and_wait(
    st: &AppState,
    stop_first: bool,
    next_cfg: Option<MinerULaunchConfig>,
    timeout: Duration,
    fail: &str,
) -> Result<MinerUHealthStatus, String> {
    let epoch = if stop_first {
        st.preempt_mineru_lifecycle()
    } else {
        st.mineru_lifecycle_epoch.load(Ordering::SeqCst)
    };
    let _lc = st.mineru_lifecycle.lock().await;
    let stale = || st.mineru_lifecycle_epoch.load(Ordering::SeqCst) != epoch;
    ensure(!stale(), CANCELED_START)?;
    if stop_first || next_cfg.is_some() {
        let mut m = st.mineru.lock().await;
        if let Some(cfg) = next_cfg {
            st.set_mineru_endpoint(cfg.base_url(), cfg.port);
            m.set_config(cfg);
        }
        if stop_first {
            m.stop().await;
        }
    }
    let cancel = Arc::new(CancellationToken::new());
    let _ = lock_unpoison(&st.mineru_start_cancel)
        .replace(Arc::clone(&cancel))
        .map(|p| p.cancel());
    let _cg =
        SlotGuard::option_clear_if_same(Arc::clone(&st.mineru_start_cancel), Arc::clone(&cancel));
    ensure(!stale(), CANCELED_START)?;
    stop_idle_local_vlm_for_16gb(st).await;
    let url = start_mineru_subprocess_blocking(st).await?;
    if stale() || cancel.is_cancelled() {
        st.mineru.lock().await.stop().await;
        return Err(CANCELED_START.into());
    }
    let err =
        match wait_mineru_ready_unlocked(&st.mineru, &st.http, &url, timeout, (*cancel).clone())
            .await
        {
            Ok(h) => return Ok(h),
            Err(MinerUError::Canceled) => return Err(CANCELED_START.into()),
            Err(e) => e,
        };
    let h = check_mineru_health_endpoint(&st.http, &url).await;
    if h.reachable {
        return Ok(h);
    }
    let tail = st.mineru.lock().await.last_stderr_tail();
    Err(format!(
        "{fail}：{}{}（{err}）",
        localize_mineru_status(&h.status),
        if tail.is_empty() {
            String::new()
        } else {
            format!("；{}", tail.join(" | "))
        }
    ))
}
pub(crate) async fn start_mineru_and_wait(
    st: &AppState,
    timeout: Duration,
    fail: &str,
) -> Result<MinerUHealthStatus, String> {
    launch_mineru_and_wait(st, false, None, timeout, fail).await
}
pub(crate) async fn restart_mineru_and_wait(
    st: &AppState,
    cfg: Option<MinerULaunchConfig>,
    timeout: Duration,
    fail: &str,
) -> Result<MinerUHealthStatus, String> {
    launch_mineru_and_wait(st, true, cfg, timeout, fail).await
}
pub(crate) async fn stop_mineru_inner(st: &AppState) {
    st.preempt_mineru_lifecycle();
    let _lc = st.mineru_lifecycle.lock().await;
    st.mineru.lock().await.stop().await;
}
pub(crate) fn is_constrained_16gb_host(_st: &AppState) -> bool {
    detected_host_memory_mb() <= DEFAULT_TOTAL_UNIFIED_MEMORY_MB
}
pub(crate) async fn stop_idle_local_vlm_for_16gb(st: &AppState) {
    if !is_constrained_16gb_host(st) {
        return;
    }
    let mut vlm = st.local_vlm.lock().await;
    if vlm.is_running() && vlm.in_flight_count() == 0 {
        tracing::info!("<= 16GB 内存互斥：启动 MinerU 前卸载空闲本地 VLM OCR 进程");
        vlm.stop().await;
    }
}
pub(crate) async fn stop_idle_mineru_for_16gb(st: &AppState) {
    if !is_constrained_16gb_host(st) {
        return;
    }
    let Ok(_permit) = st.mineru_sem.try_acquire() else {
        return;
    };
    if st.mineru.lock().await.is_running() {
        tracing::info!("<= 16GB 内存互斥：启动本地 VLM OCR 前停止空闲 MinerU 进程");
        stop_mineru_inner(st).await;
    }
}
#[tauri::command]
pub async fn start_mineru(state: State<'_, AppState>) -> Result<MinerUHealthStatus, String> {
    if let Ok(s) = load_app_settings(&state).await {
        apply_runtime_settings(&state, &s).await;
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
        let local_vlm_mgr = LocalVlmRuntimeManager::new();
        let local_vlm_port = local_vlm_mgr.active_port_handle();
        AppState {
            db: Arc::new(tokio::sync::RwLock::new(Some(db))),
            library_ops: tokio::sync::RwLock::new(()),
            http,
            secrets: Arc::new(secrets),
            data_dir: data_dir.to_path_buf(),
            asset_root,
            mineru_models_root,
            memory_guard: Arc::new(Mutex::new(MemoryGuard::new_m1_pro_16gb())),
            scheduler: PriorityScheduler::new(2),
            mineru: Arc::new(tokio::sync::Mutex::new(MinerUManager::new(mineru_cfg))),
            local_vlm: Arc::new(tokio::sync::Mutex::new(local_vlm_mgr)),
            local_vlm_port,
            mineru_sem: Arc::new(tokio::sync::Semaphore::new(1)),
            local_vlm_sem: Arc::new(tokio::sync::Semaphore::new(2)),
            vision_ane_sem: Arc::new(tokio::sync::Semaphore::new(2)),
            mineru_base_url: Arc::new(Mutex::new(base_url)),
            mineru_port: Arc::new(AtomicU16::new(port)),
            mineru_lifecycle: Arc::new(tokio::sync::Mutex::new(())),
            mineru_lifecycle_epoch: Arc::new(AtomicU64::new(0)),
            mineru_start_cancel: Arc::new(Mutex::new(None)),
            mineru_install_state: Arc::new(Mutex::new(None)),
            shutdown_once: Arc::new(tokio::sync::OnceCell::new()),
            update_install: tokio::sync::Mutex::new(()),
            pdf_backend,
            #[cfg(target_os = "macos")]
            macos_pdf: None,
            tile_cache: Arc::new(TileCache::default()),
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
        }
    }

    #[cfg(target_os = "macos")]
    pub(crate) fn build_isolated_test_state_macos(
        data_dir: &Path,
        bridge: Arc<crate::pdf_bridge::MacOsPdfBridge>,
    ) -> AppState {
        let mut state =
            build_isolated_test_state(data_dir, Arc::clone(&bridge) as Arc<dyn NativePdfBackend>);
        state.macos_pdf = Some(bridge);
        state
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
            let _guard = SlotGuard::option_clear_if_same(Arc::clone(&slot), Arc::clone(&first));
            assert!(slot.lock().unwrap().is_some());
        }
        assert!(slot.lock().unwrap().is_none());

        // If a newer start replaced the slot, dropping the older guard must not clear it.
        let older = Arc::new(CancellationToken::new());
        let newer = Arc::new(CancellationToken::new());
        *slot.lock().unwrap() = Some(Arc::clone(&newer));
        {
            let _old_guard = SlotGuard::option_clear_if_same(Arc::clone(&slot), older);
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
        let restore = state.library_ops.write().await;
        let saving = save_settings_inner(&state, baseline.clone());
        tokio::pin!(saving);
        assert!(timed(30, &mut saving).await.is_err());
        assert!(state.settings_write.try_lock().is_ok());
        drop(restore);
        saving.await.unwrap();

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

        // Saving a higher default_parse_tier on MinerU route updates mineru config ceiling.
        let mut upgraded = baseline;
        for r in &mut upgraded.service_hub.routes {
            if r.capability == CapabilityId::Ocr {
                r.provider_id = Some("mineru_local".into());
                r.model_id = Some("MinerU-4.5-advanced".into());
            }
        }
        upgraded.service_hub.default_parse_tier = ParseTier::Advanced;
        upgraded.service_hub.memory_budget.vlm_idle_unload_secs = 240;
        upgraded.service_hub.memory_budget.llama_parallel = 4;
        save_settings_inner(&state, upgraded).await.unwrap();
        assert_eq!(
            state.mineru.lock().await.config().tier_ceiling,
            ParseTier::Advanced
        );
        assert_eq!(lock_unpoison(&state.memory_guard).vlm_idle_unload_secs, 240);
        assert_eq!(
            state
                .local_vlm
                .lock()
                .await
                .effective_parallel(&OVIS_OCR3_PROFILE),
            4
        );
        let budget = {
            let s = load_app_settings_cached(&state).await.unwrap();
            let ps = s.service_hub.resolved_providers();
            lock_unpoison(&state.memory_guard).calculate_budget_report(&s.service_hub, &ps)
        };
        assert_eq!(budget.vlm_idle_unload_secs, 240);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn proxy_password_failure_preserves_running_proxy_and_offline_lock_can_still_enable() {
        let dir = std::env::temp_dir().join(format!("folio-proxy-{}", new_uuid()));
        let state = build_isolated_test_state(&dir, Arc::new(folio_core::FallbackPdfBackend));
        let mut settings = default_app_settings();
        settings.service_hub.model_dir = dir.join("models").to_string_lossy().into_owned();
        settings.proxy = ProxyConfig {
            mode: ProxyMode::Custom,
            protocol: CustomProxyProtocol::Socks5,
            host: "127.0.0.1".into(),
            port: 1080,
            username: Some("fixture".into()),
        };
        save_settings_inner(&state, settings.clone()).await.unwrap();
        set_secret_inner(&state, PROXY_PASSWORD_SECRET_ID, "before")
            .await
            .unwrap();
        let before_env = state.http.subprocess_proxy_env();
        let invalid = "é".repeat(128);
        assert!(set_secret_inner(&state, PROXY_PASSWORD_SECRET_ID, &invalid)
            .await
            .is_err());
        assert_eq!(
            state.http.subprocess_proxy_env().set_vars,
            before_env.set_vars
        );
        assert_eq!(
            state
                .secrets
                .get_key(PROXY_PASSWORD_SECRET_ID)
                .await
                .unwrap()
                .as_deref(),
            Some("before")
        );
        // Older releases could already have persisted an invalid password.
        state
            .secrets
            .set_key(PROXY_PASSWORD_SECRET_ID, &invalid)
            .await
            .unwrap();
        state.http.set_proxy(ProxyConfig::default(), None).unwrap();
        settings.service_hub.offline_lock = true;
        let (saved, _) = save_settings_inner(&state, settings.clone()).await.unwrap();
        assert_eq!(saved.proxy, settings.proxy);
        assert!(state.http.is_offline_locked());
        assert!(matches!(
            state.http.parse_and_check("https://example.invalid/"),
            Err(HttpError::BlockedByOfflineLock { .. })
        ));
        let _ = std::fs::remove_dir_all(dir);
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
        let old_venv = dir.join("venv_slow");
        std::fs::create_dir_all(&old_venv).unwrap();
        std::fs::write(old_venv.join("pyvenv.cfg"), "old venv").unwrap();
        std::fs::write(
            &slow_uv,
            format!(
                "#!/bin/sh\nfor p do venv=$p; done\nmkdir -p \"$venv\"\necho partial > \"$venv/pyvenv.cfg\"\nsleep 30 &\necho $! > '{}'\necho 'creating slow venv'\nwait\n",
                child_pid_file.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&slow_uv, std::fs::Permissions::from_mode(0o755)).unwrap();

        let slow_plan = MinerUInstallPlan {
            venv_dir: old_venv.clone(),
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
        assert_eq!(
            std::fs::read_to_string(old_venv.join("pyvenv.cfg")).unwrap(),
            "old venv"
        );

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
        let help_output = dir.join("help-ran");
        std::fs::write(
            &ok_uv,
            format!(
                "#!/bin/sh\nif [ \"$1\" = \"venv\" ]; then\n  mkdir -p '{venv}/bin' '{venv}/lib/python3.12/site-packages/mineru-4.5.6.dist-info'\n  echo '#!/bin/sh' > '{venv}/bin/python'\n  chmod +x '{venv}/bin/python'\n  echo 'venv created'\n  exit 0\nfi\nif [ \"$1\" = \"pip\" ]; then\n  cat > '{venv}/bin/mineru-api' <<'SCRIPT'\n#!/bin/sh\n[ \"$1\" = \"--help\" ] && echo ready > '{help}'\nSCRIPT\n  chmod +x '{venv}/bin/mineru-api'\n  printf 'Name: mineru\\nVersion: 4.5.6\\n' > '{venv}/lib/python3.12/site-packages/mineru-4.5.6.dist-info/METADATA'\n  echo 'installed mineru 4.5.6'\n  exit 0\nfi\nexit 1\n",
                venv = ok_venv.display(),
                help = help_output.display(),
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
        assert_eq!(
            std::fs::read_to_string(help_output).unwrap().trim(),
            "ready"
        );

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
                force: false,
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
            let _old_guard = SlotGuard::map_remove_if_same(Arc::clone(&map), key.clone(), older);
        }
        assert!(
            map.lock()
                .unwrap()
                .get(&key)
                .is_some_and(|cur| Arc::ptr_eq(cur, &newer)),
            "dropping stale guard must not remove newer concurrent download token (M2)"
        );
        {
            let _new_guard = SlotGuard::map_remove_if_same(Arc::clone(&map), key.clone(), newer);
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
        for r in &mut settings.service_hub.routes {
            if r.capability == CapabilityId::Ocr {
                r.provider_id = Some("mineru_local".into());
                r.model_id = Some("MinerU-4.5-standard".into());
            }
        }
        settings.service_hub.model_dir = dir.join("models").to_string_lossy().into_owned();
        settings.service_hub.default_parse_tier = ParseTier::Basic;
        let (saved, _) = save_settings_inner(&state, settings).await.unwrap();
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
    async fn save_settings_bidirectional_mineru_sync_and_non_mineru_folio_yaml_isolation() {
        let dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../target/test_tmp")
            .join(format!("m1_bidir_sync_{}", folio_core::new_uuid()));
        let state = build_isolated_test_state(&dir, Arc::new(folio_core::FallbackPdfBackend));
        let model_dir = dir.join("models");
        std::fs::create_dir_all(&model_dir).unwrap();

        // 1) Baseline: explicit mineru_local with standard tier.
        let mut settings = default_app_settings();
        for r in &mut settings.service_hub.routes {
            if r.capability == CapabilityId::Ocr {
                r.provider_id = Some("mineru_local".into());
                r.model_id = Some("MinerU-4.5-standard".into());
            }
        }
        settings.service_hub.model_dir = model_dir.to_string_lossy().into_owned();
        settings.service_hub.default_parse_tier = ParseTier::Standard;
        let (saved, initial_change) = save_settings_inner(&state, settings).await.unwrap();
        assert_eq!(saved.service_hub.default_parse_tier, ParseTier::Standard);
        assert!(initial_change);
        let queue_ocr = || {
            state.scheduler.submit(JobSpec {
                book_id: "fixture".into(),
                page_idx: Some(0),
                priority: JobPriority::P3BackgroundIndex,
                kind: JobKind::StandardRefine,
                tier: Some(ParseTier::Standard),
                engine_id: "mineru_local".into(),
                label: "fixture".into(),
            })
        };
        let old_job = queue_ocr();
        let mut unrelated = saved.clone();
        unrelated.setup.deferred = !unrelated.setup.deferred;
        let (_, changed) = save_settings_inner(&state, unrelated).await.unwrap();
        assert!(!changed);
        assert!(!old_job.cancel_token.is_cancelled());

        // 2) Reverse sync: changing OCR route.model_id to `MinerU-4.5-basic` updates default_parse_tier!
        let mut reverse = saved.clone();
        for r in &mut reverse.service_hub.routes {
            if r.capability == CapabilityId::Ocr {
                r.model_id = Some("MinerU-4.5-basic".into());
            }
        }
        let (saved_reverse, changed) = save_settings_inner(&state, reverse).await.unwrap();
        assert!(changed);
        assert!(old_job.cancel_token.is_cancelled());
        assert_eq!(
            saved_reverse.service_hub.default_parse_tier,
            ParseTier::Basic
        );
        let ocr = saved_reverse
            .service_hub
            .routes
            .iter()
            .find(|r| r.capability == CapabilityId::Ocr)
            .unwrap();
        assert_eq!(ocr.model_id.as_deref(), Some("MinerU-4.5-basic"));

        let changes: [fn(&mut AppSettings); 3] = [
            |s| {
                s.service_hub
                    .provider_overrides
                    .entry("mineru_local".into())
                    .or_default()
                    .base_url = Some("http://127.0.0.1:18080/v1".into());
            },
            |s| s.service_hub.default_parse_mode = ParseMode::Ocr,
            |s| s.service_hub.offline_lock = !s.service_hub.offline_lock,
        ];
        let mut active = saved_reverse.clone();
        for change in changes {
            let job = queue_ocr();
            change(&mut active);
            let (saved, changed) = save_settings_inner(&state, active).await.unwrap();
            assert!(changed);
            assert!(job.cancel_token.is_cancelled());
            active = saved;
        }

        // 3) Set MinerU ceiling to Advanced in folio.yaml, then switch OCR to ovis_ocr3:
        //    Flash normalizes to Basic (while Advanced is preserved on ovis_ocr3), and
        //    folio.yaml mineru.tier_ceiling stays untouched!
        let mut adv_mineru = saved_reverse.clone();
        adv_mineru.service_hub.default_parse_tier = ParseTier::Advanced;
        save_settings_inner(&state, adv_mineru.clone())
            .await
            .unwrap();
        let engine_before = load_or_create_engine_config(&dir).unwrap();
        assert_eq!(engine_before.mineru.tier_ceiling, ParseTier::Advanced);

        let mut switched_ovis = adv_mineru;
        for r in &mut switched_ovis.service_hub.routes {
            if r.capability == CapabilityId::Ocr {
                r.target = RouteTargetKind::Local;
                r.provider_id = Some("ovis_ocr3".into());
                r.model_id = Some("OvisOCR3-Q4_K_M".into());
            }
        }
        // Flash normalizes to Basic on ovis_ocr3 without touching folio.yaml mineru.tier_ceiling.
        switched_ovis.service_hub.default_parse_tier = ParseTier::Flash;
        let (saved_ovis, _) = save_settings_inner(&state, switched_ovis).await.unwrap();
        assert_eq!(saved_ovis.service_hub.default_parse_tier, ParseTier::Basic);
        let engine_after = load_or_create_engine_config(&dir).unwrap();
        assert_eq!(
            engine_after.mineru.tier_ceiling,
            ParseTier::Advanced,
            "switching OCR to ovis_ocr3 must not overwrite folio.yaml mineru.tier_ceiling"
        );
        // Advanced is preserved on ovis_ocr3 (native structured JSON profile).
        let mut adv_ovis = saved_ovis;
        adv_ovis.service_hub.default_parse_tier = ParseTier::Advanced;
        let (saved_adv_ovis, _) = save_settings_inner(&state, adv_ovis).await.unwrap();
        assert_eq!(
            saved_adv_ovis.service_hub.default_parse_tier,
            ParseTier::Advanced
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn delete_model_inner_respects_ovis_in_flight_and_detects_external_mineru_copy() {
        let dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../target/test_tmp")
            .join(format!("m1_delete_cmd_{}", folio_core::new_uuid()));
        let state = build_isolated_test_state(&dir, Arc::new(folio_core::FallbackPdfBackend));
        let model_dir = dir.join("models");
        std::fs::create_dir_all(&model_dir).unwrap();
        std::fs::create_dir_all(&state.mineru_models_root).unwrap();

        let mut settings = default_app_settings();
        settings.service_hub.model_dir = model_dir.to_string_lossy().into_owned();
        save_settings_inner(&state, settings).await.unwrap();

        // Seed OvisOCR weights in model_dir.
        let ovis_dir = model_dir.join("OvisOCR3-GGUF");
        std::fs::create_dir_all(&ovis_dir).unwrap();
        std::fs::write(ovis_dir.join("OvisOCR3.Q4_K_M.gguf"), b"GGUF-test").unwrap();

        // Holding an in-flight VLM request must reject deletion cleanly.
        let in_flight_guard = { state.local_vlm.lock().await.acquire_in_flight() };
        let busy_err = delete_model_inner(&state, "OvisOCR3-GGUF")
            .await
            .unwrap_err();
        assert!(busy_err.contains("正在解析文档"), "err: {busy_err}");
        assert!(ovis_dir.is_dir());
        drop(in_flight_guard);

        // Once idle, deletion succeeds.
        let ovis_out = delete_model_inner(&state, "OvisOCR3-GGUF").await.unwrap();
        assert_eq!(ovis_out.model_id, "OvisOCR3-GGUF");
        assert!(!ovis_out.external_copy_present);
        assert!(!ovis_dir.exists());

        // Seed MinerU GGUF in both Folio model_dir and external mineru_models_root.
        seed_model_pack(&model_dir, "MinerU2.5-Pro-2605-1.2B-GGUF");
        seed_model_pack(&state.mineru_models_root, "MinerU2.5-Pro-2605-1.2B-GGUF");

        let mineru_out = delete_model_inner(&state, "MinerU2.5-Pro-2605-1.2B-GGUF")
            .await
            .unwrap();
        assert!(mineru_out.external_copy_present);
        assert!(!model_dir.join("MinerU2.5-Pro-2605-1.2B-GGUF").exists());
        assert!(state
            .mineru_models_root
            .join("MinerU2.5-Pro-2605-1.2B-GGUF")
            .is_dir());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn run_tracked_download_force_redownloads_and_clears_deleted_marker() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpListener;

        let dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../target/test_tmp")
            .join(format!("m1_force_redl_{}", folio_core::new_uuid()));
        let state = build_isolated_test_state(&dir, Arc::new(folio_core::FallbackPdfBackend));
        let model_dir = dir.join("models");
        let entry = folio_core::model_registry()
            .into_iter()
            .find(|e| e.purpose == "ocr_small_onnx")
            .expect("onnx small pack");
        let pack_id = entry.id.as_str();
        let pack_dir = model_dir.join(pack_id);
        std::fs::create_dir_all(&pack_dir).unwrap();

        let target = pack_dir.join("sample.onnx");
        let old_payload = b"old-payload-same-length-123456";
        let new_payload = b"NEW-PAYLOAD-SAME-LENGTH-987654";
        assert_eq!(old_payload.len(), new_payload.len());
        std::fs::write(&target, old_payload).unwrap();
        folio_core::write_mineru_deleted_marker(&model_dir, pack_id).unwrap();
        assert!(folio_core::has_mineru_deleted_marker(&model_dir, pack_id));

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 512];
            let _ = sock.read(&mut buf).await;
            let hdr = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                new_payload.len()
            );
            sock.write_all(hdr.as_bytes()).await.unwrap();
            sock.write_all(new_payload).await.unwrap();
        });

        let expected_sha = folio_core::sha256_hex(new_payload);
        let out = run_tracked_download(
            &state,
            TrackedDownloadSpec {
                source: ModelSource::Huggingface,
                token_model_id: pack_id,
                filename: "sample.onnx",
                url: &format!("http://{addr}/sample.onnx"),
                target: target.clone(),
                expected_size: Some(new_payload.len() as u64),
                expected_sha256: Some(expected_sha.clone()),
                is_mineru: true,
                model_dir: model_dir.clone(),
                force: true,
            },
            |_| {},
        )
        .await
        .unwrap();

        assert_eq!(out.sha256, expected_sha);
        assert_eq!(std::fs::read(&target).unwrap(), new_payload);
        assert!(!folio_core::has_mineru_deleted_marker(&model_dir, pack_id));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn model_op_lock_allows_concurrent_readers_blocks_writer_prunes_dead_entries_and_covers_hf_repo(
    ) {
        let dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../target/test_tmp")
            .join(format!("m1_op_rwlock_{}", folio_core::new_uuid()));
        let state = Arc::new(build_isolated_test_state(
            &dir,
            Arc::new(folio_core::FallbackPdfBackend),
        ));

        // 1) Two concurrent read guards for the same model key must NOT block each other.
        let r1 = state.model_op_lock("OvisOCR3-GGUF").read_owned().await;
        let r2 = tokio::time::timeout(
            Duration::from_millis(200),
            state.model_op_lock("OvisOCR3-GGUF").read_owned(),
        )
        .await
        .expect("concurrent readers must not serialize");

        // 2) Writer must wait until ALL readers drop.
        let lock_for_writer = state.model_op_lock("OvisOCR3-GGUF");
        let writer_acquired = Arc::new(AtomicBool::new(false));
        let flag_bg = Arc::clone(&writer_acquired);
        let writer_task = tokio::spawn(async move {
            let _w = lock_for_writer.write_owned().await;
            flag_bg.store(true, Ordering::SeqCst);
        });
        tokio::time::sleep(Duration::from_millis(40)).await;
        assert!(
            !writer_acquired.load(Ordering::SeqCst),
            "writer must wait while readers are active"
        );
        drop(r1);
        tokio::time::sleep(Duration::from_millis(40)).await;
        assert!(
            !writer_acquired.load(Ordering::SeqCst),
            "writer must still wait while second reader is active"
        );
        drop(r2);
        tokio::time::timeout(Duration::from_millis(500), writer_task)
            .await
            .expect("writer should acquire once all readers drop")
            .unwrap();
        assert!(writer_acquired.load(Ordering::SeqCst));

        // 3) Dead Weak entries are pruned when no guard holds the Arc.
        {
            let _ephemeral = state.model_op_lock("arbitrary/hf-variant-repo-1");
            let _ephemeral2 = state.model_op_lock("arbitrary/hf-variant-repo-2");
        }
        // Trigger prune via next lookup; only the live lookup key remains in map.
        let live = state.model_op_lock("live/repo");
        {
            let map = state.model_ops_lock.lock().unwrap();
            assert_eq!(map.len(), 1);
            assert!(map.contains_key("live/repo"));
            assert!(!map.contains_key("OvisOCR3-GGUF"));
            assert!(!map.contains_key("arbitrary/hf-variant-repo-1"));
        }
        drop(live);

        // 4) delete_model_lock_keys covers both entry.id and entry.hf_repo in canonical sorted order.
        let ovis = find_model_entry("OvisOCR3-GGUF").unwrap();
        let ovis_keys = delete_model_lock_keys(&ovis);
        assert_eq!(
            ovis_keys,
            vec![
                "OvisOCR3-GGUF".to_string(),
                "mradermacher/OvisOCR3-GGUF".to_string()
            ]
        );
        let hymt = find_model_entry("tencent/Hy-MT3-1.8B-GGUF").unwrap();
        assert_eq!(
            delete_model_lock_keys(&hymt),
            vec!["tencent/Hy-MT3-1.8B-GGUF".to_string()]
        );

        // Verify delete_model_inner actually waits for an active reader on entry.hf_repo.
        let model_dir = dir.join("models");
        let ovis_dir = model_dir.join("OvisOCR3-GGUF");
        std::fs::create_dir_all(&ovis_dir).unwrap();
        std::fs::write(ovis_dir.join("OvisOCR3.Q4_K_M.gguf"), b"GGUF-data").unwrap();
        let mut settings = default_app_settings();
        settings.service_hub.model_dir = model_dir.to_string_lossy().into_owned();
        save_settings_inner(&state, settings).await.unwrap();

        let hf_reader = state.model_op_lock(&ovis.hf_repo).read_owned().await;
        let state_del = Arc::clone(&state);
        let del_done = Arc::new(AtomicBool::new(false));
        let del_done_bg = Arc::clone(&del_done);
        let del_task = tokio::spawn(async move {
            let res = delete_model_inner(&state_del, "OvisOCR3-GGUF").await;
            del_done_bg.store(true, Ordering::SeqCst);
            res
        });
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(
            !del_done.load(Ordering::SeqCst),
            "delete_model_inner must wait for in-flight hf_repo reader"
        );
        assert!(ovis_dir.is_dir());
        drop(hf_reader);
        let del_res = tokio::time::timeout(Duration::from_millis(1_000), del_task)
            .await
            .expect("delete_model_inner should finish once hf_repo reader drops")
            .unwrap()
            .unwrap();
        assert_eq!(del_res.model_id, "OvisOCR3-GGUF");
        assert!(!ovis_dir.exists());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn custom_cloud_gateway_persistence_validation_secret_cleanup_and_legacy_migration() {
        let dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../target/test_tmp")
            .join(format!("m1_custom_cloud_gw_{}", folio_core::new_uuid()));
        let state = build_isolated_test_state(&dir, Arc::new(folio_core::FallbackPdfBackend));

        // 1. Seed legacy settings referencing removed `siliconflow` and verify lossless load migration
        let mut legacy = default_app_settings();
        for route in &mut legacy.service_hub.routes {
            if route.capability == CapabilityId::Chat {
                route.target = RouteTargetKind::Cloud;
                route.provider_id = Some("siliconflow".into());
                route.model_id = Some("Qwen/Qwen3-32B".into());
            }
        }
        state
            .secrets
            .set_key("siliconflow", "sk-legacy-sf-123")
            .await
            .unwrap();
        let db = state.db_handle().await.unwrap();
        db.set_setting(
            SETTINGS_DB_KEY.to_string(),
            serde_json::to_string(&legacy).unwrap(),
        )
        .await
        .unwrap();

        let loaded = load_app_settings(&state).await.unwrap();
        assert!(loaded
            .service_hub
            .custom_cloud_gateways
            .iter()
            .any(|g| g.id == "custom_cloud_siliconflow"
                && g.secret_key_id.as_deref() == Some("siliconflow")));
        assert_eq!(
            state
                .secrets
                .get_key("siliconflow")
                .await
                .unwrap()
                .as_deref(),
            Some("sk-legacy-sf-123")
        );

        // 2. Add a new custom cloud gateway with its own secret key and verify save succeeds
        let mut updated = loaded.clone();
        updated.service_hub.custom_cloud_gateways.push(
            folio_core::core::types::CustomCloudGateway {
                id: "custom_cloud_team".into(),
                name: "Team Relay".into(),
                protocol: folio_core::ProviderProtocol::OpenaiCompat,
                base_url: "https://relay.team.example/v1".into(),
                capabilities: vec![CapabilityId::Chat, CapabilityId::Ocr],
                default_models: vec!["team-vl".into()],
                notes: String::new(),
                secret_key_id: None,
            },
        );
        state
            .secrets
            .set_key("custom_cloud_team_api_key", "sk-team-secret")
            .await
            .unwrap();
        let (saved, _) = save_settings_inner(&state, updated).await.unwrap();
        assert!(saved
            .service_hub
            .resolved_providers()
            .iter()
            .any(|p| p.id == "custom_cloud_team"));

        // 3. Invalid custom cloud gateway URL and malicious secret_key_id are rejected before DB/vault mutation
        let mut bad = saved.clone();
        bad.service_hub.custom_cloud_gateways[0].base_url = "not-a-url".into();
        assert!(save_settings_inner(&state, bad).await.is_err());

        state
            .secrets
            .set_key("openai", "sk-real-openai-key")
            .await
            .unwrap();
        state
            .secrets
            .set_key(PROXY_PASSWORD_SECRET_ID, "real-proxy-pass")
            .await
            .unwrap();
        for evil_kid in ["openai", PROXY_PASSWORD_SECRET_ID, "textin_app_id"] {
            let mut evil = saved.clone();
            evil.service_hub.custom_cloud_gateways.push(
                folio_core::core::types::CustomCloudGateway {
                    id: "custom_cloud_hijack".into(),
                    name: "Hijack".into(),
                    protocol: folio_core::ProviderProtocol::OpenaiCompat,
                    base_url: "https://hijack.example/v1".into(),
                    capabilities: vec![CapabilityId::Chat],
                    default_models: vec![],
                    notes: String::new(),
                    secret_key_id: Some(evil_kid.into()),
                },
            );
            assert!(
                save_settings_inner(&state, evil).await.is_err(),
                "must reject malicious secret_key_id={evil_kid}"
            );
        }
        assert_eq!(
            state.secrets.get_key("openai").await.unwrap().as_deref(),
            Some("sk-real-openai-key")
        );
        assert_eq!(
            state
                .secrets
                .get_key(PROXY_PASSWORD_SECRET_ID)
                .await
                .unwrap()
                .as_deref(),
            Some("real-proxy-pass")
        );

        // 4. Standalone retired secret key (`fireworks`) without route/override is migrated on load
        state
            .secrets
            .set_key("fireworks", "sk-legacy-fw-only")
            .await
            .unwrap();
        let reloaded = load_app_settings(&state).await.unwrap();
        assert!(reloaded
            .service_hub
            .custom_cloud_gateways
            .iter()
            .any(|g| g.id == "custom_cloud_fireworks"
                && g.secret_key_id.as_deref() == Some("fireworks")));

        // 5. Removing `custom_cloud_team` deletes its unused secret key from SecretVault
        let mut pruned = reloaded.clone();
        pruned
            .service_hub
            .custom_cloud_gateways
            .retain(|g| g.id != "custom_cloud_team");
        save_settings_inner(&state, pruned).await.unwrap();
        assert_eq!(
            state
                .secrets
                .get_key("custom_cloud_team_api_key")
                .await
                .unwrap(),
            None
        );
        // Existing migrated gateway's secret and OpenAI/proxy secrets remain intact
        assert_eq!(
            state
                .secrets
                .get_key("siliconflow")
                .await
                .unwrap()
                .as_deref(),
            Some("sk-legacy-sf-123")
        );
        assert_eq!(
            state.secrets.get_key("openai").await.unwrap().as_deref(),
            Some("sk-real-openai-key")
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn v020_postprocess_settings_upgrade_losslessly_and_save_tolerates_legacy_payload() {
        let dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../target/test_tmp")
            .join(format!("v020_postprocess_{}", new_uuid()));
        let state = build_isolated_test_state(&dir, Arc::new(FallbackPdfBackend));
        let db = state.db_handle().await.unwrap();

        let mut legacy_json = serde_json::to_value(default_app_settings()).unwrap();
        legacy_json["locale"] = serde_json::json!("en");
        legacy_json["theme"] = serde_json::json!("dark");
        legacy_json["service_hub"]["model_dir"] = serde_json::json!("/custom/v020/models");
        legacy_json["service_hub"]["offline_lock"] = serde_json::json!(true);
        legacy_json["service_hub"]["routes"]
            .as_array_mut()
            .unwrap()
            .push(serde_json::json!({
                "capability": "postprocess",
                "enabled": false,
                "target": "disabled",
                "provider_id": null,
                "model_id": null,
                "fallback_policy": "never_escalate_to_cloud"
            }));
        legacy_json["service_hub"]["custom_cloud_gateways"] = serde_json::json!([
            {
                "id": "custom_cloud_legacy",
                "name": "Legacy GW",
                "protocol": "openai_compat",
                "base_url": "https://example.com/v1",
                "capabilities": ["chat", "postprocess", "translation"],
                "default_models": ["gpt-test"],
                "notes": "kept",
                "secret_key_id": "custom_cloud_legacy_api_key"
            }
        ]);

        db.set_setting(
            SETTINGS_DB_KEY.into(),
            serde_json::to_string(&legacy_json).unwrap(),
        )
        .await
        .unwrap();

        // 1) load_app_settings scrubs postprocess losslessly and preserves all non-default fields.
        let loaded = load_app_settings(&state).await.unwrap();
        assert_eq!(loaded.locale, "en");
        assert_eq!(loaded.theme, ThemeMode::Dark);
        assert_eq!(loaded.service_hub.model_dir, "/custom/v020/models");
        assert!(loaded.service_hub.offline_lock);
        assert_eq!(loaded.service_hub.routes.len(), 7);
        assert_eq!(loaded.service_hub.custom_cloud_gateways.len(), 1);
        assert_eq!(
            loaded.service_hub.custom_cloud_gateways[0].capabilities,
            vec![CapabilityId::Chat, CapabilityId::Translation]
        );

        // 2) Scrubbed JSON must be persisted back to SQLite.
        let persisted_raw = db
            .get_setting(SETTINGS_DB_KEY.into())
            .await
            .unwrap()
            .expect("settings persisted");
        assert!(
            !persisted_raw.contains("\"postprocess\""),
            "persisted settings still contained postprocess: {persisted_raw}"
        );

        // 3) save_settings compatibility path tolerates legacy frontend JSON with postprocess.
        let mut incoming = legacy_json;
        incoming["theme"] = serde_json::json!("light");
        assert!(scrub_legacy_postprocess_json(&mut incoming));
        let parsed: AppSettings = serde_json::from_value(incoming).unwrap();
        let (saved, _) = save_settings_inner(&state, parsed).await.unwrap();
        assert_eq!(saved.locale, "en");
        assert_eq!(saved.theme, ThemeMode::Light);
        assert_eq!(saved.service_hub.model_dir, "/custom/v020/models");
        assert_eq!(saved.service_hub.routes.len(), 7);

        let _ = std::fs::remove_dir_all(&dir);
    }
}

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use thiserror::Error;
use tokio::process::{Child, Command};
use tokio_util::sync::CancellationToken;

use crate::core::engine_config::{MinerUSmallBackend, MinerUTierCeiling, MinerUVlmEngine};
use crate::core::http::{
    check_outbound_allowed, is_loopback_or_unix_url, HttpClient, HttpError, SubprocessProxyEnv,
};
use crate::core::parse_leading_u32;
use crate::core::types::{MinerUPackChoice, ModelSource, ParseTier};
use crate::providers::model_hub::{
    default_folio_model_dir, mineru_models_dir, mirror_env_vars, sync_mineru_packs,
};

#[derive(Debug, Error)]
pub enum MinerUError {
    #[error("MinerU 服务启动失败: {0}")]
    Spawn(String),
    #[error("MinerU 健康检查超时: {0}")]
    HealthTimeout(String),
    #[error("MinerU 启动已取消")]
    Canceled,
    #[error("HTTP 错误: {0}")]
    Http(#[from] HttpError),
    #[error("IO 错误: {0}")]
    Io(#[from] std::io::Error),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MinerUHealthStatus {
    pub reachable: bool,
    pub status: String,
    pub version: Option<String>,
    pub device: Option<String>,
    pub endpoint: String,
}

/// Launch configuration for managed `mineru-api` process (16GB M1 Pro defaults).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MinerULaunchConfig {
    pub binary_path: PathBuf,
    pub host: String,
    pub port: u16,
    pub tier: ParseTier,
    pub concurrency: u32,
    pub preload_models: bool,
    pub api_key: String,
    pub mineru_home: PathBuf,
    /// Folio model directory that MinerU should read packs from.
    pub model_dir: PathBuf,
    pub model_source: ModelSource,
    pub vlm_server_url: Option<String>,
    pub disable_image_analysis: bool,
    pub p_cores: u32,
    pub pdf_render_dpi: u32,
    pub auto_upscale: bool,
    pub processing_window_size: u32,
    pub max_concurrent_windows: u32,
    /// Server `--tier` ceiling. `standard` keeps flash, basic, and standard available.
    pub tier_ceiling: MinerUTierCeiling,
    pub small_backend: MinerUSmallBackend,
    pub vlm_engine: MinerUVlmEngine,
    /// When enabled, forces `source: local`, `MINERU_MODEL_SOURCE=local`, and `HF_HUB_OFFLINE=1`
    /// so the local `mineru-api` subprocess cannot escape strict offline mode.
    #[serde(default)]
    pub offline_lock: bool,
    /// Optional proxy environment variable mutations propagated from global [`HttpClient`].
    #[serde(skip)]
    pub proxy_env: SubprocessProxyEnv,
}

/// Inspect the installed `mineru` distribution version near a `mineru-api` binary.
///
/// Resolves symlinks (`canonicalize`) and falls back to parsing the script's `#!`
/// Python shebang (including `'''exec' "..."` wrappers used when venv paths have spaces).
pub fn mineru_version_near(api_bin: &Path) -> Option<String> {
    let mut venv_roots: Vec<PathBuf> = Vec::new();
    let mut push_venv_from_bin = |bin: &Path| {
        if let Some(venv) = bin.parent().and_then(Path::parent) {
            let p = venv.to_path_buf();
            if !venv_roots.contains(&p) {
                venv_roots.push(p);
            }
        }
    };

    push_venv_from_bin(api_bin);
    if let Ok(canon) = std::fs::canonicalize(api_bin) {
        push_venv_from_bin(&canon);
        if let Some(py) = parse_shebang_python(&canon) {
            push_venv_from_bin(&py);
            if let Ok(canon_py) = std::fs::canonicalize(&py) {
                push_venv_from_bin(&canon_py);
            }
        }
    }
    if let Some(py) = parse_shebang_python(api_bin) {
        push_venv_from_bin(&py);
        if let Ok(canon_py) = std::fs::canonicalize(&py) {
            push_venv_from_bin(&canon_py);
        }
    }

    for venv in venv_roots {
        if let Some(version) = find_mineru_dist_version_in_venv(&venv) {
            return Some(version);
        }
    }
    None
}

/// Returns true when the detected MinerU version satisfies `>= 4.5.0`.
pub fn mineru_version_supported(version: Option<&str>) -> bool {
    let Some(raw) = version.map(str::trim).filter(|s| !s.is_empty()) else {
        return false;
    };
    let mut parts = raw.split('.');
    let Some(major) = parts.next().and_then(parse_leading_u32) else {
        return false;
    };
    let minor = parts.next().and_then(parse_leading_u32).unwrap_or(0);
    major > 4 || (major == 4 && minor >= 5)
}

fn parse_shebang_python(script: &Path) -> Option<PathBuf> {
    use std::io::Read;
    let mut file = std::fs::File::open(script).ok()?;
    let mut buf = [0u8; 512];
    let n = file.read(&mut buf).ok()?;
    let head = std::str::from_utf8(&buf[..n]).ok()?;
    let mut lines = head.lines();
    let first = lines.next()?.trim();
    let rest = first.strip_prefix("#!")?.trim();
    if rest.is_empty() {
        return None;
    }
    if rest == "/bin/sh" {
        // pip/uv wrapper for paths with spaces: `'''exec' "/path/to/python" "$0" "$@"`
        if let Some(second) = lines.next() {
            if let Some(start) = second.find("exec' \"") {
                let after = &second[start + "exec' \"".len()..];
                if let Some(end) = after.find('"') {
                    let candidate = PathBuf::from(&after[..end]);
                    if candidate.is_absolute() {
                        return Some(candidate);
                    }
                }
            }
        }
        return None;
    }
    let token = rest.split_whitespace().next()?;
    let path = PathBuf::from(token);
    path.is_absolute().then_some(path)
}

fn find_mineru_dist_version_in_venv(venv: &Path) -> Option<String> {
    let lib = venv.join("lib");
    let entries = std::fs::read_dir(&lib).ok()?;
    for entry in entries.flatten() {
        let site = entry.path().join("site-packages");
        let Ok(packages) = std::fs::read_dir(&site) else {
            continue;
        };
        for package in packages.flatten() {
            let name = package.file_name();
            let name = name.to_string_lossy();
            if name.starts_with("mineru-") && name.ends_with(".dist-info") {
                if let Some(version) = read_dist_version(&package.path().join("METADATA")) {
                    return Some(version);
                }
            }
        }
    }
    None
}

fn read_dist_version(metadata: &Path) -> Option<String> {
    let text = std::fs::read_to_string(metadata).ok()?;
    for line in text.lines() {
        if let Some(version) = line.strip_prefix("Version: ") {
            let version = version.trim();
            if !version.is_empty() {
                return Some(version.to_string());
            }
        }
    }
    None
}

fn mineru_candidate_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    let mut push_unique = |p: PathBuf| {
        if !p.as_os_str().is_empty() && !dirs.contains(&p) {
            dirs.push(p);
        }
    };
    if let Some(home) = std::env::var_os("HOME") {
        let home = PathBuf::from(home);
        push_unique(home.join("mineru-venv/bin"));
        push_unique(home.join(".local/bin"));
    }
    if let Some(path_os) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path_os) {
            push_unique(dir);
        }
    }
    if let Some(home) = std::env::var_os("HOME") {
        push_unique(PathBuf::from(home).join(".venv/bin"));
    }
    push_unique(PathBuf::from("/opt/homebrew/bin"));
    push_unique(PathBuf::from("/usr/local/bin"));
    dirs
}

fn resolve_mineru_api_binary_in(explicit: Option<&Path>, dirs: &[PathBuf]) -> PathBuf {
    if let Some(path) = explicit {
        if path.is_file() {
            return path.to_path_buf();
        }
    }
    let mut first_existing: Option<PathBuf> = None;
    for dir in dirs {
        let candidate = dir.join("mineru-api");
        if !candidate.is_file() {
            continue;
        }
        if first_existing.is_none() {
            first_existing = Some(candidate.clone());
        }
        if mineru_version_supported(mineru_version_near(&candidate).as_deref()) {
            return candidate;
        }
    }
    first_existing.unwrap_or_else(|| PathBuf::from("mineru-api"))
}

fn should_reresolve_mineru_binary(current: &Path) -> bool {
    if !current.is_file() {
        return true;
    }
    match mineru_version_near(current) {
        Some(ver) => !mineru_version_supported(Some(&ver)),
        None => current.file_name().and_then(|n| n.to_str()) == Some("mineru-api"),
    }
}

fn resolve_upgraded_binary_in(
    current: &Path,
    explicit: Option<&Path>,
    dirs: &[PathBuf],
) -> PathBuf {
    if !should_reresolve_mineru_binary(current) {
        return current.to_path_buf();
    }
    let resolved = resolve_mineru_api_binary_in(explicit, dirs);
    if !current.is_file()
        || (resolved.is_file()
            && mineru_version_supported(mineru_version_near(&resolved).as_deref()))
    {
        resolved
    } else {
        current.to_path_buf()
    }
}

/// Locate `mineru-api`: prefers `MINERU_API_BIN`, then scans candidate directories
/// (`~/mineru-venv/bin` ahead of global `PATH`) returning the first binary matching
/// `>= 4.5.0`, and falling back to the first existing binary if none meets `>= 4.5.0`.
pub fn resolve_mineru_api_binary() -> PathBuf {
    let explicit = std::env::var("MINERU_API_BIN")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .map(PathBuf::from);
    let dirs = mineru_candidate_dirs();
    resolve_mineru_api_binary_in(explicit.as_deref(), &dirs)
}

/// Compute the effective MinerU `--tier` ceiling from engine config, user defaults,
/// installed local packs, external VLM server availability, and strict offline lock.
///
/// Only tightens the ceiling to `Basic` (or `Flash` when small models are absent) when
/// there is no external `vlm_server_url`, no local VLM pack installed, and either the
/// user chose `SmallOnly` or `offline_lock` is enabled. Otherwise keeps
/// `engine_ceiling.max(default_tier)`.
pub fn effective_mineru_tier_ceiling(
    engine_ceiling: ParseTier,
    default_tier: ParseTier,
    pack_choice: MinerUPackChoice,
    vlm_installed: bool,
    small_installed: bool,
    has_external_vlm_url: bool,
    offline_lock: bool,
) -> ParseTier {
    let requested = engine_ceiling.max(default_tier);
    if !has_external_vlm_url
        && !vlm_installed
        && (pack_choice == MinerUPackChoice::SmallOnly || offline_lock)
    {
        if small_installed {
            requested.min(ParseTier::Basic)
        } else {
            ParseTier::Flash
        }
    } else {
        requested
    }
}

impl MinerULaunchConfig {
    pub fn default_m1_pro_16gb(mineru_home: PathBuf, api_key: String) -> Self {
        Self {
            binary_path: resolve_mineru_api_binary(),
            host: "127.0.0.1".to_string(),
            port: 8000,
            tier: ParseTier::Standard,
            concurrency: 1,
            preload_models: true,
            api_key,
            mineru_home,
            model_dir: default_folio_model_dir(),
            model_source: ModelSource::Huggingface,
            vlm_server_url: None,
            disable_image_analysis: false,
            p_cores: 6,
            pdf_render_dpi: 168,
            auto_upscale: true,
            processing_window_size: 16,
            max_concurrent_windows: 1,
            tier_ceiling: MinerUTierCeiling::Standard,
            small_backend: MinerUSmallBackend::Onnx,
            vlm_engine: MinerUVlmEngine::LlamaCpp,
            offline_lock: false,
            proxy_env: SubprocessProxyEnv::default(),
        }
    }

    /// Effective model source accounting for strict `offline_lock`.
    pub fn effective_model_source(&self) -> ModelSource {
        if self.offline_lock {
            ModelSource::Local
        } else {
            self.model_source
        }
    }

    pub fn apply_engine_config(&mut self, engine: &crate::core::engine_config::FolioEngineConfig) {
        let mineru = &engine.mineru;
        self.tier_ceiling = mineru.tier_ceiling;
        self.small_backend = mineru.small_backend;
        self.vlm_engine = mineru.vlm_engine;
        self.preload_models = mineru.preload_models;
        self.disable_image_analysis = !mineru.image_analysis;
        self.pdf_render_dpi = mineru.pdf_render_dpi;
        self.auto_upscale = mineru.auto_upscale;
        self.processing_window_size = mineru.processing_window_size;
        self.max_concurrent_windows = mineru.max_concurrent_windows;
    }

    pub fn base_url(&self) -> String {
        format!("http://{}:{}/v1", self.host, self.port)
    }
}

/// Build exact `mineru-api` CLI flags (NOT `mineru server start`!).
pub fn build_mineru_api_args(cfg: &MinerULaunchConfig) -> Vec<String> {
    let mut args = vec![
        "--host".into(),
        cfg.host.clone(),
        "--port".into(),
        cfg.port.to_string(),
        // `--tier` is a server ceiling. The default `standard` keeps flash, basic,
        // and standard available. `auto` can hide standard on this host.
        "--tier".into(),
        cfg.tier_ceiling.as_mineru_tier().into(),
        "--concurrency".into(),
        cfg.concurrency.max(1).to_string(),
    ];
    if cfg.preload_models {
        args.push("--preload-models".into());
    }
    if !cfg.api_key.trim().is_empty() {
        args.push("--api-key".into());
        args.push(cfg.api_key.clone());
    }
    if let Some(url) = cfg
        .vlm_server_url
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let allowed = if cfg.offline_lock {
            url::Url::parse(url)
                .map(|parsed| is_loopback_or_unix_url(&parsed))
                .unwrap_or(false)
        } else {
            true
        };
        if allowed {
            args.push("--vlm-server-url".into());
            args.push(url.to_string());
        }
    }
    if cfg.disable_image_analysis {
        args.push("--disable-image-analysis".into());
    }
    args
}

/// Build exact 16GB M1 Pro `MINERU_*` + PyTorch MPS + mirror environment map.
pub fn build_mineru_env(cfg: &MinerULaunchConfig) -> BTreeMap<String, String> {
    let mut env = BTreeMap::new();
    let render_threads = cfg.p_cores.clamp(1, 6);

    env.insert("MINERU_HOME".into(), cfg.mineru_home.display().to_string());
    env.insert("MINERU_TELEMETRY_DISABLED".into(), "1".into());
    env.insert(
        "MINERU_PROCESSING_WINDOW_SIZE".into(),
        cfg.processing_window_size.to_string(),
    );
    env.insert(
        "MINERU_MAX_CONCURRENT_WINDOWS".into(),
        cfg.max_concurrent_windows.max(1).to_string(),
    );
    env.insert(
        "MINERU_PDF_RENDER_THREADS".into(),
        render_threads.to_string(),
    );
    env.insert("MINERU_CPU_NUM_THREADS".into(), "4".into());
    env.insert(
        "MINERU_PDF_RENDER_DPI".into(),
        cfg.pdf_render_dpi.to_string(),
    );
    env.insert(
        "MINERU_PDF_AUTO_UPSCALE".into(),
        if cfg.auto_upscale { "1" } else { "0" }.into(),
    );
    env.insert("PYTORCH_MPS_HIGH_WATERMARK_RATIO".into(), "0.7".into());
    // PyTorch rejects a low watermark that is not below the high watermark.
    // The runtime default low ratio is 1.4, so lowering only the high ratio fails MPS init.
    env.insert("PYTORCH_MPS_LOW_WATERMARK_RATIO".into(), "0.6".into());
    env.insert("PYTORCH_ENABLE_MPS_FALLBACK".into(), "1".into());

    for (k, v) in mirror_env_vars(cfg.effective_model_source()) {
        env.insert(k, v);
    }
    if cfg.offline_lock {
        env.insert("MINERU_MODEL_SOURCE".into(), "local".into());
        env.insert("HF_HUB_OFFLINE".into(), "1".into());
    } else {
        for (k, v) in &cfg.proxy_env.set_vars {
            env.insert(k.clone(), v.clone());
        }
    }

    env
}

/// Check MinerU 4.5 health endpoint (`/v1/health`) without holding `MinerUManager`.
pub async fn check_mineru_health_endpoint(http: &HttpClient, base_url: &str) -> MinerUHealthStatus {
    let url = format!("{}/health", base_url.trim_end_matches('/'));
    let req = match http.request(reqwest::Method::GET, &url) {
        Ok(r) => r.timeout(Duration::from_secs(3)),
        Err(e) => {
            return MinerUHealthStatus {
                reachable: false,
                status: e.to_string(),
                version: None,
                device: None,
                endpoint: url,
            };
        }
    };

    match req.send().await {
        Ok(resp) if resp.status().is_success() => {
            let body = resp.json::<serde_json::Value>().await.unwrap_or_default();
            let status = body
                .get("status")
                .and_then(|v| v.as_str())
                .unwrap_or("ok")
                .to_string();
            let version = body
                .get("version")
                .and_then(|v| v.as_str())
                .map(str::to_string);
            let device = body
                .get("runtime")
                .and_then(|r| r.get("device"))
                .and_then(|v| v.as_str())
                .map(str::to_string);
            MinerUHealthStatus {
                reachable: true,
                status,
                version,
                device,
                endpoint: url,
            }
        }
        Ok(resp) => MinerUHealthStatus {
            reachable: false,
            status: format!("HTTP {}", resp.status().as_u16()),
            version: None,
            device: None,
            endpoint: url,
        },
        Err(err) => MinerUHealthStatus {
            reachable: false,
            status: err.to_string(),
            version: None,
            device: None,
            endpoint: url,
        },
    }
}

/// List PDF/image tiers advertised by a MinerU server without holding `MinerUManager`.
pub async fn list_mineru_tiers_endpoint(http: &HttpClient, base_url: &str) -> Vec<String> {
    let url = format!("{}/tiers", base_url.trim_end_matches('/'));
    let Ok(req) = http.request(reqwest::Method::GET, &url) else {
        return Vec::new();
    };
    let Ok(resp) = req.timeout(Duration::from_secs(3)).send().await else {
        return Vec::new();
    };
    if !resp.status().is_success() {
        return Vec::new();
    }
    let body = resp.json::<serde_json::Value>().await.unwrap_or_default();
    body.get("data")
        .and_then(|v| v.as_array())
        .map(|items| {
            items
                .iter()
                .filter_map(|item| {
                    item.get("id")
                        .and_then(|id| id.as_str())
                        .map(str::to_string)
                })
                .collect::<Vec<_>>()
        })
        .unwrap_or_default()
}

fn format_health_timeout_error(status: &MinerUHealthStatus, tail: &[String]) -> MinerUError {
    let stderr_note = if tail.is_empty() {
        String::new()
    } else {
        format!("；stderr 尾部：{}", tail.join(" | "))
    };
    MinerUError::HealthTimeout(format!(
        "{}（最后状态：{}{}）",
        status.endpoint, status.status, stderr_note
    ))
}

fn append_stderr_tail_if_missing(reason: &mut String, tail: &[String]) {
    if !reason.contains("stderr 尾部") && !tail.is_empty() {
        reason.push_str(&format!("；stderr 尾部：{}", tail.join(" | ")));
    }
}

/// Wait for `mineru-api` to report healthy without holding the `MinerUManager` mutex
/// across HTTP probes or sleep intervals. Reacts immediately to `cancel` and detects
/// early subprocess crashes via [`MinerUManager::check_exited`].
pub async fn wait_mineru_ready_unlocked(
    manager: &tokio::sync::Mutex<MinerUManager>,
    http: &HttpClient,
    base_url: &str,
    timeout: Duration,
    cancel: CancellationToken,
) -> Result<MinerUHealthStatus, MinerUError> {
    let deadline = Instant::now() + timeout;
    loop {
        if cancel.is_cancelled() {
            return Err(MinerUError::Canceled);
        }

        let status = tokio::select! {
            _ = cancel.cancelled() => return Err(MinerUError::Canceled),
            s = check_mineru_health_endpoint(http, base_url) => s,
        };
        if status.reachable && status.status == "ok" {
            return Ok(status);
        }

        let exited = { manager.lock().await.check_exited() };
        if let Some(mut reason) = exited {
            if !reason.contains("stderr 尾部") {
                tokio::time::sleep(Duration::from_millis(40)).await;
                let tail = manager.lock().await.last_stderr_tail();
                append_stderr_tail_if_missing(&mut reason, &tail);
            }
            return Err(MinerUError::Spawn(reason));
        }

        if Instant::now() >= deadline {
            let tail = manager.lock().await.last_stderr_tail();
            return Err(format_health_timeout_error(&status, &tail));
        }

        tokio::select! {
            _ = cancel.cancelled() => return Err(MinerUError::Canceled),
            _ = tokio::time::sleep(Duration::from_millis(200)) => {}
        }
    }
}

/// Live managed `mineru-api` subprocess handle.
pub struct MinerUManager {
    config: MinerULaunchConfig,
    child: Option<Child>,
    stderr_tail: std::sync::Arc<std::sync::Mutex<std::collections::VecDeque<String>>>,
}

const MAX_STDERR_TAIL_LINES: usize = 64;
const MAX_STDERR_LINE_BYTES: usize = 512;
/// Compact SIGTERM grace window so full `stop()` + listener reclaim stays well under 1.2s
/// (inside the 2s application SIGTERM exit budget).
const GRACEFUL_STOP_TIMEOUT: Duration = Duration::from_millis(800);

impl MinerUManager {
    pub fn new(config: MinerULaunchConfig) -> Self {
        Self {
            config,
            child: None,
            stderr_tail: std::sync::Arc::new(std::sync::Mutex::new(
                std::collections::VecDeque::new(),
            )),
        }
    }

    pub fn config(&self) -> &MinerULaunchConfig {
        &self.config
    }

    /// Replace launch parameters used by the next `start()`. A running process keeps
    /// its current flags until it is stopped and started again.
    pub fn set_config(&mut self, config: MinerULaunchConfig) {
        self.config = config;
    }

    pub fn last_stderr_tail(&self) -> Vec<String> {
        self.stderr_tail
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .cloned()
            .collect()
    }

    pub fn is_running(&mut self) -> bool {
        match self.child.as_mut() {
            Some(c) => matches!(c.try_wait(), Ok(None)),
            None => false,
        }
    }

    /// Non-blocking check for unexpected early subprocess termination.
    /// Returns `Some(reason)` when the spawned child has exited, clearing the handle.
    pub fn check_exited(&mut self) -> Option<String> {
        let child = self.child.as_mut()?;
        match child.try_wait() {
            Ok(Some(status)) => {
                self.child = None;
                let tail = self.last_stderr_tail();
                if tail.is_empty() {
                    Some(format!("进程已提前退出（{status}）"))
                } else {
                    Some(format!(
                        "进程已提前退出（{status}）；stderr 尾部：{}",
                        tail.join(" | ")
                    ))
                }
            }
            Ok(None) => None,
            Err(err) => {
                self.child = None;
                Some(format!("检查子进程状态失败: {err}"))
            }
        }
    }

    pub fn start(&mut self) -> Result<(), MinerUError> {
        if self.is_running() {
            return Ok(());
        }
        // Folio may have launched before MinerU 4.5.6 was installed, or an older
        // `< 4.5.0` binary may still exist on disk after upgrading into `~/mineru-venv`.
        if should_reresolve_mineru_binary(&self.config.binary_path) {
            let explicit = std::env::var("MINERU_API_BIN")
                .ok()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .map(PathBuf::from);
            let dirs = mineru_candidate_dirs();
            self.config.binary_path =
                resolve_upgraded_binary_in(&self.config.binary_path, explicit.as_deref(), &dirs);
        }
        self.stderr_tail
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        prepare_mineru_runtime(&self.config)?;
        // A previous Folio process can leave mineru-api behind. Health may still
        // answer while the worker pipe is broken, so replace any unowned listener.
        reclaim_mineru_listener(self.config.port)?;
        let mut cmd = Command::new(&self.config.binary_path);
        for var in &self.config.proxy_env.remove_vars {
            cmd.env_remove(var);
        }
        if self.config.offline_lock {
            for var in crate::core::http::PROXY_ENV_VARS {
                cmd.env_remove(var);
            }
        }
        cmd.args(build_mineru_api_args(&self.config))
            .envs(build_mineru_env(&self.config))
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        #[cfg(unix)]
        cmd.process_group(0);
        let mut child = cmd.spawn().map_err(|e| {
            MinerUError::Spawn(format!("{}: {e}", self.config.binary_path.display()))
        })?;
        if let Some(stderr) = child.stderr.take() {
            let tail = std::sync::Arc::clone(&self.stderr_tail);
            tokio::spawn(async move {
                use tokio::io::{AsyncBufReadExt, BufReader};
                let mut lines = BufReader::new(stderr).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    let sanitized = crate::core::http::redact_proxy_credentials(&line);
                    let truncated = if sanitized.len() > MAX_STDERR_LINE_BYTES {
                        let mut s: String = sanitized.chars().take(MAX_STDERR_LINE_BYTES).collect();
                        s.push('…');
                        s
                    } else {
                        sanitized
                    };
                    let mut guard = tail.lock().unwrap_or_else(|e| e.into_inner());
                    if guard.len() >= MAX_STDERR_TAIL_LINES {
                        guard.pop_front();
                    }
                    guard.push_back(truncated);
                }
            });
        }
        self.child = Some(child);
        Ok(())
    }

    /// List PDF/image tiers advertised by the running MinerU server.
    pub async fn list_tiers(&self, http: &HttpClient) -> Vec<String> {
        list_mineru_tiers_endpoint(http, &self.config.base_url()).await
    }

    /// Check MinerU 4.5 health endpoint (`/v1/health`).
    pub async fn check_health(&self, http: &HttpClient) -> MinerUHealthStatus {
        check_mineru_health_endpoint(http, &self.config.base_url()).await
    }

    pub async fn wait_ready(
        &mut self,
        http: &HttpClient,
        timeout: Duration,
    ) -> Result<MinerUHealthStatus, MinerUError> {
        self.wait_ready_cancellable(http, timeout, CancellationToken::new())
            .await
    }

    pub async fn wait_ready_cancellable(
        &mut self,
        http: &HttpClient,
        timeout: Duration,
        cancel: CancellationToken,
    ) -> Result<MinerUHealthStatus, MinerUError> {
        let deadline = Instant::now() + timeout;
        let base_url = self.config.base_url();
        loop {
            if cancel.is_cancelled() {
                return Err(MinerUError::Canceled);
            }
            let status = tokio::select! {
                _ = cancel.cancelled() => return Err(MinerUError::Canceled),
                s = check_mineru_health_endpoint(http, &base_url) => s,
            };
            if status.reachable && status.status == "ok" {
                return Ok(status);
            }
            if let Some(mut reason) = self.check_exited() {
                if !reason.contains("stderr 尾部") {
                    tokio::time::sleep(Duration::from_millis(40)).await;
                    let tail = self.last_stderr_tail();
                    append_stderr_tail_if_missing(&mut reason, &tail);
                }
                return Err(MinerUError::Spawn(reason));
            }
            if Instant::now() >= deadline {
                let tail = self.last_stderr_tail();
                return Err(format_health_timeout_error(&status, &tail));
            }
            tokio::select! {
                _ = cancel.cancelled() => return Err(MinerUError::Canceled),
                _ = tokio::time::sleep(Duration::from_millis(200)) => {}
            }
        }
    }

    pub async fn stop(&mut self) {
        if let Some(mut child) = self.child.take() {
            #[cfg(unix)]
            {
                let pid = child.id();
                if let Some(pgid) = pid {
                    signal_process_group(pgid, "-TERM");
                }
                let waited = tokio::time::timeout(GRACEFUL_STOP_TIMEOUT, child.wait()).await;
                if waited.is_err() {
                    if let Some(pgid) = pid {
                        signal_process_group(pgid, "-KILL");
                    }
                    let _ = child.kill().await;
                    let _ = tokio::time::timeout(Duration::from_millis(300), child.wait()).await;
                } else if let Some(pgid) = pid {
                    signal_process_group(pgid, "-KILL");
                }
            }
            #[cfg(not(unix))]
            {
                let _ = child.kill().await;
                let _ = child.wait().await;
            }
        }
        let port = self.config.port;
        let _ = tokio::task::spawn_blocking(move || reclaim_mineru_listener(port)).await;
    }
}

impl Drop for MinerUManager {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.take() {
            #[cfg(unix)]
            if let Some(pgid) = child.id() {
                signal_process_group(pgid, "-KILL");
            }
            let _ = child.start_kill();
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

fn process_command_line(pid: u32) -> String {
    let ps_bin = if Path::new("/bin/ps").is_file() {
        "/bin/ps"
    } else {
        "ps"
    };
    std::process::Command::new(ps_bin)
        .args(["-p", &pid.to_string(), "-o", "command="])
        .output()
        .ok()
        .map(|out| String::from_utf8_lossy(&out.stdout).trim().to_string())
        .unwrap_or_default()
}

#[cfg(unix)]
fn process_pgid(pid: u32) -> Option<u32> {
    let ps_bin = if Path::new("/bin/ps").is_file() {
        "/bin/ps"
    } else {
        "ps"
    };
    std::process::Command::new(ps_bin)
        .args(["-p", &pid.to_string(), "-o", "pgid="])
        .output()
        .ok()
        .and_then(|out| {
            String::from_utf8_lossy(&out.stdout)
                .trim()
                .parse::<u32>()
                .ok()
        })
}

fn mineru_listener_pids(port: u16) -> Vec<u32> {
    let lsof_bin = if Path::new("/usr/sbin/lsof").is_file() {
        "/usr/sbin/lsof"
    } else {
        "lsof"
    };
    let spec = format!("-iTCP:{port}");
    let Ok(output) = std::process::Command::new(lsof_bin)
        .args(["-nP", &spec, "-sTCP:LISTEN", "-t"])
        .output()
    else {
        return Vec::new();
    };
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter_map(|line| line.trim().parse::<u32>().ok())
        .filter(|pid| process_command_line(*pid).contains("mineru-api"))
        .collect()
}

fn signal_listener(pid: u32, signal: &str) {
    #[cfg(unix)]
    {
        if process_pgid(pid) == Some(pid) && pid != std::process::id() {
            signal_process_group(pid, signal);
            return;
        }
    }
    let kill_bin = if Path::new("/bin/kill").is_file() {
        "/bin/kill"
    } else {
        "kill"
    };
    let _ = std::process::Command::new(kill_bin)
        .args([signal, "--", &pid.to_string()])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

/// Stop a leftover `mineru-api` that is listening on `port` but is not this process's child.
pub fn reclaim_mineru_listener(port: u16) -> Result<(), MinerUError> {
    let pids = mineru_listener_pids(port);
    if pids.is_empty() {
        return Ok(());
    }
    for pid in &pids {
        signal_listener(*pid, "-TERM");
    }
    let deadline = Instant::now() + GRACEFUL_STOP_TIMEOUT;
    while Instant::now() < deadline {
        if mineru_listener_pids(port).is_empty() {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    for pid in mineru_listener_pids(port) {
        signal_listener(pid, "-KILL");
    }
    std::thread::sleep(Duration::from_millis(100));
    if mineru_listener_pids(port).is_empty() {
        Ok(())
    } else {
        Err(MinerUError::Spawn(format!(
            "端口 {port} 上仍有未退出的 mineru-api"
        )))
    }
}

/// Point MinerU at Folio's model directory and reuse packs already downloaded by MinerU.
///
/// When `cfg.offline_lock` is enabled, refuses any non-loopback `vlm_server_url` so the
/// local `mineru-api` subprocess cannot escape strict offline mode.
pub fn prepare_mineru_runtime(cfg: &MinerULaunchConfig) -> Result<(), MinerUError> {
    if cfg.offline_lock {
        if let Some(raw_url) = cfg
            .vlm_server_url
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let parsed = url::Url::parse(raw_url).map_err(HttpError::from)?;
            check_outbound_allowed(&parsed, true)?;
        }
    }
    std::fs::create_dir_all(&cfg.mineru_home)?;
    std::fs::create_dir_all(&cfg.model_dir)?;
    sync_mineru_packs(&mineru_models_dir(), &cfg.model_dir)?;
    write_mineru_model_config(cfg)?;
    Ok(())
}

fn write_mineru_model_config(cfg: &MinerULaunchConfig) -> Result<(), MinerUError> {
    let source = match cfg.effective_model_source() {
        ModelSource::Modelscope => "modelscope",
        ModelSource::Local => "local",
        ModelSource::Huggingface | ModelSource::HfMirror => "huggingface",
    };
    let base_dir = cfg
        .model_dir
        .display()
        .to_string()
        .replace('\\', "\\\\")
        .replace('"', "\\\"");
    let body = format!(
        "model:\n  base_dir: \"{base_dir}\"\n  source: {source}\n  small_backend: {}\n  vlm:\n    engine: {}\n",
        cfg.small_backend.as_mineru_value(),
        cfg.vlm_engine.as_mineru_value(),
    );
    std::fs::write(cfg.mineru_home.join("config.yaml"), body)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mineru_api_args_use_mineru_api_contract_and_env_matches_m1_pro_16gb() {
        let mut cfg = MinerULaunchConfig::default_m1_pro_16gb(
            PathBuf::from("/Users/test/Library/Application Support/Folio/mineru"),
            "folio-local-key".into(),
        );
        cfg.model_source = ModelSource::HfMirror;
        cfg.p_cores = 8; // must clamp to 6
        cfg.vlm_server_url = Some("http://127.0.0.1:30000/v1".into());

        let args = build_mineru_api_args(&cfg);
        assert!(args.contains(&"--host".into()));
        assert!(args.contains(&"127.0.0.1".into()));
        assert!(args.contains(&"--port".into()));
        assert!(args.contains(&"8000".into()));
        assert!(args.contains(&"--tier".into()));
        assert!(args.contains(&"standard".into()));
        assert!(!args.contains(&"auto".into()));
        assert!(args.contains(&"--concurrency".into()));
        assert!(args.contains(&"1".into()));
        assert!(args.contains(&"--preload-models".into()));
        assert!(args.contains(&"--api-key".into()));
        assert!(args.contains(&"folio-local-key".into()));
        assert!(args.contains(&"--vlm-server-url".into()));
        assert!(!args.contains(&"server".into()));
        assert!(!args.contains(&"start".into()));

        let env = build_mineru_env(&cfg);
        assert_eq!(
            env.get("MINERU_TELEMETRY_DISABLED").map(String::as_str),
            Some("1")
        );
        assert_eq!(
            env.get("MINERU_PROCESSING_WINDOW_SIZE").map(String::as_str),
            Some("16")
        );
        assert_eq!(
            env.get("MINERU_MAX_CONCURRENT_WINDOWS").map(String::as_str),
            Some("1")
        );
        assert_eq!(
            env.get("MINERU_PDF_RENDER_THREADS").map(String::as_str),
            Some("6")
        );
        assert_eq!(
            env.get("MINERU_CPU_NUM_THREADS").map(String::as_str),
            Some("4")
        );
        assert_eq!(
            env.get("MINERU_PDF_RENDER_DPI").map(String::as_str),
            Some("168")
        );
        assert_eq!(
            env.get("MINERU_PDF_AUTO_UPSCALE").map(String::as_str),
            Some("1")
        );
        assert_eq!(
            env.get("PYTORCH_MPS_HIGH_WATERMARK_RATIO")
                .map(String::as_str),
            Some("0.7")
        );
        assert_eq!(
            env.get("PYTORCH_MPS_LOW_WATERMARK_RATIO")
                .map(String::as_str),
            Some("0.6")
        );
        assert_eq!(
            env.get("PYTORCH_ENABLE_MPS_FALLBACK").map(String::as_str),
            Some("1")
        );
        assert_eq!(
            env.get("HF_ENDPOINT").map(String::as_str),
            Some("https://hf-mirror.com")
        );
        assert_eq!(env.get("HF_HUB_DISABLE_XET").map(String::as_str), Some("1"));
    }

    #[test]
    fn prepare_mineru_runtime_points_models_at_folio_dir_and_onnx_backend() {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/test_tmp")
            .join(format!("mineru_runtime_{}", uuid::Uuid::new_v4()));
        let mineru_home = root.join("mineru");
        let model_dir = root.join("models");
        let mut cfg = MinerULaunchConfig::default_m1_pro_16gb(mineru_home.clone(), String::new());
        cfg.model_dir = model_dir.clone();
        prepare_mineru_runtime(&cfg).unwrap();
        let yaml = std::fs::read_to_string(mineru_home.join("config.yaml")).unwrap();
        assert!(yaml.contains("small_backend: onnx"));
        assert!(yaml.contains("engine: llama-cpp"));
        assert!(yaml.contains("source: huggingface"));
        assert!(yaml.contains(&model_dir.display().to_string()));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn mineru_manager_captures_stderr_tail_on_crash() {
        let mut cfg = MinerULaunchConfig::default_m1_pro_16gb(PathBuf::from("/tmp"), String::new());
        cfg.binary_path = PathBuf::from("/bin/sh");
        // Use a tiny shell script to emit stderr lines and exit immediately.
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/test_tmp")
            .join(format!("mineru_stderr_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let script = root.join("fake_mineru.sh");
        std::fs::write(
            &script,
            "#!/bin/sh\necho 'missing model weights' >&2\nexit 1\n",
        )
        .unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        cfg.binary_path = script;

        let mut mgr = MinerUManager::new(cfg);
        mgr.start().unwrap();
        let mut captured = false;
        for _ in 0..20 {
            if mgr
                .last_stderr_tail()
                .iter()
                .any(|l| l.contains("missing model weights"))
            {
                captured = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert!(captured, "stderr tail did not capture mineru crash output");
        mgr.stop().await;
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn offline_lock_forces_local_source_and_hf_hub_offline() {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/test_tmp")
            .join(format!("mineru_offline_{}", uuid::Uuid::new_v4()));
        let mineru_home = root.join("mineru");
        let model_dir = root.join("models");
        let mut cfg = MinerULaunchConfig::default_m1_pro_16gb(mineru_home.clone(), String::new());
        cfg.model_dir = model_dir.clone();
        cfg.model_source = ModelSource::HfMirror;
        cfg.offline_lock = true;

        // Place a complete GGUF pack under model_dir and verify prepare_mineru_runtime
        // emits MinerU 4.5.6's v1 `.mineru_complete` manifest for `source: local`.
        let gguf =
            crate::providers::model_hub::find_model_entry("MinerU2.5-Pro-2605-1.2B-GGUF").unwrap();
        let gguf_dir = model_dir.join(&gguf.id);
        std::fs::create_dir_all(&gguf_dir).unwrap();
        for spec in &gguf.default_files {
            let f = std::fs::File::create(gguf_dir.join(&spec.filename)).unwrap();
            f.set_len(spec.size_bytes.unwrap()).unwrap();
        }

        let env = build_mineru_env(&cfg);
        assert_eq!(
            env.get("MINERU_MODEL_SOURCE").map(String::as_str),
            Some("local")
        );
        assert_eq!(env.get("HF_HUB_OFFLINE").map(String::as_str), Some("1"));
        assert!(!env.contains_key("HF_ENDPOINT"));

        prepare_mineru_runtime(&cfg).unwrap();
        let yaml = std::fs::read_to_string(mineru_home.join("config.yaml")).unwrap();
        assert!(yaml.contains("source: local"), "{yaml}");
        let marker = gguf_dir.join(crate::providers::model_hub::MINERU_COMPLETE_MARKER);
        assert!(
            marker.is_file(),
            "expected .mineru_complete under GGUF pack"
        );
        let parsed: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&marker).unwrap()).unwrap();
        assert_eq!(parsed["version"], 1);
        assert_eq!(parsed["files"].as_object().unwrap().len(), 2);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn offline_lock_blocks_non_loopback_vlm_server_url_and_allows_loopback() {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/test_tmp")
            .join(format!("mineru_vlm_offline_{}", uuid::Uuid::new_v4()));
        let mineru_home = root.join("mineru");
        let model_dir = root.join("models");

        let mut cfg = MinerULaunchConfig::default_m1_pro_16gb(mineru_home.clone(), String::new());
        cfg.model_dir = model_dir.clone();
        cfg.offline_lock = true;
        cfg.vlm_server_url = Some("https://remote-vlm.example.com/v1".into());

        // Non-loopback VLM URL must never be passed in CLI args when offline_lock is true.
        let args = build_mineru_api_args(&cfg);
        assert!(!args.contains(&"--vlm-server-url".into()));
        assert!(!args.iter().any(|a| a.contains("remote-vlm.example.com")));

        // prepare_mineru_runtime must fail with BlockedByOfflineLock and not write config.yaml.
        let err = prepare_mineru_runtime(&cfg).unwrap_err();
        assert!(
            matches!(
                err,
                MinerUError::Http(HttpError::BlockedByOfflineLock { .. })
            ),
            "expected BlockedByOfflineLock, got {err:?}"
        );
        assert!(!mineru_home.join("config.yaml").exists());

        // Malformed URL under offline_lock is also rejected.
        cfg.vlm_server_url = Some("not a valid url".into());
        assert!(!build_mineru_api_args(&cfg).contains(&"--vlm-server-url".into()));
        assert!(matches!(
            prepare_mineru_runtime(&cfg),
            Err(MinerUError::Http(HttpError::InvalidUrl(_)))
        ));

        // Loopback URL under offline_lock is permitted.
        cfg.vlm_server_url = Some("http://127.0.0.1:30000/v1".into());
        let ok_args = build_mineru_api_args(&cfg);
        assert!(ok_args.contains(&"--vlm-server-url".into()));
        assert!(ok_args.contains(&"http://127.0.0.1:30000/v1".into()));
        prepare_mineru_runtime(&cfg).unwrap();
        let yaml = std::fs::read_to_string(mineru_home.join("config.yaml")).unwrap();
        assert!(yaml.contains("source: local"));
        assert!(!yaml.contains("remote-vlm.example.com"));

        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn resolve_mineru_api_binary_prefers_supported_version_and_follows_symlinks_and_shebang() {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/test_tmp")
            .join(format!("mineru_resolve_{}", uuid::Uuid::new_v4()));
        let old_venv = root.join("old_conda");
        let new_venv = root.join("mineru-venv");
        let local_bin = root.join("local_bin");
        let shim_bin = root.join("shim_bin");

        let make_fake_venv = |venv: &Path, version: &str| {
            let bin_dir = venv.join("bin");
            let dist = venv
                .join("lib/python3.12/site-packages")
                .join(format!("mineru-{version}.dist-info"));
            std::fs::create_dir_all(&bin_dir).unwrap();
            std::fs::create_dir_all(&dist).unwrap();
            std::fs::write(
                dist.join("METADATA"),
                format!("Name: mineru\nVersion: {version}\n"),
            )
            .unwrap();
            let api = bin_dir.join("mineru-api");
            std::fs::write(&api, format!("#!{}/python3.12\n", bin_dir.display())).unwrap();
            api
        };

        let old_api = make_fake_venv(&old_venv, "4.0.12");
        let new_api = make_fake_venv(&new_venv, "4.5.6");

        // Old binary appears before new binary in candidate dirs -> must pick >= 4.5.0.
        let picked =
            resolve_mineru_api_binary_in(None, &[old_venv.join("bin"), new_venv.join("bin")]);
        assert_eq!(picked, new_api);

        // Only old binary exists -> falls back to first existing so UI can explain why it's unsupported.
        let fallback = resolve_mineru_api_binary_in(None, &[old_venv.join("bin")]);
        assert_eq!(fallback, old_api);

        // Symlinked binary in ~/.local/bin -> canonicalize finds 4.5.6.
        std::fs::create_dir_all(&local_bin).unwrap();
        let symlink_api = local_bin.join("mineru-api");
        std::os::unix::fs::symlink(&new_api, &symlink_api).unwrap();
        assert_eq!(mineru_version_near(&symlink_api).as_deref(), Some("4.5.6"));

        // Non-symlink wrapper script with shebang pointing into new_venv -> shebang fallback finds 4.5.6.
        std::fs::create_dir_all(&shim_bin).unwrap();
        let shim_api = shim_bin.join("mineru-api");
        std::fs::write(
            &shim_api,
            format!("#!{}/bin/python3.12\n", new_venv.display()),
        )
        .unwrap();
        assert_eq!(mineru_version_near(&shim_api).as_deref(), Some("4.5.6"));

        // S1: stale `< 4.5.0` binary still present on disk re-resolves to `4.5.6`.
        assert!(should_reresolve_mineru_binary(&old_api));
        assert!(!should_reresolve_mineru_binary(&new_api));
        let upgraded = resolve_upgraded_binary_in(
            &old_api,
            None,
            &[old_venv.join("bin"), new_venv.join("bin")],
        );
        assert_eq!(upgraded, new_api);

        // Version gate checks
        assert!(!mineru_version_supported(None));
        assert!(!mineru_version_supported(Some("4.0.12")));
        assert!(!mineru_version_supported(Some("4.4.9")));
        assert!(mineru_version_supported(Some("4.5.0")));
        assert!(mineru_version_supported(Some("4.5.6")));
        assert!(mineru_version_supported(Some("4.5.7.post1")));
        assert!(mineru_version_supported(Some("5.0.0")));

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn effective_mineru_tier_ceiling_handles_small_only_offline_and_external_vlm() {
        // SmallOnly without VLM -> caps to Basic when small models exist, Flash otherwise.
        assert_eq!(
            effective_mineru_tier_ceiling(
                ParseTier::Standard,
                ParseTier::Standard,
                MinerUPackChoice::SmallOnly,
                false,
                true,
                false,
                false,
            ),
            ParseTier::Basic
        );
        assert_eq!(
            effective_mineru_tier_ceiling(
                ParseTier::Standard,
                ParseTier::Standard,
                MinerUPackChoice::SmallOnly,
                false,
                false,
                false,
                false,
            ),
            ParseTier::Flash
        );
        // Flash stays Flash (never unexpectedly promoted).
        assert_eq!(
            effective_mineru_tier_ceiling(
                ParseTier::Flash,
                ParseTier::Flash,
                MinerUPackChoice::SmallOnly,
                false,
                true,
                false,
                false,
            ),
            ParseTier::Flash
        );
        // Offline lock + missing local VLM (even with Recommended) -> caps to Basic.
        assert_eq!(
            effective_mineru_tier_ceiling(
                ParseTier::Standard,
                ParseTier::Standard,
                MinerUPackChoice::Recommended,
                false,
                true,
                false,
                true,
            ),
            ParseTier::Basic
        );
        // External loopback VLM URL overrides missing local VLM even under offline_lock / SmallOnly.
        assert_eq!(
            effective_mineru_tier_ceiling(
                ParseTier::Basic,
                ParseTier::Standard,
                MinerUPackChoice::SmallOnly,
                false,
                true,
                true,
                true,
            ),
            ParseTier::Standard
        );
        // Online Recommended without VLM yet keeps Standard ceiling.
        assert_eq!(
            effective_mineru_tier_ceiling(
                ParseTier::Basic,
                ParseTier::Standard,
                MinerUPackChoice::Recommended,
                false,
                true,
                false,
                false,
            ),
            ParseTier::Standard
        );
        // Installed local VLM allows Standard/Advanced even offline.
        assert_eq!(
            effective_mineru_tier_ceiling(
                ParseTier::Basic,
                ParseTier::Advanced,
                MinerUPackChoice::Recommended,
                true,
                true,
                false,
                true,
            ),
            ParseTier::Advanced
        );
    }

    #[tokio::test]
    async fn lock_free_health_and_tiers_endpoints_parse_mineru_responses() {
        use std::sync::atomic::AtomicBool;
        use std::sync::Arc;
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            for _ in 0..2 {
                let (mut sock, _) = listener.accept().await.unwrap();
                let mut buf = [0u8; 2048];
                let n = sock.read(&mut buf).await.unwrap();
                let req = String::from_utf8_lossy(&buf[..n]);
                let body = if req.starts_with("GET /v1/health ") {
                    r#"{"status":"ok","version":"4.5.6","runtime":{"device":"mps"}}"#
                } else {
                    r#"{"data":[{"id":"flash"},{"id":"basic"},{"id":"standard"}]}"#
                };
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                sock.write_all(resp.as_bytes()).await.unwrap();
            }
        });

        let http = HttpClient::new(Arc::new(AtomicBool::new(true))).unwrap();
        let base_url = format!("http://{addr}/v1");
        let health = check_mineru_health_endpoint(&http, &base_url).await;
        assert!(health.reachable);
        assert_eq!(health.status, "ok");
        assert_eq!(health.version.as_deref(), Some("4.5.6"));
        assert_eq!(health.device.as_deref(), Some("mps"));

        let tiers = list_mineru_tiers_endpoint(&http, &base_url).await;
        assert_eq!(tiers, vec!["flash", "basic", "standard"]);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn wait_ready_exits_early_on_crash_and_unlocked_wait_is_cancellable_and_non_blocking() {
        use std::os::unix::fs::PermissionsExt;
        use std::sync::atomic::AtomicBool;
        use std::sync::Arc;
        use tokio::net::TcpListener;

        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/test_tmp")
            .join(format!("mineru_wait_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();

        // Pick an ephemeral unused port so health probes fail fast.
        let dead_port = {
            let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
            l.local_addr().unwrap().port()
        };
        let http = HttpClient::new(Arc::new(AtomicBool::new(false))).unwrap();

        // 1. S2: immediate subprocess crash returns `Spawn` with stderr in << 10s timeout.
        let crash_script = root.join("crash.sh");
        std::fs::write(
            &crash_script,
            "#!/bin/sh\necho 'fatal boom in mineru' >&2\nexit 1\n",
        )
        .unwrap();
        std::fs::set_permissions(&crash_script, std::fs::Permissions::from_mode(0o755)).unwrap();

        let mut cfg = MinerULaunchConfig::default_m1_pro_16gb(root.join("home1"), String::new());
        cfg.model_dir = root.join("models1");
        cfg.port = dead_port;
        cfg.binary_path = crash_script;
        let mut mgr = MinerUManager::new(cfg);
        mgr.start().unwrap();
        let started = Instant::now();
        let err = mgr
            .wait_ready(&http, Duration::from_secs(10))
            .await
            .unwrap_err();
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "wait_ready should detect early exit immediately, took {:?}",
            started.elapsed()
        );
        assert!(
            matches!(err, MinerUError::Spawn(ref msg) if msg.contains("fatal boom in mineru")),
            "expected Spawn with stderr tail, got {err:?}"
        );

        // 2. B2 + B5: slow-starting child with grandchild; unlocked wait does NOT block
        //    manager mutex, cancels cleanly, and `stop()` terminates grandchild process group.
        let slow_script = root.join("slow_with_child.sh");
        let child_pid_file = root.join("grandchild.pid");
        std::fs::write(
            &slow_script,
            format!(
                "#!/bin/sh\nsleep 30 &\necho $! > '{}'\nwait\n",
                child_pid_file.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&slow_script, std::fs::Permissions::from_mode(0o755)).unwrap();

        let mut slow_cfg =
            MinerULaunchConfig::default_m1_pro_16gb(root.join("home2"), String::new());
        slow_cfg.model_dir = root.join("models2");
        slow_cfg.port = dead_port;
        slow_cfg.binary_path = slow_script;
        let base_url = slow_cfg.base_url();

        let shared_mgr = Arc::new(tokio::sync::Mutex::new(MinerUManager::new(slow_cfg)));
        shared_mgr.lock().await.start().unwrap();

        let cancel = CancellationToken::new();
        let mgr_bg = Arc::clone(&shared_mgr);
        let http_bg = http.clone();
        let cancel_bg = cancel.clone();
        let wait_task = tokio::spawn(async move {
            wait_mineru_ready_unlocked(
                &mgr_bg,
                &http_bg,
                &base_url,
                Duration::from_secs(30),
                cancel_bg,
            )
            .await
        });

        // Wait until grandchild pid file is written, then verify mutex is immediately acquirable.
        let mut grandchild_pid: Option<u32> = None;
        for _ in 0..30 {
            if let Ok(raw) = std::fs::read_to_string(&child_pid_file) {
                if let Ok(pid) = raw.trim().parse::<u32>() {
                    grandchild_pid = Some(pid);
                    break;
                }
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        let grandchild_pid = grandchild_pid.expect("grandchild pid should be recorded");

        let lock_start = Instant::now();
        {
            let _guard = shared_mgr.lock().await;
        }
        assert!(
            lock_start.elapsed() < Duration::from_millis(150),
            "manager mutex was blocked during wait_mineru_ready_unlocked"
        );

        cancel.cancel();
        let wait_res = wait_task.await.unwrap();
        assert!(matches!(wait_res, Err(MinerUError::Canceled)));

        let stop_start = Instant::now();
        shared_mgr.lock().await.stop().await;
        assert!(
            stop_start.elapsed() < Duration::from_secs(2),
            "stop() exceeded 2s budget: {:?}",
            stop_start.elapsed()
        );
        // Verify grandchild in the process group was also terminated.
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(
            process_command_line(grandchild_pid).is_empty(),
            "grandchild pid {grandchild_pid} survived process-group stop()"
        );

        let _ = std::fs::remove_dir_all(&root);
    }
}

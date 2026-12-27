use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use thiserror::Error;
use tokio::process::{Child, Command};

use crate::core::engine_config::{MinerUSmallBackend, MinerUTierCeiling, MinerUVlmEngine};
use crate::core::http::{check_outbound_allowed, is_loopback_or_unix_url, HttpClient, HttpError};
use crate::core::types::{ModelSource, ParseTier};
use crate::providers::model_hub::{
    default_folio_model_dir, ensure_mineru_complete_manifests, mineru_models_dir, mirror_env_vars,
    sync_mineru_packs,
};

#[derive(Debug, Error)]
pub enum MinerUError {
    #[error("MinerU 服务启动失败: {0}")]
    Spawn(String),
    #[error("MinerU 健康检查超时: {0}")]
    HealthTimeout(String),
    #[error("蓝绿环境切换失败（已回滚至上一版本）: {0}")]
    BlueGreenSwapFailed(String),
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
    let parse_leading_u32 = |part: &str| -> Option<u32> {
        let digits: String = part.chars().take_while(|c| c.is_ascii_digit()).collect();
        if digits.is_empty() {
            None
        } else {
            digits.parse::<u32>().ok()
        }
    };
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
    }

    env
}

/// Configuration for the companion `llama.cpp` VLM server.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LlamaCppVlmConfig {
    pub model_path: PathBuf,
    pub mmproj_path: PathBuf,
    pub port: u16,
    pub n_gpu_layers: i32,
    /// Explicitly defaults to `2` on 16GB M1 Pro (overriding MinerU's upstream default `4`).
    pub parallel: u32,
}

impl LlamaCppVlmConfig {
    pub fn default_m1_pro_16gb(model_path: PathBuf, mmproj_path: PathBuf) -> Self {
        Self {
            model_path,
            mmproj_path,
            port: 30000,
            n_gpu_layers: 99,
            parallel: 2,
        }
    }
}

/// Build `llama-server` CLI args overriding upstream `--parallel 4` to `--parallel 2`.
pub fn build_llama_vlm_args(cfg: &LlamaCppVlmConfig) -> Vec<String> {
    vec![
        "--host".into(),
        "127.0.0.1".into(),
        "--port".into(),
        cfg.port.to_string(),
        "-m".into(),
        cfg.model_path.display().to_string(),
        "--mmproj".into(),
        cfg.mmproj_path.display().to_string(),
        "-ngl".into(),
        cfg.n_gpu_layers.to_string(),
        "--parallel".into(),
        cfg.parallel.max(1).to_string(),
        "--no-kv-unified".into(),
        "--cache-ram".into(),
        "0".into(),
        "--grammar".into(),
        "root ::= .*".into(),
        "--special".into(),
    ]
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EnvSlot {
    Blue,
    Green,
}

impl EnvSlot {
    pub fn dir_name(self) -> &'static str {
        match self {
            Self::Blue => "env_blue",
            Self::Green => "env_green",
        }
    }

    pub fn other(self) -> Self {
        match self {
            Self::Blue => Self::Green,
            Self::Green => Self::Blue,
        }
    }
}

/// Atomic blue-green external `uv.lock` venv manager.
///
/// Never overwrites the live environment in-place: stages upgrades into the inactive
/// slot (`env_blue` / `env_green`), runs a health-check probe, atomically swaps the
/// `current` symlink, and retains the previous slot for instant rollback.
#[derive(Debug, Clone)]
pub struct BlueGreenEnvManager {
    root_dir: PathBuf,
}

impl BlueGreenEnvManager {
    pub fn new(root_dir: impl Into<PathBuf>) -> Self {
        Self {
            root_dir: root_dir.into(),
        }
    }

    pub fn root_dir(&self) -> &Path {
        &self.root_dir
    }

    pub fn slot_dir(&self, slot: EnvSlot) -> PathBuf {
        self.root_dir.join(slot.dir_name())
    }

    pub fn current_link(&self) -> PathBuf {
        self.root_dir.join("current")
    }

    pub fn active_slot(&self) -> Option<EnvSlot> {
        let target = std::fs::read_link(self.current_link()).ok()?;
        let name = target.file_name()?.to_str()?;
        match name {
            "env_blue" => Some(EnvSlot::Blue),
            "env_green" => Some(EnvSlot::Green),
            _ => None,
        }
    }

    pub fn inactive_slot(&self) -> EnvSlot {
        self.active_slot()
            .map(EnvSlot::other)
            .unwrap_or(EnvSlot::Blue)
    }

    #[cfg(unix)]
    fn atomic_point_current_to(&self, slot: EnvSlot) -> Result<(), MinerUError> {
        use std::sync::atomic::{AtomicU64, Ordering};
        static SWAP_SEQ: AtomicU64 = AtomicU64::new(0);
        std::fs::create_dir_all(&self.root_dir)?;
        let seq = SWAP_SEQ.fetch_add(1, Ordering::Relaxed);
        let pid = std::process::id();
        let tmp_link = self.root_dir.join(format!(".current.swap.{pid}.{seq}.tmp"));
        let res = std::os::unix::fs::symlink(slot.dir_name(), &tmp_link)
            .and_then(|()| std::fs::rename(&tmp_link, self.current_link()));
        if let Err(err) = res {
            let _ = std::fs::remove_file(&tmp_link);
            return Err(err.into());
        }
        Ok(())
    }

    /// Promote `candidate` if `health_check(&candidate_dir)` succeeds; otherwise
    /// leave (or restore) `current` pointing at the previous slot without destructive overwrite.
    pub fn stage_and_swap<F>(&self, health_check: F) -> Result<EnvSlot, MinerUError>
    where
        F: FnOnce(&Path) -> Result<(), String>,
    {
        let previous = self.active_slot();
        let candidate = self.inactive_slot();
        let candidate_dir = self.slot_dir(candidate);
        std::fs::create_dir_all(&candidate_dir)?;

        if let Err(err) = health_check(&candidate_dir) {
            return Err(MinerUError::BlueGreenSwapFailed(format!(
                "候选环境 {} 健康检查未通过: {err}",
                candidate.dir_name()
            )));
        }

        #[cfg(unix)]
        if let Err(err) = self.atomic_point_current_to(candidate) {
            if let Some(prev) = previous {
                let _ = self.atomic_point_current_to(prev);
            }
            return Err(err);
        }

        Ok(candidate)
    }

    /// Instantly roll back `current` to the alternate slot if it exists.
    pub fn rollback(&self) -> Result<EnvSlot, MinerUError> {
        let Some(active) = self.active_slot() else {
            return Err(MinerUError::BlueGreenSwapFailed(
                "当前无活跃环境可回滚。".into(),
            ));
        };
        let target = active.other();
        let target_dir = self.slot_dir(target);
        if !target_dir.exists() {
            return Err(MinerUError::BlueGreenSwapFailed(format!(
                "备份环境 {} 不存在。",
                target.dir_name()
            )));
        }
        #[cfg(unix)]
        self.atomic_point_current_to(target)?;
        Ok(target)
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

    pub fn start(&mut self) -> Result<(), MinerUError> {
        if self.is_running() {
            return Ok(());
        }
        // Folio may have launched before MinerU was installed, or the saved path
        // may point at a venv that was later removed. Resolve again on every start.
        if !self.config.binary_path.is_file() {
            self.config.binary_path = resolve_mineru_api_binary();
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
        cmd.args(build_mineru_api_args(&self.config))
            .envs(build_mineru_env(&self.config))
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        let mut child = cmd.spawn().map_err(|e| {
            MinerUError::Spawn(format!("{}: {e}", self.config.binary_path.display()))
        })?;
        if let Some(stderr) = child.stderr.take() {
            let tail = std::sync::Arc::clone(&self.stderr_tail);
            tokio::spawn(async move {
                use tokio::io::{AsyncBufReadExt, BufReader};
                let mut lines = BufReader::new(stderr).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    let truncated = if line.len() > MAX_STDERR_LINE_BYTES {
                        let mut s: String = line.chars().take(MAX_STDERR_LINE_BYTES).collect();
                        s.push('…');
                        s
                    } else {
                        line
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
        let url = format!("{}/tiers", self.config.base_url().trim_end_matches('/'));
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

    /// Check MinerU 4.5 health endpoint (`/v1/health`).
    pub async fn check_health(&self, http: &HttpClient) -> MinerUHealthStatus {
        let url = format!("{}/health", self.config.base_url().trim_end_matches('/'));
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

    pub async fn wait_ready(
        &self,
        http: &HttpClient,
        timeout: Duration,
    ) -> Result<MinerUHealthStatus, MinerUError> {
        let deadline = Instant::now() + timeout;
        loop {
            let status = self.check_health(http).await;
            if status.reachable && status.status == "ok" {
                return Ok(status);
            }
            if Instant::now() >= deadline {
                let tail = self.last_stderr_tail();
                let stderr_note = if tail.is_empty() {
                    String::new()
                } else {
                    format!("；stderr 尾部：{}", tail.join(" | "))
                };
                return Err(MinerUError::HealthTimeout(format!(
                    "{}（最后状态：{}{}）",
                    status.endpoint, status.status, stderr_note
                )));
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    }

    pub async fn stop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill().await;
            let _ = child.wait().await;
        }
        let _ = reclaim_mineru_listener(self.config.port);
    }
}

impl Drop for MinerUManager {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.start_kill();
        }
    }
}

fn process_command_line(pid: u32) -> String {
    std::process::Command::new("ps")
        .args(["-p", &pid.to_string(), "-o", "command="])
        .output()
        .ok()
        .map(|out| String::from_utf8_lossy(&out.stdout).trim().to_string())
        .unwrap_or_default()
}

fn mineru_listener_pids(port: u16) -> Vec<u32> {
    let spec = format!("-iTCP:{port}");
    let Ok(output) = std::process::Command::new("lsof")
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

fn signal_pid(pid: u32, signal: &str) {
    let _ = std::process::Command::new("kill")
        .args([signal, &pid.to_string()])
        .status();
}

/// Stop a leftover `mineru-api` that is listening on `port` but is not this process's child.
pub fn reclaim_mineru_listener(port: u16) -> Result<(), MinerUError> {
    let pids = mineru_listener_pids(port);
    if pids.is_empty() {
        return Ok(());
    }
    for pid in &pids {
        signal_pid(*pid, "-TERM");
    }
    let deadline = Instant::now() + Duration::from_secs(4);
    while Instant::now() < deadline {
        if mineru_listener_pids(port).is_empty() {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    for pid in mineru_listener_pids(port) {
        signal_pid(pid, "-KILL");
    }
    std::thread::sleep(Duration::from_millis(200));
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
    ensure_mineru_complete_manifests(&cfg.model_dir)?;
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
        assert!(yaml.contains(&model_dir.display().to_string()));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn llama_vlm_args_override_parallel_to_2_for_16gb() {
        let cfg = LlamaCppVlmConfig::default_m1_pro_16gb(
            PathBuf::from("/models/MinerU2.5-Pro-2605-1.2B-Q8_0.gguf"),
            PathBuf::from("/models/mmproj-MinerU2.5-Pro-2605-1.2B-Q8_0.gguf"),
        );
        let args = build_llama_vlm_args(&cfg);
        let idx = args.iter().position(|a| a == "--parallel").unwrap();
        assert_eq!(args[idx + 1], "2");
        assert!(args.contains(&"-ngl".into()));
        assert!(args.contains(&"99".into()));
        assert!(args.contains(&"--no-kv-unified".into()));
        assert!(args.contains(&"--cache-ram".into()));
        assert!(args.contains(&"0".into()));
        assert!(args.contains(&"--mmproj".into()));
    }

    #[cfg(unix)]
    #[test]
    fn blue_green_env_swaps_atomically_and_rolls_back_on_failure() {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/test_tmp")
            .join(format!("mineru_bg_{}", uuid::Uuid::new_v4()));
        let mgr = BlueGreenEnvManager::new(&root);

        // Initial promote -> blue
        let slot1 = mgr.stage_and_swap(|_| Ok(())).unwrap();
        assert_eq!(slot1, EnvSlot::Blue);
        assert_eq!(mgr.active_slot(), Some(EnvSlot::Blue));

        // Failed probe for green -> stays on blue!
        let err = mgr
            .stage_and_swap(|_| Err("import mineru failed".into()))
            .unwrap_err();
        assert!(matches!(err, MinerUError::BlueGreenSwapFailed(_)));
        assert_eq!(mgr.active_slot(), Some(EnvSlot::Blue));

        // Passing probe for green -> atomic swap to green
        let slot2 = mgr.stage_and_swap(|_| Ok(())).unwrap();
        assert_eq!(slot2, EnvSlot::Green);
        assert_eq!(mgr.active_slot(), Some(EnvSlot::Green));

        // Instant rollback -> blue
        let rolled = mgr.rollback().unwrap();
        assert_eq!(rolled, EnvSlot::Blue);
        assert_eq!(mgr.active_slot(), Some(EnvSlot::Blue));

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
}

//! Shared managed local subprocess primitive (`ManagedLocalServer`) and
//! `LocalVlmRuntimeManager` for `llama-server` Metal VLM OCR engines.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU16, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex as StdMutex, OnceLock, RwLock};
use std::time::{Duration, Instant};

use thiserror::Error;
use tokio::process::{Child, Command};
use tokio_util::sync::CancellationToken;

use crate::core::db::unix_now_ms;
use crate::core::env_paths::{
    explicit_bin_env, is_executable_file, mineru_venv_dir, push_unique_dir, standard_bin_dirs,
};
use crate::core::http::{
    is_loopback_or_unix_url, redact_proxy_credentials, HttpClient, SubprocessProxyEnv,
    PROXY_ENV_VARS, SUBPROCESS_NO_PROXY,
};
use crate::providers::mineru::resolve_mineru_api_binary;
use crate::providers::model_hub::{find_model_entry, is_safe_gguf_quant, safe_model_dir_name};
use crate::providers::ocr::vlm::VlmOcrProfile;

const MAX_STDERR_LINES: usize = 64;
const MAX_STDERR_BYTES: usize = 512;
pub(crate) const GRACEFUL_STOP_TIMEOUT: Duration = Duration::from_millis(800);
const FAST_READY_TTL: Duration = Duration::from_secs(30);

#[derive(Debug, Error)]
pub enum LocalServerError {
    #[error("本地服务启动失败: {0}")]
    Spawn(String),
    #[error("本地服务健康检查超时: {0}")]
    HealthTimeout(String),
    #[error("本地服务启动已取消")]
    Canceled,
    #[error("缺少本地推理运行时: {0}")]
    MissingBinary(String),
    #[error("缺少本地模型权重: {0}")]
    MissingWeights(String),
    #[error("IO 错误: {0}")]
    Io(#[from] std::io::Error),
}

#[derive(Default)]
pub struct ManagedLocalServer {
    child: Option<Child>,
    stderr_tail: Arc<StdMutex<VecDeque<String>>>,
}

impl ManagedLocalServer {
    pub fn new() -> Self {
        Self::default()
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
        self.child
            .as_mut()
            .is_some_and(|c| matches!(c.try_wait(), Ok(None)))
    }
    pub fn pid(&mut self) -> Option<u32> {
        self.is_running()
            .then(|| self.child.as_ref().and_then(Child::id))
            .flatten()
    }
    pub fn check_exited(&mut self) -> Option<String> {
        match self.child.as_mut()?.try_wait() {
            Ok(Some(status)) => {
                self.child = None;
                let mut reason = format!("进程已提前退出（{status}）");
                append_stderr_tail_if_missing(&mut reason, &self.last_stderr_tail());
                Some(reason)
            }
            Ok(None) => None,
            Err(err) => {
                self.child = None;
                Some(format!("检查子进程状态失败: {err}"))
            }
        }
    }

    pub fn spawn(
        &mut self,
        binary: &Path,
        args: &[String],
        env: &BTreeMap<String, String>,
        proxy_env: &SubprocessProxyEnv,
        offline_lock: bool,
        required_port: Option<(u16, &str)>,
    ) -> Result<(), LocalServerError> {
        if self.is_running() {
            return Ok(());
        }
        self.stderr_tail
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        if let Some((port, service)) = required_port {
            reclaim_listener(port, service)?;
        }
        let mut cmd = Command::new(binary);
        for var in proxy_env.remove_vars.iter().chain(if offline_lock {
            PROXY_ENV_VARS.iter()
        } else {
            [].iter()
        }) {
            cmd.env_remove(var);
        }
        cmd.args(args)
            .env("NO_PROXY", SUBPROCESS_NO_PROXY)
            .env("no_proxy", SUBPROCESS_NO_PROXY)
            .envs(env)
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        #[cfg(unix)]
        cmd.process_group(0);
        let mut child = cmd
            .spawn()
            .map_err(|e| LocalServerError::Spawn(format!("{}: {e}", binary.display())))?;
        if let Some(stderr) = child.stderr.take() {
            let tail = Arc::clone(&self.stderr_tail);
            tokio::spawn(async move {
                use tokio::io::{AsyncBufReadExt, BufReader};
                let mut lines = BufReader::new(stderr).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    let s = redact_proxy_credentials(&line);
                    let entry = if s.len() > MAX_STDERR_BYTES {
                        format!("{}…", s.chars().take(MAX_STDERR_BYTES).collect::<String>())
                    } else {
                        s
                    };
                    let mut g = tail.lock().unwrap_or_else(|e| e.into_inner());
                    if g.len() >= MAX_STDERR_LINES {
                        g.pop_front();
                    }
                    g.push_back(entry);
                }
            });
        }
        self.child = Some(child);
        Ok(())
    }

    pub async fn stop(&mut self, _legacy_port: Option<(u16, String)>) {
        if let Some(mut child) = self.child.take() {
            #[cfg(unix)]
            {
                let pid = child.id();
                if let Some(pgid) = pid {
                    signal_process_group(pgid, "-TERM");
                }
                if tokio::time::timeout(GRACEFUL_STOP_TIMEOUT, child.wait())
                    .await
                    .is_err()
                {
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
    }
}

impl Drop for ManagedLocalServer {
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

pub(crate) fn append_stderr_tail_if_missing(reason: &mut String, tail: &[String]) {
    if !reason.contains("stderr 尾部") && !tail.is_empty() {
        reason.push_str(&format!("；stderr 尾部：{}", tail.join(" | ")));
    }
}

pub async fn wait_ready_unlocked<'a, T, F, Fut, C, L>(
    mut probe: F,
    mut check_exited: C,
    mut last_stderr_tail: L,
    timeout: Duration,
    cancel: CancellationToken,
    format_timeout: impl Fn(&T, &[String]) -> String,
) -> Result<T, LocalServerError>
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = (bool, T)>,
    C: FnMut() -> std::pin::Pin<Box<dyn std::future::Future<Output = Option<String>> + Send + 'a>>,
    L: FnMut() -> std::pin::Pin<Box<dyn std::future::Future<Output = Vec<String>> + Send + 'a>>,
{
    let deadline = Instant::now() + timeout;
    loop {
        if cancel.is_cancelled() {
            return Err(LocalServerError::Canceled);
        }
        let (ok, val) = tokio::select! { _ = cancel.cancelled() => return Err(LocalServerError::Canceled), r = probe() => r };
        if ok {
            return Ok(val);
        }
        if let Some(mut reason) = check_exited().await {
            if !reason.contains("stderr 尾部") {
                tokio::time::sleep(Duration::from_millis(40)).await;
                append_stderr_tail_if_missing(&mut reason, &last_stderr_tail().await);
            }
            return Err(LocalServerError::Spawn(reason));
        }
        if Instant::now() >= deadline {
            return Err(LocalServerError::HealthTimeout(format_timeout(
                &val,
                &last_stderr_tail().await,
            )));
        }
        tokio::select! { _ = cancel.cancelled() => return Err(LocalServerError::Canceled), _ = tokio::time::sleep(Duration::from_millis(150)) => {} }
    }
}

fn first_bin<'a>(abs: &'a str, fallback: &'a str) -> &'a str {
    if Path::new(abs).is_file() {
        abs
    } else {
        fallback
    }
}

fn kill_target(target: &str, signal: &str) {
    let _ = std::process::Command::new(first_bin("/bin/kill", "kill"))
        .args([signal, "--", target])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

#[cfg(unix)]
pub fn signal_process_group(pgid: u32, signal: &str) {
    if pgid != 0 {
        kill_target(&format!("-{pgid}"), signal);
    }
}

#[cfg(all(test, unix))]
pub(crate) fn process_command_line(pid: u32) -> String {
    std::process::Command::new(first_bin("/bin/ps", "ps"))
        .args(["-p", &pid.to_string(), "-o", "command="])
        .output()
        .ok()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().into())
        .unwrap_or_default()
}

/// Verify the loopback port is available. Only the owner may stop a running server.
pub fn reclaim_listener(port: u16, service: &str) -> Result<(), LocalServerError> {
    TcpListener::bind(("127.0.0.1", port))
        .map(drop)
        .map_err(|e| {
            LocalServerError::Spawn(format!(
                "{service} 无法使用本机端口 {port}（可能已被占用）: {e}"
            ))
        })
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LlamaServerCapabilities {
    pub kv_unified: bool,
    pub reasoning_budget: bool,
    pub image_min_tokens: bool,
    pub image_max_tokens: bool,
    pub cache_type_k: bool,
    pub cache_type_v: bool,
    pub batch_size: bool,
    pub ubatch_size: bool,
    pub cache_reuse: bool,
    pub cache_ram: bool,
}

impl LlamaServerCapabilities {
    pub fn from_help_text(help: &str) -> Self {
        Self {
            kv_unified: help.contains("--kv-unified"),
            reasoning_budget: help.contains("--reasoning-budget"),
            image_min_tokens: help.contains("--image-min-tokens"),
            image_max_tokens: help.contains("--image-max-tokens"),
            cache_type_k: help.contains("--cache-type-k") || help.contains("-ctk"),
            cache_type_v: help.contains("--cache-type-v") || help.contains("-ctv"),
            batch_size: help.contains("--batch-size"),
            ubatch_size: help.contains("--ubatch-size"),
            cache_reuse: help.contains("--cache-reuse"),
            cache_ram: help.contains("--cache-ram"),
        }
    }
}

pub fn probe_llama_server_capabilities(binary: &Path) -> LlamaServerCapabilities {
    static CACHE: OnceLock<StdMutex<HashMap<PathBuf, LlamaServerCapabilities>>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| StdMutex::new(HashMap::new()));
    let key = std::fs::canonicalize(binary).unwrap_or_else(|_| binary.to_path_buf());
    if let Some(c) = cache.lock().unwrap_or_else(|e| e.into_inner()).get(&key) {
        return c.clone();
    }
    let caps = std::process::Command::new(binary)
        .arg("--help")
        .output()
        .ok()
        .map(|o| {
            LlamaServerCapabilities::from_help_text(&format!(
                "{}\n{}",
                String::from_utf8_lossy(&o.stdout),
                String::from_utf8_lossy(&o.stderr)
            ))
        })
        .unwrap_or_default();
    cache
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(key, caps.clone());
    caps
}

pub fn parse_llama_server_build_num(text: &str) -> Option<u32> {
    let lower = text.to_ascii_lowercase();
    for needle in ["version:", "build ", "build:"] {
        if let Some(pos) = lower.find(needle) {
            let digits: String = lower[pos + needle.len()..]
                .trim_start()
                .chars()
                .take_while(|c| c.is_ascii_digit())
                .collect();
            if let Ok(n) = digits.parse::<u32>() {
                if n > 0 {
                    return Some(n);
                }
            }
        }
    }
    for tok in lower.split(|c: char| !c.is_ascii_alphanumeric()) {
        if let Some(rest) = tok.strip_prefix('b') {
            if rest.len() >= 4 && rest.chars().all(|c| c.is_ascii_digit()) {
                if let Ok(n) = rest.parse::<u32>() {
                    return Some(n);
                }
            }
        }
    }
    None
}

pub fn probe_llama_server_build_num(binary: &Path) -> Option<u32> {
    let out = std::process::Command::new(binary)
        .arg("--version")
        .output()
        .ok()?;
    parse_llama_server_build_num(&format!(
        "{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    ))
}

pub fn resolve_llama_server_binary() -> Option<PathBuf> {
    let explicit = explicit_bin_env("FOLIO_LLAMA_SERVER_BIN");
    let mineru_bin = resolve_mineru_api_binary();
    let mut venvs = Vec::new();
    for v in [
        Some(mineru_bin.clone()),
        std::fs::canonicalize(&mineru_bin).ok(),
    ]
    .into_iter()
    .flatten()
    .filter_map(|p| p.parent().and_then(Path::parent).map(Path::to_path_buf))
    .chain([mineru_venv_dir()])
    {
        push_unique_dir(&mut venvs, v);
    }
    let bins = standard_bin_dirs();
    resolve_llama_server_binary_in(explicit.as_deref(), &venvs, &bins)
}

pub(crate) fn resolve_llama_server_binary_in(
    explicit: Option<&Path>,
    venv_roots: &[PathBuf],
    bin_dirs: &[PathBuf],
) -> Option<PathBuf> {
    if let Some(p) = explicit.filter(|p| is_executable_file(p)) {
        return Some(p.to_path_buf());
    }
    let mut candidates: Vec<(bool, PathBuf)> = Vec::new();
    for p in bin_dirs
        .iter()
        .map(|d| d.join("llama-server"))
        .filter(|p| is_executable_file(p))
    {
        candidates.push((true, p));
    }
    for venv in venv_roots {
        let mut py_dirs: Vec<PathBuf> = std::fs::read_dir(venv.join("lib"))
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .filter(|p| {
                p.is_dir()
                    && p.file_name()
                        .and_then(|n| n.to_str())
                        .is_some_and(|n| n.starts_with("python3."))
            })
            .collect();
        py_dirs.sort();
        if let Some(c) = py_dirs
            .into_iter()
            .map(|d| d.join("site-packages/mineru_llama_cpp/bin/llama-server"))
            .find(|p| is_executable_file(p))
        {
            candidates.push((false, c));
        }
    }
    if candidates.len() <= 1 {
        return candidates.into_iter().next().map(|(_, p)| p);
    }
    // Prefer higher build number (e.g. Homebrew >= b12503 over older mineru-venv), breaking ties in favor of bin_dirs.
    candidates
        .into_iter()
        .max_by_key(|(is_bin_dir, p)| (probe_llama_server_build_num(p).unwrap_or(0), *is_bin_dir))
        .map(|(_, p)| p)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedVlmWeights {
    pub model_path: PathBuf,
    pub mmproj_path: PathBuf,
    pub active_model_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoadedVlmSignature {
    pub profile_id: String,
    pub model_path: PathBuf,
    pub mmproj_path: PathBuf,
    pub parallel: u32,
    pub port: u16,
}

pub fn resolve_local_vlm_weights(
    profile: &VlmOcrProfile,
    requested_model_id: Option<&str>,
    model_dir: &Path,
) -> Result<ResolvedVlmWeights, LocalServerError> {
    let real_dir = |p: &Path| {
        std::fs::symlink_metadata(p).is_ok_and(|m| !m.file_type().is_symlink() && m.is_dir())
    };
    if !real_dir(model_dir) {
        return Err(LocalServerError::MissingWeights(format!(
            "模型目录无效：{}",
            model_dir.display()
        )));
    }
    let canon_root = std::fs::canonicalize(model_dir)?;
    let mut names = vec![profile.model_hub_id.to_string()];
    if let Some(e) = find_model_entry(profile.model_hub_id) {
        names.push(e.hf_repo);
        if let Some(ms) = e.modelscope_repo {
            names.push(ms);
        }
    }
    // Keep legacy local directory lookup so already-downloaded OvisOCR3 weights continue working.
    if profile.model_hub_id == "OvisOCR3-GGUF" {
        names.push("prithivMLmods/ATH-MaaS-OvisOCR3-GGUF".into());
    }
    let mut dirs = Vec::new();
    for name in &names {
        if let Ok(d) = safe_model_dir_name(name) {
            let p = model_dir.join(d);
            if !dirs.contains(&p) {
                dirs.push(p);
            }
        }
    }
    let (mut models, mut mmprojs) = (Vec::new(), Vec::new());
    for dir in dirs.into_iter().filter(|d| {
        real_dir(d) && std::fs::canonicalize(d).is_ok_and(|c| c.starts_with(&canon_root))
    }) {
        let mut files: Vec<PathBuf> = std::fs::read_dir(&dir)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|ent| {
                let (p, name) = (ent.path(), ent.file_name().to_string_lossy().into_owned());
                let m = std::fs::symlink_metadata(&p).ok()?;
                if m.file_type().is_symlink()
                    || !m.is_file()
                    || m.len() < 1024
                    || !name.to_ascii_lowercase().ends_with(".gguf")
                    || !is_safe_gguf_quant(&name)
                {
                    return None;
                }
                std::fs::canonicalize(&p)
                    .ok()
                    .filter(|c| c.starts_with(&canon_root))
            })
            .collect();
        files.sort();
        for f in files {
            if f.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.to_ascii_lowercase().contains("mmproj"))
            {
                mmprojs.push(f);
            } else {
                models.push(f);
            }
        }
    }
    if models.is_empty() || mmprojs.is_empty() {
        return Err(LocalServerError::MissingWeights(format!(
            "未在 {} 找到 {} 所需的主模型与 mmproj 视觉权重，请先下载 {}",
            model_dir.display(),
            profile.id,
            profile.model_hub_id
        )));
    }
    let pick = |list: &[PathBuf], needle: &str| {
        let low = needle.to_ascii_lowercase();
        list.iter()
            .find(|p| {
                p.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.to_ascii_lowercase().contains(&low))
            })
            .cloned()
    };
    let req_quant = requested_model_id
        .map(|s| s.trim().to_ascii_uppercase())
        .and_then(|u| {
            [
                "Q8_0", "Q6_K", "Q5_K_M", "Q5_K_S", "Q4_K_M", "Q4_K_S", "Q4_0", "BF16", "F16",
            ]
            .into_iter()
            .find(|q| u.contains(q))
        });
    let model_path = req_quant
        .and_then(|q| pick(&models, q))
        .or_else(|| pick(&models, "Q4_K_M"))
        .or_else(|| pick(&models, "Q8_0"))
        .unwrap_or_else(|| models[0].clone());
    let mmproj_path = pick(&mmprojs, "q8_0")
        .or_else(|| pick(&mmprojs, "f16"))
        .or_else(|| pick(&mmprojs, "bf16"))
        .unwrap_or_else(|| mmprojs[0].clone());
    let active_model_id = model_path
        .file_stem()
        .and_then(|s| s.to_str())
        .map(|s| s.replace('.', "-"))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| profile.default_model_id.into());
    Ok(ResolvedVlmWeights {
        model_path,
        mmproj_path,
        active_model_id,
    })
}

pub fn recommended_vlm_parallel(total_mem_mb: u32) -> u32 {
    if total_mem_mb >= 24_576 {
        8
    } else if total_mem_mb >= 15_000 {
        6
    } else {
        4
    }
}
pub fn recommended_vlm_ctx(parallel: u32) -> u32 {
    match parallel {
        8.. => 16_384,
        6.. => 12_288,
        4.. => 10_240,
        _ => 8_192,
    }
}

pub fn detected_host_memory_mb() -> u32 {
    static MEM: OnceLock<u32> = OnceLock::new();
    *MEM.get_or_init(|| {
        #[cfg(target_os = "macos")]
        if let Ok(out) = std::process::Command::new("/usr/sbin/sysctl")
            .args(["-n", "hw.memsize"])
            .output()
        {
            if let Ok(bytes) = String::from_utf8_lossy(&out.stdout).trim().parse::<u64>() {
                let mb = bytes / (1024 * 1024);
                if mb > 0 {
                    return mb.min(u64::from(u32::MAX)) as u32;
                }
            }
        }
        crate::engine::memory_guard::DEFAULT_TOTAL_UNIFIED_MEMORY_MB
    })
}

#[derive(Debug, Clone)]
struct FastReadyCache {
    profile_id: &'static str,
    model_dir: PathBuf,
    requested_model: Option<String>,
    parallel: u32,
    base_url: String,
    weights: ResolvedVlmWeights,
    verified_at: Instant,
}

pub fn build_llama_server_args(
    profile: &VlmOcrProfile,
    model_path: &Path,
    mmproj_path: &Path,
    port: u16,
    caps: &LlamaServerCapabilities,
) -> Vec<String> {
    build_llama_server_args_with_kv(
        profile,
        model_path,
        mmproj_path,
        port,
        caps,
        detected_host_memory_mb() >= 15_000,
    )
}

pub fn build_llama_server_args_with_kv(
    profile: &VlmOcrProfile,
    model_path: &Path,
    mmproj_path: &Path,
    port: u16,
    caps: &LlamaServerCapabilities,
    use_f16_kv: bool,
) -> Vec<String> {
    let mut args = vec![
        "--model".into(),
        model_path.display().to_string(),
        "--mmproj".into(),
        mmproj_path.display().to_string(),
        "--host".into(),
        "127.0.0.1".into(),
        "--port".into(),
        port.to_string(),
        "--ctx-size".into(),
        profile.ctx_size.to_string(),
        "--parallel".into(),
        profile.default_parallel.max(1).to_string(),
        "-ngl".into(),
        "99".into(),
        "--flash-attn".into(),
        "on".into(),
    ];
    if caps.kv_unified {
        args.push("--kv-unified".into());
    }
    let cache_ram = if detected_host_memory_mb() >= 24_576 {
        "1024"
    } else {
        "512"
    };
    let kv_type = if use_f16_kv { "f16" } else { "q8_0" };
    let (min_tok, max_tok) = (
        profile.min_image_tokens.to_string(),
        profile.max_image_tokens.to_string(),
    );
    for (on, flag, val) in [
        (caps.cache_type_k, "-ctk", kv_type),
        (caps.cache_type_v, "-ctv", kv_type),
        (caps.batch_size, "-b", "2048"),
        (caps.ubatch_size, "-ub", "512"),
        (caps.cache_reuse, "--cache-reuse", "256"),
        (caps.cache_ram, "--cache-ram", cache_ram),
        (
            profile.disable_thinking && caps.reasoning_budget,
            "--reasoning-budget",
            "0",
        ),
        (
            caps.image_min_tokens && profile.min_image_tokens > 0,
            "--image-min-tokens",
            min_tok.as_str(),
        ),
        (
            caps.image_max_tokens && profile.max_image_tokens > 0,
            "--image-max-tokens",
            max_tok.as_str(),
        ),
    ] {
        if on {
            args.extend([flag.into(), val.into()]);
        }
    }
    args
}

#[derive(Debug)]
pub struct VlmInFlightGuard {
    in_flight: Arc<AtomicUsize>,
    last_used_ms: Arc<AtomicU64>,
}

impl Drop for VlmInFlightGuard {
    fn drop(&mut self) {
        self.last_used_ms
            .store(unix_now_ms().max(0) as u64, Ordering::Relaxed);
        self.in_flight.fetch_sub(1, Ordering::AcqRel);
    }
}

#[derive(Default)]
pub struct LocalVlmRuntimeManager {
    server: ManagedLocalServer,
    active_signature: Option<LoadedVlmSignature>,
    active_port: Arc<AtomicU16>,
    fast_ready: RwLock<Option<FastReadyCache>>,
    lifecycle: Arc<tokio::sync::Mutex<()>>,
    in_flight: Arc<AtomicUsize>,
    last_used_ms: Arc<AtomicU64>,
    parallel_override: Option<u32>,
    offline_lock: bool,
    proxy_env: SubprocessProxyEnv,
}

impl LocalVlmRuntimeManager {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn set_network_policy(&mut self, offline_lock: bool, proxy_env: SubprocessProxyEnv) {
        self.offline_lock = offline_lock;
        self.proxy_env = proxy_env;
    }
    pub fn set_parallel_override(&mut self, parallel: Option<u32>) {
        let clamped = parallel.map(|p| p.clamp(1, 8));
        if self.parallel_override != clamped {
            self.parallel_override = clamped;
            self.invalidate_fast_path();
        }
    }
    pub fn effective_parallel(&self, profile: &VlmOcrProfile) -> u32 {
        if let Some(p) = self.parallel_override {
            return p.clamp(1, 8);
        }
        let rec_par = recommended_vlm_parallel(detected_host_memory_mb());
        if profile.id == "ovis_ocr3" {
            rec_par
        } else {
            profile.default_parallel.min(rec_par).max(1)
        }
    }
    pub fn active_signature(&self) -> Option<&LoadedVlmSignature> {
        self.active_signature.as_ref()
    }
    pub fn active_port(&self) -> u16 {
        self.active_port.load(Ordering::Acquire)
    }
    pub fn active_port_handle(&self) -> Arc<AtomicU16> {
        Arc::clone(&self.active_port)
    }
    pub fn active_base_url(&self) -> Option<String> {
        self.active_signature
            .as_ref()
            .map(|s| format!("http://127.0.0.1:{}/v1", s.port))
    }
    pub fn in_flight_count(&self) -> usize {
        self.in_flight.load(Ordering::Acquire)
    }
    pub fn last_used_ms(&self) -> u64 {
        self.last_used_ms.load(Ordering::Relaxed)
    }
    pub fn last_stderr_tail(&self) -> Vec<String> {
        self.server.last_stderr_tail()
    }
    pub fn invalidate_fast_path(&self) {
        *self.fast_ready.write().unwrap_or_else(|e| e.into_inner()) = None;
    }

    fn clear_active(&mut self) {
        self.active_signature = None;
        self.active_port.store(0, Ordering::Release);
        self.invalidate_fast_path();
    }

    fn record_fast_ready(
        &self,
        profile_id: &'static str,
        model_dir: &Path,
        requested_model: Option<String>,
        parallel: u32,
        base_url: &str,
        weights: &ResolvedVlmWeights,
    ) {
        *self.fast_ready.write().unwrap_or_else(|e| e.into_inner()) = Some(FastReadyCache {
            profile_id,
            model_dir: model_dir.to_path_buf(),
            requested_model,
            parallel,
            base_url: base_url.into(),
            weights: weights.clone(),
            verified_at: Instant::now(),
        });
    }

    pub fn is_running(&mut self) -> bool {
        let ok = self.server.is_running();
        if !ok {
            self.clear_active();
        }
        ok
    }
    pub fn pid(&mut self) -> Option<u32> {
        let pid = self.server.pid();
        if pid.is_none() {
            self.clear_active();
        }
        pid
    }
    pub fn check_exited(&mut self) -> Option<String> {
        let res = self.server.check_exited();
        if res.is_some() {
            self.clear_active();
        }
        res
    }
    pub fn acquire_in_flight(&self) -> VlmInFlightGuard {
        self.in_flight.fetch_add(1, Ordering::AcqRel);
        self.last_used_ms
            .store(unix_now_ms().max(0) as u64, Ordering::Relaxed);
        VlmInFlightGuard {
            in_flight: Arc::clone(&self.in_flight),
            last_used_ms: Arc::clone(&self.last_used_ms),
        }
    }
    pub fn external_endpoint_override(
        profile: &VlmOcrProfile,
        base_url_override: Option<&str>,
    ) -> Option<String> {
        let raw = base_url_override?.trim().trim_end_matches('/');
        let default_url = format!("http://127.0.0.1:{}/v1", profile.default_port);
        (!raw.is_empty() && !raw.eq_ignore_ascii_case(&default_url)).then(|| raw.into())
    }

    fn spawn_prepared(
        &mut self,
        profile: &VlmOcrProfile,
        weights: &ResolvedVlmWeights,
        binary: &Path,
        caps: &LlamaServerCapabilities,
        port: u16,
        metal_tensor_disable: bool,
    ) -> Result<String, LocalServerError> {
        let mut lp = *profile;
        let par = self.effective_parallel(profile);
        lp.default_parallel = par;
        lp.ctx_size = if lp.id == "ovis_ocr3" {
            recommended_vlm_ctx(par)
        } else {
            lp.ctx_size.min(recommended_vlm_ctx(par))
        };
        let args =
            build_llama_server_args(&lp, &weights.model_path, &weights.mmproj_path, port, caps);
        let mut extra_env = BTreeMap::new();
        if metal_tensor_disable {
            extra_env.insert("GGML_METAL_TENSOR_DISABLE".into(), "1".into());
        }
        self.clear_active();
        self.server.spawn(
            binary,
            &args,
            &extra_env,
            &self.proxy_env,
            self.offline_lock,
            None,
        )?;
        self.active_signature = Some(LoadedVlmSignature {
            profile_id: profile.id.into(),
            model_path: weights.model_path.clone(),
            mmproj_path: weights.mmproj_path.clone(),
            parallel: par,
            port,
        });
        self.active_port.store(port, Ordering::Release);
        self.last_used_ms
            .store(unix_now_ms().max(0) as u64, Ordering::Relaxed);
        Ok(format!("http://127.0.0.1:{port}/v1"))
    }

    pub async fn stop(&mut self) {
        self.clear_active();
        self.server.stop(None).await;
    }

    pub async fn stop_if_idle(&mut self, idle_secs: u64) -> bool {
        let now = unix_now_ms().max(0) as u64;
        if idle_secs > 0
            && self.is_running()
            && self.in_flight_count() == 0
            && self.last_used_ms() > 0
            && now.saturating_sub(self.last_used_ms()) >= idle_secs.saturating_mul(1_000)
        {
            self.stop().await;
            return true;
        }
        false
    }
}

pub async fn check_llama_server_health(http: &HttpClient, base_url: &str) -> (bool, String) {
    let trimmed = base_url.trim_end_matches('/');
    let url = format!("{}/health", trimmed.strip_suffix("/v1").unwrap_or(trimmed));
    let Ok(req) = http.request(reqwest::Method::GET, &url) else {
        return (false, format!("invalid health url: {url}"));
    };
    match req.timeout(Duration::from_secs(2)).send().await {
        Ok(r) if r.status().is_success() => (true, "ok".into()),
        Ok(r) => (false, format!("HTTP {}", r.status().as_u16())),
        Err(e) => (false, e.to_string()),
    }
}

pub async fn wait_vlm_ready_unlocked(
    manager: &Arc<tokio::sync::Mutex<LocalVlmRuntimeManager>>,
    http: &HttpClient,
    base_url: &str,
    timeout: Duration,
    cancel: CancellationToken,
) -> Result<(), LocalServerError> {
    let (base, http_probe, m_exit, m_tail) = (
        base_url.to_string(),
        http.clone(),
        Arc::clone(manager),
        Arc::clone(manager),
    );
    wait_ready_unlocked(
        move || {
            let (h, b) = (http_probe.clone(), base.clone());
            async move { check_llama_server_health(&h, &b).await }
        },
        move || {
            let m = Arc::clone(&m_exit);
            Box::pin(async move { m.lock().await.check_exited() })
        },
        move || {
            let m = Arc::clone(&m_tail);
            Box::pin(async move { m.lock().await.last_stderr_tail() })
        },
        timeout,
        cancel,
        |status, tail| {
            let mut msg = format!("{base_url}（最后状态：{status}）");
            append_stderr_tail_if_missing(&mut msg, tail);
            msg
        },
    )
    .await?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub async fn ensure_local_vlm_ready(
    manager: &Arc<tokio::sync::Mutex<LocalVlmRuntimeManager>>,
    profile: &VlmOcrProfile,
    requested_model_id: Option<&str>,
    base_url_override: Option<&str>,
    model_dir: &Path,
    http: &HttpClient,
    timeout: Duration,
    cancel: CancellationToken,
) -> Result<(String, ResolvedVlmWeights, VlmInFlightGuard), LocalServerError> {
    if cancel.is_cancelled() {
        return Err(LocalServerError::Canceled);
    }
    if let Some(ext) =
        LocalVlmRuntimeManager::external_endpoint_override(profile, base_url_override)
    {
        if http.is_offline_locked()
            && !is_loopback_or_unix_url(
                &url::Url::parse(&ext)
                    .map_err(|e| LocalServerError::Spawn(format!("端点 URL 无效: {e}")))?,
            )
        {
            return Err(LocalServerError::Spawn(format!(
                "严格离线锁已开启，已阻止连接非本机端点 {ext}"
            )));
        }
        let weights = ResolvedVlmWeights {
            model_path: PathBuf::new(),
            mmproj_path: PathBuf::new(),
            active_model_id: requested_model_id
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(profile.default_model_id)
                .into(),
        };
        return Ok((ext, weights, manager.lock().await.acquire_in_flight()));
    }
    let req_norm = requested_model_id
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let ready = |g: &mut LocalVlmRuntimeManager| {
        let want_par = g.effective_parallel(profile);
        let cached = g
            .fast_ready
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .filter(|c| {
                c.profile_id == profile.id
                    && c.model_dir == model_dir
                    && c.requested_model == req_norm
                    && c.parallel == want_par
                    && c.verified_at.elapsed() < FAST_READY_TTL
            })
            .map(|c| (c.base_url.clone(), c.weights.clone()));
        if let Some((url, weights)) = cached {
            if g.is_running() {
                return Some((url, weights, g.acquire_in_flight()));
            }
        }
        None
    };
    if let Ok(mut g) = manager.try_lock() {
        if let Some(cached) = ready(&mut g) {
            return Ok(cached);
        }
    }
    let (lifecycle, in_flight_counter) = {
        let g = manager.lock().await;
        (Arc::clone(&g.lifecycle), Arc::clone(&g.in_flight))
    };
    let _life = tokio::select! { biased; _ = cancel.cancelled() => return Err(LocalServerError::Canceled), guard = lifecycle.lock() => guard };
    if let Some(cached) = ready(&mut *manager.lock().await) {
        return Ok(cached);
    }
    let (prof_copy, req_owned, model_dir_owned) =
        (*profile, req_norm.clone(), model_dir.to_path_buf());
    let (weights, binary, caps) = tokio::task::spawn_blocking(move || {
        let weights =
            resolve_local_vlm_weights(&prof_copy, req_owned.as_deref(), &model_dir_owned)?;
        let binary = resolve_llama_server_binary().ok_or_else(|| {
            LocalServerError::MissingBinary(
                "未找到 llama-server（请安装 MinerU 环境或 Homebrew llama.cpp）".into(),
            )
        })?;
        let caps = probe_llama_server_capabilities(&binary);
        Ok::<_, LocalServerError>((weights, binary, caps))
    })
    .await
    .map_err(|e| LocalServerError::Spawn(format!("准备本地视觉引擎失败: {e}")))??;

    let running_match = {
        let mut g = manager.lock().await;
        let want_par = g.effective_parallel(profile);
        g.is_running()
            .then(|| {
                g.active_signature
                    .as_ref()
                    .filter(|s| {
                        s.profile_id == profile.id
                            && s.model_path == weights.model_path
                            && s.mmproj_path == weights.mmproj_path
                            && s.parallel == want_par
                    })
                    .map(|s| (format!("http://127.0.0.1:{}/v1", s.port), want_par))
            })
            .flatten()
    };
    if let Some((url, par)) = running_match {
        if check_llama_server_health(http, &url).await.0
            || wait_vlm_ready_unlocked(manager, http, &url, timeout, cancel.clone())
                .await
                .is_ok()
        {
            let g = manager.lock().await;
            g.record_fast_ready(profile.id, model_dir, req_norm, par, &url, &weights);
            return Ok((url, weights, g.acquire_in_flight()));
        }
        if cancel.is_cancelled() {
            return Err(LocalServerError::Canceled);
        }
    }
    let drain_deadline = Instant::now() + Duration::from_secs(30);
    while in_flight_counter.load(Ordering::Acquire) > 0 {
        if cancel.is_cancelled() {
            return Err(LocalServerError::Canceled);
        }
        if Instant::now() >= drain_deadline {
            return Err(LocalServerError::HealthTimeout(
                "等待当前本地视觉 OCR 请求完成超时，无法切换模型".into(),
            ));
        }
        tokio::select! { _ = cancel.cancelled() => return Err(LocalServerError::Canceled), _ = tokio::time::sleep(Duration::from_millis(25)) => {} }
    }
    {
        let mut g = manager.lock().await;
        if g.is_running() || g.active_signature.is_some() {
            g.stop().await;
        }
    }
    let default_port = profile.default_port;
    let port = tokio::task::spawn_blocking(move || -> Result<u16, LocalServerError> {
        Ok(match TcpListener::bind(("127.0.0.1", default_port)) {
            Ok(_) => default_port,
            Err(_) => TcpListener::bind(("127.0.0.1", 0))?.local_addr()?.port(),
        })
    })
    .await
    .map_err(|e| LocalServerError::Spawn(format!("分配本地端口失败: {e}")))??;

    let (base_url, active_par) = {
        let mut g = manager.lock().await;
        let url = g.spawn_prepared(profile, &weights, &binary, &caps, port, false)?;
        let par = g
            .active_signature
            .as_ref()
            .map_or_else(|| g.effective_parallel(profile), |s| s.parallel);
        (url, par)
    };
    if let Err(err) =
        wait_vlm_ready_unlocked(manager, http, &base_url, timeout, cancel.clone()).await
    {
        let tail = manager
            .lock()
            .await
            .server
            .last_stderr_tail()
            .join("\n")
            .to_ascii_lowercase();
        let is_metal_shader_err = !cancel.is_cancelled()
            && (tail.contains("metal")
                || tail.contains("shader")
                || tail.contains("tensor")
                || tail.contains("ggml_metal"));
        manager.lock().await.stop().await;
        if is_metal_shader_err {
            let retry_url = {
                let mut g = manager.lock().await;
                g.spawn_prepared(profile, &weights, &binary, &caps, port, true)?
            };
            if let Err(retry_err) =
                wait_vlm_ready_unlocked(manager, http, &retry_url, timeout, cancel).await
            {
                manager.lock().await.stop().await;
                return Err(retry_err);
            }
        } else {
            return Err(err);
        }
    }
    let g = manager.lock().await;
    g.record_fast_ready(
        profile.id, model_dir, req_norm, active_par, &base_url, &weights,
    );
    Ok((base_url, weights, g.acquire_in_flight()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::providers::ocr::vlm::OVIS_OCR3_PROFILE;

    #[test]
    fn capability_probe_parses_optional_flags_and_gates_cli_args() {
        let full = LlamaServerCapabilities::from_help_text(
            "--kv-unified\n--reasoning-budget N\n--image-min-tokens N\n--image-max-tokens N\n-ctk, --cache-type-k TYPE\n-ctv, --cache-type-v TYPE\n-b, --batch-size N\n-ub, --ubatch-size N\n--cache-reuse N\n--cache-ram N\n",
        );
        assert!(
            full.kv_unified
                && full.reasoning_budget
                && full.image_min_tokens
                && full.image_max_tokens
                && full.cache_type_k
                && full.cache_type_v
                && full.batch_size
                && full.ubatch_size
                && full.cache_reuse
                && full.cache_ram
        );
        let args_full = build_llama_server_args(
            &OVIS_OCR3_PROFILE,
            Path::new("/m/OvisOCR3.Q4_K_M.gguf"),
            Path::new("/m/OvisOCR3.mmproj-bf16.gguf"),
            47140,
            &full,
        );
        for flag in [
            "--kv-unified",
            "-ctk",
            "-ctv",
            "-b",
            "-ub",
            "--cache-reuse",
            "--cache-ram",
            "--reasoning-budget",
            "--image-min-tokens",
            "--image-max-tokens",
            "--flash-attn",
            "--parallel",
            "--ctx-size",
            "-ngl",
        ] {
            assert!(args_full.contains(&flag.to_string()), "missing {flag}");
        }
        let reuse_pos = args_full.iter().position(|a| a == "--cache-reuse").unwrap();
        assert_eq!(args_full[reuse_pos + 1], "256");
        let ctk_pos = args_full.iter().position(|a| a == "-ctk").unwrap();
        assert_eq!(args_full[ctk_pos + 1], "f16");
        let ctv_pos = args_full.iter().position(|a| a == "-ctv").unwrap();
        assert_eq!(args_full[ctv_pos + 1], "f16");
        let args_low_mem = build_llama_server_args_with_kv(
            &OVIS_OCR3_PROFILE,
            Path::new("/m/OvisOCR3.Q4_K_M.gguf"),
            Path::new("/m/OvisOCR3.mmproj-Q8_0.gguf"),
            47140,
            &full,
            false,
        );
        let ctk_low = args_low_mem.iter().position(|a| a == "-ctk").unwrap();
        assert_eq!(args_low_mem[ctk_low + 1], "q8_0");
        let ram_pos = args_full.iter().position(|a| a == "--cache-ram").unwrap();
        let expected_ram = if detected_host_memory_mb() >= 24_576 {
            "1024"
        } else {
            "512"
        };
        assert_eq!(args_full[ram_pos + 1], expected_ram);
        assert_eq!(
            parse_llama_server_build_num("version: 12503 (abc123)"),
            Some(12503)
        );
        assert_eq!(
            parse_llama_server_build_num("llama.cpp b12504 metal"),
            Some(12504)
        );
        let old = LlamaServerCapabilities::from_help_text("--model FILE\n--port N\n");
        let args_old = build_llama_server_args(
            &OVIS_OCR3_PROFILE,
            Path::new("/m/OvisOCR3.Q4_K_M.gguf"),
            Path::new("/m/OvisOCR3.mmproj-bf16.gguf"),
            47140,
            &old,
        );
        for opt in [
            "--kv-unified",
            "-ctk",
            "-ctv",
            "-b",
            "-ub",
            "--cache-reuse",
            "--cache-ram",
            "--reasoning-budget",
            "--image-min-tokens",
            "--image-max-tokens",
        ] {
            assert!(!args_old.contains(&opt.to_string()));
        }
    }

    #[cfg(unix)]
    #[test]
    fn weight_discovery_supports_both_catalog_and_hf_variant_dirs_and_rejects_symlinks() {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/test_tmp")
            .join(format!("vlm_weights_{}", uuid::Uuid::new_v4()));
        let (catalog_dir, variant_dir, outside) = (
            root.join("OvisOCR3-GGUF"),
            root.join("prithivMLmods--ATH-MaaS-OvisOCR3-GGUF"),
            root.join("outside"),
        );
        for d in [&catalog_dir, &variant_dir, &outside] {
            std::fs::create_dir_all(d).unwrap();
        }
        std::fs::write(catalog_dir.join("OvisOCR3.Q4_K_M.gguf"), vec![1u8; 2048]).unwrap();
        std::fs::write(
            catalog_dir.join("OvisOCR3.mmproj-bf16.gguf"),
            vec![2u8; 2048],
        )
        .unwrap();
        std::fs::write(variant_dir.join("OvisOCR3.Q8_0.gguf"), vec![3u8; 2048]).unwrap();

        let q4 =
            resolve_local_vlm_weights(&OVIS_OCR3_PROFILE, Some("OvisOCR3-Q4_K_M"), &root).unwrap();
        assert!(
            q4.model_path.ends_with("OvisOCR3.Q4_K_M.gguf")
                && q4.mmproj_path.ends_with("OvisOCR3.mmproj-bf16.gguf")
        );
        let q8 =
            resolve_local_vlm_weights(&OVIS_OCR3_PROFILE, Some("OvisOCR3-Q8_0"), &root).unwrap();
        assert!(q8.model_path.ends_with("OvisOCR3.Q8_0.gguf"));

        let outside_q6 = outside.join("OvisOCR3.Q6_K.gguf");
        std::fs::write(&outside_q6, vec![4u8; 2048]).unwrap();
        std::os::unix::fs::symlink(&outside_q6, variant_dir.join("OvisOCR3.Q6_K.gguf")).unwrap();
        assert!(
            resolve_local_vlm_weights(&OVIS_OCR3_PROFILE, Some("OvisOCR3-Q6_K"), &root)
                .unwrap()
                .model_path
                .ends_with("OvisOCR3.Q4_K_M.gguf")
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn binary_discovery_scans_any_python3_minor_and_env_override() {
        use std::os::unix::fs::PermissionsExt;
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/test_tmp")
            .join(format!("vlm_bin_{}", uuid::Uuid::new_v4()));
        let venv = root.join("venv");
        let bin = venv.join("lib/python3.13/site-packages/mineru_llama_cpp/bin/llama-server");
        std::fs::create_dir_all(bin.parent().unwrap()).unwrap();
        std::fs::write(&bin, "#!/bin/sh\nexit 0\n").unwrap();
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(
            resolve_llama_server_binary_in(None, &[venv], &[]).as_deref(),
            Some(bin.as_path())
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn external_override_and_idle_guard_behave_correctly() {
        assert!(LocalVlmRuntimeManager::external_endpoint_override(
            &OVIS_OCR3_PROFILE,
            Some("http://127.0.0.1:47140/v1")
        )
        .is_none());
        assert_eq!(
            LocalVlmRuntimeManager::external_endpoint_override(
                &OVIS_OCR3_PROFILE,
                Some("http://127.0.0.1:19999/v1/")
            )
            .as_deref(),
            Some("http://127.0.0.1:19999/v1")
        );
        let mgr = LocalVlmRuntimeManager::new();
        {
            let _g = mgr.acquire_in_flight();
            assert_eq!(mgr.in_flight_count(), 1);
        }
        assert_eq!(mgr.in_flight_count(), 0);
        assert!(mgr.last_used_ms() > 0);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn local_vlm_manager_quant_switch_restarts_and_idle_unload_respects_in_flight() {
        use std::os::unix::fs::PermissionsExt;
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/test_tmp")
            .join(format!("vlm_mgr_lifecycle_{}", uuid::Uuid::new_v4()));
        let cat = root.join("OvisOCR3-GGUF");
        std::fs::create_dir_all(&cat).unwrap();
        std::fs::write(cat.join("OvisOCR3.Q4_K_M.gguf"), vec![1u8; 2048]).unwrap();
        std::fs::write(cat.join("OvisOCR3.Q8_0.gguf"), vec![2u8; 2048]).unwrap();
        std::fs::write(cat.join("OvisOCR3.mmproj-bf16.gguf"), vec![3u8; 2048]).unwrap();
        let sleeper = root.join("fake_llama.sh");
        std::fs::write(&sleeper, "#!/bin/sh\nsleep 30\n").unwrap();
        std::fs::set_permissions(&sleeper, std::fs::Permissions::from_mode(0o755)).unwrap();

        let q4 =
            resolve_local_vlm_weights(&OVIS_OCR3_PROFILE, Some("OvisOCR3-Q4_K_M"), &root).unwrap();
        let q8 =
            resolve_local_vlm_weights(&OVIS_OCR3_PROFILE, Some("OvisOCR3-Q8_0"), &root).unwrap();
        assert_ne!(q4.model_path, q8.model_path);

        let mut mgr = LocalVlmRuntimeManager::new();
        mgr.server
            .spawn(
                &sleeper,
                &[],
                &BTreeMap::new(),
                &SubprocessProxyEnv::default(),
                true,
                None,
            )
            .unwrap();
        mgr.active_signature = Some(LoadedVlmSignature {
            profile_id: OVIS_OCR3_PROFILE.id.into(),
            model_path: q4.model_path,
            mmproj_path: q4.mmproj_path,
            parallel: 6,
            port: 47140,
        });
        assert!(mgr.is_running());

        // Parallel override updates effective_parallel and clamps to [1, 8].
        mgr.set_parallel_override(Some(3));
        assert_eq!(mgr.effective_parallel(&OVIS_OCR3_PROFILE), 3);
        mgr.set_parallel_override(Some(99));
        assert_eq!(mgr.effective_parallel(&OVIS_OCR3_PROFILE), 8);
        mgr.set_parallel_override(None);

        {
            let _guard = mgr.acquire_in_flight();
            mgr.last_used_ms.store(1, Ordering::Relaxed);
            assert!(!mgr.stop_if_idle(1).await && mgr.is_running());
        }
        mgr.last_used_ms.store(1, Ordering::Relaxed);
        assert!(mgr.stop_if_idle(1).await && !mgr.is_running() && mgr.active_signature().is_none());

        let locked = HttpClient::new(Arc::new(std::sync::atomic::AtomicBool::new(true))).unwrap();
        let shared = Arc::new(tokio::sync::Mutex::new(LocalVlmRuntimeManager::new()));
        let err = ensure_local_vlm_ready(
            &shared,
            &OVIS_OCR3_PROFILE,
            Some("OvisOCR3-Q4_K_M"),
            Some("https://remote.example.com/v1"),
            &root,
            &locked,
            Duration::from_secs(2),
            CancellationToken::new(),
        )
        .await
        .unwrap_err();
        assert!(matches!(err, LocalServerError::Spawn(ref m) if m.contains("严格离线锁")));

        let (ext_url, ext_weights, ext_guard) = ensure_local_vlm_ready(
            &shared,
            &OVIS_OCR3_PROFILE,
            Some("OvisOCR3-Q8_0"),
            Some("http://127.0.0.1:19090/v1"),
            &root,
            &locked,
            Duration::from_secs(2),
            CancellationToken::new(),
        )
        .await
        .unwrap();
        assert_eq!(ext_url, "http://127.0.0.1:19090/v1");
        assert_eq!(ext_weights.active_model_id, "OvisOCR3-Q8_0");
        assert_eq!(shared.lock().await.in_flight_count(), 1);
        drop(ext_guard);
        assert_eq!(shared.lock().await.in_flight_count(), 0);
        assert!(!shared.lock().await.is_running());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn resolve_local_vlm_weights_rejects_stq_and_reports_honest_active_model_id() {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/test_tmp")
            .join(format!("vlm_stq_honest_{}", uuid::Uuid::new_v4()));
        let cat = root.join("OvisOCR3-GGUF");
        std::fs::create_dir_all(&cat).unwrap();
        std::fs::write(cat.join("OvisOCR3.Q4_K_M.gguf"), vec![1u8; 2048]).unwrap();
        std::fs::write(cat.join("OvisOCR3.mmproj-bf16.gguf"), vec![2u8; 2048]).unwrap();
        std::fs::write(cat.join("OvisOCR3.1.25Bit-STQ.gguf"), vec![3u8; 2048]).unwrap();

        // Requesting Q8_0 when only Q4_K_M is installed must fall back AND report actual Q4_K_M!
        let resolved =
            resolve_local_vlm_weights(&OVIS_OCR3_PROFILE, Some("OvisOCR3-Q8_0"), &root).unwrap();
        assert!(resolved.model_path.ends_with("OvisOCR3.Q4_K_M.gguf"));
        assert_eq!(resolved.active_model_id, "OvisOCR3-Q4_K_M");

        // Unsafe STQ quant must never be selected even if requested.
        let stq =
            resolve_local_vlm_weights(&OVIS_OCR3_PROFILE, Some("OvisOCR3-1.25Bit"), &root).unwrap();
        assert!(stq.model_path.ends_with("OvisOCR3.Q4_K_M.gguf"));
        assert_eq!(stq.active_model_id, "OvisOCR3-Q4_K_M");

        // If ONLY an unsafe STQ file + mmproj exist, resolution must fail with MissingWeights.
        std::fs::remove_file(cat.join("OvisOCR3.Q4_K_M.gguf")).unwrap();
        assert!(matches!(
            resolve_local_vlm_weights(&OVIS_OCR3_PROFILE, None, &root),
            Err(LocalServerError::MissingWeights(_))
        ));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn concurrent_cold_start_and_in_flight_quant_switch_are_race_free() {
        use std::os::unix::fs::PermissionsExt;
        use tokio::net::TcpListener as TokioListener;

        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/test_tmp")
            .join(format!("vlm_conc_race_{}", uuid::Uuid::new_v4()));
        let cat = root.join("OvisOCR3-GGUF");
        std::fs::create_dir_all(&cat).unwrap();
        std::fs::write(cat.join("OvisOCR3.Q4_K_M.gguf"), vec![1u8; 2048]).unwrap();
        std::fs::write(cat.join("OvisOCR3.Q8_0.gguf"), vec![2u8; 2048]).unwrap();
        std::fs::write(cat.join("OvisOCR3.mmproj-bf16.gguf"), vec![3u8; 2048]).unwrap();

        // Bind a fake `/health` HTTP server on an ephemeral port and occupy it directly,
        // while pointing a tiny mock `llama-server` script that serves `/health` on `--port`
        // after a 250ms boot delay AND increments a spawn counter file!
        let spawn_log = root.join("spawns.log");
        let mock_bin = root.join("mock_llama_server.py");
        std::fs::write(
            &mock_bin,
            format!(
                r#"#!/usr/bin/env python3
import http.server, socketserver, sys, time
if "--help" in sys.argv:
    print("--kv-unified --reasoning-budget --image-min-tokens --image-max-tokens")
    sys.exit(0)
port = int(sys.argv[sys.argv.index("--port") + 1])
with open({log:?}, "a") as f:
    f.write(f"spawn port={{port}}\n")
time.sleep(0.25)
class H(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        self.send_response(200)
        self.send_header("Content-Length", "2")
        self.end_headers()
        self.wfile.write(b"ok")
    def log_message(self, *args):
        pass
class S(socketserver.TCPServer):
    allow_reuse_address = True
with S(("127.0.0.1", port), H) as httpd:
    httpd.serve_forever()
"#,
                log = spawn_log.display().to_string()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&mock_bin, std::fs::Permissions::from_mode(0o755)).unwrap();

        // Occupy a dedicated test profile port so ephemeral fallback is also exercised!
        let blocker = TokioListener::bind("127.0.0.1:0").await.unwrap();
        let blocked_port = blocker.local_addr().unwrap().port();
        let mut test_profile = OVIS_OCR3_PROFILE;
        test_profile.default_port = blocked_port;

        let prev_env = std::env::var_os("FOLIO_LLAMA_SERVER_BIN");
        std::env::set_var("FOLIO_LLAMA_SERVER_BIN", &mock_bin);

        let http = HttpClient::new(Arc::new(std::sync::atomic::AtomicBool::new(true))).unwrap();
        let mgr = Arc::new(tokio::sync::Mutex::new(LocalVlmRuntimeManager::new()));

        // 1) Two concurrent cold starts with identical quant must spawn ONLY ONCE and both succeed.
        let (r1, r2) = tokio::join!(
            ensure_local_vlm_ready(
                &mgr,
                &test_profile,
                Some("OvisOCR3-Q4_K_M"),
                None,
                &root,
                &http,
                Duration::from_secs(10),
                CancellationToken::new(),
            ),
            ensure_local_vlm_ready(
                &mgr,
                &test_profile,
                Some("OvisOCR3-Q4_K_M"),
                None,
                &root,
                &http,
                Duration::from_secs(10),
                CancellationToken::new(),
            ),
        );
        let (url1, w1, g1) = r1.unwrap();
        let (url2, w2, g2) = r2.unwrap();
        assert_eq!(url1, url2);
        assert_eq!(w1.active_model_id, "OvisOCR3-Q4_K_M");
        assert_eq!(w2.active_model_id, "OvisOCR3-Q4_K_M");
        assert_ne!(mgr.lock().await.active_port(), 0);
        assert_ne!(mgr.lock().await.active_port(), blocked_port);
        assert_eq!(mgr.lock().await.in_flight_count(), 2);
        let spawns_after_cold = std::fs::read_to_string(&spawn_log).unwrap().lines().count();
        assert_eq!(
            spawns_after_cold, 1,
            "concurrent cold start must spawn exactly 1 server"
        );

        // 2) Start a quant switch to Q8_0 while g1 is still held: it MUST wait until g1 drops!
        drop(g2);
        let mgr_sw = Arc::clone(&mgr);
        let http_sw = http.clone();
        let root_sw = root.clone();
        let sw_task = tokio::spawn(async move {
            ensure_local_vlm_ready(
                &mgr_sw,
                &test_profile,
                Some("OvisOCR3-Q8_0"),
                None,
                &root_sw,
                &http_sw,
                Duration::from_secs(10),
                CancellationToken::new(),
            )
            .await
        });

        tokio::time::sleep(Duration::from_millis(120)).await;
        // While g1 is still held, the Q4_K_M server must still be alive (spawns still == 1).
        assert_eq!(
            std::fs::read_to_string(&spawn_log).unwrap().lines().count(),
            1,
            "quant switch must wait for in-flight request to finish before stopping server"
        );
        drop(g1);

        let (_url_q8, w_q8, g_q8) = sw_task.await.unwrap().unwrap();
        assert_eq!(w_q8.active_model_id, "OvisOCR3-Q8_0");
        assert_eq!(
            std::fs::read_to_string(&spawn_log).unwrap().lines().count(),
            2
        );
        drop(g_q8);

        // Ensure active_port_handle reflects live port and resets to 0 on stop().
        let port_handle = mgr.lock().await.active_port_handle();
        assert_ne!(port_handle.load(Ordering::Acquire), 0);
        mgr.lock().await.stop().await;
        assert_eq!(port_handle.load(Ordering::Acquire), 0);

        match prev_env {
            Some(v) => std::env::set_var("FOLIO_LLAMA_SERVER_BIN", v),
            None => std::env::remove_var("FOLIO_LLAMA_SERVER_BIN"),
        }
        drop(blocker);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn occupied_port_is_reported_and_not_reclaimed() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        assert!(reclaim_listener(port, "llama-server").is_err());
        tokio::net::TcpStream::connect(listener.local_addr().unwrap())
            .await
            .unwrap();
    }

    #[test]
    fn recommended_vlm_parallel_and_ctx_scale_with_ram() {
        assert_eq!(recommended_vlm_parallel(8_192), 4);
        assert_eq!(recommended_vlm_parallel(16_384), 6);
        assert_eq!(recommended_vlm_parallel(24_576), 8);
        assert_eq!(recommended_vlm_parallel(65_536), 8);
        assert_eq!(recommended_vlm_ctx(2), 8_192);
        assert_eq!(recommended_vlm_ctx(4), 10_240);
        assert_eq!(recommended_vlm_ctx(6), 12_288);
        assert_eq!(recommended_vlm_ctx(8), 16_384);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn fast_ready_cache_skips_health_and_invalidate_forces_recheck() {
        use std::os::unix::fs::PermissionsExt;
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/test_tmp")
            .join(format!("vlm_fast_ready_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let sleeper = root.join("fake_llama.sh");
        std::fs::write(&sleeper, "#!/bin/sh\nsleep 30\n").unwrap();
        std::fs::set_permissions(&sleeper, std::fs::Permissions::from_mode(0o755)).unwrap();

        let weights = ResolvedVlmWeights {
            model_path: root.join("m.gguf"),
            mmproj_path: root.join("mm.gguf"),
            active_model_id: "OvisOCR3-Q4_K_M".into(),
        };
        let mut mgr = LocalVlmRuntimeManager::new();
        mgr.server
            .spawn(
                &sleeper,
                &[],
                &BTreeMap::new(),
                &SubprocessProxyEnv::default(),
                true,
                None,
            )
            .unwrap();
        // Deliberately point at an unbound port so any HTTP /health roundtrip would fail!
        let par = mgr.effective_parallel(&OVIS_OCR3_PROFILE);
        mgr.record_fast_ready(
            OVIS_OCR3_PROFILE.id,
            &root,
            Some("OvisOCR3-Q4_K_M".into()),
            par,
            "http://127.0.0.1:1/v1",
            &weights,
        );
        let shared = Arc::new(tokio::sync::Mutex::new(mgr));
        let http = HttpClient::new(Arc::new(std::sync::atomic::AtomicBool::new(true))).unwrap();
        let t0 = Instant::now();
        let (url, w, g) = ensure_local_vlm_ready(
            &shared,
            &OVIS_OCR3_PROFILE,
            Some("OvisOCR3-Q4_K_M"),
            None,
            &root,
            &http,
            Duration::from_secs(2),
            CancellationToken::new(),
        )
        .await
        .unwrap();
        assert!(t0.elapsed() < Duration::from_millis(50));
        assert_eq!(url, "http://127.0.0.1:1/v1");
        assert_eq!(w.active_model_id, "OvisOCR3-Q4_K_M");
        drop(g);

        shared.lock().await.invalidate_fast_path();
        let err = ensure_local_vlm_ready(
            &shared,
            &OVIS_OCR3_PROFILE,
            Some("OvisOCR3-Q4_K_M"),
            None,
            &root,
            &http,
            Duration::from_secs(1),
            CancellationToken::new(),
        )
        .await;
        assert!(matches!(err, Err(LocalServerError::MissingWeights(_))));
        shared.lock().await.stop().await;
        let _ = std::fs::remove_dir_all(&root);
    }
}

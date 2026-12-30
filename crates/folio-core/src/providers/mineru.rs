use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use thiserror::Error;
use tokio_util::sync::CancellationToken;

use crate::core::engine_config::{MinerUSmallBackend, MinerUTierCeiling, MinerUVlmEngine};
use crate::core::http::{
    check_outbound_allowed, is_loopback_or_unix_url, HttpClient, HttpError, SubprocessProxyEnv,
};
use crate::core::parse_leading_u32;
use crate::core::types::{MinerUPackChoice, ModelSource, ParseTier};
use crate::providers::local_server::{
    reclaim_listener, wait_ready_unlocked, LocalServerError, ManagedLocalServer,
};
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

impl From<LocalServerError> for MinerUError {
    fn from(err: LocalServerError) -> Self {
        match err {
            LocalServerError::Spawn(s)
            | LocalServerError::MissingBinary(s)
            | LocalServerError::MissingWeights(s) => Self::Spawn(s),
            LocalServerError::HealthTimeout(s) => Self::HealthTimeout(s),
            LocalServerError::Canceled => Self::Canceled,
            LocalServerError::Io(e) => Self::Io(e),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MinerUHealthStatus {
    pub reachable: bool,
    pub status: String,
    pub version: Option<String>,
    pub device: Option<String>,
    pub endpoint: String,
}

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
    pub model_dir: PathBuf,
    pub model_source: ModelSource,
    pub vlm_server_url: Option<String>,
    pub disable_image_analysis: bool,
    pub p_cores: u32,
    pub pdf_render_dpi: u32,
    pub auto_upscale: bool,
    pub processing_window_size: u32,
    pub max_concurrent_windows: u32,
    pub tier_ceiling: MinerUTierCeiling,
    pub small_backend: MinerUSmallBackend,
    pub vlm_engine: MinerUVlmEngine,
    #[serde(default)]
    pub offline_lock: bool,
    #[serde(skip)]
    pub proxy_env: SubprocessProxyEnv,
}

fn parse_shebang_python(script: &Path) -> Option<PathBuf> {
    use std::io::Read;
    let mut buf = [0u8; 512];
    let n = std::fs::File::open(script).ok()?.read(&mut buf).ok()?;
    let mut lines = std::str::from_utf8(&buf[..n]).ok()?.lines();
    let rest = lines.next()?.trim().strip_prefix("#!")?.trim();
    let path = if rest == "/bin/sh" {
        let s = lines.next()?;
        let after = &s[s.find("exec' \"")? + 7..];
        PathBuf::from(&after[..after.find('"')?])
    } else {
        PathBuf::from(rest.split_whitespace().next()?)
    };
    path.is_absolute().then_some(path)
}

pub fn mineru_version_near(api_bin: &Path) -> Option<String> {
    let mut roots = Vec::new();
    let mut add = |bin: &Path| {
        if let Some(v) = bin.parent().and_then(Path::parent).map(Path::to_path_buf) {
            if !roots.contains(&v) {
                roots.push(v);
            }
        }
    };
    for cand in [
        Some(api_bin.to_path_buf()),
        std::fs::canonicalize(api_bin).ok(),
    ]
    .into_iter()
    .flatten()
    {
        add(&cand);
        if let Some(py) = parse_shebang_python(&cand) {
            add(&py);
            if let Ok(cp) = std::fs::canonicalize(&py) {
                add(&cp);
            }
        }
    }
    roots.into_iter().find_map(|venv| {
        std::fs::read_dir(venv.join("lib"))
            .into_iter()
            .flatten()
            .flatten()
            .find_map(|ent| {
                std::fs::read_dir(ent.path().join("site-packages"))
                    .into_iter()
                    .flatten()
                    .flatten()
                    .find_map(|pkg| {
                        let n = pkg.file_name().to_string_lossy().into_owned();
                        if !(n.starts_with("mineru-") && n.ends_with(".dist-info")) {
                            return None;
                        }
                        std::fs::read_to_string(pkg.path().join("METADATA"))
                            .ok()?
                            .lines()
                            .find_map(|l| l.strip_prefix("Version: ").map(str::trim))
                            .filter(|v| !v.is_empty())
                            .map(str::to_string)
                    })
            })
    })
}

pub fn mineru_version_supported(version: Option<&str>) -> bool {
    let Some(raw) = version.map(str::trim).filter(|s| !s.is_empty()) else {
        return false;
    };
    let mut p = raw.split('.');
    let Some(maj) = p.next().and_then(parse_leading_u32) else {
        return false;
    };
    maj > 4 || (maj == 4 && p.next().and_then(parse_leading_u32).unwrap_or(0) >= 5)
}

fn mineru_candidate_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    let mut add = |p: PathBuf| {
        if !p.as_os_str().is_empty() && !dirs.contains(&p) {
            dirs.push(p);
        }
    };
    let home = std::env::var_os("HOME").map(PathBuf::from);
    if let Some(h) = &home {
        add(h.join("mineru-venv/bin"));
        add(h.join(".local/bin"));
    }
    if let Some(p) = std::env::var_os("PATH") {
        std::env::split_paths(&p).for_each(&mut add);
    }
    if let Some(h) = &home {
        add(h.join(".venv/bin"));
    }
    add(PathBuf::from("/opt/homebrew/bin"));
    add(PathBuf::from("/usr/local/bin"));
    dirs
}

fn explicit_mineru_env_bin() -> Option<PathBuf> {
    std::env::var("MINERU_API_BIN")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
}

fn resolve_mineru_api_binary_in(explicit: Option<&Path>, dirs: &[PathBuf]) -> PathBuf {
    if let Some(p) = explicit.filter(|p| p.is_file()) {
        return p.to_path_buf();
    }
    let mut first = None;
    for cand in dirs
        .iter()
        .map(|d| d.join("mineru-api"))
        .filter(|c| c.is_file())
    {
        first.get_or_insert_with(|| cand.clone());
        if mineru_version_supported(mineru_version_near(&cand).as_deref()) {
            return cand;
        }
    }
    first.unwrap_or_else(|| PathBuf::from("mineru-api"))
}

fn should_reresolve_mineru_binary(cur: &Path) -> bool {
    !cur.is_file()
        || match mineru_version_near(cur) {
            Some(v) => !mineru_version_supported(Some(&v)),
            None => cur.file_name().and_then(|n| n.to_str()) == Some("mineru-api"),
        }
}

fn resolve_upgraded_binary_in(cur: &Path, explicit: Option<&Path>, dirs: &[PathBuf]) -> PathBuf {
    if !should_reresolve_mineru_binary(cur) {
        return cur.to_path_buf();
    }
    let res = resolve_mineru_api_binary_in(explicit, dirs);
    if !cur.is_file()
        || (res.is_file() && mineru_version_supported(mineru_version_near(&res).as_deref()))
    {
        res
    } else {
        cur.to_path_buf()
    }
}

pub fn resolve_mineru_api_binary() -> PathBuf {
    resolve_mineru_api_binary_in(
        explicit_mineru_env_bin().as_deref(),
        &mineru_candidate_dirs(),
    )
}

pub fn effective_mineru_tier_ceiling(
    engine_ceiling: ParseTier,
    default_tier: ParseTier,
    pack_choice: MinerUPackChoice,
    vlm_installed: bool,
    small_installed: bool,
    has_external_vlm_url: bool,
    offline_lock: bool,
) -> ParseTier {
    let req = engine_ceiling.max(default_tier);
    if !has_external_vlm_url
        && !vlm_installed
        && (pack_choice == MinerUPackChoice::SmallOnly || offline_lock)
    {
        if small_installed {
            req.min(ParseTier::Basic)
        } else {
            ParseTier::Flash
        }
    } else {
        req
    }
}

pub const DEFAULT_MINERU_PORT: u16 = 47130;

impl MinerULaunchConfig {
    pub fn default_m1_pro_16gb(mineru_home: PathBuf, api_key: String) -> Self {
        Self {
            binary_path: resolve_mineru_api_binary(),
            host: "127.0.0.1".into(),
            port: DEFAULT_MINERU_PORT,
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
            processing_window_size: 8,
            max_concurrent_windows: 1,
            tier_ceiling: MinerUTierCeiling::Standard,
            small_backend: MinerUSmallBackend::Onnx,
            vlm_engine: MinerUVlmEngine::LlamaCpp,
            offline_lock: false,
            proxy_env: SubprocessProxyEnv::default(),
        }
    }
    pub fn effective_model_source(&self) -> ModelSource {
        if self.offline_lock {
            ModelSource::Local
        } else {
            self.model_source
        }
    }
    pub fn base_url(&self) -> String {
        format!("http://{}:{}/v1", self.host, self.port)
    }
    pub fn apply_engine_config(&mut self, engine: &crate::core::engine_config::FolioEngineConfig) {
        let m = &engine.mineru;
        (self.tier_ceiling, self.small_backend, self.vlm_engine) =
            (m.tier_ceiling, m.small_backend, m.vlm_engine);
        (self.preload_models, self.disable_image_analysis) = (m.preload_models, !m.image_analysis);
        (self.pdf_render_dpi, self.auto_upscale) = (m.pdf_render_dpi, m.auto_upscale);
        (self.processing_window_size, self.max_concurrent_windows) =
            (m.processing_window_size, m.max_concurrent_windows);
    }
}

pub fn build_mineru_api_args(cfg: &MinerULaunchConfig) -> Vec<String> {
    let mut args = vec![
        "--host".into(),
        cfg.host.clone(),
        "--port".into(),
        cfg.port.to_string(),
        "--tier".into(),
        cfg.tier_ceiling.as_mineru_tier().into(),
        "--concurrency".into(),
        cfg.concurrency.max(1).to_string(),
    ];
    if cfg.preload_models {
        args.push("--preload-models".into());
    }
    if !cfg.api_key.trim().is_empty() {
        args.extend(["--api-key".into(), cfg.api_key.clone()]);
    }
    if let Some(url) = cfg
        .vlm_server_url
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        if !cfg.offline_lock || url::Url::parse(url).is_ok_and(|u| is_loopback_or_unix_url(&u)) {
            args.extend(["--vlm-server-url".into(), url.into()]);
        }
    }
    if cfg.disable_image_analysis {
        args.push("--disable-image-analysis".into());
    }
    args
}

pub fn build_mineru_env(cfg: &MinerULaunchConfig) -> BTreeMap<String, String> {
    let mut env = BTreeMap::from([
        ("MINERU_HOME".into(), cfg.mineru_home.display().to_string()),
        ("MINERU_TELEMETRY_DISABLED".into(), "1".into()),
        (
            "MINERU_PROCESSING_WINDOW_SIZE".into(),
            cfg.processing_window_size.to_string(),
        ),
        (
            "MINERU_MAX_CONCURRENT_WINDOWS".into(),
            cfg.max_concurrent_windows.max(1).to_string(),
        ),
        (
            "MINERU_PDF_RENDER_THREADS".into(),
            cfg.p_cores.clamp(1, 6).to_string(),
        ),
        ("MINERU_CPU_NUM_THREADS".into(), "4".into()),
        ("MINERU_INTRA_OP_NUM_THREADS".into(), "4".into()),
        ("MINERU_INTER_OP_NUM_THREADS".into(), "1".into()),
        (
            "MINERU_PDF_RENDER_DPI".into(),
            cfg.pdf_render_dpi.to_string(),
        ),
        (
            "MINERU_PDF_AUTO_UPSCALE".into(),
            if cfg.auto_upscale { "1" } else { "0" }.into(),
        ),
        ("PYTORCH_MPS_HIGH_WATERMARK_RATIO".into(), "0.7".into()),
        ("PYTORCH_MPS_LOW_WATERMARK_RATIO".into(), "0.6".into()),
        ("PYTORCH_ENABLE_MPS_FALLBACK".into(), "1".into()),
    ]);
    env.extend(mirror_env_vars(cfg.effective_model_source()));
    if cfg.offline_lock {
        env.extend([
            ("MINERU_MODEL_SOURCE".into(), "local".into()),
            ("HF_HUB_OFFLINE".into(), "1".into()),
        ]);
    } else {
        env.extend(cfg.proxy_env.set_vars.iter().cloned());
    }
    env
}

pub async fn check_mineru_health_endpoint(http: &HttpClient, base_url: &str) -> MinerUHealthStatus {
    let endpoint = format!("{}/health", base_url.trim_end_matches('/'));
    let failed = |status| MinerUHealthStatus {
        reachable: false,
        status,
        version: None,
        device: None,
        endpoint: endpoint.clone(),
    };
    let Ok(req) = http.request(reqwest::Method::GET, &endpoint) else {
        return failed("invalid health url".into());
    };
    match req.timeout(Duration::from_secs(3)).send().await {
        Ok(r) if r.status().is_success() => {
            let b = r.json::<serde_json::Value>().await.unwrap_or_default();
            MinerUHealthStatus {
                reachable: true,
                status: b["status"].as_str().unwrap_or("ok").into(),
                version: b["version"].as_str().map(str::to_string),
                device: b["runtime"]["device"].as_str().map(str::to_string),
                endpoint,
            }
        }
        Ok(r) => failed(format!("HTTP {}", r.status().as_u16())),
        Err(e) => failed(e.to_string()),
    }
}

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
    resp.json::<serde_json::Value>().await.unwrap_or_default()["data"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|i| i["id"].as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}

async fn wait_mineru_ready_impl<'a, C, L>(
    base_url: String,
    http: HttpClient,
    check_exited: C,
    last_stderr_tail: L,
    timeout: Duration,
    cancel: CancellationToken,
) -> Result<MinerUHealthStatus, MinerUError>
where
    C: FnMut() -> std::pin::Pin<Box<dyn std::future::Future<Output = Option<String>> + Send + 'a>>,
    L: FnMut() -> std::pin::Pin<Box<dyn std::future::Future<Output = Vec<String>> + Send + 'a>>,
{
    wait_ready_unlocked(
        move || {
            let (h, b) = (http.clone(), base_url.clone());
            async move {
                let s = check_mineru_health_endpoint(&h, &b).await;
                (s.reachable && s.status == "ok", s)
            }
        },
        check_exited,
        last_stderr_tail,
        timeout,
        cancel,
        |s, tail| {
            let note = if tail.is_empty() {
                String::new()
            } else {
                format!("；stderr 尾部：{}", tail.join(" | "))
            };
            format!("{}（最后状态：{}{}）", s.endpoint, s.status, note)
        },
    )
    .await
    .map_err(Into::into)
}

pub async fn wait_mineru_ready_unlocked(
    manager: &tokio::sync::Mutex<MinerUManager>,
    http: &HttpClient,
    base_url: &str,
    timeout: Duration,
    cancel: CancellationToken,
) -> Result<MinerUHealthStatus, MinerUError> {
    wait_mineru_ready_impl(
        base_url.into(),
        http.clone(),
        || Box::pin(async { manager.lock().await.check_exited() }),
        || Box::pin(async { manager.lock().await.last_stderr_tail() }),
        timeout,
        cancel,
    )
    .await
}

pub struct MinerUManager {
    config: MinerULaunchConfig,
    server: ManagedLocalServer,
}

impl MinerUManager {
    pub fn new(config: MinerULaunchConfig) -> Self {
        Self {
            config,
            server: ManagedLocalServer::new(),
        }
    }
    pub fn config(&self) -> &MinerULaunchConfig {
        &self.config
    }
    pub fn set_config(&mut self, config: MinerULaunchConfig) {
        self.config = config;
    }
    pub fn last_stderr_tail(&self) -> Vec<String> {
        self.server.last_stderr_tail()
    }
    pub fn is_running(&mut self) -> bool {
        self.server.is_running()
    }
    pub fn pid(&mut self) -> Option<u32> {
        self.server.pid()
    }
    pub fn check_exited(&mut self) -> Option<String> {
        self.server.check_exited()
    }

    pub fn start(&mut self) -> Result<(), MinerUError> {
        if self.is_running() {
            return Ok(());
        }
        if let Err(e) = std::net::TcpListener::bind((self.config.host.as_str(), self.config.port)) {
            if self.config.port != DEFAULT_MINERU_PORT {
                return Err(MinerUError::Spawn(format!(
                    "无法使用端口 {}（可能已被占用）: {e}",
                    self.config.port
                )));
            }
            let fallback = std::net::TcpListener::bind((self.config.host.as_str(), 0))
                .map_err(|fe| MinerUError::Spawn(format!("无法分配可用本地端口: {fe}")))?;
            let port = fallback
                .local_addr()
                .map_err(|fe| MinerUError::Spawn(format!("无法读取分配的本地端口: {fe}")))?
                .port();
            drop(fallback);
            self.config.port = port;
        }
        if should_reresolve_mineru_binary(&self.config.binary_path) {
            self.config.binary_path = resolve_upgraded_binary_in(
                &self.config.binary_path,
                explicit_mineru_env_bin().as_deref(),
                &mineru_candidate_dirs(),
            );
        }
        prepare_mineru_runtime(&self.config)?;
        self.server.spawn(
            &self.config.binary_path,
            &build_mineru_api_args(&self.config),
            &build_mineru_env(&self.config),
            &self.config.proxy_env,
            self.config.offline_lock,
            None,
        )?;
        Ok(())
    }

    pub async fn wait_ready(
        &mut self,
        http: &HttpClient,
        timeout: Duration,
    ) -> Result<MinerUHealthStatus, MinerUError> {
        let server = std::cell::RefCell::new(&mut self.server);
        wait_mineru_ready_impl(
            self.config.base_url(),
            http.clone(),
            || Box::pin(std::future::ready(server.borrow_mut().check_exited())),
            || Box::pin(std::future::ready(server.borrow().last_stderr_tail())),
            timeout,
            CancellationToken::new(),
        )
        .await
    }

    pub async fn stop(&mut self) {
        self.server.stop(None).await;
    }
}

pub fn reclaim_mineru_listener(port: u16) -> Result<(), MinerUError> {
    reclaim_listener(port, "mineru-api").map_err(Into::into)
}

pub fn prepare_mineru_runtime(cfg: &MinerULaunchConfig) -> Result<(), MinerUError> {
    if cfg.offline_lock {
        if let Some(raw) = cfg
            .vlm_server_url
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            check_outbound_allowed(&url::Url::parse(raw).map_err(HttpError::from)?, true)?;
        }
    }
    std::fs::create_dir_all(&cfg.mineru_home)?;
    std::fs::create_dir_all(&cfg.model_dir)?;
    sync_mineru_packs(&mineru_models_dir(), &cfg.model_dir)?;
    let source = match cfg.effective_model_source() {
        ModelSource::Modelscope => "modelscope",
        ModelSource::Local => "local",
        _ => "huggingface",
    };
    let base_dir = cfg
        .model_dir
        .display()
        .to_string()
        .replace('\\', "\\\\")
        .replace('"', "\\\"");
    let body = format!("model:\n  base_dir: \"{base_dir}\"\n  source: {source}\n  small_backend: {}\n  vlm:\n    engine: {}\n", cfg.small_backend.as_mineru_value(), cfg.vlm_engine.as_mineru_value());
    Ok(std::fs::write(cfg.mineru_home.join("config.yaml"), body)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(unix)]
    use crate::providers::local_server::process_command_line;
    use std::time::Instant;

    #[tokio::test]
    async fn mineru_manager_leaves_occupied_port_to_its_owner() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let root = std::env::temp_dir().join(format!("folio-mineru-port-{}", uuid::Uuid::new_v4()));
        let mut cfg = MinerULaunchConfig::default_m1_pro_16gb(root.join("mineru"), String::new());
        cfg.model_dir = root.join("models");
        cfg.port = addr.port();
        cfg.binary_path = root.join("must-not-start");
        let mut mgr = MinerUManager::new(cfg);
        assert!(
            matches!(mgr.start(), Err(MinerUError::Spawn(message)) if message.contains(&addr.port().to_string()))
        );
        assert!(!root.exists());
        mgr.stop().await;
        tokio::net::TcpStream::connect(addr).await.unwrap();
    }

    #[test]
    fn mineru_api_args_use_mineru_api_contract_and_env_matches_m1_pro_16gb() {
        let mut cfg = MinerULaunchConfig::default_m1_pro_16gb(
            PathBuf::from("/Users/test/Library/Application Support/Folio/mineru"),
            "folio-local-key".into(),
        );
        cfg.model_source = ModelSource::HfMirror;
        cfg.p_cores = 8;
        cfg.vlm_server_url = Some("http://127.0.0.1:30000/v1".into());
        let args = build_mineru_api_args(&cfg);
        for tok in [
            "--host",
            "127.0.0.1",
            "--port",
            "47130",
            "--tier",
            "standard",
            "--concurrency",
            "1",
            "--preload-models",
            "--api-key",
            "folio-local-key",
            "--vlm-server-url",
        ] {
            assert!(args.contains(&tok.into()), "missing {tok}");
        }
        assert!(
            !args.contains(&"auto".into())
                && !args.contains(&"server".into())
                && !args.contains(&"start".into())
        );
        let env = build_mineru_env(&cfg);
        for (k, v) in [
            ("MINERU_TELEMETRY_DISABLED", "1"),
            ("MINERU_PROCESSING_WINDOW_SIZE", "8"),
            ("MINERU_MAX_CONCURRENT_WINDOWS", "1"),
            ("MINERU_PDF_RENDER_THREADS", "6"),
            ("MINERU_CPU_NUM_THREADS", "4"),
            ("MINERU_INTRA_OP_NUM_THREADS", "4"),
            ("MINERU_INTER_OP_NUM_THREADS", "1"),
            ("MINERU_PDF_RENDER_DPI", "168"),
            ("MINERU_PDF_AUTO_UPSCALE", "1"),
            ("PYTORCH_MPS_HIGH_WATERMARK_RATIO", "0.7"),
            ("PYTORCH_MPS_LOW_WATERMARK_RATIO", "0.6"),
            ("PYTORCH_ENABLE_MPS_FALLBACK", "1"),
            ("HF_ENDPOINT", "https://hf-mirror.com"),
            ("HF_HUB_DISABLE_XET", "1"),
        ] {
            assert_eq!(env.get(k).map(String::as_str), Some(v), "{k}");
        }
    }

    #[test]
    fn prepare_mineru_runtime_points_models_at_folio_dir_and_onnx_backend() {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/test_tmp")
            .join(format!("mineru_runtime_{}", uuid::Uuid::new_v4()));
        let (mineru_home, model_dir) = (root.join("mineru"), root.join("models"));
        let mut cfg = MinerULaunchConfig::default_m1_pro_16gb(mineru_home.clone(), String::new());
        cfg.model_dir = model_dir.clone();
        prepare_mineru_runtime(&cfg).unwrap();
        let yaml = std::fs::read_to_string(mineru_home.join("config.yaml")).unwrap();
        assert!(
            yaml.contains("small_backend: onnx")
                && yaml.contains("engine: llama-cpp")
                && yaml.contains("source: huggingface")
                && yaml.contains(&model_dir.display().to_string())
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn mineru_manager_captures_stderr_tail_on_crash() {
        use std::os::unix::fs::PermissionsExt;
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
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        let mut cfg = MinerULaunchConfig::default_m1_pro_16gb(root.clone(), String::new());
        cfg.binary_path = script;
        cfg.port = 0;
        let mut mgr = MinerUManager::new(cfg);
        mgr.start().unwrap();
        tokio::time::timeout(Duration::from_secs(5), async {
            while !mgr
                .last_stderr_tail()
                .iter()
                .any(|l| l.contains("missing model weights"))
            {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await
        .expect("MinerU stderr reader did not capture the crash");
        mgr.stop().await;
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn offline_lock_forces_local_source_and_hf_hub_offline() {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/test_tmp")
            .join(format!("mineru_offline_{}", uuid::Uuid::new_v4()));
        let (mineru_home, model_dir) = (root.join("mineru"), root.join("models"));
        let mut cfg = MinerULaunchConfig::default_m1_pro_16gb(mineru_home.clone(), String::new());
        cfg.model_dir = model_dir.clone();
        cfg.model_source = ModelSource::HfMirror;
        cfg.offline_lock = true;
        let gguf =
            crate::providers::model_hub::find_model_entry("MinerU2.5-Pro-2605-1.2B-GGUF").unwrap();
        let gguf_dir = model_dir.join(&gguf.id);
        std::fs::create_dir_all(&gguf_dir).unwrap();
        for s in &gguf.default_files {
            std::fs::File::create(gguf_dir.join(&s.filename))
                .unwrap()
                .set_len(s.size_bytes.unwrap())
                .unwrap();
        }
        let env = build_mineru_env(&cfg);
        assert_eq!(
            env.get("MINERU_MODEL_SOURCE").map(String::as_str),
            Some("local")
        );
        assert_eq!(env.get("HF_HUB_OFFLINE").map(String::as_str), Some("1"));
        assert!(!env.contains_key("HF_ENDPOINT"));
        prepare_mineru_runtime(&cfg).unwrap();
        assert!(std::fs::read_to_string(mineru_home.join("config.yaml"))
            .unwrap()
            .contains("source: local"));
        let parsed: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(
                gguf_dir.join(crate::providers::model_hub::MINERU_COMPLETE_MARKER),
            )
            .unwrap(),
        )
        .unwrap();
        assert_eq!(
            (
                parsed["version"].as_u64(),
                parsed["files"].as_object().unwrap().len()
            ),
            (Some(1), 2)
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn offline_lock_blocks_non_loopback_vlm_server_url_and_allows_loopback() {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/test_tmp")
            .join(format!("mineru_vlm_offline_{}", uuid::Uuid::new_v4()));
        let (mineru_home, model_dir) = (root.join("mineru"), root.join("models"));
        let mut cfg = MinerULaunchConfig::default_m1_pro_16gb(mineru_home.clone(), String::new());
        cfg.model_dir = model_dir;
        cfg.offline_lock = true;
        cfg.vlm_server_url = Some("https://remote-vlm.example.com/v1".into());
        assert!(!build_mineru_api_args(&cfg).contains(&"--vlm-server-url".into()));
        assert!(matches!(
            prepare_mineru_runtime(&cfg),
            Err(MinerUError::Http(HttpError::BlockedByOfflineLock { .. }))
        ));
        assert!(!mineru_home.join("config.yaml").exists());
        cfg.vlm_server_url = Some("not a valid url".into());
        assert!(matches!(
            prepare_mineru_runtime(&cfg),
            Err(MinerUError::Http(HttpError::InvalidUrl(_)))
        ));
        cfg.vlm_server_url = Some("http://127.0.0.1:30000/v1".into());
        assert!(build_mineru_api_args(&cfg).contains(&"--vlm-server-url".into()));
        prepare_mineru_runtime(&cfg).unwrap();
        assert!(std::fs::read_to_string(mineru_home.join("config.yaml"))
            .unwrap()
            .contains("source: local"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn resolve_mineru_api_binary_prefers_supported_version_and_follows_symlinks_and_shebang() {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/test_tmp")
            .join(format!("mineru_resolve_{}", uuid::Uuid::new_v4()));
        let (old_venv, new_venv, local_bin, shim_bin) = (
            root.join("old_conda"),
            root.join("mineru-venv"),
            root.join("local_bin"),
            root.join("shim_bin"),
        );
        let mk = |venv: &Path, ver: &str| {
            let (bin, dist) = (
                venv.join("bin"),
                venv.join("lib/python3.12/site-packages")
                    .join(format!("mineru-{ver}.dist-info")),
            );
            std::fs::create_dir_all(&bin).unwrap();
            std::fs::create_dir_all(&dist).unwrap();
            std::fs::write(
                dist.join("METADATA"),
                format!("Name: mineru\nVersion: {ver}\n"),
            )
            .unwrap();
            let api = bin.join("mineru-api");
            std::fs::write(&api, format!("#!{}/python3.12\n", bin.display())).unwrap();
            api
        };
        let (old_api, new_api) = (mk(&old_venv, "4.0.12"), mk(&new_venv, "4.5.6"));
        assert_eq!(
            resolve_mineru_api_binary_in(None, &[old_venv.join("bin"), new_venv.join("bin")]),
            new_api
        );
        assert_eq!(
            resolve_mineru_api_binary_in(None, &[old_venv.join("bin")]),
            old_api
        );
        std::fs::create_dir_all(&local_bin).unwrap();
        std::os::unix::fs::symlink(&new_api, local_bin.join("mineru-api")).unwrap();
        assert_eq!(
            mineru_version_near(&local_bin.join("mineru-api")).as_deref(),
            Some("4.5.6")
        );
        std::fs::create_dir_all(&shim_bin).unwrap();
        let shim_api = shim_bin.join("mineru-api");
        std::fs::write(
            &shim_api,
            format!("#!{}/bin/python3.12\n", new_venv.display()),
        )
        .unwrap();
        assert_eq!(mineru_version_near(&shim_api).as_deref(), Some("4.5.6"));
        assert!(
            should_reresolve_mineru_binary(&old_api) && !should_reresolve_mineru_binary(&new_api)
        );
        assert_eq!(
            resolve_upgraded_binary_in(
                &old_api,
                None,
                &[old_venv.join("bin"), new_venv.join("bin")]
            ),
            new_api
        );
        assert!(
            !mineru_version_supported(None)
                && !mineru_version_supported(Some("4.0.12"))
                && !mineru_version_supported(Some("4.4.9"))
        );
        assert!(
            mineru_version_supported(Some("4.5.0"))
                && mineru_version_supported(Some("4.5.6"))
                && mineru_version_supported(Some("4.5.7.post1"))
                && mineru_version_supported(Some("5.0.0"))
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn effective_mineru_tier_ceiling_handles_small_only_offline_and_external_vlm() {
        assert_eq!(
            effective_mineru_tier_ceiling(
                ParseTier::Standard,
                ParseTier::Standard,
                MinerUPackChoice::SmallOnly,
                false,
                true,
                false,
                false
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
                false
            ),
            ParseTier::Flash
        );
        assert_eq!(
            effective_mineru_tier_ceiling(
                ParseTier::Flash,
                ParseTier::Flash,
                MinerUPackChoice::SmallOnly,
                false,
                true,
                false,
                false
            ),
            ParseTier::Flash
        );
        assert_eq!(
            effective_mineru_tier_ceiling(
                ParseTier::Standard,
                ParseTier::Standard,
                MinerUPackChoice::Recommended,
                false,
                true,
                false,
                true
            ),
            ParseTier::Basic
        );
        assert_eq!(
            effective_mineru_tier_ceiling(
                ParseTier::Basic,
                ParseTier::Standard,
                MinerUPackChoice::SmallOnly,
                false,
                true,
                true,
                true
            ),
            ParseTier::Standard
        );
        assert_eq!(
            effective_mineru_tier_ceiling(
                ParseTier::Basic,
                ParseTier::Standard,
                MinerUPackChoice::Recommended,
                false,
                true,
                false,
                false
            ),
            ParseTier::Standard
        );
        assert_eq!(
            effective_mineru_tier_ceiling(
                ParseTier::Basic,
                ParseTier::Advanced,
                MinerUPackChoice::Recommended,
                true,
                true,
                false,
                true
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
                let (mut s, _) = listener.accept().await.unwrap();
                let mut buf = [0u8; 2048];
                let n = s.read(&mut buf).await.unwrap();
                let body = if String::from_utf8_lossy(&buf[..n]).starts_with("GET /v1/health ") {
                    r#"{"status":"ok","version":"4.5.6","runtime":{"device":"mps"}}"#
                } else {
                    r#"{"data":[{"id":"flash"},{"id":"basic"},{"id":"standard"}]}"#
                };
                s.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).as_bytes()).await.unwrap();
            }
        });
        let http = HttpClient::new(Arc::new(AtomicBool::new(true))).unwrap();
        let base_url = format!("http://{addr}/v1");
        let h = check_mineru_health_endpoint(&http, &base_url).await;
        assert!(
            h.reachable
                && h.status == "ok"
                && h.version.as_deref() == Some("4.5.6")
                && h.device.as_deref() == Some("mps")
        );
        assert_eq!(
            list_mineru_tiers_endpoint(&http, &base_url).await,
            vec!["flash", "basic", "standard"]
        );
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
        let dead_port = TcpListener::bind("127.0.0.1:0")
            .await
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let http = HttpClient::new(Arc::new(AtomicBool::new(false))).unwrap();

        let crash = root.join("crash.sh");
        std::fs::write(
            &crash,
            "#!/bin/sh\necho 'fatal boom in mineru' >&2\nexit 1\n",
        )
        .unwrap();
        std::fs::set_permissions(&crash, std::fs::Permissions::from_mode(0o755)).unwrap();
        let mut cfg = MinerULaunchConfig::default_m1_pro_16gb(root.join("home1"), String::new());
        cfg.model_dir = root.join("models1");
        cfg.port = dead_port;
        cfg.binary_path = crash;
        let mut mgr = MinerUManager::new(cfg);
        mgr.start().unwrap();
        let started = Instant::now();
        let err = mgr
            .wait_ready(&http, Duration::from_secs(10))
            .await
            .unwrap_err();
        assert!(
            started.elapsed() < Duration::from_secs(2)
                && matches!(err, MinerUError::Spawn(ref m) if m.contains("fatal boom in mineru"))
        );

        let (slow, pid_file) = (root.join("slow_with_child.sh"), root.join("grandchild.pid"));
        std::fs::write(
            &slow,
            format!(
                "#!/bin/sh\nsleep 30 &\necho $! > '{}'\nwait\n",
                pid_file.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&slow, std::fs::Permissions::from_mode(0o755)).unwrap();
        let mut slow_cfg =
            MinerULaunchConfig::default_m1_pro_16gb(root.join("home2"), String::new());
        slow_cfg.model_dir = root.join("models2");
        slow_cfg.port = dead_port;
        slow_cfg.binary_path = slow;
        let base_url = slow_cfg.base_url();
        let shared = Arc::new(tokio::sync::Mutex::new(MinerUManager::new(slow_cfg)));
        shared.lock().await.start().unwrap();
        let cancel = CancellationToken::new();
        let (mb, hb, cb) = (Arc::clone(&shared), http.clone(), cancel.clone());
        let task = tokio::spawn(async move {
            wait_mineru_ready_unlocked(&mb, &hb, &base_url, Duration::from_secs(30), cb).await
        });

        let mut gpid = None;
        for _ in 0..30 {
            if let Ok(r) = std::fs::read_to_string(&pid_file) {
                if let Ok(p) = r.trim().parse::<u32>() {
                    gpid = Some(p);
                    break;
                }
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        let gpid = gpid.expect("grandchild pid");
        let t_lock = Instant::now();
        {
            let _g = shared.lock().await;
        }
        assert!(t_lock.elapsed() < Duration::from_millis(150));
        cancel.cancel();
        assert!(matches!(task.await.unwrap(), Err(MinerUError::Canceled)));
        let t_stop = Instant::now();
        shared.lock().await.stop().await;
        assert!(t_stop.elapsed() < Duration::from_secs(2));
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(process_command_line(gpid).is_empty());
        let _ = std::fs::remove_dir_all(&root);
    }
}

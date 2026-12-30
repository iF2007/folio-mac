//! First-run and startup checks for local OCR runtimes (MinerU + llama-server).

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;
use std::time::{Duration, Instant};

const RUNTIME_PROBE_CACHE_TTL: Duration = Duration::from_secs(30);

type RuntimeProbeCacheKey = (
    PathBuf,
    &'static str,
    &'static str,
    &'static str,
    MinerUPackChoice,
    PypiMirror,
    bool,
);
type RuntimeProbeCache = (
    u64,
    Option<(RuntimeProbeCacheKey, Instant, LocalRuntimeStatus)>,
);
static RUNTIME_PROBE_CACHE: Mutex<RuntimeProbeCache> = Mutex::new((0, None));

/// Clear the cached local runtime probe result so the next inspection re-runs subprocess checks.
pub fn invalidate_runtime_probe_cache() {
    let mut cache = RUNTIME_PROBE_CACHE
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    cache.0 = cache.0.wrapping_add(1);
    cache.1 = None;
}

use serde::{Deserialize, Serialize};

use crate::core::engine_config::{FolioEngineConfig, MinerUSmallBackend, MinerUVlmEngine};
use crate::core::parse_leading_u32;
use crate::core::types::{MinerUPackChoice, ParseTier, PypiMirror};
use crate::providers::local_server::{is_executable_file, resolve_llama_server_binary};
use crate::providers::mineru::{
    mineru_version_near, mineru_version_supported, resolve_mineru_api_binary,
};
use crate::providers::model_hub::{
    expand_user_path, find_model_entry, is_model_file_ready, is_model_installed, mineru_models_dir,
    sync_mineru_packs,
};

const ONNX_PACK: &str = "MinerU-4.5_models_onnx";
const TORCH_PACK: &str = "MinerU-4.5_models_torch";
const GGUF_PACK: &str = "MinerU2.5-Pro-2605-1.2B-GGUF";
const MLX_PACK: &str = "MinerU2.5-Pro-2605-1.2B";
const MINERU_VERSION: &str = "4.5.6";
const MINERU_VENV: &str = "~/mineru-venv";
const PYTHON_NAMES: [&str; 6] = [
    "python3.12",
    "python3.13",
    "python3.11",
    "python3.14",
    "python3",
    "python",
];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SetupDownloadItem {
    pub model_id: String,
    pub filename: String,
    pub size_bytes: Option<u64>,
    pub installed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LocalRuntimeStatus {
    pub mineru_api_found: bool,
    pub mineru_api_path: Option<String>,
    pub mineru_version: Option<String>,
    pub mineru_version_ok: bool,
    #[serde(default)]
    pub llama_server_found: bool,
    #[serde(default)]
    pub llama_server_path: Option<String>,
    pub python_found: bool,
    pub python_version: Option<String>,
    pub python_ok: bool,
    #[serde(default)]
    pub python_path: Option<String>,
    pub uv_found: bool,
    #[serde(default)]
    pub uv_path: Option<String>,
    pub onnx_ready: bool,
    pub torch_ready: bool,
    pub gguf_ready: bool,
    pub mlx_ready: bool,
    pub small_backend: String,
    pub vlm_engine: String,
    pub default_tier: String,
    pub required_models: Vec<String>,
    pub missing_models: Vec<String>,
    pub downloads: Vec<SetupDownloadItem>,
    pub runtime_ready: bool,
    pub install_hint: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MinerUInstallPlan {
    pub venv_dir: PathBuf,
    pub uv_bin: Option<PathBuf>,
    pub python_bin: Option<PathBuf>,
    pub python_version: Option<String>,
    pub python_ok: bool,
    pub pypi_mirror: PypiMirror,
    pub mineru_version: &'static str,
    pub shell_command: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct PythonProbe {
    path: PathBuf,
    version: Option<String>,
    supported: bool,
}

pub fn effective_pack_choice(pack_choice: MinerUPackChoice) -> MinerUPackChoice {
    match pack_choice {
        MinerUPackChoice::Later => MinerUPackChoice::Recommended,
        other => other,
    }
}

pub fn required_mineru_model_ids(
    engine: &FolioEngineConfig,
    _default_tier: ParseTier,
    pack_choice: MinerUPackChoice,
) -> Vec<&'static str> {
    let small = match engine.mineru.small_backend {
        MinerUSmallBackend::Torch => TORCH_PACK,
        _ => ONNX_PACK,
    };
    let vlm = match engine.mineru.vlm_engine {
        MinerUVlmEngine::Mlx => MLX_PACK,
        _ => GGUF_PACK,
    };
    match effective_pack_choice(pack_choice) {
        MinerUPackChoice::Later => Vec::new(),
        MinerUPackChoice::SmallOnly => vec![small],
        MinerUPackChoice::Recommended => vec![small, vlm],
    }
}

pub fn resolve_install_command_spec(pypi_mirror: PypiMirror) -> MinerUInstallPlan {
    build_install_plan_in(
        &candidate_dirs(),
        expand_user_path(MINERU_VENV),
        pypi_mirror,
    )
    .0
}

pub fn inspect_local_runtime(
    model_dir: &Path,
    engine: &FolioEngineConfig,
    default_tier: ParseTier,
    pack_choice: MinerUPackChoice,
) -> LocalRuntimeStatus {
    inspect_local_runtime_for_mirror(
        model_dir,
        engine,
        default_tier,
        pack_choice,
        PypiMirror::default(),
        true,
    )
}

pub fn inspect_local_runtime_with_sync(
    model_dir: &Path,
    engine: &FolioEngineConfig,
    default_tier: ParseTier,
    pack_choice: MinerUPackChoice,
    sync_packs: bool,
) -> LocalRuntimeStatus {
    inspect_local_runtime_for_mirror(
        model_dir,
        engine,
        default_tier,
        pack_choice,
        PypiMirror::default(),
        sync_packs,
    )
}

pub fn inspect_local_runtime_for_mirror(
    model_dir: &Path,
    engine: &FolioEngineConfig,
    default_tier: ParseTier,
    pack_choice: MinerUPackChoice,
    pypi_mirror: PypiMirror,
    sync_packs: bool,
) -> LocalRuntimeStatus {
    let key: RuntimeProbeCacheKey = (
        model_dir.to_path_buf(),
        engine.mineru.small_backend.as_mineru_value(),
        engine.mineru.vlm_engine.as_mineru_value(),
        default_tier.as_str(),
        pack_choice,
        pypi_mirror,
        sync_packs,
    );
    let generation = {
        let cache = RUNTIME_PROBE_CACHE
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if let Some((k, at, cached)) = &cache.1 {
            if *k == key && at.elapsed() < RUNTIME_PROBE_CACHE_TTL {
                return cached.clone();
            }
        }
        cache.0
    };
    let status = inspect_local_runtime_uncached(
        model_dir,
        engine,
        default_tier,
        pack_choice,
        pypi_mirror,
        sync_packs,
    );
    let mut cache = RUNTIME_PROBE_CACHE
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if cache.0 == generation {
        cache.1 = Some((key, Instant::now(), status.clone()));
    }
    status
}

fn inspect_local_runtime_uncached(
    model_dir: &Path,
    engine: &FolioEngineConfig,
    default_tier: ParseTier,
    pack_choice: MinerUPackChoice,
    pypi_mirror: PypiMirror,
    sync_packs: bool,
) -> LocalRuntimeStatus {
    let mineru_models = mineru_models_dir();
    if sync_packs {
        let _ = sync_mineru_packs(&mineru_models, model_dir);
    }
    let ready = |id: &str| {
        find_model_entry(id).is_some_and(|e| {
            is_model_installed(model_dir, &e) || is_model_installed(&mineru_models, &e)
        })
    };
    let binary = resolve_mineru_api_binary();
    let mineru_api_found = binary.is_file();
    let llama_bin = resolve_llama_server_binary();
    let required =
        required_mineru_model_ids(engine, default_tier, effective_pack_choice(pack_choice));
    let (mut missing, mut downloads) = (Vec::new(), Vec::new());

    for &id in &required {
        let installed = ready(id);
        if !installed {
            missing.push(id.to_string());
        }
        if let Some(e) = find_model_entry(id) {
            if e.default_files.is_empty() {
                downloads.push(SetupDownloadItem {
                    model_id: id.into(),
                    filename: String::new(),
                    size_bytes: e.total_size_bytes,
                    installed,
                });
            } else {
                downloads.extend(e.default_files.iter().map(|s| SetupDownloadItem {
                    model_id: id.into(),
                    filename: s.filename.clone(),
                    size_bytes: s.size_bytes,
                    installed: installed
                        || is_model_file_ready(
                            model_dir,
                            &mineru_models,
                            id,
                            &s.filename,
                            s.size_bytes,
                        ),
                }));
            }
        }
    }

    let (plan, raw_py) = build_install_plan_in(
        &candidate_dirs(),
        expand_user_path(MINERU_VENV),
        pypi_mirror,
    );
    let mineru_version = mineru_api_found
        .then(|| mineru_version_near(&binary))
        .flatten();
    let mineru_version_ok = mineru_api_found && mineru_version_supported(mineru_version.as_deref());
    LocalRuntimeStatus {
        mineru_api_found,
        mineru_api_path: mineru_api_found.then(|| binary.display().to_string()),
        mineru_version,
        mineru_version_ok,
        llama_server_found: llama_bin.is_some(),
        llama_server_path: llama_bin.map(|p| p.display().to_string()),
        python_found: raw_py.is_some(),
        python_version: raw_py.as_ref().and_then(|p| p.version.clone()),
        python_ok: plan.python_ok,
        python_path: raw_py.as_ref().map(|p| p.path.display().to_string()),
        uv_found: plan.uv_bin.is_some(),
        uv_path: plan.uv_bin.as_ref().map(|p| p.display().to_string()),
        onnx_ready: ready(ONNX_PACK),
        torch_ready: ready(TORCH_PACK),
        gguf_ready: ready(GGUF_PACK),
        mlx_ready: ready(MLX_PACK),
        small_backend: engine.mineru.small_backend.as_mineru_value().into(),
        vlm_engine: engine.mineru.vlm_engine.as_mineru_value().into(),
        default_tier: default_tier.as_str().into(),
        required_models: required.iter().map(|s| (*s).into()).collect(),
        runtime_ready: mineru_api_found && mineru_version_ok && missing.is_empty(),
        missing_models: missing,
        downloads,
        install_hint: plan.shell_command,
    }
}

fn push_unique(dirs: &mut Vec<PathBuf>, d: PathBuf) {
    if !d.as_os_str().is_empty() && !dirs.contains(&d) {
        dirs.push(d);
    }
}

fn push_child_bins(dirs: &mut Vec<PathBuf>, parent: PathBuf, rev: bool) {
    let Ok(rd) = std::fs::read_dir(&parent) else {
        return;
    };
    let mut kids: Vec<PathBuf> = rd
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_dir())
        .collect();
    kids.sort();
    if rev {
        kids.reverse();
    }
    for k in kids {
        let b = k.join("bin");
        if b.is_dir() {
            push_unique(dirs, b);
        }
    }
}

fn candidate_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(p) = std::env::var_os("PATH") {
        std::env::split_paths(&p).for_each(|d| push_unique(&mut dirs, d));
    }
    for d in ["/opt/homebrew/bin", "/usr/local/bin"] {
        push_unique(&mut dirs, PathBuf::from(d));
    }
    if let Some(home) = std::env::var_os("HOME").map(PathBuf::from) {
        for rel in ".local/bin .cargo/bin miniforge3/bin mambaforge/bin miniconda3/bin anaconda3/bin opt/miniforge3/bin opt/miniconda3/bin opt/anaconda3/bin".split_whitespace() {
            push_unique(&mut dirs, home.join(rel));
        }
        push_child_bins(&mut dirs, home.join(".pyenv/versions"), true);
        push_unique(&mut dirs, home.join(".pyenv/shims"));
        push_child_bins(&mut dirs, home.join(".local/share/uv/python"), true);
        push_child_bins(
            &mut dirs,
            home.join("Library/Application Support/uv/python"),
            true,
        );
        for c in ["miniforge3", "mambaforge", "miniconda3", "anaconda3"] {
            push_child_bins(&mut dirs, home.join(c).join("envs"), false);
        }
    }
    for d in "/opt/miniforge3/bin /opt/miniconda3/bin /opt/anaconda3/bin".split_whitespace() {
        push_unique(&mut dirs, PathBuf::from(d));
    }
    for v in ["3.12", "3.13", "3.11", "3.14"] {
        for p in [
            format!("/Library/Frameworks/Python.framework/Versions/{v}/bin"),
            format!("/opt/homebrew/opt/python@{v}/bin"),
            format!("/opt/homebrew/opt/python@{v}/libexec/bin"),
            format!("/usr/local/opt/python@{v}/bin"),
        ] {
            push_unique(&mut dirs, PathBuf::from(p));
        }
    }
    push_unique(&mut dirs, PathBuf::from("/usr/bin"));
    dirs
}

fn is_inside_venv(p: &Path, canon: Option<&Path>, venv: &Path, c_venv: Option<&Path>) -> bool {
    p.starts_with(venv)
        || c_venv.is_some_and(|cv| {
            p.starts_with(cv)
                || canon.is_some_and(|cc| cc.starts_with(cv))
                || p.parent()
                    .and_then(|d| std::fs::canonicalize(d).ok())
                    .is_some_and(|cp| cp.starts_with(cv))
        })
}

fn find_host_python_in(dirs: &[PathBuf], venv: &Path) -> Option<PythonProbe> {
    let c_venv = std::fs::canonicalize(venv).ok();
    let (mut seen, mut best, mut fallback): (
        HashSet<PathBuf>,
        Option<(u8, PythonProbe)>,
        Option<PythonProbe>,
    ) = (HashSet::new(), None, None);
    'outer: for name in PYTHON_NAMES {
        let name_rank = match name {
            "python3.12" => Some(0),
            "python3.13" => Some(1),
            "python3.11" => Some(2),
            "python3.14" => Some(3),
            _ => None,
        };
        if best
            .as_ref()
            .zip(name_rank)
            .is_some_and(|((br, _), r)| r >= *br)
        {
            continue;
        }
        for dir in dirs {
            if best.is_some() && dir == Path::new("/usr/bin") {
                continue;
            }
            let path = dir.join(name);
            if !is_executable_file(&path) {
                continue;
            }
            let canon = std::fs::canonicalize(&path).ok();
            if is_inside_venv(&path, canon.as_deref(), venv, c_venv.as_deref())
                || !seen.insert(canon.unwrap_or_else(|| path.clone()))
            {
                continue;
            }
            let version = Command::new(&path)
                .args(["-c", "import sys; print(f'{sys.version_info[0]}.{sys.version_info[1]}.{sys.version_info[2]}')"])
                .output()
                .ok()
                .filter(|o| o.status.success())
                .and_then(|o| String::from_utf8(o.stdout).ok())
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty());
            if let Some(rank) = python_version_rank(version.as_deref()) {
                if best.as_ref().is_none_or(|(br, _)| rank < *br) {
                    best = Some((
                        rank,
                        PythonProbe {
                            path,
                            version,
                            supported: true,
                        },
                    ));
                    if rank == 0 {
                        break 'outer;
                    }
                }
            } else if fallback
                .as_ref()
                .is_none_or(|prev| prev.version.is_none() && version.is_some())
            {
                fallback = Some(PythonProbe {
                    path,
                    version,
                    supported: false,
                });
            }
        }
    }
    best.map(|(_, p)| p).or(fallback)
}

fn build_install_plan_in(
    dirs: &[PathBuf],
    venv_dir: PathBuf,
    pypi_mirror: PypiMirror,
) -> (MinerUInstallPlan, Option<PythonProbe>) {
    let c_venv = std::fs::canonicalize(&venv_dir).ok();
    let uv_bin = dirs.iter().map(|d| d.join("uv")).find(|p| {
        is_executable_file(p)
            && !is_inside_venv(
                p,
                std::fs::canonicalize(p).ok().as_deref(),
                &venv_dir,
                c_venv.as_deref(),
            )
    });
    let raw_py = find_host_python_in(dirs, &venv_dir);
    let python_ok = raw_py.as_ref().is_some_and(|p| p.supported);
    let python_bin = raw_py
        .as_ref()
        .filter(|p| p.supported)
        .map(|p| p.path.clone());
    let python_version = raw_py.as_ref().and_then(|p| p.version.clone());
    let shell_command =
        format_install_shell_command(uv_bin.is_some(), python_bin.as_deref(), pypi_mirror);
    (
        MinerUInstallPlan {
            venv_dir,
            uv_bin,
            python_bin,
            python_version,
            python_ok,
            pypi_mirror,
            mineru_version: MINERU_VERSION,
            shell_command,
        },
        raw_py,
    )
}

/// Priority rank for MinerU 4.5.6 supported Python versions: `3.12 > 3.13 > 3.11 > 3.14`.
fn python_version_rank(version: Option<&str>) -> Option<u8> {
    let mut parts = version?.trim().split('.');
    if parts.next().and_then(parse_leading_u32)? != 3 {
        return None;
    }
    match parts.next().and_then(parse_leading_u32)? {
        12 => Some(0),
        13 => Some(1),
        11 => Some(2),
        14 => Some(3),
        _ => None,
    }
}

fn format_install_shell_command(
    uv_found: bool,
    python_bin: Option<&Path>,
    pypi_mirror: PypiMirror,
) -> String {
    let py = python_bin.map_or_else(
        || "python3.12".into(),
        |p| format!("'{}'", p.display().to_string().replace('\'', "'\\''")),
    );
    let mirror = match pypi_mirror {
        PypiMirror::Official => String::new(),
        _ => format!(" -i {}", pypi_mirror.index_url()),
    };
    let install = if uv_found {
        format!(
            r#"uv venv --python {py} --no-python-downloads "$venv" && uv pip install --python "$venv/bin/python"{mirror} -U mineru=={MINERU_VERSION}"#
        )
    } else {
        format!(
            r#"{py} -m venv "$venv" && "$venv/bin/pip" install{mirror} -U mineru=={MINERU_VERSION}"#
        )
    };
    format!(
        r#"(
venv={MINERU_VENV}
backup=$(mktemp -d "$venv.folio-prev.XXXXXXXX") || exit 1
installing=0
rollback() {{
  if [ "$installing" = 1 ] && ! rm -rf "$venv"; then
    printf '无法清理安装残留，原环境暂存目录为 %s\n' "$backup" >&2
    return 1
  fi
  if [ -e "$backup/previous" ] || [ -L "$backup/previous" ]; then
    mv "$backup/previous" "$venv" || printf '原虚拟环境保存在 %s\n' "$backup/previous" >&2
  fi
  rmdir "$backup" 2>/dev/null || :
}}
trap rollback EXIT
trap 'exit 130' INT
trap 'exit 1' HUP TERM
if [ -e "$venv" ] || [ -L "$venv" ]; then
  [ -f "$venv/pyvenv.cfg" ] && mv "$venv" "$backup/previous" || exit 1
fi
installing=1
{install} && "$venv/bin/mineru-api" --help >/dev/null || exit 1
trap - EXIT
rm -rf "$backup"
)"#
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::engine_config::parse_engine_config;

    fn default_engine() -> FolioEngineConfig {
        parse_engine_config(
            crate::core::engine_config::default_engine_config_yaml(),
            Path::new("folio.yaml"),
        )
        .unwrap()
    }

    #[test]
    fn recommended_and_later_always_require_small_and_vlm_even_after_basic_ceiling() {
        let mut engine = default_engine();
        engine.mineru.tier_ceiling = ParseTier::Basic;
        assert_eq!(
            required_mineru_model_ids(&engine, ParseTier::Basic, MinerUPackChoice::Recommended),
            vec![ONNX_PACK, GGUF_PACK]
        );
        assert_eq!(
            required_mineru_model_ids(&engine, ParseTier::Flash, MinerUPackChoice::Later),
            vec![ONNX_PACK, GGUF_PACK]
        );
    }

    #[test]
    fn small_only_skips_vlm_pack() {
        assert_eq!(
            required_mineru_model_ids(
                &default_engine(),
                ParseTier::Standard,
                MinerUPackChoice::SmallOnly
            ),
            vec![ONNX_PACK]
        );
    }

    #[test]
    fn install_command_formatting_uses_mirror_rollback_no_python_downloads_and_posix_quotes() {
        let py = Path::new("/Users/Alice O'Connor/miniforge3/bin/python3.12");
        let uv_aliyun = format_install_shell_command(true, Some(py), PypiMirror::Aliyun);
        assert!(
            uv_aliyun.contains("trap rollback EXIT") && uv_aliyun.contains("--no-python-downloads")
        );
        assert!(!uv_aliyun.contains("--clear"));
        assert!(!uv_aliyun.contains("UV_PYTHON_INSTALL_MIRROR"));
        assert!(uv_aliyun.contains("'/Users/Alice O'\\''Connor/miniforge3/bin/python3.12'"));
        assert!(uv_aliyun.contains("-i https://mirrors.aliyun.com/pypi/simple"));
        assert!(uv_aliyun.contains("~/mineru-venv") && uv_aliyun.contains("mineru==4.5.6"));
        assert!(
            format_install_shell_command(true, Some(py), PypiMirror::Tsinghua)
                .contains("-i https://pypi.tuna.tsinghua.edu.cn/simple")
        );
        assert!(
            !format_install_shell_command(true, Some(py), PypiMirror::Official).contains(" -i ")
        );
        assert!(
            format_install_shell_command(false, Some(py), PypiMirror::Official)
                .contains(r#"-m venv "$venv""#)
        );
        let pip_aliyun = format_install_shell_command(false, None, PypiMirror::Aliyun);
        assert!(
            pip_aliyun.contains(r#"python3.12 -m venv "$venv""#)
                && pip_aliyun.contains("-i https://mirrors.aliyun.com/pypi/simple")
        );
    }

    #[test]
    fn python_version_gate_and_ranking_match_mineru_range() {
        let ok = |v| python_version_rank(v).is_some();
        assert!(
            !ok(None)
                && !ok(Some("3.9.6"))
                && !ok(Some("3.10.14"))
                && !ok(Some("3.15.3"))
                && !ok(Some("2.7.18"))
        );
        assert!(
            ok(Some("3.11")) && ok(Some("3.12.12")) && ok(Some("3.13.18")) && ok(Some("3.14.11"))
        );
        assert!(python_version_rank(Some("3.12")) < python_version_rank(Some("3.13")));
        assert!(python_version_rank(Some("3.13")) < python_version_rank(Some("3.11")));
        assert!(python_version_rank(Some("3.11")) < python_version_rank(Some("3.14")));
    }

    #[cfg(unix)]
    #[test]
    fn host_python_discovery_ranks_312_over_313_311_314_dedups_and_excludes_target_venv() {
        use std::os::unix::fs::PermissionsExt;
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/test_tmp")
            .join(format!("setup_py_discover_{}", uuid::Uuid::new_v4()));
        let (venv_dir, brew_bin, conda_bin, usr_bin) = (
            root.join("mineru-venv"),
            root.join("homebrew/bin"),
            root.join("miniforge3/bin"),
            root.join("usr/bin"),
        );
        let venv_bin = venv_dir.join("bin");
        for d in [&venv_bin, &brew_bin, &conda_bin, &usr_bin] {
            std::fs::create_dir_all(d).unwrap();
        }
        let mk = |p: &Path, ver: &str| {
            std::fs::write(p, format!("#!/bin/sh\necho '{ver}'\n")).unwrap();
            std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o755)).unwrap();
        };
        mk(&venv_bin.join("python3.12"), "3.12.9");
        mk(&usr_bin.join("python3"), "3.9.6");
        mk(&brew_bin.join("python3"), "3.15.3");
        mk(&brew_bin.join("python3.14"), "3.14.11");
        mk(&brew_bin.join("python3.13"), "3.13.18");
        std::os::unix::fs::symlink(brew_bin.join("python3.13"), brew_bin.join("python")).unwrap();

        let (p313, r313) = build_install_plan_in(
            &[venv_bin.clone(), usr_bin.clone(), brew_bin.clone()],
            venv_dir.clone(),
            PypiMirror::Aliyun,
        );
        assert!(
            p313.python_ok
                && p313.python_bin.as_deref() == Some(brew_bin.join("python3.13").as_path())
                && p313.python_version.as_deref() == Some("3.13.18")
        );
        assert_eq!(r313.unwrap().path, brew_bin.join("python3.13"));

        mk(&conda_bin.join("python3.12"), "3.12.12");
        let uv_fake = conda_bin.join("uv");
        std::fs::write(&uv_fake, "#!/bin/sh\nexit 0\n").unwrap();
        std::fs::set_permissions(&uv_fake, std::fs::Permissions::from_mode(0o755)).unwrap();
        let (p312, _) = build_install_plan_in(
            &[venv_bin.clone(), brew_bin, conda_bin.clone()],
            venv_dir.clone(),
            PypiMirror::Tsinghua,
        );
        assert!(
            p312.python_ok
                && p312.python_bin.as_deref() == Some(conda_bin.join("python3.12").as_path())
                && p312.uv_bin.as_deref() == Some(uv_fake.as_path())
        );
        assert!(
            p312.shell_command.contains("--no-python-downloads")
                && p312.shell_command.contains("pypi.tuna.tsinghua.edu.cn")
        );

        let (pbad, rbad) =
            build_install_plan_in(&[venv_bin, usr_bin.clone()], venv_dir, PypiMirror::Aliyun);
        assert!(!pbad.python_ok && pbad.python_bin.is_none());
        let rb = rbad.unwrap();
        assert!(
            !rb.supported
                && rb.path == usr_bin.join("python3")
                && rb.version.as_deref() == Some("3.9.6")
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn inspect_local_runtime_for_mirror_reflects_mirror_and_individual_file_readiness() {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/test_tmp")
            .join(format!("setup_inspect_{}", uuid::Uuid::new_v4()));
        let model_dir = root.join("models");
        let onnx = find_model_entry(ONNX_PACK).unwrap();
        let first = &onnx.default_files[0];
        let fp = model_dir.join(ONNX_PACK).join(&first.filename);
        std::fs::create_dir_all(fp.parent().unwrap()).unwrap();
        std::fs::File::create(&fp)
            .unwrap()
            .set_len(first.size_bytes.unwrap())
            .unwrap();

        let status = inspect_local_runtime_for_mirror(
            &model_dir,
            &default_engine(),
            ParseTier::Basic,
            MinerUPackChoice::Recommended,
            PypiMirror::Tsinghua,
            false,
        );
        assert_eq!(status.required_models, vec![ONNX_PACK, GGUF_PACK]);
        assert!(
            status
                .install_hint
                .contains("https://pypi.tuna.tsinghua.edu.cn/simple")
                && status.install_hint.contains("trap rollback EXIT")
        );
        assert!(
            status
                .downloads
                .iter()
                .find(|d| d.model_id == ONNX_PACK && d.filename == first.filename)
                .unwrap()
                .installed
        );
        let _ = std::fs::remove_dir_all(&root);
    }
}

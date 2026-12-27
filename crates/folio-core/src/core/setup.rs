//! First-run and startup checks for the local MinerU runtime.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde::{Deserialize, Serialize};

use crate::core::engine_config::{FolioEngineConfig, MinerUSmallBackend, MinerUVlmEngine};
use crate::core::parse_leading_u32;
use crate::core::types::{MinerUPackChoice, ParseTier, PypiMirror};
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
const PYTHON_CANDIDATE_NAMES: [&str; 6] = [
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

/// Resolved install plan shared by both in-app one-click installation and the
/// terminal command preview so they never drift apart.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MinerUInstallPlan {
    pub venv_dir: PathBuf,
    pub uv_bin: Option<PathBuf>,
    /// Supported host Python (3.11–3.14) outside `~/mineru-venv` so `--clear`
    /// never deletes its own base interpreter.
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
    let mut ids = Vec::new();
    match effective_pack_choice(pack_choice) {
        MinerUPackChoice::Later => {}
        MinerUPackChoice::SmallOnly => {
            ids.push(small_pack_id(engine.mineru.small_backend));
        }
        MinerUPackChoice::Recommended => {
            ids.push(small_pack_id(engine.mineru.small_backend));
            ids.push(vlm_pack_id(engine.mineru.vlm_engine));
        }
    }
    ids
}

fn small_pack_id(backend: MinerUSmallBackend) -> &'static str {
    match backend {
        MinerUSmallBackend::Torch => TORCH_PACK,
        MinerUSmallBackend::Onnx | MinerUSmallBackend::Auto => ONNX_PACK,
    }
}

fn vlm_pack_id(engine: MinerUVlmEngine) -> &'static str {
    match engine {
        MinerUVlmEngine::Mlx => MLX_PACK,
        MinerUVlmEngine::LlamaCpp | MinerUVlmEngine::Auto => GGUF_PACK,
    }
}

/// Resolve the host Python / `uv` / PyPI mirror install plan for `mineru==4.5.6`.
pub fn resolve_install_command_spec(pypi_mirror: PypiMirror) -> MinerUInstallPlan {
    let venv_dir = expand_user_path(MINERU_VENV);
    let dirs = candidate_dirs();
    let (plan, _) = build_install_plan_in(&dirs, venv_dir, pypi_mirror);
    plan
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
    let mineru_models = mineru_models_dir();
    if sync_packs {
        let _ = sync_mineru_packs(&mineru_models, model_dir);
    }

    let binary = resolve_mineru_api_binary();
    let mineru_api_found = binary.is_file();
    let pack_choice = effective_pack_choice(pack_choice);
    let required = required_mineru_model_ids(engine, default_tier, pack_choice);
    let mut missing = Vec::new();
    let mut downloads = Vec::new();

    for model_id in &required {
        let installed = model_ready(model_dir, &mineru_models, model_id);
        if !installed {
            missing.push((*model_id).to_string());
        }
        if let Some(entry) = find_model_entry(model_id) {
            if entry.default_files.is_empty() {
                downloads.push(SetupDownloadItem {
                    model_id: (*model_id).to_string(),
                    filename: String::new(),
                    size_bytes: entry.total_size_bytes,
                    installed,
                });
            } else {
                for spec in &entry.default_files {
                    downloads.push(SetupDownloadItem {
                        model_id: (*model_id).to_string(),
                        filename: spec.filename.clone(),
                        size_bytes: spec.size_bytes,
                        installed: installed
                            || is_model_file_ready(
                                model_dir,
                                &mineru_models,
                                model_id,
                                &spec.filename,
                                spec.size_bytes,
                            ),
                    });
                }
            }
        }
    }

    let venv_dir = expand_user_path(MINERU_VENV);
    let dirs = candidate_dirs();
    let (plan, raw_python) = build_install_plan_in(&dirs, venv_dir, pypi_mirror);
    let python_found = raw_python.is_some();
    let python_version = raw_python.as_ref().and_then(|p| p.version.clone());
    let python_path = raw_python.as_ref().map(|p| p.path.display().to_string());
    let python_ok = plan.python_ok;
    let uv_found = plan.uv_bin.is_some();
    let uv_path = plan.uv_bin.as_ref().map(|p| p.display().to_string());

    let mineru_version = mineru_api_found
        .then(|| mineru_version_near(&binary))
        .flatten();
    let mineru_version_ok = mineru_api_found && mineru_version_supported(mineru_version.as_deref());

    let runtime_ready = mineru_api_found && mineru_version_ok && missing.is_empty();
    LocalRuntimeStatus {
        mineru_api_found,
        mineru_api_path: mineru_api_found.then(|| binary.display().to_string()),
        mineru_version,
        mineru_version_ok,
        python_found,
        python_version,
        python_ok,
        python_path,
        uv_found,
        uv_path,
        onnx_ready: model_ready(model_dir, &mineru_models, ONNX_PACK),
        torch_ready: model_ready(model_dir, &mineru_models, TORCH_PACK),
        gguf_ready: model_ready(model_dir, &mineru_models, GGUF_PACK),
        mlx_ready: model_ready(model_dir, &mineru_models, MLX_PACK),
        small_backend: match engine.mineru.small_backend {
            MinerUSmallBackend::Onnx => "onnx".into(),
            MinerUSmallBackend::Torch => "torch".into(),
            MinerUSmallBackend::Auto => "auto".into(),
        },
        vlm_engine: match engine.mineru.vlm_engine {
            MinerUVlmEngine::LlamaCpp => "llama-cpp".into(),
            MinerUVlmEngine::Mlx => "mlx".into(),
            MinerUVlmEngine::Auto => "auto".into(),
        },
        default_tier: default_tier.as_str().to_string(),
        required_models: required.iter().map(|id| (*id).to_string()).collect(),
        missing_models: missing,
        downloads,
        runtime_ready,
        install_hint: plan.shell_command,
    }
}

fn model_ready(model_dir: &Path, mineru_models: &Path, model_id: &str) -> bool {
    let Some(entry) = find_model_entry(model_id) else {
        return false;
    };
    is_model_installed(model_dir, &entry) || is_model_installed(mineru_models, &entry)
}

fn push_unique_dir(dirs: &mut Vec<PathBuf>, dir: PathBuf) {
    if !dir.as_os_str().is_empty() && !dirs.contains(&dir) {
        dirs.push(dir);
    }
}

fn push_child_bin_dirs(dirs: &mut Vec<PathBuf>, parent: &Path, reverse_sort: bool) {
    let Ok(rd) = std::fs::read_dir(parent) else {
        return;
    };
    let mut children: Vec<PathBuf> = rd
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.is_dir())
        .collect();
    children.sort();
    if reverse_sort {
        children.reverse();
    }
    for child in children {
        let bin = child.join("bin");
        if bin.is_dir() {
            push_unique_dir(dirs, bin);
        }
    }
}

fn candidate_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(path_os) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path_os) {
            push_unique_dir(&mut dirs, dir);
        }
    }

    push_unique_dir(&mut dirs, PathBuf::from("/opt/homebrew/bin"));
    push_unique_dir(&mut dirs, PathBuf::from("/usr/local/bin"));

    if let Some(home) = std::env::var_os("HOME") {
        let home = PathBuf::from(home);
        for rel in [
            ".local/bin",
            ".cargo/bin",
            "miniforge3/bin",
            "mambaforge/bin",
            "miniconda3/bin",
            "anaconda3/bin",
            "opt/miniforge3/bin",
            "opt/miniconda3/bin",
            "opt/anaconda3/bin",
        ] {
            push_unique_dir(&mut dirs, home.join(rel));
        }
        // Real pyenv interpreter directories ahead of cwd-sensitive `.pyenv/shims`.
        push_child_bin_dirs(&mut dirs, &home.join(".pyenv/versions"), true);
        push_unique_dir(&mut dirs, home.join(".pyenv/shims"));
        push_child_bin_dirs(&mut dirs, &home.join(".local/share/uv/python"), true);
        push_child_bin_dirs(
            &mut dirs,
            &home.join("Library/Application Support/uv/python"),
            true,
        );
        for conda_root in ["miniforge3", "mambaforge", "miniconda3", "anaconda3"] {
            push_child_bin_dirs(&mut dirs, &home.join(conda_root).join("envs"), false);
        }
    }

    for sys_dir in [
        "/opt/miniforge3/bin",
        "/opt/miniconda3/bin",
        "/opt/anaconda3/bin",
        "/Library/Frameworks/Python.framework/Versions/3.12/bin",
        "/Library/Frameworks/Python.framework/Versions/3.13/bin",
        "/Library/Frameworks/Python.framework/Versions/3.11/bin",
        "/Library/Frameworks/Python.framework/Versions/3.14/bin",
        "/opt/homebrew/opt/python@3.12/bin",
        "/opt/homebrew/opt/python@3.13/bin",
        "/opt/homebrew/opt/python@3.11/bin",
        "/opt/homebrew/opt/python@3.14/bin",
        "/opt/homebrew/opt/python@3.12/libexec/bin",
        "/opt/homebrew/opt/python@3.13/libexec/bin",
        "/opt/homebrew/opt/python@3.11/libexec/bin",
        "/opt/homebrew/opt/python@3.14/libexec/bin",
        "/usr/local/opt/python@3.12/bin",
        "/usr/local/opt/python@3.13/bin",
        "/usr/local/opt/python@3.11/bin",
        "/usr/local/opt/python@3.14/bin",
        "/usr/bin",
    ] {
        push_unique_dir(&mut dirs, PathBuf::from(sys_dir));
    }
    dirs
}

fn is_executable_file(path: &Path) -> bool {
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

fn is_inside_venv(
    candidate: &Path,
    canon_candidate: Option<&Path>,
    venv_dir: &Path,
    canon_venv: Option<&Path>,
) -> bool {
    if candidate.starts_with(venv_dir) {
        return true;
    }
    if let Some(cv) = canon_venv {
        if candidate.starts_with(cv) {
            return true;
        }
        if canon_candidate.is_some_and(|cc| cc.starts_with(cv)) {
            return true;
        }
        // Venv interpreters are usually symlinks to an external base Python; also
        // canonicalize `candidate.parent()` so symlink-aliased `$HOME` paths cannot
        // bypass exclusion.
        if let Some(parent) = candidate.parent() {
            if std::fs::canonicalize(parent)
                .ok()
                .is_some_and(|cp| cp.starts_with(cv))
            {
                return true;
            }
        }
    }
    false
}

fn explicit_name_rank(name: &str) -> Option<u8> {
    match name {
        "python3.12" => Some(0),
        "python3.13" => Some(1),
        "python3.11" => Some(2),
        "python3.14" => Some(3),
        _ => None,
    }
}

fn find_command_in(name: &str, dirs: &[PathBuf], excluded_venv: &Path) -> Option<PathBuf> {
    let canon_venv = std::fs::canonicalize(excluded_venv).ok();
    for dir in dirs {
        let path = dir.join(name);
        if !is_executable_file(&path) {
            continue;
        }
        let canon = std::fs::canonicalize(&path).ok();
        if is_inside_venv(
            &path,
            canon.as_deref(),
            excluded_venv,
            canon_venv.as_deref(),
        ) {
            continue;
        }
        return Some(path);
    }
    None
}

fn find_host_python_in(dirs: &[PathBuf], excluded_venv: &Path) -> Option<PythonProbe> {
    let canon_venv = std::fs::canonicalize(excluded_venv).ok();
    let mut seen_canonical: HashSet<PathBuf> = HashSet::new();
    let mut best_supported: Option<(u8, PythonProbe)> = None;
    let mut fallback: Option<PythonProbe> = None;

    'outer: for name in PYTHON_CANDIDATE_NAMES {
        if let (Some((best_rank, _)), Some(name_rank)) = (&best_supported, explicit_name_rank(name))
        {
            if name_rank >= *best_rank {
                continue;
            }
        }
        for dir in dirs {
            if best_supported.is_some() && dir == Path::new("/usr/bin") {
                continue;
            }
            let path = dir.join(name);
            if !is_executable_file(&path) {
                continue;
            }
            let canon = std::fs::canonicalize(&path).ok();
            if is_inside_venv(
                &path,
                canon.as_deref(),
                excluded_venv,
                canon_venv.as_deref(),
            ) {
                continue;
            }
            let dedup_key = canon.unwrap_or_else(|| path.clone());
            if !seen_canonical.insert(dedup_key) {
                continue;
            }

            let version = read_python_version(&path);
            if let Some(rank) = python_version_rank(version.as_deref()) {
                let probe = PythonProbe {
                    path,
                    version,
                    supported: true,
                };
                let replace = best_supported
                    .as_ref()
                    .is_none_or(|(best_rank, _)| rank < *best_rank);
                if replace {
                    best_supported = Some((rank, probe));
                    if rank == 0 {
                        break 'outer;
                    }
                }
            } else {
                let probe = PythonProbe {
                    path,
                    version,
                    supported: false,
                };
                let should_set_fallback = match &fallback {
                    None => true,
                    Some(prev) => prev.version.is_none() && probe.version.is_some(),
                };
                if should_set_fallback {
                    fallback = Some(probe);
                }
            }
        }
    }

    best_supported.map(|(_, probe)| probe).or(fallback)
}

fn build_install_plan_in(
    dirs: &[PathBuf],
    venv_dir: PathBuf,
    pypi_mirror: PypiMirror,
) -> (MinerUInstallPlan, Option<PythonProbe>) {
    let uv_bin = find_command_in("uv", dirs, &venv_dir);
    let raw_python = find_host_python_in(dirs, &venv_dir);
    let python_ok = raw_python.as_ref().is_some_and(|p| p.supported);
    let python_bin = raw_python
        .as_ref()
        .filter(|p| p.supported)
        .map(|p| p.path.clone());
    let python_version = raw_python.as_ref().and_then(|p| p.version.clone());
    let shell_command =
        format_install_shell_command(uv_bin.is_some(), python_bin.as_deref(), pypi_mirror);
    let plan = MinerUInstallPlan {
        venv_dir,
        uv_bin,
        python_bin,
        python_version,
        python_ok,
        pypi_mirror,
        mineru_version: MINERU_VERSION,
        shell_command,
    };
    (plan, raw_python)
}

fn read_python_version(bin: &Path) -> Option<String> {
    let output = Command::new(bin)
        .args([
            "-c",
            "import sys; print(f'{sys.version_info[0]}.{sys.version_info[1]}.{sys.version_info[2]}')",
        ])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8(output.stdout).ok()?;
    let version = text.trim();
    if version.is_empty() {
        None
    } else {
        Some(version.to_string())
    }
}

/// Priority rank for MinerU 4.5.6 supported Python versions (`3.11–3.14`):
/// `3.12 (0) > 3.13 (1) > 3.11 (2) > 3.14 (3)`.
fn python_version_rank(version: Option<&str>) -> Option<u8> {
    let version = version?.trim();
    let mut parts = version.split('.');
    let major = parts.next().and_then(parse_leading_u32)?;
    let minor = parts.next().and_then(parse_leading_u32)?;
    if major != 3 {
        return None;
    }
    match minor {
        12 => Some(0),
        13 => Some(1),
        11 => Some(2),
        14 => Some(3),
        _ => None,
    }
}

fn shell_quote_posix(raw: &str) -> String {
    format!("'{}'", raw.replace('\'', "'\\''"))
}

fn format_install_shell_command(
    uv_found: bool,
    python_bin: Option<&Path>,
    pypi_mirror: PypiMirror,
) -> String {
    let py_arg = match python_bin {
        Some(path) => shell_quote_posix(&path.display().to_string()),
        None => "python3.12".to_string(),
    };
    let mirror_flag = match pypi_mirror {
        PypiMirror::Official => String::new(),
        PypiMirror::Aliyun | PypiMirror::Tsinghua => format!(" -i {}", pypi_mirror.index_url()),
    };
    if uv_found {
        format!(
            "uv venv --clear --python {py_arg} --no-python-downloads {MINERU_VENV} && uv pip install --python {MINERU_VENV}/bin/python{mirror_flag} -U mineru=={MINERU_VERSION}"
        )
    } else {
        format!(
            "{py_arg} -m venv --clear {MINERU_VENV} && {MINERU_VENV}/bin/pip install{mirror_flag} -U mineru=={MINERU_VERSION}"
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::engine_config::parse_engine_config;

    fn default_engine() -> FolioEngineConfig {
        parse_engine_config(
            crate::core::engine_config::default_engine_config_yaml(),
            std::path::Path::new("folio.yaml"),
        )
        .unwrap()
    }

    #[test]
    fn recommended_and_later_always_require_small_and_vlm_even_after_basic_ceiling() {
        let mut engine = default_engine();
        engine.mineru.tier_ceiling = ParseTier::Basic;

        // B3 Blocker-2 regression: switching back to Recommended after SmallOnly lowered
        // `default_tier`/`tier_ceiling` to Basic must still require the VLM pack.
        let rec =
            required_mineru_model_ids(&engine, ParseTier::Basic, MinerUPackChoice::Recommended);
        assert_eq!(rec, vec![ONNX_PACK, GGUF_PACK]);

        let later = required_mineru_model_ids(&engine, ParseTier::Flash, MinerUPackChoice::Later);
        assert_eq!(later, vec![ONNX_PACK, GGUF_PACK]);
    }

    #[test]
    fn small_only_skips_vlm_pack() {
        let ids = required_mineru_model_ids(
            &default_engine(),
            ParseTier::Standard,
            MinerUPackChoice::SmallOnly,
        );
        assert_eq!(ids, vec![ONNX_PACK]);
    }

    #[test]
    fn install_command_formatting_uses_mirror_clear_no_python_downloads_and_posix_quotes() {
        let py = Path::new("/Users/Alice O'Connor/miniforge3/bin/python3.12");

        let uv_aliyun = format_install_shell_command(true, Some(py), PypiMirror::Aliyun);
        assert!(uv_aliyun.contains("--clear"), "{uv_aliyun}");
        assert!(uv_aliyun.contains("--no-python-downloads"), "{uv_aliyun}");
        assert!(
            !uv_aliyun.contains("UV_PYTHON_INSTALL_MIRROR"),
            "{uv_aliyun}"
        );
        assert!(
            uv_aliyun.contains("'/Users/Alice O'\\''Connor/miniforge3/bin/python3.12'"),
            "{uv_aliyun}"
        );
        assert!(
            uv_aliyun.contains("-i https://mirrors.aliyun.com/pypi/simple"),
            "{uv_aliyun}"
        );
        assert!(uv_aliyun.contains("~/mineru-venv"), "{uv_aliyun}");
        assert!(uv_aliyun.contains("mineru==4.5.6"), "{uv_aliyun}");

        let uv_tsinghua = format_install_shell_command(true, Some(py), PypiMirror::Tsinghua);
        assert!(
            uv_tsinghua.contains("-i https://pypi.tuna.tsinghua.edu.cn/simple"),
            "{uv_tsinghua}"
        );

        let uv_official = format_install_shell_command(true, Some(py), PypiMirror::Official);
        assert!(!uv_official.contains(" -i "), "{uv_official}");

        let pip_official = format_install_shell_command(false, Some(py), PypiMirror::Official);
        assert!(
            pip_official.contains("-m venv --clear ~/mineru-venv"),
            "{pip_official}"
        );
        assert!(!pip_official.contains(" -i "), "{pip_official}");

        let pip_aliyun = format_install_shell_command(false, None, PypiMirror::Aliyun);
        assert!(
            pip_aliyun.contains("python3.12 -m venv --clear ~/mineru-venv"),
            "{pip_aliyun}"
        );
        assert!(
            pip_aliyun.contains("-i https://mirrors.aliyun.com/pypi/simple"),
            "{pip_aliyun}"
        );
    }

    #[test]
    fn python_version_gate_and_ranking_match_mineru_range() {
        let supported = |v| python_version_rank(v).is_some();
        assert!(!supported(None));
        assert!(!supported(Some("3.9.6")));
        assert!(!supported(Some("3.10.14")));
        assert!(supported(Some("3.11")));
        assert!(supported(Some("3.12.12")));
        assert!(supported(Some("3.13.18")));
        assert!(supported(Some("3.14.11")));
        assert!(!supported(Some("3.15.3")));
        assert!(!supported(Some("2.7.18")));

        // Strict priority: 3.12 > 3.13 > 3.11 > 3.14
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
        let venv_dir = root.join("mineru-venv");
        let venv_bin = venv_dir.join("bin");
        let brew_bin = root.join("homebrew/bin");
        let conda_bin = root.join("miniforge3/bin");
        let usr_bin = root.join("usr/bin");
        for d in [&venv_bin, &brew_bin, &conda_bin, &usr_bin] {
            std::fs::create_dir_all(d).unwrap();
        }

        let make_fake_py = |path: &Path, ver: &str| {
            std::fs::write(path, format!("#!/bin/sh\necho '{ver}'\n")).unwrap();
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
        };

        // 1. Target venv has python3.12, usr has 3.9.6, brew has python3 (3.15.3),
        //    python3.14 (3.14.11), and python3.13 (3.13.18) -> must skip venv 3.12,
        //    skip 3.9 and 3.15, and pick 3.13 over 3.14.
        make_fake_py(&venv_bin.join("python3.12"), "3.12.9");
        make_fake_py(&usr_bin.join("python3"), "3.9.6");
        make_fake_py(&brew_bin.join("python3"), "3.15.3");
        make_fake_py(&brew_bin.join("python3.14"), "3.14.11");
        make_fake_py(&brew_bin.join("python3.13"), "3.13.18");
        // Duplicate symlink pointing at python3.13
        std::os::unix::fs::symlink(brew_bin.join("python3.13"), brew_bin.join("python")).unwrap();

        let (plan_313, raw_313) = build_install_plan_in(
            &[venv_bin.clone(), usr_bin.clone(), brew_bin.clone()],
            venv_dir.clone(),
            PypiMirror::Aliyun,
        );
        assert!(plan_313.python_ok);
        assert_eq!(
            plan_313.python_bin.as_deref(),
            Some(brew_bin.join("python3.13").as_path())
        );
        assert_eq!(plan_313.python_version.as_deref(), Some("3.13.18"));
        assert_eq!(raw_313.unwrap().path, brew_bin.join("python3.13"));

        // 2. Adding host miniforge3 python3.12 (even after brew_bin) wins over 3.13.
        make_fake_py(&conda_bin.join("python3.12"), "3.12.12");
        let uv_fake = conda_bin.join("uv");
        std::fs::write(&uv_fake, "#!/bin/sh\nexit 0\n").unwrap();
        std::fs::set_permissions(&uv_fake, std::fs::Permissions::from_mode(0o755)).unwrap();

        let (plan_312, _) = build_install_plan_in(
            &[venv_bin.clone(), brew_bin.clone(), conda_bin.clone()],
            venv_dir.clone(),
            PypiMirror::Tsinghua,
        );
        assert!(plan_312.python_ok);
        assert_eq!(
            plan_312.python_bin.as_deref(),
            Some(conda_bin.join("python3.12").as_path())
        );
        assert_eq!(plan_312.uv_bin.as_deref(), Some(uv_fake.as_path()));
        assert!(plan_312.shell_command.contains("--no-python-downloads"));
        assert!(plan_312.shell_command.contains("pypi.tuna.tsinghua.edu.cn"));

        // 3. Only unsupported Pythons (3.9 & 3.15) + venv 3.12 -> python_ok=false,
        //    python_bin=None (never uses venv or unsupported), raw_python still reports path/version for UI.
        let (plan_bad, raw_bad) =
            build_install_plan_in(&[venv_bin, usr_bin.clone()], venv_dir, PypiMirror::Aliyun);
        assert!(!plan_bad.python_ok);
        assert!(plan_bad.python_bin.is_none());
        let raw_bad = raw_bad.expect("should still expose detected unsupported Python for B17 UI");
        assert!(!raw_bad.supported);
        assert_eq!(raw_bad.path, usr_bin.join("python3"));
        assert_eq!(raw_bad.version.as_deref(), Some("3.9.6"));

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
        let first_path = model_dir.join(ONNX_PACK).join(&first.filename);
        std::fs::create_dir_all(first_path.parent().unwrap()).unwrap();
        std::fs::File::create(&first_path)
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
        // Recommended always requires both ONNX + GGUF even when default_tier is Basic.
        assert_eq!(status.required_models, vec![ONNX_PACK, GGUF_PACK]);
        assert!(
            status
                .install_hint
                .contains("https://pypi.tuna.tsinghua.edu.cn/simple"),
            "{}",
            status.install_hint
        );
        assert!(status.install_hint.contains("--clear"));
        let first_dl = status
            .downloads
            .iter()
            .find(|d| d.model_id == ONNX_PACK && d.filename == first.filename)
            .unwrap();
        assert!(first_dl.installed);

        let _ = std::fs::remove_dir_all(&root);
    }
}

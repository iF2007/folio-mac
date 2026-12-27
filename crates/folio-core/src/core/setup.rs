//! First-run and startup checks for the local MinerU runtime.

use std::path::{Path, PathBuf};
use std::process::Command;

use serde::{Deserialize, Serialize};

use crate::core::engine_config::{FolioEngineConfig, MinerUSmallBackend, MinerUVlmEngine};
use crate::core::types::{MinerUPackChoice, ParseTier};
use crate::providers::mineru::resolve_mineru_api_binary;
use crate::providers::model_hub::{
    find_model_entry, is_model_installed, mineru_models_dir, sync_mineru_packs,
};

const ONNX_PACK: &str = "MinerU-4.5_models_onnx";
const TORCH_PACK: &str = "MinerU-4.5_models_torch";
const GGUF_PACK: &str = "MinerU2.5-Pro-2605-1.2B-GGUF";
const MLX_PACK: &str = "MinerU2.5-Pro-2605-1.2B";
const MINERU_VERSION: &str = "4.5.6";
const MINERU_VENV: &str = "~/mineru-venv";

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
    pub python_found: bool,
    pub python_version: Option<String>,
    pub python_ok: bool,
    pub uv_found: bool,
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

pub fn effective_pack_choice(pack_choice: MinerUPackChoice) -> MinerUPackChoice {
    match pack_choice {
        MinerUPackChoice::Later => MinerUPackChoice::Recommended,
        other => other,
    }
}

pub fn required_mineru_model_ids(
    engine: &FolioEngineConfig,
    default_tier: ParseTier,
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
            if needs_vlm(engine, default_tier) {
                ids.push(vlm_pack_id(engine.mineru.vlm_engine));
            }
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

fn needs_vlm(engine: &FolioEngineConfig, default_tier: ParseTier) -> bool {
    matches!(default_tier, ParseTier::High | ParseTier::Xhigh)
        || matches!(
            engine.mineru.tier_ceiling,
            crate::core::engine_config::MinerUTierCeiling::Standard
                | crate::core::engine_config::MinerUTierCeiling::Advanced
        )
}

pub fn inspect_local_runtime(
    model_dir: &Path,
    engine: &FolioEngineConfig,
    default_tier: ParseTier,
    pack_choice: MinerUPackChoice,
) -> LocalRuntimeStatus {
    inspect_local_runtime_with_sync(model_dir, engine, default_tier, pack_choice, true)
}

pub fn inspect_local_runtime_with_sync(
    model_dir: &Path,
    engine: &FolioEngineConfig,
    default_tier: ParseTier,
    pack_choice: MinerUPackChoice,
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
                            || file_ready(model_dir, model_id, &spec.filename, spec.size_bytes),
                    });
                }
            }
        }
    }

    let python = find_python();
    let python_found = python.is_some();
    let python_version = python.as_ref().and_then(|(_, version)| version.clone());
    let python_ok = python
        .as_ref()
        .map(|(_, version)| python_version_supported(version.as_deref()))
        .unwrap_or(false);
    let uv_found = find_command("uv").is_some();
    let mineru_version = mineru_api_found
        .then(|| mineru_version_near(&binary))
        .flatten();

    let runtime_ready = mineru_api_found && missing.is_empty();
    LocalRuntimeStatus {
        mineru_api_found,
        mineru_api_path: mineru_api_found.then(|| binary.display().to_string()),
        mineru_version,
        python_found,
        python_version,
        python_ok,
        uv_found,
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
        default_tier: match default_tier {
            ParseTier::Flash => "flash".into(),
            ParseTier::Medium => "medium".into(),
            ParseTier::High => "high".into(),
            ParseTier::Xhigh => "xhigh".into(),
        },
        required_models: required.iter().map(|id| (*id).to_string()).collect(),
        missing_models: missing,
        downloads,
        runtime_ready,
        install_hint: install_hint(uv_found),
    }
}

fn model_ready(model_dir: &Path, mineru_models: &Path, model_id: &str) -> bool {
    let Some(entry) = find_model_entry(model_id) else {
        return false;
    };
    is_model_installed(model_dir, &entry) || is_model_installed(mineru_models, &entry)
}

fn file_ready(model_dir: &Path, model_id: &str, filename: &str, size_bytes: Option<u64>) -> bool {
    let dir_name = model_id.replace('/', "--");
    for root in [model_dir, mineru_models_dir().as_path()] {
        for dir in [root.join(model_id), root.join(&dir_name)] {
            let path = dir.join(filename);
            if let Ok(meta) = std::fs::metadata(&path) {
                let ok = meta.is_file()
                    && match size_bytes {
                        Some(expected) => meta.len() == expected,
                        None => meta.len() >= 1024,
                    };
                if ok {
                    return true;
                }
            }
        }
    }
    false
}

fn candidate_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(path_os) = std::env::var_os("PATH") {
        dirs.extend(std::env::split_paths(&path_os));
    }
    if let Some(home) = std::env::var_os("HOME") {
        let home = PathBuf::from(home);
        dirs.push(home.join(".local/bin"));
        dirs.push(home.join("mineru-venv/bin"));
        dirs.push(home.join(".venv/bin"));
    }
    dirs.push(PathBuf::from("/opt/homebrew/bin"));
    dirs.push(PathBuf::from("/usr/local/bin"));
    dirs.push(PathBuf::from("/usr/bin"));
    dirs
}

fn find_command(name: &str) -> Option<PathBuf> {
    candidate_dirs()
        .into_iter()
        .map(|dir| dir.join(name))
        .find(|path| path.is_file())
}

fn find_python() -> Option<(PathBuf, Option<String>)> {
    let mut fallback = None;
    for name in ["python3.12", "python3", "python"] {
        for dir in candidate_dirs() {
            let path = dir.join(name);
            if !path.is_file() {
                continue;
            }
            let version = read_python_version(&path);
            if python_version_supported(version.as_deref()) {
                return Some((path, version));
            }
            if fallback.is_none() {
                fallback = Some((path, version));
            }
        }
    }
    fallback
}

fn read_python_version(bin: &Path) -> Option<String> {
    let output = Command::new(bin)
        .args([
            "-c",
            "import sys; print(f'{sys.version_info[0]}.{sys.version_info[1]}')",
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

fn python_version_supported(version: Option<&str>) -> bool {
    let Some(version) = version else {
        return true;
    };
    let mut parts = version.split('.');
    let major = parts.next().and_then(|part| part.parse::<u32>().ok());
    let minor = parts.next().and_then(|part| part.parse::<u32>().ok());
    matches!((major, minor), (Some(3), Some(minor)) if (11..15).contains(&minor))
}

fn mineru_version_near(api_bin: &Path) -> Option<String> {
    let venv = api_bin.parent()?.parent()?;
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

fn install_hint(uv_found: bool) -> String {
    if uv_found {
        format!(
            "uv venv --python 3.12 {MINERU_VENV} && uv pip install --python {MINERU_VENV}/bin/python -U mineru=={MINERU_VERSION}"
        )
    } else {
        format!(
            "python3 -m venv {MINERU_VENV} && {MINERU_VENV}/bin/pip install -U mineru=={MINERU_VERSION}"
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
    fn recommended_high_needs_onnx_and_gguf() {
        let ids = required_mineru_model_ids(
            &default_engine(),
            ParseTier::High,
            MinerUPackChoice::Recommended,
        );
        assert_eq!(ids, vec![ONNX_PACK, GGUF_PACK]);
    }

    #[test]
    fn small_only_skips_vlm_pack() {
        let ids = required_mineru_model_ids(
            &default_engine(),
            ParseTier::High,
            MinerUPackChoice::SmallOnly,
        );
        assert_eq!(ids, vec![ONNX_PACK]);
    }

    #[test]
    fn later_pack_choice_still_requires_recommended_models() {
        let ids =
            required_mineru_model_ids(&default_engine(), ParseTier::High, MinerUPackChoice::Later);
        assert_eq!(ids, vec![ONNX_PACK, GGUF_PACK]);
    }

    #[test]
    fn install_hint_creates_the_venv_folio_searches() {
        let hint = install_hint(true);
        assert!(hint.contains("~/mineru-venv"), "{hint}");
        assert!(hint.contains("mineru==4.5.6"), "{hint}");
        let pip_hint = install_hint(false);
        assert!(
            pip_hint.contains("python3 -m venv ~/mineru-venv"),
            "{pip_hint}"
        );
    }

    #[test]
    fn python_version_gate_accepts_mineru_range() {
        assert!(python_version_supported(Some("3.12")));
        assert!(python_version_supported(Some("3.11")));
        assert!(!python_version_supported(Some("3.9")));
        assert!(!python_version_supported(Some("3.15")));
    }
}

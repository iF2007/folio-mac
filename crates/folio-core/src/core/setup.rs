//! First-run and startup checks for the local MinerU runtime.

use std::path::{Path, PathBuf};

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
    pub python_found: bool,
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

pub fn required_mineru_model_ids(
    engine: &FolioEngineConfig,
    default_tier: ParseTier,
    pack_choice: MinerUPackChoice,
) -> Vec<&'static str> {
    let mut ids = Vec::new();
    match pack_choice {
        MinerUPackChoice::Later => return ids,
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
    let mineru_models = mineru_models_dir();
    let _ = sync_mineru_packs(&mineru_models, model_dir);

    let binary = resolve_mineru_api_binary();
    let mineru_api_found = binary.is_file();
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

    let runtime_ready = mineru_api_found && missing.is_empty();
    LocalRuntimeStatus {
        mineru_api_found,
        mineru_api_path: mineru_api_found.then(|| binary.display().to_string()),
        python_found: command_on_path("python3") || command_on_path("python"),
        uv_found: command_on_path("uv"),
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
        install_hint: install_hint(),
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

fn command_on_path(name: &str) -> bool {
    if let Some(path_os) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path_os) {
            if dir.join(name).is_file() {
                return true;
            }
        }
    }
    if let Some(home) = std::env::var_os("HOME") {
        let home = PathBuf::from(home);
        if home.join(".local/bin").join(name).is_file() {
            return true;
        }
    }
    false
}

fn install_hint() -> String {
    if command_on_path("uv") {
        format!("uv pip install -U mineru=={MINERU_VERSION}")
    } else {
        format!("python3 -m pip install -U mineru=={MINERU_VERSION}")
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
    fn later_pack_choice_requires_no_download() {
        let ids =
            required_mineru_model_ids(&default_engine(), ParseTier::High, MinerUPackChoice::Later);
        assert!(ids.is_empty());
    }
}

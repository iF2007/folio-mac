//! User-editable Folio engine configuration.
//!
//! The live file is `folio.yaml` in the app data directory. Folio writes the
//! default file once, then reads it on startup and whenever MinerU relaunches.
//! Unknown keys are ignored so a hand edit can keep comments and extra fields
//! until Folio rewrites the known keys.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use thiserror::Error;

pub const ENGINE_CONFIG_FILENAME: &str = "folio.yaml";

const DEFAULT_ENGINE_CONFIG_YAML: &str = "\
# Folio engine config. Edit this file, then restart Folio.
# MinerU reads the values Folio writes into its own mineru/config.yaml.
#
# Defaults prefer correctness first, then speed on Apple Silicon:
# - small_backend onnx: flash/basic stayed faster and kept readable text on this host
# - vlm_engine llama-cpp: MinerU's macOS default, uses the Q8_0 GGUF pack
# - tier_ceiling standard: keeps flash, basic, and standard available
#   auto can hide standard when ONNX runs on CPU and the host has fewer than 12 cores
# - max_concurrent_windows 1: two MPS windows need at least 16 GB unified memory

mineru:
  # flash | basic | standard | advanced
  tier_ceiling: standard
  # onnx | torch | auto
  small_backend: onnx
  # llama-cpp | mlx | auto
  vlm_engine: llama-cpp
  preload_models: true
  image_analysis: true
  pdf_render_dpi: 168
  auto_upscale: true
  processing_window_size: 16
  max_concurrent_windows: 1
";

#[derive(Debug, Error)]
pub enum EngineConfigError {
    #[error("无法读取引擎配置 {path}: {source}")]
    Io {
        path: String,
        #[source]
        source: std::io::Error,
    },
    #[error("引擎配置 {path} 无法解析: {source}")]
    Parse {
        path: String,
        #[source]
        source: serde_yaml::Error,
    },
    #[error("引擎配置无效: {0}")]
    Invalid(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum MinerUTierCeiling {
    Flash,
    Basic,
    Standard,
    Advanced,
}

impl MinerUTierCeiling {
    pub fn as_mineru_tier(self) -> &'static str {
        match self {
            Self::Flash => "flash",
            Self::Basic => "basic",
            Self::Standard => "standard",
            Self::Advanced => "advanced",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum MinerUSmallBackend {
    Auto,
    Onnx,
    Torch,
}

impl MinerUSmallBackend {
    pub fn as_mineru_value(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Onnx => "onnx",
            Self::Torch => "torch",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum MinerUVlmEngine {
    #[serde(rename = "auto")]
    Auto,
    #[serde(rename = "llama-cpp")]
    LlamaCpp,
    #[serde(rename = "mlx")]
    Mlx,
}

impl MinerUVlmEngine {
    pub fn as_mineru_value(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::LlamaCpp => "llama-cpp",
            Self::Mlx => "mlx",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MinerUEngineConfig {
    pub tier_ceiling: MinerUTierCeiling,
    pub small_backend: MinerUSmallBackend,
    pub vlm_engine: MinerUVlmEngine,
    pub preload_models: bool,
    pub image_analysis: bool,
    pub pdf_render_dpi: u32,
    pub auto_upscale: bool,
    pub processing_window_size: u32,
    pub max_concurrent_windows: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FolioEngineConfig {
    pub mineru: MinerUEngineConfig,
}

impl Default for FolioEngineConfig {
    fn default() -> Self {
        Self {
            mineru: MinerUEngineConfig {
                tier_ceiling: MinerUTierCeiling::Standard,
                small_backend: MinerUSmallBackend::Onnx,
                vlm_engine: MinerUVlmEngine::LlamaCpp,
                preload_models: true,
                image_analysis: true,
                pdf_render_dpi: 168,
                auto_upscale: true,
                processing_window_size: 16,
                max_concurrent_windows: 1,
            },
        }
    }
}

impl FolioEngineConfig {
    pub fn validate(&self) -> Result<(), EngineConfigError> {
        let mineru = &self.mineru;
        if !(72..=300).contains(&mineru.pdf_render_dpi) {
            return Err(EngineConfigError::Invalid(format!(
                "mineru.pdf_render_dpi 必须在 72 到 300 之间，当前是 {}",
                mineru.pdf_render_dpi
            )));
        }
        if mineru.processing_window_size == 0 {
            return Err(EngineConfigError::Invalid(
                "mineru.processing_window_size 必须大于 0".into(),
            ));
        }
        if mineru.max_concurrent_windows == 0 || mineru.max_concurrent_windows > 2 {
            return Err(EngineConfigError::Invalid(
                "mineru.max_concurrent_windows 必须是 1 或 2".into(),
            ));
        }
        Ok(())
    }
}

pub fn engine_config_path(data_dir: &Path) -> PathBuf {
    data_dir.join(ENGINE_CONFIG_FILENAME)
}

pub fn default_engine_config_yaml() -> &'static str {
    DEFAULT_ENGINE_CONFIG_YAML
}

pub fn parse_engine_config(raw: &str, path: &Path) -> Result<FolioEngineConfig, EngineConfigError> {
    let cfg: FolioEngineConfig =
        serde_yaml::from_str(raw).map_err(|source| EngineConfigError::Parse {
            path: path.display().to_string(),
            source,
        })?;
    cfg.validate()?;
    Ok(cfg)
}

/// Load `folio.yaml`, creating the commented default file when it is missing.
/// A present but invalid file is left untouched and returned as an error.
pub fn load_or_create_engine_config(
    data_dir: &Path,
) -> Result<FolioEngineConfig, EngineConfigError> {
    std::fs::create_dir_all(data_dir).map_err(|source| EngineConfigError::Io {
        path: data_dir.display().to_string(),
        source,
    })?;
    let path = engine_config_path(data_dir);
    if !path.exists() {
        std::fs::write(&path, DEFAULT_ENGINE_CONFIG_YAML).map_err(|source| {
            EngineConfigError::Io {
                path: path.display().to_string(),
                source,
            }
        })?;
    }
    let raw = std::fs::read_to_string(&path).map_err(|source| EngineConfigError::Io {
        path: path.display().to_string(),
        source,
    })?;
    parse_engine_config(&raw, &path)
}

pub fn save_engine_config(
    data_dir: &Path,
    cfg: &FolioEngineConfig,
) -> Result<(), EngineConfigError> {
    cfg.validate()?;
    let path = engine_config_path(data_dir);
    let serialized = serde_yaml::to_string(cfg).map_err(|source| EngineConfigError::Parse {
        path: path.display().to_string(),
        source,
    })?;
    let body = format!(
        "# Folio engine config. Edit this file, then restart Folio.\n# See config/folio.yaml in the repository for field comments.\n{serialized}"
    );
    std::fs::write(&path, body).map_err(|source| EngineConfigError::Io {
        path: path.display().to_string(),
        source,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_yaml_parses_to_correctness_first_defaults() {
        let cfg = parse_engine_config(DEFAULT_ENGINE_CONFIG_YAML, Path::new("folio.yaml")).unwrap();
        assert_eq!(cfg, FolioEngineConfig::default());
        assert_eq!(cfg.mineru.tier_ceiling, MinerUTierCeiling::Standard);
        assert_eq!(cfg.mineru.small_backend, MinerUSmallBackend::Onnx);
        assert_eq!(cfg.mineru.vlm_engine, MinerUVlmEngine::LlamaCpp);
        assert_eq!(cfg.mineru.max_concurrent_windows, 1);
        let repo_default =
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../config/folio.yaml");
        let repo_cfg = parse_engine_config(
            &std::fs::read_to_string(&repo_default).unwrap(),
            &repo_default,
        )
        .unwrap();
        assert_eq!(repo_cfg, FolioEngineConfig::default());
    }

    #[test]
    fn missing_file_is_created_and_invalid_backend_is_rejected() {
        let root =
            std::env::temp_dir().join(format!("folio_engine_config_{}", uuid::Uuid::new_v4()));
        let cfg = load_or_create_engine_config(&root).unwrap();
        assert_eq!(cfg.mineru.small_backend, MinerUSmallBackend::Onnx);
        let path = engine_config_path(&root);
        std::fs::write(
            &path,
            "mineru:\n  tier_ceiling: standard\n  small_backend: cuda\n  vlm_engine: llama-cpp\n  preload_models: true\n  image_analysis: true\n  pdf_render_dpi: 168\n  auto_upscale: true\n  processing_window_size: 16\n  max_concurrent_windows: 1\n",
        )
        .unwrap();
        let err = load_or_create_engine_config(&root).unwrap_err();
        assert!(matches!(err, EngineConfigError::Parse { .. }));
        let kept = std::fs::read_to_string(&path).unwrap();
        assert!(kept.contains("small_backend: cuda"));
        let _ = std::fs::remove_dir_all(&root);
    }
}

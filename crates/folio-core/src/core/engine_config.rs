//! User-editable Folio engine configuration (`folio.yaml` in app data dir).

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::core::types::ParseTier;

pub const ENGINE_CONFIG_FILENAME: &str = "folio.yaml";
const DEFAULT_ENGINE_CONFIG_YAML: &str = "# Folio engine config. Edit this file, then restart Folio.\n# MinerU reads the values Folio writes into its own mineru/config.yaml.\n\nmineru:\n  tier_ceiling: standard\n  small_backend: onnx\n  vlm_engine: llama-cpp\n  preload_models: true\n  image_analysis: true\n  pdf_render_dpi: 168\n  auto_upscale: true\n  processing_window_size: 16\n  max_concurrent_windows: 1\n";

#[derive(Debug, Error)]
pub enum EngineConfigError {
    #[error("无法读取引擎配置 {path}: {source}")]
    Io {
        path: String,
        #[source]
        source: std::io::Error,
    },
    #[error("引擎配置 {path} 无法解析: {message}")]
    Parse { path: String, message: String },
    #[error("引擎配置无效: {0}")]
    Invalid(String),
}

pub type MinerUTierCeiling = ParseTier;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum MinerUSmallBackend {
    Auto,
    Onnx,
    Torch,
}

impl MinerUSmallBackend {
    pub const fn as_mineru_value(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Onnx => "onnx",
            Self::Torch => "torch",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum MinerUVlmEngine {
    Auto,
    LlamaCpp,
    Mlx,
}

impl MinerUVlmEngine {
    pub const fn as_mineru_value(self) -> &'static str {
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
        let m = &self.mineru;
        if !(72..=300).contains(&m.pdf_render_dpi) {
            return Err(EngineConfigError::Invalid(format!(
                "mineru.pdf_render_dpi 必须在 72 到 300 之间，当前是 {}",
                m.pdf_render_dpi
            )));
        }
        if m.processing_window_size == 0 {
            return Err(EngineConfigError::Invalid(
                "mineru.processing_window_size 必须大于 0".into(),
            ));
        }
        if !(1..=2).contains(&m.max_concurrent_windows) {
            return Err(EngineConfigError::Invalid(
                "mineru.max_concurrent_windows 必须是 1 或 2".into(),
            ));
        }
        Ok(())
    }
}

fn io_err(path: &Path, source: std::io::Error) -> EngineConfigError {
    EngineConfigError::Io {
        path: path.display().to_string(),
        source,
    }
}

pub fn engine_config_path(data_dir: &Path) -> PathBuf {
    data_dir.join(ENGINE_CONFIG_FILENAME)
}
pub fn default_engine_config_yaml() -> &'static str {
    DEFAULT_ENGINE_CONFIG_YAML
}

fn clean_yaml_line(line: &str) -> &str {
    let mut quote = None;
    for (i, ch) in line.char_indices() {
        match (quote, ch) {
            (None, '\'' | '"') => quote = Some(ch),
            (Some(q), c) if c == q => quote = None,
            (None, '#') if i == 0 || line.as_bytes()[i - 1].is_ascii_whitespace() => {
                return &line[..i]
            }
            _ => {}
        }
    }
    line
}

pub fn parse_engine_config(raw: &str, path: &Path) -> Result<FolioEngineConfig, EngineConfigError> {
    let err = |message: String| EngineConfigError::Parse {
        path: path.display().to_string(),
        message,
    };
    let (mut cfg, mut in_mineru, mut saw_mineru) = (FolioEngineConfig::default(), false, false);
    for (idx, full) in raw
        .strip_prefix('\u{feff}')
        .unwrap_or(raw)
        .lines()
        .enumerate()
    {
        let (ln, line) = (idx + 1, clean_yaml_line(full).trim_end());
        if line.trim().is_empty() {
            continue;
        }
        let indent = line.bytes().take_while(|&b| b == b' ').count();
        if line.as_bytes().get(indent) == Some(&b'\t') {
            return Err(err(format!("第 {ln} 行不能使用 Tab 缩进")));
        }
        let (k, raw_v) = line[indent..]
            .split_once(':')
            .ok_or_else(|| err(format!("第 {ln} 行缺少冒号")))?;
        let (k, v) = (k.trim(), raw_v.trim());
        let v = if v.len() >= 2
            && ((v.starts_with('"') && v.ends_with('"'))
                || (v.starts_with('\'') && v.ends_with('\'')))
        {
            &v[1..v.len() - 1]
        } else {
            v
        };
        if indent == 0 {
            match k {
                "mineru" if v.is_empty() => (in_mineru, saw_mineru) = (true, true),
                "version" if !v.is_empty() => in_mineru = false,
                _ => return Err(err(format!("第 {ln} 行未知顶层键 `{k}`"))),
            }
            continue;
        }
        if !in_mineru {
            return Err(err(format!("第 {ln} 行缩进键 `{k}` 不在 mineru 段内")));
        }
        let (m, bad) = (&mut cfg.mineru, |w: &str| {
            err(format!("第 {ln} 行 `{k}` 无效{w}: `{v}`"))
        });
        match k {
            "tier_ceiling" => {
                m.tier_ceiling = ParseTier::from_mineru_wire(v).ok_or_else(|| bad(""))?
            }
            "small_backend" => {
                m.small_backend = match v {
                    "auto" => MinerUSmallBackend::Auto,
                    "onnx" => MinerUSmallBackend::Onnx,
                    "torch" => MinerUSmallBackend::Torch,
                    _ => return Err(bad("")),
                }
            }
            "vlm_engine" => {
                m.vlm_engine = match v {
                    "auto" => MinerUVlmEngine::Auto,
                    "llama-cpp" => MinerUVlmEngine::LlamaCpp,
                    "mlx" => MinerUVlmEngine::Mlx,
                    _ => return Err(bad("")),
                }
            }
            "preload_models" => m.preload_models = v.parse().map_err(|_| bad("布尔值"))?,
            "image_analysis" => m.image_analysis = v.parse().map_err(|_| bad("布尔值"))?,
            "pdf_render_dpi" => m.pdf_render_dpi = v.parse().map_err(|_| bad("整数"))?,
            "auto_upscale" => m.auto_upscale = v.parse().map_err(|_| bad("布尔值"))?,
            "processing_window_size" => {
                m.processing_window_size = v.parse().map_err(|_| bad("整数"))?
            }
            "max_concurrent_windows" => {
                m.max_concurrent_windows = v.parse().map_err(|_| bad("整数"))?
            }
            _ => return Err(err(format!("第 {ln} 行未知键 `mineru.{k}`"))),
        }
    }
    if !saw_mineru {
        return Err(err("缺少 `mineru:` 配置段".into()));
    }
    cfg.validate()?;
    Ok(cfg)
}

pub fn load_or_create_engine_config(
    data_dir: &Path,
) -> Result<FolioEngineConfig, EngineConfigError> {
    std::fs::create_dir_all(data_dir).map_err(|e| io_err(data_dir, e))?;
    let path = engine_config_path(data_dir);
    if !path.exists() {
        std::fs::write(&path, DEFAULT_ENGINE_CONFIG_YAML).map_err(|e| io_err(&path, e))?;
    }
    parse_engine_config(
        &std::fs::read_to_string(&path).map_err(|e| io_err(&path, e))?,
        &path,
    )
}

pub fn save_engine_config(
    data_dir: &Path,
    cfg: &FolioEngineConfig,
) -> Result<(), EngineConfigError> {
    cfg.validate()?;
    let m = &cfg.mineru;
    let body = format!(
        "# Folio engine config. Edit this file, then restart Folio.\n# See config/folio.yaml in the repository for field comments.\nmineru:\n  tier_ceiling: {}\n  small_backend: {}\n  vlm_engine: {}\n  preload_models: {}\n  image_analysis: {}\n  pdf_render_dpi: {}\n  auto_upscale: {}\n  processing_window_size: {}\n  max_concurrent_windows: {}\n",
        m.tier_ceiling.as_str(), m.small_backend.as_mineru_value(), m.vlm_engine.as_mineru_value(),
        m.preload_models, m.image_analysis, m.pdf_render_dpi, m.auto_upscale, m.processing_window_size, m.max_concurrent_windows,
    );
    let path = engine_config_path(data_dir);
    std::fs::write(&path, body).map_err(|e| io_err(&path, e))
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
        assert_eq!(
            load_or_create_engine_config(&root)
                .unwrap()
                .mineru
                .small_backend,
            MinerUSmallBackend::Onnx
        );
        let path = engine_config_path(&root);
        std::fs::write(
            &path,
            "mineru:\n  tier_ceiling: standard\n  small_backend: cuda\n  vlm_engine: llama-cpp\n  preload_models: true\n  image_analysis: true\n  pdf_render_dpi: 168\n  auto_upscale: true\n  processing_window_size: 16\n  max_concurrent_windows: 1\n",
        ).unwrap();
        assert!(matches!(
            load_or_create_engine_config(&root),
            Err(EngineConfigError::Parse { .. })
        ));
        assert!(std::fs::read_to_string(&path)
            .unwrap()
            .contains("small_backend: cuda"));
        let _ = std::fs::remove_dir_all(&root);
    }
}

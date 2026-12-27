use std::path::{Component, Path, PathBuf};

use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use thiserror::Error;
use tokio::io::AsyncWriteExt;
use tokio_util::sync::CancellationToken;

use crate::core::http::{HttpClient, HttpError};
use crate::core::types::ModelSource;

#[derive(Debug, Error)]
pub enum ModelHubError {
    #[error("当前为本地离线模式，拒绝从网络下载模型 {model_id}。")]
    LocalModeRefusesRemote { model_id: String },
    #[error(
        "模型 {model_id} 暂无已验证的 ModelScope 仓库标识，请切换 Hugging Face 或 HF-Mirror。"
    )]
    ModelScopeUnavailable { model_id: String },
    #[error("未知模型标识: {0}")]
    UnknownModel(String),
    #[error("非法模型文件名: {0}")]
    InvalidModelFilename(String),
    #[error("非法模型标识: {0}")]
    InvalidModelId(String),
    #[error("目标路径超出模型目录范围: {0}")]
    PathEscape(String),
    #[error("已拒绝不兼容的 STQ 极低量化权重 {0}（请使用 Q8_0 或 Q4_K_M）。")]
    UnsafeQuantization(String),
    #[error("文件大小校验失败: 期望 {expected} 字节，实际 {actual} 字节。")]
    SizeMismatch { expected: u64, actual: u64 },
    #[error("SHA-256 校验失败: 期望 {expected}，实际 {actual}。")]
    ChecksumMismatch { expected: String, actual: String },
    #[error("下载被取消")]
    Canceled,
    #[error("请填写 Hugging Face 仓库名，例如 tencent/Hy-MT3-1.8B-GGUF。")]
    InvalidHfRepo(String),
    #[error("其他版本请使用 Hugging Face 或 HF-Mirror 下载。")]
    CustomDownloadNeedsHf,
    #[error("仓库名和当前模型对不上。确认它是同一系列、并且当前运行时能用之后再下载。")]
    SeriesNeedsConfirm,
    #[error("读取 Hugging Face 文件列表失败: {0}")]
    HfList(String),
    #[error("HTTP 状态异常: {status} ({url})")]
    HttpStatus { status: u16, url: String },
    #[error("网络错误: {0}")]
    Http(#[from] HttpError),
    #[error("响应流错误: {0}")]
    Stream(#[from] reqwest::Error),
    #[error("IO 错误: {0}")]
    Io(#[from] std::io::Error),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelFileSpec {
    pub filename: String,
    pub size_bytes: Option<u64>,
    pub sha256: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelEntry {
    pub id: String,
    pub display_name: String,
    pub purpose: String,
    pub hf_repo: String,
    /// `None` when the ModelScope slug has not been directly verified (never invent fake slugs).
    pub modelscope_repo: Option<String>,
    pub file_count: Option<u32>,
    pub total_size_bytes: Option<u64>,
    pub default_files: Vec<ModelFileSpec>,
    pub notes: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelCatalogStatus {
    pub entry: ModelEntry,
    pub installed: bool,
    pub local_path: String,
    pub resolved_sample_url: Option<String>,
    pub mirror_env: Vec<(String, String)>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DownloadOutcome {
    pub target_path: PathBuf,
    pub bytes_written: u64,
    pub sha256: String,
}

/// Authoritative model catalog verified in Survey 1 & Survey 3.
///
/// Unverified ModelScope slugs are intentionally set to `None`.
pub fn model_registry() -> Vec<ModelEntry> {
    vec![
        ModelEntry {
            id: "MinerU-4.5_models_torch".into(),
            display_name: "MinerU 4.5 小模型（PyTorch MPS）".into(),
            purpose: "ocr_small_mps".into(),
            hf_repo: "opendatalab/MinerU-4.5_models_torch".into(),
            modelscope_repo: Some("OpenDataLab/MinerU-4.5_models_torch".into()),
            file_count: Some(15),
            total_size_bytes: Some(411_642_191), // 392.6 MiB / 411.6 MB
            default_files: vec![
                ModelFileSpec {
                    filename: "Layout/PP-DocLayoutV4/config.json".into(),
                    size_bytes: Some(4_811),
                    sha256: Some("e127db48760be55219b4873cd0e01e2284f4a6539193967b50dbf81014cf0aae".into()),
                },
                ModelFileSpec {
                    filename: "Layout/PP-DocLayoutV4/inference.yml".into(),
                    size_bytes: Some(1_482),
                    sha256: Some("12073ce49d0f7c96fc5ad5ebda2098267913b6b4a21fe453a9085765034ee408".into()),
                },
                ModelFileSpec {
                    filename: "Layout/PP-DocLayoutV4/model.safetensors".into(),
                    size_bytes: Some(137_713_624),
                    sha256: Some("93a2f6c7a0bdfe5c1d362d8494f042529fe62418967adeaa9126450a48cc38ee".into()),
                },
                ModelFileSpec {
                    filename: "Layout/PP-DocLayoutV4/preprocessor_config.json".into(),
                    size_bytes: Some(323),
                    sha256: Some("48755e11ce7ce77d0a9438cc85d1f2350ec3d37d2fbacff82f38e0150d747f29".into()),
                },
                ModelFileSpec {
                    filename: "MFR/pp_formulanet_plus_m_lite/PP-FormulaNet_plus-M.safetensors".into(),
                    size_bytes: Some(166_586_082),
                    sha256: Some("dab6f2b433a6288a8961f4e51b5a4c9eca75ce761727cd5d1556081d89b7ccf8".into()),
                },
                ModelFileSpec {
                    filename: "MFR/pp_formulanet_plus_m_lite/PP-FormulaNet_plus-M_inference.json".into(),
                    size_bytes: Some(1_392_609),
                    sha256: Some("abbfa10f81f12305dda7c51a84e618571347043ef926586e38fcc4703b05cfdb".into()),
                },
                ModelFileSpec {
                    filename: "MFR/pp_formulanet_plus_m_lite/original_ids.npy".into(),
                    size_bytes: Some(102_528),
                    sha256: Some("2876bd8e458e778dd5a789a650e3a20ea5bdaadb1568ef062ed9a9ca3d25b7fc".into()),
                },
                ModelFileSpec {
                    filename: "MFR/pp_formulanet_plus_m_lite/plus_m_draft.safetensors".into(),
                    size_bytes: Some(2_190_968),
                    sha256: Some("10999d4642e9fd36bbfd0e285b82f52c54085a94533fa8f6f5164cc1c7f1be4c".into()),
                },
                ModelFileSpec {
                    filename: "OCR/paddleocr/ch_PP-OCRv6_small_det_infer.safetensors".into(),
                    size_bytes: Some(9_938_124),
                    sha256: Some("89a96a8adc4e9cd0c994098edc76022e496d35844392562b4694c8fbc583f2da".into()),
                },
                ModelFileSpec {
                    filename: "OCR/paddleocr/ch_PP-OCRv6_small_rec_infer.safetensors".into(),
                    size_bytes: Some(21_204_736),
                    sha256: Some("f65a332afe5aa663f0b9d5706f4ae8457b5b4058a842d5c1eb22df505c27d642".into()),
                },
                ModelFileSpec {
                    filename: "OCR/paddleocr/ch_PP-OCRv6_tiny_det_infer.safetensors".into(),
                    size_bytes: Some(1_786_412),
                    sha256: Some("cae3c88d2a9902fd0293e6b17990428f54bfa7ec98f800a4368e95423a754d16".into()),
                },
                ModelFileSpec {
                    filename: "OCR/paddleocr/seal_PP-OCRv4_det_infer.safetensors".into(),
                    size_bytes: Some(14_402_056),
                    sha256: Some("cf82892e710ecc8d6093f13478a72a41605c861e594ec6a49f7fefa9215236f2".into()),
                },
                ModelFileSpec {
                    filename: "Table/LynxTSR/eyes_splitter.onnx".into(),
                    size_bytes: Some(43_789_130),
                    sha256: Some("49fce9ac7aed286352c6590e5e3fd954039b309ada764f92d6a0c49566402198".into()),
                },
                ModelFileSpec {
                    filename: "Table/LynxTSR/head.onnx".into(),
                    size_bytes: Some(4_194_299),
                    sha256: Some("f1e88cd6255c7083ce0a49fbd0210949686a0be921984e21e5507d9b114103bb".into()),
                },
                ModelFileSpec {
                    filename: "Table/unet.onnx".into(),
                    size_bytes: Some(8_335_007),
                    sha256: Some("0ea48d3a17e35ef5c2e498a5e799566073234d39b1079ca21d9f4fafe73c6d20".into()),
                },
            ],
            notes: "15 个文件，411.6 MB（392.6 MiB），PyTorch MPS 小模型包。".into(),
        },
        ModelEntry {
            id: "MinerU-4.5_models_onnx".into(),
            display_name: "MinerU 4.5 小模型（ONNX）".into(),
            purpose: "ocr_small_onnx".into(),
            hf_repo: "opendatalab/MinerU-4.5_models_onnx".into(),
            modelscope_repo: Some("OpenDataLab/MinerU-4.5_models_onnx".into()),
            file_count: Some(15),
            total_size_bytes: Some(433_220_824), // 413.15 MiB / 433.22 MB (verified)
            default_files: vec![
                ModelFileSpec {
                    filename: "Layout/PP-DocLayoutV4/inference.onnx".into(),
                    size_bytes: Some(136_832_715),
                    sha256: Some("47e158c877ba082674a00463e01a52aa84917f3ba5a2c77731688c85eb4b6e75".into()),
                },
                ModelFileSpec {
                    filename: "Layout/PP-DocLayoutV4/inference.yml".into(),
                    size_bytes: Some(1_482),
                    sha256: Some("12073ce49d0f7c96fc5ad5ebda2098267913b6b4a21fe453a9085765034ee408".into()),
                },
                ModelFileSpec {
                    filename: "MFR/pp_formulanet_plus_m_lite/graphs.zip".into(),
                    size_bytes: Some(20_678_475),
                    sha256: Some("531ad1c92aaa1fa84f7f0f30f5344bed5b085e021354a3fd73241b350162857d".into()),
                },
                ModelFileSpec {
                    filename: "MFR/pp_formulanet_plus_m_lite/weights.data".into(),
                    size_bytes: Some(181_646_464),
                    sha256: Some("1a06e1d27c810ffece90908b51af070c5ee066280cc970939d62a7c00a3893dd".into()),
                },
                ModelFileSpec {
                    filename: "OCR/paddleocr/ch_PP-OCRv6_small_det_infer.onnx".into(),
                    size_bytes: Some(9_880_512),
                    sha256: Some("d73e0058b7a8086bbd57f3d10b8bcd4ff95363f67e06e2762b5e814fe9c9410e".into()),
                },
                ModelFileSpec {
                    filename: "OCR/paddleocr/ch_PP-OCRv6_small_det_inference.yml".into(),
                    size_bytes: Some(1_070),
                    sha256: Some("ec3a7a04155cfe4393d1cdac866da47cbfafc7f2ee202d684d04d281f80427c6".into()),
                },
                ModelFileSpec {
                    filename: "OCR/paddleocr/ch_PP-OCRv6_small_rec_infer.onnx".into(),
                    size_bytes: Some(21_159_378),
                    sha256: Some("5435fd747c9e0efe15a96d0b378d5bd157e9492ed8fd80edf08f30d02fa24634".into()),
                },
                ModelFileSpec {
                    filename: "OCR/paddleocr/ch_PP-OCRv6_small_rec_inference.yml".into(),
                    size_bytes: Some(150_752),
                    sha256: Some("c0541b06832948d7d3052e9ac6b572c6063d79ecd800493f4ec14d1b901c16d7".into()),
                },
                ModelFileSpec {
                    filename: "OCR/paddleocr/ch_PP-OCRv6_tiny_det_infer.onnx".into(),
                    size_bytes: Some(1_780_590),
                    sha256: Some("193bab7a04fca699a6c82e6abb5b81bdb28177f0abd4062552b04908dafb19f8".into()),
                },
                ModelFileSpec {
                    filename: "OCR/paddleocr/ch_PP-OCRv6_tiny_det_inference.yml".into(),
                    size_bytes: Some(1_068),
                    sha256: Some("a1fa68ab31e29252936328e728633180908f997023d9eacb81f175e326676554".into()),
                },
                ModelFileSpec {
                    filename: "OCR/paddleocr/seal_PP-OCRv4_det_infer.onnx".into(),
                    size_bytes: Some(4_769_171),
                    sha256: Some("3e190df84542c2756975febe8f73603b587a23c7f7badfdd3fc8a986540d5bc0".into()),
                },
                ModelFileSpec {
                    filename: "OCR/paddleocr/seal_PP-OCRv4_det_inference.yml".into(),
                    size_bytes: Some(711),
                    sha256: Some("e5b8dd5a727602bdd526d9db152cc767bc761198c453460df7c8f7ae59d2ea3c".into()),
                },
                ModelFileSpec {
                    filename: "Table/LynxTSR/eyes_splitter.onnx".into(),
                    size_bytes: Some(43_789_130),
                    sha256: Some("49fce9ac7aed286352c6590e5e3fd954039b309ada764f92d6a0c49566402198".into()),
                },
                ModelFileSpec {
                    filename: "Table/LynxTSR/head.onnx".into(),
                    size_bytes: Some(4_194_299),
                    sha256: Some("f1e88cd6255c7083ce0a49fbd0210949686a0be921984e21e5507d9b114103bb".into()),
                },
                ModelFileSpec {
                    filename: "Table/unet.onnx".into(),
                    size_bytes: Some(8_335_007),
                    sha256: Some("0ea48d3a17e35ef5c2e498a5e799566073234d39b1079ca21d9f4fafe73c6d20".into()),
                },
            ],
            notes: "15 个文件，433.2 MB（413.2 MiB），Folio 启动 MinerU 时使用的小模型后端（含实测 SHA-256）。".into(),
        },
        ModelEntry {
            id: "MinerU2.5-Pro-2605-1.2B".into(),
            display_name: "MinerU2.5-Pro 1.2B（MLX / Safetensors）".into(),
            purpose: "ocr_vlm_mlx".into(),
            hf_repo: "opendatalab/MinerU2.5-Pro-2605-1.2B".into(),
            modelscope_repo: Some("OpenDataLab/MinerU2.5-Pro-2605-1.2B".into()),
            file_count: None,
            total_size_bytes: None,
            default_files: Vec::new(),
            notes: "MinerU 4.5 使用的最新视觉权重（2605）。完整 safetensors，用于进阶 mlx-vlm 8-bit 后端。".into(),
        },
        ModelEntry {
            id: "MinerU2.5-Pro-2605-1.2B-GGUF".into(),
            display_name: "MinerU2.5-Pro 1.2B（GGUF Q8_0）".into(),
            purpose: "ocr_vlm_gguf".into(),
            hf_repo: "jinzhenj/MinerU2.5-Pro-2605-1.2B-GGUF".into(),
            modelscope_repo: Some("jinzhenj/MinerU2.5-Pro-2605-1.2B-GGUF".into()),
            file_count: Some(2),
            total_size_bytes: None,
            default_files: vec![
                ModelFileSpec {
                    filename: "MinerU2.5-Pro-2605-1.2B-Q8_0.gguf".into(),
                    size_bytes: Some(531_066_496),
                    sha256: None,
                },
                ModelFileSpec {
                    filename: "mmproj-MinerU2.5-Pro-2605-1.2B-Q8_0.gguf".into(),
                    size_bytes: Some(709_409_600),
                    sha256: None,
                },
            ],
            notes: "MinerU 4.5 默认 llama.cpp 视觉权重（主模型 + mmproj，--parallel 2）。".into(),
        },
        ModelEntry {
            id: "google/embeddinggemma-2".into(),
            display_name: "EmbeddingGemma 2（768d）".into(),
            purpose: "embedding".into(),
            hf_repo: "google/embeddinggemma-2".into(),
            modelscope_repo: None,
            file_count: None,
            total_size_bytes: None,
            default_files: Vec::new(),
            notes: "740M 参数，768 维原生（纯文本约占 191 MB）；GGUF 可选 ggml-org/embeddinggemma-2-GGUF。".into(),
        },
        ModelEntry {
            id: "Qwen/Qwen3-Embedding-0.6B".into(),
            display_name: "Qwen3-Embedding-0.6B（1024d）".into(),
            purpose: "embedding".into(),
            hf_repo: "Qwen/Qwen3-Embedding-0.6B".into(),
            modelscope_repo: Some("Qwen/Qwen3-Embedding-0.6B".into()),
            file_count: None,
            total_size_bytes: None,
            default_files: Vec::new(),
            notes: "32K 上下文，1024 维原生，支持多语言 MRL。".into(),
        },
        ModelEntry {
            id: "Qwen/Qwen3-Reranker-0.6B".into(),
            display_name: "Qwen3-Reranker-0.6B".into(),
            purpose: "reranker".into(),
            hf_repo: "Qwen/Qwen3-Reranker-0.6B".into(),
            modelscope_repo: Some("Qwen/Qwen3-Reranker-0.6B".into()),
            file_count: None,
            total_size_bytes: None,
            default_files: Vec::new(),
            notes: "0.6B 可选重排模型，默认关闭（优先 RRF 融合）。".into(),
        },
        ModelEntry {
            id: "tencent/Hy-MT3-1.8B-GGUF".into(),
            display_name: "Hy-MT3 1.8B 翻译（GGUF）".into(),
            purpose: "translation".into(),
            hf_repo: "tencent/Hy-MT3-1.8B-GGUF".into(),
            modelscope_repo: Some("Tencent-Hunyuan/Hy-MT3-1.8B-GGUF".into()),
            file_count: Some(1),
            total_size_bytes: Some(1_908_528_448),
            default_files: vec![ModelFileSpec {
                filename: "Hy-MT3-1.8B-Q8_0.gguf".into(),
                size_bytes: Some(1_908_528_448),
                sha256: Some(
                    "03e246991a57d31fe01ac203331e032eabd327ffd0098e570411b811f6119af8".into(),
                ),
            }],
            notes: "Hy-MT3 最小规格，默认 Q8_0。其他参数量或量化可以从 Hugging Face 或 HF-Mirror 下载。".into(),
        },
        ModelEntry {
            id: "ggml-org/GLM-OCR-GGUF".into(),
            display_name: "GLM-OCR（GGUF Q8_0）".into(),
            purpose: "ocr_vlm_alt".into(),
            hf_repo: "ggml-org/GLM-OCR-GGUF".into(),
            modelscope_repo: Some("ggml-org/GLM-OCR-GGUF".into()),
            file_count: Some(2),
            total_size_bytes: None,
            default_files: vec![
                ModelFileSpec {
                    filename: "GLM-OCR-Q8_0.gguf".into(),
                    size_bytes: None,
                    sha256: None,
                },
                ModelFileSpec {
                    filename: "mmproj-GLM-OCR-Q8_0.gguf".into(),
                    size_bytes: None,
                    sha256: None,
                },
            ],
            notes: "可选本地 GGUF 视觉 OCR 后端。".into(),
        },
    ]
}

pub fn find_model_entry(model_id: &str) -> Option<ModelEntry> {
    model_registry().into_iter().find(|m| m.id == model_id)
}

/// MinerU packs that the local `mineru-api` process loads from its models directory.
pub fn is_mineru_pack(model_id: &str) -> bool {
    matches!(
        model_id,
        "MinerU-4.5_models_torch"
            | "MinerU-4.5_models_onnx"
            | "MinerU2.5-Pro-2605-1.2B"
            | "MinerU2.5-Pro-2605-1.2B-GGUF"
    )
}

/// Expand a leading `~/` against `$HOME`. Other paths are returned unchanged.
pub fn expand_user_path(raw: &str) -> PathBuf {
    if let Some(rest) = raw.strip_prefix("~/") {
        if let Some(home) = std::env::var_os("HOME") {
            return PathBuf::from(home).join(rest);
        }
    }
    PathBuf::from(raw)
}

/// Default Folio model directory used by the service hub.
pub fn default_folio_model_dir() -> PathBuf {
    expand_user_path("~/Library/Application Support/Folio/models")
}

/// MinerU home: `$MINERU_HOME` when set, otherwise `~/.mineru`.
pub fn mineru_home_dir() -> PathBuf {
    if let Ok(configured) = std::env::var("MINERU_HOME") {
        let trimmed = configured.trim();
        if !trimmed.is_empty() {
            return expand_user_path(trimmed);
        }
    }
    expand_user_path("~/.mineru")
}

/// Directory MinerU reads model packs from (`$MINERU_HOME/models` by default).
pub fn mineru_models_dir() -> PathBuf {
    mineru_home_dir().join("models")
}

/// Hard-link or copy MinerU packs from `source_root` into `dest_root` when the
/// destination file is missing. Existing destination files are left untouched.
pub fn sync_mineru_packs(source_root: &Path, dest_root: &Path) -> std::io::Result<()> {
    if source_root == dest_root || !source_root.is_dir() {
        return Ok(());
    }
    std::fs::create_dir_all(dest_root)?;
    for entry in model_registry() {
        if !is_mineru_pack(&entry.id) {
            continue;
        }
        let src_dir = source_root.join(&entry.id);
        if !src_dir.is_dir() {
            continue;
        }
        let dest_dir = dest_root.join(&entry.id);
        sync_model_tree(&src_dir, &dest_dir)?;
    }
    Ok(())
}

fn sync_model_tree(src_dir: &Path, dest_dir: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dest_dir)?;
    let mut stack = vec![src_dir.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for ent in std::fs::read_dir(&dir)? {
            let ent = ent?;
            let src = ent.path();
            let meta = std::fs::symlink_metadata(&src)?;
            if meta.file_type().is_symlink() {
                continue;
            }
            let rel = src.strip_prefix(src_dir).unwrap_or(src.as_path());
            let dest = dest_dir.join(rel);
            if meta.is_dir() {
                std::fs::create_dir_all(&dest)?;
                stack.push(src);
                continue;
            }
            if !meta.is_file() || dest.exists() {
                continue;
            }
            if let Some(parent) = dest.parent() {
                std::fs::create_dir_all(parent)?;
            }
            if std::fs::hard_link(&src, &dest).is_err() {
                std::fs::copy(&src, &dest)?;
            }
        }
    }
    Ok(())
}

/// Return an existing download when the target already matches the pinned size.
pub fn existing_download_outcome(
    target_path: &Path,
    expected_size: Option<u64>,
) -> Option<DownloadOutcome> {
    let meta = std::fs::metadata(target_path).ok()?;
    if !meta.is_file() {
        return None;
    }
    if let Some(expected) = expected_size {
        if meta.len() != expected {
            return None;
        }
    } else if meta.len() == 0 {
        return None;
    }
    let sha256 = crate::sha256_file_hex(target_path).ok()?;
    Some(DownloadOutcome {
        target_path: target_path.to_path_buf(),
        bytes_written: meta.len(),
        sha256,
    })
}

fn matches_bounded_pattern(bytes: &[u8], pattern: &[u8]) -> bool {
    let plen = pattern.len();
    if bytes.len() < plen {
        return false;
    }
    let mut i = 0;
    while i + plen <= bytes.len() {
        if &bytes[i..i + plen] == pattern {
            let left_ok = i == 0 || (!bytes[i - 1].is_ascii_alphanumeric() && bytes[i - 1] != b'.');
            let end = i + plen;
            let right_ok = end == bytes.len() || !bytes[end].is_ascii_alphanumeric();
            if left_ok && right_ok {
                return true;
            }
        }
        i += 1;
    }
    false
}

fn contains_stq_token(bytes: &[u8]) -> bool {
    let pat = b"stq";
    if bytes.len() < pat.len() {
        return false;
    }
    let mut i = 0;
    while i + pat.len() <= bytes.len() {
        if &bytes[i..i + pat.len()] == pat {
            let left_ok = i == 0 || !bytes[i - 1].is_ascii_alphanumeric();
            let end = i + pat.len();
            // Reject `stq`, `stq_0`, `stq-1_0`, `stq1_0`, `stq2`, etc. without matching e.g. `fastquery`.
            let right_ok =
                end == bytes.len() || matches!(bytes[end], b'_' | b'-' | b'.' | b'0'..=b'9');
            if left_ok && right_ok {
                return true;
            }
        }
        i += 1;
    }
    false
}

/// Reject STQ 1.25Bit / 2Bit quants that require custom `llama.cpp` PR #22836 kernels.
///
/// Uses token-boundary checks so `1.25_bit`, `1.25-bit`, `2_bit`, `2-bit`, `STQ_0`,
/// `STQ-1_0`, `STQ1_0`, and `STQ2` are rejected without false-positiving `12Bit` or `32bit`.
pub fn is_safe_gguf_quant(filename: &str) -> bool {
    let base = filename.rsplit(['/', '\\']).next().unwrap_or(filename);
    let lower = base.to_ascii_lowercase();
    let bytes = lower.as_bytes();
    const UNSAFE_BIT_PATTERNS: [&[u8]; 6] = [
        b"1.25bit",
        b"1.25_bit",
        b"1.25-bit",
        b"2bit",
        b"2_bit",
        b"2-bit",
    ];
    if UNSAFE_BIT_PATTERNS
        .iter()
        .any(|pat| matches_bounded_pattern(bytes, pat))
    {
        return false;
    }
    !contains_stq_token(bytes)
}

/// Validate a model download filename strictly against path traversal, absolute paths,
/// backslashes, null/control chars, URI query/fragment injection, and `.`/`..` segments.
///
/// Returns a normalized relative `PathBuf` containing only `Component::Normal` segments.
pub fn validate_model_filename(filename: &str) -> Result<PathBuf, ModelHubError> {
    if filename.is_empty()
        || filename == "."
        || filename == ".."
        || filename.starts_with('/')
        || filename.ends_with('/')
    {
        return Err(ModelHubError::InvalidModelFilename(filename.to_string()));
    }
    if filename
        .chars()
        .any(|c| c == '\\' || c == ':' || c == '?' || c == '#' || c.is_control())
    {
        return Err(ModelHubError::InvalidModelFilename(filename.to_string()));
    }
    for seg in filename.split('/') {
        if seg.is_empty() || seg == "." || seg == ".." {
            return Err(ModelHubError::InvalidModelFilename(filename.to_string()));
        }
    }
    let mut normalized = PathBuf::new();
    for comp in Path::new(filename).components() {
        match comp {
            Component::Normal(part) => normalized.push(part),
            Component::CurDir
            | Component::ParentDir
            | Component::RootDir
            | Component::Prefix(_) => {
                return Err(ModelHubError::InvalidModelFilename(filename.to_string()));
            }
        }
    }
    if normalized.as_os_str().is_empty() {
        return Err(ModelHubError::InvalidModelFilename(filename.to_string()));
    }
    Ok(normalized)
}

/// Validate a registry `model_id` and map `/` to `--` as a single safe directory basename.
pub fn safe_model_dir_name(model_id: &str) -> Result<String, ModelHubError> {
    if model_id.is_empty()
        || model_id == "."
        || model_id == ".."
        || model_id.starts_with('/')
        || model_id.ends_with('/')
    {
        return Err(ModelHubError::InvalidModelId(model_id.to_string()));
    }
    if model_id
        .chars()
        .any(|c| c == '\\' || c == ':' || c.is_control())
    {
        return Err(ModelHubError::InvalidModelId(model_id.to_string()));
    }
    for seg in model_id.split('/') {
        if seg.is_empty() || seg == "." || seg == ".." {
            return Err(ModelHubError::InvalidModelId(model_id.to_string()));
        }
    }
    let dir_name = model_id.replace('/', "--");
    let mut comps = Path::new(&dir_name).components();
    match (comps.next(), comps.next()) {
        (Some(Component::Normal(_)), None) => Ok(dir_name),
        _ => Err(ModelHubError::InvalidModelId(model_id.to_string())),
    }
}

fn reject_if_symlink(path: &Path, label: &str) -> Result<(), ModelHubError> {
    match std::fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() => {
            Err(ModelHubError::PathEscape(label.to_string()))
        }
        Ok(_) => Ok(()),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(err.into()),
    }
}

fn legacy_part_path_for(target_path: &Path) -> PathBuf {
    target_path.with_extension(match target_path.extension().and_then(|e| e.to_str()) {
        Some(ext) if !ext.is_empty() => format!("{ext}.part"),
        _ => "part".to_string(),
    })
}

fn unique_part_path(target_path: &Path) -> PathBuf {
    use rand::RngExt;
    use std::sync::atomic::{AtomicU64, Ordering};

    static PART_SEQ: AtomicU64 = AtomicU64::new(0);
    let pid = std::process::id();
    let seq = PART_SEQ.fetch_add(1, Ordering::Relaxed);
    let mut nonce = [0u8; 8];
    rand::rng().fill(&mut nonce);
    let file_name = target_path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("download");
    target_path.with_file_name(format!(
        "{file_name}.{pid}.{seq}.{}.part",
        hex::encode(nonce)
    ))
}

/// Safely resolve `<model_dir>/<safe_model_dir_name>/<validated_filename>`, verifying
/// lexical containment, rejecting symlink components (including dangling symlinks and
/// `<target>.part` symlinks), and confirming canonical containment inside `<model_dir>`.
pub fn resolve_model_target_path(
    model_dir: &Path,
    model_id: &str,
    filename: &str,
) -> Result<PathBuf, ModelHubError> {
    let dir_name = safe_model_dir_name(model_id)?;
    let rel_file = validate_model_filename(filename)?;
    let model_root = model_dir.join(&dir_name);
    let candidate = model_root.join(&rel_file);

    if !candidate.starts_with(&model_root) || !model_root.starts_with(model_dir) {
        return Err(ModelHubError::PathEscape(filename.to_string()));
    }

    // Reject any symlink component below `model_dir` (including dangling symlinks,
    // which `Path::exists()` misses) as well as any symlink at `<target>.part`.
    let mut cur = model_root.clone();
    reject_if_symlink(&cur, model_id)?;
    for comp in rel_file.components() {
        cur.push(comp.as_os_str());
        reject_if_symlink(&cur, filename)?;
    }
    let part_path = legacy_part_path_for(&candidate);
    reject_if_symlink(&part_path, &format!("{filename}.part"))?;

    // Secondary canonical containment check when `model_dir` exists on disk.
    if let Ok(canonical_dir) = std::fs::canonicalize(model_dir) {
        let mut probe = candidate.as_path();
        while probe != model_dir && std::fs::symlink_metadata(probe).is_err() {
            let Some(parent) = probe.parent() else {
                break;
            };
            probe = parent;
        }
        if std::fs::symlink_metadata(probe).is_ok() {
            let canonical_probe = std::fs::canonicalize(probe)?;
            if !canonical_probe.starts_with(&canonical_dir) {
                return Err(ModelHubError::PathEscape(filename.to_string()));
            }
        }
    }

    Ok(candidate)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HfRepoFile {
    pub filename: String,
    pub size_bytes: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HfModelPreview {
    pub repo: String,
    pub series_match: bool,
    pub files: Vec<HfRepoFile>,
}

/// Accept `org/name` or a Hugging Face / HF-Mirror model URL.
pub fn normalize_hf_repo(raw: &str) -> Result<String, ModelHubError> {
    let mut repo = raw.trim().trim_end_matches('/').to_string();
    for prefix in [
        "https://huggingface.co/",
        "http://huggingface.co/",
        "https://hf-mirror.com/",
        "http://hf-mirror.com/",
    ] {
        if let Some(rest) = repo.strip_prefix(prefix) {
            repo = rest.to_string();
            break;
        }
    }
    if let Some((head, _)) = repo.split_once("/tree/") {
        repo = head.to_string();
    }
    if let Some((head, _)) = repo.split_once("/resolve/") {
        repo = head.to_string();
    }
    let repo = repo.trim_matches('/').to_string();
    if repo.split('/').count() != 2 {
        return Err(ModelHubError::InvalidHfRepo(raw.to_string()));
    }
    safe_model_dir_name(&repo)?;
    Ok(repo)
}

fn series_key(text: &str) -> Option<&'static str> {
    let lower = text.to_ascii_lowercase();
    const KEYS: [&str; 8] = [
        "hy-mt3",
        "hy-mt2",
        "mineru2.5",
        "mineru-4.5",
        "embeddinggemma",
        "qwen3-embedding",
        "qwen3-reranker",
        "glm-ocr",
    ];
    KEYS.into_iter().find(|key| lower.contains(key))
}

/// Loose name match. A shared series token is enough; the user can also confirm.
pub fn loose_series_match(catalog_model_id: &str, repo: &str) -> bool {
    match (series_key(catalog_model_id), series_key(repo)) {
        (Some(left), Some(right)) => left == right || left.contains(right) || right.contains(left),
        _ => {
            let left = catalog_model_id
                .rsplit('/')
                .next()
                .unwrap_or(catalog_model_id)
                .to_ascii_lowercase();
            let right = repo.rsplit('/').next().unwrap_or(repo).to_ascii_lowercase();
            left.len() >= 4 && (right.contains(&left) || left.contains(&right))
        }
    }
}

fn hf_host(source: ModelSource) -> Result<&'static str, ModelHubError> {
    match source {
        ModelSource::Huggingface => Ok("https://huggingface.co"),
        ModelSource::HfMirror => Ok("https://hf-mirror.com"),
        ModelSource::Modelscope | ModelSource::Local => Err(ModelHubError::CustomDownloadNeedsHf),
    }
}

fn is_listed_model_file(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    if lower.starts_with('.') || lower.contains("/.") {
        return false;
    }
    [
        ".gguf",
        ".safetensors",
        ".onnx",
        ".bin",
        ".json",
        ".yml",
        ".yaml",
        ".model",
        ".npz",
        ".data",
        ".zip",
        ".npy",
    ]
    .iter()
    .any(|ext| lower.ends_with(ext))
}

/// List downloadable files in a Hugging Face repo through the configured HF source.
pub async fn list_hf_repo_files(
    http: &HttpClient,
    source: ModelSource,
    repo: &str,
) -> Result<Vec<HfRepoFile>, ModelHubError> {
    let repo = normalize_hf_repo(repo)?;
    let host = hf_host(source)?;
    let url = format!("{host}/api/models/{repo}/tree/main?recursive=true");
    let resp = http.get(&url).await?;
    if !resp.status().is_success() {
        return Err(ModelHubError::HfList(format!(
            "HTTP {} ({url})",
            resp.status().as_u16()
        )));
    }
    let bytes = resp
        .bytes()
        .await
        .map_err(|e| ModelHubError::HfList(e.to_string()))?;
    if bytes.len() > 2_000_000 {
        return Err(ModelHubError::HfList("文件列表过大".into()));
    }
    let rows: Vec<serde_json::Value> =
        serde_json::from_slice(&bytes).map_err(|e| ModelHubError::HfList(e.to_string()))?;
    let mut files = Vec::new();
    for row in rows {
        if row.get("type").and_then(|v| v.as_str()) != Some("file") {
            continue;
        }
        let Some(path) = row.get("path").and_then(|v| v.as_str()) else {
            continue;
        };
        if !is_listed_model_file(path) || validate_model_filename(path).is_err() {
            continue;
        }
        if !is_safe_gguf_quant(path) {
            continue;
        }
        let size_bytes = row
            .get("lfs")
            .and_then(|lfs| lfs.get("size"))
            .and_then(|v| v.as_u64())
            .or_else(|| row.get("size").and_then(|v| v.as_u64()));
        files.push(HfRepoFile {
            filename: path.to_string(),
            size_bytes,
        });
    }
    files.sort_by(|a, b| a.filename.cmp(&b.filename));
    Ok(files)
}

pub fn resolve_hf_repo_file_url(
    source: ModelSource,
    repo: &str,
    filename: &str,
) -> Result<String, ModelHubError> {
    let repo = normalize_hf_repo(repo)?;
    let rel = validate_model_filename(filename)?;
    let clean = rel
        .components()
        .filter_map(|c| c.as_os_str().to_str())
        .collect::<Vec<_>>()
        .join("/");
    if !is_safe_gguf_quant(&clean) {
        return Err(ModelHubError::UnsafeQuantization(clean));
    }
    let host = hf_host(source)?;
    Ok(format!("{host}/{repo}/resolve/main/{clean}"))
}

/// Resolve direct file download URL for the configured `ModelSource`.
pub fn resolve_download_url(
    entry: &ModelEntry,
    filename: &str,
    source: ModelSource,
) -> Result<String, ModelHubError> {
    let rel = validate_model_filename(filename)?;
    let clean_file = rel
        .components()
        .filter_map(|c| c.as_os_str().to_str())
        .collect::<Vec<_>>()
        .join("/");
    if !is_safe_gguf_quant(&clean_file) {
        return Err(ModelHubError::UnsafeQuantization(clean_file));
    }

    match source {
        ModelSource::Huggingface => Ok(format!(
            "https://huggingface.co/{}/resolve/main/{}",
            entry.hf_repo, clean_file
        )),
        ModelSource::HfMirror => Ok(format!(
            "https://hf-mirror.com/{}/resolve/main/{}",
            entry.hf_repo, clean_file
        )),
        ModelSource::Modelscope => {
            let repo = entry.modelscope_repo.as_deref().ok_or_else(|| {
                ModelHubError::ModelScopeUnavailable {
                    model_id: entry.id.clone(),
                }
            })?;
            Ok(format!(
                "https://modelscope.cn/models/{repo}/resolve/master/{clean_file}"
            ))
        }
        ModelSource::Local => Err(ModelHubError::LocalModeRefusesRemote {
            model_id: entry.id.clone(),
        }),
    }
}

/// Return mirror and MinerU environment variables required for `source`.
///
/// Injects `HF_ENDPOINT=https://hf-mirror.com` and `HF_HUB_DISABLE_XET=1` for
/// `hf_mirror` to prevent Xet LFS stalls at 0%.
pub fn mirror_env_vars(source: ModelSource) -> Vec<(String, String)> {
    match source {
        ModelSource::Huggingface => vec![("MINERU_MODEL_SOURCE".into(), "huggingface".into())],
        ModelSource::HfMirror => vec![
            ("HF_ENDPOINT".into(), "https://hf-mirror.com".into()),
            ("HF_HUB_DISABLE_XET".into(), "1".into()),
            ("MINERU_MODEL_SOURCE".into(), "huggingface".into()),
        ],
        ModelSource::Modelscope => vec![("MINERU_MODEL_SOURCE".into(), "modelscope".into())],
        ModelSource::Local => vec![("MINERU_MODEL_SOURCE".into(), "local".into())],
    }
}

/// Check if a model directory appears genuinely installed (ignores empty subdirs,
/// `.part` temp files, and tiny stub files).
pub fn is_model_installed(model_dir: &Path, entry: &ModelEntry) -> bool {
    let dir_name = entry.id.replace('/', "--");
    let candidate_a = model_dir.join(&entry.id);
    let candidate_b = model_dir.join(&dir_name);
    for dir in [candidate_a, candidate_b] {
        if !dir.is_dir() {
            continue;
        }
        if dir.join(".mineru_complete").is_file() {
            return true;
        }
        if !entry.default_files.is_empty() {
            let all_present = entry.default_files.iter().all(|spec| {
                let p = dir.join(&spec.filename);
                std::fs::metadata(&p)
                    .map(|m| {
                        m.is_file()
                            && match spec.size_bytes {
                                Some(expected) => m.len() == expected,
                                None => m.len() >= 1024,
                            }
                    })
                    .unwrap_or(false)
            });
            if all_present {
                return true;
            }
            continue;
        }
        let (file_count, total_bytes) = scan_regular_model_files(&dir);
        let count_ok = entry
            .file_count
            .map(|c| file_count >= c)
            .unwrap_or(file_count >= 1);
        let size_ok = entry
            .total_size_bytes
            .map(|sz| total_bytes >= sz)
            .unwrap_or(total_bytes >= 1024);
        if count_ok && size_ok {
            return true;
        }
    }
    false
}

fn scan_regular_model_files(root: &Path) -> (u32, u64) {
    let mut stack = vec![root.to_path_buf()];
    let mut files = 0_u32;
    let mut bytes = 0_u64;
    while let Some(dir) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&dir) else {
            continue;
        };
        for ent in rd.flatten() {
            let p = ent.path();
            let Ok(meta) = std::fs::symlink_metadata(&p) else {
                continue;
            };
            if meta.file_type().is_symlink() {
                continue;
            }
            if meta.is_dir() {
                stack.push(p);
                continue;
            }
            let name = ent.file_name().to_string_lossy().to_string();
            if name.ends_with(".part") || name.starts_with('.') {
                continue;
            }
            if meta.is_file() && meta.len() > 0 {
                files = files.saturating_add(1);
                bytes = bytes.saturating_add(meta.len());
            }
        }
    }
    (files, bytes)
}

/// Build catalog status list for UI display without hitting the network.
pub fn list_model_catalog_status(model_dir: &Path, source: ModelSource) -> Vec<ModelCatalogStatus> {
    list_model_catalog_status_with_mineru(model_dir, &mineru_models_dir(), source)
}

/// Catalog status that also treats MinerU packs already present under `mineru_models_dir`
/// as installed, so an existing MinerU download is visible before Folio copies it.
pub fn list_model_catalog_status_with_mineru(
    model_dir: &Path,
    mineru_models_dir: &Path,
    source: ModelSource,
) -> Vec<ModelCatalogStatus> {
    let env = mirror_env_vars(source);
    model_registry()
        .into_iter()
        .map(|entry| {
            let installed = is_model_installed(model_dir, &entry)
                || (is_mineru_pack(&entry.id) && is_model_installed(mineru_models_dir, &entry));
            let sample_file = entry
                .default_files
                .first()
                .map(|f| f.filename.as_str())
                .unwrap_or("config.json");
            let resolved_sample_url = resolve_download_url(&entry, sample_file, source).ok();
            let local_path = model_dir
                .join(entry.id.replace('/', "--"))
                .display()
                .to_string();
            ModelCatalogStatus {
                entry,
                installed,
                local_path,
                resolved_sample_url,
                mirror_env: env.clone(),
            }
        })
        .collect()
}

/// Atomically download a single file via `HttpClient` (strictly honoring offline lock):
/// 1. Refuses `ModelSource::Local`.
/// 2. Streams into a unique `<file>.<pid>.<seq>.<nonce>.part` temp file while computing streaming `SHA-256` and exact byte size.
/// 3. Deletes the unique `.part` temp file on any checksum/size mismatch, HTTP error, or cancellation.
/// 4. Fsyncs and atomically renames the unique `.part` temp file -> `<target>` on success.
pub async fn download_verified_file(
    http: &HttpClient,
    source: ModelSource,
    url: &str,
    target_path: &Path,
    expected_size: Option<u64>,
    expected_sha256: Option<&str>,
    cancel: CancellationToken,
) -> Result<DownloadOutcome, ModelHubError> {
    if source == ModelSource::Local {
        return Err(ModelHubError::LocalModeRefusesRemote {
            model_id: target_path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("unknown")
                .to_string(),
        });
    }

    if let Some(name) = target_path.file_name().and_then(|n| n.to_str()) {
        if !is_safe_gguf_quant(name) {
            return Err(ModelHubError::UnsafeQuantization(name.to_string()));
        }
    }

    // Strict offline lock check via single HTTP gateway before opening any file.
    http.parse_and_check(url)?;

    // Refuse pre-existing symlinks (live or dangling) at target or legacy `<target>.part`.
    let target_label = target_path.display().to_string();
    reject_if_symlink(target_path, &target_label)?;
    let legacy_part = legacy_part_path_for(target_path);
    let legacy_part_label = legacy_part.display().to_string();
    reject_if_symlink(&legacy_part, &legacy_part_label)?;

    if let Some(parent) = target_path.parent() {
        if !parent.as_os_str().is_empty() {
            tokio::fs::create_dir_all(parent).await?;
        }
    }

    let resp = http.get(url).await?;
    let status = resp.status();
    if !status.is_success() {
        return Err(ModelHubError::HttpStatus {
            status: status.as_u16(),
            url: url.to_string(),
        });
    }

    let part_path = unique_part_path(target_path);
    let file = tokio::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&part_path)
        .await?;

    let result =
        stream_to_part_and_verify(resp, file, expected_size, expected_sha256, cancel).await;

    match result {
        Ok((bytes_written, sha256)) => {
            if let Err(err) = reject_if_symlink(target_path, &target_label) {
                let _ = tokio::fs::remove_file(&part_path).await;
                return Err(err);
            }
            if let Err(err) = tokio::fs::rename(&part_path, target_path).await {
                let _ = tokio::fs::remove_file(&part_path).await;
                return Err(err.into());
            }
            Ok(DownloadOutcome {
                target_path: target_path.to_path_buf(),
                bytes_written,
                sha256,
            })
        }
        Err(err) => {
            let _ = tokio::fs::remove_file(&part_path).await;
            Err(err)
        }
    }
}

async fn stream_to_part_and_verify(
    resp: reqwest::Response,
    mut file: tokio::fs::File,
    expected_size: Option<u64>,
    expected_sha256: Option<&str>,
    cancel: CancellationToken,
) -> Result<(u64, String), ModelHubError> {
    let mut hasher = Sha256::new();
    let mut total: u64 = 0;
    let mut stream = resp.bytes_stream();

    loop {
        tokio::select! {
            _ = cancel.cancelled() => {
                return Err(ModelHubError::Canceled);
            }
            next = stream.next() => {
                match next {
                    Some(Ok(chunk)) => {
                        file.write_all(&chunk).await?;
                        hasher.update(&chunk);
                        total = total.saturating_add(chunk.len() as u64);
                    }
                    Some(Err(err)) => return Err(err.into()),
                    None => break,
                }
            }
        }
    }

    file.flush().await?;
    file.sync_all().await?;
    drop(file);

    if let Some(exp) = expected_size {
        if total != exp {
            return Err(ModelHubError::SizeMismatch {
                expected: exp,
                actual: total,
            });
        }
    }

    let digest_hex = hex::encode(hasher.finalize());
    if let Some(exp_sha) = expected_sha256 {
        let normalized_exp = exp_sha.trim().to_ascii_lowercase();
        if digest_hex != normalized_exp {
            return Err(ModelHubError::ChecksumMismatch {
                expected: normalized_exp,
                actual: digest_hex,
            });
        }
    }

    Ok((total, digest_hex))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicBool;
    use std::sync::Arc;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    #[test]
    fn registry_and_urls_match_survey_specs() {
        let torch = find_model_entry("MinerU-4.5_models_torch").unwrap();
        assert_eq!(torch.file_count, Some(15));
        assert_eq!(torch.total_size_bytes, Some(411_642_191));
        assert_eq!(torch.default_files.len(), 15);
        let torch_sum: u64 = torch
            .default_files
            .iter()
            .map(|f| f.size_bytes.expect("verified size"))
            .sum();
        assert_eq!(torch_sum, 411_642_191);
        assert!(torch
            .default_files
            .iter()
            .all(|f| f.sha256.as_ref().is_some_and(|h| h.len() == 64)));
        assert_eq!(
            resolve_download_url(&torch, "config.json", ModelSource::Huggingface).unwrap(),
            "https://huggingface.co/opendatalab/MinerU-4.5_models_torch/resolve/main/config.json"
        );
        assert_eq!(
            resolve_download_url(&torch, "config.json", ModelSource::HfMirror).unwrap(),
            "https://hf-mirror.com/opendatalab/MinerU-4.5_models_torch/resolve/main/config.json"
        );
        assert_eq!(
            resolve_download_url(&torch, "config.json", ModelSource::Modelscope).unwrap(),
            "https://modelscope.cn/models/OpenDataLab/MinerU-4.5_models_torch/resolve/master/config.json"
        );
        assert!(matches!(
            resolve_download_url(&torch, "config.json", ModelSource::Local),
            Err(ModelHubError::LocalModeRefusesRemote { .. })
        ));

        let onnx = find_model_entry("MinerU-4.5_models_onnx").unwrap();
        assert_eq!(onnx.total_size_bytes, Some(433_220_824));

        // Unverified ModelScope slugs must remain None and refuse fake URLs
        let gemma = find_model_entry("google/embeddinggemma-2").unwrap();
        assert!(gemma.modelscope_repo.is_none());
        assert!(matches!(
            resolve_download_url(&gemma, "config.json", ModelSource::Modelscope),
            Err(ModelHubError::ModelScopeUnavailable { .. })
        ));

        // Reject STQ 1.25Bit / 2Bit quants
        let hymt = find_model_entry("tencent/Hy-MT3-1.8B-GGUF").unwrap();
        assert_eq!(
            hymt.modelscope_repo.as_deref(),
            Some("Tencent-Hunyuan/Hy-MT3-1.8B-GGUF")
        );
        assert!(matches!(
            resolve_download_url(&hymt, "Hy-MT3-1.8B-1.25Bit.gguf", ModelSource::Huggingface),
            Err(ModelHubError::UnsafeQuantization(_))
        ));
        assert!(
            resolve_download_url(&hymt, "Hy-MT3-1.8B-Q8_0.gguf", ModelSource::Huggingface).is_ok()
        );
        assert_eq!(
            resolve_download_url(&hymt, "Hy-MT3-1.8B-Q8_0.gguf", ModelSource::Modelscope).unwrap(),
            "https://modelscope.cn/models/Tencent-Hunyuan/Hy-MT3-1.8B-GGUF/resolve/master/Hy-MT3-1.8B-Q8_0.gguf"
        );
    }

    #[test]
    fn loose_series_match_accepts_same_family_and_hf_urls() {
        assert!(loose_series_match(
            "tencent/Hy-MT3-1.8B-GGUF",
            "tencent/Hy-MT3-7B-GGUF"
        ));
        assert!(loose_series_match(
            "tencent/Hy-MT3-1.8B-GGUF",
            "Xylolabs/Hy-MT3-1.8B-GGUF"
        ));
        assert!(!loose_series_match(
            "tencent/Hy-MT3-1.8B-GGUF",
            "Qwen/Qwen3-Embedding-0.6B"
        ));
        assert_eq!(
            normalize_hf_repo("https://hf-mirror.com/tencent/Hy-MT3-1.8B-GGUF/tree/main").unwrap(),
            "tencent/Hy-MT3-1.8B-GGUF"
        );
        assert_eq!(
            resolve_hf_repo_file_url(
                ModelSource::HfMirror,
                "tencent/Hy-MT3-1.8B-GGUF",
                "Hy-MT3-1.8B-Q4_K_M.gguf"
            )
            .unwrap(),
            "https://hf-mirror.com/tencent/Hy-MT3-1.8B-GGUF/resolve/main/Hy-MT3-1.8B-Q4_K_M.gguf"
        );
    }

    #[test]
    fn mirror_env_injects_hf_hub_disable_xet_for_hf_mirror() {
        let env = mirror_env_vars(ModelSource::HfMirror);
        assert!(env.contains(&("HF_ENDPOINT".into(), "https://hf-mirror.com".into())));
        assert!(env.contains(&("HF_HUB_DISABLE_XET".into(), "1".into())));
        assert!(env.contains(&("MINERU_MODEL_SOURCE".into(), "huggingface".into())));

        let local_env = mirror_env_vars(ModelSource::Local);
        assert_eq!(
            local_env,
            vec![("MINERU_MODEL_SOURCE".into(), "local".into())]
        );
    }

    async fn serve_bytes_once(payload: &'static [u8]) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 1024];
            let _ = sock.read(&mut buf).await;
            let header = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                payload.len()
            );
            sock.write_all(header.as_bytes()).await.unwrap();
            sock.write_all(payload).await.unwrap();
        });
        format!("http://{addr}/model.bin")
    }

    #[tokio::test]
    async fn atomic_verified_download_renames_on_match_and_cleans_part_on_mismatch() {
        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/test_tmp")
            .join(format!("model_hub_{}", uuid::Uuid::new_v4()));
        let http = HttpClient::new(Arc::new(AtomicBool::new(false))).unwrap();

        let body = b"folio-verified-model-weights-v1";
        let expected_sha = hex::encode(Sha256::digest(body));

        let assert_no_part_files = |folder: &Path| {
            let leftover: Vec<_> = std::fs::read_dir(folder)
                .unwrap()
                .filter_map(|e| e.ok())
                .filter(|e| e.file_name().to_string_lossy().ends_with(".part"))
                .collect();
            assert!(
                leftover.is_empty(),
                "expected zero leftover .part files, found: {leftover:?}"
            );
        };

        // 1. Valid checksum & size -> atomic rename succeeds
        let url_ok = serve_bytes_once(body).await;
        let target_ok = dir.join("ok.gguf");
        let out = download_verified_file(
            &http,
            ModelSource::Huggingface,
            &url_ok,
            &target_ok,
            Some(body.len() as u64),
            Some(&expected_sha),
            CancellationToken::new(),
        )
        .await
        .unwrap();
        assert_eq!(out.bytes_written, body.len() as u64);
        assert_eq!(out.sha256, expected_sha);
        assert!(target_ok.is_file());
        assert_no_part_files(&dir);

        // 2. Corrupted SHA-256 -> error & .part deleted
        let url_bad_sha = serve_bytes_once(body).await;
        let target_bad = dir.join("bad_sha.gguf");
        let err = download_verified_file(
            &http,
            ModelSource::Huggingface,
            &url_bad_sha,
            &target_bad,
            Some(body.len() as u64),
            Some("0000000000000000000000000000000000000000000000000000000000000000"),
            CancellationToken::new(),
        )
        .await
        .unwrap_err();
        assert!(matches!(err, ModelHubError::ChecksumMismatch { .. }));
        assert!(!target_bad.exists());
        assert_no_part_files(&dir);

        // 3. Size mismatch -> error & .part deleted
        let url_bad_sz = serve_bytes_once(body).await;
        let target_sz = dir.join("bad_sz.gguf");
        let err = download_verified_file(
            &http,
            ModelSource::Huggingface,
            &url_bad_sz,
            &target_sz,
            Some((body.len() as u64) + 10),
            None,
            CancellationToken::new(),
        )
        .await
        .unwrap_err();
        assert!(matches!(err, ModelHubError::SizeMismatch { .. }));
        assert!(!target_sz.exists());
        assert_no_part_files(&dir);

        // 4. Local mode refuses remote download even with loopback server
        let err = download_verified_file(
            &http,
            ModelSource::Local,
            "https://huggingface.co/opendatalab/MinerU-4.5_models_torch/resolve/main/a.bin",
            &dir.join("local.bin"),
            None,
            None,
            CancellationToken::new(),
        )
        .await
        .unwrap_err();
        assert!(matches!(err, ModelHubError::LocalModeRefusesRemote { .. }));

        // 5. Offline lock blocks remote model downloads before touching disk
        let locked_http = HttpClient::new(Arc::new(AtomicBool::new(true))).unwrap();
        let err = download_verified_file(
            &locked_http,
            ModelSource::HfMirror,
            "https://hf-mirror.com/opendatalab/MinerU-4.5_models_torch/resolve/main/a.bin",
            &dir.join("blocked.bin"),
            None,
            None,
            CancellationToken::new(),
        )
        .await
        .unwrap_err();
        assert!(matches!(
            err,
            ModelHubError::Http(HttpError::BlockedByOfflineLock { .. })
        ));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn model_filename_and_id_validators_block_traversal_and_escape() {
        let torch = find_model_entry("MinerU-4.5_models_torch").unwrap();
        let bad_files = [
            "",
            ".",
            "..",
            "/etc/passwd",
            "../../other/evil.gguf",
            "sub/../evil.gguf",
            "sub/./model.gguf",
            "sub//model.gguf",
            "trailing/",
            "a\\b.gguf",
            "bad\0.gguf",
            "bad\n.gguf",
            "C:evil.gguf",
            "model.gguf?token=1",
            "model.gguf#frag",
        ];
        for bad in bad_files {
            assert!(
                validate_model_filename(bad).is_err(),
                "validate_model_filename must reject {bad:?}"
            );
            assert!(
                resolve_download_url(&torch, bad, ModelSource::Huggingface).is_err(),
                "resolve_download_url must reject {bad:?}"
            );
        }

        assert!(validate_model_filename("model.gguf").is_ok());
        assert!(validate_model_filename("onnx/model.onnx").is_ok());

        for bad_id in ["", ".", "..", "/abs", "a/../b", "a\\b", "a\0b", "a:b", "a/"] {
            assert!(
                safe_model_dir_name(bad_id).is_err(),
                "safe_model_dir_name must reject {bad_id:?}"
            );
        }
        assert_eq!(
            safe_model_dir_name("google/embeddinggemma-2").unwrap(),
            "google--embeddinggemma-2"
        );

        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/test_tmp")
            .join(format!("model_hub_escape_{}", uuid::Uuid::new_v4()));
        let outside = root
            .parent()
            .unwrap()
            .join(format!("outside_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        std::fs::create_dir_all(&outside).unwrap();

        assert!(
            resolve_model_target_path(&root, "google/embeddinggemma-2", "../../evil.gguf").is_err()
        );
        assert!(
            resolve_model_target_path(&root, "google/embeddinggemma-2", "/etc/passwd").is_err()
        );
        assert!(resolve_model_target_path(&root, "google/embeddinggemma-2", "ok.gguf").is_ok());

        #[cfg(unix)]
        {
            let link_dir = root.join("google--embeddinggemma-2");
            std::os::unix::fs::symlink(&outside, &link_dir).unwrap();
            assert!(
                matches!(
                    resolve_model_target_path(&root, "google/embeddinggemma-2", "ok.gguf"),
                    Err(ModelHubError::PathEscape(_))
                ),
                "symlink escaping model_dir must be rejected"
            );
        }

        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&outside);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn dangling_and_part_symlinks_are_rejected_without_following() {
        let base = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/test_tmp")
            .join(format!("model_hub_symlink_{}", uuid::Uuid::new_v4()));
        let root = base.join("models");
        let outside = base.join("outside");
        let entry_dir = root.join("google--embeddinggemma-2");
        std::fs::create_dir_all(&entry_dir).unwrap();
        std::fs::create_dir_all(&outside).unwrap();

        // 1. Dangling target symlink pointing outside `model_dir`
        let dangling_target = entry_dir.join("dangling.gguf");
        let outside_missing = outside.join("missing.gguf");
        std::os::unix::fs::symlink(&outside_missing, &dangling_target).unwrap();
        assert!(
            matches!(
                resolve_model_target_path(&root, "google/embeddinggemma-2", "dangling.gguf"),
                Err(ModelHubError::PathEscape(_))
            ),
            "dangling symlink target must be rejected with PathEscape"
        );

        // 2. Dangling intermediate directory symlink pointing outside `model_dir`
        let dangling_sub = entry_dir.join("sub");
        std::os::unix::fs::symlink(outside.join("missing_dir"), &dangling_sub).unwrap();
        assert!(
            matches!(
                resolve_model_target_path(&root, "google/embeddinggemma-2", "sub/model.gguf"),
                Err(ModelHubError::PathEscape(_))
            ),
            "dangling intermediate symlink must be rejected with PathEscape"
        );

        // 3. Pre-existing `<target>.part` symlink pointing outside `model_dir`
        let target_ok = entry_dir.join("ok.gguf");
        let part_link = entry_dir.join("ok.gguf.part");
        let outside_victim = outside.join("victim.txt");
        std::os::unix::fs::symlink(&outside_victim, &part_link).unwrap();
        assert!(
            matches!(
                resolve_model_target_path(&root, "google/embeddinggemma-2", "ok.gguf"),
                Err(ModelHubError::PathEscape(_))
            ),
            "pre-existing .part symlink must be rejected by resolve_model_target_path"
        );

        let http = HttpClient::new(Arc::new(AtomicBool::new(false))).unwrap();
        let err = download_verified_file(
            &http,
            ModelSource::Huggingface,
            "http://127.0.0.1:9/model.bin",
            &target_ok,
            None,
            None,
            CancellationToken::new(),
        )
        .await
        .unwrap_err();
        assert!(
            matches!(err, ModelHubError::PathEscape(_)),
            "download_verified_file must reject pre-existing .part symlink, got {err:?}"
        );
        assert!(
            !outside_victim.exists(),
            "outside victim must never be created"
        );
        assert!(
            std::fs::symlink_metadata(&target_ok).is_err(),
            "target must not be created or replaced with symlink"
        );

        // 4. Pre-existing dangling symlink at `target_path` refused by download_verified_file
        let err = download_verified_file(
            &http,
            ModelSource::Huggingface,
            "http://127.0.0.1:9/model.bin",
            &dangling_target,
            None,
            None,
            CancellationToken::new(),
        )
        .await
        .unwrap_err();
        assert!(
            matches!(err, ModelHubError::PathEscape(_)),
            "download_verified_file must reject dangling target symlink, got {err:?}"
        );
        assert!(
            !outside_missing.exists(),
            "dangling target destination must not be created"
        );

        // 5. Clean download succeeds and leaves no `.part` files behind
        let clean_target = entry_dir.join("clean.gguf");
        let payload = b"HELLO_MODEL_PAYLOAD";
        let url = serve_bytes_once(payload).await;
        let out = download_verified_file(
            &http,
            ModelSource::Huggingface,
            &url,
            &clean_target,
            Some(payload.len() as u64),
            None,
            CancellationToken::new(),
        )
        .await
        .unwrap();
        assert_eq!(out.bytes_written, payload.len() as u64);
        assert!(!std::fs::symlink_metadata(&clean_target)
            .unwrap()
            .file_type()
            .is_symlink());
        let stray_parts: Vec<_> = std::fs::read_dir(&entry_dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| {
                let name = e.file_name().to_string_lossy().into_owned();
                name != "ok.gguf.part" && name.ends_with(".part")
            })
            .collect();
        assert!(
            stray_parts.is_empty(),
            "temp .part files must be cleaned up: {stray_parts:?}"
        );

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn is_safe_gguf_quant_blocks_stq_variants_without_false_positive_on_12bit() {
        let unsafe_names = [
            "Hy-MT2-1.8B-1.25Bit.gguf",
            "Hy-MT2-1.8B-1.25_bit.gguf",
            "Hy-MT2-1.8B-1.25-bit.gguf",
            "Hy-MT2-1.8B-1.25bit.gguf",
            "Hy-MT2-1.8B-2-bit.gguf",
            "Hy-MT2-1.8B-2_bit.gguf",
            "Hy-MT2-1.8B-2bit.gguf",
            "Hy-MT2-1.8B-STQ_0.gguf",
            "Hy-MT2-1.8B-STQ-1_0.gguf",
            "Hy-MT2-1.8B-STQ1_0.gguf",
            "Hy-MT2-1.8B-STQ2.gguf",
            "Hy-MT2-1.8B-STQ.gguf",
        ];
        for name in unsafe_names {
            assert!(!is_safe_gguf_quant(name), "must reject unsafe quant {name}");
        }

        let safe_names = [
            "Model-12Bit.gguf",
            "Model-32bit.gguf",
            "Hy-MT3-1.8B-Q8_0.gguf",
            "Hy-MT3-1.8B-Q4_K_M.gguf",
            "MinerU2.5-Pro-2605-1.2B-Q8_0.gguf",
            "GLM-OCR-Q8_0.gguf",
        ];
        for name in safe_names {
            assert!(is_safe_gguf_quant(name), "must accept safe quant {name}");
        }
    }

    #[test]
    fn mineru_onnx_pins_match_verified_total_and_is_model_installed_rejects_stubs() {
        let onnx = find_model_entry("MinerU-4.5_models_onnx").unwrap();
        assert_eq!(onnx.default_files.len(), 15);
        let sum: u64 = onnx
            .default_files
            .iter()
            .map(|f| f.size_bytes.expect("verified size"))
            .sum();
        assert_eq!(sum, 433_220_824);
        assert_eq!(onnx.total_size_bytes, Some(sum));
        assert!(onnx
            .default_files
            .iter()
            .all(|f| f.sha256.as_ref().is_some_and(|h| h.len() == 64)));

        let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/test_tmp")
            .join(format!("mhub_inst_{}", uuid::Uuid::new_v4()));
        let emb = find_model_entry("google/embeddinggemma-2").unwrap();
        let emb_dir = root.join(emb.id.replace('/', "--"));
        std::fs::create_dir_all(emb_dir.join("empty_subdir")).unwrap();
        assert!(
            !is_model_installed(&root, &emb),
            "empty subdir must not count"
        );
        std::fs::write(emb_dir.join("tiny.bin"), b"stub").unwrap();
        assert!(!is_model_installed(&root, &emb), "tiny stub must not count");
        std::fs::write(emb_dir.join("weights.part"), vec![0u8; 4096]).unwrap();
        assert!(
            !is_model_installed(&root, &emb),
            ".part file must not count"
        );
        std::fs::write(emb_dir.join("config.json"), vec![b'a'; 2048]).unwrap();
        assert!(is_model_installed(&root, &emb));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn mineru_pack_sync_and_catalog_see_existing_mineru_models() {
        let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/test_tmp")
            .join(format!("mhub_sync_{}", uuid::Uuid::new_v4()));
        let mineru_models = root.join("mineru-models");
        let folio_models = root.join("folio-models");
        let torch = find_model_entry("MinerU-4.5_models_torch").unwrap();
        let spec = &torch.default_files[0];
        let src = mineru_models.join(&torch.id).join(&spec.filename);
        std::fs::create_dir_all(src.parent().unwrap()).unwrap();
        std::fs::write(&src, vec![b'x'; spec.size_bytes.unwrap() as usize]).unwrap();
        for file in torch.default_files.iter().skip(1) {
            let path = mineru_models.join(&torch.id).join(&file.filename);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, vec![b'y'; file.size_bytes.unwrap() as usize]).unwrap();
        }

        assert!(is_model_installed(&mineru_models, &torch));
        assert!(!is_model_installed(&folio_models, &torch));
        let before = list_model_catalog_status_with_mineru(
            &folio_models,
            &mineru_models,
            ModelSource::Huggingface,
        );
        let torch_status = before
            .iter()
            .find(|item| item.entry.id == torch.id)
            .unwrap();
        assert!(torch_status.installed);

        sync_mineru_packs(&mineru_models, &folio_models).unwrap();
        assert!(is_model_installed(&folio_models, &torch));
        let _ = std::fs::remove_dir_all(&root);
    }
}

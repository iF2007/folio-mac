use std::collections::BTreeMap;
use std::io::Write as _;
use std::path::{Component, Path, PathBuf};
use std::time::Duration;

use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use thiserror::Error;
use tokio::io::{AsyncWriteExt, BufWriter};
use tokio_util::sync::CancellationToken;

const DOWNLOAD_WRITE_BUFFER_BYTES: usize = 256 * 1024;
const DOWNLOAD_IO_TIMEOUT: Duration = Duration::from_secs(60);
const DOWNLOAD_RETRY_BASE_DELAY: Duration = Duration::from_secs(1);
const MAX_DOWNLOAD_RETRIES: usize = 2;
const HF_LIST_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_HF_LIST_BYTES: usize = 2_000_000;
const UNPINNED_MIN_MODEL_FILE_BYTES: u64 = 1024;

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
    #[error("下载超时（{seconds} 秒无数据响应）: {url}")]
    Timeout { url: String, seconds: u64 },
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
            total_size_bytes: Some(1_240_476_096),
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

/// MinerU packs without a built-in release manifest (`has_release_manifest = False` in
/// MinerU 4.5.6 `mineru/model/registry.py`), which require a v1 `.mineru_complete`
/// JSON manifest when `model.source == "local"` (strict offline mode).
pub fn is_mineru_manifest_pack(model_id: &str) -> bool {
    matches!(
        model_id,
        "MinerU2.5-Pro-2605-1.2B" | "MinerU2.5-Pro-2605-1.2B-GGUF"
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

/// Legacy Folio model directory used prior to `v0.1.0-alpha.7`.
pub fn legacy_folio_model_dir() -> PathBuf {
    expand_user_path("~/Library/Application Support/Folio/models")
}

/// Default Folio model directory unified under the macOS bundle data directory.
pub fn default_folio_model_dir() -> PathBuf {
    expand_user_path("~/Library/Application Support/com.folio-mac.app/models")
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

/// Hard-link or copy MinerU packs from each directory in `sources` into `dest_root`
/// when the destination file is missing. Existing destination files are left untouched.
///
/// Also ensures non-release-manifest MinerU packs (such as GGUF and MLX VLM packs)
/// have a valid v1 `.mineru_complete` manifest under `dest_root` once all expected
/// files are verified complete, so `source: local` strict offline mode succeeds.
pub fn sync_mineru_packs_from_sources(sources: &[&Path], dest_root: &Path) -> std::io::Result<()> {
    let mut seen: Vec<&Path> = Vec::with_capacity(sources.len());
    let mineru_entries: Vec<ModelEntry> = model_registry()
        .into_iter()
        .filter(|e| is_mineru_pack(&e.id))
        .collect();
    if let Ok(dest_meta) = std::fs::symlink_metadata(dest_root) {
        if dest_meta.file_type().is_symlink() || !dest_meta.is_dir() {
            return Ok(());
        }
    }
    for &source_root in sources {
        if source_root == dest_root || seen.contains(&source_root) {
            continue;
        }
        let Ok(src_root_meta) = std::fs::symlink_metadata(source_root) else {
            continue;
        };
        if src_root_meta.file_type().is_symlink() || !src_root_meta.is_dir() {
            continue;
        }
        seen.push(source_root);
        std::fs::create_dir_all(dest_root)?;
        let canonical_dest_root = std::fs::canonicalize(dest_root)?;
        for entry in &mineru_entries {
            let src_dir = source_root.join(&entry.id);
            let Ok(src_meta) = std::fs::symlink_metadata(&src_dir) else {
                continue;
            };
            if src_meta.file_type().is_symlink() || !src_meta.is_dir() {
                continue;
            }
            let dest_dir = dest_root.join(&entry.id);
            if let Ok(dm) = std::fs::symlink_metadata(&dest_dir) {
                if dm.file_type().is_symlink() || !dm.is_dir() {
                    continue;
                }
            }
            sync_model_tree(&src_dir, &dest_dir, &canonical_dest_root)?;
        }
    }
    if let Ok(dest_meta) = std::fs::symlink_metadata(dest_root) {
        if !dest_meta.file_type().is_symlink() && dest_meta.is_dir() {
            ensure_mineru_complete_manifests(dest_root)?;
        }
    }
    Ok(())
}

/// Hard-link or copy MinerU packs from `source_root` into `dest_root` when the
/// destination file is missing. When `dest_root` is [`default_folio_model_dir()`],
/// also reuses packs from [`legacy_folio_model_dir()`] via zero-copy hard links.
pub fn sync_mineru_packs(source_root: &Path, dest_root: &Path) -> std::io::Result<()> {
    if dest_root == default_folio_model_dir() {
        let legacy = legacy_folio_model_dir();
        sync_mineru_packs_from_sources(&[source_root, legacy.as_path()], dest_root)
    } else {
        sync_mineru_packs_from_sources(&[source_root], dest_root)
    }
}

/// MinerU 4.5.6 completion marker filename (`mineru/model/_download_manifest.py`).
pub const MINERU_COMPLETE_MARKER: &str = ".mineru_complete";
const MINERU_MANIFEST_VERSION: u32 = 1;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct MinerUCompleteManifest {
    version: u32,
    files: BTreeMap<String, u64>,
}

/// Ensure every complete non-release-manifest MinerU pack under `model_root`
/// (`MinerU2.5-Pro-2605-1.2B-GGUF`, `MinerU2.5-Pro-2605-1.2B`) has a valid v1
/// `.mineru_complete` JSON manifest matching MinerU 4.5.6's `_download_manifest.py`.
///
/// Never writes `.mineru_complete` when any expected file is missing, has an invalid
/// size, or a `.part` temp file is present.
pub fn ensure_mineru_complete_manifests(model_root: &Path) -> std::io::Result<()> {
    if !model_root.is_dir() {
        return Ok(());
    }
    for entry in model_registry() {
        if !is_mineru_manifest_pack(&entry.id) {
            continue;
        }
        let _ = ensure_mineru_complete_manifest_for_entry(model_root, &entry)?;
    }
    Ok(())
}

fn remove_stale_mineru_marker(marker_path: &Path) {
    if std::fs::symlink_metadata(marker_path).is_ok() {
        let _ = std::fs::remove_file(marker_path);
    }
}

fn ensure_mineru_complete_manifest_for_entry(
    model_root: &Path,
    entry: &ModelEntry,
) -> std::io::Result<bool> {
    let pack_dir = model_root.join(&entry.id);
    let Ok(pack_meta) = std::fs::symlink_metadata(&pack_dir) else {
        return Ok(false);
    };
    if pack_meta.file_type().is_symlink() || !pack_meta.is_dir() {
        return Ok(false);
    }

    let marker_path = pack_dir.join(MINERU_COMPLETE_MARKER);
    if dir_contains_part_file(&pack_dir)? {
        remove_stale_mineru_marker(&marker_path);
        return Ok(false);
    }

    let files = if !entry.default_files.is_empty() {
        let Some(verified) = verified_pinned_manifest_files(&pack_dir, &entry.default_files) else {
            remove_stale_mineru_marker(&marker_path);
            return Ok(false);
        };
        verified
    } else {
        let Some(verified) = verified_full_repo_manifest_files(&pack_dir)? else {
            remove_stale_mineru_marker(&marker_path);
            return Ok(false);
        };
        verified
    };

    if files.is_empty() {
        remove_stale_mineru_marker(&marker_path);
        return Ok(false);
    }

    let manifest = MinerUCompleteManifest {
        version: MINERU_MANIFEST_VERSION,
        files,
    };
    if read_valid_mineru_manifest(&pack_dir, &marker_path).as_ref() == Some(&manifest) {
        return Ok(false);
    }

    write_mineru_manifest_atomic(&marker_path, &manifest)?;
    Ok(true)
}

fn verify_regular_file_within(
    pack_dir: &Path,
    canonical_pack_dir: &Path,
    rel_path: &str,
) -> Option<u64> {
    if !is_mineru_payload_path(rel_path) {
        return None;
    }
    let mut cur = pack_dir.to_path_buf();
    for seg in rel_path.split('/') {
        cur.push(seg);
        let meta = std::fs::symlink_metadata(&cur).ok()?;
        if meta.file_type().is_symlink() {
            return None;
        }
    }
    let leaf_meta = std::fs::symlink_metadata(&cur).ok()?;
    if leaf_meta.file_type().is_symlink() || !leaf_meta.is_file() {
        return None;
    }
    let canonical_leaf = std::fs::canonicalize(&cur).ok()?;
    if !canonical_leaf.starts_with(canonical_pack_dir) {
        return None;
    }
    Some(leaf_meta.len())
}

fn read_valid_mineru_manifest(
    pack_dir: &Path,
    marker_path: &Path,
) -> Option<MinerUCompleteManifest> {
    let pack_meta = std::fs::symlink_metadata(pack_dir).ok()?;
    if pack_meta.file_type().is_symlink() || !pack_meta.is_dir() {
        return None;
    }
    let meta = std::fs::symlink_metadata(marker_path).ok()?;
    if meta.file_type().is_symlink() || !meta.is_file() {
        return None;
    }
    let canonical_pack = std::fs::canonicalize(pack_dir).ok()?;
    let canonical_marker = std::fs::canonicalize(marker_path).ok()?;
    if !canonical_marker.starts_with(&canonical_pack) {
        return None;
    }
    let raw = std::fs::read_to_string(marker_path).ok()?;
    let parsed: MinerUCompleteManifest = serde_json::from_str(&raw).ok()?;
    if parsed.version != MINERU_MANIFEST_VERSION || parsed.files.is_empty() {
        return None;
    }
    if parsed
        .files
        .keys()
        .any(|name| !is_mineru_payload_path(name))
    {
        return None;
    }
    Some(parsed)
}

fn verify_mineru_complete_manifest(pack_dir: &Path) -> Option<MinerUCompleteManifest> {
    let marker_path = pack_dir.join(MINERU_COMPLETE_MARKER);
    let manifest = read_valid_mineru_manifest(pack_dir, &marker_path)?;
    let canonical_pack = std::fs::canonicalize(pack_dir).ok()?;
    for (rel, &expected_len) in &manifest.files {
        let actual_len = verify_regular_file_within(pack_dir, &canonical_pack, rel)?;
        if actual_len != expected_len {
            return None;
        }
    }
    Some(manifest)
}

fn write_mineru_manifest_atomic(
    marker_path: &Path,
    manifest: &MinerUCompleteManifest,
) -> std::io::Result<()> {
    use std::sync::atomic::{AtomicU64, Ordering};
    static MANIFEST_SEQ: AtomicU64 = AtomicU64::new(0);

    let parent = marker_path
        .parent()
        .ok_or_else(|| std::io::Error::other("manifest path missing parent directory"))?;
    let seq = MANIFEST_SEQ.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    let tmp_path = parent.join(format!("{MINERU_COMPLETE_MARKER}.{pid}.{seq}.tmp"));

    let mut json = serde_json::to_string(manifest)
        .map_err(|e| std::io::Error::other(format!("serialize .mineru_complete failed: {e}")))?;
    json.push('\n');

    let write_res = (|| -> std::io::Result<()> {
        let mut f = std::fs::File::create(&tmp_path)?;
        f.write_all(json.as_bytes())?;
        f.sync_all()?;
        std::fs::rename(&tmp_path, marker_path)?;
        Ok(())
    })();
    if write_res.is_err() {
        let _ = std::fs::remove_file(&tmp_path);
    }
    write_res
}

fn is_mineru_payload_path(rel: &str) -> bool {
    if rel.is_empty()
        || rel.starts_with('/')
        || rel.ends_with('/')
        || rel.contains('\\')
        || rel.bytes().any(|b| b < 32)
    {
        return false;
    }
    let parts: Vec<&str> = rel.split('/').collect();
    if parts
        .iter()
        .any(|p| p.is_empty() || *p == "." || *p == ".." || matches!(*p, ".cache" | "._____temp"))
    {
        return false;
    }
    let Some(&file_name) = parts.last() else {
        return false;
    };
    !(matches!(
        file_name,
        ".mineru_complete" | ".mineru_files.json" | ".msc" | ".mdl" | ".mv"
    ) || file_name.starts_with(".mineru_complete.")
        || file_name.ends_with(".part"))
}

fn is_weight_filename(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    [
        ".safetensors",
        ".bin",
        ".pth",
        ".pt",
        ".onnx",
        ".gguf",
        ".pdiparams",
    ]
    .iter()
    .any(|ext| lower.ends_with(ext))
}

fn dir_contains_part_file(root: &Path) -> std::io::Result<bool> {
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for ent in std::fs::read_dir(&dir)? {
            let ent = ent?;
            let path = ent.path();
            let meta = std::fs::symlink_metadata(&path)?;
            if meta.file_type().is_symlink() {
                continue;
            }
            let name = ent.file_name().to_string_lossy().to_string();
            if meta.is_dir() {
                if !matches!(name.as_str(), ".cache" | "._____temp") {
                    stack.push(path);
                }
                continue;
            }
            if name.ends_with(".part") {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

fn verified_pinned_manifest_files(
    pack_dir: &Path,
    default_files: &[ModelFileSpec],
) -> Option<BTreeMap<String, u64>> {
    let pack_meta = std::fs::symlink_metadata(pack_dir).ok()?;
    if pack_meta.file_type().is_symlink() || !pack_meta.is_dir() {
        return None;
    }
    let canonical_pack = std::fs::canonicalize(pack_dir).ok()?;
    let mut out = BTreeMap::new();
    for spec in default_files {
        let len = verify_regular_file_within(pack_dir, &canonical_pack, &spec.filename)?;
        let size_ok = match spec.size_bytes {
            Some(expected) => len == expected,
            None => len >= 1024,
        };
        if !size_ok {
            return None;
        }
        out.insert(spec.filename.clone(), len);
    }
    Some(out)
}

fn verified_full_repo_manifest_files(
    pack_dir: &Path,
) -> std::io::Result<Option<BTreeMap<String, u64>>> {
    let Ok(pack_meta) = std::fs::symlink_metadata(pack_dir) else {
        return Ok(None);
    };
    if pack_meta.file_type().is_symlink() || !pack_meta.is_dir() {
        return Ok(None);
    }
    let canonical_pack = std::fs::canonicalize(pack_dir)?;

    let mut files = BTreeMap::new();
    let mut has_weight = false;
    let mut has_config_json = false;
    let mut index_paths = Vec::new();
    let mut stack = vec![pack_dir.to_path_buf()];

    while let Some(dir) = stack.pop() {
        for ent in std::fs::read_dir(&dir)? {
            let ent = ent?;
            let path = ent.path();
            let sym_meta = std::fs::symlink_metadata(&path)?;
            let name = ent.file_name().to_string_lossy().to_string();
            if sym_meta.file_type().is_symlink() {
                // Reject any symlink inside the model pack tree to prevent escaping `model_dir`.
                return Ok(None);
            }
            if sym_meta.is_dir() {
                if !matches!(name.as_str(), ".cache" | "._____temp") && !name.starts_with('.') {
                    let canonical_sub = std::fs::canonicalize(&path)?;
                    if !canonical_sub.starts_with(&canonical_pack) {
                        return Ok(None);
                    }
                    stack.push(path);
                }
                continue;
            }
            if !sym_meta.is_file() {
                continue;
            }
            let Ok(rel_path) = path.strip_prefix(pack_dir) else {
                continue;
            };
            let rel = rel_path
                .components()
                .filter_map(|c| c.as_os_str().to_str())
                .collect::<Vec<_>>()
                .join("/");
            if !is_mineru_payload_path(&rel) {
                continue;
            }
            let canonical_file = std::fs::canonicalize(&path)?;
            if !canonical_file.starts_with(&canonical_pack) {
                return Ok(None);
            }
            let len = sym_meta.len();
            if is_weight_filename(&name) {
                if len == 0 {
                    return Ok(None);
                }
                has_weight = true;
            }
            if rel == "config.json" {
                if len == 0 {
                    return Ok(None);
                }
                let Ok(raw_cfg) = std::fs::read_to_string(&path) else {
                    return Ok(None);
                };
                let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw_cfg) else {
                    return Ok(None);
                };
                if !val.is_object() {
                    return Ok(None);
                }
                has_config_json = true;
            }
            if name.ends_with(".safetensors.index.json") || name.ends_with(".bin.index.json") {
                index_paths.push(path);
            }
            files.insert(rel, len);
        }
    }

    if !has_weight || !has_config_json {
        return Ok(None);
    }

    // Verify every shard referenced by weight index JSONs is a regular non-symlink file inside `pack_dir`.
    for index_path in index_paths {
        let Ok(raw) = std::fs::read_to_string(&index_path) else {
            return Ok(None);
        };
        let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw) else {
            return Ok(None);
        };
        let Some(weight_map) = val.get("weight_map").and_then(|v| v.as_object()) else {
            return Ok(None);
        };
        if weight_map.is_empty() {
            return Ok(None);
        }
        let index_dir = index_path.parent().unwrap_or(pack_dir);
        let canonical_index_dir = std::fs::canonicalize(index_dir)?;
        if !canonical_index_dir.starts_with(&canonical_pack) {
            return Ok(None);
        }
        for shard_val in weight_map.values() {
            let Some(shard_name) = shard_val.as_str() else {
                return Ok(None);
            };
            let Some(shard_len) =
                verify_regular_file_within(index_dir, &canonical_pack, shard_name)
            else {
                return Ok(None);
            };
            if shard_len == 0 {
                return Ok(None);
            }
        }
    }

    Ok(Some(files))
}

/// Ensure every path component of `rel` under `dest_base` is a real directory
/// (never a symlink) whose canonical location remains strictly within `canonical_boundary`.
fn ensure_safe_dest_subdir(
    dest_base: &Path,
    canonical_boundary: &Path,
    rel: &Path,
) -> std::io::Result<Option<PathBuf>> {
    let mut cur = dest_base.to_path_buf();
    for comp in rel.components() {
        let Component::Normal(seg) = comp else {
            return Ok(None);
        };
        cur.push(seg);
        match std::fs::symlink_metadata(&cur) {
            Ok(meta) => {
                if meta.file_type().is_symlink() || !meta.is_dir() {
                    return Ok(None);
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                std::fs::create_dir(&cur)?;
            }
            Err(err) => return Err(err),
        }
    }
    let canonical_cur = std::fs::canonicalize(&cur)?;
    if !canonical_cur.starts_with(canonical_boundary) {
        return Ok(None);
    }
    Ok(Some(cur))
}

/// Atomically copy `src` to `dest` via a unique same-directory `.part` temp file,
/// fsync, and rename, cleaning up the temp file on any failure.
fn copy_file_atomic(src: &Path, dest: &Path) -> std::io::Result<()> {
    let tmp_path = unique_part_path(dest);
    let res = (|| -> std::io::Result<()> {
        let mut reader = std::fs::File::open(src)?;
        let mut writer = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp_path)?;
        std::io::copy(&mut reader, &mut writer)?;
        writer.sync_all()?;
        drop(writer);
        // Re-verify destination was not replaced by a symlink or existing file mid-copy.
        match std::fs::symlink_metadata(dest) {
            Ok(_) => return Ok(()),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => return Err(err),
        }
        std::fs::rename(&tmp_path, dest)?;
        Ok(())
    })();
    if res.is_err() || std::fs::symlink_metadata(&tmp_path).is_ok() {
        let _ = std::fs::remove_file(&tmp_path);
    }
    res
}

fn sync_model_tree(
    src_dir: &Path,
    dest_dir: &Path,
    canonical_dest_root: &Path,
) -> std::io::Result<()> {
    let Ok(src_meta) = std::fs::symlink_metadata(src_dir) else {
        return Ok(());
    };
    if src_meta.file_type().is_symlink() || !src_meta.is_dir() {
        return Ok(());
    }
    let canonical_src = std::fs::canonicalize(src_dir)?;

    match std::fs::symlink_metadata(dest_dir) {
        Ok(meta) => {
            if meta.file_type().is_symlink() || !meta.is_dir() {
                return Ok(());
            }
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            std::fs::create_dir(dest_dir)?;
        }
        Err(err) => return Err(err),
    }
    let canonical_dest = std::fs::canonicalize(dest_dir)?;
    if !canonical_dest.starts_with(canonical_dest_root) {
        return Ok(());
    }

    let mut stack = vec![src_dir.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for ent in std::fs::read_dir(&dir)? {
            let ent = ent?;
            let src = ent.path();
            let meta = std::fs::symlink_metadata(&src)?;
            if meta.file_type().is_symlink() {
                continue;
            }
            let name = ent.file_name().to_string_lossy().to_string();
            let Ok(rel) = src.strip_prefix(src_dir) else {
                continue;
            };
            if meta.is_dir() {
                if matches!(name.as_str(), ".cache" | "._____temp") {
                    continue;
                }
                let canonical_sub = std::fs::canonicalize(&src)?;
                if !canonical_sub.starts_with(&canonical_src) {
                    continue;
                }
                if ensure_safe_dest_subdir(dest_dir, &canonical_dest, rel)?.is_some() {
                    stack.push(src);
                }
                continue;
            }
            if !meta.is_file() || name.ends_with(".part") {
                continue;
            }
            let canonical_file = std::fs::canonicalize(&src)?;
            if !canonical_file.starts_with(&canonical_src) {
                continue;
            }
            let rel_parent = rel.parent().unwrap_or_else(|| Path::new(""));
            let Some(safe_parent) = ensure_safe_dest_subdir(dest_dir, &canonical_dest, rel_parent)?
            else {
                continue;
            };
            let Some(leaf_name) = rel.file_name() else {
                continue;
            };
            let dest = safe_parent.join(leaf_name);
            // Use `symlink_metadata` (never `Path::exists()`) so dangling symlinks are
            // detected and skipped instead of followed by `copy`.
            match std::fs::symlink_metadata(&dest) {
                Ok(_) => continue,
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
                Err(err) => return Err(err),
            }
            if std::fs::hard_link(&src, &dest).is_err() {
                copy_file_atomic(&src, &dest)?;
            }
        }
    }
    Ok(())
}

/// Return an existing download when the target already matches the pinned size
/// (and optional SHA-256). When `expected_sha256` is `None`, skips full-file
/// SHA-256 hashing so large GGUF weights are not re-hashed redundantly on disk.
pub fn existing_download_outcome_checked(
    target_path: &Path,
    expected_size: Option<u64>,
    expected_sha256: Option<&str>,
) -> Option<DownloadOutcome> {
    let meta = std::fs::symlink_metadata(target_path).ok()?;
    if meta.file_type().is_symlink() || !meta.is_file() {
        return None;
    }
    if let Some(expected) = expected_size {
        if meta.len() != expected {
            return None;
        }
    } else if expected_sha256.is_none() {
        if meta.len() < UNPINNED_MIN_MODEL_FILE_BYTES {
            return None;
        }
    } else if meta.len() == 0 {
        return None;
    }
    let sha256 = match expected_sha256 {
        Some(exp) => {
            let actual = crate::sha256_file_hex(target_path).ok()?;
            if actual != exp.trim().to_ascii_lowercase() {
                return None;
            }
            actual
        }
        None => String::new(),
    };
    Some(DownloadOutcome {
        target_path: target_path.to_path_buf(),
        bytes_written: meta.len(),
        sha256,
    })
}

/// Return an existing download when the target already matches the pinned size.
pub fn existing_download_outcome(
    target_path: &Path,
    expected_size: Option<u64>,
) -> Option<DownloadOutcome> {
    let meta = std::fs::symlink_metadata(target_path).ok()?;
    if meta.file_type().is_symlink() || !meta.is_file() {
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

/// Check whether a single model file is present as a regular non-symlink file
/// matching `size_bytes` (or `>= 1024` bytes when `size_bytes` is `None`) under
/// `model_dir` (or `mineru_models` for MinerU packs).
pub fn is_model_file_ready(
    model_dir: &Path,
    mineru_models: &Path,
    model_id: &str,
    filename: &str,
    size_bytes: Option<u64>,
) -> bool {
    let Ok(dir_name) = safe_model_dir_name(model_id) else {
        return false;
    };
    let Ok(rel) = validate_model_filename(filename) else {
        return false;
    };
    let clean_rel = rel
        .components()
        .filter_map(|c| c.as_os_str().to_str())
        .collect::<Vec<_>>()
        .join("/");
    let roots: [&Path; 2] = [model_dir, mineru_models];
    let root_count = if is_mineru_pack(model_id) && mineru_models != model_dir {
        2
    } else {
        1
    };
    for &root in &roots[..root_count] {
        let candidates = if dir_name == model_id {
            vec![root.join(model_id)]
        } else {
            vec![root.join(model_id), root.join(&dir_name)]
        };
        for dir in candidates {
            let Ok(dir_meta) = std::fs::symlink_metadata(&dir) else {
                continue;
            };
            if dir_meta.file_type().is_symlink() || !dir_meta.is_dir() {
                continue;
            }
            let Ok(canonical_dir) = std::fs::canonicalize(&dir) else {
                continue;
            };
            if let Some(len) = verify_regular_file_within(&dir, &canonical_dir, &clean_rel) {
                let ok = match size_bytes {
                    Some(expected) => len == expected,
                    None => len >= 1024,
                };
                if ok {
                    return true;
                }
            }
        }
    }
    false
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
    let fetch_fut = async {
        let resp = http
            .request(reqwest::Method::GET, &url)?
            .timeout(HF_LIST_TIMEOUT)
            .send()
            .await?;
        if !resp.status().is_success() {
            return Err(ModelHubError::HfList(format!(
                "HTTP {} ({url})",
                resp.status().as_u16()
            )));
        }
        if let Some(cl) = resp.content_length() {
            if cl > MAX_HF_LIST_BYTES as u64 {
                return Err(ModelHubError::HfList("文件列表过大".into()));
            }
        }
        let mut stream = resp.bytes_stream();
        let mut bytes = Vec::new();
        while let Some(chunk) = stream.next().await {
            let chunk = chunk.map_err(|e| ModelHubError::HfList(e.to_string()))?;
            if bytes.len().saturating_add(chunk.len()) > MAX_HF_LIST_BYTES {
                return Err(ModelHubError::HfList("文件列表过大".into()));
            }
            bytes.extend_from_slice(&chunk);
        }
        Ok::<Vec<u8>, ModelHubError>(bytes)
    };
    let bytes = tokio::time::timeout(HF_LIST_TIMEOUT, fetch_fut)
        .await
        .map_err(|_| ModelHubError::Timeout {
            url: url.clone(),
            seconds: HF_LIST_TIMEOUT.as_secs(),
        })??;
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

/// Check whether a single non-symlink model directory satisfies installation checks.
fn is_model_installed_in_dir(dir: &Path, entry: &ModelEntry) -> bool {
    let Ok(dir_meta) = std::fs::symlink_metadata(dir) else {
        return false;
    };
    if dir_meta.file_type().is_symlink() || !dir_meta.is_dir() {
        return false;
    }
    if !entry.default_files.is_empty() {
        if dir_contains_part_file(dir).unwrap_or(true) {
            return false;
        }
        return verified_pinned_manifest_files(dir, &entry.default_files).is_some();
    }
    if is_mineru_manifest_pack(&entry.id) {
        if dir_contains_part_file(dir).unwrap_or(true) {
            return false;
        }
        return verify_mineru_complete_manifest(dir).is_some()
            && verified_full_repo_manifest_files(dir)
                .ok()
                .flatten()
                .is_some();
    }
    let (file_count, total_bytes) = scan_regular_model_files(dir);
    let count_ok = entry
        .file_count
        .map(|c| file_count >= c)
        .unwrap_or(file_count >= 1);
    let size_ok = entry
        .total_size_bytes
        .map(|sz| total_bytes >= sz)
        .unwrap_or(total_bytes >= 1024);
    count_ok && size_ok
}

fn resolve_safe_installed_dir_under_root(root: &Path, entry: &ModelEntry) -> Option<PathBuf> {
    let dir_name = safe_model_dir_name(&entry.id).ok()?;
    let root_meta = std::fs::metadata(root).ok()?;
    if !root_meta.is_dir() {
        return None;
    }
    let canonical_root = std::fs::canonicalize(root).ok()?;

    let mut rel_candidates = vec![entry.id.as_str()];
    if dir_name != entry.id {
        rel_candidates.push(dir_name.as_str());
    }

    for rel in rel_candidates {
        let mut cur = root.to_path_buf();
        let mut safe_chain = true;
        for seg in rel.split('/') {
            if seg.is_empty() || seg == "." || seg == ".." {
                safe_chain = false;
                break;
            }
            cur.push(seg);
            let Ok(meta) = std::fs::symlink_metadata(&cur) else {
                safe_chain = false;
                break;
            };
            if meta.file_type().is_symlink() || !meta.is_dir() {
                safe_chain = false;
                break;
            }
        }
        if !safe_chain {
            continue;
        }
        let Ok(canonical_dir) = std::fs::canonicalize(&cur) else {
            continue;
        };
        if !canonical_dir.starts_with(&canonical_root) {
            continue;
        }
        if is_model_installed_in_dir(&cur, entry) {
            return Some(canonical_dir);
        }
    }
    None
}

/// Resolve the real, verified local directory of an installed model under `model_dir`
/// (or `mineru_models_dir` for MinerU packs), rejecting missing installs, symlinks,
/// and paths escaping their root directory.
pub fn resolve_installed_model_dir(
    model_dir: &Path,
    mineru_models_dir: &Path,
    entry: &ModelEntry,
) -> Option<PathBuf> {
    if let Some(found) = resolve_safe_installed_dir_under_root(model_dir, entry) {
        return Some(found);
    }
    if is_mineru_pack(&entry.id) && mineru_models_dir != model_dir {
        if let Some(found) = resolve_safe_installed_dir_under_root(mineru_models_dir, entry) {
            return Some(found);
        }
    }
    None
}

/// Check if a model directory appears genuinely installed (ignores empty subdirs,
/// `.part` temp files, forged `.mineru_complete` markers, symlinks, and tiny stub files).
pub fn is_model_installed(model_dir: &Path, entry: &ModelEntry) -> bool {
    resolve_safe_installed_dir_under_root(model_dir, entry).is_some()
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
            let installed_dir = resolve_installed_model_dir(model_dir, mineru_models_dir, &entry);
            let installed = installed_dir.is_some();
            let sample_file = entry
                .default_files
                .first()
                .map(|f| f.filename.as_str())
                .unwrap_or("config.json");
            let resolved_sample_url = resolve_download_url(&entry, sample_file, source).ok();
            let local_path = installed_dir
                .unwrap_or_else(|| model_dir.join(entry.id.replace('/', "--")))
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
/// 2. Streams via a 256 KiB `BufWriter` into a unique `<file>.<pid>.<seq>.<nonce>.part`
///    temp file while computing streaming `SHA-256` and exact byte size.
/// 3. Enforces local 60s I/O timeouts on response headers and every stream chunk without
///    imposing a global read timeout on the shared `HttpClient`.
/// 4. Retries transient network/timeout/429/5xx failures up to 2 times with exponential backoff.
/// 5. Deletes the unique `.part` temp file on any checksum/size mismatch, HTTP error, or cancellation.
/// 6. Fsyncs and atomically renames the unique `.part` temp file -> `<target>` on success.
pub async fn download_verified_file(
    http: &HttpClient,
    source: ModelSource,
    url: &str,
    target_path: &Path,
    expected_size: Option<u64>,
    expected_sha256: Option<&str>,
    cancel: CancellationToken,
) -> Result<DownloadOutcome, ModelHubError> {
    download_verified_file_with_progress(
        http,
        source,
        url,
        target_path,
        expected_size,
        expected_sha256,
        cancel,
        |_, _| {},
    )
    .await
}

/// Same as [`download_verified_file`], invoking `on_progress(downloaded_bytes, total_bytes)`
/// as chunks stream in.
#[allow(clippy::too_many_arguments)]
pub async fn download_verified_file_with_progress<F>(
    http: &HttpClient,
    source: ModelSource,
    url: &str,
    target_path: &Path,
    expected_size: Option<u64>,
    expected_sha256: Option<&str>,
    cancel: CancellationToken,
    on_progress: F,
) -> Result<DownloadOutcome, ModelHubError>
where
    F: FnMut(u64, Option<u64>),
{
    download_verified_file_inner(
        http,
        source,
        url,
        target_path,
        expected_size,
        expected_sha256,
        cancel,
        DOWNLOAD_IO_TIMEOUT,
        DOWNLOAD_RETRY_BASE_DELAY,
        on_progress,
    )
    .await
}

fn is_transient_download_error(err: &ModelHubError) -> bool {
    match err {
        ModelHubError::Timeout { .. }
        | ModelHubError::Stream(_)
        | ModelHubError::Http(HttpError::Request(_)) => true,
        ModelHubError::HttpStatus { status, .. } => *status == 429 || (500..=599).contains(status),
        _ => false,
    }
}

#[allow(clippy::too_many_arguments)]
async fn download_verified_file_inner<F>(
    http: &HttpClient,
    source: ModelSource,
    url: &str,
    target_path: &Path,
    expected_size: Option<u64>,
    expected_sha256: Option<&str>,
    cancel: CancellationToken,
    io_timeout: Duration,
    retry_base_delay: Duration,
    mut on_progress: F,
) -> Result<DownloadOutcome, ModelHubError>
where
    F: FnMut(u64, Option<u64>),
{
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

    let mut attempt = 0_usize;
    loop {
        if cancel.is_cancelled() {
            return Err(ModelHubError::Canceled);
        }
        // Re-check offline lock before every retry attempt.
        http.parse_and_check(url)?;

        let attempt_res = download_once(
            http,
            url,
            target_path,
            &target_label,
            expected_size,
            expected_sha256,
            &cancel,
            io_timeout,
            &mut on_progress,
        )
        .await;

        match attempt_res {
            Ok(outcome) => return Ok(outcome),
            Err(err) if attempt < MAX_DOWNLOAD_RETRIES && is_transient_download_error(&err) => {
                let delay = retry_base_delay.saturating_mul(1_u32 << attempt);
                attempt += 1;
                tokio::select! {
                    _ = cancel.cancelled() => return Err(ModelHubError::Canceled),
                    _ = tokio::time::sleep(delay) => {}
                }
            }
            Err(err) => return Err(err),
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn download_once<F>(
    http: &HttpClient,
    url: &str,
    target_path: &Path,
    target_label: &str,
    expected_size: Option<u64>,
    expected_sha256: Option<&str>,
    cancel: &CancellationToken,
    io_timeout: Duration,
    on_progress: &mut F,
) -> Result<DownloadOutcome, ModelHubError>
where
    F: FnMut(u64, Option<u64>),
{
    let resp = tokio::select! {
        _ = cancel.cancelled() => return Err(ModelHubError::Canceled),
        res = tokio::time::timeout(io_timeout, http.get(url)) => match res {
            Ok(Ok(r)) => r,
            Ok(Err(err)) => return Err(err.into()),
            Err(_) => {
                return Err(ModelHubError::Timeout {
                    url: url.to_string(),
                    seconds: io_timeout.as_secs().max(1),
                });
            }
        }
    };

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

    let result = stream_to_part_and_verify(
        resp,
        file,
        url,
        expected_size,
        expected_sha256,
        cancel,
        io_timeout,
        on_progress,
    )
    .await;

    match result {
        Ok((bytes_written, sha256)) => {
            if let Err(err) = reject_if_symlink(target_path, target_label) {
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

#[allow(clippy::too_many_arguments)]
async fn stream_to_part_and_verify<F>(
    resp: reqwest::Response,
    file: tokio::fs::File,
    url: &str,
    expected_size: Option<u64>,
    expected_sha256: Option<&str>,
    cancel: &CancellationToken,
    io_timeout: Duration,
    on_progress: &mut F,
) -> Result<(u64, String), ModelHubError>
where
    F: FnMut(u64, Option<u64>),
{
    let total_hint = expected_size.or_else(|| resp.content_length());
    let mut writer = BufWriter::with_capacity(DOWNLOAD_WRITE_BUFFER_BYTES, file);
    let mut hasher = Sha256::new();
    let mut total: u64 = 0;
    let mut stream = resp.bytes_stream();

    on_progress(0, total_hint);

    loop {
        tokio::select! {
            _ = cancel.cancelled() => {
                return Err(ModelHubError::Canceled);
            }
            next = tokio::time::timeout(io_timeout, stream.next()) => {
                match next {
                    Ok(Some(Ok(chunk))) => {
                        writer.write_all(&chunk).await?;
                        hasher.update(&chunk);
                        total = total.saturating_add(chunk.len() as u64);
                        on_progress(total, total_hint);
                    }
                    Ok(Some(Err(err))) => return Err(err.into()),
                    Ok(None) => break,
                    Err(_) => {
                        return Err(ModelHubError::Timeout {
                            url: url.to_string(),
                            seconds: io_timeout.as_secs().max(1),
                        });
                    }
                }
            }
        }
    }

    writer.flush().await?;
    let file = writer.into_inner();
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
        // Release-manifest packs (torch/onnx) do not need `.mineru_complete` written.
        assert!(!folio_models
            .join(&torch.id)
            .join(MINERU_COMPLETE_MARKER)
            .exists());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn ensure_mineru_complete_writes_v1_manifest_for_complete_gguf_and_mlx_and_refuses_partial() {
        let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/test_tmp")
            .join(format!("mhub_complete_{}", uuid::Uuid::new_v4()));
        let folio_models = root.join("folio-models");
        let gguf = find_model_entry("MinerU2.5-Pro-2605-1.2B-GGUF").unwrap();
        let gguf_dir = folio_models.join(&gguf.id);
        std::fs::create_dir_all(&gguf_dir).unwrap();

        let main_spec = &gguf.default_files[0];
        let mmproj_spec = &gguf.default_files[1];
        let main_path = gguf_dir.join(&main_spec.filename);
        let mmproj_path = gguf_dir.join(&mmproj_spec.filename);
        let marker_path = gguf_dir.join(MINERU_COMPLETE_MARKER);

        // 1. Partial download (only 1 of 2 files): must NOT forge `.mineru_complete`.
        let f1 = std::fs::File::create(&main_path).unwrap();
        f1.set_len(main_spec.size_bytes.unwrap()).unwrap();
        ensure_mineru_complete_manifests(&folio_models).unwrap();
        assert!(!marker_path.exists());

        // 2. Second file present but truncated (wrong size): still must NOT write `.mineru_complete`.
        let f2 = std::fs::File::create(&mmproj_path).unwrap();
        f2.set_len(1024).unwrap();
        ensure_mineru_complete_manifests(&folio_models).unwrap();
        assert!(!marker_path.exists());

        // 3. Both files match exact sizes, but an in-flight `.part` file exists: must NOT write.
        f2.set_len(mmproj_spec.size_bytes.unwrap()).unwrap();
        let part_path = gguf_dir.join("downloading.gguf.part");
        std::fs::write(&part_path, b"partial").unwrap();
        ensure_mineru_complete_manifests(&folio_models).unwrap();
        assert!(!marker_path.exists());
        std::fs::remove_file(&part_path).unwrap();

        // 4. Clean complete pack -> `sync_mineru_packs` (even with missing source_root) writes valid v1 JSON.
        sync_mineru_packs(&root.join("nonexistent-mineru"), &folio_models).unwrap();
        assert!(marker_path.is_file());
        let raw = std::fs::read_to_string(&marker_path).unwrap();
        let parsed: serde_json::Value = serde_json::from_str(&raw).unwrap();
        assert_eq!(parsed["version"], 1);
        assert_eq!(
            parsed["files"][&main_spec.filename],
            serde_json::json!(main_spec.size_bytes.unwrap())
        );
        assert_eq!(
            parsed["files"][&mmproj_spec.filename],
            serde_json::json!(mmproj_spec.size_bytes.unwrap())
        );

        // 5. Idempotent re-run keeps manifest intact without rewriting.
        assert!(!ensure_mineru_complete_manifest_for_entry(&folio_models, &gguf).unwrap());

        // 6. Legacy 0-byte marker gets upgraded once verified complete.
        std::fs::write(&marker_path, b"").unwrap();
        assert!(ensure_mineru_complete_manifest_for_entry(&folio_models, &gguf).unwrap());
        let upgraded: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&marker_path).unwrap()).unwrap();
        assert_eq!(upgraded["version"], 1);

        // 7. MLX full-repo pack: requires config.json + weight + all index shards.
        let mlx = find_model_entry("MinerU2.5-Pro-2605-1.2B").unwrap();
        let mlx_dir = folio_models.join(&mlx.id);
        std::fs::create_dir_all(&mlx_dir).unwrap();
        let mlx_marker = mlx_dir.join(MINERU_COMPLETE_MARKER);
        std::fs::write(mlx_dir.join("config.json"), b"{\"model_type\":\"vlm\"}").unwrap();
        std::fs::write(
            mlx_dir.join("model.safetensors.index.json"),
            br#"{"weight_map":{"a":"shard-1.safetensors","b":"shard-2.safetensors"}}"#,
        )
        .unwrap();
        std::fs::write(mlx_dir.join("shard-1.safetensors"), vec![1u8; 64]).unwrap();
        // Missing shard-2 -> must NOT write `.mineru_complete`.
        ensure_mineru_complete_manifests(&folio_models).unwrap();
        assert!(!mlx_marker.exists());

        std::fs::write(mlx_dir.join("shard-2.safetensors"), vec![2u8; 128]).unwrap();
        ensure_mineru_complete_manifests(&folio_models).unwrap();
        assert!(mlx_marker.is_file());
        let mlx_json: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&mlx_marker).unwrap()).unwrap();
        assert_eq!(mlx_json["version"], 1);
        assert_eq!(mlx_json["files"]["shard-1.safetensors"], 64);
        assert_eq!(mlx_json["files"]["shard-2.safetensors"], 128);
        assert_eq!(mlx_json["files"]["config.json"], 20);
        assert!(is_model_installed(&folio_models, &mlx));

        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn mineru_complete_anti_forgery_and_symlink_escape_guards() {
        let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/test_tmp")
            .join(format!("mhub_forgery_{}", uuid::Uuid::new_v4()));
        let models = root.join("models");
        let outside = root.join("outside");
        std::fs::create_dir_all(&models).unwrap();
        std::fs::create_dir_all(&outside).unwrap();

        let gguf = find_model_entry("MinerU2.5-Pro-2605-1.2B-GGUF").unwrap();
        let gguf_dir = models.join(&gguf.id);
        std::fs::create_dir_all(&gguf_dir).unwrap();
        let gguf_marker = gguf_dir.join(MINERU_COMPLETE_MARKER);

        // Attack 1: Corrupted JSON `.mineru_complete` with no weights
        std::fs::write(&gguf_marker, b"{not-valid-json").unwrap();
        assert!(!is_model_installed(&models, &gguf));
        ensure_mineru_complete_manifests(&models).unwrap();
        assert!(
            std::fs::symlink_metadata(&gguf_marker).is_err(),
            "corrupted marker must be deleted on validation failure"
        );

        // Attack 2: 0-byte `.mineru_complete`
        std::fs::write(&gguf_marker, b"").unwrap();
        assert!(!is_model_installed(&models, &gguf));
        ensure_mineru_complete_manifests(&models).unwrap();
        assert!(std::fs::symlink_metadata(&gguf_marker).is_err());

        // Attack 3: Symlink `.mineru_complete` -> /etc/hosts
        std::os::unix::fs::symlink("/etc/hosts", &gguf_marker).unwrap();
        assert!(!is_model_installed(&models, &gguf));
        ensure_mineru_complete_manifests(&models).unwrap();
        assert!(
            std::fs::symlink_metadata(&gguf_marker).is_err(),
            "symlink marker must be unlinked when pack is invalid"
        );

        // Attack 4: Truncated weight + previously valid `.mineru_complete`
        let main_spec = &gguf.default_files[0];
        let mmproj_spec = &gguf.default_files[1];
        let main_path = gguf_dir.join(&main_spec.filename);
        let mmproj_path = gguf_dir.join(&mmproj_spec.filename);
        std::fs::File::create(&main_path)
            .unwrap()
            .set_len(main_spec.size_bytes.unwrap())
            .unwrap();
        std::fs::File::create(&mmproj_path)
            .unwrap()
            .set_len(mmproj_spec.size_bytes.unwrap())
            .unwrap();
        ensure_mineru_complete_manifests(&models).unwrap();
        assert!(gguf_marker.is_file());
        assert!(is_model_installed(&models, &gguf));

        // Now truncate mmproj while keeping the old `.mineru_complete`
        std::fs::File::create(&mmproj_path)
            .unwrap()
            .set_len(4096)
            .unwrap();
        assert!(
            !is_model_installed(&models, &gguf),
            "truncated weight with stale marker must NOT report installed"
        );
        ensure_mineru_complete_manifests(&models).unwrap();
        assert!(
            std::fs::symlink_metadata(&gguf_marker).is_err(),
            "stale marker must be removed after weight truncation"
        );

        // Attack 5: Weight symlink escaping `model_dir` (pinned GGUF pack)
        let outside_weight = outside.join("fake_mmproj.gguf");
        std::fs::File::create(&outside_weight)
            .unwrap()
            .set_len(mmproj_spec.size_bytes.unwrap())
            .unwrap();
        std::fs::remove_file(&mmproj_path).unwrap();
        std::os::unix::fs::symlink(&outside_weight, &mmproj_path).unwrap();
        assert!(
            !is_model_installed(&models, &gguf),
            "pinned weight symlink escaping model_dir must be rejected"
        );
        ensure_mineru_complete_manifests(&models).unwrap();
        assert!(std::fs::symlink_metadata(&gguf_marker).is_err());

        // Attack 5b + Attack 6: MLX full-repo pack with non-JSON `config.json` and symlinked weight
        let mlx = find_model_entry("MinerU2.5-Pro-2605-1.2B").unwrap();
        let mlx_dir = models.join(&mlx.id);
        std::fs::create_dir_all(&mlx_dir).unwrap();
        let mlx_marker = mlx_dir.join(MINERU_COMPLETE_MARKER);
        std::fs::write(mlx_dir.join("model.safetensors"), vec![1u8; 64]).unwrap();

        // Non-JSON `config.json`
        std::fs::write(mlx_dir.join("config.json"), b"not json at all").unwrap();
        std::fs::write(
            &mlx_marker,
            r#"{"version":1,"files":{"config.json":15,"model.safetensors":64}}"#,
        )
        .unwrap();
        assert!(
            !is_model_installed(&models, &mlx),
            "non-JSON config.json must be rejected even with matching manifest"
        );
        ensure_mineru_complete_manifests(&models).unwrap();
        assert!(std::fs::symlink_metadata(&mlx_marker).is_err());

        // JSON array (non-object) `config.json`
        std::fs::write(mlx_dir.join("config.json"), b"[1, 2, 3]").unwrap();
        assert!(!is_model_installed(&models, &mlx));
        ensure_mineru_complete_manifests(&models).unwrap();
        assert!(std::fs::symlink_metadata(&mlx_marker).is_err());

        // Valid JSON object `config.json`, but weight is a symlink escaping `model_dir`
        std::fs::write(mlx_dir.join("config.json"), br#"{"model_type":"vlm"}"#).unwrap();
        std::fs::remove_file(mlx_dir.join("model.safetensors")).unwrap();
        let outside_mlx = outside.join("escaped.safetensors");
        std::fs::write(&outside_mlx, vec![9u8; 64]).unwrap();
        std::os::unix::fs::symlink(&outside_mlx, mlx_dir.join("model.safetensors")).unwrap();
        std::fs::write(
            &mlx_marker,
            r#"{"version":1,"files":{"config.json":20,"model.safetensors":64}}"#,
        )
        .unwrap();
        assert!(
            !is_model_installed(&models, &mlx),
            "MLX weight symlink escaping model_dir must be rejected"
        );
        ensure_mineru_complete_manifests(&models).unwrap();
        assert!(std::fs::symlink_metadata(&mlx_marker).is_err());

        // Symlinked `.mineru_complete` on otherwise valid MLX pack must also fail `is_model_installed`
        std::fs::remove_file(mlx_dir.join("model.safetensors")).unwrap();
        std::fs::write(mlx_dir.join("model.safetensors"), vec![9u8; 64]).unwrap();
        std::os::unix::fs::symlink("/etc/hosts", &mlx_marker).unwrap();
        assert!(
            !is_model_installed(&models, &mlx),
            "symlinked .mineru_complete must not satisfy MLX install check"
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn default_and_legacy_model_dirs_and_multi_source_sync_respect_isolation() {
        let def = default_folio_model_dir();
        let legacy = legacy_folio_model_dir();
        assert!(
            def.ends_with("Library/Application Support/com.folio-mac.app/models"),
            "unexpected default dir: {}",
            def.display()
        );
        assert!(
            legacy.ends_with("Library/Application Support/Folio/models"),
            "unexpected legacy dir: {}",
            legacy.display()
        );
        assert_ne!(def, legacy);

        // Multi-source sync reuses packs from both mineru_models and a simulated legacy Folio dir
        // without touching the real host legacy directory when dest != default_folio_model_dir().
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/test_tmp")
            .join(format!("mhub_multisrc_{}", uuid::Uuid::new_v4()));
        let mineru_src = root.join("mineru-models");
        let legacy_src = root.join("legacy-folio-models");
        let dest = root.join("com-folio-models");

        let gguf = find_model_entry("MinerU2.5-Pro-2605-1.2B-GGUF").unwrap();
        let gguf_legacy_dir = legacy_src.join(&gguf.id);
        std::fs::create_dir_all(&gguf_legacy_dir).unwrap();
        for spec in &gguf.default_files {
            std::fs::File::create(gguf_legacy_dir.join(&spec.filename))
                .unwrap()
                .set_len(spec.size_bytes.unwrap())
                .unwrap();
        }

        // Plain sync_mineru_packs with only missing mineru_src leaves dest untouched (isolated).
        sync_mineru_packs(&mineru_src, &dest).unwrap();
        assert!(!is_model_installed(&dest, &gguf));

        // Explicit multi-source sync copies/hardlinks from legacy_src and writes .mineru_complete.
        sync_mineru_packs_from_sources(&[mineru_src.as_path(), legacy_src.as_path()], &dest)
            .unwrap();
        assert!(is_model_installed(&dest, &gguf));
        assert!(dest.join(&gguf.id).join(MINERU_COMPLETE_MARKER).is_file());

        // is_model_file_ready checks exact sizes and rejects traversal/symlinks.
        let main_spec = &gguf.default_files[0];
        assert!(is_model_file_ready(
            &dest,
            &mineru_src,
            &gguf.id,
            &main_spec.filename,
            main_spec.size_bytes
        ));
        assert!(!is_model_file_ready(
            &dest,
            &mineru_src,
            &gguf.id,
            &main_spec.filename,
            Some(main_spec.size_bytes.unwrap() + 1)
        ));
        assert!(!is_model_file_ready(
            &dest,
            &mineru_src,
            &gguf.id,
            "../escape.gguf",
            None
        ));

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn existing_download_outcome_checked_skips_hash_when_unpinned_and_verifies_when_pinned() {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/test_tmp")
            .join(format!("mhub_existing_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let file = root.join("weights.gguf");
        let payload = b"gguf-binary-sample-content";
        std::fs::write(&file, payload).unwrap();
        let digest = hex::encode(Sha256::digest(payload));

        // Unpinned SHA-256: returns immediately with empty sha256 when size matches.
        let fast = existing_download_outcome_checked(&file, Some(payload.len() as u64), None)
            .expect("expected hit without hashing");
        assert_eq!(fast.bytes_written, payload.len() as u64);
        assert!(fast.sha256.is_empty());

        // Wrong size returns None.
        assert!(existing_download_outcome_checked(&file, Some(999), None).is_none());

        // Pinned SHA-256: verifies exact match and rejects mismatch.
        let verified =
            existing_download_outcome_checked(&file, Some(payload.len() as u64), Some(&digest))
                .expect("expected pinned hit");
        assert_eq!(verified.sha256, digest);
        assert!(existing_download_outcome_checked(
            &file,
            Some(payload.len() as u64),
            Some("0000000000000000000000000000000000000000000000000000000000000000")
        )
        .is_none());

        // Unpinned size + unpinned SHA-256 enforces the same 1024-byte threshold as is_model_file_ready.
        assert!(existing_download_outcome_checked(&file, None, None).is_none());
        let big_file = root.join("large_unpinned.gguf");
        std::fs::write(&big_file, vec![b'z'; 2048]).unwrap();
        let big_hit = existing_download_outcome_checked(&big_file, None, None)
            .expect("expected unpinned hit >= 1024 bytes");
        assert_eq!(big_hit.bytes_written, 2048);
        assert!(big_hit.sha256.is_empty());

        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn download_with_progress_retries_transient_503_and_enforces_local_timeout() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/test_tmp")
            .join(format!("mhub_retry_{}", uuid::Uuid::new_v4()));
        let http = HttpClient::new(Arc::new(AtomicBool::new(false))).unwrap();

        // 1. Server returns 503 twice, then 200 with payload -> succeeds on 3rd attempt and reports progress.
        let payload = b"retry-recovery-payload-0123456789";
        let expected_sha = hex::encode(Sha256::digest(payload));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let hits = Arc::new(AtomicUsize::new(0));
        let hits_bg = Arc::clone(&hits);
        tokio::spawn(async move {
            for attempt in 0..3 {
                let (mut sock, _) = listener.accept().await.unwrap();
                hits_bg.fetch_add(1, Ordering::SeqCst);
                let mut buf = [0u8; 1024];
                let _ = sock.read(&mut buf).await;
                if attempt < 2 {
                    let _ = sock
                        .write_all(
                            b"HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                        )
                        .await;
                } else {
                    let header = format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        payload.len()
                    );
                    sock.write_all(header.as_bytes()).await.unwrap();
                    sock.write_all(payload).await.unwrap();
                }
            }
        });

        let mut progress_events: Vec<(u64, Option<u64>)> = Vec::new();
        let target = dir.join("recovered.bin");
        let out = download_verified_file_inner(
            &http,
            ModelSource::Modelscope,
            &format!("http://{addr}/recovered.bin"),
            &target,
            Some(payload.len() as u64),
            Some(&expected_sha),
            CancellationToken::new(),
            Duration::from_secs(2),
            Duration::from_millis(10),
            |done, total| progress_events.push((done, total)),
        )
        .await
        .unwrap();
        assert_eq!(hits.load(Ordering::SeqCst), 3);
        assert_eq!(out.bytes_written, payload.len() as u64);
        assert_eq!(out.sha256, expected_sha);
        assert_eq!(
            progress_events.first(),
            Some(&(0, Some(payload.len() as u64)))
        );
        assert_eq!(
            progress_events.last(),
            Some(&(payload.len() as u64, Some(payload.len() as u64)))
        );

        // 2. Non-transient 404 fails immediately without retrying.
        let listener404 = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr404 = listener404.local_addr().unwrap();
        let hits404 = Arc::new(AtomicUsize::new(0));
        let hits404_bg = Arc::clone(&hits404);
        tokio::spawn(async move {
            while let Ok((mut sock, _)) = listener404.accept().await {
                hits404_bg.fetch_add(1, Ordering::SeqCst);
                let mut buf = [0u8; 1024];
                let _ = sock.read(&mut buf).await;
                let _ = sock
                    .write_all(
                        b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                    )
                    .await;
            }
        });
        let err404 = download_verified_file_inner(
            &http,
            ModelSource::Modelscope,
            &format!("http://{addr404}/missing.bin"),
            &dir.join("missing.bin"),
            None,
            None,
            CancellationToken::new(),
            Duration::from_secs(2),
            Duration::from_millis(10),
            |_, _| {},
        )
        .await
        .unwrap_err();
        assert!(matches!(
            err404,
            ModelHubError::HttpStatus { status: 404, .. }
        ));
        assert_eq!(hits404.load(Ordering::SeqCst), 1);

        // 3. Stalled response stream triggers local Timeout error and cleans up .part.
        let listener_stall = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr_stall = listener_stall.local_addr().unwrap();
        tokio::spawn(async move {
            while let Ok((mut sock, _)) = listener_stall.accept().await {
                tokio::spawn(async move {
                    let mut buf = [0u8; 1024];
                    let _ = sock.read(&mut buf).await;
                    let _ = sock
                        .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 1024\r\n\r\nabc")
                        .await;
                    tokio::time::sleep(Duration::from_secs(5)).await;
                });
            }
        });
        let err_timeout = download_verified_file_inner(
            &http,
            ModelSource::Modelscope,
            &format!("http://{addr_stall}/stall.bin"),
            &dir.join("stall.bin"),
            Some(1024),
            None,
            CancellationToken::new(),
            Duration::from_millis(80),
            Duration::from_millis(10),
            |_, _| {},
        )
        .await
        .unwrap_err();
        assert!(
            matches!(err_timeout, ModelHubError::Timeout { .. }),
            "expected Timeout, got {err_timeout:?}"
        );
        assert!(!dir.join("stall.bin").exists());
        let stray_parts: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().ends_with(".part"))
            .collect();
        assert!(stray_parts.is_empty(), "leftover .part: {stray_parts:?}");

        // 4. Cancellation during retry backoff aborts promptly with Canceled.
        let listener_cancel = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr_cancel = listener_cancel.local_addr().unwrap();
        tokio::spawn(async move {
            while let Ok((mut sock, _)) = listener_cancel.accept().await {
                let mut buf = [0u8; 1024];
                let _ = sock.read(&mut buf).await;
                let _ = sock
                    .write_all(
                        b"HTTP/1.1 429 Too Many Requests\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                    )
                    .await;
            }
        });
        let cancel = CancellationToken::new();
        let cancel_trigger = cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(60)).await;
            cancel_trigger.cancel();
        });
        let cancel_start = std::time::Instant::now();
        let err_cancel = download_verified_file_inner(
            &http,
            ModelSource::Modelscope,
            &format!("http://{addr_cancel}/rate-limited.bin"),
            &dir.join("rate-limited.bin"),
            None,
            None,
            cancel,
            Duration::from_secs(2),
            Duration::from_secs(5),
            |_, _| {},
        )
        .await
        .unwrap_err();
        assert!(matches!(err_cancel, ModelHubError::Canceled));
        assert!(
            cancel_start.elapsed() < Duration::from_secs(1),
            "cancellation during retry backoff took {:?}",
            cancel_start.elapsed()
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn download_never_falls_back_across_sources_on_404_500_or_unavailable_modelscope() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/test_tmp")
            .join(format!("mhub_no_cross_fallback_{}", uuid::Uuid::new_v4()));
        let http = HttpClient::new(Arc::new(AtomicBool::new(false))).unwrap();

        // Standby server representing an alternate source that must receive 0 requests.
        let standby_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let standby_hits = Arc::new(AtomicUsize::new(0));
        let standby_hits_bg = Arc::clone(&standby_hits);
        let standby_task = tokio::spawn(async move {
            while let Ok((mut sock, _)) = standby_listener.accept().await {
                standby_hits_bg.fetch_add(1, Ordering::SeqCst);
                let mut buf = [0u8; 512];
                let _ = sock.read(&mut buf).await;
                let _ = sock
                    .write_all(
                        b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok",
                    )
                    .await;
            }
        });

        // 1. Selected source returns 404 -> direct Err without touching any other source.
        let l404 = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr404 = l404.local_addr().unwrap();
        let hits404 = Arc::new(AtomicUsize::new(0));
        let hits404_bg = Arc::clone(&hits404);
        tokio::spawn(async move {
            while let Ok((mut sock, _)) = l404.accept().await {
                hits404_bg.fetch_add(1, Ordering::SeqCst);
                let mut buf = [0u8; 512];
                let _ = sock.read(&mut buf).await;
                let _ = sock
                    .write_all(
                        b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                    )
                    .await;
            }
        });
        let err404 = download_verified_file_inner(
            &http,
            ModelSource::Huggingface,
            &format!("http://{addr404}/missing.onnx"),
            &dir.join("missing.onnx"),
            None,
            None,
            CancellationToken::new(),
            Duration::from_secs(2),
            Duration::from_millis(10),
            |_, _| {},
        )
        .await
        .unwrap_err();
        assert!(matches!(
            err404,
            ModelHubError::HttpStatus { status: 404, .. }
        ));
        assert_eq!(hits404.load(Ordering::SeqCst), 1);
        assert_eq!(standby_hits.load(Ordering::SeqCst), 0);

        // 2. Selected source consistently returns 500 -> retries same URL only (1 + 2 = 3 hits),
        //    then returns Err without cross-source fallback.
        let l500 = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr500 = l500.local_addr().unwrap();
        let hits500 = Arc::new(AtomicUsize::new(0));
        let hits500_bg = Arc::clone(&hits500);
        tokio::spawn(async move {
            while let Ok((mut sock, _)) = l500.accept().await {
                hits500_bg.fetch_add(1, Ordering::SeqCst);
                let mut buf = [0u8; 512];
                let _ = sock.read(&mut buf).await;
                let _ = sock
                    .write_all(
                        b"HTTP/1.1 500 Internal Server Error\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                    )
                    .await;
            }
        });
        let err500 = download_verified_file_inner(
            &http,
            ModelSource::HfMirror,
            &format!("http://{addr500}/boom.gguf"),
            &dir.join("boom.gguf"),
            None,
            None,
            CancellationToken::new(),
            Duration::from_secs(2),
            Duration::from_millis(10),
            |_, _| {},
        )
        .await
        .unwrap_err();
        assert!(matches!(
            err500,
            ModelHubError::HttpStatus { status: 500, .. }
        ));
        assert_eq!(hits500.load(Ordering::SeqCst), 1 + MAX_DOWNLOAD_RETRIES);
        assert_eq!(standby_hits.load(Ordering::SeqCst), 0);

        // 3. Unverified ModelScope model returns ModelScopeUnavailable directly (no fallback).
        let gemma = find_model_entry("google/embeddinggemma-2").unwrap();
        let err_ms =
            resolve_download_url(&gemma, "config.json", ModelSource::Modelscope).unwrap_err();
        assert!(matches!(
            err_ms,
            ModelHubError::ModelScopeUnavailable { .. }
        ));
        assert_eq!(standby_hits.load(Ordering::SeqCst), 0);

        standby_task.abort();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn resolve_installed_model_dir_matches_catalog_and_rejects_symlinks() {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/test_tmp")
            .join(format!("mhub_resolve_dir_{}", uuid::Uuid::new_v4()));
        let model_dir = root.join("folio-models");
        let mineru_models = root.join("mineru-models");
        let outside = root.join("outside");
        std::fs::create_dir_all(&model_dir).unwrap();
        std::fs::create_dir_all(&mineru_models).unwrap();
        std::fs::create_dir_all(&outside).unwrap();

        // 1. Safe `--` directory under model_dir
        let gemma = find_model_entry("google/embeddinggemma-2").unwrap();
        assert!(resolve_installed_model_dir(&model_dir, &mineru_models, &gemma).is_none());
        let gemma_dir = model_dir.join("google--embeddinggemma-2");
        std::fs::create_dir_all(&gemma_dir).unwrap();
        std::fs::write(gemma_dir.join("weights.safetensors"), vec![1u8; 2048]).unwrap();
        let resolved_gemma = resolve_installed_model_dir(&model_dir, &mineru_models, &gemma)
            .expect("gemma dir resolved");
        assert_eq!(resolved_gemma, std::fs::canonicalize(&gemma_dir).unwrap());

        // 2. MinerU pack present only under mineru_models_dir is resolved and reflected in catalog
        let gguf = find_model_entry("MinerU2.5-Pro-2605-1.2B-GGUF").unwrap();
        let gguf_dir = mineru_models.join(&gguf.id);
        std::fs::create_dir_all(&gguf_dir).unwrap();
        for spec in &gguf.default_files {
            std::fs::File::create(gguf_dir.join(&spec.filename))
                .unwrap()
                .set_len(spec.size_bytes.unwrap())
                .unwrap();
        }
        let resolved_gguf = resolve_installed_model_dir(&model_dir, &mineru_models, &gguf)
            .expect("gguf dir resolved from mineru root");
        assert_eq!(resolved_gguf, std::fs::canonicalize(&gguf_dir).unwrap());

        let catalog = list_model_catalog_status_with_mineru(
            &model_dir,
            &mineru_models,
            ModelSource::Huggingface,
        );
        let gguf_status = catalog.iter().find(|c| c.entry.id == gguf.id).unwrap();
        assert!(gguf_status.installed);
        assert_eq!(gguf_status.local_path, resolved_gguf.display().to_string());

        // 3. Symlinked model directory escaping model_dir must be rejected
        #[cfg(unix)]
        {
            let qwen = find_model_entry("Qwen/Qwen3-Embedding-0.6B").unwrap();
            let outside_qwen = outside.join("qwen_target");
            std::fs::create_dir_all(&outside_qwen).unwrap();
            std::fs::write(outside_qwen.join("model.safetensors"), vec![2u8; 4096]).unwrap();
            std::os::unix::fs::symlink(&outside_qwen, model_dir.join("Qwen--Qwen3-Embedding-0.6B"))
                .unwrap();
            assert!(
                resolve_installed_model_dir(&model_dir, &mineru_models, &qwen).is_none(),
                "symlinked model directory must never be treated as installed"
            );
        }

        let _ = std::fs::remove_dir_all(&root);
    }
}

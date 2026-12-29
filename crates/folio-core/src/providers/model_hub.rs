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

use crate::core::http::{HttpClient, HttpError};
use crate::core::types::ModelSource;

const DOWNLOAD_WRITE_BUFFER_BYTES: usize = 256 * 1024;
const DOWNLOAD_IO_TIMEOUT: Duration = Duration::from_secs(60);
const DOWNLOAD_RETRY_BASE_DELAY: Duration = Duration::from_secs(1);
const MAX_DOWNLOAD_RETRIES: usize = 2;
const HF_LIST_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_HF_LIST_BYTES: usize = 2_000_000;
const UNPINNED_MIN_BYTES: u64 = 1024;
pub const MINERU_COMPLETE_MARKER: &str = ".mineru_complete";
const MINERU_MANIFEST_VERSION: u32 = 1;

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
    #[error("模型 {0} 尚未安装在 Folio 模型目录中。")]
    NotInstalled(String),
    #[error("模型 {0} 当前不支持应用内下载：{1}")]
    DownloadUnsupported(String, String),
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
    pub modelscope_repo: Option<String>,
    pub file_count: Option<u32>,
    pub total_size_bytes: Option<u64>,
    pub default_files: Vec<ModelFileSpec>,
    pub notes: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum LocalInferenceSupport {
    /// Folio 可直接下载权重并由内置托管运行时执行本地推理（如 MinerU / OvisOCR 3.0）
    ManagedLocal,
    /// Folio 可直接下载权重，但需用户自行启动外部本地服务（如 llama.cpp 文本翻译）
    ExternalRuntime,
    /// 后端暂不支持应用内下载或本地推理
    #[default]
    Unsupported,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeleteModelOutcome {
    pub model_id: String,
    pub removed_paths: Vec<String>,
    pub freed_bytes: u64,
    pub external_copy_present: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelCatalogStatus {
    pub entry: ModelEntry,
    pub installed: bool,
    pub local_path: String,
    pub resolved_sample_url: Option<String>,
    pub mirror_env: Vec<(String, String)>,
    #[serde(default)]
    pub downloadable: bool,
    #[serde(default)]
    pub local_inference_support: LocalInferenceSupport,
    #[serde(default)]
    pub unsupported_reason: Option<String>,
    #[serde(default)]
    pub provider_ids: Vec<String>,
    #[serde(default)]
    pub deletable: bool,
    #[serde(default)]
    pub installed_size_bytes: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DownloadOutcome {
    pub target_path: PathBuf,
    pub bytes_written: u64,
    pub sha256: String,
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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct MinerUCompleteManifest {
    version: u32,
    files: BTreeMap<String, u64>,
}

const TORCH_FILES: &str = "\
Layout/PP-DocLayoutV4/config.json|4811|e127db48760be55219b4873cd0e01e2284f4a6539193967b50dbf81014cf0aae\n\
Layout/PP-DocLayoutV4/inference.yml|1482|12073ce49d0f7c96fc5ad5ebda2098267913b6b4a21fe453a9085765034ee408\n\
Layout/PP-DocLayoutV4/model.safetensors|137713624|93a2f6c7a0bdfe5c1d362d8494f042529fe62418967adeaa9126450a48cc38ee\n\
Layout/PP-DocLayoutV4/preprocessor_config.json|323|48755e11ce7ce77d0a9438cc85d1f2350ec3d37d2fbacff82f38e0150d747f29\n\
MFR/pp_formulanet_plus_m_lite/PP-FormulaNet_plus-M.safetensors|166586082|dab6f2b433a6288a8961f4e51b5a4c9eca75ce761727cd5d1556081d89b7ccf8\n\
MFR/pp_formulanet_plus_m_lite/PP-FormulaNet_plus-M_inference.json|1392609|abbfa10f81f12305dda7c51a84e618571347043ef926586e38fcc4703b05cfdb\n\
MFR/pp_formulanet_plus_m_lite/original_ids.npy|102528|2876bd8e458e778dd5a789a650e3a20ea5bdaadb1568ef062ed9a9ca3d25b7fc\n\
MFR/pp_formulanet_plus_m_lite/plus_m_draft.safetensors|2190968|10999d4642e9fd36bbfd0e285b82f52c54085a94533fa8f6f5164cc1c7f1be4c\n\
OCR/paddleocr/ch_PP-OCRv6_small_det_infer.safetensors|9938124|89a96a8adc4e9cd0c994098edc76022e496d35844392562b4694c8fbc583f2da\n\
OCR/paddleocr/ch_PP-OCRv6_small_rec_infer.safetensors|21204736|f65a332afe5aa663f0b9d5706f4ae8457b5b4058a842d5c1eb22df505c27d642\n\
OCR/paddleocr/ch_PP-OCRv6_tiny_det_infer.safetensors|1786412|cae3c88d2a9902fd0293e6b17990428f54bfa7ec98f800a4368e95423a754d16\n\
OCR/paddleocr/seal_PP-OCRv4_det_infer.safetensors|14402056|cf82892e710ecc8d6093f13478a72a41605c861e594ec6a49f7fefa9215236f2\n\
Table/LynxTSR/eyes_splitter.onnx|43789130|49fce9ac7aed286352c6590e5e3fd954039b309ada764f92d6a0c49566402198\n\
Table/LynxTSR/head.onnx|4194299|f1e88cd6255c7083ce0a49fbd0210949686a0be921984e21e5507d9b114103bb\n\
Table/unet.onnx|8335007|0ea48d3a17e35ef5c2e498a5e799566073234d39b1079ca21d9f4fafe73c6d20";

const ONNX_FILES: &str = "\
Layout/PP-DocLayoutV4/inference.onnx|136832715|47e158c877ba082674a00463e01a52aa84917f3ba5a2c77731688c85eb4b6e75\n\
Layout/PP-DocLayoutV4/inference.yml|1482|12073ce49d0f7c96fc5ad5ebda2098267913b6b4a21fe453a9085765034ee408\n\
MFR/pp_formulanet_plus_m_lite/graphs.zip|20678475|531ad1c92aaa1fa84f7f0f30f5344bed5b085e021354a3fd73241b350162857d\n\
MFR/pp_formulanet_plus_m_lite/weights.data|181646464|1a06e1d27c810ffece90908b51af070c5ee066280cc970939d62a7c00a3893dd\n\
OCR/paddleocr/ch_PP-OCRv6_small_det_infer.onnx|9880512|d73e0058b7a8086bbd57f3d10b8bcd4ff95363f67e06e2762b5e814fe9c9410e\n\
OCR/paddleocr/ch_PP-OCRv6_small_det_inference.yml|1070|ec3a7a04155cfe4393d1cdac866da47cbfafc7f2ee202d684d04d281f80427c6\n\
OCR/paddleocr/ch_PP-OCRv6_small_rec_infer.onnx|21159378|5435fd747c9e0efe15a96d0b378d5bd157e9492ed8fd80edf08f30d02fa24634\n\
OCR/paddleocr/ch_PP-OCRv6_small_rec_inference.yml|150752|c0541b06832948d7d3052e9ac6b572c6063d79ecd800493f4ec14d1b901c16d7\n\
OCR/paddleocr/ch_PP-OCRv6_tiny_det_infer.onnx|1780590|193bab7a04fca699a6c82e6abb5b81bdb28177f0abd4062552b04908dafb19f8\n\
OCR/paddleocr/ch_PP-OCRv6_tiny_det_inference.yml|1068|a1fa68ab31e29252936328e728633180908f997023d9eacb81f175e326676554\n\
OCR/paddleocr/seal_PP-OCRv4_det_infer.onnx|4769171|3e190df84542c2756975febe8f73603b587a23c7f7badfdd3fc8a986540d5bc0\n\
OCR/paddleocr/seal_PP-OCRv4_det_inference.yml|711|e5b8dd5a727602bdd526d9db152cc767bc761198c453460df7c8f7ae59d2ea3c\n\
Table/LynxTSR/eyes_splitter.onnx|43789130|49fce9ac7aed286352c6590e5e3fd954039b309ada764f92d6a0c49566402198\n\
Table/LynxTSR/head.onnx|4194299|f1e88cd6255c7083ce0a49fbd0210949686a0be921984e21e5507d9b114103bb\n\
Table/unet.onnx|8335007|0ea48d3a17e35ef5c2e498a5e799566073234d39b1079ca21d9f4fafe73c6d20";

const MINERU_GGUF_FILES: &str = "MinerU2.5-Pro-2605-1.2B-Q8_0.gguf|531066496|\nmmproj-MinerU2.5-Pro-2605-1.2B-Q8_0.gguf|709409600|";
const OVIS_FILES: &str = "OvisOCR3.Q4_K_M.gguf|529297568|c7b0faf006f146883dedaf1e3c886088e3a36eb8abbbb21f95122ec5c0166e1e\nOvisOCR3.mmproj-bf16.gguf|207346432|b75172bce7c24944f02b8dd6cf434b3d027b7cd89f94cde73dfd07f863d281ec";
const HYMT_FILES: &str = "Hy-MT3-1.8B-Q8_0.gguf|1908528448|03e246991a57d31fe01ac203331e032eabd327ffd0098e570411b811f6119af8";
const GLM_FILES: &str = "GLM-OCR-Q8_0.gguf||\nmmproj-GLM-OCR-Q8_0.gguf||";

type CatalogRow = (
    &'static str,
    &'static str,
    &'static str,
    &'static str,
    Option<&'static str>,
    Option<u32>,
    Option<u64>,
    &'static str,
    &'static str,
);

const CATALOG: &[CatalogRow] = &[
    ("MinerU-4.5_models_torch", "MinerU 4.5 小模型（PyTorch MPS）", "ocr_small_mps", "opendatalab/MinerU-4.5_models_torch", Some("OpenDataLab/MinerU-4.5_models_torch"), Some(15), Some(411_642_191), TORCH_FILES, "15 个文件，411.6 MB（392.6 MiB），PyTorch MPS 小模型包。"),
    ("MinerU-4.5_models_onnx", "MinerU 4.5 小模型（ONNX）", "ocr_small_onnx", "opendatalab/MinerU-4.5_models_onnx", Some("OpenDataLab/MinerU-4.5_models_onnx"), Some(15), Some(433_220_824), ONNX_FILES, "15 个文件，433.2 MB（413.2 MiB），Folio 启动 MinerU 时使用的小模型后端（含实测 SHA-256）。"),
    ("MinerU2.5-Pro-2605-1.2B", "MinerU2.5-Pro 1.2B（MLX / Safetensors）", "ocr_vlm_mlx", "opendatalab/MinerU2.5-Pro-2605-1.2B", Some("OpenDataLab/MinerU2.5-Pro-2605-1.2B"), None, None, "", "MinerU 4.5 使用的最新视觉权重（2605）。完整 safetensors，用于进阶 mlx-vlm 8-bit 后端。"),
    ("MinerU2.5-Pro-2605-1.2B-GGUF", "MinerU2.5-Pro 1.2B（GGUF Q8_0）", "ocr_vlm_gguf", "jinzhenj/MinerU2.5-Pro-2605-1.2B-GGUF", Some("jinzhenj/MinerU2.5-Pro-2605-1.2B-GGUF"), Some(2), Some(1_240_476_096), MINERU_GGUF_FILES, "MinerU 4.5 默认 llama.cpp 视觉权重（主模型 + mmproj，--parallel 2）。"),
    ("OvisOCR3-GGUF", "OvisOCR 3.0 0.8B（GGUF Q4_K_M + BF16 视觉）", "ocr_vlm_ovis", "prithivMLmods/ATH-MaaS-OvisOCR3-GGUF", Some("prithivMLmods/ATH-MaaS-OvisOCR3-GGUF"), Some(2), Some(736_644_000), OVIS_FILES, "OvisOCR 3.0 0.8B 本地视觉 OCR（702.5 MiB，含实测 SHA-256），HF / HF-Mirror / ModelScope 全源一致，另可选下载 Q8_0。"),
    ("google/embeddinggemma-2", "EmbeddingGemma 2（768d）", "embedding", "google/embeddinggemma-2", None, None, None, "", "740M 参数，768 维原生（纯文本约占 191 MB）；GGUF 可选 ggml-org/embeddinggemma-2-GGUF。"),
    ("Qwen/Qwen3-Embedding-0.6B", "Qwen3-Embedding-0.6B（1024d）", "embedding", "Qwen/Qwen3-Embedding-0.6B", Some("Qwen/Qwen3-Embedding-0.6B"), None, None, "", "32K 上下文，1024 维原生，支持多语言 MRL。"),
    ("Qwen/Qwen3-Reranker-0.6B", "Qwen3-Reranker-0.6B", "reranker", "Qwen/Qwen3-Reranker-0.6B", Some("Qwen/Qwen3-Reranker-0.6B"), None, None, "", "0.6B 可选重排模型，默认关闭（优先 RRF 融合）。"),
    ("tencent/Hy-MT3-1.8B-GGUF", "Hy-MT3 1.8B 翻译（GGUF）", "translation", "tencent/Hy-MT3-1.8B-GGUF", Some("Tencent-Hunyuan/Hy-MT3-1.8B-GGUF"), Some(1), Some(1_908_528_448), HYMT_FILES, "Hy-MT3 最小规格，默认 Q8_0。其他参数量或量化可以从 Hugging Face 或 HF-Mirror 下载。"),
    ("ggml-org/GLM-OCR-GGUF", "GLM-OCR（GGUF Q8_0）", "ocr_vlm_alt", "ggml-org/GLM-OCR-GGUF", Some("ggml-org/GLM-OCR-GGUF"), Some(2), None, GLM_FILES, "可选本地 GGUF 视觉 OCR 后端。"),
];

pub fn model_registry() -> Vec<ModelEntry> {
    CATALOG
        .iter()
        .map(|&(id, name, purpose, hf, ms, count, size, files, notes)| {
            let default_files = files
                .lines()
                .filter(|l| !l.is_empty())
                .map(|line| {
                    let mut p = line.split('|');
                    ModelFileSpec {
                        filename: p.next().unwrap_or("").into(),
                        size_bytes: p
                            .next()
                            .filter(|s| !s.is_empty())
                            .and_then(|s| s.parse().ok()),
                        sha256: p.next().filter(|s| !s.is_empty()).map(str::to_string),
                    }
                })
                .collect();
            ModelEntry {
                id: id.into(),
                display_name: name.into(),
                purpose: purpose.into(),
                hf_repo: hf.into(),
                modelscope_repo: ms.map(str::to_string),
                file_count: count,
                total_size_bytes: size,
                default_files,
                notes: notes.into(),
            }
        })
        .collect()
}

pub fn find_model_entry(model_id: &str) -> Option<ModelEntry> {
    model_registry().into_iter().find(|m| m.id == model_id)
}

pub fn model_capability_meta(
    model_id: &str,
) -> (bool, LocalInferenceSupport, Option<String>, Vec<String>) {
    match model_id {
        "MinerU-4.5_models_onnx"
        | "MinerU-4.5_models_torch"
        | "MinerU2.5-Pro-2605-1.2B-GGUF" => (
            true,
            LocalInferenceSupport::ManagedLocal,
            None,
            vec!["mineru_local".into()],
        ),
        "OvisOCR3-GGUF" => (
            true,
            LocalInferenceSupport::ManagedLocal,
            None,
            vec!["ovis_ocr3".into()],
        ),
        "tencent/Hy-MT3-1.8B-GGUF" => (
            true,
            LocalInferenceSupport::ExternalRuntime,
            Some("Folio 可下载并校验该 GGUF 权重，但不托管通用 llama-server 进程；下载后请在外部启动 llama-server 并通过本机接口地址连接。".into()),
            vec!["llama_cpp".into()],
        ),
        "ggml-org/GLM-OCR-GGUF" => (
            false,
            LocalInferenceSupport::Unsupported,
            Some("当前后端尚未接入 GLM-OCR 自动托管推理（MinerU 仅支持 MinerU2.5-Pro 视觉权重），暂不开放应用内一键下载。".into()),
            vec!["llama_cpp".into()],
        ),
        "MinerU2.5-Pro-2605-1.2B" => (
            false,
            LocalInferenceSupport::Unsupported,
            Some("完整 safetensors 仓库无固定预置文件清单，且 Folio 不托管 mlx-vlm 进程；请在终端运行 mlx-vlm 服务后通过上方接口地址连接。".into()),
            vec!["mlx_vlm".into()],
        ),
        "google/embeddinggemma-2" | "Qwen/Qwen3-Embedding-0.6B" => (
            false,
            LocalInferenceSupport::Unsupported,
            Some("Folio 不托管 oMLX 向量服务进程且 MLX/Safetensors 权重无固定单文件清单；请在 oMLX 中加载该模型后连接本机端点（GGUF 向量请通过 llama.cpp 加载 Q8_0 权重）。".into()),
            vec!["omlx".into()],
        ),
        "Qwen/Qwen3-Reranker-0.6B" => (
            false,
            LocalInferenceSupport::Unsupported,
            Some("Folio 不托管外部 llama-server 重排进程（oMLX 无原生 /rerank 接口）；请在 llama.cpp 中加载 GGUF 重排权重后连接本机端点。".into()),
            vec!["llama_cpp".into()],
        ),
        _ => (
            false,
            LocalInferenceSupport::Unsupported,
            Some("当前后端暂不支持该模型的应用内下载与本地托管推理。".into()),
            vec![],
        ),
    }
}

pub fn mineru_deleted_marker_path(
    model_dir: &Path,
    model_id: &str,
) -> Result<PathBuf, ModelHubError> {
    let dir_name = safe_model_dir_name(model_id)?;
    Ok(model_dir.join(".locks").join(format!("{dir_name}.deleted")))
}

pub fn has_mineru_deleted_marker(model_dir: &Path, model_id: &str) -> bool {
    mineru_deleted_marker_path(model_dir, model_id)
        .ok()
        .is_some_and(|p| is_real_file(&p).is_some())
}

pub fn write_mineru_deleted_marker(model_dir: &Path, model_id: &str) -> Result<(), ModelHubError> {
    if !is_mineru_pack(model_id) {
        return Ok(());
    }
    if !is_real_dir(model_dir) {
        return Ok(());
    }
    let canon_root = std::fs::canonicalize(model_dir)?;
    let locks_dir = model_dir.join(".locks");
    reject_if_symlink(&locks_dir, ".locks")?;
    std::fs::create_dir_all(&locks_dir)?;
    if !is_real_dir(&locks_dir) || !std::fs::canonicalize(&locks_dir)?.starts_with(&canon_root) {
        return Err(ModelHubError::PathEscape(".locks".into()));
    }
    let marker = mineru_deleted_marker_path(model_dir, model_id)?;
    reject_if_symlink(&marker, &marker.display().to_string())?;
    std::fs::write(&marker, b"deleted\n")?;
    Ok(())
}

pub fn clear_mineru_deleted_marker(model_dir: &Path, model_id: &str) -> std::io::Result<()> {
    let Ok(marker) = mineru_deleted_marker_path(model_dir, model_id) else {
        return Ok(());
    };
    if let Ok(meta) = std::fs::symlink_metadata(&marker) {
        if !meta.file_type().is_symlink() && meta.is_file() {
            std::fs::remove_file(&marker)?;
        }
    }
    Ok(())
}

pub fn is_mineru_pack(id: &str) -> bool {
    matches!(
        id,
        "MinerU-4.5_models_torch"
            | "MinerU-4.5_models_onnx"
            | "MinerU2.5-Pro-2605-1.2B"
            | "MinerU2.5-Pro-2605-1.2B-GGUF"
    )
}

pub fn is_mineru_manifest_pack(id: &str) -> bool {
    matches!(
        id,
        "MinerU2.5-Pro-2605-1.2B" | "MinerU2.5-Pro-2605-1.2B-GGUF"
    )
}

pub fn expand_user_path(raw: &str) -> PathBuf {
    raw.strip_prefix("~/")
        .and_then(|r| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(r)))
        .unwrap_or_else(|| PathBuf::from(raw))
}

pub fn legacy_folio_model_dir() -> PathBuf {
    expand_user_path("~/Library/Application Support/Folio/models")
}
pub fn default_folio_model_dir() -> PathBuf {
    expand_user_path("~/Library/Application Support/com.folio-mac.app/models")
}
pub fn mineru_models_dir() -> PathBuf {
    mineru_home_dir().join("models")
}

pub fn mineru_home_dir() -> PathBuf {
    std::env::var("MINERU_HOME")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .map(|s| expand_user_path(&s))
        .unwrap_or_else(|| expand_user_path("~/.mineru"))
}

fn is_real_dir(p: &Path) -> bool {
    std::fs::symlink_metadata(p).is_ok_and(|m| !m.file_type().is_symlink() && m.is_dir())
}
fn is_real_file(p: &Path) -> Option<u64> {
    let m = std::fs::symlink_metadata(p).ok()?;
    (!m.file_type().is_symlink() && m.is_file()).then_some(m.len())
}

fn safe_regular_file_in_root(root: &Path, canon_root: &Path, rel: &str) -> Option<u64> {
    if !is_mineru_payload_path(rel) {
        return None;
    }
    let mut cur = root.to_path_buf();
    for seg in rel.split('/') {
        cur.push(seg);
        if std::fs::symlink_metadata(&cur)
            .ok()?
            .file_type()
            .is_symlink()
        {
            return None;
        }
    }
    let len = is_real_file(&cur)?;
    std::fs::canonicalize(&cur)
        .ok()?
        .starts_with(canon_root)
        .then_some(len)
}

#[derive(Default)]
struct WalkSummary {
    files: Vec<(String, PathBuf, u64)>,
    has_part: bool,
    saw_symlink: bool,
    escaped: bool,
}

fn walk_safe_tree(root: &Path, skip_hidden_dirs: bool) -> std::io::Result<WalkSummary> {
    let mut out = WalkSummary::default();
    if !is_real_dir(root) {
        return Ok(out);
    }
    let canon_root = std::fs::canonicalize(root)?;
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for ent in std::fs::read_dir(&dir)? {
            let ent = ent?;
            let (path, name) = (ent.path(), ent.file_name().to_string_lossy().into_owned());
            let meta = std::fs::symlink_metadata(&path)?;
            if meta.file_type().is_symlink() {
                out.saw_symlink = true;
                continue;
            }
            if meta.is_dir() {
                if matches!(name.as_str(), ".cache" | "._____temp")
                    || (skip_hidden_dirs && name.starts_with('.'))
                {
                    continue;
                }
                if std::fs::canonicalize(&path)?.starts_with(&canon_root) {
                    stack.push(path);
                } else {
                    out.escaped = true;
                }
            } else if name.ends_with(".part") {
                out.has_part = true;
            } else if meta.is_file() {
                if !std::fs::canonicalize(&path)?.starts_with(&canon_root) {
                    out.escaped = true;
                    continue;
                }
                if let Ok(rel_p) = path.strip_prefix(root) {
                    let rel = rel_p
                        .components()
                        .filter_map(|c| c.as_os_str().to_str())
                        .collect::<Vec<_>>()
                        .join("/");
                    out.files.push((rel, path, meta.len()));
                }
            }
        }
    }
    Ok(out)
}

fn ensure_safe_dest_subdir(
    base: &Path,
    boundary: &Path,
    rel: &Path,
) -> std::io::Result<Option<PathBuf>> {
    let mut cur = base.to_path_buf();
    for comp in rel.components() {
        let Component::Normal(seg) = comp else {
            return Ok(None);
        };
        cur.push(seg);
        match std::fs::symlink_metadata(&cur) {
            Ok(m) if m.file_type().is_symlink() || !m.is_dir() => return Ok(None),
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => std::fs::create_dir(&cur)?,
            Err(e) => return Err(e),
        }
    }
    Ok(std::fs::canonicalize(&cur)?
        .starts_with(boundary)
        .then_some(cur))
}

fn copy_file_atomic(src: &Path, dest: &Path) -> std::io::Result<()> {
    let tmp = unique_part_path(dest);
    let res = (|| -> std::io::Result<()> {
        let mut r = std::fs::File::open(src)?;
        let mut w = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)?;
        std::io::copy(&mut r, &mut w)?;
        w.sync_all()?;
        drop(w);
        match std::fs::symlink_metadata(dest) {
            Ok(_) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => std::fs::rename(&tmp, dest),
            Err(e) => Err(e),
        }
    })();
    if res.is_err() || std::fs::symlink_metadata(&tmp).is_ok() {
        let _ = std::fs::remove_file(&tmp);
    }
    res
}

pub fn sync_mineru_packs_from_sources(sources: &[&Path], dest_root: &Path) -> std::io::Result<()> {
    if std::fs::symlink_metadata(dest_root).is_ok() && !is_real_dir(dest_root) {
        return Ok(());
    }
    let packs: Vec<ModelEntry> = model_registry()
        .into_iter()
        .filter(|e| is_mineru_pack(&e.id))
        .collect();
    let mut seen: Vec<&Path> = Vec::with_capacity(sources.len());
    for &src_root in sources {
        if src_root == dest_root || seen.contains(&src_root) || !is_real_dir(src_root) {
            continue;
        }
        seen.push(src_root);
        std::fs::create_dir_all(dest_root)?;
        let canon_dest_root = std::fs::canonicalize(dest_root)?;
        for entry in &packs {
            if has_mineru_deleted_marker(dest_root, &entry.id) {
                continue;
            }
            let (src_dir, dest_dir) = (src_root.join(&entry.id), dest_root.join(&entry.id));
            if !is_real_dir(&src_dir) {
                continue;
            }
            match std::fs::symlink_metadata(&dest_dir) {
                Ok(m) if m.file_type().is_symlink() || !m.is_dir() => continue,
                Ok(_) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    std::fs::create_dir(&dest_dir)?
                }
                Err(e) => return Err(e),
            }
            let canon_dest = std::fs::canonicalize(&dest_dir)?;
            if !canon_dest.starts_with(&canon_dest_root) {
                continue;
            }
            for (rel_str, src, _) in walk_safe_tree(&src_dir, false)?.files {
                let rel = Path::new(&rel_str);
                let Some(parent) = ensure_safe_dest_subdir(
                    &dest_dir,
                    &canon_dest,
                    rel.parent().unwrap_or(Path::new("")),
                )?
                else {
                    continue;
                };
                let Some(leaf) = rel.file_name() else {
                    continue;
                };
                let dest = parent.join(leaf);
                match std::fs::symlink_metadata(&dest) {
                    Ok(_) => continue,
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                    Err(e) => return Err(e),
                }
                if std::fs::hard_link(&src, &dest).is_err() {
                    copy_file_atomic(&src, &dest)?;
                }
            }
        }
    }
    if is_real_dir(dest_root) {
        ensure_mineru_complete_manifests(dest_root)?;
    }
    Ok(())
}

pub fn sync_mineru_packs(source_root: &Path, dest_root: &Path) -> std::io::Result<()> {
    if dest_root == default_folio_model_dir() {
        let legacy = legacy_folio_model_dir();
        sync_mineru_packs_from_sources(&[source_root, legacy.as_path()], dest_root)
    } else {
        sync_mineru_packs_from_sources(&[source_root], dest_root)
    }
}

pub fn ensure_mineru_complete_manifests(model_root: &Path) -> std::io::Result<()> {
    if !is_real_dir(model_root) {
        return Ok(());
    }
    for entry in model_registry()
        .into_iter()
        .filter(|e| is_mineru_manifest_pack(&e.id))
    {
        let _ = ensure_mineru_complete_manifest_for_entry(model_root, &entry)?;
    }
    Ok(())
}

fn ensure_mineru_complete_manifest_for_entry(
    model_root: &Path,
    entry: &ModelEntry,
) -> std::io::Result<bool> {
    let pack_dir = model_root.join(&entry.id);
    if !is_real_dir(&pack_dir) {
        return Ok(false);
    }
    let marker = pack_dir.join(MINERU_COMPLETE_MARKER);
    let drop_marker = || {
        if std::fs::symlink_metadata(&marker).is_ok() {
            let _ = std::fs::remove_file(&marker);
        }
    };
    if walk_safe_tree(&pack_dir, false)?.has_part {
        drop_marker();
        return Ok(false);
    }
    let files = if !entry.default_files.is_empty() {
        verified_pinned_files(&pack_dir, &entry.default_files)
    } else {
        verified_full_repo_files(&pack_dir)?
    };
    let Some(files) = files.filter(|f| !f.is_empty()) else {
        drop_marker();
        return Ok(false);
    };
    let manifest = MinerUCompleteManifest {
        version: MINERU_MANIFEST_VERSION,
        files,
    };
    if read_valid_mineru_manifest(&pack_dir, &marker).as_ref() == Some(&manifest) {
        return Ok(false);
    }

    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let tmp = pack_dir.join(format!(
        "{MINERU_COMPLETE_MARKER}.{}.{}.tmp",
        std::process::id(),
        SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    let mut json =
        serde_json::to_string(&manifest).map_err(|e| std::io::Error::other(e.to_string()))?;
    json.push('\n');
    let res = (|| -> std::io::Result<()> {
        let mut f = std::fs::File::create(&tmp)?;
        f.write_all(json.as_bytes())?;
        f.sync_all()?;
        std::fs::rename(&tmp, &marker)
    })();
    if res.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    res.map(|()| true)
}

fn read_valid_mineru_manifest(pack_dir: &Path, marker: &Path) -> Option<MinerUCompleteManifest> {
    if !is_real_dir(pack_dir) || is_real_file(marker).is_none() {
        return None;
    }
    let cp = std::fs::canonicalize(pack_dir).ok()?;
    if !std::fs::canonicalize(marker).ok()?.starts_with(&cp) {
        return None;
    }
    let parsed: MinerUCompleteManifest =
        serde_json::from_str(&std::fs::read_to_string(marker).ok()?).ok()?;
    (parsed.version == MINERU_MANIFEST_VERSION
        && !parsed.files.is_empty()
        && parsed.files.keys().all(|k| is_mineru_payload_path(k)))
    .then_some(parsed)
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
        .any(|p| p.is_empty() || matches!(*p, "." | ".." | ".cache" | "._____temp"))
    {
        return false;
    }
    let name = *parts.last().unwrap_or(&"");
    !(matches!(
        name,
        ".mineru_complete" | ".mineru_files.json" | ".msc" | ".mdl" | ".mv"
    ) || name.starts_with(".mineru_complete.")
        || name.ends_with(".part"))
}

fn verified_pinned_files(
    pack_dir: &Path,
    specs: &[ModelFileSpec],
) -> Option<BTreeMap<String, u64>> {
    if !is_real_dir(pack_dir) {
        return None;
    }
    let cp = std::fs::canonicalize(pack_dir).ok()?;
    let mut out = BTreeMap::new();
    for s in specs {
        let len = safe_regular_file_in_root(pack_dir, &cp, &s.filename)?;
        if !s
            .size_bytes
            .map_or(len >= UNPINNED_MIN_BYTES, |exp| len == exp)
        {
            return None;
        }
        out.insert(s.filename.clone(), len);
    }
    Some(out)
}

fn verified_full_repo_files(pack_dir: &Path) -> std::io::Result<Option<BTreeMap<String, u64>>> {
    if !is_real_dir(pack_dir) {
        return Ok(None);
    }
    let walk = walk_safe_tree(pack_dir, true)?;
    if walk.saw_symlink || walk.escaped || walk.has_part {
        return Ok(None);
    }
    let cp = std::fs::canonicalize(pack_dir)?;
    let (mut files, mut has_weight, mut has_cfg, mut indexes) =
        (BTreeMap::new(), false, false, Vec::new());
    for (rel, path, len) in walk.files {
        if !is_mineru_payload_path(&rel) {
            continue;
        }
        let name = rel.rsplit('/').next().unwrap_or(&rel);
        let low = name.to_ascii_lowercase();
        if [
            ".safetensors",
            ".bin",
            ".pth",
            ".pt",
            ".onnx",
            ".gguf",
            ".pdiparams",
        ]
        .iter()
        .any(|e| low.ends_with(e))
        {
            if len == 0 {
                return Ok(None);
            }
            has_weight = true;
        }
        if rel == "config.json" {
            let ok = len > 0
                && std::fs::read_to_string(&path)
                    .ok()
                    .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok())
                    .is_some_and(|v| v.is_object());
            if !ok {
                return Ok(None);
            }
            has_cfg = true;
        }
        if name.ends_with(".safetensors.index.json") || name.ends_with(".bin.index.json") {
            indexes.push(path);
        }
        files.insert(rel, len);
    }
    if !has_weight || !has_cfg {
        return Ok(None);
    }
    for idx in indexes {
        let Some(wm) = std::fs::read_to_string(&idx)
            .ok()
            .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok())
            .and_then(|v| v.get("weight_map")?.as_object().cloned())
            .filter(|m| !m.is_empty())
        else {
            return Ok(None);
        };
        let idx_dir = idx.parent().unwrap_or(pack_dir);
        if !std::fs::canonicalize(idx_dir)?.starts_with(&cp) {
            return Ok(None);
        }
        for v in wm.values() {
            if !v
                .as_str()
                .and_then(|s| safe_regular_file_in_root(idx_dir, &cp, s))
                .is_some_and(|l| l > 0)
            {
                return Ok(None);
            }
        }
    }
    Ok(Some(files))
}

pub fn existing_download_outcome_checked(
    target_path: &Path,
    expected_size: Option<u64>,
    expected_sha256: Option<&str>,
) -> Option<DownloadOutcome> {
    let len = is_real_file(target_path)?;
    let size_ok = match expected_size {
        Some(exp) => len == exp,
        None if expected_sha256.is_none() => len >= UNPINNED_MIN_BYTES,
        None => len > 0,
    };
    if !size_ok {
        return None;
    }
    let sha256 = match expected_sha256 {
        Some(exp) => {
            let actual = crate::sha256_file_hex(target_path).ok()?;
            (actual == exp.trim().to_ascii_lowercase()).then_some(actual)?
        }
        None => String::new(),
    };
    Some(DownloadOutcome {
        target_path: target_path.to_path_buf(),
        bytes_written: len,
        sha256,
    })
}

pub fn existing_download_outcome(
    target_path: &Path,
    expected_size: Option<u64>,
) -> Option<DownloadOutcome> {
    let len = is_real_file(target_path)?;
    if expected_size.map_or(len == 0, |e| len != e) {
        return None;
    }
    Some(DownloadOutcome {
        target_path: target_path.to_path_buf(),
        bytes_written: len,
        sha256: crate::sha256_file_hex(target_path).ok()?,
    })
}

pub fn is_model_file_ready(
    model_dir: &Path,
    mineru_models: &Path,
    model_id: &str,
    filename: &str,
    size_bytes: Option<u64>,
) -> bool {
    let (Ok(dir_name), Ok(rel)) = (
        safe_model_dir_name(model_id),
        validate_model_filename(filename),
    ) else {
        return false;
    };
    let clean = rel
        .components()
        .filter_map(|c| c.as_os_str().to_str())
        .collect::<Vec<_>>()
        .join("/");
    let roots = if is_mineru_pack(model_id) && mineru_models != model_dir {
        vec![model_dir, mineru_models]
    } else {
        vec![model_dir]
    };
    roots
        .into_iter()
        .flat_map(|r| candidate_entry_dirs(r, model_id, &dir_name, None))
        .any(|d| {
            is_real_dir(&d)
                && std::fs::canonicalize(&d)
                    .ok()
                    .and_then(|c| safe_regular_file_in_root(&d, &c, &clean))
                    .is_some_and(|len| size_bytes.map_or(len >= UNPINNED_MIN_BYTES, |e| len == e))
        })
}

pub fn is_safe_gguf_quant(filename: &str) -> bool {
    let low = filename
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(filename)
        .to_ascii_lowercase();
    let b = low.as_bytes();
    let bad_bit = [
        &b"1.25bit"[..],
        b"1.25_bit",
        b"1.25-bit",
        b"2bit",
        b"2_bit",
        b"2-bit",
    ]
    .iter()
    .any(|pat| {
        let has_dot = pat.contains(&b'.');
        b.windows(pat.len()).enumerate().any(|(i, w)| {
            let left_ok =
                i == 0 || (!b[i - 1].is_ascii_alphanumeric() && (has_dot || b[i - 1] != b'.'));
            w == *pat
                && left_ok
                && (i + pat.len() == b.len() || !b[i + pat.len()].is_ascii_alphanumeric())
        })
    });
    if bad_bit {
        return false;
    }
    !b.windows(3).enumerate().any(|(i, w)| {
        w == b"stq"
            && (i == 0 || !b[i - 1].is_ascii_alphanumeric())
            && (i + 3 == b.len() || matches!(b[i + 3], b'_' | b'-' | b'.' | b'0'..=b'9'))
    })
}

fn check_rel_token(raw: &str, extra_forbidden: &[char]) -> bool {
    !raw.is_empty()
        && !matches!(raw, "." | "..")
        && !raw.starts_with('/')
        && !raw.ends_with('/')
        && !raw
            .chars()
            .any(|c| matches!(c, '\\' | ':') || extra_forbidden.contains(&c) || c.is_control())
        && !raw
            .split('/')
            .any(|s| s.is_empty() || matches!(s, "." | ".."))
}

pub fn validate_model_filename(filename: &str) -> Result<PathBuf, ModelHubError> {
    if !check_rel_token(filename, &['?', '#']) {
        return Err(ModelHubError::InvalidModelFilename(filename.into()));
    }
    let mut norm = PathBuf::new();
    for comp in Path::new(filename).components() {
        match comp {
            Component::Normal(p) => norm.push(p),
            _ => return Err(ModelHubError::InvalidModelFilename(filename.into())),
        }
    }
    (!norm.as_os_str().is_empty())
        .then_some(norm)
        .ok_or_else(|| ModelHubError::InvalidModelFilename(filename.into()))
}

pub fn safe_model_dir_name(model_id: &str) -> Result<String, ModelHubError> {
    if !check_rel_token(model_id, &[]) {
        return Err(ModelHubError::InvalidModelId(model_id.into()));
    }
    let dir = model_id.replace('/', "--");
    let mut c = Path::new(&dir).components();
    matches!((c.next(), c.next()), (Some(Component::Normal(_)), None))
        .then_some(dir)
        .ok_or_else(|| ModelHubError::InvalidModelId(model_id.into()))
}

fn reject_if_symlink(path: &Path, label: &str) -> Result<(), ModelHubError> {
    match std::fs::symlink_metadata(path) {
        Ok(m) if m.file_type().is_symlink() => Err(ModelHubError::PathEscape(label.into())),
        Ok(_) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e.into()),
    }
}

fn legacy_part_path_for(target: &Path) -> PathBuf {
    target.with_extension(
        target
            .extension()
            .and_then(|e| e.to_str())
            .filter(|e| !e.is_empty())
            .map_or_else(|| "part".into(), |e| format!("{e}.part")),
    )
}

fn unique_part_path(target: &Path) -> PathBuf {
    use rand::RngExt;
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let mut nonce = [0u8; 8];
    rand::rng().fill(&mut nonce);
    let name = target
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("download");
    target.with_file_name(format!(
        "{name}.{}.{}.{}.part",
        std::process::id(),
        SEQ.fetch_add(1, Ordering::Relaxed),
        hex::encode(nonce)
    ))
}

pub fn resolve_model_target_path(
    model_dir: &Path,
    model_id: &str,
    filename: &str,
) -> Result<PathBuf, ModelHubError> {
    let (dir_name, rel) = (
        safe_model_dir_name(model_id)?,
        validate_model_filename(filename)?,
    );
    let root = model_dir.join(&dir_name);
    let cand = root.join(&rel);
    if !cand.starts_with(&root) || !root.starts_with(model_dir) {
        return Err(ModelHubError::PathEscape(filename.into()));
    }
    let mut cur = root.clone();
    reject_if_symlink(&cur, model_id)?;
    for comp in rel.components() {
        cur.push(comp.as_os_str());
        reject_if_symlink(&cur, filename)?;
    }
    reject_if_symlink(&legacy_part_path_for(&cand), &format!("{filename}.part"))?;
    if let Ok(canon_dir) = std::fs::canonicalize(model_dir) {
        let mut probe = cand.as_path();
        while probe != model_dir && std::fs::symlink_metadata(probe).is_err() {
            let Some(p) = probe.parent() else {
                break;
            };
            probe = p;
        }
        if std::fs::symlink_metadata(probe).is_ok()
            && !std::fs::canonicalize(probe)?.starts_with(&canon_dir)
        {
            return Err(ModelHubError::PathEscape(filename.into()));
        }
    }
    Ok(cand)
}

pub fn normalize_hf_repo(raw: &str) -> Result<String, ModelHubError> {
    let mut s = raw.trim().trim_end_matches('/');
    for p in [
        "https://huggingface.co/",
        "http://huggingface.co/",
        "https://hf-mirror.com/",
        "http://hf-mirror.com/",
    ] {
        if let Some(r) = s.strip_prefix(p) {
            s = r;
            break;
        }
    }
    for cut in ["/tree/", "/resolve/"] {
        if let Some((h, _)) = s.split_once(cut) {
            s = h;
        }
    }
    let repo = s.trim_matches('/').to_string();
    if repo.split('/').count() != 2 {
        return Err(ModelHubError::InvalidHfRepo(raw.into()));
    }
    safe_model_dir_name(&repo)?;
    Ok(repo)
}

fn series_key(text: &str) -> Option<&'static str> {
    let low = text.to_ascii_lowercase();
    [
        "hy-mt3",
        "hy-mt2",
        "mineru2.5",
        "mineru-4.5",
        "ovisocr3",
        "ovisocr",
        "embeddinggemma",
        "qwen3-embedding",
        "qwen3-reranker",
        "glm-ocr",
    ]
    .into_iter()
    .find(|k| low.contains(k))
}

pub fn loose_series_match(catalog_model_id: &str, repo: &str) -> bool {
    if let Some(e) = find_model_entry(catalog_model_id) {
        let norm = normalize_hf_repo(repo).unwrap_or_else(|_| repo.trim().into());
        if norm.eq_ignore_ascii_case(&e.hf_repo)
            || e.modelscope_repo
                .as_deref()
                .is_some_and(|m| norm.eq_ignore_ascii_case(m))
        {
            return true;
        }
    }
    match (series_key(catalog_model_id), series_key(repo)) {
        (Some(l), Some(r)) => l == r || l.contains(r) || r.contains(l),
        _ => {
            let l = catalog_model_id
                .rsplit('/')
                .next()
                .unwrap_or(catalog_model_id)
                .to_ascii_lowercase();
            let r = repo.rsplit('/').next().unwrap_or(repo).to_ascii_lowercase();
            l.len() >= 4 && (r.contains(&l) || l.contains(&r))
        }
    }
}

fn hf_host(source: ModelSource) -> Result<&'static str, ModelHubError> {
    match source {
        ModelSource::Huggingface => Ok("https://huggingface.co"),
        ModelSource::HfMirror => Ok("https://hf-mirror.com"),
        _ => Err(ModelHubError::CustomDownloadNeedsHf),
    }
}

pub async fn list_hf_repo_files(
    http: &HttpClient,
    source: ModelSource,
    repo: &str,
) -> Result<Vec<HfRepoFile>, ModelHubError> {
    let url = format!(
        "{}/api/models/{}/tree/main?recursive=true",
        hf_host(source)?,
        normalize_hf_repo(repo)?
    );
    let fetch = async {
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
        if resp
            .content_length()
            .is_some_and(|cl| cl > MAX_HF_LIST_BYTES as u64)
        {
            return Err(ModelHubError::HfList("文件列表过大".into()));
        }
        let (mut stream, mut bytes) = (resp.bytes_stream(), Vec::new());
        while let Some(chunk) = stream.next().await {
            let chunk = chunk.map_err(|e| ModelHubError::HfList(e.to_string()))?;
            if bytes.len().saturating_add(chunk.len()) > MAX_HF_LIST_BYTES {
                return Err(ModelHubError::HfList("文件列表过大".into()));
            }
            bytes.extend_from_slice(&chunk);
        }
        Ok::<Vec<u8>, ModelHubError>(bytes)
    };
    let bytes = tokio::time::timeout(HF_LIST_TIMEOUT, fetch)
        .await
        .map_err(|_| ModelHubError::Timeout {
            url: url.clone(),
            seconds: HF_LIST_TIMEOUT.as_secs(),
        })??;
    let rows: Vec<serde_json::Value> =
        serde_json::from_slice(&bytes).map_err(|e| ModelHubError::HfList(e.to_string()))?;
    let mut files: Vec<HfRepoFile> = rows
        .into_iter()
        .filter_map(|row| {
            if row["type"].as_str()? != "file" {
                return None;
            }
            let path = row["path"].as_str()?;
            let low = path.to_ascii_lowercase();
            let ok_ext = !low.starts_with('.')
                && !low.contains("/.")
                && [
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
                .any(|e| low.ends_with(e));
            if !ok_ext || validate_model_filename(path).is_err() || !is_safe_gguf_quant(path) {
                return None;
            }
            let size_bytes = row["lfs"]["size"].as_u64().or_else(|| row["size"].as_u64());
            Some(HfRepoFile {
                filename: path.into(),
                size_bytes,
            })
        })
        .collect();
    files.sort_by(|a, b| a.filename.cmp(&b.filename));
    Ok(files)
}

fn clean_safe_filename(filename: &str) -> Result<String, ModelHubError> {
    let clean = validate_model_filename(filename)?
        .components()
        .filter_map(|c| c.as_os_str().to_str())
        .collect::<Vec<_>>()
        .join("/");
    is_safe_gguf_quant(&clean)
        .then_some(clean.clone())
        .ok_or(ModelHubError::UnsafeQuantization(clean))
}

pub fn resolve_hf_repo_file_url(
    source: ModelSource,
    repo: &str,
    filename: &str,
) -> Result<String, ModelHubError> {
    Ok(format!(
        "{}/{}/resolve/main/{}",
        hf_host(source)?,
        normalize_hf_repo(repo)?,
        clean_safe_filename(filename)?
    ))
}

pub fn resolve_download_url(
    entry: &ModelEntry,
    filename: &str,
    source: ModelSource,
) -> Result<String, ModelHubError> {
    let clean = clean_safe_filename(filename)?;
    match source {
        ModelSource::Huggingface => Ok(format!(
            "https://huggingface.co/{}/resolve/main/{clean}",
            entry.hf_repo
        )),
        ModelSource::HfMirror => Ok(format!(
            "https://hf-mirror.com/{}/resolve/main/{clean}",
            entry.hf_repo
        )),
        ModelSource::Modelscope => {
            let repo = entry.modelscope_repo.as_deref().ok_or_else(|| {
                ModelHubError::ModelScopeUnavailable {
                    model_id: entry.id.clone(),
                }
            })?;
            Ok(format!(
                "https://modelscope.cn/models/{repo}/resolve/master/{clean}"
            ))
        }
        ModelSource::Local => Err(ModelHubError::LocalModeRefusesRemote {
            model_id: entry.id.clone(),
        }),
    }
}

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

fn is_disallowed_reveal_extension(path: &Path) -> bool {
    const BAD: &[&str] = &[
        "app", "bundle", "workflow", "pkg", "mpkg", "command", "action", "prefpane", "scpt",
        "scptd", "dmg", "tool", "sh",
    ];
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| BAD.contains(&e.to_ascii_lowercase().as_str()))
}

fn candidate_entry_dirs(
    root: &Path,
    id: &str,
    dir_name: &str,
    hf_repo: Option<&str>,
) -> Vec<PathBuf> {
    let mut out = vec![root.join(dir_name)];
    for extra in [
        Some(root.join(id)),
        hf_repo
            .and_then(|r| safe_model_dir_name(r).ok())
            .map(|d| root.join(d)),
    ]
    .into_iter()
    .flatten()
    {
        if !out.contains(&extra) {
            out.push(extra);
        }
    }
    out
}

fn is_local_vlm_gguf_purpose(purpose: &str) -> bool {
    matches!(purpose, "ocr_vlm_ovis" | "ocr_vlm_alt") || purpose.starts_with("ocr_vlm_gguf")
}

fn has_gguf_magic(path: &Path) -> bool {
    use std::io::Read as _;
    let Ok(mut f) = std::fs::File::open(path) else {
        return false;
    };
    let mut magic = [0u8; 4];
    f.read_exact(&mut magic).is_ok() && &magic == b"GGUF"
}

fn vlm_gguf_pair_flags(dirs: &[PathBuf], entry: &ModelEntry, canon_model_dir: &Path) -> bool {
    let (mut has_main, mut has_mmproj) = (false, false);
    for d in dirs {
        if !is_real_dir(d)
            || !std::fs::canonicalize(d).is_ok_and(|c| c.starts_with(canon_model_dir))
        {
            continue;
        }
        let Ok(walk) = walk_safe_tree(d, false) else {
            continue;
        };
        if walk.has_part || walk.saw_symlink || walk.escaped {
            continue;
        }
        for (rel, path, len) in walk.files {
            let file_name = rel.rsplit('/').next().unwrap_or(&rel);
            let low = file_name.to_ascii_lowercase();
            if !low.ends_with(".gguf") || !is_safe_gguf_quant(file_name) {
                continue;
            }
            if !std::fs::canonicalize(&path).is_ok_and(|c| c.starts_with(canon_model_dir)) {
                continue;
            }
            let pinned = entry.default_files.iter().find(|s| {
                s.filename == rel
                    || s.filename
                        .rsplit('/')
                        .next()
                        .is_some_and(|n| n.eq_ignore_ascii_case(file_name))
            });
            let valid_file = match pinned.and_then(|s| s.size_bytes) {
                Some(expected) => len == expected,
                None => len >= UNPINNED_MIN_BYTES && has_gguf_magic(&path),
            };
            if !valid_file {
                continue;
            }
            if low.contains("mmproj") {
                has_mmproj = true;
            } else {
                has_main = true;
            }
        }
    }
    has_main && has_mmproj
}

fn dir_matches_installed_entry(dir: &Path, entry: &ModelEntry, canon_root: &Path) -> bool {
    if !is_real_dir(dir) || !std::fs::canonicalize(dir).is_ok_and(|c| c.starts_with(canon_root)) {
        return false;
    }
    if !entry.default_files.is_empty() {
        if walk_safe_tree(dir, false).map_or(true, |w| w.has_part) {
            return false;
        }
        return verified_pinned_files(dir, &entry.default_files).is_some()
            || (is_local_vlm_gguf_purpose(&entry.purpose)
                && vlm_gguf_pair_flags(&[dir.to_path_buf()], entry, canon_root));
    }
    if is_mineru_manifest_pack(&entry.id) {
        let manifest_ok = read_valid_mineru_manifest(dir, &dir.join(MINERU_COMPLETE_MARKER))
            .is_some_and(|m| {
                std::fs::canonicalize(dir).ok().is_some_and(|cp| {
                    m.files
                        .iter()
                        .all(|(rel, &exp)| safe_regular_file_in_root(dir, &cp, rel) == Some(exp))
                })
            });
        return walk_safe_tree(dir, false).is_ok_and(|w| !w.has_part)
            && manifest_ok
            && verified_full_repo_files(dir).ok().flatten().is_some();
    }
    let (mut files, mut bytes) = (0_u32, 0_u64);
    for (rel, _, len) in walk_safe_tree(dir, false)
        .map(|w| w.files)
        .unwrap_or_default()
    {
        if !rel.rsplit('/').next().unwrap_or(&rel).starts_with('.') && len > 0 {
            files = files.saturating_add(1);
            bytes = bytes.saturating_add(len);
        }
    }
    entry.file_count.map_or(files >= 1, |c| files >= c)
        && entry
            .total_size_bytes
            .map_or(bytes >= UNPINNED_MIN_BYTES, |sz| bytes >= sz)
}

pub fn resolve_installed_model_dir(
    model_dir: &Path,
    mineru_models: &Path,
    model_id: &str,
) -> Result<PathBuf, ModelHubError> {
    let dir_name = safe_model_dir_name(model_id)?;
    let entry =
        find_model_entry(model_id).ok_or_else(|| ModelHubError::UnknownModel(model_id.into()))?;
    let roots = if is_mineru_pack(&entry.id) && mineru_models != model_dir {
        vec![model_dir, mineru_models]
    } else {
        vec![model_dir]
    };
    let mut saw_symlink = false;
    for root in roots {
        if !is_real_dir(root) {
            continue;
        }
        let Ok(canon_root) = std::fs::canonicalize(root) else {
            continue;
        };
        let is_vlm_gguf = is_local_vlm_gguf_purpose(&entry.purpose);
        let extra = is_vlm_gguf.then_some(entry.hf_repo.as_str());
        let mut valid_canon_dirs: Vec<PathBuf> = Vec::new();
        for cand in candidate_entry_dirs(root, &entry.id, &dir_name, extra) {
            let Ok(meta) = std::fs::symlink_metadata(&cand) else {
                continue;
            };
            if meta.file_type().is_symlink() {
                saw_symlink = true;
                continue;
            }
            if !meta.is_dir() {
                continue;
            }
            if is_disallowed_reveal_extension(&cand) {
                return Err(ModelHubError::PathEscape(cand.display().to_string()));
            }
            let canon = std::fs::canonicalize(&cand)?;
            if !canon.starts_with(&canon_root) || is_disallowed_reveal_extension(&canon) {
                return Err(ModelHubError::PathEscape(cand.display().to_string()));
            }
            if dir_matches_installed_entry(&cand, &entry, &canon_root) {
                return Ok(canon);
            }
            valid_canon_dirs.push(canon);
        }
        if is_vlm_gguf
            && !valid_canon_dirs.is_empty()
            && vlm_gguf_pair_flags(&valid_canon_dirs, &entry, &canon_root)
        {
            // Prefer the directory holding a valid main quant GGUF; fall back to the first safe dir.
            let preferred = valid_canon_dirs.iter().find(|d| {
                walk_safe_tree(d, false).is_ok_and(|w| {
                    !w.has_part
                        && !w.saw_symlink
                        && !w.escaped
                        && w.files.iter().any(|(rel, _, _)| {
                            let n = rel.rsplit('/').next().unwrap_or(rel);
                            let low = n.to_ascii_lowercase();
                            low.ends_with(".gguf")
                                && !low.contains("mmproj")
                                && is_safe_gguf_quant(n)
                        })
                })
            });
            return Ok(preferred.unwrap_or(&valid_canon_dirs[0]).clone());
        }
    }
    if saw_symlink {
        Err(ModelHubError::PathEscape(model_id.into()))
    } else {
        Err(ModelHubError::NotInstalled(entry.id))
    }
}

pub fn is_model_installed(model_dir: &Path, entry: &ModelEntry) -> bool {
    if !is_real_dir(model_dir) {
        return false;
    }
    let Ok(canon_root) = std::fs::canonicalize(model_dir) else {
        return false;
    };
    let is_vlm_gguf = is_local_vlm_gguf_purpose(&entry.purpose);
    let extra = is_vlm_gguf.then_some(entry.hf_repo.as_str());
    let dirs = candidate_entry_dirs(model_dir, &entry.id, &entry.id.replace('/', "--"), extra);
    dirs.iter()
        .any(|d| dir_matches_installed_entry(d, entry, &canon_root))
        || (is_vlm_gguf && vlm_gguf_pair_flags(&dirs, entry, &canon_root))
}

fn existing_local_model_dirs(
    model_dir: &Path,
    entry: &ModelEntry,
) -> Result<Vec<(PathBuf, u64)>, ModelHubError> {
    let dir_name = safe_model_dir_name(&entry.id)?;
    let meta = match std::fs::symlink_metadata(model_dir) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e.into()),
    };
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return Err(ModelHubError::PathEscape(model_dir.display().to_string()));
    }
    let canon_root = std::fs::canonicalize(model_dir)?;
    let extra = is_local_vlm_gguf_purpose(&entry.purpose).then_some(entry.hf_repo.as_str());
    let mut found = Vec::new();
    for cand in candidate_entry_dirs(model_dir, &entry.id, &dir_name, extra) {
        let cmeta = match std::fs::symlink_metadata(&cand) {
            Ok(m) => m,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(e.into()),
        };
        if cmeta.file_type().is_symlink() {
            return Err(ModelHubError::PathEscape(cand.display().to_string()));
        }
        if !cmeta.is_dir() {
            return Err(ModelHubError::PathEscape(cand.display().to_string()));
        }
        let canon = std::fs::canonicalize(&cand)?;
        if !canon.starts_with(&canon_root) || canon == canon_root {
            return Err(ModelHubError::PathEscape(cand.display().to_string()));
        }
        let bytes = scan_dir_safe_for_delete(&cand, &canon_root)?;
        found.push((canon, bytes));
    }
    Ok(found)
}

fn scan_dir_safe_for_delete(dir: &Path, canon_root: &Path) -> Result<u64, ModelHubError> {
    let mut total_bytes: u64 = 0;
    let mut stack = vec![dir.to_path_buf()];
    while let Some(cur) = stack.pop() {
        for ent in std::fs::read_dir(&cur)? {
            let ent = ent?;
            let path = ent.path();
            let meta = std::fs::symlink_metadata(&path)?;
            if meta.file_type().is_symlink() {
                return Err(ModelHubError::PathEscape(path.display().to_string()));
            }
            let canon = std::fs::canonicalize(&path)?;
            if !canon.starts_with(canon_root) || canon == canon_root {
                return Err(ModelHubError::PathEscape(path.display().to_string()));
            }
            if meta.is_dir() {
                stack.push(path);
            } else if meta.is_file() {
                total_bytes = total_bytes.saturating_add(meta.len());
            }
        }
    }
    Ok(total_bytes)
}

fn compute_dir_size_in_root(model_dir: &Path, entry: &ModelEntry) -> Option<u64> {
    if !is_real_dir(model_dir) {
        return None;
    }
    let canon_root = std::fs::canonicalize(model_dir).ok()?;
    let dir_name = safe_model_dir_name(&entry.id).ok()?;
    let extra = is_local_vlm_gguf_purpose(&entry.purpose).then_some(entry.hf_repo.as_str());
    let mut found_any = false;
    let mut total = 0_u64;
    for cand in candidate_entry_dirs(model_dir, &entry.id, &dir_name, extra) {
        if !is_real_dir(&cand) {
            continue;
        }
        let Ok(canon) = std::fs::canonicalize(&cand) else {
            continue;
        };
        if !canon.starts_with(&canon_root) || canon == canon_root {
            continue;
        }
        let Ok(walk) = walk_safe_tree(&cand, false) else {
            continue;
        };
        if walk.saw_symlink || walk.escaped {
            continue;
        }
        found_any = true;
        for (_, _, len) in walk.files {
            total = total.saturating_add(len);
        }
    }
    found_any.then_some(total)
}

fn is_forbidden_delete_root(canon_root: &Path) -> bool {
    let hf_hub = expand_user_path("~/.cache/huggingface/hub");
    if let Ok(canon_hf) = std::fs::canonicalize(&hf_hub) {
        if canon_root == canon_hf || canon_root.starts_with(&canon_hf) {
            return true;
        }
    } else if canon_root == hf_hub || canon_root.starts_with(&hf_hub) {
        return true;
    }
    let mineru_models = mineru_models_dir();
    if let Ok(canon_mineru) = std::fs::canonicalize(&mineru_models) {
        if canon_root == canon_mineru || canon_root.starts_with(&canon_mineru) {
            return true;
        }
    } else if canon_root == mineru_models || canon_root.starts_with(&mineru_models) {
        return true;
    }
    false
}

/// Strictly sandboxed deletion of a locally installed model inside `model_dir`.
///
/// Rejects symlinks, path traversal, root deletion, and never touches
/// `~/.cache/huggingface/hub` or `~/.mineru/models`. For MinerU packs, writes a
/// `.locks/<dir_name>.deleted` marker so pack sync will not resurrect deleted packs.
pub fn delete_installed_model(
    model_dir: &Path,
    model_id: &str,
) -> Result<DeleteModelOutcome, ModelHubError> {
    let _dir_name = safe_model_dir_name(model_id)?;
    let entry =
        find_model_entry(model_id).ok_or_else(|| ModelHubError::UnknownModel(model_id.into()))?;
    let root_meta = match std::fs::symlink_metadata(model_dir) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Err(ModelHubError::NotInstalled(entry.id));
        }
        Err(e) => return Err(e.into()),
    };
    if root_meta.file_type().is_symlink() || !root_meta.is_dir() {
        return Err(ModelHubError::PathEscape(model_dir.display().to_string()));
    }
    let canon_root = std::fs::canonicalize(model_dir)?;
    if is_forbidden_delete_root(&canon_root) {
        return Err(ModelHubError::PathEscape(canon_root.display().to_string()));
    }
    let targets = existing_local_model_dirs(model_dir, &entry)?;
    if targets.is_empty() {
        return Err(ModelHubError::NotInstalled(entry.id));
    }

    let mut removed_paths = Vec::with_capacity(targets.len());
    let mut freed_bytes: u64 = 0;
    for (canon, bytes) in targets {
        if !canon.starts_with(&canon_root) || canon == canon_root {
            return Err(ModelHubError::PathEscape(canon.display().to_string()));
        }
        std::fs::remove_dir_all(&canon)?;
        removed_paths.push(canon.display().to_string());
        freed_bytes = freed_bytes.saturating_add(bytes);
    }

    if is_mineru_pack(&entry.id) {
        write_mineru_deleted_marker(model_dir, &entry.id)?;
    }

    Ok(DeleteModelOutcome {
        model_id: entry.id,
        removed_paths,
        freed_bytes,
        external_copy_present: false,
    })
}

pub fn list_model_catalog_status(model_dir: &Path, source: ModelSource) -> Vec<ModelCatalogStatus> {
    list_model_catalog_status_with_mineru(model_dir, &mineru_models_dir(), source)
}

pub fn list_model_catalog_status_with_mineru(
    model_dir: &Path,
    mineru_models_dir: &Path,
    source: ModelSource,
) -> Vec<ModelCatalogStatus> {
    let env = mirror_env_vars(source);
    model_registry()
        .into_iter()
        .map(|entry| {
            let local_installed = is_model_installed(model_dir, &entry);
            let external_installed =
                is_mineru_pack(&entry.id) && is_model_installed(mineru_models_dir, &entry);
            let installed = local_installed || external_installed;
            let local_size = compute_dir_size_in_root(model_dir, &entry);
            let deletable = local_size.is_some();
            let installed_size_bytes = local_size.or_else(|| {
                external_installed
                    .then(|| compute_dir_size_in_root(mineru_models_dir, &entry))
                    .flatten()
            });
            let (downloadable, local_inference_support, mut unsupported_reason, provider_ids) =
                model_capability_meta(&entry.id);
            if installed && !deletable && external_installed && unsupported_reason.is_none() {
                unsupported_reason = Some(
                    "当前模型位于外部 ~/.mineru/models，Folio 不会修改或删除外部目录，如需清理请手动处理。".into(),
                );
            }
            let sample = entry
                .default_files
                .first()
                .map_or("config.json", |f| f.filename.as_str());
            ModelCatalogStatus {
                resolved_sample_url: downloadable
                    .then(|| resolve_download_url(&entry, sample, source).ok())
                    .flatten(),
                local_path: model_dir
                    .join(entry.id.replace('/', "--"))
                    .display()
                    .to_string(),
                installed,
                entry,
                mirror_env: env.clone(),
                downloadable,
                local_inference_support,
                unsupported_reason,
                provider_ids,
                deletable,
                installed_size_bytes,
            }
        })
        .collect()
}

pub async fn download_verified_file(
    http: &HttpClient,
    source: ModelSource,
    url: &str,
    target_path: &Path,
    expected_size: Option<u64>,
    expected_sha256: Option<&str>,
    cancel: CancellationToken,
) -> Result<DownloadOutcome, ModelHubError> {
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
        |_, _| {},
    )
    .await
}

#[allow(clippy::too_many_arguments)]
pub async fn download_verified_file_with_progress<F: FnMut(u64, Option<u64>)>(
    http: &HttpClient,
    source: ModelSource,
    url: &str,
    target_path: &Path,
    expected_size: Option<u64>,
    expected_sha256: Option<&str>,
    cancel: CancellationToken,
    on_progress: F,
) -> Result<DownloadOutcome, ModelHubError> {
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

#[allow(clippy::too_many_arguments)]
async fn download_verified_file_inner<F: FnMut(u64, Option<u64>)>(
    http: &HttpClient,
    source: ModelSource,
    url: &str,
    target_path: &Path,
    expected_size: Option<u64>,
    expected_sha256: Option<&str>,
    cancel: CancellationToken,
    io_timeout: Duration,
    retry_base: Duration,
    mut on_progress: F,
) -> Result<DownloadOutcome, ModelHubError> {
    if source == ModelSource::Local {
        return Err(ModelHubError::LocalModeRefusesRemote {
            model_id: target_path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("unknown")
                .into(),
        });
    }
    if let Some(name) = target_path
        .file_name()
        .and_then(|n| n.to_str())
        .filter(|n| !is_safe_gguf_quant(n))
    {
        return Err(ModelHubError::UnsafeQuantization(name.into()));
    }
    http.parse_and_check(url)?;
    let target_label = target_path.display().to_string();
    reject_if_symlink(target_path, &target_label)?;
    let legacy = legacy_part_path_for(target_path);
    reject_if_symlink(&legacy, &legacy.display().to_string())?;
    if let Some(parent) = target_path.parent().filter(|p| !p.as_os_str().is_empty()) {
        tokio::fs::create_dir_all(parent).await?;
    }

    let mut attempt = 0_usize;
    loop {
        if cancel.is_cancelled() {
            return Err(ModelHubError::Canceled);
        }
        http.parse_and_check(url)?;
        let res = download_once(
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
        let transient = |e: &ModelHubError| {
            matches!(
                e,
                ModelHubError::Timeout { .. }
                    | ModelHubError::Stream(_)
                    | ModelHubError::Http(HttpError::Request(_))
            ) || matches!(e, ModelHubError::HttpStatus { status, .. } if *status == 429 || (500..=599).contains(status))
        };
        match res {
            Ok(ok) => return Ok(ok),
            Err(e) if attempt < MAX_DOWNLOAD_RETRIES && transient(&e) => {
                let delay = retry_base.saturating_mul(1_u32 << attempt);
                attempt += 1;
                tokio::select! {
                    _ = cancel.cancelled() => return Err(ModelHubError::Canceled),
                    _ = tokio::time::sleep(delay) => {}
                }
            }
            Err(e) => return Err(e),
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn download_once<F: FnMut(u64, Option<u64>)>(
    http: &HttpClient,
    url: &str,
    target_path: &Path,
    target_label: &str,
    expected_size: Option<u64>,
    expected_sha256: Option<&str>,
    cancel: &CancellationToken,
    io_timeout: Duration,
    on_progress: &mut F,
) -> Result<DownloadOutcome, ModelHubError> {
    let to_err = || ModelHubError::Timeout {
        url: url.into(),
        seconds: io_timeout.as_secs().max(1),
    };
    let resp = tokio::select! {
        _ = cancel.cancelled() => return Err(ModelHubError::Canceled),
        r = tokio::time::timeout(io_timeout, http.get(url)) => r.map_err(|_| to_err())??,
    };
    if !resp.status().is_success() {
        return Err(ModelHubError::HttpStatus {
            status: resp.status().as_u16(),
            url: url.into(),
        });
    }
    let part = unique_part_path(target_path);
    let file = tokio::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&part)
        .await?;

    let stream_res = async {
        let hint = expected_size.or_else(|| resp.content_length());
        let (mut writer, mut hasher, mut total, mut stream) = (
            BufWriter::with_capacity(DOWNLOAD_WRITE_BUFFER_BYTES, file),
            Sha256::new(),
            0_u64,
            resp.bytes_stream(),
        );
        on_progress(0, hint);
        loop {
            tokio::select! {
                _ = cancel.cancelled() => return Err(ModelHubError::Canceled),
                next = tokio::time::timeout(io_timeout, stream.next()) => match next {
                    Ok(Some(Ok(chunk))) => {
                        writer.write_all(&chunk).await?;
                        hasher.update(&chunk);
                        total = total.saturating_add(chunk.len() as u64);
                        on_progress(total, hint);
                    }
                    Ok(Some(Err(e))) => return Err(e.into()),
                    Ok(None) => break,
                    Err(_) => return Err(to_err()),
                }
            }
        }
        writer.flush().await?;
        let f = writer.into_inner();
        f.sync_all().await?;
        drop(f);
        if let Some(exp) = expected_size.filter(|&e| total != e) {
            return Err(ModelHubError::SizeMismatch {
                expected: exp,
                actual: total,
            });
        }
        let digest = hex::encode(hasher.finalize());
        if let Some(exp) = expected_sha256
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|e| *e != digest)
        {
            return Err(ModelHubError::ChecksumMismatch {
                expected: exp,
                actual: digest,
            });
        }
        Ok((total, digest))
    }
    .await;

    match stream_res {
        Ok((bytes_written, sha256)) => {
            if let Err(e) = reject_if_symlink(target_path, target_label)
                .and_then(|()| Ok(std::fs::rename(&part, target_path)?))
            {
                let _ = tokio::fs::remove_file(&part).await;
                return Err(e);
            }
            Ok(DownloadOutcome {
                target_path: target_path.to_path_buf(),
                bytes_written,
                sha256,
            })
        }
        Err(e) => {
            let _ = tokio::fs::remove_file(&part).await;
            Err(e)
        }
    }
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
        assert_eq!(model_registry().len(), 10);
        let torch = find_model_entry("MinerU-4.5_models_torch").unwrap();
        assert_eq!(torch.file_count, Some(15));
        assert_eq!(torch.total_size_bytes, Some(411_642_191));
        assert_eq!(torch.default_files.len(), 15);
        assert_eq!(
            torch
                .default_files
                .iter()
                .map(|f| f.size_bytes.unwrap())
                .sum::<u64>(),
            411_642_191
        );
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
        assert_eq!(resolve_download_url(&torch, "config.json", ModelSource::Modelscope).unwrap(), "https://modelscope.cn/models/OpenDataLab/MinerU-4.5_models_torch/resolve/master/config.json");
        assert!(matches!(
            resolve_download_url(&torch, "config.json", ModelSource::Local),
            Err(ModelHubError::LocalModeRefusesRemote { .. })
        ));

        assert_eq!(
            find_model_entry("MinerU-4.5_models_onnx")
                .unwrap()
                .total_size_bytes,
            Some(433_220_824)
        );

        let ovis = find_model_entry("OvisOCR3-GGUF").unwrap();
        assert_eq!(ovis.purpose, "ocr_vlm_ovis");
        assert_eq!(ovis.hf_repo, "prithivMLmods/ATH-MaaS-OvisOCR3-GGUF");
        assert_eq!(
            ovis.modelscope_repo.as_deref(),
            Some("prithivMLmods/ATH-MaaS-OvisOCR3-GGUF")
        );
        assert_eq!(ovis.file_count, Some(2));
        assert_eq!(ovis.total_size_bytes, Some(736_644_000));
        assert_eq!(
            ovis.default_files
                .iter()
                .map(|f| f.size_bytes.unwrap())
                .sum::<u64>(),
            736_644_000
        );
        assert_eq!(resolve_download_url(&ovis, "OvisOCR3.Q4_K_M.gguf", ModelSource::Huggingface).unwrap(), "https://huggingface.co/prithivMLmods/ATH-MaaS-OvisOCR3-GGUF/resolve/main/OvisOCR3.Q4_K_M.gguf");
        assert_eq!(resolve_download_url(&ovis, "OvisOCR3.Q4_K_M.gguf", ModelSource::HfMirror).unwrap(), "https://hf-mirror.com/prithivMLmods/ATH-MaaS-OvisOCR3-GGUF/resolve/main/OvisOCR3.Q4_K_M.gguf");
        assert_eq!(resolve_download_url(&ovis, "OvisOCR3.Q4_K_M.gguf", ModelSource::Modelscope).unwrap(), "https://modelscope.cn/models/prithivMLmods/ATH-MaaS-OvisOCR3-GGUF/resolve/master/OvisOCR3.Q4_K_M.gguf");
        assert!(loose_series_match(
            "OvisOCR3-GGUF",
            "prithivMLmods/ATH-MaaS-OvisOCR3-GGUF"
        ));

        let gemma = find_model_entry("google/embeddinggemma-2").unwrap();
        assert!(gemma.modelscope_repo.is_none());
        assert!(matches!(
            resolve_download_url(&gemma, "config.json", ModelSource::Modelscope),
            Err(ModelHubError::ModelScopeUnavailable { .. })
        ));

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
        assert_eq!(resolve_download_url(&hymt, "Hy-MT3-1.8B-Q8_0.gguf", ModelSource::Modelscope).unwrap(), "https://modelscope.cn/models/Tencent-Hunyuan/Hy-MT3-1.8B-GGUF/resolve/master/Hy-MT3-1.8B-Q8_0.gguf");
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
        assert!(loose_series_match(
            "OvisOCR3-GGUF",
            "prithivMLmods/ATH-MaaS-OvisOCR3-GGUF"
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
        assert_eq!(
            mirror_env_vars(ModelSource::Local),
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
        let no_parts = |f: &Path| {
            assert!(std::fs::read_dir(f)
                .unwrap()
                .filter_map(|e| e.ok())
                .all(|e| !e.file_name().to_string_lossy().ends_with(".part")))
        };

        let out = download_verified_file(
            &http,
            ModelSource::Huggingface,
            &serve_bytes_once(body).await,
            &dir.join("ok.gguf"),
            Some(body.len() as u64),
            Some(&expected_sha),
            CancellationToken::new(),
        )
        .await
        .unwrap();
        assert_eq!(out.bytes_written, body.len() as u64);
        assert_eq!(out.sha256, expected_sha);
        no_parts(&dir);

        assert!(matches!(
            download_verified_file(
                &http,
                ModelSource::Huggingface,
                &serve_bytes_once(body).await,
                &dir.join("bad_sha.gguf"),
                Some(body.len() as u64),
                Some(&"0".repeat(64)),
                CancellationToken::new()
            )
            .await,
            Err(ModelHubError::ChecksumMismatch { .. })
        ));
        assert!(!dir.join("bad_sha.gguf").exists());
        no_parts(&dir);

        assert!(matches!(
            download_verified_file(
                &http,
                ModelSource::Huggingface,
                &serve_bytes_once(body).await,
                &dir.join("bad_sz.gguf"),
                Some(body.len() as u64 + 10),
                None,
                CancellationToken::new()
            )
            .await,
            Err(ModelHubError::SizeMismatch { .. })
        ));
        assert!(!dir.join("bad_sz.gguf").exists());
        no_parts(&dir);

        assert!(matches!(
            download_verified_file(
                &http,
                ModelSource::Local,
                "https://huggingface.co/opendatalab/MinerU-4.5_models_torch/resolve/main/a.bin",
                &dir.join("local.bin"),
                None,
                None,
                CancellationToken::new()
            )
            .await,
            Err(ModelHubError::LocalModeRefusesRemote { .. })
        ));
        let locked = HttpClient::new(Arc::new(AtomicBool::new(true))).unwrap();
        assert!(matches!(
            download_verified_file(
                &locked,
                ModelSource::HfMirror,
                "https://hf-mirror.com/opendatalab/MinerU-4.5_models_torch/resolve/main/a.bin",
                &dir.join("blocked.bin"),
                None,
                None,
                CancellationToken::new()
            )
            .await,
            Err(ModelHubError::Http(HttpError::BlockedByOfflineLock { .. }))
        ));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn model_filename_and_id_validators_block_traversal_and_escape() {
        let torch = find_model_entry("MinerU-4.5_models_torch").unwrap();
        for bad in [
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
        ] {
            assert!(
                validate_model_filename(bad).is_err()
                    && resolve_download_url(&torch, bad, ModelSource::Huggingface).is_err()
            );
        }
        assert!(
            validate_model_filename("model.gguf").is_ok()
                && validate_model_filename("onnx/model.onnx").is_ok()
        );
        for bad_id in ["", ".", "..", "/abs", "a/../b", "a\\b", "a\0b", "a:b", "a/"] {
            assert!(safe_model_dir_name(bad_id).is_err());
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
            std::os::unix::fs::symlink(&outside, root.join("google--embeddinggemma-2")).unwrap();
            assert!(matches!(
                resolve_model_target_path(&root, "google/embeddinggemma-2", "ok.gguf"),
                Err(ModelHubError::PathEscape(_))
            ));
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
        let (root, outside) = (base.join("models"), base.join("outside"));
        let entry_dir = root.join("google--embeddinggemma-2");
        std::fs::create_dir_all(&entry_dir).unwrap();
        std::fs::create_dir_all(&outside).unwrap();

        let (dangling_target, outside_missing) = (
            entry_dir.join("dangling.gguf"),
            outside.join("missing.gguf"),
        );
        std::os::unix::fs::symlink(&outside_missing, &dangling_target).unwrap();
        assert!(matches!(
            resolve_model_target_path(&root, "google/embeddinggemma-2", "dangling.gguf"),
            Err(ModelHubError::PathEscape(_))
        ));

        std::os::unix::fs::symlink(outside.join("missing_dir"), entry_dir.join("sub")).unwrap();
        assert!(matches!(
            resolve_model_target_path(&root, "google/embeddinggemma-2", "sub/model.gguf"),
            Err(ModelHubError::PathEscape(_))
        ));

        let (target_ok, outside_victim) = (entry_dir.join("ok.gguf"), outside.join("victim.txt"));
        std::os::unix::fs::symlink(&outside_victim, entry_dir.join("ok.gguf.part")).unwrap();
        assert!(matches!(
            resolve_model_target_path(&root, "google/embeddinggemma-2", "ok.gguf"),
            Err(ModelHubError::PathEscape(_))
        ));

        let http = HttpClient::new(Arc::new(AtomicBool::new(false))).unwrap();
        assert!(matches!(
            download_verified_file(
                &http,
                ModelSource::Huggingface,
                "http://127.0.0.1:9/model.bin",
                &target_ok,
                None,
                None,
                CancellationToken::new()
            )
            .await,
            Err(ModelHubError::PathEscape(_))
        ));
        assert!(!outside_victim.exists() && std::fs::symlink_metadata(&target_ok).is_err());
        assert!(matches!(
            download_verified_file(
                &http,
                ModelSource::Huggingface,
                "http://127.0.0.1:9/model.bin",
                &dangling_target,
                None,
                None,
                CancellationToken::new()
            )
            .await,
            Err(ModelHubError::PathEscape(_))
        ));
        assert!(!outside_missing.exists());

        let clean = entry_dir.join("clean.gguf");
        let payload = b"HELLO_MODEL_PAYLOAD";
        let out = download_verified_file(
            &http,
            ModelSource::Huggingface,
            &serve_bytes_once(payload).await,
            &clean,
            Some(payload.len() as u64),
            None,
            CancellationToken::new(),
        )
        .await
        .unwrap();
        assert_eq!(out.bytes_written, payload.len() as u64);
        assert!(!std::fs::symlink_metadata(&clean)
            .unwrap()
            .file_type()
            .is_symlink());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn is_safe_gguf_quant_blocks_stq_variants_without_false_positive_on_12bit() {
        for n in [
            "Hy-MT2-1.8B-1.25Bit.gguf",
            "OvisOCR3.1.25Bit.gguf",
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
        ] {
            assert!(!is_safe_gguf_quant(n));
        }
        for n in [
            "Model-12Bit.gguf",
            "Model-32bit.gguf",
            "Hy-MT3-1.8B-Q8_0.gguf",
            "Hy-MT3-1.8B-Q4_K_M.gguf",
            "MinerU2.5-Pro-2605-1.2B-Q8_0.gguf",
            "GLM-OCR-Q8_0.gguf",
            "OvisOCR3.Q4_K_M.gguf",
        ] {
            assert!(is_safe_gguf_quant(n));
        }
    }

    #[test]
    fn mineru_onnx_pins_match_verified_total_and_is_model_installed_rejects_stubs() {
        let onnx = find_model_entry("MinerU-4.5_models_onnx").unwrap();
        assert_eq!(onnx.default_files.len(), 15);
        assert_eq!(
            onnx.default_files
                .iter()
                .map(|f| f.size_bytes.unwrap())
                .sum::<u64>(),
            433_220_824
        );
        assert!(onnx
            .default_files
            .iter()
            .all(|f| f.sha256.as_ref().is_some_and(|h| h.len() == 64)));

        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/test_tmp")
            .join(format!("mhub_inst_{}", uuid::Uuid::new_v4()));
        let emb = find_model_entry("google/embeddinggemma-2").unwrap();
        let emb_dir = root.join(emb.id.replace('/', "--"));
        std::fs::create_dir_all(emb_dir.join("empty_subdir")).unwrap();
        assert!(!is_model_installed(&root, &emb));
        std::fs::write(emb_dir.join("tiny.bin"), b"stub").unwrap();
        assert!(!is_model_installed(&root, &emb));
        std::fs::write(emb_dir.join("weights.part"), vec![0u8; 4096]).unwrap();
        assert!(!is_model_installed(&root, &emb));
        std::fs::write(emb_dir.join("config.json"), vec![b'a'; 2048]).unwrap();
        assert!(is_model_installed(&root, &emb));

        let ovis = find_model_entry("OvisOCR3-GGUF").unwrap();
        assert!(!is_model_installed(&root, &ovis));
        let (ovis_cat, ovis_repo) = (
            root.join("OvisOCR3-GGUF"),
            root.join("prithivMLmods--ATH-MaaS-OvisOCR3-GGUF"),
        );
        std::fs::create_dir_all(&ovis_cat).unwrap();
        std::fs::create_dir_all(&ovis_repo).unwrap();
        let make_gguf_buf = |len: usize| {
            let mut b = vec![0u8; len];
            b[..4].copy_from_slice(b"GGUF");
            b
        };
        let mmproj_spec = &ovis.default_files[1];
        let q4_spec = &ovis.default_files[0];

        // Truncated default mmproj + truncated default Q4_K_M MUST be rejected!
        std::fs::write(ovis_cat.join(&mmproj_spec.filename), make_gguf_buf(2048)).unwrap();
        std::fs::write(ovis_cat.join(&q4_spec.filename), make_gguf_buf(2048)).unwrap();
        assert!(
            !is_model_installed(&root, &ovis),
            "truncated default files must not pass install check"
        );
        assert!(matches!(
            resolve_installed_model_dir(&root, &root, &ovis.id),
            Err(ModelHubError::NotInstalled(_))
        ));

        // Exact pinned size for mmproj + non-GGUF-magic Q8_0 variant MUST still fail!
        std::fs::remove_file(ovis_cat.join(&q4_spec.filename)).unwrap();
        std::fs::File::create(ovis_cat.join(&mmproj_spec.filename))
            .unwrap()
            .set_len(mmproj_spec.size_bytes.unwrap())
            .unwrap();
        std::fs::write(ovis_repo.join("OvisOCR3.Q8_0.gguf"), vec![2u8; 2048]).unwrap();
        assert!(
            !is_model_installed(&root, &ovis),
            "variant gguf without GGUF magic header must be rejected"
        );

        // Unsafe STQ variant with GGUF magic must also be rejected!
        std::fs::remove_file(ovis_repo.join("OvisOCR3.Q8_0.gguf")).unwrap();
        std::fs::write(ovis_repo.join("OvisOCR3.1.25Bit.gguf"), make_gguf_buf(2048)).unwrap();
        assert!(!is_model_installed(&root, &ovis));
        std::fs::remove_file(ovis_repo.join("OvisOCR3.1.25Bit.gguf")).unwrap();

        // Valid GGUF-magic Q8_0 in repo dir + exact pinned mmproj in catalog dir -> BOTH
        // is_model_installed AND resolve_installed_model_dir must agree and succeed!
        std::fs::write(ovis_repo.join("OvisOCR3.Q8_0.gguf"), make_gguf_buf(2048)).unwrap();
        assert!(is_model_installed(&root, &ovis));
        let revealed = resolve_installed_model_dir(&root, &root, &ovis.id).unwrap();
        assert_eq!(revealed, std::fs::canonicalize(&ovis_repo).unwrap());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn mineru_pack_sync_and_catalog_see_existing_mineru_models() {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/test_tmp")
            .join(format!("mhub_sync_{}", uuid::Uuid::new_v4()));
        let (mineru_models, folio_models) = (root.join("mineru-models"), root.join("folio-models"));
        let torch = find_model_entry("MinerU-4.5_models_torch").unwrap();
        for file in &torch.default_files {
            let path = mineru_models.join(&torch.id).join(&file.filename);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, vec![b'y'; file.size_bytes.unwrap() as usize]).unwrap();
        }
        assert!(
            is_model_installed(&mineru_models, &torch)
                && !is_model_installed(&folio_models, &torch)
        );
        assert!(
            list_model_catalog_status_with_mineru(
                &folio_models,
                &mineru_models,
                ModelSource::Huggingface
            )
            .iter()
            .find(|i| i.entry.id == torch.id)
            .unwrap()
            .installed
        );
        sync_mineru_packs(&mineru_models, &folio_models).unwrap();
        assert!(
            is_model_installed(&folio_models, &torch)
                && !folio_models
                    .join(&torch.id)
                    .join(MINERU_COMPLETE_MARKER)
                    .exists()
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn ensure_mineru_complete_writes_v1_manifest_for_complete_gguf_and_mlx_and_refuses_partial() {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/test_tmp")
            .join(format!("mhub_complete_{}", uuid::Uuid::new_v4()));
        let folio_models = root.join("folio-models");
        let gguf = find_model_entry("MinerU2.5-Pro-2605-1.2B-GGUF").unwrap();
        let gguf_dir = folio_models.join(&gguf.id);
        std::fs::create_dir_all(&gguf_dir).unwrap();
        let (m, p) = (&gguf.default_files[0], &gguf.default_files[1]);
        let (mp, pp, marker) = (
            gguf_dir.join(&m.filename),
            gguf_dir.join(&p.filename),
            gguf_dir.join(MINERU_COMPLETE_MARKER),
        );

        std::fs::File::create(&mp)
            .unwrap()
            .set_len(m.size_bytes.unwrap())
            .unwrap();
        ensure_mineru_complete_manifests(&folio_models).unwrap();
        assert!(!marker.exists());
        let f2 = std::fs::File::create(&pp).unwrap();
        f2.set_len(1024).unwrap();
        ensure_mineru_complete_manifests(&folio_models).unwrap();
        assert!(!marker.exists());
        f2.set_len(p.size_bytes.unwrap()).unwrap();
        let part = gguf_dir.join("downloading.gguf.part");
        std::fs::write(&part, b"partial").unwrap();
        ensure_mineru_complete_manifests(&folio_models).unwrap();
        assert!(!marker.exists());
        std::fs::remove_file(&part).unwrap();

        sync_mineru_packs(&root.join("nonexistent-mineru"), &folio_models).unwrap();
        let parsed: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&marker).unwrap()).unwrap();
        assert_eq!(parsed["version"], 1);
        assert_eq!(
            parsed["files"][&m.filename],
            serde_json::json!(m.size_bytes.unwrap())
        );
        assert!(!ensure_mineru_complete_manifest_for_entry(&folio_models, &gguf).unwrap());
        std::fs::write(&marker, b"").unwrap();
        assert!(ensure_mineru_complete_manifest_for_entry(&folio_models, &gguf).unwrap());

        let mlx = find_model_entry("MinerU2.5-Pro-2605-1.2B").unwrap();
        let mlx_dir = folio_models.join(&mlx.id);
        std::fs::create_dir_all(&mlx_dir).unwrap();
        std::fs::write(mlx_dir.join("config.json"), b"{\"model_type\":\"vlm\"}").unwrap();
        std::fs::write(
            mlx_dir.join("model.safetensors.index.json"),
            br#"{"weight_map":{"a":"shard-1.safetensors","b":"shard-2.safetensors"}}"#,
        )
        .unwrap();
        std::fs::write(mlx_dir.join("shard-1.safetensors"), vec![1u8; 64]).unwrap();
        ensure_mineru_complete_manifests(&folio_models).unwrap();
        assert!(!mlx_dir.join(MINERU_COMPLETE_MARKER).exists());
        std::fs::write(mlx_dir.join("shard-2.safetensors"), vec![2u8; 128]).unwrap();
        ensure_mineru_complete_manifests(&folio_models).unwrap();
        assert!(is_model_installed(&folio_models, &mlx));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn mineru_complete_anti_forgery_and_symlink_escape_guards() {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/test_tmp")
            .join(format!("mhub_forgery_{}", uuid::Uuid::new_v4()));
        let (models, outside) = (root.join("models"), root.join("outside"));
        std::fs::create_dir_all(&models).unwrap();
        std::fs::create_dir_all(&outside).unwrap();

        let gguf = find_model_entry("MinerU2.5-Pro-2605-1.2B-GGUF").unwrap();
        let gguf_dir = models.join(&gguf.id);
        std::fs::create_dir_all(&gguf_dir).unwrap();
        let marker = gguf_dir.join(MINERU_COMPLETE_MARKER);
        for bad in [b"{not-valid-json".as_slice(), b""] {
            std::fs::write(&marker, bad).unwrap();
            assert!(!is_model_installed(&models, &gguf));
            ensure_mineru_complete_manifests(&models).unwrap();
            assert!(std::fs::symlink_metadata(&marker).is_err());
        }
        std::os::unix::fs::symlink("/etc/hosts", &marker).unwrap();
        assert!(!is_model_installed(&models, &gguf));
        ensure_mineru_complete_manifests(&models).unwrap();
        assert!(std::fs::symlink_metadata(&marker).is_err());

        let (m, p) = (&gguf.default_files[0], &gguf.default_files[1]);
        let (mp, pp) = (gguf_dir.join(&m.filename), gguf_dir.join(&p.filename));
        std::fs::File::create(&mp)
            .unwrap()
            .set_len(m.size_bytes.unwrap())
            .unwrap();
        std::fs::File::create(&pp)
            .unwrap()
            .set_len(p.size_bytes.unwrap())
            .unwrap();
        ensure_mineru_complete_manifests(&models).unwrap();
        assert!(is_model_installed(&models, &gguf));
        std::fs::File::create(&pp).unwrap().set_len(4096).unwrap();
        assert!(!is_model_installed(&models, &gguf));
        ensure_mineru_complete_manifests(&models).unwrap();
        assert!(std::fs::symlink_metadata(&marker).is_err());

        let out_w = outside.join("fake_mmproj.gguf");
        std::fs::File::create(&out_w)
            .unwrap()
            .set_len(p.size_bytes.unwrap())
            .unwrap();
        std::fs::remove_file(&pp).unwrap();
        std::os::unix::fs::symlink(&out_w, &pp).unwrap();
        assert!(!is_model_installed(&models, &gguf));

        let mlx = find_model_entry("MinerU2.5-Pro-2605-1.2B").unwrap();
        let mlx_dir = models.join(&mlx.id);
        std::fs::create_dir_all(&mlx_dir).unwrap();
        let mlx_marker = mlx_dir.join(MINERU_COMPLETE_MARKER);
        std::fs::write(mlx_dir.join("model.safetensors"), vec![1u8; 64]).unwrap();
        std::fs::write(mlx_dir.join("config.json"), b"not json at all").unwrap();
        std::fs::write(
            &mlx_marker,
            r#"{"version":1,"files":{"config.json":15,"model.safetensors":64}}"#,
        )
        .unwrap();
        assert!(!is_model_installed(&models, &mlx));
        ensure_mineru_complete_manifests(&models).unwrap();
        assert!(std::fs::symlink_metadata(&mlx_marker).is_err());
        std::fs::write(mlx_dir.join("config.json"), b"[1, 2, 3]").unwrap();
        assert!(!is_model_installed(&models, &mlx));
        std::fs::write(mlx_dir.join("config.json"), br#"{"model_type":"vlm"}"#).unwrap();
        std::fs::remove_file(mlx_dir.join("model.safetensors")).unwrap();
        let out_mlx = outside.join("escaped.safetensors");
        std::fs::write(&out_mlx, vec![9u8; 64]).unwrap();
        std::os::unix::fs::symlink(&out_mlx, mlx_dir.join("model.safetensors")).unwrap();
        std::fs::write(
            &mlx_marker,
            r#"{"version":1,"files":{"config.json":20,"model.safetensors":64}}"#,
        )
        .unwrap();
        assert!(!is_model_installed(&models, &mlx));
        std::fs::remove_file(mlx_dir.join("model.safetensors")).unwrap();
        std::fs::write(mlx_dir.join("model.safetensors"), vec![9u8; 64]).unwrap();
        std::fs::remove_file(&mlx_marker).unwrap();
        std::os::unix::fs::symlink("/etc/hosts", &mlx_marker).unwrap();
        assert!(!is_model_installed(&models, &mlx));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn default_and_legacy_model_dirs_and_multi_source_sync_respect_isolation() {
        assert!(default_folio_model_dir()
            .ends_with("Library/Application Support/com.folio-mac.app/models"));
        assert!(legacy_folio_model_dir().ends_with("Library/Application Support/Folio/models"));
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/test_tmp")
            .join(format!("mhub_multisrc_{}", uuid::Uuid::new_v4()));
        let (mineru_src, legacy_src, dest) = (
            root.join("mineru-models"),
            root.join("legacy-folio-models"),
            root.join("com-folio-models"),
        );
        let gguf = find_model_entry("MinerU2.5-Pro-2605-1.2B-GGUF").unwrap();
        let gdir = legacy_src.join(&gguf.id);
        std::fs::create_dir_all(&gdir).unwrap();
        for s in &gguf.default_files {
            std::fs::File::create(gdir.join(&s.filename))
                .unwrap()
                .set_len(s.size_bytes.unwrap())
                .unwrap();
        }
        sync_mineru_packs(&mineru_src, &dest).unwrap();
        assert!(!is_model_installed(&dest, &gguf));
        sync_mineru_packs_from_sources(&[mineru_src.as_path(), legacy_src.as_path()], &dest)
            .unwrap();
        assert!(
            is_model_installed(&dest, &gguf)
                && dest.join(&gguf.id).join(MINERU_COMPLETE_MARKER).is_file()
        );
        let ms = &gguf.default_files[0];
        assert!(is_model_file_ready(
            &dest,
            &mineru_src,
            &gguf.id,
            &ms.filename,
            ms.size_bytes
        ));
        assert!(!is_model_file_ready(
            &dest,
            &mineru_src,
            &gguf.id,
            &ms.filename,
            Some(ms.size_bytes.unwrap() + 1)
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
        let (file, payload) = (root.join("weights.gguf"), b"gguf-binary-sample-content");
        std::fs::write(&file, payload).unwrap();
        let digest = hex::encode(Sha256::digest(payload));
        let fast =
            existing_download_outcome_checked(&file, Some(payload.len() as u64), None).unwrap();
        assert_eq!(fast.bytes_written, payload.len() as u64);
        assert!(fast.sha256.is_empty());
        assert!(existing_download_outcome_checked(&file, Some(999), None).is_none());
        assert_eq!(
            existing_download_outcome_checked(&file, Some(payload.len() as u64), Some(&digest))
                .unwrap()
                .sha256,
            digest
        );
        assert!(existing_download_outcome_checked(
            &file,
            Some(payload.len() as u64),
            Some(&"0".repeat(64))
        )
        .is_none());
        assert!(existing_download_outcome_checked(&file, None, None).is_none());
        let big = root.join("large_unpinned.gguf");
        std::fs::write(&big, vec![b'z'; 2048]).unwrap();
        assert_eq!(
            existing_download_outcome_checked(&big, None, None)
                .unwrap()
                .bytes_written,
            2048
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn download_with_progress_retries_transient_503_and_enforces_local_timeout() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/test_tmp")
            .join(format!("mhub_retry_{}", uuid::Uuid::new_v4()));
        let http = HttpClient::new(Arc::new(AtomicBool::new(false))).unwrap();

        let (payload, listener) = (
            b"retry-recovery-payload-0123456789",
            TcpListener::bind("127.0.0.1:0").await.unwrap(),
        );
        let (addr, expected_sha, hits) = (
            listener.local_addr().unwrap(),
            hex::encode(Sha256::digest(payload)),
            Arc::new(AtomicUsize::new(0)),
        );
        let hb = Arc::clone(&hits);
        tokio::spawn(async move {
            for a in 0..3 {
                let (mut s, _) = listener.accept().await.unwrap();
                hb.fetch_add(1, Ordering::SeqCst);
                let _ = s.read(&mut [0u8; 1024]).await;
                if a < 2 {
                    let _ = s.write_all(b"HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").await;
                } else {
                    let hdr = format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        payload.len()
                    );
                    s.write_all(hdr.as_bytes()).await.unwrap();
                    s.write_all(payload).await.unwrap();
                }
            }
        });
        let mut ev = Vec::new();
        let out = download_verified_file_inner(
            &http,
            ModelSource::Modelscope,
            &format!("http://{addr}/recovered.bin"),
            &dir.join("recovered.bin"),
            Some(payload.len() as u64),
            Some(&expected_sha),
            CancellationToken::new(),
            Duration::from_secs(2),
            Duration::from_millis(10),
            |d, t| ev.push((d, t)),
        )
        .await
        .unwrap();
        assert_eq!(hits.load(Ordering::SeqCst), 3);
        assert_eq!(out.sha256, expected_sha);
        assert_eq!(ev.first(), Some(&(0, Some(payload.len() as u64))));
        assert_eq!(
            ev.last(),
            Some(&(payload.len() as u64, Some(payload.len() as u64)))
        );

        let l404 = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let (a404, h404) = (l404.local_addr().unwrap(), Arc::new(AtomicUsize::new(0)));
        let h4b = Arc::clone(&h404);
        tokio::spawn(async move {
            while let Ok((mut s, _)) = l404.accept().await {
                h4b.fetch_add(1, Ordering::SeqCst);
                let _ = s.read(&mut [0u8; 1024]).await;
                let _ = s
                    .write_all(
                        b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                    )
                    .await;
            }
        });
        assert!(matches!(
            download_verified_file_inner(
                &http,
                ModelSource::Modelscope,
                &format!("http://{a404}/m.bin"),
                &dir.join("m.bin"),
                None,
                None,
                CancellationToken::new(),
                Duration::from_secs(2),
                Duration::from_millis(10),
                |_, _| {}
            )
            .await,
            Err(ModelHubError::HttpStatus { status: 404, .. })
        ));
        assert_eq!(h404.load(Ordering::SeqCst), 1);

        let lstall = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let astall = lstall.local_addr().unwrap();
        tokio::spawn(async move {
            while let Ok((mut s, _)) = lstall.accept().await {
                tokio::spawn(async move {
                    let _ = s.read(&mut [0u8; 1024]).await;
                    let _ = s
                        .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 1024\r\n\r\nabc")
                        .await;
                    tokio::time::sleep(Duration::from_secs(5)).await;
                });
            }
        });
        assert!(matches!(
            download_verified_file_inner(
                &http,
                ModelSource::Modelscope,
                &format!("http://{astall}/s.bin"),
                &dir.join("s.bin"),
                Some(1024),
                None,
                CancellationToken::new(),
                Duration::from_millis(80),
                Duration::from_millis(10),
                |_, _| {}
            )
            .await,
            Err(ModelHubError::Timeout { .. })
        ));

        let l429 = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let a429 = l429.local_addr().unwrap();
        tokio::spawn(async move {
            while let Ok((mut s, _)) = l429.accept().await {
                let _ = s.read(&mut [0u8; 1024]).await;
                let _ = s.write_all(b"HTTP/1.1 429 Too Many Requests\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").await;
            }
        });
        let cancel = CancellationToken::new();
        let ct = cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(60)).await;
            ct.cancel();
        });
        let started = std::time::Instant::now();
        assert!(matches!(
            download_verified_file_inner(
                &http,
                ModelSource::Modelscope,
                &format!("http://{a429}/r.bin"),
                &dir.join("r.bin"),
                None,
                None,
                cancel,
                Duration::from_secs(2),
                Duration::from_secs(5),
                |_, _| {}
            )
            .await,
            Err(ModelHubError::Canceled)
        ));
        assert!(started.elapsed() < Duration::from_secs(1));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn model_catalog_capability_metadata_matches_backend_providers_and_support() {
        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/test_tmp")
            .join(format!("mhub_caps_{}", uuid::Uuid::new_v4()));
        let empty_mineru = dir.join("mineru_models");
        std::fs::create_dir_all(&dir).unwrap();
        let catalog =
            list_model_catalog_status_with_mineru(&dir, &empty_mineru, ModelSource::Huggingface);
        let by_id = |id: &str| catalog.iter().find(|c| c.entry.id == id).unwrap();

        for id in [
            "MinerU-4.5_models_onnx",
            "MinerU-4.5_models_torch",
            "MinerU2.5-Pro-2605-1.2B-GGUF",
        ] {
            let item = by_id(id);
            assert!(item.downloadable, "{id}");
            assert_eq!(
                item.local_inference_support,
                LocalInferenceSupport::ManagedLocal
            );
            assert_eq!(item.provider_ids, vec!["mineru_local"]);
            assert!(item.unsupported_reason.is_none());
            assert!(!item.deletable);
            assert!(item.installed_size_bytes.is_none());
        }

        let ovis = by_id("OvisOCR3-GGUF");
        assert!(ovis.downloadable);
        assert_eq!(
            ovis.local_inference_support,
            LocalInferenceSupport::ManagedLocal
        );
        assert_eq!(ovis.provider_ids, vec!["ovis_ocr3"]);
        assert!(ovis.unsupported_reason.is_none());

        let hymt = by_id("tencent/Hy-MT3-1.8B-GGUF");
        assert!(hymt.downloadable);
        assert_eq!(
            hymt.local_inference_support,
            LocalInferenceSupport::ExternalRuntime
        );
        assert_eq!(hymt.provider_ids, vec!["llama_cpp"]);
        assert!(!hymt.provider_ids.iter().any(|p| p == "mlx_lm"));
        assert!(hymt
            .unsupported_reason
            .as_deref()
            .is_some_and(|r| r.contains("llama-server")));

        let glm = by_id("ggml-org/GLM-OCR-GGUF");
        assert!(!glm.downloadable);
        assert_eq!(
            glm.local_inference_support,
            LocalInferenceSupport::Unsupported
        );
        assert!(!glm.provider_ids.iter().any(|p| p == "mineru_local"));
        assert!(glm.unsupported_reason.is_some());

        let mlx = by_id("MinerU2.5-Pro-2605-1.2B");
        assert!(!mlx.downloadable);
        assert_eq!(
            mlx.local_inference_support,
            LocalInferenceSupport::Unsupported
        );
        assert_eq!(mlx.provider_ids, vec!["mlx_vlm"]);
        assert!(mlx.unsupported_reason.is_some());

        for id in ["google/embeddinggemma-2", "Qwen/Qwen3-Embedding-0.6B"] {
            let item = by_id(id);
            assert!(!item.downloadable, "{id}");
            assert_eq!(
                item.local_inference_support,
                LocalInferenceSupport::Unsupported
            );
            assert_eq!(item.provider_ids, vec!["omlx"], "{id}");
            assert!(item.unsupported_reason.is_some());
        }

        let reranker = by_id("Qwen/Qwen3-Reranker-0.6B");
        assert!(!reranker.downloadable);
        assert_eq!(
            reranker.local_inference_support,
            LocalInferenceSupport::Unsupported
        );
        assert_eq!(reranker.provider_ids, vec!["llama_cpp"]);
        assert!(reranker.unsupported_reason.is_some());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn delete_installed_model_enforces_sandbox_writes_deleted_marker_and_blocks_resurrection() {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/test_tmp")
            .join(format!("mhub_delete_{}", uuid::Uuid::new_v4()));
        let (model_dir, mineru_src, outside) = (
            root.join("models"),
            root.join("mineru_src"),
            root.join("outside"),
        );
        std::fs::create_dir_all(&model_dir).unwrap();
        std::fs::create_dir_all(&mineru_src).unwrap();
        std::fs::create_dir_all(&outside).unwrap();

        // Unknown / traversal IDs rejected.
        assert!(matches!(
            delete_installed_model(&model_dir, "../outside"),
            Err(ModelHubError::InvalidModelId(_))
        ));
        assert!(matches!(
            delete_installed_model(&model_dir, "nonexistent/model"),
            Err(ModelHubError::UnknownModel(_))
        ));
        assert!(matches!(
            delete_installed_model(&model_dir, "OvisOCR3-GGUF"),
            Err(ModelHubError::NotInstalled(_))
        ));

        // Seed MinerU GGUF in both external mineru_src and Folio model_dir.
        let gguf = find_model_entry("MinerU2.5-Pro-2605-1.2B-GGUF").unwrap();
        for base in [&mineru_src, &model_dir] {
            let d = base.join(&gguf.id);
            std::fs::create_dir_all(&d).unwrap();
            for spec in &gguf.default_files {
                let p = d.join(&spec.filename);
                std::fs::File::create(&p)
                    .unwrap()
                    .set_len(spec.size_bytes.unwrap())
                    .unwrap();
            }
        }
        ensure_mineru_complete_manifests(&model_dir).unwrap();

        // Before deletion: installed & deletable with size populated (includes .mineru_complete manifest).
        let before = list_model_catalog_status_with_mineru(
            &model_dir,
            &mineru_src,
            ModelSource::Huggingface,
        );
        let item_before = before.iter().find(|c| c.entry.id == gguf.id).unwrap();
        assert!(item_before.installed);
        assert!(item_before.deletable);
        let expected_size = gguf.total_size_bytes.unwrap();
        let manifest_len = std::fs::metadata(model_dir.join(&gguf.id).join(MINERU_COMPLETE_MARKER))
            .unwrap()
            .len();
        assert_eq!(
            item_before.installed_size_bytes,
            Some(expected_size + manifest_len)
        );

        // Delete from Folio model_dir.
        let outcome = delete_installed_model(&model_dir, &gguf.id).unwrap();
        assert_eq!(outcome.model_id, gguf.id);
        assert_eq!(outcome.removed_paths.len(), 1);
        assert_eq!(outcome.freed_bytes, expected_size + manifest_len);
        assert!(!model_dir.join(&gguf.id).exists());
        assert!(has_mineru_deleted_marker(&model_dir, &gguf.id));
        // External mineru_src copy MUST remain untouched!
        assert!(is_model_installed(&mineru_src, &gguf));

        // Sync MUST NOT resurrect the deleted pack while the marker is present.
        sync_mineru_packs_from_sources(&[mineru_src.as_path()], &model_dir).unwrap();
        assert!(!model_dir.join(&gguf.id).exists());

        // Catalog reports installed=true (external copy), deletable=false, with explanation.
        let after = list_model_catalog_status_with_mineru(
            &model_dir,
            &mineru_src,
            ModelSource::Huggingface,
        );
        let item_after = after.iter().find(|c| c.entry.id == gguf.id).unwrap();
        assert!(item_after.installed);
        assert!(!item_after.deletable);
        assert!(item_after
            .unsupported_reason
            .as_deref()
            .is_some_and(|r| r.contains("~/.mineru/models")));

        // Clearing the marker (as on explicit download/re-download) allows sync again.
        clear_mineru_deleted_marker(&model_dir, &gguf.id).unwrap();
        assert!(!has_mineru_deleted_marker(&model_dir, &gguf.id));
        sync_mineru_packs_from_sources(&[mineru_src.as_path()], &model_dir).unwrap();
        assert!(is_model_installed(&model_dir, &gguf));

        // Symlink escape checks on Unix.
        #[cfg(unix)]
        {
            let victim = outside.join("keep.txt");
            std::fs::write(&victim, b"important").unwrap();

            // Case 1: top-level model dir is a symlink to outside.
            let ovis_link = model_dir.join("OvisOCR3-GGUF");
            std::os::unix::fs::symlink(&outside, &ovis_link).unwrap();
            assert!(matches!(
                delete_installed_model(&model_dir, "OvisOCR3-GGUF"),
                Err(ModelHubError::PathEscape(_))
            ));
            assert!(victim.is_file());
            std::fs::remove_file(&ovis_link).unwrap();

            // Case 2: nested symlink inside model dir pointing outside.
            let ovis_dir = model_dir.join("OvisOCR3-GGUF");
            std::fs::create_dir_all(&ovis_dir).unwrap();
            std::os::unix::fs::symlink(&victim, ovis_dir.join("escape.gguf")).unwrap();
            assert!(matches!(
                delete_installed_model(&model_dir, "OvisOCR3-GGUF"),
                Err(ModelHubError::PathEscape(_))
            ));
            assert!(victim.is_file());
            std::fs::remove_file(ovis_dir.join("escape.gguf")).unwrap();

            // Case 3: model_dir itself is a symlink -> rejected.
            let link_root = root.join("link_models");
            std::os::unix::fs::symlink(&model_dir, &link_root).unwrap();
            assert!(matches!(
                delete_installed_model(&link_root, "OvisOCR3-GGUF"),
                Err(ModelHubError::PathEscape(_))
            ));
        }

        let _ = std::fs::remove_dir_all(&root);
    }
}

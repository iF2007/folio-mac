use serde::{Deserialize, Serialize};

use crate::core::presets::provider_presets;
use crate::core::types::{CapabilityId, ParseMode, ParseTier, ProviderProfile};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OcrParseProfileOption {
    pub tier: ParseTier,
    pub id: String,
    pub short_label: String,
    pub label: String,
    pub description: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OcrEngineDescriptor {
    pub provider_id: String,
    pub display_name: String,
    pub supports_parse_tier: bool,
    pub parse_profiles: Vec<OcrParseProfileOption>,
    pub default_tier: ParseTier,
    pub supports_parse_mode: bool,
    pub supported_parse_modes: Vec<ParseMode>,
    pub supports_image_analysis: bool,
    pub supports_pdf_dpi: bool,
    pub allowed_dpi_values: Vec<u32>,
    pub supports_mineru_window_tuning: bool,
    pub manages_local_process: bool,
    pub runtime_summary: String,
}

fn canonical_provider_id(provider_id: &str) -> &str {
    match provider_id.trim() {
        "mistral_ocr" => "mistral",
        other => other,
    }
}

fn profile_option(
    tier: ParseTier,
    id: &str,
    short_label: &str,
    label: &str,
    description: &str,
) -> OcrParseProfileOption {
    OcrParseProfileOption {
        tier,
        id: id.into(),
        short_label: short_label.into(),
        label: label.into(),
        description: description.into(),
    }
}

fn mineru_local_descriptor() -> OcrEngineDescriptor {
    OcrEngineDescriptor {
        provider_id: "mineru_local".into(),
        display_name: "MinerU 4.5.6（本地 ONNX）".into(),
        supports_parse_tier: true,
        parse_profiles: vec![
            profile_option(
                ParseTier::Flash,
                "flash",
                "极速",
                "极速预览（flash）",
                "快速提取文字与基础版面，适合首次导入预览。",
            ),
            profile_option(
                ParseTier::Basic,
                "basic",
                "基础",
                "本地小模型（basic）",
                "ONNX 小模型负责版面、OCR、表格与公式，无需加载 VLM。",
            ),
            profile_option(
                ParseTier::Standard,
                "standard",
                "标准",
                "均衡精排（standard）",
                "小模型 + 1.2B VLM 精修复杂公式与图表，兼顾速度与精度。",
            ),
            profile_option(
                ParseTier::Advanced,
                "advanced",
                "高精",
                "全量视觉（advanced）",
                "整页交由 1.2B VLM 视觉模型解析，适合扫描件与密集公式页。",
            ),
        ],
        default_tier: ParseTier::Standard,
        supports_parse_mode: true,
        supported_parse_modes: vec![ParseMode::Auto, ParseMode::Txt, ParseMode::Ocr],
        supports_image_analysis: true,
        supports_pdf_dpi: true,
        allowed_dpi_values: vec![],
        supports_mineru_window_tuning: true,
        manages_local_process: true,
        runtime_summary: "Folio 自动托管本地 mineru-api（ONNX 小模型 + 1.2B GGUF VLM），按需启动并在空闲后自动卸载。".into(),
    }
}

fn ovis_ocr3_descriptor() -> OcrEngineDescriptor {
    OcrEngineDescriptor {
        provider_id: "ovis_ocr3".into(),
        display_name: "OvisOCR 3.0（本地 Metal）".into(),
        supports_parse_tier: true,
        parse_profiles: vec![
            profile_option(
                ParseTier::Basic,
                "markdown_fast",
                "快速",
                "快速 · Markdown 对齐",
                "Markdown 快速识别并结合 PDF 原生文本行或版面投影对齐坐标。",
            ),
            profile_option(
                ParseTier::Standard,
                "standard_markdown",
                "标准",
                "标准 · Markdown + 版面定位",
                "高速 Markdown 识别并结合原生文本行 / 图像版面定位输出完整块级坐标、LaTeX 公式与表格。",
            ),
            profile_option(
                ParseTier::Advanced,
                "structured",
                "高精",
                "高精 · 原生结构化 JSON",
                "端到端输出带归一化坐标的结构化 JSON、LaTeX 公式与 HTML 表格。",
            ),
        ],
        default_tier: ParseTier::Standard,
        supports_parse_mode: false,
        supported_parse_modes: vec![],
        supports_image_analysis: false,
        supports_pdf_dpi: true,
        allowed_dpi_values: vec![],
        supports_mineru_window_tuning: false,
        manages_local_process: true,
        runtime_summary:
            "Folio 自动托管本机 llama-server（Metal 3 并发槽），空闲后自动卸载释放统一内存。".into(),
    }
}

fn mineru_cloud_descriptor() -> OcrEngineDescriptor {
    OcrEngineDescriptor {
        provider_id: "mineru_cloud".into(),
        display_name: "MinerU Cloud（/api/v4）".into(),
        supports_parse_tier: false,
        parse_profiles: vec![],
        default_tier: ParseTier::Standard,
        supports_parse_mode: true,
        supported_parse_modes: vec![ParseMode::Auto, ParseMode::Ocr],
        supports_image_analysis: false,
        supports_pdf_dpi: false,
        allowed_dpi_values: vec![],
        supports_mineru_window_tuning: false,
        manages_local_process: false,
        runtime_summary: "云端 MinerU /api/v4，按路由模型（vlm / pipeline）与解析模式执行。".into(),
    }
}

fn textin_descriptor() -> OcrEngineDescriptor {
    OcrEngineDescriptor {
        provider_id: "textin".into(),
        display_name: "TextIn xParse（合合）".into(),
        supports_parse_tier: false,
        parse_profiles: vec![],
        default_tier: ParseTier::Standard,
        supports_parse_mode: true,
        supported_parse_modes: vec![ParseMode::Auto, ParseMode::Txt, ParseMode::Ocr],
        supports_image_analysis: false,
        supports_pdf_dpi: true,
        allowed_dpi_values: vec![72, 144, 216],
        supports_mineru_window_tuning: false,
        manages_local_process: false,
        runtime_summary:
            "云端 TextIn xParse，支持自动 / 文本 / 扫描模式，渲染 DPI 仅支持 72 / 144 / 216。"
                .into(),
    }
}

fn structured_cloud_descriptor(
    provider_id: &str,
    display_name: &str,
    runtime_summary: &str,
) -> OcrEngineDescriptor {
    OcrEngineDescriptor {
        provider_id: provider_id.into(),
        display_name: display_name.into(),
        supports_parse_tier: false,
        parse_profiles: vec![],
        default_tier: ParseTier::Standard,
        supports_parse_mode: false,
        supported_parse_modes: vec![],
        supports_image_analysis: false,
        supports_pdf_dpi: false,
        allowed_dpi_values: vec![],
        supports_mineru_window_tuning: false,
        manages_local_process: false,
        runtime_summary: runtime_summary.into(),
    }
}

fn vision_llm_ocr_descriptor(
    provider_id: &str,
    display_name: &str,
    runtime_summary: &str,
) -> OcrEngineDescriptor {
    OcrEngineDescriptor {
        provider_id: provider_id.into(),
        display_name: display_name.into(),
        supports_parse_tier: false,
        parse_profiles: vec![],
        default_tier: ParseTier::Standard,
        supports_parse_mode: false,
        supported_parse_modes: vec![],
        supports_image_analysis: false,
        supports_pdf_dpi: true,
        allowed_dpi_values: vec![],
        supports_mineru_window_tuning: false,
        manages_local_process: false,
        runtime_summary: runtime_summary.into(),
    }
}

/// Complete declarative list of OCR engine capability descriptors for a resolved provider
/// list (built-in presets + user-defined custom cloud gateways), ordered with managed local
/// runtimes first, followed by dedicated cloud OCR services (sorted A→Z) and vision LLM providers.
pub fn ocr_engine_descriptors_for(providers: &[ProviderProfile]) -> Vec<OcrEngineDescriptor> {
    let mut descriptors = vec![
        mineru_local_descriptor(),
        ovis_ocr3_descriptor(),
        structured_cloud_descriptor(
            "azure_doc_intel",
            "Azure Document Intelligence v4",
            "云端 Azure Document Intelligence v4，使用 prebuilt-layout 模型解析。",
        ),
        structured_cloud_descriptor(
            "llamaparse",
            "LlamaParse v2",
            "云端 LlamaParse v2，由路由模型 ID 指定 tier（如 agentic）。",
        ),
        mineru_cloud_descriptor(),
        structured_cloud_descriptor(
            "mistral",
            "Mistral AI",
            "云端 Mistral OCR（如 mistral-ocr-4-1），由路由模型 ID 直接控制。",
        ),
        structured_cloud_descriptor(
            "paddleocr_vl",
            "PaddleOCR-VL 1.8",
            "云端或自建 PaddleOCR-VL /layout-parsing，由路由模型 ID 控制解析版本。",
        ),
        structured_cloud_descriptor(
            "reducto",
            "Reducto Parse",
            "云端 Reducto Parse，返回归一化坐标与结构化内容块。",
        ),
        textin_descriptor(),
    ];

    for profile in providers {
        if descriptors.iter().any(|d| d.provider_id == profile.id) {
            continue;
        }
        if profile.capabilities.contains(&CapabilityId::Ocr)
            || profile.capabilities.contains(&CapabilityId::VisionQa)
        {
            let summary = if profile.id == "mlx_vlm" {
                "外部 mlx-vlm 视觉服务（127.0.0.1:8080/v1），将页面渲染为图像后发送至视觉模型解析。"
            } else {
                "视觉语言模型 OCR：将页面渲染为图像后交由所选视觉模型解析，由路由模型 ID 控制。"
            };
            descriptors.push(vision_llm_ocr_descriptor(
                &profile.id,
                &profile.name,
                summary,
            ));
        }
    }

    descriptors
}

/// Complete declarative list of OCR engine capability descriptors for the built-in presets.
pub fn ocr_engine_descriptors() -> Vec<OcrEngineDescriptor> {
    ocr_engine_descriptors_for(&provider_presets())
}

/// Look up an OCR engine capability descriptor by provider ID (handles `mistral_ocr` alias).
pub fn ocr_engine_descriptor(provider_id: &str) -> OcrEngineDescriptor {
    let canon = canonical_provider_id(provider_id);
    if let Some(found) = ocr_engine_descriptors()
        .into_iter()
        .find(|d| d.provider_id == canon)
    {
        return found;
    }
    vision_llm_ocr_descriptor(
        if canon.is_empty() { "unknown" } else { canon },
        if canon.is_empty() {
            "未知解析引擎"
        } else {
            canon
        },
        "通用视觉 OCR 引擎，由所选路由模型直接控制。",
    )
}

/// Map a requested [`ParseTier`] onto the closest valid tier supported by `provider_id`.
pub fn normalize_tier_for_engine(provider_id: &str, tier: ParseTier) -> ParseTier {
    let desc = ocr_engine_descriptor(provider_id);
    if !desc.supports_parse_tier || desc.parse_profiles.is_empty() {
        return desc.default_tier;
    }
    if desc.parse_profiles.iter().any(|p| p.tier == tier) {
        return tier;
    }
    let canon = canonical_provider_id(provider_id);
    if canon == "ovis_ocr3" {
        return match tier {
            ParseTier::Flash | ParseTier::Basic => ParseTier::Basic,
            ParseTier::Standard => ParseTier::Standard,
            ParseTier::Advanced => ParseTier::Advanced,
        };
    }
    desc.default_tier
}

/// Snap a configured PDF render DPI onto the nearest value accepted by `provider_id`.
pub fn normalize_dpi_for_engine(provider_id: &str, dpi: u32) -> u32 {
    let desc = ocr_engine_descriptor(provider_id);
    if !desc.allowed_dpi_values.is_empty() {
        return desc
            .allowed_dpi_values
            .iter()
            .copied()
            .min_by_key(|&allowed| (allowed.abs_diff(dpi), allowed))
            .unwrap_or(144);
    }
    dpi.clamp(72, 300)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn descriptors_cover_mineru_ovis_cloud_and_vision_engines_accurately() {
        let all = ocr_engine_descriptors();
        assert!(all.len() >= 10);

        let mineru = ocr_engine_descriptor("mineru_local");
        assert!(mineru.supports_parse_tier);
        assert_eq!(mineru.parse_profiles.len(), 4);
        assert_eq!(mineru.default_tier, ParseTier::Standard);
        assert!(mineru.supports_parse_mode);
        assert_eq!(
            mineru.supported_parse_modes,
            vec![ParseMode::Auto, ParseMode::Txt, ParseMode::Ocr]
        );
        assert!(mineru.supports_image_analysis);
        assert!(mineru.supports_pdf_dpi);
        assert!(mineru.allowed_dpi_values.is_empty());
        assert!(mineru.supports_mineru_window_tuning);
        assert!(mineru.manages_local_process);

        let ovis = ocr_engine_descriptor("ovis_ocr3");
        assert!(ovis.supports_parse_tier);
        assert_eq!(ovis.parse_profiles.len(), 3);
        assert_eq!(ovis.parse_profiles[0].tier, ParseTier::Basic);
        assert_eq!(ovis.parse_profiles[1].tier, ParseTier::Standard);
        assert_eq!(ovis.parse_profiles[2].tier, ParseTier::Advanced);
        assert_eq!(ovis.default_tier, ParseTier::Standard);
        assert!(ovis.runtime_summary.contains("Metal 3 并发槽"));
        assert!(!ovis.supports_parse_mode);
        assert!(ovis.supported_parse_modes.is_empty());
        assert!(!ovis.supports_image_analysis);
        assert!(ovis.supports_pdf_dpi);
        assert!(!ovis.supports_mineru_window_tuning);
        assert!(ovis.manages_local_process);

        let mineru_cloud = ocr_engine_descriptor("mineru_cloud");
        assert!(!mineru_cloud.supports_parse_tier);
        assert!(mineru_cloud.supports_parse_mode);
        assert_eq!(
            mineru_cloud.supported_parse_modes,
            vec![ParseMode::Auto, ParseMode::Ocr]
        );
        assert!(!mineru_cloud.supports_image_analysis);
        assert!(!mineru_cloud.supports_mineru_window_tuning);
        assert!(!mineru_cloud.manages_local_process);

        let textin = ocr_engine_descriptor("textin");
        assert!(!textin.supports_parse_tier);
        assert!(textin.supports_parse_mode);
        assert_eq!(
            textin.supported_parse_modes,
            vec![ParseMode::Auto, ParseMode::Txt, ParseMode::Ocr]
        );
        assert!(textin.supports_pdf_dpi);
        assert_eq!(textin.allowed_dpi_values, vec![72, 144, 216]);
        assert!(!textin.supports_image_analysis);

        for id in [
            "paddleocr_vl",
            "llamaparse",
            "reducto",
            "mistral",
            "mistral_ocr",
            "azure_doc_intel",
            "dashscope",
            "zhipu_glm",
            "mlx_vlm",
        ] {
            let d = ocr_engine_descriptor(id);
            assert!(!d.supports_parse_tier, "{id}");
            assert!(!d.supports_parse_mode, "{id}");
            assert!(!d.supports_image_analysis, "{id}");
            assert!(!d.supports_mineru_window_tuning, "{id}");
            assert!(!d.manages_local_process, "{id}");
        }
        assert_eq!(ocr_engine_descriptor("mistral_ocr").provider_id, "mistral");
        assert_eq!(
            ocr_engine_descriptor("textin").display_name,
            "TextIn xParse（合合）"
        );
        assert_eq!(
            ocr_engine_descriptor("dashscope").display_name,
            "Alibaba DashScope（阿里云百炼 / Qwen）"
        );
        assert_eq!(
            ocr_engine_descriptor("zhipu_glm").display_name,
            "Zhipu GLM（智谱 Z.ai）"
        );

        // Custom cloud gateway tagged with OCR appears in ocr_engine_descriptors_for
        let mut hub = crate::core::presets::default_service_hub_config();
        hub.custom_cloud_gateways
            .push(crate::core::types::CustomCloudGateway {
                id: "custom_cloud_ocr_gw".into(),
                name: "Lab Vision OCR".into(),
                protocol: crate::core::types::ProviderProtocol::OpenaiCompat,
                base_url: "https://ocr.example.com/v1".into(),
                capabilities: vec![CapabilityId::Ocr],
                default_models: vec!["vl-ocr".into()],
                notes: String::new(),
                secret_key_id: None,
            });
        let with_custom = ocr_engine_descriptors_for(&hub.resolved_providers());
        let custom_desc = with_custom
            .iter()
            .find(|d| d.provider_id == "custom_cloud_ocr_gw")
            .expect("custom cloud OCR gateway descriptor");
        assert_eq!(custom_desc.display_name, "Lab Vision OCR");
        assert!(custom_desc.supports_pdf_dpi);
        assert!(!custom_desc.manages_local_process);
    }

    #[test]
    fn normalize_tier_for_engine_maps_all_engines_deterministically() {
        for tier in [
            ParseTier::Flash,
            ParseTier::Basic,
            ParseTier::Standard,
            ParseTier::Advanced,
        ] {
            assert_eq!(normalize_tier_for_engine("mineru_local", tier), tier);
        }

        assert_eq!(
            normalize_tier_for_engine("ovis_ocr3", ParseTier::Flash),
            ParseTier::Basic
        );
        assert_eq!(
            normalize_tier_for_engine("ovis_ocr3", ParseTier::Basic),
            ParseTier::Basic
        );
        assert_eq!(
            normalize_tier_for_engine("ovis_ocr3", ParseTier::Standard),
            ParseTier::Standard
        );
        assert_eq!(
            normalize_tier_for_engine("ovis_ocr3", ParseTier::Advanced),
            ParseTier::Advanced
        );

        for engine in [
            "mineru_cloud",
            "textin",
            "paddleocr_vl",
            "llamaparse",
            "reducto",
            "mistral",
            "azure_doc_intel",
            "dashscope",
            "unknown_future_engine",
        ] {
            for tier in [
                ParseTier::Flash,
                ParseTier::Basic,
                ParseTier::Standard,
                ParseTier::Advanced,
            ] {
                assert_eq!(
                    normalize_tier_for_engine(engine, tier),
                    ParseTier::Standard,
                    "{engine}/{tier:?}"
                );
            }
        }
    }

    #[test]
    fn normalize_dpi_for_engine_snaps_textin_and_clamps_others() {
        assert_eq!(normalize_dpi_for_engine("textin", 72), 72);
        assert_eq!(normalize_dpi_for_engine("textin", 100), 72);
        assert_eq!(normalize_dpi_for_engine("textin", 108), 72);
        assert_eq!(normalize_dpi_for_engine("textin", 109), 144);
        assert_eq!(normalize_dpi_for_engine("textin", 144), 144);
        assert_eq!(normalize_dpi_for_engine("textin", 168), 144);
        assert_eq!(normalize_dpi_for_engine("textin", 180), 144);
        assert_eq!(normalize_dpi_for_engine("textin", 181), 216);
        assert_eq!(normalize_dpi_for_engine("textin", 216), 216);
        assert_eq!(normalize_dpi_for_engine("textin", 300), 216);

        assert_eq!(normalize_dpi_for_engine("mineru_local", 50), 72);
        assert_eq!(normalize_dpi_for_engine("mineru_local", 168), 168);
        assert_eq!(normalize_dpi_for_engine("mineru_local", 500), 300);
        assert_eq!(normalize_dpi_for_engine("ovis_ocr3", 144), 144);
    }

    #[test]
    fn descriptors_contain_no_banned_copy_words() {
        const BANNED: &[&str] = &[
            "赋能",
            "一站式",
            "极致",
            "畅享",
            "贴心",
            "为您",
            "智能伴随",
            "因材施教",
            "安心",
            "全面守护",
            "轻松搞定",
            "无缝衔接",
            "尊敬的用户",
            "马上就好",
        ];
        for desc in ocr_engine_descriptors() {
            for word in BANNED {
                assert!(
                    !desc.display_name.contains(word) && !desc.runtime_summary.contains(word),
                    "descriptor {} contains banned word {word}",
                    desc.provider_id
                );
                for opt in &desc.parse_profiles {
                    assert!(
                        !opt.short_label.contains(word)
                            && !opt.label.contains(word)
                            && !opt.description.contains(word),
                        "profile {}/{} contains banned word {word}",
                        desc.provider_id,
                        opt.id
                    );
                }
            }
        }
    }
}

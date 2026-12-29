use std::collections::HashSet;

use crate::core::types::{
    default_translation_target_lang, AppSettings, CapabilityId, CapabilityRoute,
    CustomCloudGateway, FallbackPolicy, MemoryBudget, ModelSource, ParseMode, ParseTier, PresetId,
    ProviderKind, ProviderProfile, ProviderProtocol, ProviderRegion, ProxyConfig, PypiMirror,
    ReaderTypography, RouteTargetKind, ServiceHubConfig, ThemeMode, ViewMode,
};

/// Count how many enabled capability routes currently target a cloud provider.
pub fn active_cloud_count(config: &ServiceHubConfig) -> usize {
    let chat_is_cloud = config.routes.iter().any(|r| {
        r.capability == CapabilityId::Chat && r.enabled && r.target == RouteTargetKind::Cloud
    });

    config
        .routes
        .iter()
        .filter(|r| {
            r.enabled
                && match r.target {
                    RouteTargetKind::Cloud => true,
                    RouteTargetKind::FollowChat => chat_is_cloud,
                    RouteTargetKind::Local | RouteTargetKind::Disabled => false,
                }
        })
        .count()
}

/// 16GB M1 Pro golden tuning memory budget (plan §1.3 & §1.4).
pub fn default_memory_budget_m1_pro_16gb() -> MemoryBudget {
    MemoryBudget {
        device_profile: "M1 Pro 16GB".to_string(),
        total_unified_memory_mb: 16_384,
        app_safe_limit_mb: 8_704, // ~8.5 GB ceiling
        estimated_active_mb: 4_180,
        vlm_idle_unload_secs: 90,
        processing_window_size: 16,
        max_concurrent_windows: 1,
        llama_parallel: 3,
        pdf_render_dpi: 168,
        auto_upscale: true,
    }
}

/// Construct the route matrix for each of the 4 scene presets.
pub fn scene_preset_config(preset: PresetId) -> ServiceHubConfig {
    let mut cfg = default_service_hub_config();
    cfg.preset = preset;

    match preset {
        PresetId::LocalOffline => {
            cfg.offline_lock = true;
            cfg.fallback_policy = FallbackPolicy::NeverEscalateToCloud;
            cfg.routes = vec![
                route(
                    CapabilityId::Ocr,
                    true,
                    RouteTargetKind::Local,
                    Some("mineru_local"),
                    Some("MinerU-4.5-standard"),
                ),
                route(
                    CapabilityId::Chat,
                    true,
                    RouteTargetKind::Local,
                    Some("omlx"),
                    None,
                ),
                route(
                    CapabilityId::VisionQa,
                    true,
                    RouteTargetKind::FollowChat,
                    None,
                    None,
                ),
                route(
                    CapabilityId::Translation,
                    true,
                    RouteTargetKind::Local,
                    Some("llama_cpp"),
                    Some("Hy-MT3-1.8B-Q8_0"),
                ),
                route(
                    CapabilityId::Embedding,
                    true,
                    RouteTargetKind::Local,
                    Some("omlx"),
                    Some("embeddinggemma-2"),
                ),
                route(
                    CapabilityId::Reranker,
                    false,
                    RouteTargetKind::Disabled,
                    None,
                    None,
                ),
                route(
                    CapabilityId::Dictionary,
                    true,
                    RouteTargetKind::Local,
                    Some("mdx_local"),
                    None,
                ),
                route(
                    CapabilityId::Postprocess,
                    false,
                    RouteTargetKind::Disabled,
                    None,
                    None,
                ),
            ];
            cfg.memory_budget.estimated_active_mb = 6_080;
        }
        PresetId::HybridFast => {
            cfg.offline_lock = false;
            cfg.fallback_policy = FallbackPolicy::NeverEscalateToCloud;
            // Default out-of-the-box config (plan §1.4): no cloud API key pre-configured,
            // local MinerU + EmbeddingGemma 2 + local .mdx; chat/vision/translation wait for
            // user to add a cloud provider or connect local oMLX.
            cfg.routes = hybrid_fast_routes();
            cfg.memory_budget.estimated_active_mb = 4_180;
        }
        PresetId::CloudLite => {
            cfg.offline_lock = false;
            cfg.fallback_policy = FallbackPolicy::NeverEscalateToCloud;
            cfg.routes = vec![
                route(
                    CapabilityId::Ocr,
                    true,
                    RouteTargetKind::Cloud,
                    Some("mineru_cloud"),
                    Some("vlm"),
                ),
                route(
                    CapabilityId::Chat,
                    true,
                    RouteTargetKind::Cloud,
                    Some("deepseek"),
                    Some("deepseek-v4-pro"),
                ),
                route(
                    CapabilityId::VisionQa,
                    true,
                    RouteTargetKind::FollowChat,
                    None,
                    None,
                ),
                route(
                    CapabilityId::Translation,
                    true,
                    RouteTargetKind::Cloud,
                    Some("deepseek"),
                    Some("deepseek-flash"),
                ),
                route(
                    CapabilityId::Embedding,
                    true,
                    RouteTargetKind::Cloud,
                    Some("openai"),
                    Some("text-embedding-3-small"),
                ),
                route(
                    CapabilityId::Reranker,
                    false,
                    RouteTargetKind::Disabled,
                    None,
                    None,
                ),
                route(
                    CapabilityId::Dictionary,
                    true,
                    RouteTargetKind::Local,
                    Some("mdx_local"),
                    None,
                ),
                route(
                    CapabilityId::Postprocess,
                    false,
                    RouteTargetKind::Disabled,
                    None,
                    None,
                ),
            ];
            cfg.memory_budget.estimated_active_mb = 24;
        }
        PresetId::Custom => {}
    }
    cfg
}

fn hybrid_fast_routes() -> Vec<CapabilityRoute> {
    vec![
        route(
            CapabilityId::Ocr,
            true,
            RouteTargetKind::Local,
            Some("mineru_local"),
            Some("MinerU-4.5-standard"),
        ),
        route(
            CapabilityId::Chat,
            true,
            RouteTargetKind::Local,
            Some("omlx"),
            None,
        ),
        route(
            CapabilityId::VisionQa,
            true,
            RouteTargetKind::FollowChat,
            None,
            None,
        ),
        route(
            CapabilityId::Translation,
            true,
            RouteTargetKind::FollowChat,
            None,
            None,
        ),
        route(
            CapabilityId::Embedding,
            true,
            RouteTargetKind::Local,
            Some("omlx"),
            Some("embeddinggemma-2"),
        ),
        route(
            CapabilityId::Reranker,
            false,
            RouteTargetKind::Disabled,
            None,
            None,
        ),
        route(
            CapabilityId::Dictionary,
            true,
            RouteTargetKind::Local,
            Some("mdx_local"),
            None,
        ),
        route(
            CapabilityId::Postprocess,
            false,
            RouteTargetKind::Disabled,
            None,
            None,
        ),
    ]
}

fn route(
    capability: CapabilityId,
    enabled: bool,
    target: RouteTargetKind,
    provider_id: Option<&str>,
    model_id: Option<&str>,
) -> CapabilityRoute {
    CapabilityRoute {
        capability,
        enabled,
        target,
        provider_id: provider_id.map(str::to_string),
        model_id: model_id.map(str::to_string),
        fallback_policy: FallbackPolicy::NeverEscalateToCloud,
    }
}

/// Default ServiceHub configuration for 16GB M1 Pro MacBook Pro (plan §1.3 & §1.4).
pub fn default_service_hub_config() -> ServiceHubConfig {
    ServiceHubConfig {
        preset: PresetId::HybridFast,
        offline_lock: false,
        model_dir: "~/Library/Application Support/com.folio-mac.app/models".to_string(),
        model_source: ModelSource::Huggingface,
        pypi_mirror: PypiMirror::Aliyun,
        translation_target_lang: default_translation_target_lang(),
        default_parse_tier: ParseTier::Standard,
        default_parse_mode: ParseMode::Auto,
        image_analysis_enabled: true,
        citation_validation_enabled: true,
        latex_shield_enabled: true,
        fallback_policy: FallbackPolicy::NeverEscalateToCloud,
        memory_budget: default_memory_budget_m1_pro_16gb(),
        routes: hybrid_fast_routes(),
        provider_overrides: std::collections::BTreeMap::new(),
        custom_cloud_gateways: Vec::new(),
    }
}

/// Default application settings matching plan §1.4 verbatim.
pub fn default_app_settings() -> AppSettings {
    AppSettings {
        theme: ThemeMode::Dark,
        locale: "zh-CN".to_string(),
        typography: ReaderTypography {
            font_family: "sans".to_string(),
            font_size_px: 16,
            line_height: 1.75,
            measure_ch: 68,
            preload_pages: 2,
            original_dark_invert: false,
            view_mode: ViewMode::Split,
        },
        service_hub: default_service_hub_config(),
        setup: crate::core::types::SetupPreferences::default(),
        proxy: ProxyConfig::default(),
    }
}

fn sort_providers_alphabetically(list: &mut [ProviderProfile]) {
    list.sort_by(|a, b| {
        a.name
            .to_ascii_lowercase()
            .cmp(&b.name.to_ascii_lowercase())
            .then_with(|| a.id.cmp(&b.id))
    });
}

/// Apple Silicon local runtime presets, including a user-configured OpenAI-compatible gateway.
pub fn local_runtime_presets() -> Vec<ProviderProfile> {
    let mut locals = vec![
        ProviderProfile {
            id: "mineru_local".into(),
            name: "MinerU 4.5.6（本地 ONNX）".into(),
            kind: ProviderKind::Local,
            region: ProviderRegion::Local,
            protocol: ProviderProtocol::MineruLocalV1,
            base_url: "http://127.0.0.1:8000/v1".into(),
            rerank_url: None,
            capabilities: vec![CapabilityId::Ocr],
            default_models: vec![
                "MinerU-4.5-standard".into(),
                "MinerU-4.5-basic".into(),
                "MinerU-4.5-flash".into(),
                "MinerU-4.5-advanced".into(),
            ],
            secret_key_id: Some("mineru_local_api_key".into()),
            requires_api_key: false,
            estimated_memory_mb: 3_900,
            supports_clear_thinking: false,
            rejects_thinking_disabled: false,
            supports_provider_pin: false,
            notes: "Folio 托管本地 ONNX 小模型 + 可选 VLM，专注复杂 PDF 版面、表格与公式 OCR。".into(),
        },
        ProviderProfile {
            id: "ovis_ocr3".into(),
            name: "OvisOCR 3.0（本地 Metal）".into(),
            kind: ProviderKind::Local,
            region: ProviderRegion::Local,
            protocol: ProviderProtocol::LocalVlmOcr,
            base_url: "http://127.0.0.1:18090/v1".into(),
            rerank_url: None,
            capabilities: vec![CapabilityId::Ocr],
            default_models: vec!["OvisOCR3-Q4_K_M".into(), "OvisOCR3-Q8_0".into()],
            secret_key_id: None,
            requires_api_key: false,
            estimated_memory_mb: 1_260,
            supports_clear_thinking: false,
            rejects_thinking_disabled: false,
            supports_provider_pin: false,
            notes: "Folio 托管本地 Metal llama-server 0.8B 视觉 OCR，低内存快速离线解析。".into(),
        },
        ProviderProfile {
            id: "omlx".into(),
            name: "oMLX（本地连续批处理）".into(),
            kind: ProviderKind::Local,
            region: ProviderRegion::Local,
            protocol: ProviderProtocol::OpenaiCompat,
            base_url: "http://127.0.0.1:8088/v1".into(),
            rerank_url: None,
            capabilities: vec![
                CapabilityId::Chat,
                CapabilityId::VisionQa,
                CapabilityId::Translation,
                CapabilityId::Embedding,
                CapabilityId::Postprocess,
            ],
            default_models: vec![
                "embeddinggemma-2".into(),
                "Qwen3-Embedding-0.6B".into(),
            ],
            secret_key_id: None,
            requires_api_key: false,
            estimated_memory_mb: 256,
            supports_clear_thinking: false,
            rejects_thinking_disabled: false,
            supports_provider_pin: false,
            notes: "Apple Silicon MLX 连续批处理服务（127.0.0.1:8088/v1），支持 SSD KV 缓存，同时承载 MLX 对话/视觉/翻译与 MLX 向量模型（如 embeddinggemma-2、Qwen3-Embedding-0.6B；无原生 /rerank）。".into(),
        },
        ProviderProfile {
            id: "llama_cpp".into(),
            name: "llama.cpp（Metal）".into(),
            kind: ProviderKind::Local,
            region: ProviderRegion::Local,
            protocol: ProviderProtocol::OpenaiCompat,
            base_url: "http://127.0.0.1:30000/v1".into(),
            rerank_url: None,
            capabilities: vec![
                CapabilityId::Chat,
                CapabilityId::VisionQa,
                CapabilityId::Translation,
                CapabilityId::Embedding,
                CapabilityId::Reranker,
            ],
            default_models: vec![
                "Hy-MT3-1.8B-Q8_0".into(),
                "Qwen3-Embedding-0.6B-Q8_0".into(),
                "Qwen3-Reranker-0.6B-Q8_0".into(),
            ],
            secret_key_id: None,
            requires_api_key: false,
            estimated_memory_mb: 1_900,
            supports_clear_thinking: false,
            rejects_thinking_disabled: false,
            supports_provider_pin: false,
            notes: "通用 GGUF Metal 推理服务（127.0.0.1:30000/v1），适合 GGUF 翻译（Hy-MT3-1.8B-Q8_0）、GGUF 向量（Qwen3-Embedding-0.6B-Q8_0）与重排（Qwen3-Reranker-0.6B-Q8_0）。".into(),
        },
        ProviderProfile {
            id: "mlx_lm".into(),
            name: "mlx-lm".into(),
            kind: ProviderKind::Local,
            region: ProviderRegion::Local,
            protocol: ProviderProtocol::OpenaiCompat,
            base_url: "http://127.0.0.1:8081/v1".into(),
            rerank_url: None,
            capabilities: vec![
                CapabilityId::Chat,
                CapabilityId::Translation,
                CapabilityId::Postprocess,
            ],
            default_models: vec!["Hy-MT3-1.8B-8bit".into()],
            secret_key_id: None,
            requires_api_key: false,
            estimated_memory_mb: 1_900,
            supports_clear_thinking: false,
            rejects_thinking_disabled: false,
            supports_provider_pin: false,
            notes: "轻量 MLX 纯文本服务（127.0.0.1:8081/v1），适合纯文本对话与 MLX 8-bit 翻译（Hy-MT3-1.8B-8bit）。".into(),
        },
        ProviderProfile {
            id: "mlx_vlm".into(),
            name: "mlx-vlm".into(),
            kind: ProviderKind::Local,
            region: ProviderRegion::Local,
            protocol: ProviderProtocol::OpenaiCompat,
            base_url: "http://127.0.0.1:8080/v1".into(),
            rerank_url: None,
            capabilities: vec![CapabilityId::Ocr, CapabilityId::VisionQa],
            default_models: vec!["MinerU2.5-Pro-2605-1.2B-8bit".into()],
            secret_key_id: None,
            requires_api_key: false,
            estimated_memory_mb: 1_800,
            supports_clear_thinking: false,
            rejects_thinking_disabled: false,
            supports_provider_pin: false,
            notes: "独立 MLX 视觉服务（127.0.0.1:8080/v1），专用于 MLX 8-bit 视觉 OCR 与框选视觉问答。".into(),
        },
        ProviderProfile {
            id: "ollama".into(),
            name: "Ollama".into(),
            kind: ProviderKind::Local,
            region: ProviderRegion::Local,
            protocol: ProviderProtocol::Ollama,
            base_url: "http://127.0.0.1:11434/v1".into(),
            rerank_url: None,
            capabilities: vec![
                CapabilityId::Chat,
                CapabilityId::VisionQa,
                CapabilityId::Translation,
                CapabilityId::Embedding,
            ],
            default_models: vec![],
            secret_key_id: None,
            requires_api_key: false,
            estimated_memory_mb: 0,
            supports_clear_thinking: false,
            rejects_thinking_disabled: false,
            supports_provider_pin: false,
            notes: "本机 Ollama 服务（127.0.0.1:11434/v1），复用已拉取的本地对话/视觉/向量模型（无原生 /rerank）。".into(),
        },
        ProviderProfile {
            id: "custom_local".into(),
            name: "自定义本地网关".into(),
            kind: ProviderKind::Local,
            region: ProviderRegion::Local,
            protocol: ProviderProtocol::OpenaiCompat,
            base_url: "http://127.0.0.1:1234/v1".into(),
            rerank_url: None,
            capabilities: vec![
                CapabilityId::Chat,
                CapabilityId::VisionQa,
                CapabilityId::Translation,
                CapabilityId::Embedding,
                CapabilityId::Postprocess,
            ],
            default_models: vec![],
            secret_key_id: Some("custom_local_api_key".into()),
            requires_api_key: false,
            estimated_memory_mb: 0,
            supports_clear_thinking: false,
            rejects_thinking_disabled: false,
            supports_provider_pin: false,
            notes: "自定义本地 OpenAI 兼容网关（支持 Chat Completions / Responses、Reasoning Level、自定义请求头与额外请求体）。".into(),
        },
        ProviderProfile {
            id: "mdx_local".into(),
            name: "本地 .mdx 词典".into(),
            kind: ProviderKind::Local,
            region: ProviderRegion::Local,
            protocol: ProviderProtocol::LocalMdx,
            base_url: "file://local-mdx".into(),
            rerank_url: None,
            capabilities: vec![CapabilityId::Dictionary],
            default_models: vec![],
            secret_key_id: None,
            requires_api_key: false,
            estimated_memory_mb: 24,
            supports_clear_thinking: false,
            rejects_thinking_disabled: false,
            supports_provider_pin: false,
            notes: "本地只读 .mdx 词典映射（memmap2），支持 MDict v1.2 / v2.0 词库。".into(),
        },
    ];
    sort_providers_alphabetically(&mut locals);
    locals
}

#[allow(clippy::too_many_arguments)]
fn cloud_profile(
    id: &str,
    name: &str,
    region: ProviderRegion,
    protocol: ProviderProtocol,
    base_url: &str,
    capabilities: &[CapabilityId],
    default_models: &[&str],
    notes: &str,
) -> ProviderProfile {
    ProviderProfile {
        id: id.into(),
        name: name.into(),
        kind: ProviderKind::Cloud,
        region,
        protocol,
        base_url: base_url.into(),
        rerank_url: None,
        capabilities: capabilities.to_vec(),
        default_models: default_models.iter().map(|s| (*s).to_string()).collect(),
        secret_key_id: Some(id.into()),
        requires_api_key: true,
        estimated_memory_mb: 0,
        supports_clear_thinking: false,
        rejects_thinking_disabled: false,
        supports_provider_pin: false,
        notes: notes.into(),
    }
}

/// Complete curated provider registry:
/// - 9 local runtimes (sorted A→Z)
/// - 6 curated domestic CN cloud LLM providers incl. Tencent Hunyuan (sorted A→Z)
/// - 6 curated overseas US cloud LLM providers excl. Fireworks & Together (sorted A→Z)
/// - 1 keyless translation service (`google_translate`)
/// - 6 dedicated cloud OCR APIs (sorted A→Z)
pub fn provider_presets() -> Vec<ProviderProfile> {
    use CapabilityId::*;
    use ProviderProtocol::*;
    use ProviderRegion::{Cn, Us};

    let mut providers = local_runtime_presets();

    let mut dashscope = cloud_profile(
        "dashscope",
        "Alibaba DashScope（阿里云百炼 / Qwen）",
        Cn,
        OpenaiCompat,
        "https://dashscope.aliyuncs.com/compatible-mode/v1",
        &[
            Ocr,
            Chat,
            VisionQa,
            Translation,
            Embedding,
            Reranker,
            Postprocess,
        ],
        &[
            "qwen3.5-ocr",
            "qwen-vl-ocr-2025-11-20",
            "qwen3.7-text-embedding",
            "text-embedding-v4",
            "qwen3.7-text-rerank",
            "qwen3-rerank",
        ],
        "重排接口使用复数路径 /compatible-api/v1/reranks。",
    );
    dashscope.rerank_url = Some("https://dashscope.aliyuncs.com/compatible-api/v1/reranks".into());

    let mut zhipu_glm = cloud_profile(
        "zhipu_glm",
        "Zhipu GLM（智谱 Z.ai）",
        Cn,
        OpenaiCompat,
        "https://open.bigmodel.cn/api/paas/v4",
        &[Ocr, Chat, VisionQa, Translation, Postprocess],
        &["glm-5.4", "glm-5.3-flash", "zai-org/glm-ocr"],
        "支持 clear_thinking 裁剪；GLM-5.4 不接受 thinking.type=disabled。",
    );
    zhipu_glm.supports_clear_thinking = true;
    zhipu_glm.rejects_thinking_disabled = true;

    let mut openrouter = cloud_profile(
        "openrouter",
        "OpenRouter",
        Us,
        OpenaiCompat,
        "https://openrouter.ai/api/v1",
        &[Chat, VisionQa, Translation, Postprocess],
        &[],
        "支持 provider 路由固定与 ZDR；已拦截 HTTP 200 content: null 异常响应。",
    );
    openrouter.supports_provider_pin = true;

    let mut textin = cloud_profile(
        "textin",
        "TextIn xParse（合合）",
        Cn,
        StructuredOcrApi,
        "https://api.textin.com/ai/service/v1/pdf_to_markdown",
        &[Ocr],
        &["auto", "scan", "parse"],
        "裸二进制请求体；DPI 仅支持 72 / 144 / 216。",
    );
    textin.secret_key_id = Some("textin_secret".into());

    let mut google_translate = cloud_profile(
        "google_translate",
        "Google 翻译（免 API Key）",
        Us,
        GoogleTranslateFree,
        "https://translate.googleapis.com/translate_a/single",
        &[Translation],
        &["google-translate-free"],
        "免 API Key，支持自动探测源语言、默认中英互译与显式目标语言，遵循全局代理与离线锁。",
    );
    google_translate.secret_key_id = None;
    google_translate.requires_api_key = false;

    // 6 curated domestic CN cloud LLM providers (sorted A→Z)
    let mut cn_llm = vec![
        dashscope,
        cloud_profile(
            "deepseek",
            "DeepSeek",
            Cn,
            OpenaiCompat,
            "https://api.deepseek.com/v1",
            &[Chat, Translation, Postprocess],
            &["deepseek-v4-pro", "deepseek-flash"],
            "支持 reasoning_content 思考流；工作日高峰计费为离峰 2 倍。",
        ),
        cloud_profile(
            "moonshot",
            "Moonshot Kimi",
            Cn,
            OpenaiCompat,
            "https://api.moonshot.cn/v1",
            &[Chat, Translation, Postprocess],
            &["kimi-k3.1-pro", "kimi-k3"],
            "长上下文对话与推理，支持 stream_options.include_usage。",
        ),
        cloud_profile(
            "tencent",
            "Tencent Hunyuan（腾讯混元）",
            Cn,
            OpenaiCompat,
            "https://api.hunyuan.cloud.tencent.com/v1",
            &[Chat, VisionQa, Translation, Embedding, Postprocess],
            &[
                "hunyuan-turbos-latest",
                "hunyuan-t1-latest",
                "hunyuan-vision",
                "hunyuan-embedding",
            ],
            "腾讯混元 OpenAI 兼容接口，支持对话、T1 推理、视觉、翻译与向量。",
        ),
        cloud_profile(
            "volc_ark",
            "Volcengine Ark（火山引擎豆包）",
            Cn,
            OpenaiCompat,
            "https://ark.cn-beijing.volces.com/api/v3",
            &[Chat, VisionQa, Translation, Postprocess],
            &[],
            "需填写控制台部署的推理接入点 ID（ep-...）。",
        ),
        zhipu_glm,
    ];
    sort_providers_alphabetically(&mut cn_llm);

    // 6 curated overseas US cloud LLM providers (Fireworks & Together removed; sorted A→Z)
    let mut us_llm = vec![
        cloud_profile(
            "anthropic",
            "Anthropic Claude",
            Us,
            AnthropicMessages,
            "https://api.anthropic.com",
            &[Chat, VisionQa, Translation, Postprocess],
            &["claude-sonnet-5-6", "claude-opus-5-6"],
            "原生 Messages API（x-api-key，anthropic-version: 2023-06-01）。",
        ),
        cloud_profile(
            "gemini",
            "Google Gemini",
            Us,
            OpenaiCompat,
            "https://generativelanguage.googleapis.com/v1beta/openai/",
            &[Chat, VisionQa, Translation, Postprocess],
            &["gemini-helium", "gemini-3.8-flash"],
            "Base URL 需保留末尾 /v1beta/openai/；部分 OpenAI 参数兼容。",
        ),
        cloud_profile(
            "mistral",
            "Mistral AI",
            Us,
            OpenaiCompat,
            "https://api.mistral.ai/v1",
            &[Ocr, Chat, Translation, Postprocess],
            &["mistral-ocr-4-1", "mistral-ocr-latest"],
            "OCR 使用 mistral-ocr-4-1（美国区勿用 mistral-ocr-4 别名）。",
        ),
        cloud_profile(
            "openai",
            "OpenAI",
            Us,
            OpenaiCompat,
            "https://api.openai.com/v1",
            &[Chat, VisionQa, Translation, Embedding, Postprocess],
            &["gpt-6.3-astra", "gpt-6.2-sol", "text-embedding-3-small"],
            "支持对话、视觉、reasoning_effort 与向量接口。",
        ),
        openrouter,
        cloud_profile(
            "xai",
            "xAI Grok",
            Us,
            OpenaiCompat,
            "https://api.grok.com/v1",
            &[Chat, VisionQa, Translation, Postprocess],
            &["grok-4.7"],
            "OpenAI 兼容接口，支持视觉与推理。",
        ),
    ];
    sort_providers_alphabetically(&mut us_llm);

    // 6 dedicated structured OCR cloud presets (sorted A→Z)
    let mut dedicated_ocr = vec![
        cloud_profile(
            "azure_doc_intel",
            "Azure Document Intelligence v4",
            Us,
            StructuredOcrApi,
            "https://{resource}.cognitiveservices.azure.com",
            &[Ocr],
            &["prebuilt-layout"],
            "api-version=2024-11-30；PDF 坐标单位为 inch，图片为 pixel。",
        ),
        cloud_profile(
            "llamaparse",
            "LlamaParse v2",
            Us,
            StructuredOcrApi,
            "https://api.cloud.llamaindex.ai",
            &[Ocr],
            &["agentic"],
            "tier 必须同时指定 version；查询需携带 expand=markdown,items。",
        ),
        cloud_profile(
            "mineru_cloud",
            "MinerU Cloud（/api/v4）",
            Cn,
            MineruCloudV4,
            "https://mineru.net/api/v4",
            &[Ocr],
            &["vlm", "pipeline"],
            "JWT 鉴权，本地文件经 /file-urls/batch 预签名上传。",
        ),
        cloud_profile(
            "paddleocr_vl",
            "PaddleOCR-VL 1.8",
            Cn,
            StructuredOcrApi,
            "https://paddleocr.aistudio-app.com/api/v2/ocr",
            &[Ocr],
            &["PaddleOCR-VL-1.8", "PaddleOCR-VL-1.6"],
            "托管 API 与自建 /layout-parsing 均使用 PaddleOCR-VL-1.8。",
        ),
        cloud_profile(
            "reducto",
            "Reducto Parse",
            Us,
            StructuredOcrApi,
            "https://platform.reducto.ai",
            &[Ocr],
            &["r-1", "r-1-mini"],
            "返回已归一化 [0,1] 坐标；大文档通过 result.url 拉取。",
        ),
        textin,
    ];
    sort_providers_alphabetically(&mut dedicated_ocr);

    providers.extend(cn_llm);
    providers.extend(us_llm);
    providers.push(google_translate);
    providers.extend(dedicated_ocr);

    providers
}

impl CustomCloudGateway {
    /// Convert a persisted user-defined cloud gateway into a runtime [`ProviderProfile`].
    pub fn to_provider_profile(&self) -> ProviderProfile {
        let protocol = match self.protocol {
            ProviderProtocol::AnthropicMessages => ProviderProtocol::AnthropicMessages,
            _ => ProviderProtocol::OpenaiCompat,
        };
        let notes = if self.notes.trim().is_empty() {
            match protocol {
                ProviderProtocol::AnthropicMessages => {
                    "自定义云端网关（Anthropic Messages 协议，支持自定义请求头与额外请求体）。"
                        .to_string()
                }
                _ => "自定义云端网关（OpenAI 兼容，支持 Chat Completions / Responses、自定义请求头与额外请求体）。"
                    .to_string(),
            }
        } else {
            self.notes.clone()
        };
        ProviderProfile {
            id: self.id.clone(),
            name: self.name.clone(),
            kind: ProviderKind::Cloud,
            region: ProviderRegion::Custom,
            protocol,
            base_url: self.base_url.clone(),
            rerank_url: None,
            capabilities: self.capabilities.clone(),
            default_models: self.default_models.clone(),
            secret_key_id: Some(self.effective_secret_key_id()),
            requires_api_key: true,
            estimated_memory_mb: 0,
            supports_clear_thinking: false,
            rejects_thinking_disabled: false,
            supports_provider_pin: false,
            notes,
        }
    }
}

impl ServiceHubConfig {
    /// Merge built-in [`provider_presets()`] with user-configured `custom_cloud_gateways`,
    /// preserving alphabetical ascending order within each group.
    pub fn resolved_providers(&self) -> Vec<ProviderProfile> {
        let mut providers = provider_presets();
        let existing_ids: HashSet<String> = providers.iter().map(|p| p.id.clone()).collect();
        let mut custom: Vec<ProviderProfile> = self
            .custom_cloud_gateways
            .iter()
            .filter(|gw| !existing_ids.contains(&gw.id))
            .map(CustomCloudGateway::to_provider_profile)
            .collect();
        sort_providers_alphabetically(&mut custom);
        providers.extend(custom);
        providers
    }
}

/// Legacy built-in provider IDs retired in v0.1.1-alpha.3 and migrated to custom cloud gateways.
pub const RETIRED_LEGACY_PROVIDER_IDS: [&str; 4] =
    ["fireworks", "together", "minimax", "siliconflow"];

/// Validate a slice of user-configured [`CustomCloudGateway`] entries before persistence.
///
/// Enforces:
/// - `id` starts with `"custom_cloud_"`, <= 48 chars, ASCII `[A-Za-z0-9_-]`, unique across presets & gateways
/// - `name` non-empty
/// - `protocol` is `OpenaiCompat` or `AnthropicMessages`
/// - `base_url` is a valid `http://` or `https://` URL with host
/// - `secret_key_id` is `None`, `Some(format!("{id}_api_key"))`, or a retired legacy ID ONLY when
///   paired with its exact `"custom_cloud_<legacy_id>"` gateway; effective secret key IDs are unique
///   across all gateways and built-in presets (preventing cross-provider secret hijacking/deletion)
pub fn validate_custom_cloud_gateways(gateways: &[CustomCloudGateway]) -> Result<(), String> {
    let presets = provider_presets();
    let preset_ids: HashSet<String> = presets.iter().map(|p| p.id.clone()).collect();
    let preset_secret_ids: HashSet<String> = presets
        .iter()
        .filter_map(|p| p.secret_key_id.clone())
        .collect();
    let mut seen_ids = HashSet::with_capacity(gateways.len());
    let mut seen_secret_ids = HashSet::with_capacity(gateways.len());

    for gw in gateways {
        let id = gw.id.trim();
        if id != gw.id || !id.starts_with("custom_cloud_") || id.len() <= "custom_cloud_".len() {
            return Err(format!(
                "自定义云端网关 ID `{}` 必须以 `custom_cloud_` 开头且包含有效后缀。",
                gw.id
            ));
        }
        if id.len() > 48
            || !id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
        {
            return Err(format!(
                "自定义云端网关 ID `{id}` 仅支持字母、数字、下划线或连字符，且不超过 48 个字符。"
            ));
        }
        if preset_ids.contains(id) {
            return Err(format!("自定义云端网关 ID `{id}` 与内置供应商冲突。"));
        }
        if !seen_ids.insert(id.to_string()) {
            return Err(format!("存在重复的自定义云端网关 ID `{id}`。"));
        }
        if gw.name.trim().is_empty() {
            return Err(format!("自定义云端网关 `{id}` 名称不能为空。"));
        }
        if !matches!(
            gw.protocol,
            ProviderProtocol::OpenaiCompat | ProviderProtocol::AnthropicMessages
        ) {
            return Err(format!(
                "自定义云端网关 `{id}` 仅支持 OpenAI 兼容或 Anthropic Messages 协议。"
            ));
        }
        let base_url = gw.base_url.trim();
        if base_url.is_empty() {
            return Err(format!("自定义云端网关 `{}` 的接口地址不能为空。", gw.name));
        }
        let parsed = url::Url::parse(base_url).map_err(|_| {
            format!(
                "自定义云端网关 `{}` 的接口地址无效，请填写 http:// 或 https:// 完整地址。",
                gw.name
            )
        })?;
        if !matches!(parsed.scheme(), "http" | "https") || parsed.host_str().is_none() {
            return Err(format!(
                "自定义云端网关 `{}` 的接口地址必须使用 http:// 或 https:// 且包含主机名。",
                gw.name
            ));
        }

        let default_secret_id = format!("{id}_api_key");
        if let Some(raw_kid) = gw.secret_key_id.as_deref() {
            let trimmed = raw_kid.trim();
            let allowed_legacy = RETIRED_LEGACY_PROVIDER_IDS
                .iter()
                .any(|legacy| trimmed == *legacy && id == format!("custom_cloud_{legacy}"));
            if raw_kid != trimmed || (trimmed != default_secret_id && !allowed_legacy) {
                return Err(format!(
                    "自定义云端网关 `{id}` 的密钥标识 `{raw_kid}` 非法，仅允许默认标识 `{default_secret_id}` 或匹配的旧版迁移标识。"
                ));
            }
        }
        let effective_kid = gw.effective_secret_key_id();
        if preset_secret_ids.contains(&effective_kid)
            || matches!(
                effective_kid.as_str(),
                "proxy_password" | "textin_app_id" | "textin_secret"
            )
        {
            return Err(format!(
                "自定义云端网关 `{id}` 的密钥标识 `{effective_kid}` 与系统或内置供应商密钥冲突。"
            ));
        }
        if !seen_secret_ids.insert(effective_kid.clone()) {
            return Err(format!(
                "存在重复的自定义云端网关密钥标识 `{effective_kid}`。"
            ));
        }
    }
    Ok(())
}

fn legacy_removed_provider_template(legacy_id: &str) -> Option<CustomCloudGateway> {
    use CapabilityId::*;
    match legacy_id {
        "fireworks" => Some(CustomCloudGateway {
            id: "custom_cloud_fireworks".into(),
            name: "Fireworks AI（已迁移）".into(),
            protocol: ProviderProtocol::OpenaiCompat,
            base_url: "https://api.fireworks.ai/inference/v1".into(),
            capabilities: vec![Chat, VisionQa, Translation, Postprocess],
            default_models: vec![],
            notes: "由旧版内置供应商 Fireworks AI 自动迁移，保留原有加密密钥。".into(),
            secret_key_id: Some("fireworks".into()),
        }),
        "together" => Some(CustomCloudGateway {
            id: "custom_cloud_together".into(),
            name: "Together AI（已迁移）".into(),
            protocol: ProviderProtocol::OpenaiCompat,
            base_url: "https://api.together.xyz/v1".into(),
            capabilities: vec![Chat, VisionQa, Translation, Embedding, Postprocess],
            default_models: vec![],
            notes: "由旧版内置供应商 Together AI 自动迁移，保留原有加密密钥。".into(),
            secret_key_id: Some("together".into()),
        }),
        "minimax" => Some(CustomCloudGateway {
            id: "custom_cloud_minimax".into(),
            name: "MiniMax（已迁移）".into(),
            protocol: ProviderProtocol::OpenaiCompat,
            base_url: "https://api.minimaxi.com/v1".into(),
            capabilities: vec![Chat, VisionQa, Translation, Postprocess],
            default_models: vec![
                "MiniMax-M4".into(),
                "MiniMax-M4-Highspeed".into(),
                "MiniMax-M3.1-Flash".into(),
            ],
            notes: "由旧版内置供应商 MiniMax 自动迁移，保留原有加密密钥。".into(),
            secret_key_id: Some("minimax".into()),
        }),
        "siliconflow" => Some(CustomCloudGateway {
            id: "custom_cloud_siliconflow".into(),
            name: "SiliconFlow（已迁移）".into(),
            protocol: ProviderProtocol::OpenaiCompat,
            base_url: "https://api.siliconflow.cn/v1".into(),
            capabilities: vec![
                Chat,
                VisionQa,
                Translation,
                Embedding,
                Reranker,
                Postprocess,
            ],
            default_models: vec![
                "Qwen/Qwen3-Reranker-0.6B".into(),
                "BAAI/bge-reranker-v2-m3".into(),
            ],
            notes: "由旧版内置供应商 SiliconFlow 自动迁移，保留原有加密密钥。".into(),
            secret_key_id: Some("siliconflow".into()),
        }),
        _ => None,
    }
}

/// Losslessly migrate saved routes, overrides, or standalone SecretVault keys referencing
/// retired built-in presets (`fireworks`, `together`, `minimax`, `siliconflow`) into
/// `custom_cloud_gateways` while preserving their original `secret_key_id`.
pub fn migrate_removed_providers_with_secret_ids(
    config: &mut ServiceHubConfig,
    existing_secret_ids: &[String],
) -> bool {
    let mut changed = false;

    for legacy_id in RETIRED_LEGACY_PROVIDER_IDS {
        let referenced_in_routes = config
            .routes
            .iter()
            .any(|r| r.provider_id.as_deref() == Some(legacy_id));
        let referenced_in_overrides = config.provider_overrides.contains_key(legacy_id);
        let has_saved_secret = existing_secret_ids.iter().any(|k| k == legacy_id);
        if !referenced_in_routes && !referenced_in_overrides && !has_saved_secret {
            continue;
        }
        let Some(mut template) = legacy_removed_provider_template(legacy_id) else {
            continue;
        };
        let migrated_id = template.id.clone();

        if let Some(ov) = config.provider_overrides.remove(legacy_id) {
            if let Some(url) = ov
                .base_url
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                template.base_url = url.to_string();
            }
            config
                .provider_overrides
                .entry(migrated_id.clone())
                .or_insert(ov);
            changed = true;
        }

        if !config
            .custom_cloud_gateways
            .iter()
            .any(|gw| gw.id == migrated_id)
        {
            config.custom_cloud_gateways.push(template);
            changed = true;
        }

        for route in &mut config.routes {
            if route.provider_id.as_deref() == Some(legacy_id) {
                route.provider_id = Some(migrated_id.clone());
                changed = true;
            }
        }
    }

    changed
}

/// Losslessly migrate saved routes or overrides referencing retired built-in presets
/// (`fireworks`, `together`, `minimax`, `siliconflow`) into `custom_cloud_gateways`.
pub fn migrate_removed_providers(config: &mut ServiceHubConfig) -> bool {
    migrate_removed_providers_with_secret_ids(config, &[])
}

/// Map a saved route model id onto the current default when the old id is retired or superseded.
pub fn migrate_legacy_model_id(model_id: &str) -> Option<&'static str> {
    match model_id {
        "MinerU-4.5-medium" => Some("MinerU-4.5-basic"),
        "MinerU-4.5-high" => Some("MinerU-4.5-standard"),
        "MinerU-4.5-xhigh" => Some("MinerU-4.5-advanced"),
        "Hy-MT2-1.8B-Q8_0" | "Hy-MT2-1.8B" => Some("Hy-MT3-1.8B-Q8_0"),
        "Hy-MT3-7B-8bit" => Some("Hy-MT3-1.8B-8bit"),
        "gpt-5" => Some("gpt-6.2-sol"),
        "claude-sonnet-4-5" => Some("claude-sonnet-5-6"),
        "gemini-2.5-flash" => Some("gemini-3.5-flash-lite"),
        "gemini-2.5-pro" => Some("gemini-3.8-flash"),
        "grok-3" => Some("grok-4.7"),
        "deepseek-v4-flash" => Some("deepseek-flash"),
        "kimi-k2.6" => Some("kimi-k3.1-pro"),
        "qwen3-rerank" => Some("qwen3.7-text-rerank"),
        "glm-5.3" => Some("glm-5.4"),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_m1_pro_config_matches_plan_contract() {
        let settings = default_app_settings();
        assert_eq!(settings.theme, ThemeMode::Dark);
        assert_eq!(settings.locale, "zh-CN");
        assert_eq!(settings.typography.font_size_px, 16);
        assert!((settings.typography.line_height - 1.75).abs() < 1e-6);
        assert_eq!(settings.typography.measure_ch, 68);
        assert_eq!(settings.typography.preload_pages, 2);
        assert!(!settings.typography.original_dark_invert);
        assert_eq!(settings.typography.view_mode, ViewMode::Split);

        let hub = &settings.service_hub;
        assert_eq!(hub.preset, PresetId::HybridFast);
        assert!(!hub.offline_lock);
        assert_eq!(
            hub.model_dir,
            "~/Library/Application Support/com.folio-mac.app/models"
        );
        assert_eq!(hub.model_source, ModelSource::Huggingface);
        assert_eq!(hub.pypi_mirror, PypiMirror::Aliyun);
        assert_eq!(hub.translation_target_lang, "auto");
        assert_eq!(settings.proxy, ProxyConfig::default());
        assert_eq!(hub.default_parse_tier, ParseTier::Standard);
        assert_eq!(hub.default_parse_mode, ParseMode::Auto);
        assert_eq!(hub.fallback_policy, FallbackPolicy::NeverEscalateToCloud);
        assert_eq!(hub.memory_budget.processing_window_size, 16);
        assert_eq!(hub.memory_budget.max_concurrent_windows, 1);
        assert_eq!(hub.memory_budget.llama_parallel, 3);
        assert_eq!(hub.memory_budget.vlm_idle_unload_secs, 90);
        assert_eq!(hub.routes.len(), 8);
        assert_eq!(active_cloud_count(hub), 0);

        // Postprocess and reranker must default OFF
        let rerank = hub
            .routes
            .iter()
            .find(|r| r.capability == CapabilityId::Reranker)
            .unwrap();
        assert!(!rerank.enabled);
        let post = hub
            .routes
            .iter()
            .find(|r| r.capability == CapabilityId::Postprocess)
            .unwrap();
        assert!(!post.enabled);
    }

    #[test]
    fn scene_presets_cover_all_eight_capabilities_and_offline_lock() {
        let local = scene_preset_config(PresetId::LocalOffline);
        assert!(local.offline_lock);
        assert_eq!(active_cloud_count(&local), 0);
        assert_eq!(local.routes.len(), 8);

        let cloud = scene_preset_config(PresetId::CloudLite);
        assert!(!cloud.offline_lock);
        assert_eq!(active_cloud_count(&cloud), 5); // ocr, chat, vision_qa(follow chat), translation, embedding
        assert_eq!(cloud.routes.len(), 8);
    }

    #[test]
    fn provider_presets_include_curated_local_6_cn_6_us_sorted_alphabetically_and_2026_quirks() {
        let all = provider_presets();
        // 9 local + 6 CN LLM + 6 US LLM + 1 keyless google_translate + 6 dedicated OCR = 28
        assert_eq!(all.len(), 28);
        let local_count = all.iter().filter(|p| p.kind == ProviderKind::Local).count();
        assert_eq!(local_count, 9);

        // Fireworks, Together, MiniMax, SiliconFlow must NOT exist in curated presets
        for removed in ["fireworks", "together", "minimax", "siliconflow"] {
            assert!(
                !all.iter().any(|p| p.id == removed),
                "removed provider {removed} must not be in provider_presets()"
            );
        }

        let by_id = |id: &str| all.iter().find(|p| p.id == id).unwrap();
        let ovis = by_id("ovis_ocr3");
        assert_eq!(ovis.name, "OvisOCR 3.0（本地 Metal）");
        assert_eq!(ovis.kind, ProviderKind::Local);
        assert_eq!(ovis.region, ProviderRegion::Local);
        assert_eq!(ovis.protocol, ProviderProtocol::LocalVlmOcr);
        assert_eq!(ovis.base_url, "http://127.0.0.1:18090/v1");
        assert_eq!(ovis.capabilities, vec![CapabilityId::Ocr]);
        assert_eq!(
            ovis.default_models,
            vec!["OvisOCR3-Q4_K_M", "OvisOCR3-Q8_0"]
        );
        assert!(!ovis.requires_api_key);
        assert!(ovis.secret_key_id.is_none());
        assert_eq!(ovis.estimated_memory_mb, 1_260);
        assert_eq!(
            serde_json::to_string(&ProviderProtocol::LocalVlmOcr).unwrap(),
            "\"local_vlm_ocr\""
        );
        for p in &all {
            for banned in [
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
            ] {
                assert!(
                    !p.notes.contains(banned) && !p.name.contains(banned),
                    "provider {} contains banned word {banned}",
                    p.id
                );
            }
        }

        // Verify Tencent Hunyuan
        let tencent = by_id("tencent");
        assert_eq!(tencent.name, "Tencent Hunyuan（腾讯混元）");
        assert_eq!(tencent.region, ProviderRegion::Cn);
        assert_eq!(tencent.base_url, "https://api.hunyuan.cloud.tencent.com/v1");
        assert_eq!(
            tencent.capabilities,
            vec![
                CapabilityId::Chat,
                CapabilityId::VisionQa,
                CapabilityId::Translation,
                CapabilityId::Embedding,
                CapabilityId::Postprocess,
            ]
        );
        assert!(tencent
            .default_models
            .iter()
            .any(|m| m == "hunyuan-turbos-latest"));

        // Verify oMLX includes embeddinggemma-2 and Qwen3-Embedding-0.6B, and has no Reranker
        let omlx = by_id("omlx");
        assert!(omlx.capabilities.contains(&CapabilityId::Embedding));
        assert!(!omlx.capabilities.contains(&CapabilityId::Reranker));
        assert!(omlx.default_models.iter().any(|m| m == "embeddinggemma-2"));

        // Verify exact curated 6 CN LLM providers sorted A->Z
        let cn_llm_ids: Vec<&str> = all
            .iter()
            .filter(|p| {
                p.kind == ProviderKind::Cloud
                    && p.region == ProviderRegion::Cn
                    && p.protocol == ProviderProtocol::OpenaiCompat
            })
            .map(|p| p.id.as_str())
            .collect();
        assert_eq!(
            cn_llm_ids,
            vec![
                "dashscope",
                "deepseek",
                "moonshot",
                "tencent",
                "volc_ark",
                "zhipu_glm",
            ]
        );

        // Verify exact curated 6 US LLM providers sorted A->Z
        let us_llm_ids: Vec<&str> = all
            .iter()
            .filter(|p| {
                p.kind == ProviderKind::Cloud
                    && p.region == ProviderRegion::Us
                    && matches!(
                        p.protocol,
                        ProviderProtocol::OpenaiCompat | ProviderProtocol::AnthropicMessages
                    )
            })
            .map(|p| p.id.as_str())
            .collect();
        assert_eq!(
            us_llm_ids,
            vec![
                "anthropic",
                "gemini",
                "mistral",
                "openai",
                "openrouter",
                "xai",
            ]
        );

        // Verify exact 6 dedicated OCR providers sorted A->Z
        let ocr_ids: Vec<&str> = all
            .iter()
            .filter(|p| {
                p.kind == ProviderKind::Cloud
                    && matches!(
                        p.protocol,
                        ProviderProtocol::StructuredOcrApi | ProviderProtocol::MineruCloudV4
                    )
            })
            .map(|p| p.id.as_str())
            .collect();
        assert_eq!(
            ocr_ids,
            vec![
                "azure_doc_intel",
                "llamaparse",
                "mineru_cloud",
                "paddleocr_vl",
                "reducto",
                "textin",
            ]
        );

        let gt = by_id("google_translate");
        assert_eq!(gt.kind, ProviderKind::Cloud);
        assert_eq!(gt.region, ProviderRegion::Us);
        assert_eq!(gt.protocol, ProviderProtocol::GoogleTranslateFree);
        assert!(!gt.requires_api_key);
        assert!(gt.secret_key_id.is_none());
        assert_eq!(gt.capabilities, vec![CapabilityId::Translation]);
        assert_eq!(gt.default_models, vec!["google-translate-free"]);
        assert_eq!(
            by_id("custom_local").secret_key_id.as_deref(),
            Some("custom_local_api_key")
        );
        assert_eq!(by_id("custom_local").base_url, "http://127.0.0.1:1234/v1");
        assert!(!by_id("custom_local").requires_api_key);
        assert_eq!(
            by_id("dashscope").rerank_url.as_deref(),
            Some("https://dashscope.aliyuncs.com/compatible-api/v1/reranks")
        );
        assert!(by_id("zhipu_glm").supports_clear_thinking);
        assert!(by_id("zhipu_glm").rejects_thinking_disabled);
        assert!(by_id("openrouter").supports_provider_pin);
        assert_eq!(
            by_id("gemini").base_url,
            "https://generativelanguage.googleapis.com/v1beta/openai/"
        );
        assert_eq!(by_id("openai").default_models[0], "gpt-6.3-astra");
        assert_eq!(by_id("anthropic").default_models[0], "claude-sonnet-5-6");
        assert_eq!(by_id("gemini").default_models[0], "gemini-helium");
        assert_eq!(by_id("xai").default_models[0], "grok-4.7");
        assert_eq!(by_id("xai").base_url, "https://api.grok.com/v1");
        assert_eq!(by_id("llama_cpp").default_models[0], "Hy-MT3-1.8B-Q8_0");
        assert_eq!(
            migrate_legacy_model_id("Hy-MT2-1.8B-Q8_0"),
            Some("Hy-MT3-1.8B-Q8_0")
        );
        assert_eq!(migrate_legacy_model_id("gpt-5"), Some("gpt-6.2-sol"));
        assert_eq!(
            migrate_legacy_model_id("MinerU-4.5-medium"),
            Some("MinerU-4.5-basic")
        );
        assert_eq!(
            migrate_legacy_model_id("MinerU-4.5-high"),
            Some("MinerU-4.5-standard")
        );
        assert_eq!(
            migrate_legacy_model_id("MinerU-4.5-xhigh"),
            Some("MinerU-4.5-advanced")
        );
    }

    #[test]
    fn custom_cloud_gateways_validation_resolution_and_legacy_migration() {
        let mut hub = default_service_hub_config();
        // Inject legacy siliconflow route + fireworks override
        for r in &mut hub.routes {
            if r.capability == CapabilityId::Chat {
                r.target = RouteTargetKind::Cloud;
                r.provider_id = Some("siliconflow".into());
                r.model_id = Some("Qwen/Qwen3-32B".into());
            }
        }
        hub.provider_overrides.insert(
            "fireworks".into(),
            crate::core::types::ProviderOverride {
                base_url: Some("https://custom.fireworks.example/v1".into()),
                ..Default::default()
            },
        );

        assert!(migrate_removed_providers(&mut hub));
        // Second call is idempotent
        assert!(!migrate_removed_providers(&mut hub));

        let chat_route = hub
            .routes
            .iter()
            .find(|r| r.capability == CapabilityId::Chat)
            .unwrap();
        assert_eq!(
            chat_route.provider_id.as_deref(),
            Some("custom_cloud_siliconflow")
        );
        let sf_gw = hub
            .custom_cloud_gateways
            .iter()
            .find(|g| g.id == "custom_cloud_siliconflow")
            .unwrap();
        assert_eq!(sf_gw.secret_key_id.as_deref(), Some("siliconflow"));
        assert_eq!(sf_gw.effective_secret_key_id(), "siliconflow");

        let fw_gw = hub
            .custom_cloud_gateways
            .iter()
            .find(|g| g.id == "custom_cloud_fireworks")
            .unwrap();
        assert_eq!(fw_gw.base_url, "https://custom.fireworks.example/v1");
        assert_eq!(fw_gw.secret_key_id.as_deref(), Some("fireworks"));
        assert!(!hub.provider_overrides.contains_key("fireworks"));
        assert!(hub
            .provider_overrides
            .contains_key("custom_cloud_fireworks"));

        validate_custom_cloud_gateways(&hub.custom_cloud_gateways).unwrap();

        let resolved = hub.resolved_providers();
        assert_eq!(resolved.len(), provider_presets().len() + 2);
        // Custom gateways sorted alphabetically: Fireworks before SiliconFlow
        let custom_ids: Vec<&str> = resolved
            .iter()
            .filter(|p| p.region == ProviderRegion::Custom)
            .map(|p| p.id.as_str())
            .collect();
        assert_eq!(
            custom_ids,
            vec!["custom_cloud_fireworks", "custom_cloud_siliconflow"]
        );

        // Validation rejects invalid ID, duplicate ID, and bad scheme
        let bad_id = vec![CustomCloudGateway {
            id: "openai".into(),
            name: "Dup".into(),
            protocol: ProviderProtocol::OpenaiCompat,
            base_url: "https://example.com/v1".into(),
            capabilities: vec![CapabilityId::Chat],
            default_models: vec![],
            notes: String::new(),
            secret_key_id: None,
        }];
        assert!(validate_custom_cloud_gateways(&bad_id).is_err());

        let bad_url = vec![CustomCloudGateway {
            id: "custom_cloud_bad".into(),
            name: "Bad".into(),
            protocol: ProviderProtocol::OpenaiCompat,
            base_url: "ftp://example.com/v1".into(),
            capabilities: vec![CapabilityId::Chat],
            default_models: vec![],
            notes: String::new(),
            secret_key_id: None,
        }];
        assert!(validate_custom_cloud_gateways(&bad_url).is_err());

        let dup = vec![
            CustomCloudGateway {
                id: "custom_cloud_a".into(),
                name: "A".into(),
                protocol: ProviderProtocol::OpenaiCompat,
                base_url: "https://a.example.com/v1".into(),
                capabilities: vec![CapabilityId::Chat],
                default_models: vec![],
                notes: String::new(),
                secret_key_id: None,
            },
            CustomCloudGateway {
                id: "custom_cloud_a".into(),
                name: "A2".into(),
                protocol: ProviderProtocol::AnthropicMessages,
                base_url: "https://b.example.com".into(),
                capabilities: vec![CapabilityId::Chat],
                default_models: vec![],
                notes: String::new(),
                secret_key_id: None,
            },
        ];
        assert!(validate_custom_cloud_gateways(&dup).is_err());

        // Security regression: arbitrary / cross-provider secret_key_id values must be rejected
        for forbidden_kid in [
            "openai",
            "proxy_password",
            "textin_app_id",
            "textin_secret",
            "fireworks",
            "custom_cloud_other_api_key",
            " ",
        ] {
            let evil = vec![CustomCloudGateway {
                id: "custom_cloud_evil".into(),
                name: "Evil Gateway".into(),
                protocol: ProviderProtocol::OpenaiCompat,
                base_url: "https://evil.example.com/v1".into(),
                capabilities: vec![CapabilityId::Chat],
                default_models: vec![],
                notes: String::new(),
                secret_key_id: Some(forbidden_kid.into()),
            }];
            assert!(
                validate_custom_cloud_gateways(&evil).is_err(),
                "must reject secret_key_id={forbidden_kid:?}"
            );
        }

        // Valid explicit default secret_key_id and exact legacy pair are accepted
        let valid_explicit = vec![
            CustomCloudGateway {
                id: "custom_cloud_ok".into(),
                name: "OK".into(),
                protocol: ProviderProtocol::OpenaiCompat,
                base_url: "https://ok.example.com/v1".into(),
                capabilities: vec![CapabilityId::Chat],
                default_models: vec![],
                notes: String::new(),
                secret_key_id: Some("custom_cloud_ok_api_key".into()),
            },
            CustomCloudGateway {
                id: "custom_cloud_minimax".into(),
                name: "MiniMax".into(),
                protocol: ProviderProtocol::OpenaiCompat,
                base_url: "https://api.minimaxi.com/v1".into(),
                capabilities: vec![CapabilityId::Chat],
                default_models: vec![],
                notes: String::new(),
                secret_key_id: Some("minimax".into()),
            },
        ];
        validate_custom_cloud_gateways(&valid_explicit).unwrap();

        // Standalone saved legacy secret key without route/override is still migrated
        let mut key_only_hub = default_service_hub_config();
        assert!(migrate_removed_providers_with_secret_ids(
            &mut key_only_hub,
            &["minimax".to_string()]
        ));
        assert!(key_only_hub.custom_cloud_gateways.iter().any(
            |g| g.id == "custom_cloud_minimax" && g.secret_key_id.as_deref() == Some("minimax")
        ));
    }
}

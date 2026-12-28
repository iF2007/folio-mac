use crate::core::types::{
    default_translation_target_lang, AppSettings, CapabilityId, CapabilityRoute, FallbackPolicy,
    MemoryBudget, ModelSource, ParseMode, ParseTier, PresetId, ProviderKind, ProviderProfile,
    ProviderProtocol, ProviderRegion, ProxyConfig, PypiMirror, ReaderTypography, RouteTargetKind,
    ServiceHubConfig, ThemeMode, ViewMode,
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
        llama_parallel: 2,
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

/// Apple Silicon local runtime presets, including a user-configured OpenAI-compatible gateway.
pub fn local_runtime_presets() -> Vec<ProviderProfile> {
    vec![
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
            notes: "ONNX 小模型（433 MB）+ Q8_0 视觉模型，窗口 16 页，空闲 90 秒卸载。".into(),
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
            estimated_memory_mb: 1_390,
            supports_clear_thinking: false,
            rejects_thinking_disabled: false,
            supports_provider_pin: false,
            notes: "0.8B 轻量本地视觉 OCR（Q4_K_M + BF16 视觉，703 MB），复用本机 llama-server Metal，支持公式、表格、双栏与离线运行。".into(),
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
            default_models: vec!["embeddinggemma-2".into()],
            secret_key_id: None,
            requires_api_key: false,
            estimated_memory_mb: 256,
            supports_clear_thinking: false,
            rejects_thinking_disabled: false,
            supports_provider_pin: false,
            notes: "支持 OpenAI / Anthropic 协议与 SSD KV 前缀缓存。".into(),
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
            notes: "Metal Q8_0，默认 --parallel 2，兼容标准 GGUF 权重。".into(),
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
            notes: "Apple Silicon MLX 8-bit 文本推理服务。".into(),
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
            notes: "进阶 8-bit 视觉模型后端，约占 1.76 GB 内存。".into(),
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
            notes: "复用本机 Ollama 服务；无原生 /rerank 接口。".into(),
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
            notes: "支持 Chat Completions 与 Responses 协议，可配置端点 URL、模型、可选 API Key、自定义请求头与额外请求体。".into(),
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
            notes: "memmap2 只读映射，支持 MDict v1.2 / v2.0 词库。".into(),
        },
    ]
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

/// Complete provider registry: 8 local runtimes + 7 CN + 8 US cloud LLM/API providers
/// + dedicated cloud OCR presets (Survey 3 §1 & §2.5).
pub fn provider_presets() -> Vec<ProviderProfile> {
    use CapabilityId::*;
    use ProviderProtocol::*;
    use ProviderRegion::{Cn, Us};

    let mut providers = local_runtime_presets();

    let mut dashscope = cloud_profile(
        "dashscope",
        "阿里云 Qwen / DashScope",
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
        "智谱 GLM（Z.ai）",
        Cn,
        OpenaiCompat,
        "https://open.bigmodel.cn/api/paas/v4",
        &[Ocr, Chat, VisionQa, Translation, Postprocess],
        &["glm-5.4", "glm-5.3-flash", "zai-org/glm-ocr"],
        "支持 clear_thinking 裁剪；GLM-5.4 不接受 thinking.type=disabled。",
    );
    zhipu_glm.supports_clear_thinking = true;
    zhipu_glm.rejects_thinking_disabled = true;

    let mut siliconflow = cloud_profile(
        "siliconflow",
        "硅基流动 SiliconFlow",
        Cn,
        OpenaiCompat,
        "https://api.siliconflow.cn/v1",
        &[
            Chat,
            VisionQa,
            Translation,
            Embedding,
            Reranker,
            Postprocess,
        ],
        &["Qwen/Qwen3-Reranker-0.6B", "BAAI/bge-reranker-v2-m3"],
        "聚合对话、向量与重排（/v1/rerank）。",
    );
    siliconflow.rerank_url = Some("https://api.siliconflow.cn/v1/rerank".into());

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
        "合合 TextIn xParse",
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

    // 7 CN + 9 US cloud LLM/service providers + 6 dedicated structured OCR cloud presets
    providers.extend([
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
        dashscope,
        zhipu_glm,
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
            "volc_ark",
            "火山引擎豆包（Ark）",
            Cn,
            OpenaiCompat,
            "https://ark.cn-beijing.volces.com/api/v3",
            &[Chat, VisionQa, Translation, Postprocess],
            &[],
            "需填写控制台部署的推理接入点 ID（ep-...）。",
        ),
        cloud_profile(
            "minimax",
            "MiniMax",
            Cn,
            OpenaiCompat,
            "https://api.minimaxi.com/v1",
            &[Chat, VisionQa, Translation, Postprocess],
            &["MiniMax-M4", "MiniMax-M4-Highspeed", "MiniMax-M3.1-Flash"],
            "M3/M4 支持视觉输入，推理内容通过 reasoning_content 返回。",
        ),
        siliconflow,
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
            "xai",
            "xAI Grok",
            Us,
            OpenaiCompat,
            "https://api.grok.com/v1",
            &[Chat, VisionQa, Translation, Postprocess],
            &["grok-4.7"],
            "OpenAI 兼容接口，支持视觉与推理。",
        ),
        openrouter,
        cloud_profile(
            "fireworks",
            "Fireworks AI",
            Us,
            OpenaiCompat,
            "https://api.fireworks.ai/inference/v1",
            &[Chat, VisionQa, Translation, Postprocess],
            &[],
            "开放权重高速推理，OpenAI 兼容。",
        ),
        cloud_profile(
            "together",
            "Together AI",
            Us,
            OpenaiCompat,
            "https://api.together.xyz/v1",
            &[Chat, VisionQa, Translation, Embedding, Postprocess],
            &[],
            "开放权重推理与向量服务。",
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
        google_translate,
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
        textin,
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
            "reducto",
            "Reducto Parse",
            Us,
            StructuredOcrApi,
            "https://platform.reducto.ai",
            &[Ocr],
            &["r-1", "r-1-mini"],
            "返回已归一化 [0,1] 坐标；大文档通过 result.url 拉取。",
        ),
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
    ]);

    providers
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
        assert_eq!(hub.memory_budget.llama_parallel, 2);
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
    fn provider_presets_include_7_local_7_cn_8_us_and_2026_quirks() {
        let all = provider_presets();
        assert_eq!(all.len(), 31);
        let local_count = all.iter().filter(|p| p.kind == ProviderKind::Local).count();
        assert_eq!(local_count, 9);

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
        assert_eq!(ovis.estimated_memory_mb, 1_390);
        assert_eq!(
            serde_json::to_string(&ProviderProtocol::LocalVlmOcr).unwrap(),
            "\"local_vlm_ocr\""
        );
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
                !ovis.notes.contains(banned),
                "ovis_ocr3 notes contains banned word {banned}"
            );
        }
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

        for us_id in [
            "openai",
            "anthropic",
            "gemini",
            "xai",
            "openrouter",
            "fireworks",
            "together",
            "mistral",
        ] {
            assert_eq!(by_id(us_id).region, ProviderRegion::Us, "{us_id}");
        }
        for cn_id in [
            "deepseek",
            "dashscope",
            "zhipu_glm",
            "moonshot",
            "volc_ark",
            "minimax",
            "siliconflow",
        ] {
            assert_eq!(by_id(cn_id).region, ProviderRegion::Cn, "{cn_id}");
        }
    }
}

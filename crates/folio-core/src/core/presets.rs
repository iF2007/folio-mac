use crate::core::types::{
    AppSettings, CapabilityId, CapabilityRoute, FallbackPolicy, MemoryBudget, ModelSource,
    ParseMode, ParseTier, PresetId, ProviderKind, ProviderProfile, ProviderProtocol,
    ProviderRegion, ReaderTypography, RouteTargetKind, ServiceHubConfig, ThemeMode, ViewMode,
};

/// Count how many enabled capability routes currently target a cloud provider.
pub fn active_cloud_count(config: &ServiceHubConfig) -> usize {
    let chat_is_cloud = config
        .routes
        .iter()
        .any(|r| r.capability == CapabilityId::Chat && r.enabled && r.target == RouteTargetKind::Cloud);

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
                route(CapabilityId::Ocr, true, RouteTargetKind::Local, Some("mineru_local"), Some("MinerU-4.5-standard")),
                route(CapabilityId::Chat, true, RouteTargetKind::Local, Some("omlx"), None),
                route(CapabilityId::VisionQa, true, RouteTargetKind::FollowChat, None, None),
                route(CapabilityId::Translation, true, RouteTargetKind::Local, Some("llama_cpp"), Some("Hy-MT2-1.8B-Q8_0")),
                route(CapabilityId::Embedding, true, RouteTargetKind::Local, Some("omlx"), Some("embeddinggemma-2")),
                route(CapabilityId::Reranker, false, RouteTargetKind::Disabled, None, None),
                route(CapabilityId::Dictionary, true, RouteTargetKind::Local, Some("mdx_local"), None),
                route(CapabilityId::Postprocess, false, RouteTargetKind::Disabled, None, None),
            ];
            cfg.memory_budget.estimated_active_mb = 6_080;
        }
        PresetId::HybridFast => {
            cfg.offline_lock = false;
            cfg.fallback_policy = FallbackPolicy::NeverEscalateToCloud;
            // Default out-of-the-box config (plan §1.4): no cloud API key pre-configured,
            // local MinerU + EmbeddingGemma 2 + local .mdx; chat/vision/translation wait for
            // user to add a cloud provider or connect local oMLX.
            cfg.routes = vec![
                route(CapabilityId::Ocr, true, RouteTargetKind::Local, Some("mineru_local"), Some("MinerU-4.5-standard")),
                route(CapabilityId::Chat, true, RouteTargetKind::Local, Some("omlx"), None),
                route(CapabilityId::VisionQa, true, RouteTargetKind::FollowChat, None, None),
                route(CapabilityId::Translation, true, RouteTargetKind::FollowChat, None, None),
                route(CapabilityId::Embedding, true, RouteTargetKind::Local, Some("omlx"), Some("embeddinggemma-2")),
                route(CapabilityId::Reranker, false, RouteTargetKind::Disabled, None, None),
                route(CapabilityId::Dictionary, true, RouteTargetKind::Local, Some("mdx_local"), None),
                route(CapabilityId::Postprocess, false, RouteTargetKind::Disabled, None, None),
            ];
            cfg.memory_budget.estimated_active_mb = 4_180;
        }
        PresetId::CloudLite => {
            cfg.offline_lock = false;
            cfg.fallback_policy = FallbackPolicy::NeverEscalateToCloud;
            cfg.routes = vec![
                route(CapabilityId::Ocr, true, RouteTargetKind::Cloud, Some("mineru_cloud"), Some("vlm")),
                route(CapabilityId::Chat, true, RouteTargetKind::Cloud, Some("deepseek"), Some("deepseek-v4-pro")),
                route(CapabilityId::VisionQa, true, RouteTargetKind::FollowChat, None, None),
                route(CapabilityId::Translation, true, RouteTargetKind::Cloud, Some("deepseek"), Some("deepseek-v4-flash")),
                route(CapabilityId::Embedding, true, RouteTargetKind::Cloud, Some("openai"), Some("text-embedding-3-small")),
                route(CapabilityId::Reranker, false, RouteTargetKind::Disabled, None, None),
                route(CapabilityId::Dictionary, true, RouteTargetKind::Local, Some("mdx_local"), None),
                route(CapabilityId::Postprocess, false, RouteTargetKind::Disabled, None, None),
            ];
            cfg.memory_budget.estimated_active_mb = 24;
        }
        PresetId::Custom => {}
    }
    cfg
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
        model_dir: "~/Library/Application Support/Folio/models".to_string(),
        model_source: ModelSource::Huggingface,
        default_parse_tier: ParseTier::Standard,
        default_parse_mode: ParseMode::Auto,
        image_analysis_enabled: true,
        citation_validation_enabled: true,
        latex_shield_enabled: true,
        fallback_policy: FallbackPolicy::NeverEscalateToCloud,
        memory_budget: default_memory_budget_m1_pro_16gb(),
        routes: vec![
            route(CapabilityId::Ocr, true, RouteTargetKind::Local, Some("mineru_local"), Some("MinerU-4.5-standard")),
            route(CapabilityId::Chat, true, RouteTargetKind::Local, Some("omlx"), None),
            route(CapabilityId::VisionQa, true, RouteTargetKind::FollowChat, None, None),
            route(CapabilityId::Translation, true, RouteTargetKind::FollowChat, None, None),
            route(CapabilityId::Embedding, true, RouteTargetKind::Local, Some("omlx"), Some("embeddinggemma-2")),
            route(CapabilityId::Reranker, false, RouteTargetKind::Disabled, None, None),
            route(CapabilityId::Dictionary, true, RouteTargetKind::Local, Some("mdx_local"), None),
            route(CapabilityId::Postprocess, false, RouteTargetKind::Disabled, None, None),
        ],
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
    }
}

/// All 7 Apple Silicon local runtime presets.
pub fn local_runtime_presets() -> Vec<ProviderProfile> {
    vec![
        ProviderProfile {
            id: "mineru_local".into(),
            name: "MinerU 4.5.3（本地 MPS）".into(),
            kind: ProviderKind::Local,
            region: ProviderRegion::Local,
            protocol: ProviderProtocol::MineruLocalV1,
            base_url: "http://127.0.0.1:8000/v1".into(),
            rerank_url: None,
            capabilities: vec![CapabilityId::Ocr],
            default_models: vec!["MinerU-4.5-standard".into(), "MinerU-4.5-basic".into(), "MinerU-4.5-flash".into(), "MinerU-4.5-advanced".into()],
            secret_key_id: Some("mineru_local_api_key".into()),
            requires_api_key: false,
            estimated_memory_mb: 3_900,
            supports_clear_thinking: false,
            rejects_thinking_disabled: false,
            supports_provider_pin: false,
            notes: "MPS 小模型（412 MB）+ Q8_0 视觉模型，窗口 16 页，空闲 90 秒卸载。".into(),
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
            default_models: vec!["Hy-MT2-1.8B-Q8_0".into(), "Qwen3-Embedding-0.6B-Q8_0".into(), "Qwen3-Reranker-0.6B-Q8_0".into()],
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
            capabilities: vec![CapabilityId::Chat, CapabilityId::Translation, CapabilityId::Postprocess],
            default_models: vec!["Hy-MT3-7B-8bit".into()],
            secret_key_id: None,
            requires_api_key: false,
            estimated_memory_mb: 4_800,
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
            capabilities: vec![CapabilityId::Chat, CapabilityId::VisionQa, CapabilityId::Translation, CapabilityId::Embedding],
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

/// Complete provider registry: 7 local runtimes + 7 CN + 8 US cloud LLM/API providers
/// + dedicated cloud OCR presets (Survey 3 §1 & §2.5).
pub fn provider_presets() -> Vec<ProviderProfile> {
    let mut providers = local_runtime_presets();

    // 7 CN cloud LLM/service providers
    providers.extend([
        ProviderProfile {
            id: "deepseek".into(),
            name: "DeepSeek".into(),
            kind: ProviderKind::Cloud,
            region: ProviderRegion::Cn,
            protocol: ProviderProtocol::OpenaiCompat,
            base_url: "https://api.deepseek.com/v1".into(),
            rerank_url: None,
            capabilities: vec![CapabilityId::Chat, CapabilityId::Translation, CapabilityId::Postprocess],
            default_models: vec!["deepseek-v4-pro".into(), "deepseek-v4-flash".into()],
            secret_key_id: Some("deepseek".into()),
            requires_api_key: true,
            estimated_memory_mb: 0,
            supports_clear_thinking: false,
            rejects_thinking_disabled: false,
            supports_provider_pin: false,
            notes: "支持 reasoning_content 思考流；工作日高峰计费为离峰 2 倍。".into(),
        },
        ProviderProfile {
            id: "dashscope".into(),
            name: "阿里云 Qwen / DashScope".into(),
            kind: ProviderKind::Cloud,
            region: ProviderRegion::Cn,
            protocol: ProviderProtocol::OpenaiCompat,
            base_url: "https://dashscope.aliyuncs.com/compatible-mode/v1".into(),
            rerank_url: Some("https://dashscope.aliyuncs.com/compatible-api/v1/reranks".into()),
            capabilities: vec![
                CapabilityId::Ocr,
                CapabilityId::Chat,
                CapabilityId::VisionQa,
                CapabilityId::Translation,
                CapabilityId::Embedding,
                CapabilityId::Reranker,
                CapabilityId::Postprocess,
            ],
            default_models: vec![
                "qwen-vl-ocr-2025-11-20".into(),
                "qwen3.7-text-embedding".into(),
                "text-embedding-v4".into(),
                "qwen3-rerank".into(),
            ],
            secret_key_id: Some("dashscope".into()),
            requires_api_key: true,
            estimated_memory_mb: 0,
            supports_clear_thinking: false,
            rejects_thinking_disabled: false,
            supports_provider_pin: false,
            notes: "重排接口使用复数路径 /compatible-api/v1/reranks。".into(),
        },
        ProviderProfile {
            id: "zhipu_glm".into(),
            name: "智谱 GLM（Z.ai）".into(),
            kind: ProviderKind::Cloud,
            region: ProviderRegion::Cn,
            protocol: ProviderProtocol::OpenaiCompat,
            base_url: "https://open.bigmodel.cn/api/paas/v4".into(),
            rerank_url: None,
            capabilities: vec![
                CapabilityId::Ocr,
                CapabilityId::Chat,
                CapabilityId::VisionQa,
                CapabilityId::Translation,
                CapabilityId::Postprocess,
            ],
            default_models: vec!["glm-5.3".into(), "glm-5.3-flash".into(), "zai-org/glm-ocr".into()],
            secret_key_id: Some("zhipu_glm".into()),
            requires_api_key: true,
            estimated_memory_mb: 0,
            supports_clear_thinking: true,
            rejects_thinking_disabled: true,
            supports_provider_pin: false,
            notes: "支持 clear_thinking 裁剪；GLM-5.3/5.4 不接受 thinking.type=disabled。".into(),
        },
        ProviderProfile {
            id: "moonshot".into(),
            name: "Moonshot Kimi".into(),
            kind: ProviderKind::Cloud,
            region: ProviderRegion::Cn,
            protocol: ProviderProtocol::OpenaiCompat,
            base_url: "https://api.moonshot.cn/v1".into(),
            rerank_url: None,
            capabilities: vec![CapabilityId::Chat, CapabilityId::Translation, CapabilityId::Postprocess],
            default_models: vec!["kimi-k3".into(), "kimi-k2.6".into()],
            secret_key_id: Some("moonshot".into()),
            requires_api_key: true,
            estimated_memory_mb: 0,
            supports_clear_thinking: false,
            rejects_thinking_disabled: false,
            supports_provider_pin: false,
            notes: "长上下文对话与推理，支持 stream_options.include_usage。".into(),
        },
        ProviderProfile {
            id: "volc_ark".into(),
            name: "火山引擎豆包（Ark）".into(),
            kind: ProviderKind::Cloud,
            region: ProviderRegion::Cn,
            protocol: ProviderProtocol::OpenaiCompat,
            base_url: "https://ark.cn-beijing.volces.com/api/v3".into(),
            rerank_url: None,
            capabilities: vec![CapabilityId::Chat, CapabilityId::VisionQa, CapabilityId::Translation, CapabilityId::Postprocess],
            default_models: vec![],
            secret_key_id: Some("volc_ark".into()),
            requires_api_key: true,
            estimated_memory_mb: 0,
            supports_clear_thinking: false,
            rejects_thinking_disabled: false,
            supports_provider_pin: false,
            notes: "需填写控制台部署的推理接入点 ID（ep-...）。".into(),
        },
        ProviderProfile {
            id: "minimax".into(),
            name: "MiniMax".into(),
            kind: ProviderKind::Cloud,
            region: ProviderRegion::Cn,
            protocol: ProviderProtocol::OpenaiCompat,
            base_url: "https://api.minimaxi.com/v1".into(),
            rerank_url: None,
            capabilities: vec![CapabilityId::Chat, CapabilityId::VisionQa, CapabilityId::Translation, CapabilityId::Postprocess],
            default_models: vec!["MiniMax-M4".into(), "MiniMax-M4-Highspeed".into(), "MiniMax-M3.1-Flash".into()],
            secret_key_id: Some("minimax".into()),
            requires_api_key: true,
            estimated_memory_mb: 0,
            supports_clear_thinking: false,
            rejects_thinking_disabled: false,
            supports_provider_pin: false,
            notes: "M3/M4 支持视觉输入，推理内容通过 reasoning_content 返回。".into(),
        },
        ProviderProfile {
            id: "siliconflow".into(),
            name: "硅基流动 SiliconFlow".into(),
            kind: ProviderKind::Cloud,
            region: ProviderRegion::Cn,
            protocol: ProviderProtocol::OpenaiCompat,
            base_url: "https://api.siliconflow.cn/v1".into(),
            rerank_url: Some("https://api.siliconflow.cn/v1/rerank".into()),
            capabilities: vec![
                CapabilityId::Chat,
                CapabilityId::VisionQa,
                CapabilityId::Translation,
                CapabilityId::Embedding,
                CapabilityId::Reranker,
                CapabilityId::Postprocess,
            ],
            default_models: vec!["Qwen/Qwen3-Reranker-0.6B".into(), "BAAI/bge-reranker-v2-m3".into()],
            secret_key_id: Some("siliconflow".into()),
            requires_api_key: true,
            estimated_memory_mb: 0,
            supports_clear_thinking: false,
            rejects_thinking_disabled: false,
            supports_provider_pin: false,
            notes: "聚合对话、向量与重排（/v1/rerank）。".into(),
        },
    ]);

    // 8 US cloud LLM providers
    providers.extend([
        ProviderProfile {
            id: "openai".into(),
            name: "OpenAI".into(),
            kind: ProviderKind::Cloud,
            region: ProviderRegion::Us,
            protocol: ProviderProtocol::OpenaiCompat,
            base_url: "https://api.openai.com/v1".into(),
            rerank_url: None,
            capabilities: vec![
                CapabilityId::Chat,
                CapabilityId::VisionQa,
                CapabilityId::Translation,
                CapabilityId::Embedding,
                CapabilityId::Postprocess,
            ],
            default_models: vec!["gpt-5".into(), "text-embedding-3-small".into()],
            secret_key_id: Some("openai".into()),
            requires_api_key: true,
            estimated_memory_mb: 0,
            supports_clear_thinking: false,
            rejects_thinking_disabled: false,
            supports_provider_pin: false,
            notes: "支持对话、视觉、reasoning_effort 与向量接口。".into(),
        },
        ProviderProfile {
            id: "anthropic".into(),
            name: "Anthropic Claude".into(),
            kind: ProviderKind::Cloud,
            region: ProviderRegion::Us,
            protocol: ProviderProtocol::AnthropicMessages,
            base_url: "https://api.anthropic.com".into(),
            rerank_url: None,
            capabilities: vec![CapabilityId::Chat, CapabilityId::VisionQa, CapabilityId::Translation, CapabilityId::Postprocess],
            default_models: vec!["claude-sonnet-4-5".into()],
            secret_key_id: Some("anthropic".into()),
            requires_api_key: true,
            estimated_memory_mb: 0,
            supports_clear_thinking: false,
            rejects_thinking_disabled: false,
            supports_provider_pin: false,
            notes: "原生 Messages API（x-api-key，anthropic-version: 2023-06-01）。".into(),
        },
        ProviderProfile {
            id: "gemini".into(),
            name: "Google Gemini".into(),
            kind: ProviderKind::Cloud,
            region: ProviderRegion::Us,
            protocol: ProviderProtocol::OpenaiCompat,
            base_url: "https://generativelanguage.googleapis.com/v1beta/openai/".into(),
            rerank_url: None,
            capabilities: vec![CapabilityId::Chat, CapabilityId::VisionQa, CapabilityId::Translation, CapabilityId::Postprocess],
            default_models: vec!["gemini-2.5-flash".into(), "gemini-2.5-pro".into()],
            secret_key_id: Some("gemini".into()),
            requires_api_key: true,
            estimated_memory_mb: 0,
            supports_clear_thinking: false,
            rejects_thinking_disabled: false,
            supports_provider_pin: false,
            notes: "Base URL 需保留末尾 /v1beta/openai/；部分 OpenAI 参数兼容。".into(),
        },
        ProviderProfile {
            id: "xai".into(),
            name: "xAI Grok".into(),
            kind: ProviderKind::Cloud,
            region: ProviderRegion::Us,
            protocol: ProviderProtocol::OpenaiCompat,
            base_url: "https://api.x.ai/v1".into(),
            rerank_url: None,
            capabilities: vec![CapabilityId::Chat, CapabilityId::VisionQa, CapabilityId::Translation, CapabilityId::Postprocess],
            default_models: vec!["grok-3".into()],
            secret_key_id: Some("xai".into()),
            requires_api_key: true,
            estimated_memory_mb: 0,
            supports_clear_thinking: false,
            rejects_thinking_disabled: false,
            supports_provider_pin: false,
            notes: "OpenAI 兼容接口，支持视觉与推理。".into(),
        },
        ProviderProfile {
            id: "openrouter".into(),
            name: "OpenRouter".into(),
            kind: ProviderKind::Cloud,
            region: ProviderRegion::Us,
            protocol: ProviderProtocol::OpenaiCompat,
            base_url: "https://openrouter.ai/api/v1".into(),
            rerank_url: None,
            capabilities: vec![CapabilityId::Chat, CapabilityId::VisionQa, CapabilityId::Translation, CapabilityId::Postprocess],
            default_models: vec![],
            secret_key_id: Some("openrouter".into()),
            requires_api_key: true,
            estimated_memory_mb: 0,
            supports_clear_thinking: false,
            rejects_thinking_disabled: false,
            supports_provider_pin: true,
            notes: "支持 provider 路由固定与 ZDR；已拦截 HTTP 200 content: null 异常响应。".into(),
        },
        ProviderProfile {
            id: "fireworks".into(),
            name: "Fireworks AI".into(),
            kind: ProviderKind::Cloud,
            region: ProviderRegion::Us,
            protocol: ProviderProtocol::OpenaiCompat,
            base_url: "https://api.fireworks.ai/inference/v1".into(),
            rerank_url: None,
            capabilities: vec![CapabilityId::Chat, CapabilityId::VisionQa, CapabilityId::Translation, CapabilityId::Postprocess],
            default_models: vec![],
            secret_key_id: Some("fireworks".into()),
            requires_api_key: true,
            estimated_memory_mb: 0,
            supports_clear_thinking: false,
            rejects_thinking_disabled: false,
            supports_provider_pin: false,
            notes: "开放权重高速推理，OpenAI 兼容。".into(),
        },
        ProviderProfile {
            id: "together".into(),
            name: "Together AI".into(),
            kind: ProviderKind::Cloud,
            region: ProviderRegion::Us,
            protocol: ProviderProtocol::OpenaiCompat,
            base_url: "https://api.together.xyz/v1".into(),
            rerank_url: None,
            capabilities: vec![CapabilityId::Chat, CapabilityId::VisionQa, CapabilityId::Translation, CapabilityId::Embedding, CapabilityId::Postprocess],
            default_models: vec![],
            secret_key_id: Some("together".into()),
            requires_api_key: true,
            estimated_memory_mb: 0,
            supports_clear_thinking: false,
            rejects_thinking_disabled: false,
            supports_provider_pin: false,
            notes: "开放权重推理与向量服务。".into(),
        },
        ProviderProfile {
            id: "mistral".into(),
            name: "Mistral AI".into(),
            kind: ProviderKind::Cloud,
            region: ProviderRegion::Us,
            protocol: ProviderProtocol::OpenaiCompat,
            base_url: "https://api.mistral.ai/v1".into(),
            rerank_url: None,
            capabilities: vec![CapabilityId::Ocr, CapabilityId::Chat, CapabilityId::Translation, CapabilityId::Postprocess],
            default_models: vec!["mistral-ocr-4-1".into(), "mistral-ocr-latest".into()],
            secret_key_id: Some("mistral".into()),
            requires_api_key: true,
            estimated_memory_mb: 0,
            supports_clear_thinking: false,
            rejects_thinking_disabled: false,
            supports_provider_pin: false,
            notes: "OCR 使用 mistral-ocr-4-1（美国区勿用 mistral-ocr-4 别名）。".into(),
        },
    ]);

    // Dedicated structured OCR cloud presets
    providers.extend([
        ProviderProfile {
            id: "mineru_cloud".into(),
            name: "MinerU Cloud（/api/v4）".into(),
            kind: ProviderKind::Cloud,
            region: ProviderRegion::Cn,
            protocol: ProviderProtocol::MineruCloudV4,
            base_url: "https://mineru.net/api/v4".into(),
            rerank_url: None,
            capabilities: vec![CapabilityId::Ocr],
            default_models: vec!["vlm".into(), "pipeline".into()],
            secret_key_id: Some("mineru_cloud".into()),
            requires_api_key: true,
            estimated_memory_mb: 0,
            supports_clear_thinking: false,
            rejects_thinking_disabled: false,
            supports_provider_pin: false,
            notes: "JWT 鉴权，本地文件经 /file-urls/batch 预签名上传。".into(),
        },
        ProviderProfile {
            id: "paddleocr_vl".into(),
            name: "PaddleOCR-VL 1.8".into(),
            kind: ProviderKind::Cloud,
            region: ProviderRegion::Cn,
            protocol: ProviderProtocol::StructuredOcrApi,
            base_url: "https://paddleocr.aistudio-app.com/api/v2/ocr".into(),
            rerank_url: None,
            capabilities: vec![CapabilityId::Ocr],
            default_models: vec!["PaddleOCR-VL-1.6".into(), "PaddleOCR-VL-1.5".into()],
            secret_key_id: Some("paddleocr_vl".into()),
            requires_api_key: true,
            estimated_memory_mb: 0,
            supports_clear_thinking: false,
            rejects_thinking_disabled: false,
            supports_provider_pin: false,
            notes: "自建服务 /layout-parsing 支持 1.8；托管 API 当前列表最高 1.6。".into(),
        },
        ProviderProfile {
            id: "textin".into(),
            name: "合合 TextIn xParse".into(),
            kind: ProviderKind::Cloud,
            region: ProviderRegion::Cn,
            protocol: ProviderProtocol::StructuredOcrApi,
            base_url: "https://api.textin.com/ai/service/v1/pdf_to_markdown".into(),
            rerank_url: None,
            capabilities: vec![CapabilityId::Ocr],
            default_models: vec!["auto".into(), "scan".into(), "parse".into()],
            secret_key_id: Some("textin_secret".into()),
            requires_api_key: true,
            estimated_memory_mb: 0,
            supports_clear_thinking: false,
            rejects_thinking_disabled: false,
            supports_provider_pin: false,
            notes: "裸二进制请求体；DPI 仅支持 72 / 144 / 216。".into(),
        },
        ProviderProfile {
            id: "llamaparse".into(),
            name: "LlamaParse v2".into(),
            kind: ProviderKind::Cloud,
            region: ProviderRegion::Us,
            protocol: ProviderProtocol::StructuredOcrApi,
            base_url: "https://api.cloud.llamaindex.ai".into(),
            rerank_url: None,
            capabilities: vec![CapabilityId::Ocr],
            default_models: vec!["agentic".into()],
            secret_key_id: Some("llamaparse".into()),
            requires_api_key: true,
            estimated_memory_mb: 0,
            supports_clear_thinking: false,
            rejects_thinking_disabled: false,
            supports_provider_pin: false,
            notes: "tier 必须同时指定 version；查询需携带 expand=markdown,items。".into(),
        },
        ProviderProfile {
            id: "reducto".into(),
            name: "Reducto Parse".into(),
            kind: ProviderKind::Cloud,
            region: ProviderRegion::Us,
            protocol: ProviderProtocol::StructuredOcrApi,
            base_url: "https://platform.reducto.ai".into(),
            rerank_url: None,
            capabilities: vec![CapabilityId::Ocr],
            default_models: vec!["r-1".into(), "r-1-mini".into()],
            secret_key_id: Some("reducto".into()),
            requires_api_key: true,
            estimated_memory_mb: 0,
            supports_clear_thinking: false,
            rejects_thinking_disabled: false,
            supports_provider_pin: false,
            notes: "返回已归一化 [0,1] 坐标；大文档通过 result.url 拉取。".into(),
        },
        ProviderProfile {
            id: "azure_doc_intel".into(),
            name: "Azure Document Intelligence v4".into(),
            kind: ProviderKind::Cloud,
            region: ProviderRegion::Us,
            protocol: ProviderProtocol::StructuredOcrApi,
            base_url: "https://{resource}.cognitiveservices.azure.com".into(),
            rerank_url: None,
            capabilities: vec![CapabilityId::Ocr],
            default_models: vec!["prebuilt-layout".into()],
            secret_key_id: Some("azure_doc_intel".into()),
            requires_api_key: true,
            estimated_memory_mb: 0,
            supports_clear_thinking: false,
            rejects_thinking_disabled: false,
            supports_provider_pin: false,
            notes: "api-version=2024-11-30；PDF 坐标单位为 inch，图片为 pixel。".into(),
        },
    ]);

    providers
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
        assert_eq!(hub.model_source, ModelSource::Huggingface);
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
        let local_count = all.iter().filter(|p| p.kind == ProviderKind::Local).count();
        assert_eq!(local_count, 7);

        let by_id = |id: &str| all.iter().find(|p| p.id == id).unwrap();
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

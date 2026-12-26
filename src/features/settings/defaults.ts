import type {
  CapabilityRoute,
  ModelCatalogStatus,
  PresetBundle,
  PresetId,
  ProviderProfile,
  ServiceHubConfig,
} from '@/lib/ipc'

function route(
  capability: CapabilityRoute['capability'],
  enabled: boolean,
  target: CapabilityRoute['target'],
  provider_id: string | null = null,
  model_id: string | null = null,
): CapabilityRoute {
  return {
    capability,
    enabled,
    target,
    provider_id,
    model_id,
    fallback_policy: 'never_escalate_to_cloud',
  }
}

export function createDefaultServiceHubConfig(preset: PresetId = 'hybrid_fast'): ServiceHubConfig {
  const base: ServiceHubConfig = {
    preset,
    offline_lock: preset === 'local_offline',
    model_dir: '~/Library/Application Support/Folio/models',
    model_source: 'huggingface',
    default_parse_tier: 'standard',
    default_parse_mode: 'auto',
    image_analysis_enabled: true,
    citation_validation_enabled: true,
    latex_shield_enabled: true,
    fallback_policy: 'never_escalate_to_cloud',
    memory_budget: {
      device_profile: 'M1 Pro 16GB',
      total_unified_memory_mb: 16_384,
      app_safe_limit_mb: 8_704,
      estimated_active_mb: 4_180,
      vlm_idle_unload_secs: 90,
      processing_window_size: 16,
      max_concurrent_windows: 1,
      llama_parallel: 2,
      pdf_render_dpi: 168,
      auto_upscale: true,
    },
    routes: [
      route('ocr', true, 'local', 'mineru_local', 'MinerU-4.5-standard'),
      route('chat', true, 'local', 'omlx', null),
      route('vision_qa', true, 'follow_chat', null, null),
      route('translation', true, 'follow_chat', null, null),
      route('embedding', true, 'local', 'omlx', 'embeddinggemma-2'),
      route('reranker', false, 'disabled', null, null),
      route('dictionary', true, 'local', 'mdx_local', null),
      route('postprocess', false, 'disabled', null, null),
    ],
  }

  if (preset === 'local_offline') {
    base.offline_lock = true
    base.routes = [
      route('ocr', true, 'local', 'mineru_local', 'MinerU-4.5-standard'),
      route('chat', true, 'local', 'omlx', null),
      route('vision_qa', true, 'follow_chat', null, null),
      route('translation', true, 'local', 'llama_cpp', 'Hy-MT2-1.8B-Q8_0'),
      route('embedding', true, 'local', 'omlx', 'embeddinggemma-2'),
      route('reranker', false, 'disabled', null, null),
      route('dictionary', true, 'local', 'mdx_local', null),
      route('postprocess', false, 'disabled', null, null),
    ]
  } else if (preset === 'cloud_lite') {
    base.offline_lock = false
    base.routes = [
      route('ocr', true, 'cloud', 'mineru_cloud', 'vlm'),
      route('chat', true, 'cloud', 'deepseek', 'deepseek-v4-pro'),
      route('vision_qa', true, 'follow_chat', null, null),
      route('translation', true, 'cloud', 'deepseek', 'deepseek-v4-flash'),
      route('embedding', true, 'cloud', 'openai', 'text-embedding-3-small'),
      route('reranker', false, 'disabled', null, null),
      route('dictionary', true, 'local', 'mdx_local', null),
      route('postprocess', false, 'disabled', null, null),
    ]
  }

  return base
}

export const FALLBACK_PRESETS: PresetBundle = {
  local_offline: createDefaultServiceHubConfig('local_offline'),
  hybrid_fast: createDefaultServiceHubConfig('hybrid_fast'),
  cloud_lite: createDefaultServiceHubConfig('cloud_lite'),
}

export const FALLBACK_PROVIDERS: ProviderProfile[] = [
  {
    id: 'mineru_local',
    name: 'MinerU 4.5.3（本地 MPS）',
    kind: 'local',
    region: 'local',
    protocol: 'mineru_local_v1',
    base_url: 'http://127.0.0.1:8000/v1',
    capabilities: ['ocr'],
    default_models: ['MinerU-4.5-standard', 'MinerU-4.5-basic', 'MinerU-4.5-flash', 'MinerU-4.5-advanced'],
    secret_key_id: 'mineru_local_api_key',
    requires_api_key: false,
    estimated_memory_mb: 3900,
    supports_clear_thinking: false,
    rejects_thinking_disabled: false,
    supports_provider_pin: false,
    notes: 'MPS 小模型（412 MB）+ Q8_0 视觉模型，窗口 16 页，空闲 90 秒卸载。',
  },
  {
    id: 'omlx',
    name: 'oMLX（本地连续批处理）',
    kind: 'local',
    region: 'local',
    protocol: 'openai_compat',
    base_url: 'http://127.0.0.1:8088/v1',
    capabilities: ['chat', 'vision_qa', 'translation', 'embedding', 'postprocess'],
    default_models: ['embeddinggemma-2'],
    requires_api_key: false,
    estimated_memory_mb: 256,
    supports_clear_thinking: false,
    rejects_thinking_disabled: false,
    supports_provider_pin: false,
    notes: '支持 OpenAI / Anthropic 协议与 SSD KV 前缀缓存。',
  },
  {
    id: 'llama_cpp',
    name: 'llama.cpp（Metal）',
    kind: 'local',
    region: 'local',
    protocol: 'openai_compat',
    base_url: 'http://127.0.0.1:30000/v1',
    capabilities: ['chat', 'vision_qa', 'translation', 'embedding', 'reranker'],
    default_models: ['Hy-MT2-1.8B-Q8_0', 'Qwen3-Embedding-0.6B-Q8_0', 'Qwen3-Reranker-0.6B-Q8_0'],
    requires_api_key: false,
    estimated_memory_mb: 1900,
    supports_clear_thinking: false,
    rejects_thinking_disabled: false,
    supports_provider_pin: false,
    notes: 'Metal Q8_0，默认 --parallel 2，兼容标准 GGUF 权重。',
  },
  {
    id: 'mlx_lm',
    name: 'mlx-lm',
    kind: 'local',
    region: 'local',
    protocol: 'openai_compat',
    base_url: 'http://127.0.0.1:8081/v1',
    capabilities: ['chat', 'translation', 'postprocess'],
    default_models: ['Hy-MT3-7B-8bit'],
    requires_api_key: false,
    estimated_memory_mb: 4800,
    supports_clear_thinking: false,
    rejects_thinking_disabled: false,
    supports_provider_pin: false,
    notes: 'Apple Silicon MLX 8-bit 文本推理服务。',
  },
  {
    id: 'mlx_vlm',
    name: 'mlx-vlm',
    kind: 'local',
    region: 'local',
    protocol: 'openai_compat',
    base_url: 'http://127.0.0.1:8080/v1',
    capabilities: ['ocr', 'vision_qa'],
    default_models: ['MinerU2.5-Pro-2605-1.2B-8bit'],
    requires_api_key: false,
    estimated_memory_mb: 1800,
    supports_clear_thinking: false,
    rejects_thinking_disabled: false,
    supports_provider_pin: false,
    notes: '进阶 8-bit 视觉模型后端，约占 1.76 GB 内存。',
  },
  {
    id: 'mdx_local',
    name: '本地 .mdx 词典',
    kind: 'local',
    region: 'local',
    protocol: 'local_mdx',
    base_url: 'file://local-mdx',
    capabilities: ['dictionary'],
    default_models: [],
    requires_api_key: false,
    estimated_memory_mb: 24,
    supports_clear_thinking: false,
    rejects_thinking_disabled: false,
    supports_provider_pin: false,
    notes: 'memmap2 只读映射，支持 MDict v1.2 / v2.0 词库。',
  },
  {
    id: 'deepseek',
    name: 'DeepSeek',
    kind: 'cloud',
    region: 'cn',
    protocol: 'openai_compat',
    base_url: 'https://api.deepseek.com/v1',
    capabilities: ['chat', 'translation', 'postprocess'],
    default_models: ['deepseek-v4-pro', 'deepseek-v4-flash'],
    secret_key_id: 'deepseek',
    requires_api_key: true,
    estimated_memory_mb: 0,
    supports_clear_thinking: false,
    rejects_thinking_disabled: false,
    supports_provider_pin: false,
    notes: '支持 reasoning_content 思考流；工作日高峰计费为离峰 2 倍。',
  },
  {
    id: 'zhipu_glm',
    name: '智谱 GLM（Z.ai）',
    kind: 'cloud',
    region: 'cn',
    protocol: 'openai_compat',
    base_url: 'https://open.bigmodel.cn/api/paas/v4',
    capabilities: ['ocr', 'chat', 'vision_qa', 'translation', 'postprocess'],
    default_models: ['glm-5.3', 'glm-5.3-flash', 'zai-org/glm-ocr'],
    secret_key_id: 'zhipu_glm',
    requires_api_key: true,
    estimated_memory_mb: 0,
    supports_clear_thinking: true,
    rejects_thinking_disabled: true,
    supports_provider_pin: false,
    notes: '支持 clear_thinking 裁剪；GLM-5.3/5.4 不接受 thinking.type=disabled。',
  },
  {
    id: 'openai',
    name: 'OpenAI',
    kind: 'cloud',
    region: 'us',
    protocol: 'openai_compat',
    base_url: 'https://api.openai.com/v1',
    capabilities: ['chat', 'vision_qa', 'translation', 'embedding', 'postprocess'],
    default_models: ['gpt-5', 'text-embedding-3-small'],
    secret_key_id: 'openai',
    requires_api_key: true,
    estimated_memory_mb: 0,
    supports_clear_thinking: false,
    rejects_thinking_disabled: false,
    supports_provider_pin: false,
    notes: '支持对话、视觉、reasoning_effort 与向量接口。',
  },
  {
    id: 'anthropic',
    name: 'Anthropic Claude',
    kind: 'cloud',
    region: 'us',
    protocol: 'anthropic_messages',
    base_url: 'https://api.anthropic.com',
    capabilities: ['chat', 'vision_qa', 'translation', 'postprocess'],
    default_models: ['claude-sonnet-4-5'],
    secret_key_id: 'anthropic',
    requires_api_key: true,
    estimated_memory_mb: 0,
    supports_clear_thinking: false,
    rejects_thinking_disabled: false,
    supports_provider_pin: false,
    notes: '原生 Messages API（x-api-key，anthropic-version: 2023-06-01）。',
  },
  {
    id: 'openrouter',
    name: 'OpenRouter',
    kind: 'cloud',
    region: 'us',
    protocol: 'openai_compat',
    base_url: 'https://openrouter.ai/api/v1',
    capabilities: ['chat', 'vision_qa', 'translation', 'postprocess'],
    default_models: [],
    secret_key_id: 'openrouter',
    requires_api_key: true,
    estimated_memory_mb: 0,
    supports_clear_thinking: false,
    rejects_thinking_disabled: false,
    supports_provider_pin: true,
    notes: '支持 provider 路由固定与 ZDR；已拦截 HTTP 200 content: null 异常响应。',
  },
  {
    id: 'mineru_cloud',
    name: 'MinerU Cloud（/api/v4）',
    kind: 'cloud',
    region: 'cn',
    protocol: 'mineru_cloud_v4',
    base_url: 'https://mineru.net/api/v4',
    capabilities: ['ocr'],
    default_models: ['vlm', 'pipeline'],
    secret_key_id: 'mineru_cloud',
    requires_api_key: true,
    estimated_memory_mb: 0,
    supports_clear_thinking: false,
    rejects_thinking_disabled: false,
    supports_provider_pin: false,
    notes: 'JWT 鉴权，本地文件经 /file-urls/batch 预签名上传。',
  },
]

export const FALLBACK_MODELS: ModelCatalogStatus[] = [
  {
    entry: {
      id: 'MinerU-4.5_models_torch',
      display_name: 'MinerU 4.5 小模型（PyTorch MPS）',
      purpose: 'ocr_small_mps',
      hf_repo: 'opendatalab/MinerU-4.5_models_torch',
      modelscope_repo: 'OpenDataLab/MinerU-4.5_models_torch',
      file_count: 15,
      total_size_bytes: 411_642_191,
      default_files: [],
      notes: '15 个文件，411.6 MB（392.6 MiB）。',
    },
    installed: false,
    local_path: '~/Library/Application Support/Folio/models/MinerU-4.5_models_torch',
    resolved_sample_url: 'https://huggingface.co/opendatalab/MinerU-4.5_models_torch/resolve/main/config.json',
    mirror_env: [['MINERU_MODEL_SOURCE', 'huggingface']],
  },
  {
    entry: {
      id: 'MinerU2.5-Pro-2605-1.2B-GGUF',
      display_name: 'MinerU2.5-Pro 1.2B（GGUF Q8_0）',
      purpose: 'ocr_vlm_gguf',
      hf_repo: 'jinzhenj/MinerU2.5-Pro-2605-1.2B-GGUF',
      modelscope_repo: 'jinzhenj/MinerU2.5-Pro-2605-1.2B-GGUF',
      file_count: 2,
      total_size_bytes: null,
      default_files: [
        { filename: 'MinerU2.5-Pro-2605-1.2B-Q8_0.gguf' },
        { filename: 'mmproj-MinerU2.5-Pro-2605-1.2B-Q8_0.gguf' },
      ],
      notes: 'llama.cpp Metal 默认视觉权重（--parallel 2）。',
    },
    installed: false,
    local_path: '~/Library/Application Support/Folio/models/MinerU2.5-Pro-2605-1.2B-GGUF',
    resolved_sample_url:
      'https://huggingface.co/jinzhenj/MinerU2.5-Pro-2605-1.2B-GGUF/resolve/main/MinerU2.5-Pro-2605-1.2B-Q8_0.gguf',
    mirror_env: [['MINERU_MODEL_SOURCE', 'huggingface']],
  },
  {
    entry: {
      id: 'google/embeddinggemma-2',
      display_name: 'EmbeddingGemma 2（768d）',
      purpose: 'embedding',
      hf_repo: 'google/embeddinggemma-2',
      modelscope_repo: null,
      file_count: null,
      total_size_bytes: null,
      default_files: [],
      notes: '740M 参数，768 维原生，纯文本约占 191 MB。',
    },
    installed: false,
    local_path: '~/Library/Application Support/Folio/models/google--embeddinggemma-2',
    resolved_sample_url: 'https://huggingface.co/google/embeddinggemma-2/resolve/main/config.json',
    mirror_env: [['MINERU_MODEL_SOURCE', 'huggingface']],
  },
]

export function computeActiveCloudCount(config: ServiceHubConfig): number {
  const chatIsCloud = config.routes.some(
    (r) => r.capability === 'chat' && r.enabled && r.target === 'cloud',
  )
  return config.routes.filter((r) => {
    if (!r.enabled) return false
    if (r.target === 'cloud') return true
    if (r.target === 'follow_chat') return chatIsCloud
    return false
  }).length
}

export function computeDynamicMemoryMb(
  config: ServiceHubConfig,
  providers: ProviderProfile[],
): { naiveMb: number; peakMb: number; mutualExcluded: boolean } {
  const map = new Map(providers.map((p) => [p.id, p]))
  const chat = config.routes.find((r) => r.capability === 'chat')
  const active = new Map<string, ProviderProfile>()

  for (const r of config.routes) {
    if (!r.enabled) continue
    let pid: string | null | undefined = null
    if (r.target === 'local') {
      pid = r.provider_id
    } else if (r.target === 'follow_chat' && chat?.enabled && chat.target === 'local') {
      pid = chat.provider_id
    }
    if (!pid) continue
    const profile = map.get(pid)
    if (profile && profile.kind === 'local') {
      active.set(profile.id, profile)
    }
  }

  let naiveMb = 0
  let heavyOcr = 0
  let heavyLlm = 0
  let shared = 0
  let heavyLlmCount = 0

  for (const p of active.values()) {
    naiveMb += p.estimated_memory_mb
    if (p.capabilities.includes('ocr') && p.estimated_memory_mb >= 2800) {
      heavyOcr = Math.max(heavyOcr, p.estimated_memory_mb)
    } else if (
      (p.capabilities.includes('chat') || p.capabilities.includes('translation')) &&
      p.estimated_memory_mb >= 2800
    ) {
      heavyLlm = Math.max(heavyLlm, p.estimated_memory_mb)
      heavyLlmCount += 1
    } else {
      shared += p.estimated_memory_mb
    }
  }

  const mutualExcluded =
    (heavyOcr > 0 && heavyLlm > 0) || heavyLlmCount >= 2
  const peakMb = mutualExcluded ? shared + Math.max(heavyOcr, heavyLlm) : naiveMb
  return { naiveMb, peakMb, mutualExcluded }
}

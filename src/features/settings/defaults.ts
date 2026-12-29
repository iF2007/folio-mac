import {
  DEFAULT_TYPOGRAPHY,
  type AppSettings,
  type CapabilityId,
  type CapabilityRoute,
  type LocalInferenceSupport,
  type ModelCatalogStatus,
  type PresetBundle,
  type PresetId,
  type ProviderProfile,
  type ProxyConfig,
  type ServiceHubConfig,
} from '@/lib/ipc'

export const DEFAULT_MODEL_DIR = '~/Library/Application Support/com.folio-mac.app/models'

export const DEFAULT_PROXY_CONFIG: ProxyConfig = {
  mode: 'system',
  protocol: 'http',
  host: '',
  port: 7890,
  username: null,
}

export function createDefaultAppSettings(preset: PresetId = 'hybrid_fast'): AppSettings {
  return {
    theme: 'dark',
    locale: 'zh-CN',
    typography: { ...DEFAULT_TYPOGRAPHY },
    service_hub: createDefaultServiceHubConfig(preset),
    proxy: { ...DEFAULT_PROXY_CONFIG },
  }
}

function route(
  capability: CapabilityId,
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
    model_dir: DEFAULT_MODEL_DIR,
    model_source: 'huggingface',
    pypi_mirror: 'aliyun',
    translation_target_lang: 'auto',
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
      route('translation', true, 'local', 'llama_cpp', 'Hy-MT3-1.8B-Q8_0'),
      route('embedding', true, 'local', 'omlx', 'embeddinggemma-2'),
      route('reranker', false, 'disabled', null, null),
      route('dictionary', true, 'local', 'mdx_local', null),
      route('postprocess', false, 'disabled', null, null),
    ]
    base.memory_budget.estimated_active_mb = 6_080
  } else if (preset === 'cloud_lite') {
    base.offline_lock = false
    base.routes = [
      route('ocr', true, 'cloud', 'mineru_cloud', 'vlm'),
      route('chat', true, 'cloud', 'deepseek', 'deepseek-v4-pro'),
      route('vision_qa', true, 'follow_chat', null, null),
      route('translation', true, 'cloud', 'deepseek', 'deepseek-flash'),
      route('embedding', true, 'cloud', 'openai', 'text-embedding-3-small'),
      route('reranker', false, 'disabled', null, null),
      route('dictionary', true, 'local', 'mdx_local', null),
      route('postprocess', false, 'disabled', null, null),
    ]
    base.memory_budget.estimated_active_mb = 24
  }

  return base
}

export const FALLBACK_PRESETS: PresetBundle = {
  local_offline: createDefaultServiceHubConfig('local_offline'),
  hybrid_fast: createDefaultServiceHubConfig('hybrid_fast'),
  cloud_lite: createDefaultServiceHubConfig('cloud_lite'),
}

function localPreset(
  id: string,
  name: string,
  protocol: string,
  base_url: string,
  capabilities: CapabilityId[],
  default_models: string[],
  estimated_memory_mb: number,
  notes: string,
  secret_key_id: string | null = null,
): ProviderProfile {
  return {
    id,
    name,
    kind: 'local',
    region: 'local',
    protocol,
    base_url,
    capabilities,
    default_models,
    secret_key_id,
    requires_api_key: false,
    estimated_memory_mb,
    supports_clear_thinking: false,
    rejects_thinking_disabled: false,
    supports_provider_pin: false,
    notes,
  }
}

function cloudPreset(
  id: string,
  name: string,
  region: 'cn' | 'us',
  protocol: string,
  base_url: string,
  capabilities: CapabilityId[],
  default_models: string[],
  notes: string,
  extra?: Partial<ProviderProfile>,
): ProviderProfile {
  return {
    id,
    name,
    kind: 'cloud',
    region,
    protocol,
    base_url,
    capabilities,
    default_models,
    secret_key_id: id,
    requires_api_key: true,
    estimated_memory_mb: 0,
    supports_clear_thinking: false,
    rejects_thinking_disabled: false,
    supports_provider_pin: false,
    notes,
    ...extra,
  }
}

/** Synced 1:1 with `crates/folio-core/src/core/presets.rs` (28 curated providers, sorted A→Z within each group). */
export const FALLBACK_PROVIDERS: ProviderProfile[] = [
  // 9 local Apple Silicon runtimes (sorted A→Z within purpose/group)
  localPreset('mineru_local', 'MinerU 4.5.6（本地 ONNX）', 'mineru_local_v1', 'http://127.0.0.1:8000/v1', ['ocr'], ['MinerU-4.5-standard', 'MinerU-4.5-basic', 'MinerU-4.5-flash', 'MinerU-4.5-advanced'], 3900, 'Folio 托管本地 ONNX 小模型（433 MB）+ 可选 VLM，专注复杂 PDF 版面/表格/公式 OCR，窗口 16 页，空闲 90 秒卸载。', 'mineru_local_api_key'),
  localPreset('ovis_ocr3', 'OvisOCR 3.0（本地 Metal）', 'local_vlm_ocr', 'http://127.0.0.1:18090/v1', ['ocr'], ['OvisOCR3-Q4_K_M', 'OvisOCR3-Q8_0'], 1260, 'Folio 托管本地 Metal llama-server 0.8B 视觉 OCR（703 MB），低内存快速离线解析公式、表格与双栏。'),
  localPreset('mlx_vlm', 'mlx-vlm', 'openai_compat', 'http://127.0.0.1:8080/v1', ['ocr', 'vision_qa'], ['MinerU2.5-Pro-2605-1.2B-8bit'], 1800, '独立 MLX 视觉服务（127.0.0.1:8080/v1），专用于 MLX 8-bit 视觉 OCR 与框选视觉问答，约占 1.76 GB 内存。'),
  localPreset('llama_cpp', 'llama.cpp（Metal）', 'openai_compat', 'http://127.0.0.1:30000/v1', ['chat', 'vision_qa', 'translation', 'embedding', 'reranker'], ['Hy-MT3-1.8B-Q8_0', 'Qwen3-Embedding-0.6B-Q8_0', 'Qwen3-Reranker-0.6B-Q8_0'], 1900, '通用 GGUF Metal 推理服务（127.0.0.1:30000/v1），适合 GGUF 翻译（Hy-MT3-1.8B-Q8_0）、GGUF 向量（Qwen3-Embedding-0.6B-Q8_0）与重排（Qwen3-Reranker-0.6B-Q8_0）。'),
  localPreset('mlx_lm', 'mlx-lm', 'openai_compat', 'http://127.0.0.1:8081/v1', ['chat', 'translation', 'postprocess'], ['Hy-MT3-1.8B-8bit'], 1900, '轻量 MLX 纯文本服务（127.0.0.1:8081/v1），适合纯文本对话与 MLX 8-bit 翻译（Hy-MT3-1.8B-8bit）。'),
  localPreset('ollama', 'Ollama', 'ollama', 'http://127.0.0.1:11434/v1', ['chat', 'vision_qa', 'translation', 'embedding'], [], 0, '本机 Ollama 服务（127.0.0.1:11434/v1），复用已拉取的本地对话/视觉/向量模型（无原生 /rerank 接口）。'),
  localPreset('omlx', 'oMLX（本地连续批处理）', 'openai_compat', 'http://127.0.0.1:8088/v1', ['chat', 'vision_qa', 'translation', 'embedding', 'postprocess'], ['embeddinggemma-2', 'Qwen3-Embedding-0.6B'], 256, 'Apple Silicon MLX 连续批处理服务（127.0.0.1:8088/v1），支持 SSD KV 前缀缓存，同时承载 MLX 对话/视觉/翻译与 MLX 向量模型（如 embeddinggemma-2、Qwen3-Embedding-0.6B；无原生 /rerank）。'),
  localPreset('custom_local', '自定义本地网关', 'openai_compat', 'http://127.0.0.1:1234/v1', ['chat', 'vision_qa', 'translation', 'embedding', 'postprocess'], [], 0, '自定义本地 OpenAI 兼容网关，支持 Chat Completions / Responses、推理强度（Reasoning Level）、可选 API Key、自定义请求头与额外请求体。', 'custom_local_api_key'),
  localPreset('mdx_local', '本地 .mdx 词典', 'local_mdx', 'file://local-mdx', ['dictionary'], [], 24, '本地只读 .mdx 词典映射（memmap2），支持 MDict v1.2 / v2.0 词库。'),

  // 6 curated CN cloud LLM providers (sorted A→Z ascending)
  cloudPreset('dashscope', 'Alibaba DashScope（阿里云百炼 / Qwen）', 'cn', 'openai_compat', 'https://dashscope.aliyuncs.com/compatible-mode/v1', ['ocr', 'chat', 'vision_qa', 'translation', 'embedding', 'reranker', 'postprocess'], ['qwen3.5-ocr', 'qwen-vl-ocr-2025-11-20', 'qwen3.7-text-embedding', 'text-embedding-v4', 'qwen3.7-text-rerank', 'qwen3-rerank'], '重排接口使用复数路径 /compatible-api/v1/reranks。', { rerank_url: 'https://dashscope.aliyuncs.com/compatible-api/v1/reranks' }),
  cloudPreset('deepseek', 'DeepSeek', 'cn', 'openai_compat', 'https://api.deepseek.com/v1', ['chat', 'translation', 'postprocess'], ['deepseek-v4-pro', 'deepseek-flash'], '支持 reasoning_content 思考流；工作日高峰计费为离峰 2 倍。'),
  cloudPreset('moonshot', 'Moonshot Kimi', 'cn', 'openai_compat', 'https://api.moonshot.cn/v1', ['chat', 'translation', 'postprocess'], ['kimi-k3.1-pro', 'kimi-k3'], '长上下文对话与推理，支持 stream_options.include_usage。'),
  cloudPreset('tencent', 'Tencent Hunyuan（腾讯混元）', 'cn', 'openai_compat', 'https://api.hunyuan.cloud.tencent.com/v1', ['chat', 'vision_qa', 'translation', 'embedding', 'postprocess'], ['hunyuan-turbos-latest', 'hunyuan-t1-latest', 'hunyuan-vision', 'hunyuan-embedding'], '腾讯混元 OpenAI 兼容接口，支持对话、T1 推理、视觉、翻译与向量。'),
  cloudPreset('volc_ark', 'Volcengine Ark（火山引擎豆包）', 'cn', 'openai_compat', 'https://ark.cn-beijing.volces.com/api/v3', ['chat', 'vision_qa', 'translation', 'postprocess'], [], '需填写控制台部署的推理接入点 ID（ep-...）。'),
  cloudPreset('zhipu_glm', 'Zhipu GLM（智谱 Z.ai）', 'cn', 'openai_compat', 'https://open.bigmodel.cn/api/paas/v4', ['ocr', 'chat', 'vision_qa', 'translation', 'postprocess'], ['glm-5.4', 'glm-5.3-flash', 'zai-org/glm-ocr'], '支持 clear_thinking 裁剪；GLM-5.4 不接受 thinking.type=disabled。', { supports_clear_thinking: true, rejects_thinking_disabled: true }),

  // 6 curated US cloud LLM providers (sorted A→Z ascending; Fireworks & Together removed)
  cloudPreset('anthropic', 'Anthropic Claude', 'us', 'anthropic_messages', 'https://api.anthropic.com', ['chat', 'vision_qa', 'translation', 'postprocess'], ['claude-sonnet-5-6', 'claude-opus-5-6'], '原生 Messages API（x-api-key，anthropic-version: 2023-06-01）。'),
  cloudPreset('gemini', 'Google Gemini', 'us', 'openai_compat', 'https://generativelanguage.googleapis.com/v1beta/openai/', ['chat', 'vision_qa', 'translation', 'postprocess'], ['gemini-helium', 'gemini-3.8-flash'], 'Base URL 需保留末尾 /v1beta/openai/；部分 OpenAI 参数兼容。'),
  cloudPreset('mistral', 'Mistral AI', 'us', 'openai_compat', 'https://api.mistral.ai/v1', ['ocr', 'chat', 'translation', 'postprocess'], ['mistral-ocr-4-1', 'mistral-ocr-latest'], 'OCR 使用 mistral-ocr-4-1（美国区勿用 mistral-ocr-4 别名）。'),
  cloudPreset('openai', 'OpenAI', 'us', 'openai_compat', 'https://api.openai.com/v1', ['chat', 'vision_qa', 'translation', 'embedding', 'postprocess'], ['gpt-6.3-astra', 'gpt-6.2-sol', 'text-embedding-3-small'], '支持对话、视觉、reasoning_effort 与向量接口。'),
  cloudPreset('openrouter', 'OpenRouter', 'us', 'openai_compat', 'https://openrouter.ai/api/v1', ['chat', 'vision_qa', 'translation', 'postprocess'], [], '支持 provider 路由固定与 ZDR；已拦截 HTTP 200 content: null 异常响应。', { supports_provider_pin: true }),
  cloudPreset('xai', 'xAI Grok', 'us', 'openai_compat', 'https://api.grok.com/v1', ['chat', 'vision_qa', 'translation', 'postprocess'], ['grok-4.7'], 'OpenAI 兼容接口，支持视觉与推理。'),

  // Keyless specialty translation service
  cloudPreset('google_translate', 'Google 翻译（免 API Key）', 'us', 'google_translate_free', 'https://translate.googleapis.com/translate_a/single', ['translation'], ['google-translate-free'], '免 API Key，支持自动探测源语言、默认中英互译与显式目标语言，遵循全局代理与离线锁。', { secret_key_id: null, requires_api_key: false }),

  // 6 dedicated structured OCR cloud presets (sorted A→Z ascending)
  cloudPreset('azure_doc_intel', 'Azure Document Intelligence v4', 'us', 'structured_ocr_api', 'https://{resource}.cognitiveservices.azure.com', ['ocr'], ['prebuilt-layout'], 'api-version=2024-11-30；PDF 坐标单位为 inch，图片为 pixel。'),
  cloudPreset('llamaparse', 'LlamaParse v2', 'us', 'structured_ocr_api', 'https://api.cloud.llamaindex.ai', ['ocr'], ['agentic'], 'tier 必须同时指定 version；查询需携带 expand=markdown,items。'),
  cloudPreset('mineru_cloud', 'MinerU Cloud（/api/v4）', 'cn', 'mineru_cloud_v4', 'https://mineru.net/api/v4', ['ocr'], ['vlm', 'pipeline'], 'JWT 鉴权，本地文件经 /file-urls/batch 预签名上传。'),
  cloudPreset('paddleocr_vl', 'PaddleOCR-VL 1.8', 'cn', 'structured_ocr_api', 'https://paddleocr.aistudio-app.com/api/v2/ocr', ['ocr'], ['PaddleOCR-VL-1.8', 'PaddleOCR-VL-1.6'], '托管 API 与自建 /layout-parsing 均使用 PaddleOCR-VL-1.8。'),
  cloudPreset('reducto', 'Reducto Parse', 'us', 'structured_ocr_api', 'https://platform.reducto.ai', ['ocr'], ['r-1', 'r-1-mini'], '返回已归一化 [0,1] 坐标；大文档通过 result.url 拉取。'),
  cloudPreset('textin', 'TextIn xParse（合合）', 'cn', 'structured_ocr_api', 'https://api.textin.com/ai/service/v1/pdf_to_markdown', ['ocr'], ['auto', 'scan', 'parse'], '裸二进制请求体；DPI 仅支持 72 / 144 / 216。', { secret_key_id: 'textin_secret' }),
]

interface ModelCapabilityMeta {
  downloadable: boolean
  local_inference_support: LocalInferenceSupport
  unsupported_reason?: string | null
  provider_ids: string[]
}

function modelStatus(
  id: string,
  display_name: string,
  purpose: string,
  hf_repo: string,
  modelscope_repo: string | null,
  file_count: number | null,
  total_size_bytes: number | null,
  default_files: ModelCatalogStatus['entry']['default_files'],
  notes: string,
  capability: ModelCapabilityMeta,
): ModelCatalogStatus {
  const slug = id.replace(/\//g, '--')
  const sampleFile = default_files[0]?.filename ?? 'config.json'
  return {
    entry: { id, display_name, purpose, hf_repo, modelscope_repo, file_count, total_size_bytes, default_files, notes },
    installed: false,
    local_path: `${DEFAULT_MODEL_DIR}/${slug}`,
    resolved_sample_url: `https://huggingface.co/${hf_repo}/resolve/main/${sampleFile}`,
    mirror_env: [['MINERU_MODEL_SOURCE', 'huggingface']],
    downloadable: capability.downloadable,
    local_inference_support: capability.local_inference_support,
    unsupported_reason: capability.unsupported_reason ?? null,
    provider_ids: capability.provider_ids,
    deletable: false,
    installed_size_bytes: null,
  }
}

const TORCH_FILES: ModelCatalogStatus['entry']['default_files'] = [
  { filename: 'Layout/PP-DocLayoutV4/config.json', size_bytes: 4_811 },
  { filename: 'Layout/PP-DocLayoutV4/inference.yml', size_bytes: 1_482 },
  { filename: 'Layout/PP-DocLayoutV4/model.safetensors', size_bytes: 137_713_624 },
  { filename: 'Layout/PP-DocLayoutV4/preprocessor_config.json', size_bytes: 323 },
  { filename: 'MFR/pp_formulanet_plus_m_lite/PP-FormulaNet_plus-M.safetensors', size_bytes: 166_586_082 },
  { filename: 'MFR/pp_formulanet_plus_m_lite/PP-FormulaNet_plus-M_inference.json', size_bytes: 1_392_609 },
  { filename: 'MFR/pp_formulanet_plus_m_lite/original_ids.npy', size_bytes: 102_528 },
  { filename: 'MFR/pp_formulanet_plus_m_lite/plus_m_draft.safetensors', size_bytes: 2_190_968 },
  { filename: 'OCR/paddleocr/ch_PP-OCRv6_small_det_infer.safetensors', size_bytes: 9_938_124 },
  { filename: 'OCR/paddleocr/ch_PP-OCRv6_small_rec_infer.safetensors', size_bytes: 21_204_736 },
  { filename: 'OCR/paddleocr/ch_PP-OCRv6_tiny_det_infer.safetensors', size_bytes: 1_786_412 },
  { filename: 'OCR/paddleocr/seal_PP-OCRv4_det_infer.safetensors', size_bytes: 14_402_056 },
  { filename: 'Table/LynxTSR/eyes_splitter.onnx', size_bytes: 43_789_130 },
  { filename: 'Table/LynxTSR/head.onnx', size_bytes: 4_194_299 },
  { filename: 'Table/unet.onnx', size_bytes: 8_335_007 },
]

const ONNX_FILES: ModelCatalogStatus['entry']['default_files'] = [
  { filename: 'Layout/PP-DocLayoutV4/inference.onnx', size_bytes: 136_832_715 },
  { filename: 'Layout/PP-DocLayoutV4/inference.yml', size_bytes: 1_482 },
  { filename: 'MFR/pp_formulanet_plus_m_lite/graphs.zip', size_bytes: 20_678_475 },
  { filename: 'MFR/pp_formulanet_plus_m_lite/weights.data', size_bytes: 181_646_464 },
  { filename: 'OCR/paddleocr/ch_PP-OCRv6_small_det_infer.onnx', size_bytes: 9_880_512 },
  { filename: 'OCR/paddleocr/ch_PP-OCRv6_small_det_inference.yml', size_bytes: 1_070 },
  { filename: 'OCR/paddleocr/ch_PP-OCRv6_small_rec_infer.onnx', size_bytes: 21_159_378 },
  { filename: 'OCR/paddleocr/ch_PP-OCRv6_small_rec_inference.yml', size_bytes: 150_752 },
  { filename: 'OCR/paddleocr/ch_PP-OCRv6_tiny_det_infer.onnx', size_bytes: 1_780_590 },
  { filename: 'OCR/paddleocr/ch_PP-OCRv6_tiny_det_inference.yml', size_bytes: 1_068 },
  { filename: 'OCR/paddleocr/seal_PP-OCRv4_det_infer.onnx', size_bytes: 4_769_171 },
  { filename: 'OCR/paddleocr/seal_PP-OCRv4_det_inference.yml', size_bytes: 711 },
  { filename: 'Table/LynxTSR/eyes_splitter.onnx', size_bytes: 43_789_130 },
  { filename: 'Table/LynxTSR/head.onnx', size_bytes: 4_194_299 },
  { filename: 'Table/unet.onnx', size_bytes: 8_335_007 },
]

const UNSUPPORTED_EXTERNAL_EMBED_REASON =
  'Folio 不托管 oMLX / 外部向量推理进程且无固定权重文件清单；请在 oMLX 或 llama.cpp 中加载模型后连接本机端点。'

/** Synced with `crates/folio-core/src/providers/model_hub.rs` (10 model entries). */
export const FALLBACK_MODELS: ModelCatalogStatus[] = [
  modelStatus(
    'MinerU-4.5_models_torch',
    'MinerU 4.5 小模型（PyTorch MPS）',
    'ocr_small_mps',
    'opendatalab/MinerU-4.5_models_torch',
    'OpenDataLab/MinerU-4.5_models_torch',
    15,
    411_642_191,
    TORCH_FILES,
    '15 个文件，411.6 MB（392.6 MiB），PyTorch MPS 小模型包。',
    {
      downloadable: true,
      local_inference_support: 'managed_local',
      provider_ids: ['mineru_local'],
    },
  ),
  modelStatus(
    'MinerU-4.5_models_onnx',
    'MinerU 4.5 小模型（ONNX）',
    'ocr_small_onnx',
    'opendatalab/MinerU-4.5_models_onnx',
    'OpenDataLab/MinerU-4.5_models_onnx',
    15,
    433_220_824,
    ONNX_FILES,
    '15 个文件，433.2 MB（413.2 MiB），Folio 启动 MinerU 时使用的小模型后端。',
    {
      downloadable: true,
      local_inference_support: 'managed_local',
      provider_ids: ['mineru_local'],
    },
  ),
  modelStatus(
    'MinerU2.5-Pro-2605-1.2B',
    'MinerU2.5-Pro 1.2B（MLX / Safetensors）',
    'ocr_vlm_mlx',
    'opendatalab/MinerU2.5-Pro-2605-1.2B',
    'OpenDataLab/MinerU2.5-Pro-2605-1.2B',
    null,
    null,
    [],
    'MinerU 4.5 使用的最新视觉权重（2605）。完整 safetensors，用于进阶 mlx-vlm 8-bit 后端。',
    {
      downloadable: false,
      local_inference_support: 'unsupported',
      unsupported_reason:
        '完整 safetensors 仓库无固定预置文件清单，且 Folio 不托管 mlx-vlm 进程；请在终端运行 mlx-vlm 服务后通过上方接口地址连接。',
      provider_ids: ['mlx_vlm'],
    },
  ),
  modelStatus(
    'MinerU2.5-Pro-2605-1.2B-GGUF',
    'MinerU2.5-Pro 1.2B（GGUF Q8_0）',
    'ocr_vlm_gguf',
    'jinzhenj/MinerU2.5-Pro-2605-1.2B-GGUF',
    'jinzhenj/MinerU2.5-Pro-2605-1.2B-GGUF',
    2,
    1_240_476_096,
    [
      { filename: 'MinerU2.5-Pro-2605-1.2B-Q8_0.gguf', size_bytes: 531_066_496 },
      { filename: 'mmproj-MinerU2.5-Pro-2605-1.2B-Q8_0.gguf', size_bytes: 709_409_600 },
    ],
    'MinerU 4.5 默认 llama.cpp 视觉权重（主模型 + mmproj，--parallel 2）。',
    {
      downloadable: true,
      local_inference_support: 'managed_local',
      provider_ids: ['mineru_local'],
    },
  ),
  modelStatus(
    'OvisOCR3-GGUF',
    'OvisOCR 3.0 0.8B（GGUF Q4_K_M + BF16 视觉）',
    'ocr_vlm_ovis',
    'prithivMLmods/ATH-MaaS-OvisOCR3-GGUF',
    'prithivMLmods/ATH-MaaS-OvisOCR3-GGUF',
    2,
    736_644_000,
    [
      {
        filename: 'OvisOCR3.Q4_K_M.gguf',
        size_bytes: 529_297_568,
        sha256: 'c7b0faf006f146883dedaf1e3c886088e3a36eb8abbbb21f95122ec5c0166e1e',
      },
      {
        filename: 'OvisOCR3.mmproj-bf16.gguf',
        size_bytes: 207_346_432,
        sha256: 'b75172bce7c24944f02b8dd6cf434b3d027b7cd89f94cde73dfd07f863d281ec',
      },
    ],
    'OvisOCR 3.0 0.8B 视觉权重（Q4_K_M 主模型 + BF16 mmproj，702.5 MiB），支持公式、表格与双栏。',
    {
      downloadable: true,
      local_inference_support: 'managed_local',
      provider_ids: ['ovis_ocr3'],
    },
  ),
  modelStatus(
    'google/embeddinggemma-2',
    'EmbeddingGemma 2（768d · MLX）',
    'embedding',
    'google/embeddinggemma-2',
    null,
    null,
    null,
    [],
    '740M 参数，768 维原生（纯文本约占 191 MB），通过 oMLX MLX 端点加载。',
    {
      downloadable: false,
      local_inference_support: 'unsupported',
      unsupported_reason: UNSUPPORTED_EXTERNAL_EMBED_REASON,
      provider_ids: ['omlx'],
    },
  ),
  modelStatus(
    'Qwen/Qwen3-Embedding-0.6B',
    'Qwen3-Embedding-0.6B（1024d · MLX）',
    'embedding',
    'Qwen/Qwen3-Embedding-0.6B',
    'Qwen/Qwen3-Embedding-0.6B',
    null,
    null,
    [],
    '32K 上下文，1024 维原生，支持多语言 MRL；llama.cpp 请使用 GGUF（Qwen3-Embedding-0.6B-Q8_0）。',
    {
      downloadable: false,
      local_inference_support: 'unsupported',
      unsupported_reason: UNSUPPORTED_EXTERNAL_EMBED_REASON,
      provider_ids: ['omlx'],
    },
  ),
  modelStatus(
    'Qwen/Qwen3-Reranker-0.6B',
    'Qwen3-Reranker-0.6B（GGUF）',
    'reranker',
    'Qwen/Qwen3-Reranker-0.6B',
    'Qwen/Qwen3-Reranker-0.6B',
    null,
    null,
    [],
    '0.6B 可选重排模型（需支持 /rerank 的 llama.cpp GGUF 服务），默认关闭（优先 RRF 融合）。',
    {
      downloadable: false,
      local_inference_support: 'unsupported',
      unsupported_reason: UNSUPPORTED_EXTERNAL_EMBED_REASON,
      provider_ids: ['llama_cpp'],
    },
  ),
  modelStatus(
    'tencent/Hy-MT3-1.8B-GGUF',
    'Hy-MT3 1.8B 翻译（GGUF）',
    'translation',
    'tencent/Hy-MT3-1.8B-GGUF',
    'Tencent-Hunyuan/Hy-MT3-1.8B-GGUF',
    1,
    1_908_528_448,
    [
      {
        filename: 'Hy-MT3-1.8B-Q8_0.gguf',
        size_bytes: 1_908_528_448,
        sha256: '03e246991a57d31fe01ac203331e032eabd327ffd0098e570411b811f6119af8',
      },
    ],
    'Hy-MT3 1.8B 本地翻译权重（Q8_0），支持从 Hugging Face、hf-mirror 或 ModelScope 下载。',
    {
      downloadable: true,
      local_inference_support: 'external_runtime',
      unsupported_reason:
        'Folio 可直接下载该 GGUF 权重，但不托管通用文本 llama-server；请在外部启动 llama-server（默认端口 30000）加载后连接。',
      provider_ids: ['llama_cpp'],
    },
  ),
  modelStatus(
    'ggml-org/GLM-OCR-GGUF',
    'GLM-OCR（GGUF Q8_0）',
    'ocr_vlm_alt',
    'ggml-org/GLM-OCR-GGUF',
    'ggml-org/GLM-OCR-GGUF',
    2,
    null,
    [{ filename: 'GLM-OCR-Q8_0.gguf' }, { filename: 'mmproj-GLM-OCR-Q8_0.gguf' }],
    '可选本地 GGUF 视觉 OCR 后端。',
    {
      downloadable: false,
      local_inference_support: 'unsupported',
      unsupported_reason:
        '当前后端尚未接入 GLM-OCR 自动托管推理（MinerU 仅支持 MinerU2.5-Pro 视觉权重），暂不开放应用内一键下载。',
      provider_ids: ['llama_cpp'],
    },
  ),
]

const LEGACY_PROVIDER_MODEL_PURPOSES: Record<string, ReadonlyArray<string>> = {
  mineru_local: ['ocr_small_mps', 'ocr_small_onnx', 'ocr_vlm_gguf'],
  ovis_ocr3: ['ocr_vlm_ovis'],
  llama_cpp: ['ocr_vlm_alt', 'translation', 'reranker'],
  mlx_vlm: ['ocr_vlm_mlx'],
  mlx_lm: [],
  omlx: ['embedding'],
  ollama: [],
  mdx_local: [],
}

/** Return only the local model entries relevant to the selected provider runtime. */
export function filterModelsForProvider(
  providerId: string,
  models: ReadonlyArray<ModelCatalogStatus>,
): ModelCatalogStatus[] {
  const legacyAllowed = LEGACY_PROVIDER_MODEL_PURPOSES[providerId]
  return models.filter((m) => {
    if (Array.isArray(m.provider_ids)) {
      return m.provider_ids.includes(providerId)
    }
    return legacyAllowed ? legacyAllowed.includes(m.entry.purpose) : false
  })
}

export { computeActiveCloudCount } from '@/lib/ipc'

export function computeDynamicMemoryMb(
  config: ServiceHubConfig,
  providers: ProviderProfile[],
): { naiveMb: number; peakMb: number; mutualExcluded: boolean } {
  const map = new Map(providers.map((p) => [p.id, p]))
  const chat = config.routes.find((r) => r.capability === 'chat')
  const distinctLocal = new Map<string, { mb: number; caps: Set<CapabilityId> }>()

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
      const entry = distinctLocal.get(profile.id) ?? {
        mb: profile.estimated_memory_mb,
        caps: new Set<CapabilityId>(),
      }
      entry.caps.add(r.capability)
      distinctLocal.set(profile.id, entry)
    }
  }

  let naiveMb = 0
  let heavyOcrMax = 0
  let heavyOcrCount = 0
  let heavyLlmMax = 0
  let heavyLlmCount = 0
  let shared = 0

  for (const { mb, caps } of distinctLocal.values()) {
    naiveMb += mb
    const isHeavyOcr = caps.has('ocr') && mb >= 2800
    const isHeavyLlm = (caps.has('chat') || caps.has('translation')) && mb >= 2800
    if (isHeavyOcr) {
      heavyOcrMax = Math.max(heavyOcrMax, mb)
      heavyOcrCount += 1
    } else if (isHeavyLlm) {
      heavyLlmMax = Math.max(heavyLlmMax, mb)
      heavyLlmCount += 1
    } else {
      shared += mb
    }
  }

  const canMutuallyExclude = config.memory_budget.total_unified_memory_mb <= 16_384
  if (canMutuallyExclude && heavyOcrCount > 0 && heavyLlmCount > 0) {
    return {
      naiveMb,
      peakMb: shared + Math.max(heavyOcrMax, heavyLlmMax),
      mutualExcluded: true,
    }
  }
  if (canMutuallyExclude && heavyLlmCount >= 2) {
    return {
      naiveMb,
      peakMb: shared + heavyLlmMax,
      mutualExcluded: true,
    }
  }
  return { naiveMb, peakMb: naiveMb, mutualExcluded: false }
}

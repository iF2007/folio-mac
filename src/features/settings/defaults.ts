import type { ProviderDotState, StatusKind } from '@/components/ui/badge'
import { getMessages, type Locale } from '@/lib/i18n'
import {
  compareProviderNames,
  DEFAULT_TYPOGRAPHY,
  isCustomCloudGatewayId,
  OCR_ONLY_MODEL_RE,
  OVIS_OCR3_PROVIDER_ID,
  TEXTIN_APP_ID_SECRET_ID,
  type AppSettings,
  type CapabilityId,
  type CapabilityRoute,
  type LocalInferenceSupport,
  type MinerUHealthStatus,
  type ModelCatalogStatus,
  type OcrEngineDescriptor,
  type PresetBundle,
  type PresetId,
  type ProviderOverride,
  type ProviderProfile,
  type ProxyConfig,
  type RouteTargetKind,
  type ServiceHubConfig,
} from '@/lib/ipc'
import { FALLBACK_OCR_ENGINE_DESCRIPTORS, withSyncedOcrRoute } from '@/lib/ocrEngines'

export const DEFAULT_MODEL_DIR = '~/Library/Application Support/com.folio-mac.app/models'
export const DEFAULT_PROXY_CONFIG: ProxyConfig = { mode: 'system', protocol: 'http', host: '', port: 7890, username: null }

export const createDefaultAppSettings = (preset: PresetId = 'hybrid_fast'): AppSettings => ({
  theme: 'dark', locale: 'zh-CN', typography: { ...DEFAULT_TYPOGRAPHY },
  service_hub: createDefaultServiceHubConfig(preset), proxy: { ...DEFAULT_PROXY_CONFIG },
})

const route = (capability: CapabilityId, enabled: boolean, target: RouteTargetKind, provider_id: string | null = null, model_id: string | null = null): CapabilityRoute =>
  ({ capability, enabled, target, provider_id, model_id, fallback_policy: 'never_escalate_to_cloud' })

const BASE_ROUTES: ReadonlyArray<CapabilityRoute> = [
  route('ocr', true, 'local', 'mineru_local', 'MinerU-4.5-standard'),
  route('chat', true, 'local', 'omlx', null),
  route('vision_qa', true, 'follow_chat'),
  route('translation', true, 'follow_chat'),
  route('embedding', true, 'local', 'omlx', 'embeddinggemma-2'),
  route('reranker', false, 'disabled'),
  route('dictionary', true, 'local', 'mdx_local'),
  route('postprocess', false, 'disabled'),
]

const PRESET_OVERRIDES: Partial<Record<PresetId, { mem: number; routes: CapabilityRoute[] }>> = {
  local_offline: { mem: 6_080, routes: [route('translation', true, 'local', 'llama_cpp', 'Hy-MT3-1.8B-Q8_0')] },
  cloud_lite: {
    mem: 24,
    routes: [
      route('ocr', true, 'cloud', 'mineru_cloud', 'vlm'),
      route('chat', true, 'cloud', 'deepseek', 'deepseek-v4-pro'),
      route('translation', true, 'cloud', 'deepseek', 'deepseek-flash'),
      route('embedding', true, 'cloud', 'openai', 'text-embedding-3-small'),
    ],
  },
}

export function createDefaultServiceHubConfig(preset: PresetId = 'hybrid_fast'): ServiceHubConfig {
  const ov = PRESET_OVERRIDES[preset]
  const ovMap = new Map(ov?.routes.map((r) => [r.capability, r]))
  return {
    preset, offline_lock: preset === 'local_offline', model_dir: DEFAULT_MODEL_DIR,
    model_source: 'huggingface', pypi_mirror: 'aliyun', translation_target_lang: 'auto',
    default_parse_tier: 'standard', default_parse_mode: 'auto',
    image_analysis_enabled: true, citation_validation_enabled: true, latex_shield_enabled: true,
    fallback_policy: 'never_escalate_to_cloud',
    memory_budget: {
      device_profile: 'M1 Pro 16GB', total_unified_memory_mb: 16_384, app_safe_limit_mb: 8_704,
      estimated_active_mb: ov?.mem ?? 4_180, vlm_idle_unload_secs: 90, processing_window_size: 8,
      max_concurrent_windows: 1, llama_parallel: 6, pdf_render_dpi: 168, auto_upscale: true,
    },
    routes: BASE_ROUTES.map((r) => ({ ...(ovMap.get(r.capability) ?? r) })),
  }
}

export const FALLBACK_PRESETS: PresetBundle = {
  local_offline: createDefaultServiceHubConfig('local_offline'),
  hybrid_fast: createDefaultServiceHubConfig('hybrid_fast'),
  cloud_lite: createDefaultServiceHubConfig('cloud_lite'),
}

const mkProvider = (
  kind: 'local' | 'cloud', region: 'local' | 'cn' | 'us', id: string, name: string, protocol: string,
  base_url: string, capabilities: CapabilityId[], default_models: string[], estimated_memory_mb: number,
  notes: string, extra?: Partial<ProviderProfile>,
): ProviderProfile => ({
  id, name, kind, region, protocol, base_url, capabilities, default_models,
  secret_key_id: kind === 'cloud' ? id : null, requires_api_key: kind === 'cloud', estimated_memory_mb,
  supports_clear_thinking: false, rejects_thinking_disabled: false, supports_provider_pin: false, notes, ...extra,
})

const L = (id: string, name: string, protocol: string, url: string, caps: CapabilityId[], models: string[], mem: number, notes: string, key: string | null = null) =>
  mkProvider('local', 'local', id, name, protocol, url, caps, models, mem, notes, { secret_key_id: key })
const C = (id: string, name: string, region: 'cn' | 'us', protocol: string, url: string, caps: CapabilityId[], models: string[], notes: string, extra?: Partial<ProviderProfile>) =>
  mkProvider('cloud', region, id, name, protocol, url, caps, models, 0, notes, extra)

/** Synced 1:1 with `crates/folio-core/src/core/presets.rs` (28 curated providers). */
export const FALLBACK_PROVIDERS: ProviderProfile[] = [
  L('mineru_local', 'MinerU 4.5.6（本地 ONNX）', 'mineru_local_v1', 'http://127.0.0.1:47130/v1', ['ocr'], ['MinerU-4.5-standard', 'MinerU-4.5-basic', 'MinerU-4.5-flash', 'MinerU-4.5-advanced'], 3900, 'Folio 托管本地 ONNX 小模型 + 可选 VLM，专注复杂 PDF 版面、表格与公式 OCR。', 'mineru_local_api_key'),
  L('ovis_ocr3', 'OvisOCR 3.0（本地 Metal）', 'local_vlm_ocr', 'http://127.0.0.1:47140/v1', ['ocr'], ['OvisOCR3-Q4_K_M', 'OvisOCR3-Q8_0'], 1260, 'Folio 托管本地 Metal llama-server 0.8B 视觉 OCR，低内存快速离线解析。'),
  L('mlx_vlm', 'mlx-vlm', 'openai_compat', 'http://127.0.0.1:8080/v1', ['ocr', 'vision_qa'], ['MinerU2.5-Pro-2605-1.2B-8bit'], 1800, '独立 MLX 视觉服务（127.0.0.1:8080/v1），专用于 MLX 8-bit 视觉 OCR 与框选视觉问答，约占 1.76 GB 内存。'),
  L('llama_cpp', 'llama.cpp（Metal）', 'openai_compat', 'http://127.0.0.1:30000/v1', ['chat', 'vision_qa', 'translation', 'embedding', 'reranker'], ['Hy-MT3-1.8B-Q8_0', 'Qwen3-Embedding-0.6B-Q8_0', 'Qwen3-Reranker-0.6B-Q8_0'], 1900, '通用 GGUF Metal 推理服务（127.0.0.1:30000/v1），适合 GGUF 翻译（Hy-MT3-1.8B-Q8_0）、GGUF 向量（Qwen3-Embedding-0.6B-Q8_0）与重排（Qwen3-Reranker-0.6B-Q8_0）。'),
  L('mlx_lm', 'mlx-lm', 'openai_compat', 'http://127.0.0.1:8081/v1', ['chat', 'translation', 'postprocess'], ['Hy-MT3-1.8B-8bit'], 1900, '轻量 MLX 纯文本服务（127.0.0.1:8081/v1），适合纯文本对话与 MLX 8-bit 翻译（Hy-MT3-1.8B-8bit）。'),
  L('ollama', 'Ollama', 'ollama', 'http://127.0.0.1:11434/v1', ['chat', 'vision_qa', 'translation', 'embedding'], [], 0, '本机 Ollama 服务（127.0.0.1:11434/v1），复用已拉取的本地对话/视觉/向量模型（无原生 /rerank 接口）。'),
  L('omlx', 'oMLX（本地连续批处理）', 'openai_compat', 'http://127.0.0.1:8088/v1', ['chat', 'vision_qa', 'translation', 'embedding', 'postprocess'], ['embeddinggemma-2', 'Qwen3-Embedding-0.6B'], 256, 'Apple Silicon MLX 连续批处理服务（127.0.0.1:8088/v1），支持 SSD KV 前缀缓存，同时承载 MLX 对话/视觉/翻译与 MLX 向量模型（如 embeddinggemma-2、Qwen3-Embedding-0.6B；无原生 /rerank）。'),
  L('custom_local', '自定义本地网关', 'openai_compat', 'http://127.0.0.1:1234/v1', ['chat', 'vision_qa', 'translation', 'embedding', 'postprocess'], [], 0, '自定义本地 OpenAI 兼容网关，支持 Chat Completions / Responses、推理强度（Reasoning Level）、可选 API Key、自定义请求头与额外请求体。', 'custom_local_api_key'),
  L('mdx_local', '本地 .mdx 词典', 'local_mdx', 'file://local-mdx', ['dictionary'], [], 24, '本地只读 .mdx 词典映射（memmap2），支持 MDict v1.2 / v2.0 词库。'),
  C('dashscope', 'Alibaba DashScope（阿里云百炼 / Qwen）', 'cn', 'openai_compat', 'https://dashscope.aliyuncs.com/compatible-mode/v1', ['ocr', 'chat', 'vision_qa', 'translation', 'embedding', 'reranker', 'postprocess'], ['qwen3.5-ocr', 'qwen-vl-ocr-2025-11-20', 'qwen3.7-text-embedding', 'text-embedding-v4', 'qwen3.7-text-rerank', 'qwen3-rerank'], '重排接口使用复数路径 /compatible-api/v1/reranks。', { rerank_url: 'https://dashscope.aliyuncs.com/compatible-api/v1/reranks' }),
  C('deepseek', 'DeepSeek', 'cn', 'openai_compat', 'https://api.deepseek.com/v1', ['chat', 'translation', 'postprocess'], ['deepseek-v4-pro', 'deepseek-flash'], '支持 reasoning_content 思考流；工作日高峰计费为离峰 2 倍。'),
  C('moonshot', 'Moonshot Kimi', 'cn', 'openai_compat', 'https://api.moonshot.cn/v1', ['chat', 'translation', 'postprocess'], ['kimi-k3.1-pro', 'kimi-k3'], '长上下文对话与推理，支持 stream_options.include_usage。'),
  C('tencent', 'Tencent Hunyuan（腾讯混元）', 'cn', 'openai_compat', 'https://api.hunyuan.cloud.tencent.com/v1', ['chat', 'vision_qa', 'translation', 'embedding', 'postprocess'], ['hunyuan-turbos-latest', 'hunyuan-t1-latest', 'hunyuan-vision', 'hunyuan-embedding'], '腾讯混元 OpenAI 兼容接口，支持对话、T1 推理、视觉、翻译与向量。'),
  C('volc_ark', 'Volcengine Ark（火山引擎豆包）', 'cn', 'openai_compat', 'https://ark.cn-beijing.volces.com/api/v3', ['chat', 'vision_qa', 'translation', 'postprocess'], [], '需填写控制台部署的推理接入点 ID（ep-...）。'),
  C('zhipu_glm', 'Zhipu GLM（智谱 Z.ai）', 'cn', 'openai_compat', 'https://open.bigmodel.cn/api/paas/v4', ['ocr', 'chat', 'vision_qa', 'translation', 'postprocess'], ['glm-5.4', 'glm-5.3-flash', 'zai-org/glm-ocr'], '支持 clear_thinking 裁剪；GLM-5.4 不接受 thinking.type=disabled。', { supports_clear_thinking: true, rejects_thinking_disabled: true }),
  C('anthropic', 'Anthropic Claude', 'us', 'anthropic_messages', 'https://api.anthropic.com', ['chat', 'vision_qa', 'translation', 'postprocess'], ['claude-sonnet-5-6', 'claude-opus-5-6'], '原生 Messages API（x-api-key，anthropic-version: 2023-06-01）。'),
  C('gemini', 'Google Gemini', 'us', 'openai_compat', 'https://generativelanguage.googleapis.com/v1beta/openai/', ['chat', 'vision_qa', 'translation', 'postprocess'], ['gemini-helium', 'gemini-3.8-flash'], 'Base URL 需保留末尾 /v1beta/openai/；部分 OpenAI 参数兼容。'),
  C('mistral', 'Mistral AI', 'us', 'openai_compat', 'https://api.mistral.ai/v1', ['ocr', 'chat', 'translation', 'postprocess'], ['mistral-ocr-4-1', 'mistral-ocr-latest'], 'OCR 使用 mistral-ocr-4-1（美国区勿用 mistral-ocr-4 别名）。'),
  C('openai', 'OpenAI', 'us', 'openai_compat', 'https://api.openai.com/v1', ['chat', 'vision_qa', 'translation', 'embedding', 'postprocess'], ['gpt-6.3-astra', 'gpt-6.2-sol', 'text-embedding-3-small'], '支持对话、视觉、reasoning_effort 与向量接口。'),
  C('openrouter', 'OpenRouter', 'us', 'openai_compat', 'https://openrouter.ai/api/v1', ['chat', 'vision_qa', 'translation', 'postprocess'], [], '支持 provider 路由固定与 ZDR；已拦截 HTTP 200 content: null 异常响应。', { supports_provider_pin: true }),
  C('xai', 'xAI Grok', 'us', 'openai_compat', 'https://api.grok.com/v1', ['chat', 'vision_qa', 'translation', 'postprocess'], ['grok-4.7'], 'OpenAI 兼容接口，支持视觉与推理。'),
  C('google_translate', 'Google 翻译（免 API Key）', 'us', 'google_translate_free', 'https://translate.googleapis.com/translate_a/single', ['translation'], ['google-translate-free'], '免 API Key，支持自动探测源语言、默认中英互译与显式目标语言，遵循全局代理与离线锁。', { secret_key_id: null, requires_api_key: false }),
  C('azure_doc_intel', 'Azure Document Intelligence v4', 'us', 'structured_ocr_api', 'https://{resource}.cognitiveservices.azure.com', ['ocr'], ['prebuilt-layout'], 'api-version=2024-11-30；PDF 坐标单位为 inch，图片为 pixel。'),
  C('llamaparse', 'LlamaParse v2', 'us', 'structured_ocr_api', 'https://api.cloud.llamaindex.ai', ['ocr'], ['agentic'], 'tier 必须同时指定 version；查询需携带 expand=markdown,items。'),
  C('mineru_cloud', 'MinerU Cloud（/api/v4）', 'cn', 'mineru_cloud_v4', 'https://mineru.net/api/v4', ['ocr'], ['vlm', 'pipeline'], 'JWT 鉴权，本地文件经 /file-urls/batch 预签名上传。'),
  C('paddleocr_vl', 'PaddleOCR-VL 1.8', 'cn', 'structured_ocr_api', 'https://paddleocr.aistudio-app.com/api/v2/ocr', ['ocr'], ['PaddleOCR-VL-1.8', 'PaddleOCR-VL-1.6'], '托管 API 与自建 /layout-parsing 均使用 PaddleOCR-VL-1.8。'),
  C('reducto', 'Reducto Parse', 'us', 'structured_ocr_api', 'https://platform.reducto.ai', ['ocr'], ['r-1', 'r-1-mini'], '返回已归一化 [0,1] 坐标；大文档通过 result.url 拉取。'),
  C('textin', 'TextIn xParse（合合）', 'cn', 'structured_ocr_api', 'https://api.textin.com/ai/service/v1/pdf_to_markdown', ['ocr'], ['auto', 'scan', 'parse'], '裸二进制请求体；DPI 仅支持 72 / 144 / 216。', { secret_key_id: 'textin_secret' }),
]

type FileTuple = readonly [string, number?, string?]
const mkModel = (
  id: string, display_name: string, purpose: string, hf_repo: string, modelscope_repo: string | null,
  file_count: number | null, total_size_bytes: number | null, files: ReadonlyArray<FileTuple>,
  notes: string, provider_ids: string[], local_inference_support: LocalInferenceSupport, unsupported_reason?: string | null,
): ModelCatalogStatus => {
  const default_files = files.map(([filename, size_bytes, sha256]) => ({
    filename, ...(size_bytes !== undefined ? { size_bytes } : {}), ...(sha256 !== undefined ? { sha256 } : {}),
  }))
  return {
    entry: { id, display_name, purpose, hf_repo, modelscope_repo, file_count, total_size_bytes, default_files, notes },
    installed: false, local_path: `${DEFAULT_MODEL_DIR}/${id.replace(/\//g, '--')}`,
    resolved_sample_url: `https://huggingface.co/${hf_repo}/resolve/main/${default_files[0]?.filename ?? 'config.json'}`,
    mirror_env: [['MINERU_MODEL_SOURCE', 'huggingface']], downloadable: local_inference_support !== 'unsupported',
    local_inference_support, unsupported_reason: unsupported_reason ?? null, provider_ids, deletable: false, installed_size_bytes: null,
  }
}

const TORCH_FILES: ReadonlyArray<FileTuple> = [
  ['Layout/PP-DocLayoutV4/config.json', 4_811], ['Layout/PP-DocLayoutV4/inference.yml', 1_482], ['Layout/PP-DocLayoutV4/model.safetensors', 137_713_624], ['Layout/PP-DocLayoutV4/preprocessor_config.json', 323],
  ['MFR/pp_formulanet_plus_m_lite/PP-FormulaNet_plus-M.safetensors', 166_586_082], ['MFR/pp_formulanet_plus_m_lite/PP-FormulaNet_plus-M_inference.json', 1_392_609], ['MFR/pp_formulanet_plus_m_lite/original_ids.npy', 102_528], ['MFR/pp_formulanet_plus_m_lite/plus_m_draft.safetensors', 2_190_968],
  ['OCR/paddleocr/ch_PP-OCRv6_small_det_infer.safetensors', 9_938_124], ['OCR/paddleocr/ch_PP-OCRv6_small_rec_infer.safetensors', 21_204_736], ['OCR/paddleocr/ch_PP-OCRv6_tiny_det_infer.safetensors', 1_786_412], ['OCR/paddleocr/seal_PP-OCRv4_det_infer.safetensors', 14_402_056],
  ['Table/LynxTSR/eyes_splitter.onnx', 43_789_130], ['Table/LynxTSR/head.onnx', 4_194_299], ['Table/unet.onnx', 8_335_007],
]
const ONNX_FILES: ReadonlyArray<FileTuple> = [
  ['Layout/PP-DocLayoutV4/inference.onnx', 136_832_715], ['Layout/PP-DocLayoutV4/inference.yml', 1_482],
  ['MFR/pp_formulanet_plus_m_lite/graphs.zip', 20_678_475], ['MFR/pp_formulanet_plus_m_lite/weights.data', 181_646_464],
  ['OCR/paddleocr/ch_PP-OCRv6_small_det_infer.onnx', 9_880_512], ['OCR/paddleocr/ch_PP-OCRv6_small_det_inference.yml', 1_070],
  ['OCR/paddleocr/ch_PP-OCRv6_small_rec_infer.onnx', 21_159_378], ['OCR/paddleocr/ch_PP-OCRv6_small_rec_inference.yml', 150_752],
  ['OCR/paddleocr/ch_PP-OCRv6_tiny_det_infer.onnx', 1_780_590], ['OCR/paddleocr/ch_PP-OCRv6_tiny_det_inference.yml', 1_068],
  ['OCR/paddleocr/seal_PP-OCRv4_det_infer.onnx', 4_769_171], ['OCR/paddleocr/seal_PP-OCRv4_det_inference.yml', 711],
  ['Table/LynxTSR/eyes_splitter.onnx', 43_789_130], ['Table/LynxTSR/head.onnx', 4_194_299], ['Table/unet.onnx', 8_335_007],
]
const UNSUPPORTED_EXT = 'Folio 不托管 oMLX / 外部向量推理进程且无固定权重文件清单；请在 oMLX 或 llama.cpp 中加载模型后连接本机端点。'

/** Synced with `crates/folio-core/src/providers/model_hub.rs` (10 model entries). */
export const FALLBACK_MODELS: ModelCatalogStatus[] = [
  mkModel('MinerU-4.5_models_torch', 'MinerU 4.5 小模型（PyTorch MPS）', 'ocr_small_mps', 'opendatalab/MinerU-4.5_models_torch', 'OpenDataLab/MinerU-4.5_models_torch', 15, 411_642_191, TORCH_FILES, '15 个文件，411.6 MB（392.6 MiB），PyTorch MPS 小模型包。', ['mineru_local'], 'managed_local'),
  mkModel('MinerU-4.5_models_onnx', 'MinerU 4.5 小模型（ONNX）', 'ocr_small_onnx', 'opendatalab/MinerU-4.5_models_onnx', 'OpenDataLab/MinerU-4.5_models_onnx', 15, 433_220_824, ONNX_FILES, '15 个文件，433.2 MB（413.2 MiB），Folio 启动 MinerU 时使用的小模型后端。', ['mineru_local'], 'managed_local'),
  mkModel('MinerU2.5-Pro-2605-1.2B', 'MinerU2.5-Pro 1.2B（MLX / Safetensors）', 'ocr_vlm_mlx', 'opendatalab/MinerU2.5-Pro-2605-1.2B', 'OpenDataLab/MinerU2.5-Pro-2605-1.2B', null, null, [], 'MinerU 4.5 使用的最新视觉权重（2605）。完整 safetensors，用于进阶 mlx-vlm 8-bit 后端。', ['mlx_vlm'], 'unsupported', '完整 safetensors 仓库无固定预置文件清单，且 Folio 不托管 mlx-vlm 进程；请在终端运行 mlx-vlm 服务后通过上方接口地址连接。'),
  mkModel('MinerU2.5-Pro-2605-1.2B-GGUF', 'MinerU2.5-Pro 1.2B（GGUF Q8_0）', 'ocr_vlm_gguf', 'jinzhenj/MinerU2.5-Pro-2605-1.2B-GGUF', 'jinzhenj/MinerU2.5-Pro-2605-1.2B-GGUF', 2, 1_240_476_096, [['MinerU2.5-Pro-2605-1.2B-Q8_0.gguf', 531_066_496], ['mmproj-MinerU2.5-Pro-2605-1.2B-Q8_0.gguf', 709_409_600]], 'MinerU 4.5 默认 llama.cpp 视觉权重（主模型 + mmproj，--parallel 2）。', ['mineru_local'], 'managed_local'),
  mkModel('OvisOCR3-GGUF', 'OvisOCR 3.0 0.8B（GGUF Q4_K_M + BF16 视觉）', 'ocr_vlm_ovis', 'prithivMLmods/ATH-MaaS-OvisOCR3-GGUF', 'prithivMLmods/ATH-MaaS-OvisOCR3-GGUF', 2, 736_644_000, [['OvisOCR3.Q4_K_M.gguf', 529_297_568, 'c7b0faf006f146883dedaf1e3c886088e3a36eb8abbbb21f95122ec5c0166e1e'], ['OvisOCR3.mmproj-bf16.gguf', 207_346_432, 'b75172bce7c24944f02b8dd6cf434b3d027b7cd89f94cde73dfd07f863d281ec']], 'OvisOCR 3.0 0.8B 视觉权重（Q4_K_M 主模型 + BF16 mmproj，702.5 MiB），支持公式、表格与双栏。', ['ovis_ocr3'], 'managed_local'),
  mkModel('google/embeddinggemma-2', 'EmbeddingGemma 2（768d · MLX）', 'embedding', 'google/embeddinggemma-2', null, null, null, [], '740M 参数，768 维原生（纯文本约占 191 MB），通过 oMLX MLX 端点加载。', ['omlx'], 'unsupported', UNSUPPORTED_EXT),
  mkModel('Qwen/Qwen3-Embedding-0.6B', 'Qwen3-Embedding-0.6B（1024d · MLX）', 'embedding', 'Qwen/Qwen3-Embedding-0.6B', 'Qwen/Qwen3-Embedding-0.6B', null, null, [], '32K 上下文，1024 维原生，支持多语言 MRL；llama.cpp 请使用 GGUF（Qwen3-Embedding-0.6B-Q8_0）。', ['omlx'], 'unsupported', UNSUPPORTED_EXT),
  mkModel('Qwen/Qwen3-Reranker-0.6B', 'Qwen3-Reranker-0.6B（GGUF）', 'reranker', 'Qwen/Qwen3-Reranker-0.6B', 'Qwen/Qwen3-Reranker-0.6B', null, null, [], '0.6B 可选重排模型（需支持 /rerank 的 llama.cpp GGUF 服务），默认关闭（优先 RRF 融合）。', ['llama_cpp'], 'unsupported', UNSUPPORTED_EXT),
  mkModel('tencent/Hy-MT3-1.8B-GGUF', 'Hy-MT3 1.8B 翻译（GGUF）', 'translation', 'tencent/Hy-MT3-1.8B-GGUF', 'Tencent-Hunyuan/Hy-MT3-1.8B-GGUF', 1, 1_908_528_448, [['Hy-MT3-1.8B-Q8_0.gguf', 1_908_528_448, '03e246991a57d31fe01ac203331e032eabd327ffd0098e570411b811f6119af8']], 'Hy-MT3 1.8B 本地翻译权重（Q8_0），支持从 Hugging Face、hf-mirror 或 ModelScope 下载。', ['llama_cpp'], 'external_runtime', 'Folio 可直接下载该 GGUF 权重，但不托管通用文本 llama-server；请在外部启动 llama-server（默认端口 30000）加载后连接。'),
  mkModel('ggml-org/GLM-OCR-GGUF', 'GLM-OCR（GGUF Q8_0）', 'ocr_vlm_alt', 'ggml-org/GLM-OCR-GGUF', 'ggml-org/GLM-OCR-GGUF', 2, null, [['GLM-OCR-Q8_0.gguf'], ['mmproj-GLM-OCR-Q8_0.gguf']], '可选本地 GGUF 视觉 OCR 后端。', ['llama_cpp'], 'unsupported', '当前后端尚未接入 GLM-OCR 自动托管推理（MinerU 仅支持 MinerU2.5-Pro 视觉权重），暂不开放应用内一键下载。'),
]

const LEGACY_PROVIDER_MODEL_PURPOSES: Record<string, ReadonlyArray<string>> = {
  mineru_local: ['ocr_small_mps', 'ocr_small_onnx', 'ocr_vlm_gguf'], ovis_ocr3: ['ocr_vlm_ovis'],
  llama_cpp: ['ocr_vlm_alt', 'translation', 'reranker'], mlx_vlm: ['ocr_vlm_mlx'], omlx: ['embedding'],
}
export const filterModelsForProvider = (providerId: string, models: ReadonlyArray<ModelCatalogStatus>): ModelCatalogStatus[] =>
  models.filter((m) => Array.isArray(m.provider_ids) ? m.provider_ids.includes(providerId) : Boolean(LEGACY_PROVIDER_MODEL_PURPOSES[providerId]?.includes(m.entry.purpose)))

export const canDownloadModel = (item: ModelCatalogStatus) =>
  item.downloadable !== false && item.local_inference_support !== 'unsupported' && item.entry.default_files.length > 0

export function isModelDownloading(model: ModelCatalogStatus, batches?: Record<string, boolean>, files?: Record<string, boolean>) {
  return Boolean(batches?.[model.entry.id]) || model.entry.default_files.some((f) => files?.[`${model.entry.id}::${f.filename}`])
}

export interface StatusIndicator { state: StatusKind; label: string; title?: string }
export interface ProviderStatus {
  route: StatusIndicator
  preparation?: StatusIndicator
  download?: StatusIndicator
  runtime?: StatusIndicator
  restriction?: StatusIndicator
}
export const MODEL_DOWNLOADING: StatusIndicator = { state: 'working', label: '下载中' }
export const modelDownloadingStatus = (locale: Locale = 'zh-CN'): StatusIndicator => ({
  state: 'working',
  label: getMessages(locale).serviceHub.downloading,
})

export function resolveProviderDotState(status: ProviderStatus): ProviderDotState {
  if (status.download?.state === 'working') return 'working'
  if (status.restriction?.state === 'blocked') return 'blocked'
  if (status.runtime?.state === 'error') return 'error'
  if (status.runtime?.state === 'running') return 'running'
  if (status.route.state === 'enabled') {
    const prep = status.preparation?.state
    if (prep === 'missing' || prep === 'unconfigured' || prep === 'partial') return 'warning'
    return 'enabled'
  }
  const prep = status.preparation?.state
  if (prep === 'available' || prep === 'configured') return 'ready'
  if (prep === 'partial') return 'partial'
  if (prep === 'missing') return 'missing'
  return 'inactive'
}

export function modelFileStatus(models: ReadonlyArray<ModelCatalogStatus>, checked: boolean, downloading: boolean, locale: Locale = 'zh-CN'): StatusIndicator | undefined {
  const s = getMessages(locale).serviceHub
  const tracked = models.filter((m) => canDownloadModel(m) || m.installed || (m.installed_size_bytes ?? 0) > 0)
  if (!tracked.length) return undefined
  if (!checked) return { state: 'unknown', label: s.filesUnchecked }
  const complete = tracked.filter((m) => m.installed).length
  if (complete === tracked.length) return { state: 'available', label: s.installed }
  if (complete || tracked.some((m) => (m.installed_size_bytes ?? 0) > 0)) {
    return { state: 'partial', label: tracked.length === 1 ? s.fileIncomplete : getMessages(locale).status.partial, title: s.partialModelsTitle(complete, tracked.length) }
  }
  if (!downloading) return { state: 'missing', label: s.notInstalled }
}

export function providerRouteCapabilities(routes: ReadonlyArray<CapabilityRoute>): Map<string, CapabilityId[]> {
  const selected = new Map<string, CapabilityId[]>()
  const chat = routes.find((r) => r.capability === 'chat')
  for (const route of routes) {
    const target = route.target === 'follow_chat' ? chat : route
    if (!route.enabled || !target?.enabled || (target.target !== 'local' && target.target !== 'cloud') || !target.provider_id) continue
    const caps = selected.get(target.provider_id) ?? []
    caps.push(route.capability)
    selected.set(target.provider_id, caps)
  }
  return selected
}

function providerConfigStatus(provider: ProviderProfile, keys: Partial<Record<string, boolean>>, override?: ProviderOverride, locale: Locale = 'zh-CN'): StatusIndicator | undefined {
  const msg = getMessages(locale)
  const s = msg.serviceHub
  if (isCustomCloudGatewayId(provider.id) && Object.keys(override?.custom_headers ?? {}).length) {
    return { state: 'configured', label: msg.status.configured, title: s.customHeadersSaved }
  }
  if (provider.requires_api_key) {
    const required = [provider.secret_key_id ?? provider.id]
    if (provider.id === 'textin') required.push(TEXTIN_APP_ID_SECRET_ID)
    if (required.some((id) => keys[id] === false)) return { state: 'unconfigured', label: msg.status.unconfigured, title: s.credsMissingTitle }
    if (required.every((id) => keys[id] === true)) return { state: 'configured', label: msg.status.configured, title: s.credsSavedTitle }
    return { state: 'unknown', label: s.credsUnchecked }
  }
  if (override?.base_url?.trim()) return { state: 'configured', label: msg.status.configured, title: s.baseUrlSavedTitle }
}

export function providerRuntimeStatus(provider: ProviderProfile, running?: ReadonlyArray<string>, health?: MinerUHealthStatus | null, endpoint?: string | null, locale: Locale = 'zh-CN'): StatusIndicator | undefined {
  if (provider.kind !== 'local') return undefined
  const msg = getMessages(locale)
  const s = msg.serviceHub
  const dictionary = provider.id === 'mdx_local'
  if (provider.id === 'mineru_local') {
    if (health?.reachable) return { state: 'running', label: msg.status.running, title: s.runtimeCheckOkTitle }
    if (running?.includes(provider.id)) return { state: 'running', label: s.processRunning }
    if (health?.status === 'stopped') return { state: 'stopped', label: msg.status.stopped }
    if (health) return { state: 'error', label: s.serviceUnavailable }
    return { state: 'unknown', label: s.runtimeUnchecked }
  }
  const external: StatusIndicator = { state: 'external', label: msg.status.external, title: s.externalServiceTitle }
  if (provider.id === OVIS_OCR3_PROVIDER_ID && endpoint?.trim() && endpoint.trim().replace(/\/+$/, '').toLowerCase() !== provider.base_url.toLowerCase()) return external
  if (running?.includes(provider.id)) return { state: 'running', label: dictionary ? s.dictLoaded : msg.status.running }
  // Only the desktop-managed Ovis process and dictionary cache have negative observations in this report.
  if (provider.id === OVIS_OCR3_PROVIDER_ID || dictionary) {
    if (!running) return { state: 'unknown', label: dictionary ? s.dictUnchecked : s.runtimeUnchecked }
    return { state: 'stopped', label: dictionary ? s.dictUnloaded : s.managedNotRunning }
  }
  return external
}

export function providerRestriction(provider: ProviderProfile, offlineLock: boolean, endpoint?: string | null, locale: Locale = 'zh-CN'): StatusIndicator | undefined {
  if (!offlineLock || provider.id === 'mineru_local' || provider.protocol === 'local_mdx') return undefined
  const msg = getMessages(locale)
  if (provider.kind === 'cloud') return { state: 'blocked', label: msg.serviceHub.offlineLockRestricted, title: msg.serviceHub.offlineLockCloudTitle }
  try {
    const url = new URL(endpoint?.trim() || provider.base_url)
    if (!['http:', 'https:'].includes(url.protocol)) return undefined
    // The desktop HTTP client allows only these loopback hosts under the offline lock.
    if (['localhost', 'localhost.', '[::1]'].includes(url.hostname) || /^127\.\d+\.\d+\.\d+$/.test(url.hostname)) return undefined
    return { state: 'blocked', label: msg.serviceHub.offlineLockRestricted, title: msg.status.offlineBlocked(url.host) }
  } catch { return undefined }
}

export function providerStatus(provider: ProviderProfile, options: {
  capabilities: ReadonlyArray<CapabilityId> | undefined; files?: StatusIndicator; downloading: boolean; keys: Partial<Record<string, boolean>>; override?: ProviderOverride
  offlineLock: boolean; running?: ReadonlyArray<string>; health?: MinerUHealthStatus | null; locale?: Locale
}): ProviderStatus {
  const locale = options.locale ?? 'zh-CN'
  const msg = getMessages(locale)
  const s = msg.serviceHub
  const caps = options.capabilities
  return {
    route: !caps ? { state: 'unknown', label: s.routeUnloaded } : caps.length
      ? { state: 'enabled', label: s.routeSelected, title: caps.map((c) => msg.capabilityShort[c]).join(locale === 'en' ? ', ' : '、') }
      : { state: 'disabled', label: s.routeUnselected, title: s.routeUnselectedTitle },
    preparation: options.files ?? providerConfigStatus(provider, options.keys, options.override, locale),
    download: options.downloading ? modelDownloadingStatus(locale) : undefined,
    runtime: providerRuntimeStatus(provider, options.running, options.health, options.override?.base_url, locale),
    restriction: providerRestriction(provider, options.offlineLock, options.override?.base_url, locale),
  }
}

const RERANK_RE = /rerank/i
const EMBED_RE = /embed|bge-m3/i
export function filterModelsForCapability(models: ReadonlyArray<string>, capability: CapabilityId): string[] {
  if (capability === 'dictionary') return []
  if (capability === 'reranker') return models.filter((m) => RERANK_RE.test(m))
  if (capability === 'embedding') return models.filter((m) => EMBED_RE.test(m) && !RERANK_RE.test(m))
  if (capability === 'ocr') {
    const specific = models.filter((m) => OCR_ONLY_MODEL_RE.test(m))
    return specific.length > 0 ? specific : models.filter((m) => !EMBED_RE.test(m) && !RERANK_RE.test(m))
  }
  return models.filter((m) => !EMBED_RE.test(m) && !RERANK_RE.test(m) && !OCR_ONLY_MODEL_RE.test(m))
}

export function pickModelForCapability(provider: ProviderProfile | undefined, capability: CapabilityId, override?: ProviderOverride): string | null {
  const overrideModel = override?.default_model?.trim()
  if (overrideModel) return overrideModel
  return provider?.default_models.length ? (filterModelsForCapability(provider.default_models, capability)[0] ?? null) : null
}

/** Shared capability-route mutation helpers used by both ServiceHub and QuickRoutingPopover. */
export function mergeRouteUpdate(
  config: ServiceHubConfig,
  capability: CapabilityId,
  patch: Partial<CapabilityRoute>,
  ocrDescriptors: ReadonlyArray<OcrEngineDescriptor> = FALLBACK_OCR_ENGINE_DESCRIPTORS,
): ServiceHubConfig {
  if (capability === 'ocr') return { ...withSyncedOcrRoute(config, patch, ocrDescriptors), preset: 'custom' }
  const exists = config.routes.some((r) => r.capability === capability)
  const fallback: CapabilityRoute = { capability, enabled: false, target: 'disabled', provider_id: null, model_id: null, fallback_policy: config.fallback_policy }
  return {
    ...config,
    preset: 'custom',
    routes: exists
      ? config.routes.map((r) => (r.capability === capability ? { ...r, ...patch } : r))
      : [...config.routes, { ...fallback, ...patch }],
  }
}

export function buildRouteTargetPatch(
  providers: ReadonlyArray<ProviderProfile>,
  capability: CapabilityId,
  target: RouteTargetKind,
  config: ServiceHubConfig,
  preferredProviderId?: string | null,
): Partial<CapabilityRoute> {
  if (target === 'disabled' || target === 'follow_chat') {
    return { enabled: target === 'follow_chat', target, provider_id: null, model_id: null }
  }
  const candidates = providers.filter((p) => p.kind === target && p.capabilities.includes(capability)).sort(compareProviderNames)
  const defaultLocalOcr = capability === 'ocr' && target === 'local' ? candidates.find((p) => p.id === 'mineru_local') : undefined
  const chosen = (preferredProviderId ? candidates.find((p) => p.id === preferredProviderId) : undefined) ?? defaultLocalOcr ?? candidates[0]
  return { enabled: true, target, provider_id: chosen?.id ?? null, model_id: pickModelForCapability(chosen, capability, chosen ? config.provider_overrides?.[chosen.id] : undefined) }
}

export function buildRouteProviderPatch(
  providers: ReadonlyArray<ProviderProfile>,
  capability: CapabilityId,
  providerId: string,
  config: ServiceHubConfig,
  preferOverrideForCustomOnly = false,
): Partial<CapabilityRoute> {
  const profile = providers.find((p) => p.id === providerId)
  const ov = !preferOverrideForCustomOnly || providerId === 'custom_local' || isCustomCloudGatewayId(providerId)
    ? config.provider_overrides?.[providerId]
    : undefined
  return {
    enabled: true,
    ...(profile ? { target: profile.kind } : {}),
    provider_id: providerId || null,
    model_id: pickModelForCapability(profile, capability, ov),
  }
}

export function buildRouteTargetOptions(
  providers: ReadonlyArray<ProviderProfile>, capability: CapabilityId, currentTarget: RouteTargetKind,
  offlineLock: boolean, labels: { followChat: string; disabled: string }, includeCurrentMissing = false, locale: Locale = 'zh-CN',
): { hasLocal: boolean; hasCloud: boolean; cloudDisabled: boolean; options: Array<{ value: RouteTargetKind; label: string; disabled?: boolean }> } {
  const c = getMessages(locale).common
  const hasLocal = providers.some((p) => p.kind === 'local' && p.capabilities.includes(capability))
  const hasCloud = providers.some((p) => p.kind === 'cloud' && p.capabilities.includes(capability))
  const canFollowChat = capability !== 'ocr' && capability !== 'chat' && capability !== 'dictionary'
  const cloudDisabled = offlineLock && currentTarget !== 'cloud'
  const options: Array<{ value: RouteTargetKind; label: string; disabled?: boolean }> = []
  if (hasLocal || (includeCurrentMissing && currentTarget === 'local')) options.push({ value: 'local', label: c.local })
  if (hasCloud || (includeCurrentMissing && currentTarget === 'cloud')) options.push({ value: 'cloud', label: c.cloud, disabled: cloudDisabled })
  if (canFollowChat || (includeCurrentMissing && currentTarget === 'follow_chat')) options.push({ value: 'follow_chat', label: labels.followChat })
  options.push({ value: 'disabled', label: labels.disabled })
  return { hasLocal, hasCloud, cloudDisabled, options }
}

export function computeDynamicMemoryMb(config: ServiceHubConfig, providers: ProviderProfile[]): { naiveMb: number; peakMb: number; mutualExcluded: boolean } {
  const map = new Map(providers.map((p) => [p.id, p]))
  const chat = config.routes.find((r) => r.capability === 'chat')
  const distinctLocal = new Map<string, { mb: number; caps: Set<CapabilityId> }>()
  for (const r of config.routes) {
    if (!r.enabled) continue
    const pid = r.target === 'local' ? r.provider_id : r.target === 'follow_chat' && chat?.enabled && chat.target === 'local' ? chat.provider_id : null
    const profile = pid ? map.get(pid) : undefined
    if (profile?.kind === 'local') {
      const entry = distinctLocal.get(profile.id) ?? { mb: profile.estimated_memory_mb, caps: new Set<CapabilityId>() }
      entry.caps.add(r.capability)
      distinctLocal.set(profile.id, entry)
    }
  }
  let naiveMb = 0, heavyOcrMax = 0, heavyOcrCount = 0, heavyLlmMax = 0, heavyLlmCount = 0, shared = 0
  for (const { mb, caps } of distinctLocal.values()) {
    naiveMb += mb
    if (caps.has('ocr') && mb >= 2800) { heavyOcrMax = Math.max(heavyOcrMax, mb); heavyOcrCount += 1 }
    else if ((caps.has('chat') || caps.has('translation')) && mb >= 2800) { heavyLlmMax = Math.max(heavyLlmMax, mb); heavyLlmCount += 1 }
    else shared += mb
  }
  if (config.memory_budget.total_unified_memory_mb <= 16_384 && ((heavyOcrCount > 0 && heavyLlmCount > 0) || heavyLlmCount >= 2)) {
    return { naiveMb, peakMb: shared + Math.max(heavyOcrMax, heavyLlmMax), mutualExcluded: true }
  }
  return { naiveMb, peakMb: naiveMb, mutualExcluded: false }
}

import type {
  CapabilityId,
  CapabilityRoute,
  ModelCatalogStatus,
  PresetBundle,
  PresetId,
  ProviderProfile,
  ServiceHubConfig,
} from '@/lib/ipc'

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
    model_dir: '~/Library/Application Support/Folio/models',
    model_source: 'huggingface',
    default_parse_tier: 'high',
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
      route('ocr', true, 'local', 'mineru_local', 'MinerU-4.5-high'),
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
      route('ocr', true, 'local', 'mineru_local', 'MinerU-4.5-high'),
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

/** Synced 1:1 with `crates/folio-core/src/core/presets.rs` (29 providers). */
export const FALLBACK_PROVIDERS: ProviderProfile[] = [
  // 8 local Apple Silicon runtimes
  localPreset('mineru_local', 'MinerU 4.5.6（本地 ONNX）', 'mineru_local_v1', 'http://127.0.0.1:8000/v1', ['ocr'], ['MinerU-4.5-high', 'MinerU-4.5-medium', 'MinerU-4.5-flash', 'MinerU-4.5-xhigh'], 3900, 'ONNX 小模型（433 MB）+ Q8_0 视觉模型，窗口 16 页，空闲 90 秒卸载。', 'mineru_local_api_key'),
  localPreset('omlx', 'oMLX（本地连续批处理）', 'openai_compat', 'http://127.0.0.1:8088/v1', ['chat', 'vision_qa', 'translation', 'embedding', 'postprocess'], ['embeddinggemma-2'], 256, '支持 OpenAI / Anthropic 协议与 SSD KV 前缀缓存。'),
  localPreset('llama_cpp', 'llama.cpp（Metal）', 'openai_compat', 'http://127.0.0.1:30000/v1', ['chat', 'vision_qa', 'translation', 'embedding', 'reranker'], ['Hy-MT3-1.8B-Q8_0', 'Qwen3-Embedding-0.6B-Q8_0', 'Qwen3-Reranker-0.6B-Q8_0'], 1900, 'Metal Q8_0，默认 --parallel 2，兼容标准 GGUF 权重。'),
  localPreset('mlx_lm', 'mlx-lm', 'openai_compat', 'http://127.0.0.1:8081/v1', ['chat', 'translation', 'postprocess'], ['Hy-MT3-1.8B-8bit'], 1900, 'Apple Silicon MLX 8-bit 文本推理服务。'),
  localPreset('mlx_vlm', 'mlx-vlm', 'openai_compat', 'http://127.0.0.1:8080/v1', ['ocr', 'vision_qa'], ['MinerU2.5-Pro-2605-1.2B-8bit'], 1800, '进阶 8-bit 视觉模型后端，约占 1.76 GB 内存。'),
  localPreset('ollama', 'Ollama', 'ollama', 'http://127.0.0.1:11434/v1', ['chat', 'vision_qa', 'translation', 'embedding'], [], 0, '复用本机 Ollama 服务；无原生 /rerank 接口。'),
  localPreset('custom_local', '自定义本地网关', 'openai_compat', 'http://127.0.0.1:1234/v1', ['chat', 'vision_qa', 'translation', 'embedding', 'postprocess'], [], 0, '填写本机或局域网 OpenAI 兼容网关的 URL、模型名和可选 API Key。', 'custom_local_api_key'),
  localPreset('mdx_local', '本地 .mdx 词典', 'local_mdx', 'file://local-mdx', ['dictionary'], [], 24, 'memmap2 只读映射，支持 MDict v1.2 / v2.0 词库。'),

  // 7 CN cloud LLM/API providers
  cloudPreset('deepseek', 'DeepSeek', 'cn', 'openai_compat', 'https://api.deepseek.com/v1', ['chat', 'translation', 'postprocess'], ['deepseek-v4-pro', 'deepseek-flash'], '支持 reasoning_content 思考流；工作日高峰计费为离峰 2 倍。'),
  cloudPreset('dashscope', '阿里云 Qwen / DashScope', 'cn', 'openai_compat', 'https://dashscope.aliyuncs.com/compatible-mode/v1', ['ocr', 'chat', 'vision_qa', 'translation', 'embedding', 'reranker', 'postprocess'], ['qwen3.5-ocr', 'qwen-vl-ocr-2025-11-20', 'qwen3.7-text-embedding', 'text-embedding-v4', 'qwen3.7-text-rerank', 'qwen3-rerank'], '重排接口使用复数路径 /compatible-api/v1/reranks。', { rerank_url: 'https://dashscope.aliyuncs.com/compatible-api/v1/reranks' }),
  cloudPreset('zhipu_glm', '智谱 GLM（Z.ai）', 'cn', 'openai_compat', 'https://open.bigmodel.cn/api/paas/v4', ['ocr', 'chat', 'vision_qa', 'translation', 'postprocess'], ['glm-5.4', 'glm-5.3-flash', 'zai-org/glm-ocr'], '支持 clear_thinking 裁剪；GLM-5.4 不接受 thinking.type=disabled。', { supports_clear_thinking: true, rejects_thinking_disabled: true }),
  cloudPreset('moonshot', 'Moonshot Kimi', 'cn', 'openai_compat', 'https://api.moonshot.cn/v1', ['chat', 'translation', 'postprocess'], ['kimi-k3.1-pro', 'kimi-k3'], '长上下文对话与推理，支持 stream_options.include_usage。'),
  cloudPreset('volc_ark', '火山引擎豆包（Ark）', 'cn', 'openai_compat', 'https://ark.cn-beijing.volces.com/api/v3', ['chat', 'vision_qa', 'translation', 'postprocess'], [], '需填写控制台部署的推理接入点 ID（ep-...）。'),
  cloudPreset('minimax', 'MiniMax', 'cn', 'openai_compat', 'https://api.minimaxi.com/v1', ['chat', 'vision_qa', 'translation', 'postprocess'], ['MiniMax-M4', 'MiniMax-M4-Highspeed', 'MiniMax-M3.1-Flash'], 'M3/M4 支持视觉输入，推理内容通过 reasoning_content 返回。'),
  cloudPreset('siliconflow', '硅基流动 SiliconFlow', 'cn', 'openai_compat', 'https://api.siliconflow.cn/v1', ['chat', 'vision_qa', 'translation', 'embedding', 'reranker', 'postprocess'], ['Qwen/Qwen3-Reranker-0.6B', 'BAAI/bge-reranker-v2-m3'], '聚合对话、向量与重排（/v1/rerank）。', { rerank_url: 'https://api.siliconflow.cn/v1/rerank' }),

  // 8 US cloud LLM/API providers
  cloudPreset('openai', 'OpenAI', 'us', 'openai_compat', 'https://api.openai.com/v1', ['chat', 'vision_qa', 'translation', 'embedding', 'postprocess'], ['gpt-6.3-astra', 'gpt-6.2-sol', 'text-embedding-3-small'], '支持对话、视觉、reasoning_effort 与向量接口。'),
  cloudPreset('anthropic', 'Anthropic Claude', 'us', 'anthropic_messages', 'https://api.anthropic.com', ['chat', 'vision_qa', 'translation', 'postprocess'], ['claude-sonnet-5-6', 'claude-opus-5-6'], '原生 Messages API（x-api-key，anthropic-version: 2023-06-01）。'),
  cloudPreset('gemini', 'Google Gemini', 'us', 'openai_compat', 'https://generativelanguage.googleapis.com/v1beta/openai/', ['chat', 'vision_qa', 'translation', 'postprocess'], ['gemini-helium', 'gemini-3.8-flash'], 'Base URL 需保留末尾 /v1beta/openai/；部分 OpenAI 参数兼容。'),
  cloudPreset('xai', 'xAI Grok', 'us', 'openai_compat', 'https://api.grok.com/v1', ['chat', 'vision_qa', 'translation', 'postprocess'], ['grok-4.7'], 'OpenAI 兼容接口，支持视觉与推理。'),
  cloudPreset('openrouter', 'OpenRouter', 'us', 'openai_compat', 'https://openrouter.ai/api/v1', ['chat', 'vision_qa', 'translation', 'postprocess'], [], '支持 provider 路由固定与 ZDR；已拦截 HTTP 200 content: null 异常响应。', { supports_provider_pin: true }),
  cloudPreset('fireworks', 'Fireworks AI', 'us', 'openai_compat', 'https://api.fireworks.ai/inference/v1', ['chat', 'vision_qa', 'translation', 'postprocess'], [], '开放权重高速推理，OpenAI 兼容。'),
  cloudPreset('together', 'Together AI', 'us', 'openai_compat', 'https://api.together.xyz/v1', ['chat', 'vision_qa', 'translation', 'embedding', 'postprocess'], [], '开放权重推理与向量服务。'),
  cloudPreset('mistral', 'Mistral AI', 'us', 'openai_compat', 'https://api.mistral.ai/v1', ['ocr', 'chat', 'translation', 'postprocess'], ['mistral-ocr-4-1', 'mistral-ocr-latest'], 'OCR 使用 mistral-ocr-4-1（美国区勿用 mistral-ocr-4 别名）。'),

  // 6 dedicated structured OCR cloud presets
  cloudPreset('mineru_cloud', 'MinerU Cloud（/api/v4）', 'cn', 'mineru_cloud_v4', 'https://mineru.net/api/v4', ['ocr'], ['vlm', 'pipeline'], 'JWT 鉴权，本地文件经 /file-urls/batch 预签名上传。'),
  cloudPreset('paddleocr_vl', 'PaddleOCR-VL 1.8', 'cn', 'structured_ocr_api', 'https://paddleocr.aistudio-app.com/api/v2/ocr', ['ocr'], ['PaddleOCR-VL-1.8', 'PaddleOCR-VL-1.6'], '托管 API 与自建 /layout-parsing 均使用 PaddleOCR-VL-1.8。'),
  cloudPreset('textin', '合合 TextIn xParse', 'cn', 'structured_ocr_api', 'https://api.textin.com/ai/service/v1/pdf_to_markdown', ['ocr'], ['auto', 'scan', 'parse'], '裸二进制请求体；DPI 仅支持 72 / 144 / 216。', { secret_key_id: 'textin_secret' }),
  cloudPreset('llamaparse', 'LlamaParse v2', 'us', 'structured_ocr_api', 'https://api.cloud.llamaindex.ai', ['ocr'], ['agentic'], 'tier 必须同时指定 version；查询需携带 expand=markdown,items。'),
  cloudPreset('reducto', 'Reducto Parse', 'us', 'structured_ocr_api', 'https://platform.reducto.ai', ['ocr'], ['r-1', 'r-1-mini'], '返回已归一化 [0,1] 坐标；大文档通过 result.url 拉取。'),
  cloudPreset('azure_doc_intel', 'Azure Document Intelligence v4', 'us', 'structured_ocr_api', 'https://{resource}.cognitiveservices.azure.com', ['ocr'], ['prebuilt-layout'], 'api-version=2024-11-30；PDF 坐标单位为 inch，图片为 pixel。'),
]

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
): ModelCatalogStatus {
  const slug = id.replace(/\//g, '--')
  return {
    entry: { id, display_name, purpose, hf_repo, modelscope_repo, file_count, total_size_bytes, default_files, notes },
    installed: false,
    local_path: `~/Library/Application Support/Folio/models/${slug}`,
    resolved_sample_url: default_files[0]
      ? `https://huggingface.co/${hf_repo}/resolve/main/${default_files[0].filename}`
      : `https://huggingface.co/${hf_repo}/resolve/main/config.json`,
    mirror_env: [['MINERU_MODEL_SOURCE', 'huggingface']],
  }
}

const TORCH_FILES: ModelCatalogStatus['entry']['default_files'] = [
  { filename: 'Layout/PP-DocLayoutV4/config.json', size_bytes: 4_811, sha256: 'e127db48760be55219b4873cd0e01e2284f4a6539193967b50dbf81014cf0aae' },
  { filename: 'Layout/PP-DocLayoutV4/inference.yml', size_bytes: 1_482, sha256: '12073ce49d0f7c96fc5ad5ebda2098267913b6b4a21fe453a9085765034ee408' },
  { filename: 'Layout/PP-DocLayoutV4/model.safetensors', size_bytes: 137_713_624, sha256: '93a2f6c7a0bdfe5c1d362d8494f042529fe62418967adeaa9126450a48cc38ee' },
  { filename: 'Layout/PP-DocLayoutV4/preprocessor_config.json', size_bytes: 323, sha256: '48755e11ce7ce77d0a9438cc85d1f2350ec3d37d2fbacff82f38e0150d747f29' },
  { filename: 'MFR/pp_formulanet_plus_m_lite/PP-FormulaNet_plus-M.safetensors', size_bytes: 166_586_082, sha256: 'dab6f2b433a6288a8961f4e51b5a4c9eca75ce761727cd5d1556081d89b7ccf8' },
  { filename: 'MFR/pp_formulanet_plus_m_lite/PP-FormulaNet_plus-M_inference.json', size_bytes: 1_392_609, sha256: 'abbfa10f81f12305dda7c51a84e618571347043ef926586e38fcc4703b05cfdb' },
  { filename: 'MFR/pp_formulanet_plus_m_lite/original_ids.npy', size_bytes: 102_528, sha256: '2876bd8e458e778dd5a789a650e3a20ea5bdaadb1568ef062ed9a9ca3d25b7fc' },
  { filename: 'MFR/pp_formulanet_plus_m_lite/plus_m_draft.safetensors', size_bytes: 2_190_968, sha256: '10999d4642e9fd36bbfd0e285b82f52c54085a94533fa8f6f5164cc1c7f1be4c' },
  { filename: 'OCR/paddleocr/ch_PP-OCRv6_small_det_infer.safetensors', size_bytes: 9_938_124, sha256: '89a96a8adc4e9cd0c994098edc76022e496d35844392562b4694c8fbc583f2da' },
  { filename: 'OCR/paddleocr/ch_PP-OCRv6_small_rec_infer.safetensors', size_bytes: 21_204_736, sha256: 'f65a332afe5aa663f0b9d5706f4ae8457b5b4058a842d5c1eb22df505c27d642' },
  { filename: 'OCR/paddleocr/ch_PP-OCRv6_tiny_det_infer.safetensors', size_bytes: 1_786_412, sha256: 'cae3c88d2a9902fd0293e6b17990428f54bfa7ec98f800a4368e95423a754d16' },
  { filename: 'OCR/paddleocr/seal_PP-OCRv4_det_infer.safetensors', size_bytes: 14_402_056, sha256: 'cf82892e710ecc8d6093f13478a72a41605c861e594ec6a49f7fefa9215236f2' },
  { filename: 'Table/LynxTSR/eyes_splitter.onnx', size_bytes: 43_789_130, sha256: '49fce9ac7aed286352c6590e5e3fd954039b309ada764f92d6a0c49566402198' },
  { filename: 'Table/LynxTSR/head.onnx', size_bytes: 4_194_299, sha256: 'f1e88cd6255c7083ce0a49fbd0210949686a0be921984e21e5507d9b114103bb' },
  { filename: 'Table/unet.onnx', size_bytes: 8_335_007, sha256: '0ea48d3a17e35ef5c2e498a5e799566073234d39b1079ca21d9f4fafe73c6d20' },
]

const ONNX_FILES: ModelCatalogStatus['entry']['default_files'] = [
  { filename: 'Layout/PP-DocLayoutV4/inference.onnx', size_bytes: 136_832_715, sha256: '47e158c877ba082674a00463e01a52aa84917f3ba5a2c77731688c85eb4b6e75' },
  { filename: 'Layout/PP-DocLayoutV4/inference.yml', size_bytes: 1_482, sha256: '12073ce49d0f7c96fc5ad5ebda2098267913b6b4a21fe453a9085765034ee408' },
  { filename: 'MFR/pp_formulanet_plus_m_lite/graphs.zip', size_bytes: 20_678_475, sha256: '531ad1c92aaa1fa84f7f0f30f5344bed5b085e021354a3fd73241b350162857d' },
  { filename: 'MFR/pp_formulanet_plus_m_lite/weights.data', size_bytes: 181_646_464, sha256: '1a06e1d27c810ffece90908b51af070c5ee066280cc970939d62a7c00a3893dd' },
  { filename: 'OCR/paddleocr/ch_PP-OCRv6_small_det_infer.onnx', size_bytes: 9_880_512, sha256: 'd73e0058b7a8086bbd57f3d10b8bcd4ff95363f67e06e2762b5e814fe9c9410e' },
  { filename: 'OCR/paddleocr/ch_PP-OCRv6_small_det_inference.yml', size_bytes: 1_070, sha256: 'ec3a7a04155cfe4393d1cdac866da47cbfafc7f2ee202d684d04d281f80427c6' },
  { filename: 'OCR/paddleocr/ch_PP-OCRv6_small_rec_infer.onnx', size_bytes: 21_159_378, sha256: '5435fd747c9e0efe15a96d0b378d5bd157e9492ed8fd80edf08f30d02fa24634' },
  { filename: 'OCR/paddleocr/ch_PP-OCRv6_small_rec_inference.yml', size_bytes: 150_752, sha256: 'c0541b06832948d7d3052e9ac6b572c6063d79ecd800493f4ec14d1b901c16d7' },
  { filename: 'OCR/paddleocr/ch_PP-OCRv6_tiny_det_infer.onnx', size_bytes: 1_780_590, sha256: '193bab7a04fca699a6c82e6abb5b81bdb28177f0abd4062552b04908dafb19f8' },
  { filename: 'OCR/paddleocr/ch_PP-OCRv6_tiny_det_inference.yml', size_bytes: 1_068, sha256: 'a1fa68ab31e29252936328e728633180908f997023d9eacb81f175e326676554' },
  { filename: 'OCR/paddleocr/seal_PP-OCRv4_det_infer.onnx', size_bytes: 4_769_171, sha256: '3e190df84542c2756975febe8f73603b587a23c7f7badfdd3fc8a986540d5bc0' },
  { filename: 'OCR/paddleocr/seal_PP-OCRv4_det_inference.yml', size_bytes: 711, sha256: 'e5b8dd5a727602bdd526d9db152cc767bc761198c453460df7c8f7ae59d2ea3c' },
  { filename: 'Table/LynxTSR/eyes_splitter.onnx', size_bytes: 43_789_130, sha256: '49fce9ac7aed286352c6590e5e3fd954039b309ada764f92d6a0c49566402198' },
  { filename: 'Table/LynxTSR/head.onnx', size_bytes: 4_194_299, sha256: 'f1e88cd6255c7083ce0a49fbd0210949686a0be921984e21e5507d9b114103bb' },
  { filename: 'Table/unet.onnx', size_bytes: 8_335_007, sha256: '0ea48d3a17e35ef5c2e498a5e799566073234d39b1079ca21d9f4fafe73c6d20' },
]

/** Synced with `crates/folio-core/src/providers/model_hub.rs` (9 model entries). */
export const FALLBACK_MODELS: ModelCatalogStatus[] = [
  modelStatus('MinerU-4.5_models_torch', 'MinerU 4.5 小模型（PyTorch MPS）', 'ocr_small_mps', 'opendatalab/MinerU-4.5_models_torch', 'OpenDataLab/MinerU-4.5_models_torch', 15, 411_642_191, TORCH_FILES, '15 个文件，411.6 MB（392.6 MiB），PyTorch MPS 小模型包。'),
  modelStatus('MinerU-4.5_models_onnx', 'MinerU 4.5 小模型（ONNX）', 'ocr_small_onnx', 'opendatalab/MinerU-4.5_models_onnx', 'OpenDataLab/MinerU-4.5_models_onnx', 15, 433_220_824, ONNX_FILES, '15 个文件，433.2 MB（413.2 MiB），Folio 启动 MinerU 时使用的小模型后端。'),
  modelStatus('MinerU2.5-Pro-2605-1.2B', 'MinerU2.5-Pro 1.2B（MLX / Safetensors）', 'ocr_vlm_mlx', 'opendatalab/MinerU2.5-Pro-2605-1.2B', 'OpenDataLab/MinerU2.5-Pro-2605-1.2B', null, null, [], 'MinerU 4.5 使用的最新视觉权重（2605）。完整 safetensors，用于进阶 mlx-vlm 8-bit 后端。'),
  modelStatus('MinerU2.5-Pro-2605-1.2B-GGUF', 'MinerU2.5-Pro 1.2B（GGUF Q8_0）', 'ocr_vlm_gguf', 'jinzhenj/MinerU2.5-Pro-2605-1.2B-GGUF', 'jinzhenj/MinerU2.5-Pro-2605-1.2B-GGUF', 2, 1_240_476_096, [{ filename: 'MinerU2.5-Pro-2605-1.2B-Q8_0.gguf', size_bytes: 531_066_496 }, { filename: 'mmproj-MinerU2.5-Pro-2605-1.2B-Q8_0.gguf', size_bytes: 709_409_600 }], 'MinerU 4.5 默认 llama.cpp 视觉权重（主模型 + mmproj，--parallel 2）。'),
  modelStatus('google/embeddinggemma-2', 'EmbeddingGemma 2（768d）', 'embedding', 'google/embeddinggemma-2', null, null, null, [], '740M 参数，768 维原生（纯文本约占 191 MB）。'),
  modelStatus('Qwen/Qwen3-Embedding-0.6B', 'Qwen3-Embedding-0.6B（1024d）', 'embedding', 'Qwen/Qwen3-Embedding-0.6B', 'Qwen/Qwen3-Embedding-0.6B', null, null, [], '32K 上下文，1024 维原生，支持多语言 MRL。'),
  modelStatus('Qwen/Qwen3-Reranker-0.6B', 'Qwen3-Reranker-0.6B', 'reranker', 'Qwen/Qwen3-Reranker-0.6B', 'Qwen/Qwen3-Reranker-0.6B', null, null, [], '0.6B 可选重排模型，默认关闭（优先 RRF 融合）。'),
  modelStatus('tencent/Hy-MT3-1.8B-GGUF', 'Hy-MT3 1.8B 翻译（GGUF）', 'translation', 'tencent/Hy-MT3-1.8B-GGUF', 'Tencent-Hunyuan/Hy-MT3-1.8B-GGUF', 1, 1_908_528_448, [{ filename: 'Hy-MT3-1.8B-Q8_0.gguf', size_bytes: 1_908_528_448, sha256: '03e246991a57d31fe01ac203331e032eabd327ffd0098e570411b811f6119af8' }], 'Hy-MT3 最小规格，默认 Q8_0。其他参数量或量化可以从 Hugging Face 或 HF-Mirror 下载。'),
  modelStatus('ggml-org/GLM-OCR-GGUF', 'GLM-OCR（GGUF Q8_0）', 'ocr_vlm_alt', 'ggml-org/GLM-OCR-GGUF', 'ggml-org/GLM-OCR-GGUF', 2, null, [{ filename: 'GLM-OCR-Q8_0.gguf' }, { filename: 'mmproj-GLM-OCR-Q8_0.gguf' }], '可选本地 GGUF 视觉 OCR 后端。'),
]

const PROVIDER_MODEL_PURPOSES: Record<string, ReadonlyArray<string>> = {
  mineru_local: ['ocr_small_mps', 'ocr_small_onnx', 'ocr_vlm_gguf', 'ocr_vlm_alt'],
  llama_cpp: ['ocr_vlm_gguf', 'ocr_vlm_alt', 'translation', 'embedding', 'reranker'],
  mlx_vlm: ['ocr_vlm_mlx'],
  mlx_lm: ['translation'],
  omlx: ['embedding', 'reranker'],
  ollama: [],
  mdx_local: [],
}

/** Return only the local model entries relevant to the selected provider runtime. */
export function filterModelsForProvider(
  providerId: string,
  models: ReadonlyArray<ModelCatalogStatus>,
): ModelCatalogStatus[] {
  const allowed = PROVIDER_MODEL_PURPOSES[providerId]
  if (!allowed) return []
  return models.filter((m) => allowed.includes(m.entry.purpose))
}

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

  const mutualExcluded = (heavyOcr > 0 && heavyLlm > 0) || heavyLlmCount >= 2
  const peakMb = mutualExcluded ? shared + Math.max(heavyOcr, heavyLlm) : naiveMb
  return { naiveMb, peakMb, mutualExcluded }
}

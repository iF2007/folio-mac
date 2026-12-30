import type { ModelCatalogStatus, OcrEngineDescriptor, OcrParseProfileOption, ProviderProfile } from '@/lib/ipc'
import type { Locale } from './index'

interface ProviderOverlay { name?: string; notes?: string }
interface ModelOverlay { display_name?: string; notes?: string; unsupported_reason?: string }
interface OcrOverlay {
  display_name?: string
  runtime_summary?: string
  profiles?: Partial<Record<string, { short_label: string; label: string; description: string }>>
}

const PROVIDER_EN: Record<string, ProviderOverlay> = {
  mineru_local: {
    name: 'MinerU 4.5.6 (Local ONNX)',
    notes: 'Folio-managed local ONNX models + optional VLM for complex PDF layout, tables, and formulas.',
  },
  ovis_ocr3: {
    name: 'OvisOCR 3.0 (Local Metal)',
    notes: 'Folio-managed local Metal llama-server 0.8B vision OCR for fast, low-memory offline parsing.',
  },
  mlx_vlm: {
    name: 'mlx-vlm',
    notes: 'External MLX vision server (127.0.0.1:8080/v1) for 8-bit MLX OCR and visual region Q&A (~1.76 GB RAM).',
  },
  llama_cpp: {
    name: 'llama.cpp (Metal)',
    notes: 'General GGUF Metal inference server (127.0.0.1:30000/v1) for translation, embeddings, and reranking.',
  },
  mlx_lm: {
    name: 'mlx-lm',
    notes: 'Lightweight MLX text server (127.0.0.1:8081/v1) for text chat and 8-bit MLX translation.',
  },
  ollama: {
    name: 'Ollama',
    notes: 'Local Ollama server (127.0.0.1:11434/v1) reusing pulled chat, vision, and embedding models (no native /rerank).',
  },
  omlx: {
    name: 'oMLX (Local Continuous Batching)',
    notes: 'Apple Silicon MLX continuous-batching server (127.0.0.1:8088/v1) with SSD KV prefix cache for chat, vision, translation, and embeddings.',
  },
  custom_local: {
    name: 'Custom Local Gateway',
    notes: 'Custom OpenAI-compatible local gateway supporting Chat Completions / Responses, reasoning level, optional API key, custom headers, and extra body.',
  },
  mdx_local: {
    name: 'Local .mdx Dictionary',
    notes: 'Read-only memory-mapped local .mdx dictionaries (MDict v1.2 / v2.0).',
  },
  dashscope: {
    name: 'Alibaba DashScope (Qwen)',
    notes: 'Uses plural path /compatible-api/v1/reranks for reranking.',
  },
  deepseek: {
    notes: 'Supports reasoning_content streams; peak weekday pricing is 2x off-peak.',
  },
  moonshot: {
    notes: 'Long-context chat and reasoning with stream_options.include_usage support.',
  },
  tencent: {
    name: 'Tencent Hunyuan',
    notes: 'OpenAI-compatible endpoint supporting chat, T1 reasoning, vision, translation, and embeddings.',
  },
  volc_ark: {
    name: 'Volcengine Ark (Doubao)',
    notes: 'Enter your deployed inference endpoint ID (ep-...).',
  },
  zhipu_glm: {
    name: 'Zhipu GLM (Z.ai)',
    notes: 'Supports clear_thinking trimming; GLM-5.4 rejects thinking.type=disabled.',
  },
  anthropic: {
    notes: 'Native Messages API (x-api-key, anthropic-version: 2023-06-01).',
  },
  gemini: {
    notes: 'Keep the trailing /v1beta/openai/ in Base URL.',
  },
  mistral: {
    notes: 'Use mistral-ocr-4-1 for OCR (avoid the mistral-ocr-4 alias in US regions).',
  },
  openai: {
    notes: 'Supports chat, vision, reasoning_effort, and embeddings.',
  },
  openrouter: {
    notes: 'Supports provider pinning and ZDR; guards against HTTP 200 content: null responses.',
  },
  xai: {
    notes: 'OpenAI-compatible API supporting vision and reasoning.',
  },
  google_translate: {
    name: 'Google Translate (No API Key)',
    notes: 'Keyless translation with auto language detection and ZH↔EN default; respects proxy and offline lock.',
  },
  azure_doc_intel: {
    notes: 'api-version=2024-11-30; PDF coordinates in inches, images in pixels.',
  },
  llamaparse: {
    notes: 'tier requires version; queries must include expand=markdown,items.',
  },
  mineru_cloud: {
    name: 'MinerU Cloud (/api/v4)',
    notes: 'JWT auth with pre-signed uploads via /file-urls/batch.',
  },
  paddleocr_vl: {
    notes: 'Both hosted API and self-hosted /layout-parsing use PaddleOCR-VL-1.8.',
  },
  reducto: {
    notes: 'Returns normalized [0,1] coordinates; large documents fetched via result.url.',
  },
  textin: {
    name: 'TextIn xParse',
    notes: 'Raw binary request body; DPI accepts only 72 / 144 / 216.',
  },
}

const MODEL_EN: Record<string, ModelOverlay> = {
  'MinerU-4.5_models_torch': {
    display_name: 'MinerU 4.5 Compact Models (PyTorch MPS)',
    notes: '15 files, 411.6 MB (392.6 MiB), PyTorch MPS compact model pack.',
  },
  'MinerU-4.5_models_onnx': {
    display_name: 'MinerU 4.5 Compact Models (ONNX)',
    notes: '15 files, 433.2 MB (413.2 MiB), default compact backend used by Folio when launching MinerU.',
  },
  'MinerU2.5-Pro-2605-1.2B': {
    display_name: 'MinerU2.5-Pro 1.2B (MLX / Safetensors)',
    notes: 'Full safetensors vision weights for external mlx-vlm 8-bit servers.',
    unsupported_reason: 'Full safetensors repo has no fixed file list and Folio does not manage mlx-vlm. Run mlx-vlm externally and connect via the Base URL above.',
  },
  'MinerU2.5-Pro-2605-1.2B-GGUF': {
    display_name: 'MinerU2.5-Pro 1.2B (GGUF Q8_0)',
    notes: 'Default MinerU 4.5 llama.cpp vision weights (main model + mmproj, --parallel 2).',
  },
  'OvisOCR3-GGUF': {
    display_name: 'OvisOCR 3.0 0.8B (GGUF Q4_K_M + BF16 Vision)',
    notes: 'OvisOCR 3.0 0.8B vision weights (Q4_K_M + BF16 mmproj, 702.5 MiB) for formulas, tables, and multi-column pages.',
  },
  'google/embeddinggemma-2': {
    display_name: 'EmbeddingGemma 2 (768d · MLX)',
    notes: '740M params, 768d native (~191 MB text-only), served via oMLX MLX endpoint.',
    unsupported_reason: 'Folio does not manage oMLX or external embedding servers and no fixed file manifest exists. Load the model in oMLX or llama.cpp and connect locally.',
  },
  'Qwen/Qwen3-Embedding-0.6B': {
    display_name: 'Qwen3-Embedding-0.6B (1024d · MLX)',
    notes: '32K context, 1024d native, multilingual MRL; use GGUF (Qwen3-Embedding-0.6B-Q8_0) for llama.cpp.',
    unsupported_reason: 'Folio does not manage oMLX or external embedding servers and no fixed file manifest exists. Load the model in oMLX or llama.cpp and connect locally.',
  },
  'Qwen/Qwen3-Reranker-0.6B': {
    display_name: 'Qwen3-Reranker-0.6B (GGUF)',
    notes: 'Optional 0.6B reranker (requires llama.cpp /rerank support); off by default (RRF fusion used).',
    unsupported_reason: 'Folio does not manage oMLX or external reranker servers and no fixed file manifest exists. Load the model in llama.cpp and connect locally.',
  },
  'tencent/Hy-MT3-1.8B-GGUF': {
    display_name: 'Hy-MT3 1.8B Translation (GGUF)',
    notes: 'Hy-MT3 1.8B local translation weights (Q8_0) downloadable from Hugging Face, hf-mirror, or ModelScope.',
    unsupported_reason: 'Folio can download this GGUF file, but does not manage general-purpose llama-server. Start llama-server externally (default port 30000) to connect.',
  },
  'ggml-org/GLM-OCR-GGUF': {
    display_name: 'GLM-OCR (GGUF Q8_0)',
    notes: 'Optional local GGUF vision OCR backend.',
    unsupported_reason: 'Managed GLM-OCR inference is not integrated yet (MinerU supports MinerU2.5-Pro vision weights only).',
  },
}

const OCR_EN: Record<string, OcrOverlay> = {
  mineru_local: {
    display_name: 'MinerU 4.5.6 (Local ONNX)',
    runtime_summary: 'Folio-managed local mineru-api (ONNX compact models + 1.2B GGUF VLM), started on demand and unloaded when idle.',
    profiles: {
      flash: { short_label: 'Flash', label: 'Quick preview (flash)', description: 'Fast text and layout extraction for initial import preview.' },
      basic: { short_label: 'Basic', label: 'Local ONNX (basic)', description: 'Compact ONNX models for layout, OCR, tables, and formulas without loading VLM.' },
      standard: { short_label: 'Standard', label: 'Balanced (standard)', description: 'Compact models + 1.2B VLM to refine complex formulas and charts.' },
      advanced: { short_label: 'Advanced', label: 'Full vision (advanced)', description: 'Full-page 1.2B VLM parsing for scans and dense formula pages.' },
    },
  },
  ovis_ocr3: {
    display_name: 'OvisOCR 3.0 (Local Metal)',
    runtime_summary: 'Folio-managed local llama-server (Metal adaptive concurrency), unloaded when idle to free unified memory.',
    profiles: {
      basic: { short_label: 'Fast', label: 'Fast · Markdown align', description: 'Fast Markdown recognition aligned to native PDF text lines.' },
      standard: { short_label: 'Standard', label: 'Standard · Hybrid fast', description: 'Fast Markdown + native layout localization for 2x+ speed and accurate boxes.' },
      advanced: { short_label: 'Advanced', label: 'Advanced · Structured JSON', description: 'End-to-end structured JSON with normalized coordinates, LaTeX, and HTML tables.' },
    },
  },
  mineru_cloud: {
    display_name: 'MinerU Cloud (/api/v4)',
    runtime_summary: 'Cloud MinerU /api/v4 controlled by routed model (vlm / pipeline) and parse mode.',
  },
  textin: {
    display_name: 'TextIn xParse',
    runtime_summary: 'Cloud TextIn xParse supporting auto / txt / ocr modes and 72 / 144 / 216 DPI.',
  },
  paddleocr_vl: {
    runtime_summary: 'Hosted or self-hosted PaddleOCR-VL /layout-parsing controlled by routed model ID.',
  },
  llamaparse: {
    runtime_summary: 'Cloud LlamaParse v2; model ID specifies tier (e.g. agentic).',
  },
  reducto: {
    runtime_summary: 'Cloud Reducto Parse returning normalized coordinates and structured blocks.',
  },
  mistral: {
    runtime_summary: 'Cloud Mistral OCR (e.g. mistral-ocr-4-1) controlled by routed model ID.',
  },
  azure_doc_intel: {
    runtime_summary: 'Cloud Azure Document Intelligence v4 using prebuilt-layout.',
  },
  mlx_vlm: {
    runtime_summary: 'External mlx-vlm server (127.0.0.1:8080/v1); sends rendered page images to vision model.',
  },
  dashscope: {
    display_name: 'Alibaba DashScope (Qwen)',
    runtime_summary: 'Vision LLM OCR: renders pages as images and sends them to the routed vision model.',
  },
  zhipu_glm: {
    display_name: 'Zhipu GLM (Z.ai)',
    runtime_summary: 'Vision LLM OCR: renders pages as images and sends them to the routed vision model.',
  },
}

const LOCAL_CAP_MAP_EN: Record<string, ReadonlyArray<{ capability: string; format: string; models: string }>> = {
  omlx: [
    { capability: 'Q&A / Vision / Translate', format: 'MLX Continuous Batch', models: 'MLX chat/VLM models loaded in oMLX (with SSD KV prefix cache)' },
    { capability: 'Embeddings', format: 'MLX', models: 'embeddinggemma-2 · Qwen3-Embedding-0.6B (no native /rerank)' },
  ],
  llama_cpp: [
    { capability: 'Translate / Q&A', format: 'GGUF Metal', models: 'Hy-MT3-1.8B-Q8_0 and other GGUF models' },
    { capability: 'Embeddings', format: 'GGUF Metal', models: 'Qwen3-Embedding-0.6B-Q8_0' },
    { capability: 'Reranker', format: 'GGUF Metal', models: 'Qwen3-Reranker-0.6B-Q8_0 (/rerank)' },
  ],
  mlx_lm: [{ capability: 'Text Q&A / Translate', format: 'MLX 8-bit', models: 'Hy-MT3-1.8B-8bit and other text-only MLX models' }],
  mlx_vlm: [{ capability: 'Vision OCR / Region Q&A', format: 'MLX 8-bit', models: 'MinerU2.5-Pro-2605-1.2B-8bit and multimodal MLX models' }],
  ollama: [{ capability: 'Q&A / Vision / Translate / Embed', format: 'Ollama GGUF', models: 'Reuses local ollama pull models (e.g. nomic-embed-text, bge-m3; no native /rerank)' }],
}

export function localizeProviderName(provider: Pick<ProviderProfile, 'id' | 'name'>, locale: Locale): string {
  if (locale !== 'en') return provider.name
  return PROVIDER_EN[provider.id]?.name ?? provider.name
}

export function localizeProviderNotes(provider: Pick<ProviderProfile, 'id' | 'notes'>, locale: Locale): string {
  if (locale !== 'en') return provider.notes
  return PROVIDER_EN[provider.id]?.notes ?? provider.notes
}

const MODEL_PURPOSE_ZH: Record<string, string> = {
  'MinerU-4.5_models_onnx': 'MinerU 默认小模型包，用于本地版面分析、OCR、表格与公式识别。',
  'MinerU-4.5_models_torch': 'MinerU PyTorch MPS 小模型包，用于版面、OCR、表格与公式识别（非默认后端）。',
  'MinerU2.5-Pro-2605-1.2B-GGUF': 'MinerU 视觉模型权重（主模型 + 视觉投影），用于标准/高级档精排复杂公式与版面。',
  'OvisOCR3-GGUF': '本地视觉 OCR 权重（主模型 + 视觉投影），用于离线识别扫描页、公式、表格与双栏版面。',
  'tencent/Hy-MT3-1.8B-GGUF': '本地双语翻译权重（Q8_0），供外部 llama-server 加载用于交错翻译。',
}

const MODEL_PURPOSE_EN: Record<string, string> = {
  'MinerU-4.5_models_onnx': 'Default MinerU compact pack for local layout analysis, OCR, tables, and formulas.',
  'MinerU-4.5_models_torch': 'PyTorch MPS MinerU compact pack for layout, OCR, tables, and formulas (non-default backend).',
  'MinerU2.5-Pro-2605-1.2B-GGUF': 'MinerU vision weights (main + projector) for Standard and Advanced formula and layout parsing.',
  'OvisOCR3-GGUF': 'Local vision OCR weights (main + projector) for offline scans, formulas, tables, and two-column layouts.',
  'tencent/Hy-MT3-1.8B-GGUF': 'Local translation weights (Q8_0) for interleaved translation via an external llama-server.',
}

export function localizeModelEntry(model: ModelCatalogStatus, locale: Locale): {
  displayName: string
  purposeNote: string
  notes: string
  unsupportedReason: string | null
} {
  if (locale !== 'en') {
    return {
      displayName: model.entry.display_name,
      purposeNote: MODEL_PURPOSE_ZH[model.entry.id] ?? model.entry.notes,
      notes: model.entry.notes,
      unsupportedReason: model.unsupported_reason ?? null,
    }
  }
  const ov = MODEL_EN[model.entry.id]
  return {
    displayName: ov?.display_name ?? model.entry.display_name,
    purposeNote: MODEL_PURPOSE_EN[model.entry.id] ?? ov?.notes ?? model.entry.notes,
    notes: ov?.notes ?? model.entry.notes,
    unsupportedReason: ov?.unsupported_reason ?? model.unsupported_reason ?? null,
  }
}

export function localizeOcrDescriptor(desc: OcrEngineDescriptor, locale: Locale): OcrEngineDescriptor {
  if (locale !== 'en') return desc
  const ov = OCR_EN[desc.provider_id]
  if (!ov) return desc
  return {
    ...desc,
    display_name: ov.display_name ?? desc.display_name,
    runtime_summary: ov.runtime_summary ?? desc.runtime_summary,
    parse_profiles: desc.parse_profiles.map((opt): OcrParseProfileOption => {
      const pov = ov.profiles?.[opt.tier]
      return pov ? { ...opt, ...pov } : opt
    }),
  }
}

export function getLocalCapMap(
  providerId: string,
  locale: Locale,
  zhMap: Record<string, ReadonlyArray<{ capability: string; format: string; models: string }>>,
) {
  return locale === 'en' ? (LOCAL_CAP_MAP_EN[providerId] ?? null) : (zhMap[providerId] ?? null)
}

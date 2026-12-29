import {
  normalizeParseTier,
  type CapabilityRoute,
  type CustomCloudGateway,
  type OcrEngineDescriptor,
  type OcrParseProfileOption,
  type ParseTier,
  type ServiceHubConfig,
} from './ipc'

const OVIS_OCR3_ID = 'ovis_ocr3'

const profile = (
  tier: ParseTier,
  id: string,
  short_label: string,
  label: string,
  description: string,
): OcrParseProfileOption => ({ tier, id, short_label, label, description })

const MINERU_LOCAL_PROFILES: OcrParseProfileOption[] = [
  profile('flash', 'flash', '极速', '极速预览（flash）', '快速提取文字与基础版面，适合首次导入预览。'),
  profile('basic', 'basic', '基础', '本地小模型（basic）', 'ONNX 小模型负责版面、OCR、表格与公式，无需加载 VLM。'),
  profile('standard', 'standard', '标准', '均衡精排（standard）', '小模型 + 1.2B VLM 精修复杂公式与图表，兼顾速度与精度。'),
  profile('advanced', 'advanced', '高精', '全量视觉（advanced）', '整页交由 1.2B VLM 视觉模型解析，适合扫描件与密集公式页。'),
]

const OVIS_OCR3_PROFILES: OcrParseProfileOption[] = [
  profile('basic', 'markdown_fast', '快速', '快速 · Markdown 对齐', 'Markdown 快速识别并结合 PDF 原生文本行对齐坐标（扫描页自动使用版面定位）。'),
  profile('standard', 'markdown_layout', '标准', '标准 · 快速识别', '快速 Markdown 识别 + 原生版面定位，兼顾 2× 以上端到端速度与真实坐标。'),
  profile('advanced', 'structured', '高精', '高精 · 原生结构化 JSON', '端到端输出模型原生结构化 JSON、归一化坐标、LaTeX 公式与 HTML 表格。'),
]

function cloudDescriptor(
  provider_id: string,
  display_name: string,
  runtime_summary: string,
  supports_pdf_dpi = false,
): OcrEngineDescriptor {
  return {
    provider_id,
    display_name,
    supports_parse_tier: false,
    parse_profiles: [],
    default_tier: 'standard',
    supports_parse_mode: false,
    supported_parse_modes: [],
    supports_image_analysis: false,
    supports_pdf_dpi,
    allowed_dpi_values: [],
    supports_mineru_window_tuning: false,
    manages_local_process: false,
    runtime_summary,
  }
}

/**
 * Authoritative frontend fallback mirror of `crates/folio-core/src/core/ocr_engine.rs`.
 * Used in browser preview mode or before `ipc.listOcrEngineDescriptors()` resolves.
 */
export const FALLBACK_OCR_ENGINE_DESCRIPTORS: ReadonlyArray<OcrEngineDescriptor> = [
  {
    provider_id: 'mineru_local',
    display_name: 'MinerU 4.5.6（本地 ONNX）',
    supports_parse_tier: true,
    parse_profiles: MINERU_LOCAL_PROFILES,
    default_tier: 'standard',
    supports_parse_mode: true,
    supported_parse_modes: ['auto', 'txt', 'ocr'],
    supports_image_analysis: true,
    supports_pdf_dpi: true,
    allowed_dpi_values: [],
    supports_mineru_window_tuning: true,
    manages_local_process: true,
    runtime_summary: 'Folio 自动托管本地 mineru-api（ONNX 小模型 + 1.2B GGUF VLM），按需启动并在空闲后自动卸载。',
  },
  {
    provider_id: OVIS_OCR3_ID,
    display_name: 'OvisOCR 3.0（本地 Metal）',
    supports_parse_tier: true,
    parse_profiles: OVIS_OCR3_PROFILES,
    default_tier: 'standard',
    supports_parse_mode: false,
    supported_parse_modes: [],
    supports_image_analysis: false,
    supports_pdf_dpi: true,
    allowed_dpi_values: [],
    supports_mineru_window_tuning: false,
    manages_local_process: true,
    runtime_summary: 'Folio 自动托管本机 llama-server（Metal 6 并发槽，按内存自适应），空闲后自动卸载释放统一内存。',
  },
  {
    ...cloudDescriptor('mineru_cloud', 'MinerU Cloud（/api/v4）', '云端 MinerU /api/v4，按路由模型（vlm / pipeline）与解析模式执行。'),
    supports_parse_mode: true,
    supported_parse_modes: ['auto', 'ocr'],
  },
  {
    ...cloudDescriptor('textin', 'TextIn xParse（合合）', '云端 TextIn xParse，支持自动 / 文本 / 扫描模式，渲染 DPI 仅支持 72 / 144 / 216。', true),
    supports_parse_mode: true,
    supported_parse_modes: ['auto', 'txt', 'ocr'],
    allowed_dpi_values: [72, 144, 216],
  },
  cloudDescriptor('paddleocr_vl', 'PaddleOCR-VL 1.8', '云端或自建 PaddleOCR-VL /layout-parsing，由路由模型 ID 控制解析版本。'),
  cloudDescriptor('llamaparse', 'LlamaParse v2', '云端 LlamaParse v2，由路由模型 ID 指定 tier（如 agentic）。'),
  cloudDescriptor('reducto', 'Reducto Parse', '云端 Reducto Parse，返回归一化坐标与结构化内容块。'),
  cloudDescriptor('mistral', 'Mistral AI', '云端 Mistral OCR（如 mistral-ocr-4-1），由路由模型 ID 直接控制。'),
  cloudDescriptor('azure_doc_intel', 'Azure Document Intelligence v4', '云端 Azure Document Intelligence v4，使用 prebuilt-layout 模型解析。'),
  cloudDescriptor('mlx_vlm', 'mlx-vlm', '外部 mlx-vlm 视觉服务（127.0.0.1:8080/v1），将页面渲染为图像后发送至视觉模型解析。', true),
  cloudDescriptor('dashscope', 'Alibaba DashScope（阿里云百炼 / Qwen）', '视觉语言模型 OCR：将页面渲染为图像后交由所选视觉模型解析，由路由模型 ID 控制。', true),
  cloudDescriptor('zhipu_glm', 'Zhipu GLM（智谱 Z.ai）', '视觉语言模型 OCR：将页面渲染为图像后交由所选视觉模型解析，由路由模型 ID 控制。', true),
]

/** Merge OCR-capable `custom_cloud_gateways` into an `OcrEngineDescriptor` list. */
export function mergeCustomCloudOcrDescriptors(
  baseDescriptors: ReadonlyArray<OcrEngineDescriptor>,
  customGateways?: ReadonlyArray<CustomCloudGateway>,
): OcrEngineDescriptor[] {
  const base = baseDescriptors.filter((d) => !d.provider_id.startsWith('custom_cloud_'))
  const extra = (customGateways ?? [])
    .filter((gw) => gw.capabilities.includes('ocr') || gw.capabilities.includes('vision_qa'))
    .map((gw) =>
      cloudDescriptor(gw.id, gw.name, '自定义云端视觉 OCR 网关：将页面渲染为图像后发送至路由模型解析。', true),
    )
  return [...base, ...extra]
}

/** Look up an `OcrEngineDescriptor` by provider ID (or persisted snapshot engine ID). */
export function getOcrEngineDescriptor(
  providerId: string | null | undefined,
  descriptors: ReadonlyArray<OcrEngineDescriptor> = FALLBACK_OCR_ENGINE_DESCRIPTORS,
): OcrEngineDescriptor {
  const trimmed = (providerId ?? '').trim()
  const raw = trimmed === 'mistral_ocr' ? 'mistral' : trimmed
  const list = descriptors.length > 0 ? descriptors : FALLBACK_OCR_ENGINE_DESCRIPTORS
  const findOr = (id: string, idx: number) =>
    list.find((d) => d.provider_id === id) ?? FALLBACK_OCR_ENGINE_DESCRIPTORS[idx]

  if (!raw) return findOr('mineru_local', 0)
  const exact = list.find((d) => d.provider_id === raw)
  if (exact) return exact

  const lower = raw.toLowerCase()
  if (lower.startsWith('mineru_local') || lower.startsWith('mineru-4.5') || lower === 'mineru') {
    return findOr('mineru_local', 0)
  }
  if (lower.startsWith('ovis') || lower.includes('moomkzm9')) return findOr(OVIS_OCR3_ID, 1)
  if (lower.startsWith('mineru_cloud') || lower.includes('mineru-cloud')) {
    return findOr('mineru_cloud', 2)
  }
  if (lower.startsWith('textin')) return findOr('textin', 3)
  return cloudDescriptor(raw, raw, '通用视觉 OCR 引擎，由所选路由模型直接控制。', true)
}

/** Normalize a `ParseTier` to the closest valid tier supported by `providerId`. */
export function normalizeTierForEngine(
  providerId: string | null | undefined,
  tier: ParseTier | string | null | undefined,
  descriptors: ReadonlyArray<OcrEngineDescriptor> = FALLBACK_OCR_ENGINE_DESCRIPTORS,
): ParseTier {
  const canonical = normalizeParseTier(tier)
  const desc = getOcrEngineDescriptor(providerId, descriptors)
  if (!desc.supports_parse_tier || desc.parse_profiles.length === 0) return desc.default_tier
  if (desc.parse_profiles.some((p) => p.tier === canonical)) return canonical
  if (desc.provider_id === OVIS_OCR3_ID) {
    if (canonical === 'flash' && desc.parse_profiles.some((p) => p.tier === 'basic')) return 'basic'
    if (canonical === 'advanced' && desc.parse_profiles.some((p) => p.tier === 'standard')) {
      return 'standard'
    }
  }
  return desc.default_tier
}

/** Normalize PDF render DPI for `providerId` (e.g. TextIn snaps to nearest of [72, 144, 216]). */
export function normalizeDpiForEngine(
  providerId: string | null | undefined,
  dpi: number,
  descriptors: ReadonlyArray<OcrEngineDescriptor> = FALLBACK_OCR_ENGINE_DESCRIPTORS,
): number {
  const clamped = Number.isFinite(dpi) ? Math.min(300, Math.max(72, Math.round(dpi))) : 168
  const allowed = getOcrEngineDescriptor(providerId, descriptors).allowed_dpi_values
  if (!allowed || allowed.length === 0) return clamped
  return allowed.reduce((best, candidate) => {
    const bestDist = Math.abs(clamped - best)
    const dist = Math.abs(clamped - candidate)
    return dist < bestDist || (dist === bestDist && candidate < best) ? candidate : best
  }, allowed[0])
}

/** Return the matching `OcrParseProfileOption` for `providerId` and `tier`, or a synthesized fallback. */
export function getParseProfileOption(
  providerId: string | null | undefined,
  tier: ParseTier | string | null | undefined,
  descriptors: ReadonlyArray<OcrEngineDescriptor> = FALLBACK_OCR_ENGINE_DESCRIPTORS,
): OcrParseProfileOption {
  const desc = getOcrEngineDescriptor(providerId, descriptors)
  const normalized = normalizeTierForEngine(providerId, tier, descriptors)
  return (
    desc.parse_profiles.find((p) => p.tier === normalized) ??
    desc.parse_profiles[0] ??
    profile(normalized, normalized, '标准', '模型直接控制', desc.runtime_summary)
  )
}

const MINERU_TIER_MODEL_RE = /^mineru-4\.5-(flash|basic|standard|advanced|medium|high|xhigh)$/i

/** Extract canonical `ParseTier` from a MinerU 4.5 model ID (`MinerU-4.5-<tier>`), or `null`. */
export function parseMineruTierFromModelId(modelId: string | null | undefined): ParseTier | null {
  const match = MINERU_TIER_MODEL_RE.exec((modelId ?? '').trim())
  return match ? normalizeParseTier(match[1]) : null
}

/** Apply an OCR route update while keeping tier, mode, and MinerU model ID synchronized. */
export function withSyncedOcrRoute(
  config: ServiceHubConfig,
  nextOcrRoute: Partial<CapabilityRoute>,
  descriptors: ReadonlyArray<OcrEngineDescriptor> = FALLBACK_OCR_ENGINE_DESCRIPTORS,
): ServiceHubConfig {
  const prevRoute = config.routes.find((r) => r.capability === 'ocr')
  const mergedRoute: CapabilityRoute = {
    capability: 'ocr',
    enabled: prevRoute?.enabled ?? true,
    target: prevRoute?.target ?? 'local',
    provider_id: prevRoute?.provider_id ?? 'mineru_local',
    model_id: prevRoute?.model_id ?? null,
    fallback_policy: prevRoute?.fallback_policy ?? config.fallback_policy,
    ...nextOcrRoute,
  }
  const providerId =
    mergedRoute.enabled && (mergedRoute.target === 'local' || mergedRoute.target === 'cloud')
      ? mergedRoute.provider_id
      : null

  let nextTier = config.default_parse_tier
  let nextMode = config.default_parse_mode
  let nextModelId = mergedRoute.model_id ?? null

  if (providerId === 'mineru_local') {
    const modelChanged =
      'model_id' in nextOcrRoute && (nextOcrRoute.model_id ?? null) !== (prevRoute?.model_id ?? null)
    const parsedModelTier = parseMineruTierFromModelId(nextModelId)
    if ((modelChanged || prevRoute?.provider_id !== 'mineru_local') && parsedModelTier) {
      nextTier = parsedModelTier
      nextModelId = `MinerU-4.5-${parsedModelTier}`
    } else {
      nextTier = normalizeTierForEngine('mineru_local', config.default_parse_tier, descriptors)
      if (!nextModelId || parseMineruTierFromModelId(nextModelId)) {
        nextModelId = `MinerU-4.5-${nextTier}`
      }
    }
  } else if (providerId) {
    nextTier = normalizeTierForEngine(providerId, config.default_parse_tier, descriptors)
  }

  if (providerId) {
    const desc = getOcrEngineDescriptor(providerId, descriptors)
    if (
      desc.supports_parse_mode &&
      desc.supported_parse_modes.length > 0 &&
      !desc.supported_parse_modes.includes(nextMode)
    ) {
      nextMode = desc.supported_parse_modes[0]
    }
  }

  const finalRoute: CapabilityRoute = { ...mergedRoute, model_id: nextModelId }
  const nextRoutes = config.routes.some((r) => r.capability === 'ocr')
    ? config.routes.map((r) => (r.capability === 'ocr' ? finalRoute : r))
    : [...config.routes, finalRoute]

  return { ...config, default_parse_tier: nextTier, default_parse_mode: nextMode, routes: nextRoutes }
}

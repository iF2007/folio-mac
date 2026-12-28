import {
  normalizeParseTier,
  type CapabilityId,
  type CapabilityRoute,
  type ProviderOverride,
  type ProviderProfile,
  type RouteTargetKind,
  type ServiceHubConfig,
} from './ipc'

export interface TranslationTargetLangOption {
  value: string
  label: string
  shortLabel: string
}

export const TRANSLATION_TARGET_LANGS: ReadonlyArray<TranslationTargetLangOption> = [
  { value: 'auto', label: '自动（中↔英）', shortLabel: '中↔英' },
  { value: 'zh-CN', label: '简体中文', shortLabel: '简中' },
  { value: 'zh-TW', label: '繁体中文', shortLabel: '繁中' },
  { value: 'en', label: '英语', shortLabel: '英语' },
  { value: 'ja', label: '日语', shortLabel: '日语' },
  { value: 'ko', label: '韩语', shortLabel: '韩语' },
  { value: 'fr', label: '法语', shortLabel: '法语' },
  { value: 'de', label: '德语', shortLabel: '德语' },
  { value: 'es', label: '西班牙语', shortLabel: '西语' },
  { value: 'ru', label: '俄语', shortLabel: '俄语' },
]

export const ALL_CAPABILITIES: readonly CapabilityId[] = [
  'ocr',
  'chat',
  'vision_qa',
  'translation',
  'embedding',
  'reranker',
  'dictionary',
  'postprocess',
] as const

const RERANK_MODEL_RE = /rerank/i
const EMBEDDING_MODEL_RE = /embed|bge-m3/i
const OCR_ONLY_MODEL_RE =
  /(?:^|[-_/])ocr(?:$|[-_/])|mineru-4\.5|paddleocr|prebuilt-layout|^(?:vlm|pipeline|auto|scan|parse|agentic|r-1|r-1-mini)$/i

export function filterModelsForCapability(
  models: ReadonlyArray<string>,
  capability: CapabilityId,
): string[] {
  if (capability === 'dictionary') return []
  if (capability === 'reranker') {
    return models.filter((m) => RERANK_MODEL_RE.test(m))
  }
  if (capability === 'embedding') {
    return models.filter((m) => EMBEDDING_MODEL_RE.test(m) && !RERANK_MODEL_RE.test(m))
  }
  if (capability === 'ocr') {
    const ocrSpecific = models.filter((m) => OCR_ONLY_MODEL_RE.test(m))
    if (ocrSpecific.length > 0) return ocrSpecific
    return models.filter((m) => !EMBEDDING_MODEL_RE.test(m) && !RERANK_MODEL_RE.test(m))
  }
  return models.filter(
    (m) => !EMBEDDING_MODEL_RE.test(m) && !RERANK_MODEL_RE.test(m) && !OCR_ONLY_MODEL_RE.test(m),
  )
}

export function pickDefaultModelForCapability(
  provider: ProviderProfile | undefined,
  capability: CapabilityId,
  override?: ProviderOverride,
): string | null {
  if (capability === 'dictionary') return null

  const overrideModel = override?.default_model?.trim()
  if (overrideModel) {
    const isGenerationCap =
      capability === 'chat' ||
      capability === 'vision_qa' ||
      capability === 'translation' ||
      capability === 'postprocess' ||
      capability === 'ocr'
    const isIncompatibleForGen =
      isGenerationCap &&
      (EMBEDDING_MODEL_RE.test(overrideModel) || RERANK_MODEL_RE.test(overrideModel))
    if (!isIncompatibleForGen) {
      return overrideModel
    }
  }

  if (!provider || provider.default_models.length === 0) return null
  const matched = filterModelsForCapability(provider.default_models, capability)
  return matched[0] ?? null
}

export function encodeRouteChoice(route: CapabilityRoute | undefined): string {
  if (!route || !route.enabled || route.target === 'disabled') {
    return 'disabled'
  }
  if (route.target === 'follow_chat') {
    return 'follow_chat'
  }
  if ((route.target === 'local' || route.target === 'cloud') && route.provider_id) {
    return `${route.target}:${route.provider_id}`
  }
  return 'disabled'
}

export interface QuickRouteOption {
  value: string
  label: string
  disabled?: boolean
  target: RouteTargetKind
  providerId?: string | null
}

export function buildQuickRouteOptions(
  capability: CapabilityId,
  providers: ReadonlyArray<ProviderProfile>,
  offlineLock: boolean,
): QuickRouteOption[] {
  const options: QuickRouteOption[] = []

  const localProviders = providers.filter(
    (p) => p.kind === 'local' && p.capabilities.includes(capability),
  )
  for (const p of localProviders) {
    options.push({
      value: `local:${p.id}`,
      label: `本地 · ${p.name}`,
      target: 'local',
      providerId: p.id,
    })
  }

  const cloudProviders = providers.filter(
    (p) => p.kind === 'cloud' && p.capabilities.includes(capability),
  )
  const orderedCloud =
    capability === 'translation'
      ? [
          ...cloudProviders.filter((p) => p.id === 'google_translate_free'),
          ...cloudProviders.filter((p) => p.id !== 'google_translate_free'),
        ]
      : cloudProviders

  for (const p of orderedCloud) {
    options.push({
      value: `cloud:${p.id}`,
      label: `云端 · ${p.name}`,
      disabled: offlineLock,
      target: 'cloud',
      providerId: p.id,
    })
  }

  if (capability !== 'chat') {
    options.push({
      value: 'follow_chat',
      label: '跟随主问答',
      target: 'follow_chat',
      providerId: null,
    })
  }

  options.push({
    value: 'disabled',
    label: '已关闭',
    target: 'disabled',
    providerId: null,
  })

  return options
}

export function applyQuickRouteChoice(
  config: ServiceHubConfig,
  capability: CapabilityId,
  choice: string,
  providers: ReadonlyArray<ProviderProfile>,
): ServiceHubConfig {
  const existing = config.routes.find((r) => r.capability === capability)
  const fallbackPolicy = existing?.fallback_policy ?? config.fallback_policy

  let updatedRoute: CapabilityRoute
  if (choice === 'disabled') {
    updatedRoute = {
      capability,
      enabled: false,
      target: 'disabled',
      provider_id: null,
      model_id: null,
      fallback_policy: fallbackPolicy,
    }
  } else if (choice === 'follow_chat') {
    if (capability === 'chat') return config
    updatedRoute = {
      capability,
      enabled: true,
      target: 'follow_chat',
      provider_id: null,
      model_id: null,
      fallback_policy: fallbackPolicy,
    }
  } else if (choice.startsWith('local:') || choice.startsWith('cloud:')) {
    const colonIdx = choice.indexOf(':')
    const target = choice.slice(0, colonIdx) as 'local' | 'cloud'
    const providerId = choice.slice(colonIdx + 1).trim()
    if (!providerId) return config
    if (target === 'cloud' && config.offline_lock) {
      return config
    }

    const provider = providers.find((p) => p.id === providerId)
    const modelId =
      capability === 'ocr' && target === 'local' && providerId === 'mineru_local'
        ? `MinerU-4.5-${normalizeParseTier(config.default_parse_tier)}`
        : pickDefaultModelForCapability(
            provider,
            capability,
            config.provider_overrides?.[providerId],
          )

    updatedRoute = {
      capability,
      enabled: true,
      target,
      provider_id: providerId,
      model_id: modelId,
      fallback_policy: fallbackPolicy,
    }
  } else {
    return config
  }

  let replaced = false
  const nextRoutes = config.routes.map((r) => {
    if (r.capability === capability) {
      replaced = true
      return updatedRoute
    }
    return r
  })
  if (!replaced) {
    nextRoutes.push(updatedRoute)
  }

  return {
    ...config,
    preset: 'custom',
    routes: nextRoutes,
  }
}

export function syncCustomGatewayModelToRoutes(
  config: ServiceHubConfig,
  providerId: string,
  prevDefaultModel: string | null | undefined,
  nextDefaultModel: string | null | undefined,
): ServiceHubConfig {
  const prevTrimmed = prevDefaultModel?.trim() || null
  const nextTrimmed = nextDefaultModel?.trim() || null

  const existingOverrides = config.provider_overrides ?? {}
  const nextProviderOverride: ProviderOverride = {
    ...(existingOverrides[providerId] ?? {}),
  }
  if (nextTrimmed) {
    nextProviderOverride.default_model = nextTrimmed
  } else {
    delete nextProviderOverride.default_model
  }

  const nextOverrides: Record<string, ProviderOverride> = {
    ...existingOverrides,
    [providerId]: nextProviderOverride,
  }

  const nextRoutes = config.routes.map((r) => {
    if (r.provider_id !== providerId || r.capability === 'dictionary') {
      return r
    }
    const routeModel = r.model_id?.trim() || null
    const shouldSync =
      routeModel === null || (prevTrimmed !== null && routeModel === prevTrimmed)
    if (!shouldSync) return r
    return {
      ...r,
      model_id: nextTrimmed,
    }
  })

  return {
    ...config,
    provider_overrides: nextOverrides,
    routes: nextRoutes,
  }
}

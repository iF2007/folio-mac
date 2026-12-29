import {
  ArrowRight,
  Check,
  Cpu,
  Lock,
  LockOpen,
  Plus,
  Search,
  SlidersHorizontal,
  X,
} from 'lucide-react'
import { useEffect, useMemo, useRef, useState } from 'react'
import { toast } from 'sonner'
import { ModelSourceSelector, PypiMirrorSelector } from '@/components/NetworkSourceControls'
import { ProxySettingsCard } from '@/components/ProxySettingsCard'
import { Badge } from '@/components/ui/badge'
import { Button } from '@/components/ui/button'
import { ModelCombobox } from '@/components/ui/combobox'
import { InfoHint } from '@/components/ui/info-hint'
import { SegmentedControl } from '@/components/ui/segmented-control'
import { Select } from '@/components/ui/select'
import { Switch } from '@/components/ui/switch'
import { Tabs, TabsList, TabsPanel, TabsTab } from '@/components/ui/tabs'
import {
  CAPABILITY_META,
  CAPABILITY_SHORT_LABELS,
  FONT_LABELS,
  MODE_META,
  MODEL_SOURCE_META,
  PRESET_META,
  PURPOSE_GROUP_META,
  PYPI_MIRROR_META,
  SERVICE_HUB_COPY,
  SERVICE_HUB_TABS,
  STATUS_COPY,
  TRANSLATION_TARGET_LANGS,
  VIEW_MODE_LABELS,
  type ServiceHubTab,
} from '@/lib/copy'
import { formatModelBytes } from '@/lib/format'
import {
  applyPresetToConfig,
  compareProviderNames,
  CUSTOM_CLOUD_ID_PREFIX,
  DEFAULT_TYPOGRAPHY,
  effectiveCustomCloudSecretKeyId,
  ipc,
  ipcErrorMessage,
  isCustomCloudGatewayId,
  isMineruModelId,
  isTauriRuntime,
  listenModelDownloadProgress,
  migrateLegacyModelId,
  normalizeParseTier,
  OCR_ONLY_MODEL_RE,
  OVIS_OCR3_MODEL_HUB_ID,
  OVIS_OCR3_PROVIDER_ID,
  PROXY_PASSWORD_SECRET_ID,
  resolveProvidersWithCustomGateways,
  restartMineruIfRunning,
  withSyncedParseTier,
  type AppSettings,
  type CapabilityId,
  type CapabilityRoute,
  type CustomCloudGateway,
  type FallbackPolicy,
  type MemoryBudgetReport,
  type MinerUHealthStatus,
  type ModelCatalogStatus,
  type ModelSource,
  type OcrEngineDescriptor,
  type ParseMode,
  type PresetBundle,
  type PresetId,
  type ProviderOverride,
  type ProviderProfile,
  type ProviderProtocol,
  type ProxyConfig,
  type PurposeGroup,
  type PypiMirror,
  type ReaderTypography,
  type RouteTargetKind,
  type ServiceHubConfig,
  type ViewMode,
} from '@/lib/ipc'
import {
  FALLBACK_OCR_ENGINE_DESCRIPTORS,
  getOcrEngineDescriptor,
  mergeCustomCloudOcrDescriptors,
  normalizeDpiForEngine,
  normalizeTierForEngine,
  withSyncedOcrRoute,
} from '@/lib/ocrEngines'
import { mapPool, SETUP_DOWNLOAD_CONCURRENCY } from '@/lib/downloadPool'
import { cn } from '@/lib/utils'
import {
  computeActiveCloudCount,
  computeDynamicMemoryMb,
  DEFAULT_MODEL_DIR,
  DEFAULT_PROXY_CONFIG,
  FALLBACK_MODELS,
  FALLBACK_PRESETS,
  FALLBACK_PROVIDERS,
  filterModelsForProvider,
} from './defaults'
import {
  ProviderEditor,
  validateHttpBaseUrl,
  type ConnectionTestResult,
  type FileDownloadProgress,
  type ModelBatchProgress,
  type SaveProviderConfigPayload,
  type TestConnectionDraftOptions,
} from './ProviderEditor'
import { SystemToolsSection } from './SystemToolsSection'

const DEDICATED_OCR_IDS = new Set([
  'mineru_cloud',
  'paddleocr_vl',
  'textin',
  'llamaparse',
  'reducto',
  'azure_doc_intel',
])

const FIXED_MODEL_PROVIDER_IDS = new Set([
  'mineru_local',
  OVIS_OCR3_PROVIDER_ID,
  'google_translate',
])

export interface ServiceHubProps {
  offlineLock: boolean
  initialTab?: ServiceHubTab
  initialProviderId?: string
  typography?: ReaderTypography
  ocrDescriptors?: ReadonlyArray<OcrEngineDescriptor>
  onOfflineLockChange: (locked: boolean) => void | Promise<void>
  /** Pure React state sync setter (does NOT invoke IPC write). */
  onOfflineLockSync?: (locked: boolean) => void
  onActiveCloudCountChange: (count: number) => void
  onTypographyChange?: (next: ReaderTypography) => void
  onSettingsLoaded?: (settings: AppSettings) => void
  onSettingsChange?: (settings: AppSettings) => void
  onProvidersChanged?: (
    providers: ProviderProfile[],
    descriptors?: OcrEngineDescriptor[],
  ) => void
  onSecretsChanged?: () => void
  onLibraryRestored?: () => void
  onMineruHealthChange?: (health: MinerUHealthStatus) => void
  onModelsChanged?: () => void
  setupNeeded?: boolean
  onOpenSetup?: () => void
}

export function modelSourceHost(source: ModelSource): string {
  return MODEL_SOURCE_META.find((s) => s.id === source)?.endpoint ?? 'huggingface.co'
}

const RERANK_MODEL_RE = /rerank/i
const EMBEDDING_MODEL_RE = /embed|bge-m3/i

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
): string | null {
  if (!provider || provider.default_models.length === 0) return null
  const matched = filterModelsForCapability(provider.default_models, capability)
  return matched[0] ?? null
}

function clampBudgetInt(raw: string, min: number, max: number, fallback: number): number {
  const parsed = Number.parseInt(raw, 10)
  if (!Number.isFinite(parsed)) return fallback
  return Math.min(max, Math.max(min, parsed))
}

function normalizeServiceHubConfig(cfg: ServiceHubConfig): ServiceHubConfig {
  return {
    ...cfg,
    model_dir: cfg.model_dir?.trim() || DEFAULT_MODEL_DIR,
    pypi_mirror: cfg.pypi_mirror ?? 'aliyun',
    translation_target_lang: cfg.translation_target_lang ?? 'auto',
    default_parse_tier: normalizeParseTier(cfg.default_parse_tier),
    routes: cfg.routes.map((r) =>
      r.model_id ? { ...r, model_id: migrateLegacyModelId(r.model_id) } : r,
    ),
  }
}

function normalizeProxyConfig(proxy?: ProxyConfig | null): ProxyConfig {
  if (!proxy) return { ...DEFAULT_PROXY_CONFIG }
  return {
    mode: proxy.mode ?? 'system',
    protocol: proxy.protocol ?? 'http',
    host: proxy.host ?? '',
    port: typeof proxy.port === 'number' && proxy.port > 0 ? proxy.port : 7890,
    username: proxy.username ?? null,
  }
}

type BudgetNumericKey =
  | 'processing_window_size'
  | 'max_concurrent_windows'
  | 'llama_parallel'
  | 'pdf_render_dpi'
  | 'vlm_idle_unload_secs'

interface BudgetFieldSpec {
  key: BudgetNumericKey
  label: string
  min: number
  max: number
  fallback: number
}

const GLOBAL_LOCAL_MEMORY_FIELDS: ReadonlyArray<BudgetFieldSpec> = [
  { key: 'vlm_idle_unload_secs', label: 'VLM 空闲卸载（秒）', min: 15, max: 600, fallback: 90 },
  { key: 'llama_parallel', label: 'llama.cpp --parallel', min: 1, max: 8, fallback: 2 },
  { key: 'pdf_render_dpi', label: 'PDF 渲染 DPI', min: 72, max: 300, fallback: 168 },
]

const MINERU_TUNING_FIELDS: ReadonlyArray<BudgetFieldSpec> = [
  { key: 'processing_window_size', label: '滑动窗口页数', min: 4, max: 64, fallback: 16 },
  { key: 'max_concurrent_windows', label: '并发窗口数', min: 1, max: 2, fallback: 1 },
]

type PurposeFilter = 'all' | PurposeGroup

type SidebarGroupId =
  | 'local_ocr'
  | 'local_llm'
  | 'local_dictionary'
  | 'local_filtered'
  | 'cn'
  | 'us'
  | 'ocr'
  | 'custom_cloud'

const PURPOSE_CAPABILITY_SET: Record<PurposeGroup, ReadonlySet<CapabilityId>> = {
  ocr: new Set(['ocr']),
  llm: new Set(['chat', 'vision_qa', 'translation', 'postprocess']),
  semantic: new Set(['embedding', 'reranker']),
  dictionary: new Set(['dictionary']),
}

function providerMatchesPurpose(p: ProviderProfile, purpose: PurposeFilter): boolean {
  if (purpose === 'all') return true
  const caps = PURPOSE_CAPABILITY_SET[purpose]
  return p.capabilities.some((c) => caps.has(c))
}

function primaryLocalGroupFor(p: ProviderProfile): 'local_ocr' | 'local_llm' | 'local_dictionary' {
  if (p.capabilities.includes('dictionary') && p.capabilities.length === 1) {
    return 'local_dictionary'
  }
  if (p.capabilities.includes('ocr')) {
    return 'local_ocr'
  }
  return 'local_llm'
}

function cloudGroupFor(p: ProviderProfile): 'cn' | 'us' | 'ocr' | 'custom_cloud' {
  if (isCustomCloudGatewayId(p.id) || p.region === 'custom') return 'custom_cloud'
  if (DEDICATED_OCR_IDS.has(p.id)) return 'ocr'
  return p.region === 'cn' ? 'cn' : 'us'
}

function buildSidebarGroups(
  items: ReadonlyArray<ProviderProfile>,
  purpose: PurposeFilter,
): Array<{ id: SidebarGroupId; label: string; kind: 'local' | 'cloud'; items: ProviderProfile[] }> {
  const localItems = items.filter((p) => p.kind === 'local')
  const cloudItems = items.filter((p) => p.kind === 'cloud')

  const groups: Array<{
    id: SidebarGroupId
    label: string
    kind: 'local' | 'cloud'
    items: ProviderProfile[]
  }> = []

  if (purpose === 'all') {
    const localBuckets: Array<{ id: 'local_ocr' | 'local_llm' | 'local_dictionary'; label: string }> = [
      { id: 'local_ocr', label: '本地 · 文档解析 OCR' },
      { id: 'local_llm', label: '本地 · 问答/翻译/向量引擎' },
      { id: 'local_dictionary', label: '本地 · 离线词典' },
    ]
    for (const bucket of localBuckets) {
      const bucketItems = localItems
        .filter((p) => primaryLocalGroupFor(p) === bucket.id)
        .sort(compareProviderNames)
      if (bucketItems.length > 0) {
        groups.push({ id: bucket.id, label: bucket.label, kind: 'local', items: bucketItems })
      }
    }
  } else {
    const sortedLocal = [...localItems].sort(compareProviderNames)
    if (sortedLocal.length > 0) {
      groups.push({ id: 'local_filtered', label: '本地引擎', kind: 'local', items: sortedLocal })
    }
  }

  const cloudBuckets: Array<{ id: 'cn' | 'us' | 'ocr' | 'custom_cloud'; label: string }> = [
    { id: 'cn', label: '国内云端' },
    { id: 'us', label: '海外云端' },
    { id: 'ocr', label: '云端专用 OCR' },
    { id: 'custom_cloud', label: '自定义云端网关' },
  ]
  for (const bucket of cloudBuckets) {
    const bucketItems = cloudItems
      .filter((p) => cloudGroupFor(p) === bucket.id)
      .sort(compareProviderNames)
    if (bucketItems.length > 0) {
      groups.push({ id: bucket.id, label: bucket.label, kind: 'cloud', items: bucketItems })
    }
  }

  return groups
}

function generateCustomCloudId(name: string, existingIds: ReadonlySet<string>): string {
  const asciiSlug = name
    .toLowerCase()
    .replace(/[^a-z0-9]+/g, '_')
    .replace(/^_+|_+$/g, '')
    .slice(0, 24)
  const baseSlug = asciiSlug || `gw_${Date.now().toString(36)}`
  let candidate = `${CUSTOM_CLOUD_ID_PREFIX}${baseSlug}`
  let suffix = 2
  while (existingIds.has(candidate)) {
    const suffixStr = `_${suffix}`
    candidate = `${CUSTOM_CLOUD_ID_PREFIX}${baseSlug.slice(0, 32 - suffixStr.length)}${suffixStr}`
    suffix += 1
  }
  return candidate
}

const NEW_CLOUD_GATEWAY_CAPS: ReadonlyArray<CapabilityId> = [
  'ocr',
  'chat',
  'vision_qa',
  'translation',
  'embedding',
  'reranker',
  'postprocess',
]

export function ServiceHub({
  offlineLock,
  initialTab = 'overview',
  initialProviderId = 'mineru_local',
  typography: typographyProp,
  ocrDescriptors: ocrDescriptorsProp,
  onOfflineLockChange,
  onOfflineLockSync,
  onActiveCloudCountChange,
  onTypographyChange,
  onSettingsLoaded,
  onSettingsChange,
  onProvidersChanged,
  onSecretsChanged,
  onLibraryRestored,
  onMineruHealthChange,
  onModelsChanged,
  setupNeeded = false,
  onOpenSetup,
}: ServiceHubProps) {
  const desktopConnected = isTauriRuntime()
  const baseOcrDescriptors =
    ocrDescriptorsProp && ocrDescriptorsProp.length > 0
      ? ocrDescriptorsProp
      : FALLBACK_OCR_ENGINE_DESCRIPTORS
  const [activeTab, setActiveTab] = useState<ServiceHubTab>(initialTab)
  const [presets, setPresets] = useState<PresetBundle>(FALLBACK_PRESETS)
  const [providers, setProviders] = useState<ProviderProfile[]>(FALLBACK_PROVIDERS)
  const [config, setConfig] = useState<ServiceHubConfig>(() => ({
    ...FALLBACK_PRESETS.hybrid_fast,
    offline_lock: offlineLock,
  }))
  const [proxyConfig, setProxyConfig] = useState<ProxyConfig>(() => ({ ...DEFAULT_PROXY_CONFIG }))
  const [proxySaving, setProxySaving] = useState(false)
  const [appSettings, setAppSettings] = useState<AppSettings | null>(null)
  const [localTypography, setLocalTypography] = useState<ReaderTypography>(
    typographyProp ?? DEFAULT_TYPOGRAPHY,
  )
  const [models, setModels] = useState<ModelCatalogStatus[]>(FALLBACK_MODELS)
  const [keyStatusMap, setKeyStatusMap] = useState<Record<string, boolean>>({})
  const [memoryReport, setMemoryReport] = useState<MemoryBudgetReport | null>(null)
  const [mineruHealth, setMineruHealth] = useState<MinerUHealthStatus | null>(null)
  const [mineruBusy, setMineruBusy] = useState(false)
  const [selectedProviderId, setSelectedProviderId] = useState<string>(initialProviderId)
  const [purposeFilter, setPurposeFilter] = useState<PurposeFilter>('all')
  const [providerQuery, setProviderQuery] = useState('')
  const [addingCloudGateway, setAddingCloudGateway] = useState(false)
  const [newGwName, setNewGwName] = useState('')
  const [newGwProtocol, setNewGwProtocol] = useState<'openai_compat' | 'anthropic_messages'>(
    'openai_compat',
  )
  const [newGwBaseUrl, setNewGwBaseUrl] = useState('')
  const [newGwCaps, setNewGwCaps] = useState<CapabilityId[]>([
    'chat',
    'vision_qa',
    'translation',
  ])
  const [newGwModels, setNewGwModels] = useState('')
  const [newGwNotes, setNewGwNotes] = useState('')
  const [newGwError, setNewGwError] = useState<string | null>(null)
  const [activeDownloads, setActiveDownloads] = useState<Record<string, boolean>>({})
  const [downloadProgress, setDownloadProgress] = useState<Record<string, FileDownloadProgress>>({})
  const [batchDownloadingModels, setBatchDownloadingModels] = useState<Record<string, boolean>>({})
  const [batchDownloadProgress, setBatchDownloadProgress] = useState<
    Record<string, ModelBatchProgress>
  >({})
  const [deletingModels, setDeletingModels] = useState<Record<string, boolean>>({})
  const [testResults, setTestResults] = useState<Record<string, ConnectionTestResult>>({})
  const [testingProviderId, setTestingProviderId] = useState<string | null>(null)
  const [loadError, setLoadError] = useState<string | null>(null)
  const [budgetDrafts, setBudgetDrafts] = useState<Partial<Record<BudgetNumericKey, string>>>({})

  const ocrDescriptors = useMemo(
    () => mergeCustomCloudOcrDescriptors(baseOcrDescriptors, config.custom_cloud_gateways),
    [baseOcrDescriptors, config.custom_cloud_gateways],
  )

  const batchDownloadingRef = useRef(batchDownloadingModels)
  batchDownloadingRef.current = batchDownloadingModels
  const batchCancelFlagsRef = useRef<Record<string, boolean>>({})
  const batchActiveFilesRef = useRef<Record<string, Set<string>>>({})
  const batchFileBytesRef = useRef<
    Record<string, Map<string, { downloaded: number; total: number }>>
  >({})
  const batchMetaRef = useRef<
    Record<string, { doneFiles: number; totalFiles: number; expectedTotalBytes: number }>
  >({})
  const configRef = useRef(config)
  configRef.current = config
  const providersRef = useRef(providers)
  providersRef.current = providers
  const proxyConfigRef = useRef(proxyConfig)
  proxyConfigRef.current = proxyConfig
  const appSettingsRef = useRef(appSettings)
  appSettingsRef.current = appSettings
  const persistQueueRef = useRef<Promise<void>>(Promise.resolve())
  const providerListRef = useRef<HTMLDivElement | null>(null)

  const typography = typographyProp ?? localTypography

  useEffect(() => {
    setActiveTab(initialTab)
  }, [initialTab])

  useEffect(() => {
    setSelectedProviderId(initialProviderId)
  }, [initialProviderId])

  useEffect(() => {
    setConfig((prev) =>
      prev.offline_lock === offlineLock ? prev : { ...prev, offline_lock: offlineLock },
    )
  }, [offlineLock])

  useEffect(() => {
    onActiveCloudCountChange(computeActiveCloudCount(config))
  }, [config, onActiveCloudCountChange])

  useEffect(() => {
    if (!desktopConnected) return
    let cancelled = false
    let unlisten: (() => void) | null = null
    listenModelDownloadProgress((evt) => {
      if (cancelled) return
      const key = `${evt.model_id}::${evt.filename}`
      setDownloadProgress((prev) => ({
        ...prev,
        [key]: { downloaded: evt.downloaded_bytes, total: evt.total_bytes ?? prev[key]?.total ?? null },
      }))
      const fileMap = batchFileBytesRef.current[evt.model_id]
      const meta = batchMetaRef.current[evt.model_id]
      if (fileMap && meta) {
        const prevEntry = fileMap.get(evt.filename)
        const nextDownloaded = Math.max(prevEntry?.downloaded ?? 0, evt.downloaded_bytes)
        const nextTotal = Math.max(prevEntry?.total ?? 0, evt.total_bytes ?? 0, nextDownloaded)
        fileMap.set(evt.filename, { downloaded: nextDownloaded, total: nextTotal })
        let downloadedBytes = 0
        let totalBytes = 0
        for (const entry of fileMap.values()) {
          downloadedBytes += entry.downloaded
          totalBytes += entry.total
        }
        setBatchDownloadProgress((prev) => ({
          ...prev,
          [evt.model_id]: {
            doneFiles: meta.doneFiles,
            totalFiles: meta.totalFiles,
            downloadedBytes,
            totalBytes: Math.max(meta.expectedTotalBytes, totalBytes),
          },
        }))
      }
    })
      .then((fn) => {
        if (cancelled) fn()
        else unlisten = fn
      })
      .catch(() => {})
    return () => {
      cancelled = true
      unlisten?.()
    }
  }, [desktopConnected])

  useEffect(() => {
    if (!desktopConnected) return
    let cancelled = false
    Promise.all([
      ipc.getSettings(),
      ipc.getPresets(),
      ipc.listProviders(),
      ipc.listModelCatalog(),
      ipc.getMemoryBudget(),
    ])
      .then(async ([settings, presetBundle, providerList, catalog, budget]) => {
        if (cancelled) return
        const normalizedSettings: AppSettings = {
          ...settings,
          service_hub: normalizeServiceHubConfig(settings.service_hub),
          proxy: normalizeProxyConfig(settings.proxy),
        }
        appSettingsRef.current = normalizedSettings
        configRef.current = normalizedSettings.service_hub
        proxyConfigRef.current = normalizedSettings.proxy!
        setAppSettings(normalizedSettings)
        setConfig(normalizedSettings.service_hub)
        setProxyConfig(normalizedSettings.proxy!)
        setLocalTypography(normalizedSettings.typography)
        setPresets({
          local_offline: normalizeServiceHubConfig(presetBundle.local_offline),
          hybrid_fast: normalizeServiceHubConfig(presetBundle.hybrid_fast),
          cloud_lite: normalizeServiceHubConfig(presetBundle.cloud_lite),
        })
        const resolvedProviders = resolveProvidersWithCustomGateways(
          providerList,
          normalizedSettings.service_hub.custom_cloud_gateways,
        )
        providersRef.current = resolvedProviders
        setProviders(resolvedProviders)
        setModels(catalog)
        setMemoryReport(budget)
        onOfflineLockSync?.(normalizedSettings.service_hub.offline_lock)
        onSettingsLoaded?.(normalizedSettings)

        const keyIds = Array.from(
          new Set([
            ...resolvedProviders
              .map((p) => p.secret_key_id)
              .filter((id): id is string => Boolean(id)),
            PROXY_PASSWORD_SECRET_ID,
          ]),
        )
        const [statusesRes, healthRes] = await Promise.allSettled([
          keyIds.length > 0 ? ipc.getSecretStatus(keyIds) : Promise.resolve([]),
          ipc.checkMineruHealth(),
        ])
        if (cancelled) return
        if (statusesRes.status === 'fulfilled' && statusesRes.value.length > 0) {
          const map: Record<string, boolean> = {}
          for (const st of statusesRes.value) map[st.key_id] = st.configured
          setKeyStatusMap(map)
        }
        if (healthRes.status === 'fulfilled') {
          setMineruHealth(healthRes.value)
          onMineruHealthChange?.(healthRes.value)
        }
      })
      .catch((err: unknown) => {
        if (cancelled) return
        setLoadError(ipcErrorMessage(err, '读取服务配置失败。'))
      })
    return () => {
      cancelled = true
    }
  }, [desktopConnected])

  function notify(msg: string, tone: 'info' | 'error' | 'ok' = 'info') {
    if (tone === 'error') toast.error(msg)
    else if (tone === 'ok') toast.success(msg)
    else toast.info(msg)
  }

  function enqueuePersist(task: () => Promise<void>): Promise<void> {
    const next = persistQueueRef.current.then(task, task)
    persistQueueRef.current = next.catch(() => {})
    return next
  }

  function syncResolvedProviders(
    baseList: ReadonlyArray<ProviderProfile>,
    gateways?: ReadonlyArray<CustomCloudGateway>,
  ): ProviderProfile[] {
    const merged = resolveProvidersWithCustomGateways(baseList, gateways)
    providersRef.current = merged
    setProviders(merged)
    const nextDescriptors = mergeCustomCloudOcrDescriptors(baseOcrDescriptors, gateways)
    onProvidersChanged?.(merged, nextDescriptors)
    return merged
  }

  function persistConfig(
    nextConfig: ServiceHubConfig,
    opts?: {
      successNotice?: string
      syncOfflineLock?: boolean
      refreshCatalog?: boolean
      syncProviders?: boolean
    },
  ): Promise<void> {
    configRef.current = nextConfig
    setConfig(nextConfig)
    if (opts?.syncProviders) {
      syncResolvedProviders(providersRef.current, nextConfig.custom_cloud_gateways)
    }

    if (!desktopConnected) {
      if (opts?.syncOfflineLock) {
        void onOfflineLockChange(nextConfig.offline_lock)
      }
      if (opts?.successNotice) notify(opts.successNotice, 'ok')
      return Promise.resolve()
    }

    return enqueuePersist(async () => {
      const latestSettings = appSettingsRef.current
      if (!latestSettings) {
        if (opts?.syncOfflineLock) {
          await onOfflineLockChange(nextConfig.offline_lock)
        }
        return
      }
      try {
        const saved = await ipc.saveSettings({
          ...latestSettings,
          typography: typographyProp ?? latestSettings.typography,
          service_hub: nextConfig,
          proxy: proxyConfigRef.current,
        })
        const normalizedSaved: AppSettings = {
          ...saved,
          service_hub: normalizeServiceHubConfig(saved.service_hub),
          proxy: normalizeProxyConfig(saved.proxy),
        }
        appSettingsRef.current = normalizedSaved
        configRef.current = normalizedSaved.service_hub
        proxyConfigRef.current = normalizedSaved.proxy!
        setAppSettings(normalizedSaved)
        setConfig(normalizedSaved.service_hub)
        setProxyConfig(normalizedSaved.proxy!)
        if (opts?.syncProviders) {
          try {
            const [freshProviders, freshDescriptors] = await Promise.all([
              ipc.listProviders(),
              ipc.listOcrEngineDescriptors(),
            ])
            providersRef.current = freshProviders
            setProviders(freshProviders)
            onProvidersChanged?.(freshProviders, freshDescriptors)
          } catch {
            syncResolvedProviders(
              providersRef.current,
              normalizedSaved.service_hub.custom_cloud_gateways,
            )
          }
        }
        onSettingsLoaded?.(normalizedSaved)
        onSettingsChange?.(normalizedSaved)
        if (opts?.syncOfflineLock) {
          if (onOfflineLockSync) {
            onOfflineLockSync(saved.service_hub.offline_lock)
          } else {
            await onOfflineLockChange(saved.service_hub.offline_lock)
          }
        }
        const budget = await ipc.getMemoryBudget()
        setMemoryReport(budget)
        if (opts?.refreshCatalog) {
          setModels(await ipc.listModelCatalog())
          onModelsChanged?.()
        }
        if (opts?.successNotice) notify(opts.successNotice, 'ok')
      } catch (err: unknown) {
        const rollback = appSettingsRef.current?.service_hub
        if (rollback) {
          configRef.current = rollback
          setConfig(rollback)
          if (opts?.syncProviders) {
            syncResolvedProviders(providersRef.current, rollback.custom_cloud_gateways)
          }
        }
        notify(ipcErrorMessage(err, '保存配置失败。'), 'error')
      }
    })
  }

  function handleTypographyPatch(patch: Partial<ReaderTypography>) {
    const next: ReaderTypography = { ...typography, ...patch }
    setLocalTypography(next)
    onTypographyChange?.(next)
    if (!desktopConnected || !appSettingsRef.current) return
    void enqueuePersist(async () => {
      const latest = appSettingsRef.current
      if (!latest) return
      try {
        const saved = await ipc.saveSettings({
          ...latest,
          typography: next,
          service_hub: configRef.current,
          proxy: proxyConfigRef.current,
        })
        appSettingsRef.current = saved
        setAppSettings(saved)
        onSettingsLoaded?.(saved)
        onSettingsChange?.(saved)
      } catch (err: unknown) {
        notify(ipcErrorMessage(err, '保存排版设置失败。'), 'error')
      }
    })
  }

  async function handleSaveProxy(nextProxy: ProxyConfig) {
    const normalized = normalizeProxyConfig(nextProxy)
    const previous = proxyConfigRef.current
    proxyConfigRef.current = normalized
    setProxyConfig(normalized)

    if (!desktopConnected) {
      notify(
        normalized.mode === 'direct'
          ? '已切换为直连模式（预览模式）。'
          : normalized.mode === 'system'
            ? '已切换为系统代理（预览模式）。'
            : `已保存自定义 ${normalized.protocol.toUpperCase()} 代理：${normalized.host}:${normalized.port}（预览模式）。`,
        'ok',
      )
      return
    }

    setProxySaving(true)
    try {
      await enqueuePersist(async () => {
        const latest = appSettingsRef.current
        if (!latest) return
        try {
          const saved = await ipc.saveSettings({
            ...latest,
            typography: typographyProp ?? latest.typography,
            service_hub: configRef.current,
            proxy: normalized,
          })
          const normalizedSaved: AppSettings = {
            ...saved,
            service_hub: normalizeServiceHubConfig(saved.service_hub),
            proxy: normalizeProxyConfig(saved.proxy),
          }
          appSettingsRef.current = normalizedSaved
          proxyConfigRef.current = normalizedSaved.proxy!
          setAppSettings(normalizedSaved)
          setProxyConfig(normalizedSaved.proxy!)
          onSettingsLoaded?.(normalizedSaved)
          onSettingsChange?.(normalizedSaved)
          notify(
            normalized.mode === 'direct'
              ? '已切换为直连模式。'
              : normalized.mode === 'system'
                ? '已切换为系统代理。'
                : `已应用自定义 ${normalized.protocol.toUpperCase()} 代理：${normalized.host}:${normalized.port}。`,
            'ok',
          )
        } catch (err: unknown) {
          proxyConfigRef.current = previous
          setProxyConfig(previous)
          notify(ipcErrorMessage(err, '保存代理设置失败。'), 'error')
        }
      })
    } finally {
      setProxySaving(false)
    }
  }

  async function handleSelectPreset(presetId: PresetId) {
    const current = configRef.current
    if (presetId === 'custom') {
      await persistConfig({ ...current, preset: 'custom' })
      return
    }
    const nextConfig = applyPresetToConfig(current, presets[presetId], presetId)
    await persistConfig(nextConfig, {
      syncOfflineLock: true,
      successNotice: `已切换预设：${PRESET_META.find((p) => p.id === presetId)?.label ?? presetId}`,
    })
  }

  function handleUpdateRoute(capability: CapabilityId, patch: Partial<CapabilityRoute>) {
    const current = configRef.current
    if (capability === 'ocr') {
      const synced = withSyncedOcrRoute(current, patch, ocrDescriptors)
      void persistConfig({ ...synced, preset: 'custom' })
      return
    }
    const nextRoutes = current.routes.map((r) =>
      r.capability === capability ? { ...r, ...patch } : r,
    )
    void persistConfig({ ...current, preset: 'custom', routes: nextRoutes })
  }

  function handleTargetChange(capability: CapabilityId, target: RouteTargetKind) {
    if (target === 'disabled') {
      handleUpdateRoute(capability, {
        enabled: false,
        target: 'disabled',
        provider_id: null,
        model_id: null,
      })
      return
    }
    if (target === 'follow_chat') {
      handleUpdateRoute(capability, {
        enabled: true,
        target: 'follow_chat',
        provider_id: null,
        model_id: null,
      })
      return
    }
    const firstMatch = providers.find(
      (p) => p.kind === target && p.capabilities.includes(capability),
    )
    handleUpdateRoute(capability, {
      enabled: true,
      target,
      provider_id: firstMatch?.id ?? null,
      model_id: pickDefaultModelForCapability(firstMatch, capability),
    })
  }

  async function updateNetworkSetting(
    patch: Partial<Pick<ServiceHubConfig, 'model_source' | 'pypi_mirror'>>,
    persistRemote: () => Promise<ServiceHubConfig>,
    opts: { successMsg: string; errorMsg: string; refreshCatalog?: boolean },
  ) {
    const nextConfig = { ...configRef.current, ...patch }
    configRef.current = nextConfig
    setConfig(nextConfig)
    if (!desktopConnected) return
    await enqueuePersist(async () => {
      try {
        const updated = await persistRemote()
        configRef.current = updated
        setConfig(updated)
        if (appSettingsRef.current) {
          const nextSettings = { ...appSettingsRef.current, service_hub: updated }
          appSettingsRef.current = nextSettings
          setAppSettings(nextSettings)
          onSettingsLoaded?.(nextSettings)
          onSettingsChange?.(nextSettings)
        }
        if (opts.refreshCatalog) {
          setModels(await ipc.listModelCatalog())
        }
        notify(opts.successMsg, 'ok')
      } catch (err: unknown) {
        const rollback = appSettingsRef.current?.service_hub
        if (rollback) {
          configRef.current = rollback
          setConfig(rollback)
        }
        notify(ipcErrorMessage(err, opts.errorMsg), 'error')
      }
    })
  }

  function handleModelSourceChange(source: ModelSource) {
    return updateNetworkSetting(
      { model_source: source },
      () => ipc.setModelSource(source),
      {
        successMsg: `已切换下载源：${MODEL_SOURCE_META.find((m) => m.id === source)?.label ?? source}`,
        errorMsg: '切换下载源失败。',
        refreshCatalog: true,
      },
    )
  }

  function handlePypiMirrorChange(mirror: PypiMirror) {
    return updateNetworkSetting(
      { pypi_mirror: mirror },
      () => ipc.setPypiMirror(mirror),
      {
        successMsg: `已切换 PyPI 镜像：${PYPI_MIRROR_META.find((m) => m.id === mirror)?.label ?? mirror}`,
        errorMsg: '切换 PyPI 镜像失败。',
      },
    )
  }

  async function handleSaveKey(keyId: string, value: string): Promise<boolean> {
    if (!desktopConnected) {
      setKeyStatusMap((prev) => ({ ...prev, [keyId]: true }))
      notify(SERVICE_HUB_COPY.previewModeHint, 'info')
      return true
    }
    try {
      const status = await ipc.setSecret(keyId, value)
      setKeyStatusMap((prev) => ({ ...prev, [keyId]: status.configured }))
      onSecretsChanged?.()
      notify(`已加密保存密钥：${keyId}。`, 'ok')
      return status.configured
    } catch (err: unknown) {
      notify(ipcErrorMessage(err, '保存密钥失败。'), 'error')
      return false
    }
  }

  async function handleDeleteKey(keyId: string) {
    const prevVal = keyStatusMap[keyId] ?? false
    setKeyStatusMap((prev) => ({ ...prev, [keyId]: false }))
    if (!desktopConnected) return
    try {
      await ipc.deleteSecret(keyId)
      onSecretsChanged?.()
      notify(`已删除密钥：${keyId}。`, 'ok')
    } catch (err: unknown) {
      setKeyStatusMap((prev) => ({ ...prev, [keyId]: prevVal }))
      notify(ipcErrorMessage(err, '删除密钥失败。'), 'error')
    }
  }

  async function handleRestartMineruAfterDownload() {
    try {
      const health = await restartMineruIfRunning()
      if (health) {
        setMineruHealth(health)
        onMineruHealthChange?.(health)
      }
    } catch (err: unknown) {
      notify(ipcErrorMessage(err, '模型已下载，但重启 MinerU 失败，请手动重启。'), 'error')
    }
  }

  async function runTrackedDownload(
    dlKey: string,
    catalogModelId: string,
    filename: string,
    task: () => Promise<{ bytes_written: number }>,
    options?: { skipRestart?: boolean; silentSuccess?: boolean },
  ): Promise<{ ok: boolean; bytesWritten: number }> {
    const skipRestart = options?.skipRestart ?? false
    if (config.model_source === 'local') {
      notify(SERVICE_HUB_COPY.localModeNoRemote, 'info')
      return { ok: false, bytesWritten: 0 }
    }
    if (offlineLock) {
      notify(STATUS_COPY.offlineBlocked(modelSourceHost(config.model_source)), 'error')
      return { ok: false, bytesWritten: 0 }
    }
    if (!desktopConnected) {
      notify(SERVICE_HUB_COPY.previewModeHint, 'info')
      return { ok: false, bytesWritten: 0 }
    }
    setActiveDownloads((prev) => ({ ...prev, [dlKey]: true }))
    try {
      const out = await task()
      if (!options?.silentSuccess) {
        notify(`下载完成：${filename}（${(out.bytes_written / 1_000_000).toFixed(1)} MB）。`, 'ok')
      }
      if (!skipRestart) {
        setModels(await ipc.listModelCatalog())
        onModelsChanged?.()
        if (isMineruModelId(catalogModelId)) {
          await handleRestartMineruAfterDownload()
        }
      }
      return { ok: true, bytesWritten: out.bytes_written }
    } catch (err: unknown) {
      notify(ipcErrorMessage(err, '下载模型失败。'), 'error')
      return { ok: false, bytesWritten: 0 }
    } finally {
      setActiveDownloads((prev) => {
        const next = { ...prev }
        delete next[dlKey]
        return next
      })
      setDownloadProgress((prev) => {
        if (!(dlKey in prev)) return prev
        const next = { ...prev }
        delete next[dlKey]
        return next
      })
    }
  }

  async function handleDownloadModelBatch(
    modelId: string,
    files: ModelCatalogStatus['entry']['default_files'],
    options?: { force?: boolean },
  ) {
    if (batchDownloadingRef.current[modelId]) return
    if (configRef.current.model_source === 'local') {
      notify(SERVICE_HUB_COPY.localModeNoRemote, 'info')
      return
    }
    if (offlineLock) {
      notify(STATUS_COPY.offlineBlocked(modelSourceHost(configRef.current.model_source)), 'error')
      return
    }
    if (!desktopConnected) {
      notify(SERVICE_HUB_COPY.previewModeHint, 'info')
      return
    }

    const forceRedownload = Boolean(options?.force)
    batchCancelFlagsRef.current[modelId] = false
    const activeFiles = new Set<string>()
    batchActiveFilesRef.current[modelId] = activeFiles
    const expectedTotalBytes = files.reduce((sum, f) => sum + (f.size_bytes ?? 0), 0)
    const fileMap = new Map<string, { downloaded: number; total: number }>()
    for (const file of files) {
      fileMap.set(file.filename, { downloaded: 0, total: file.size_bytes ?? 0 })
    }
    batchFileBytesRef.current[modelId] = fileMap
    batchMetaRef.current[modelId] = {
      doneFiles: 0,
      totalFiles: files.length,
      expectedTotalBytes,
    }

    setBatchDownloadingModels((prev) => ({ ...prev, [modelId]: true }))
    setBatchDownloadProgress((prev) => ({
      ...prev,
      [modelId]: {
        doneFiles: 0,
        totalFiles: files.length,
        downloadedBytes: 0,
        totalBytes: expectedTotalBytes,
      },
    }))

    let anySucceeded = false
    let completedAll = false
    try {
      await mapPool(files, SETUP_DOWNLOAD_CONCURRENCY, async (file) => {
        if (batchCancelFlagsRef.current[modelId]) {
          throw new Error('已取消模型下载。')
        }
        activeFiles.add(file.filename)
        try {
          const result = await runTrackedDownload(
            `${modelId}::${file.filename}`,
            modelId,
            file.filename,
            () =>
              forceRedownload
                ? ipc.downloadModel(modelId, file.filename, true)
                : ipc.downloadModel(modelId, file.filename),
            { skipRestart: true, silentSuccess: true },
          )
          if (!result.ok) {
            throw new Error(`下载失败：${file.filename}`)
          }
          anySucceeded = true
          const prevEntry = fileMap.get(file.filename)
          const doneSize = Math.max(
            prevEntry?.downloaded ?? 0,
            result.bytesWritten || file.size_bytes || 0,
          )
          const knownTotal = Math.max(prevEntry?.total ?? 0, file.size_bytes ?? 0, doneSize)
          fileMap.set(file.filename, { downloaded: doneSize, total: knownTotal })
          const meta = batchMetaRef.current[modelId]
          if (meta) {
            meta.doneFiles += 1
            let downloadedBytes = 0
            let totalBytes = 0
            for (const entry of fileMap.values()) {
              downloadedBytes += entry.downloaded
              totalBytes += entry.total
            }
            setBatchDownloadProgress((prev) => ({
              ...prev,
              [modelId]: {
                doneFiles: meta.doneFiles,
                totalFiles: meta.totalFiles,
                downloadedBytes,
                totalBytes: Math.max(meta.expectedTotalBytes, totalBytes),
              },
            }))
          }
        } finally {
          activeFiles.delete(file.filename)
        }
      })
      completedAll = !batchCancelFlagsRef.current[modelId]
    } catch {
      // Individual errors are surfaced by runTrackedDownload or cancellation notice.
    } finally {
      if (anySucceeded) {
        try {
          setModels(await ipc.listModelCatalog())
        } catch {
          // non-fatal refresh
        }
        onModelsChanged?.()
        if (isMineruModelId(modelId)) {
          await handleRestartMineruAfterDownload()
        }
        if (completedAll) {
          const entryName =
            models.find((m) => m.entry.id === modelId)?.entry.display_name ?? modelId
          notify(`模型下载完成：${entryName}。`, 'ok')
        }
      }
      delete batchActiveFilesRef.current[modelId]
      delete batchFileBytesRef.current[modelId]
      delete batchMetaRef.current[modelId]
      setBatchDownloadingModels((prev) => {
        const next = { ...prev }
        delete next[modelId]
        return next
      })
      setBatchDownloadProgress((prev) => {
        const next = { ...prev }
        delete next[modelId]
        return next
      })
    }
  }

  async function handleCancelModelBatchDownload(modelId: string) {
    batchCancelFlagsRef.current[modelId] = true
    if (!desktopConnected) return
    const activeFiles = Array.from(batchActiveFilesRef.current[modelId] ?? [])
    await Promise.allSettled(
      activeFiles.map((filename) => ipc.cancelModelDownload(modelId, filename)),
    )
    notify('已取消模型下载。', 'info')
  }

  async function handleDownloadModel(
    modelId: string,
    filename: string,
    options?: { skipRestart?: boolean; force?: boolean },
  ): Promise<boolean> {
    if (!filename.trim()) {
      notify('暂无预置文件清单，请在本地目录放置权重。', 'info')
      return false
    }
    const result = await runTrackedDownload(
      `${modelId}::${filename}`,
      modelId,
      filename,
      () =>
        options?.force
          ? ipc.downloadModel(modelId, filename, true)
          : ipc.downloadModel(modelId, filename),
      { skipRestart: options?.skipRestart },
    )
    return result.ok
  }

  async function handleRedownloadModel(model: ModelCatalogStatus) {
    const files = model.entry.default_files
    if (files.length === 0) return
    await handleDownloadModelBatch(model.entry.id, files, { force: true })
  }

  async function handleDeleteModel(model: ModelCatalogStatus) {
    const modelId = model.entry.id
    if (deletingModels[modelId]) return
    if (!desktopConnected) {
      setModels((prev) =>
        prev.map((m) =>
          m.entry.id === modelId
            ? { ...m, installed: false, deletable: false, installed_size_bytes: null }
            : m,
        ),
      )
      notify(`已删除模型：${model.entry.display_name}（预览模式）。`, 'ok')
      onModelsChanged?.()
      return
    }
    setDeletingModels((prev) => ({ ...prev, [modelId]: true }))
    try {
      const outcome = await ipc.deleteModel(modelId)
      try {
        setModels(await ipc.listModelCatalog())
      } catch {
        setModels((prev) =>
          prev.map((m) =>
            m.entry.id === modelId
              ? {
                  ...m,
                  installed: outcome.external_copy_present,
                  deletable: false,
                  installed_size_bytes: outcome.external_copy_present
                    ? m.installed_size_bytes
                    : null,
                }
              : m,
          ),
        )
      }
      onModelsChanged?.()
      if (isMineruModelId(modelId)) {
        try {
          const health = await ipc.checkMineruHealth()
          setMineruHealth(health)
          onMineruHealthChange?.(health)
        } catch {
          // non-fatal health refresh
        }
      }
      if (outcome.external_copy_present) {
        notify(SERVICE_HUB_COPY.deleteModelExternalCopyNotice, 'info')
      } else {
        const freedLabel =
          outcome.freed_bytes > 0 ? `，已释放 ${formatModelBytes(outcome.freed_bytes)}` : ''
        notify(`已删除模型：${model.entry.display_name}${freedLabel}。`, 'ok')
      }
    } catch (err: unknown) {
      notify(ipcErrorMessage(err, '删除模型失败。'), 'error')
    } finally {
      setDeletingModels((prev) => {
        const next = { ...prev }
        delete next[modelId]
        return next
      })
    }
  }

  async function handleCancelDownload(modelId: string, filename: string) {
    if (!desktopConnected) return
    try {
      const ok = await ipc.cancelModelDownload(modelId, filename)
      if (ok) notify(`已取消下载：${filename}`, 'info')
    } catch (err: unknown) {
      notify(ipcErrorMessage(err, '取消下载失败。'), 'error')
    }
  }

  async function handleOpenModelDir() {
    if (!desktopConnected) {
      notify(SERVICE_HUB_COPY.previewModeHint, 'info')
      return
    }
    try {
      await ipc.openModelDir()
    } catch (err: unknown) {
      notify(ipcErrorMessage(err, '打开模型目录失败。'), 'error')
    }
  }

  async function handleRevealModelInFinder(modelId: string) {
    if (!desktopConnected) {
      notify(SERVICE_HUB_COPY.previewModeHint, 'info')
      return
    }
    try {
      await ipc.revealModelInFinder(modelId)
    } catch (err: unknown) {
      notify(ipcErrorMessage(err, '在访达中定位模型失败。'), 'error')
    }
  }

  async function handleTestConnection(
    providerId: string,
    draftBaseUrl?: string,
    options?: TestConnectionDraftOptions,
  ) {
    const start = performance.now()
    setTestingProviderId(providerId)
    try {
      if (providerId === 'mineru_local' && desktopConnected) {
        const health = await ipc.checkMineruHealth()
        setMineruHealth(health)
        onMineruHealthChange?.(health)
        const latencyMs = Math.round(performance.now() - start)
        const result: ConnectionTestResult = health.reachable
          ? { ok: true, text: `MinerU 本地服务正常（${health.version ?? '4.5.6'}）。`, latencyMs }
          : { ok: false, text: `MinerU 未启动或不可达：${health.status}。`, latencyMs }
        setTestResults((prev) => ({ ...prev, [providerId]: result }))
        notify(result.text, result.ok ? 'ok' : 'error')
        return
      }
      const profile = providers.find((p) => p.id === providerId)
      const effectiveBaseUrl =
        draftBaseUrl?.trim() ||
        configRef.current.provider_overrides?.[providerId]?.base_url ||
        profile?.base_url ||
        providerId
      if (profile && profile.kind === 'cloud' && offlineLock) {
        let host = effectiveBaseUrl
        try {
          host = new URL(effectiveBaseUrl).host
        } catch {
          // keep raw label
        }
        const text = STATUS_COPY.offlineBlocked(host)
        setTestResults((prev) => ({ ...prev, [providerId]: { ok: false, text } }))
        notify(text, 'error')
        return
      }
      if (desktopConnected && profile && profile.id !== 'mdx_local') {
        const list = options
          ? await ipc.testProviderConnection(providerId, draftBaseUrl, options)
          : await ipc.testProviderConnection(providerId, draftBaseUrl)
        const latencyMs = Math.round(performance.now() - start)
        const text =
          profile.protocol === 'local_vlm_ocr'
            ? list.length > 0
              ? `引擎已就绪：可用模型 ${list.join('、')}。`
              : '本地引擎已就绪。'
            : list.length > 0
              ? `连接成功：拉取到 ${list.length} 个模型。`
              : '连接成功，接口未返回模型列表。'
        setTestResults((prev) => ({
          ...prev,
          [providerId]: { ok: true, text, latencyMs, models: list },
        }))
        notify(`${profile.name}：${text}`, 'ok')
        return
      }
      const text = `连接参数已就绪：${effectiveBaseUrl}`
      setTestResults((prev) => ({ ...prev, [providerId]: { ok: true, text } }))
      notify(text, 'info')
    } catch (err: unknown) {
      const text = ipcErrorMessage(err, '测试连接失败。')
      setTestResults((prev) => ({ ...prev, [providerId]: { ok: false, text } }))
      notify(text, 'error')
    } finally {
      setTestingProviderId(null)
    }
  }

  async function handleSaveProviderConfig(
    providerId: string,
    baseUrl: string,
    flags: SaveProviderConfigPayload,
  ) {
    const current = configRef.current
    const profile = providers.find((p) => p.id === providerId)
    const isCustomLocal = providerId === 'custom_local'
    const isCustomCloud = isCustomCloudGatewayId(providerId)
    const isCustom = isCustomLocal || isCustomCloud
    const trimmedUrl = baseUrl.trim()
    const trimmedPin = flags.providerPin.trim()
    const trimmedDefaultModel = flags.defaultModel?.trim() || undefined
    const hasCustomHeaders =
      flags.customHeaders && Object.keys(flags.customHeaders).length > 0
    const hasExtraBody = flags.extraBody && Object.keys(flags.extraBody).length > 0

    const nextOverride: ProviderOverride = {
      base_url: trimmedUrl || undefined,
      clear_thinking_enabled: profile?.supports_clear_thinking ? flags.clearThinking : undefined,
      provider_pin: profile?.supports_provider_pin && trimmedPin ? trimmedPin : undefined,
      ...(isCustom
        ? {
            api_protocol: flags.apiProtocol ?? 'chat_completions',
            default_model: trimmedDefaultModel ?? null,
            custom_headers: hasCustomHeaders ? flags.customHeaders : undefined,
            extra_body: hasExtraBody ? flags.extraBody : null,
          }
        : {}),
      ...(isCustomLocal && flags.reasoningLevel
        ? {
            reasoning_level: flags.reasoningLevel,
          }
        : {}),
    }
    const nextOverrides: Record<string, ProviderOverride> = {
      ...(current.provider_overrides ?? {}),
      [providerId]: nextOverride,
    }
    const nextCustomGateways =
      isCustomCloud && flags.customCloudGateway
        ? (current.custom_cloud_gateways ?? []).some((g) => g.id === providerId)
          ? (current.custom_cloud_gateways ?? []).map((g) =>
              g.id === providerId ? flags.customCloudGateway! : g,
            )
          : [...(current.custom_cloud_gateways ?? []), flags.customCloudGateway]
        : current.custom_cloud_gateways

    const updatedCaps =
      isCustomCloud && flags.customCloudGateway
        ? new Set<CapabilityId>(flags.customCloudGateway.capabilities)
        : null

    const nextRoutes = current.routes.map((r) => {
      if (r.provider_id !== providerId) return r
      if (updatedCaps && !updatedCaps.has(r.capability)) {
        return {
          ...r,
          enabled: false,
          target: 'disabled' as RouteTargetKind,
          provider_id: null,
          model_id: null,
        }
      }
      if (isCustom && trimmedDefaultModel && !r.model_id?.trim()) {
        return { ...r, model_id: trimmedDefaultModel }
      }
      return r
    })

    await persistConfig(
      {
        ...current,
        routes: nextRoutes,
        provider_overrides: nextOverrides,
        custom_cloud_gateways: nextCustomGateways,
      },
      {
        successNotice: `已保存配置：${flags.customCloudGateway?.name ?? profile?.name ?? providerId}。`,
        syncProviders: isCustomCloud,
      },
    )
  }

  async function handleCreateCustomCloudGateway(e: React.FormEvent) {
    e.preventDefault()
    const trimmedName = newGwName.trim()
    if (!trimmedName) {
      setNewGwError('请填写网关名称。')
      return
    }
    const urlErr = validateHttpBaseUrl(newGwBaseUrl)
    if (urlErr) {
      setNewGwError(urlErr)
      return
    }
    if (newGwCaps.length === 0) {
      setNewGwError('请至少勾选一项能力标签。')
      return
    }
    setNewGwError(null)

    const current = configRef.current
    const existingIds = new Set([
      ...providers.map((p) => p.id),
      ...(current.custom_cloud_gateways ?? []).map((g) => g.id),
    ])
    const id = generateCustomCloudId(trimmedName, existingIds)
    const defaultModels = newGwModels
      .split(/[\n,，]/)
      .map((s) => s.trim())
      .filter(Boolean)

    const newGateway: CustomCloudGateway = {
      id,
      name: trimmedName,
      protocol: newGwProtocol as ProviderProtocol,
      base_url: newGwBaseUrl.trim(),
      capabilities: [...newGwCaps],
      default_models: defaultModels,
      notes: newGwNotes.trim() || '用户自定义云端网关。',
    }
    const nextGateways = [...(current.custom_cloud_gateways ?? []), newGateway]
    await persistConfig(
      { ...current, custom_cloud_gateways: nextGateways },
      {
        successNotice: `已添加自定义云端网关：${newGateway.name}。`,
        syncProviders: true,
      },
    )
    setAddingCloudGateway(false)
    setNewGwName('')
    setNewGwBaseUrl('')
    setNewGwProtocol('openai_compat')
    setNewGwCaps(['chat', 'vision_qa', 'translation'])
    setNewGwModels('')
    setNewGwNotes('')
    setPurposeFilter('all')
    setSelectedProviderId(id)
  }

  async function handleDeleteCustomCloudGateway(gatewayId: string) {
    const current = configRef.current
    const existing = (current.custom_cloud_gateways ?? []).find((g) => g.id === gatewayId)
    const secretId = existing
      ? effectiveCustomCloudSecretKeyId(existing)
      : `${gatewayId}_api_key`

    const nextGateways = (current.custom_cloud_gateways ?? []).filter((g) => g.id !== gatewayId)
    const nextOverrides = { ...(current.provider_overrides ?? {}) }
    delete nextOverrides[gatewayId]

    const nextRoutes = current.routes.map((r) =>
      r.provider_id === gatewayId
        ? { ...r, enabled: false, target: 'disabled' as RouteTargetKind, provider_id: null, model_id: null }
        : r,
    )

    await persistConfig(
      {
        ...current,
        routes: nextRoutes,
        provider_overrides: nextOverrides,
        custom_cloud_gateways: nextGateways,
      },
      {
        successNotice: `已删除自定义云端网关：${existing?.name ?? gatewayId}。`,
        syncProviders: true,
      },
    )

    if (keyStatusMap[secretId]) {
      await handleDeleteKey(secretId)
    } else if (desktopConnected) {
      await ipc.deleteSecret(secretId).catch(() => {})
    }

    if (selectedProviderId === gatewayId) {
      setSelectedProviderId('mineru_local')
    }
  }

  async function handleMineruAction(action: 'check' | 'start' | 'stop') {
    if (!desktopConnected) {
      notify(SERVICE_HUB_COPY.previewModeHint, 'info')
      return
    }
    setMineruBusy(true)
    try {
      if (action === 'check') {
        const health = await ipc.checkMineruHealth()
        setMineruHealth(health)
        onMineruHealthChange?.(health)
        notify(health.reachable ? 'MinerU 运行正常。' : `MinerU 未就绪：${health.status}`, health.reachable ? 'ok' : 'info')
      } else if (action === 'start') {
        const health = await ipc.startMineru()
        setMineruHealth(health)
        onMineruHealthChange?.(health)
        notify(health.reachable ? 'MinerU 服务已启动。' : `已发起启动，当前状态：${health.status}`, health.reachable ? 'ok' : 'info')
      } else {
        await ipc.stopMineru()
        const stopped: MinerUHealthStatus = {
          reachable: false,
          status: 'stopped',
          endpoint: 'http://127.0.0.1:8000/v1',
        }
        setMineruHealth(stopped)
        onMineruHealthChange?.(stopped)
        notify('MinerU 服务已停止。', 'ok')
      }
    } catch (err: unknown) {
      notify(ipcErrorMessage(err, '操作 MinerU 失败。'), 'error')
    } finally {
      setMineruBusy(false)
    }
  }

  const providerById = useMemo(
    () => new Map(providers.map((p) => [p.id, p])),
    [providers],
  )

  const filteredProviders = useMemo(() => {
    const q = providerQuery.trim().toLowerCase()
    return providers.filter((p) => {
      if (!providerMatchesPurpose(p, purposeFilter)) return false
      if (!q) return true
      return (
        p.name.toLowerCase().includes(q) ||
        p.id.toLowerCase().includes(q) ||
        p.protocol.toLowerCase().includes(q) ||
        p.default_models.some((m) => m.toLowerCase().includes(q))
      )
    })
  }, [providers, purposeFilter, providerQuery])

  const groupedProviders = useMemo(
    () => buildSidebarGroups(filteredProviders, purposeFilter),
    [filteredProviders, purposeFilter],
  )

  const { flatFilteredIds, flatIdxById } = useMemo(() => {
    const ids = groupedProviders.flatMap((g) => g.items.map((p) => p.id))
    return { flatFilteredIds: ids, flatIdxById: new Map(ids.map((id, i) => [id, i])) }
  }, [groupedProviders])

  const localProviderInstalled = useMemo(() => {
    const installedPurposes = new Set(models.filter((m) => m.installed).map((m) => m.entry.purpose))
    const map = new Map<string, boolean>()
    for (const p of providers) {
      if (p.kind !== 'local') continue
      map.set(
        p.id,
        filterModelsForProvider(p.id, models).some((m) => installedPurposes.has(m.entry.purpose)),
      )
    }
    return map
  }, [providers, models])

  // Dynamic memory calculation
  const dynamicMem = useMemo(
    () => computeDynamicMemoryMb(config, providers),
    [config, providers],
  )
  const totalMb = memoryReport?.total_unified_memory_mb ?? config.memory_budget.total_unified_memory_mb
  const safeMb = memoryReport?.app_safe_limit_mb ?? config.memory_budget.app_safe_limit_mb
  const peakMb = desktopConnected && memoryReport ? memoryReport.peak_active_mb : dynamicMem.peakMb
  const naiveMb = desktopConnected && memoryReport ? memoryReport.naive_sum_mb : dynamicMem.naiveMb
  const overLimit = peakMb > safeMb
  const peakGb = (peakMb / 1024).toFixed(1)
  const totalGb = (totalMb / 1024).toFixed(1)
  const safePct = Math.min(100, Math.round((safeMb / Math.max(1, totalMb)) * 100))
  const usedPct = Math.min(100, Math.round((peakMb / Math.max(1, totalMb)) * 100))

  const activeOcrRoute = useMemo(
    () => config.routes.find((r) => r.capability === 'ocr'),
    [config.routes],
  )
  const activeOcrProviderId =
    activeOcrRoute?.enabled &&
    (activeOcrRoute.target === 'local' || activeOcrRoute.target === 'cloud')
      ? (activeOcrRoute.provider_id ?? null)
      : null
  const isOcrDisabled =
    !activeOcrRoute?.enabled || activeOcrRoute?.target === 'disabled' || !activeOcrProviderId
  const activeOcrDescriptor = useMemo(
    () => (isOcrDisabled ? null : getOcrEngineDescriptor(activeOcrProviderId, ocrDescriptors)),
    [isOcrDisabled, activeOcrProviderId, ocrDescriptors],
  )
  const isMineruOcrActive = !isOcrDisabled && activeOcrProviderId === 'mineru_local'
  const isOvisOcrActive = !isOcrDisabled && activeOcrProviderId === OVIS_OCR3_PROVIDER_ID
  const ovisModelStatus = useMemo(
    () => models.find((m) => m.entry.id === OVIS_OCR3_MODEL_HUB_ID) ?? null,
    [models],
  )
  const normalizedActiveParseTier = useMemo(
    () =>
      normalizeTierForEngine(activeOcrProviderId, config.default_parse_tier, ocrDescriptors),
    [activeOcrProviderId, config.default_parse_tier, ocrDescriptors],
  )
  const normalizedActiveDpi = useMemo(
    () =>
      normalizeDpiForEngine(
        activeOcrProviderId,
        config.memory_budget.pdf_render_dpi,
        ocrDescriptors,
      ),
    [activeOcrProviderId, config.memory_budget.pdf_render_dpi, ocrDescriptors],
  )
  const hasEngineSpecificParseControls = Boolean(
    activeOcrDescriptor &&
      (activeOcrDescriptor.supports_parse_tier ||
        activeOcrDescriptor.supports_parse_mode ||
        activeOcrDescriptor.supports_image_analysis ||
        activeOcrDescriptor.allowed_dpi_values.length > 0),
  )

  const selectedProvider = providerById.get(selectedProviderId) ?? providers[0]
  const selectedCustomGateway = useMemo(
    () => (config.custom_cloud_gateways ?? []).find((g) => g.id === selectedProvider.id),
    [config.custom_cloud_gateways, selectedProvider.id],
  )
  const scopedModels = useMemo(
    () =>
      selectedProvider.kind === 'local'
        ? filterModelsForProvider(selectedProvider.id, models)
        : [],
    [selectedProvider, models],
  )

  function handleProviderKeyDown(e: React.KeyboardEvent, idx: number) {
    if (e.key !== 'ArrowDown' && e.key !== 'ArrowUp' && e.key !== 'Home' && e.key !== 'End') return
    e.preventDefault()
    if (flatFilteredIds.length === 0) return
    let nextIdx = idx
    if (e.key === 'ArrowDown') nextIdx = (idx + 1) % flatFilteredIds.length
    else if (e.key === 'ArrowUp') nextIdx = (idx - 1 + flatFilteredIds.length) % flatFilteredIds.length
    else if (e.key === 'Home') nextIdx = 0
    else if (e.key === 'End') nextIdx = flatFilteredIds.length - 1
    const nextId = flatFilteredIds[nextIdx]
    setSelectedProviderId(nextId)
    const btn = providerListRef.current?.querySelector<HTMLButtonElement>(
      `[data-testid="provider-tab-${nextId}"]`,
    )
    btn?.focus()
  }

  function updateBudgetField<K extends keyof ServiceHubConfig['memory_budget']>(
    key: K,
    val: ServiceHubConfig['memory_budget'][K],
  ) {
    const current = configRef.current
    void persistConfig({
      ...current,
      memory_budget: { ...current.memory_budget, [key]: val },
    })
  }

  return (
    <div className="mx-auto w-full max-w-5xl space-y-3.5 pb-6" data-testid="service-hub">
      {/* Header (device_profile & cloudCount live in top bar / memory card — zero duplication) */}
      <div className="flex flex-wrap items-baseline justify-between gap-2">
        <div className="flex flex-wrap items-baseline gap-2.5">
          <h1 className="text-base font-semibold tracking-tight text-ink">
            {SERVICE_HUB_COPY.heading}
          </h1>
          <p className="text-xs text-ink-muted">{SERVICE_HUB_COPY.subtitle}</p>
        </div>
      </div>

      {loadError && (
        <div
          role="alert"
          className="rounded-md border border-amber-highlight/40 bg-amber-soft px-3 py-1.5 text-xs text-ink"
        >
          {loadError}
        </div>
      )}

      {/* 5 Progressive-Disclosure Tabs (providers LEFT of routing) */}
      <Tabs
        value={activeTab}
        onValueChange={(v) => setActiveTab(v as ServiceHubTab)}
        className="space-y-3.5"
      >
        <TabsList aria-label="设置分类">
          {SERVICE_HUB_TABS.map((t) => (
            <TabsTab key={t.id} value={t.id} data-testid={`settings-tab-${t.id}`}>
              {t.label}
            </TabsTab>
          ))}
        </TabsList>

        {/* Tab 1: Presets & Overview (NOTHING rendered below ProxySettingsCard) */}
        <TabsPanel value="overview" className="space-y-3">
          <section className="rounded-lg border border-hairline bg-surface p-3.5 space-y-3">
            <div className="flex flex-wrap items-start justify-between gap-3">
              <div className="space-y-0.5">
                <h2 className="text-xs font-semibold text-ink">{SERVICE_HUB_COPY.presetsTitle}</h2>
                <p className="text-[11px] text-ink-muted">一键切换 8 项能力的本地/云端组合，保留已填写的密钥与目录。</p>
              </div>
              <div className="flex items-center gap-2.5 rounded-md border border-hairline bg-surface-elevated px-2.5 py-1.5">
                {offlineLock ? (
                  <Lock className="h-3.5 w-3.5 text-status-ok" aria-hidden="true" />
                ) : (
                  <LockOpen className="h-3.5 w-3.5 text-ink-muted" aria-hidden="true" />
                )}
                <div className="text-xs">
                  <div className="font-medium text-ink">
                    {offlineLock ? STATUS_COPY.offlineLockOn : STATUS_COPY.offlineLockOff}
                  </div>
                  <div className="text-[10px] text-ink-muted">{SERVICE_HUB_COPY.neverEscalate}</div>
                </div>
                <Switch
                  aria-label={SERVICE_HUB_COPY.enableOfflineLock}
                  checked={offlineLock}
                  onCheckedChange={(checked) => {
                    void persistConfig(
                      { ...configRef.current, offline_lock: checked },
                      { syncOfflineLock: true },
                    )
                  }}
                  data-testid="hub-offline-lock"
                />
              </div>
            </div>

            <div className="grid grid-cols-1 gap-2 sm:grid-cols-2 lg:grid-cols-4">
              {PRESET_META.map((preset) => {
                const active = config.preset === preset.id
                return (
                  <button
                    key={preset.id}
                    type="button"
                    aria-pressed={active}
                    onClick={() => void handleSelectPreset(preset.id)}
                    data-testid={`preset-${preset.id}`}
                    className={cn(
                      'flex min-w-0 flex-col items-start rounded-lg border p-2.5 text-left transition-colors focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-accent-blue cursor-pointer',
                      active
                        ? 'border-accent-blue bg-accent-blue-soft ring-1 ring-accent-blue/40'
                        : 'border-hairline bg-surface-elevated hover:border-ink-muted',
                    )}
                  >
                    <span className="flex w-full items-center justify-between gap-2">
                      <span className={cn('text-xs font-semibold', active ? 'text-accent-blue' : 'text-ink')}>
                        {preset.label}
                      </span>
                      {active && (
                        <Check className="h-3.5 w-3.5 shrink-0 text-accent-blue" aria-hidden="true" />
                      )}
                    </span>
                    <span className="mt-1 block w-full break-words text-[11px] leading-snug text-ink-secondary">
                      {preset.description}
                    </span>
                  </button>
                )
              })}
            </div>
          </section>

          {/* Dynamic Unified Memory Budget Bar */}
          <section className="rounded-lg border border-hairline bg-surface p-3.5 space-y-2">
            <div className="flex flex-wrap items-center justify-between gap-2 text-xs">
              <div className="flex items-center gap-1.5 font-medium text-ink">
                <Cpu className="h-3.5 w-3.5 text-accent-blue" aria-hidden="true" />
                <span>{SERVICE_HUB_COPY.memoryTitle}</span>
                <Badge tone="neutral">{memoryReport?.device_profile ?? config.memory_budget.device_profile}</Badge>
              </div>
              <span
                className={cn(
                  'font-mono text-xs tabular-nums',
                  overLimit ? 'font-semibold text-status-warn' : 'text-ink-secondary',
                )}
                data-testid="memory-budget-value"
              >
                {peakGb} / {totalGb} GB
                {naiveMb !== peakMb && `（常驻合计 ${(naiveMb / 1024).toFixed(1)} GB，已启用互斥调度）`}
              </span>
            </div>

            <div
              className="relative h-2 w-full overflow-hidden rounded-full border border-hairline bg-surface-elevated"
              role="progressbar"
              aria-valuenow={peakMb}
              aria-valuemin={0}
              aria-valuemax={totalMb}
              aria-label={SERVICE_HUB_COPY.memoryTitle}
            >
              <div
                className={cn(
                  'h-full transition-all',
                  overLimit ? 'bg-amber-highlight' : 'bg-accent-blue',
                )}
                style={{ width: `${usedPct}%` }}
              />
              <div
                className="absolute bottom-0 top-0 w-px bg-amber-highlight/80"
                style={{ left: `${safePct}%` }}
                title={`${(safeMb / 1024).toFixed(1)} GB 安全线`}
              />
            </div>

            <div className="flex flex-wrap items-center justify-between gap-2 text-[11px] text-ink-muted">
              <span>
                安全线 {(safeMb / 1024).toFixed(1)} GB / {totalGb} GB；VLM 空闲 90 秒卸载，翻译空闲 180 秒卸载。
              </span>
              {overLimit && (
                <span className="font-medium text-status-warn">
                  当前峰值超过 {(safeMb / 1024).toFixed(1)} GB 安全线，将触发互斥卸载。
                </span>
              )}
            </div>
          </section>

          <section className="rounded-lg border border-hairline bg-surface p-3.5 space-y-2.5">
            <div className="flex flex-wrap items-start justify-between gap-2.5">
              <div className="space-y-0.5">
                <h2 className="text-xs font-semibold text-ink">
                  {isMineruOcrActive
                    ? '本地解析准备'
                    : isOvisOcrActive
                      ? '本地解析下载源'
                      : '本地下载源与镜像'}
                </h2>
                <p className="text-[11px] text-ink-muted">
                  {isMineruOcrActive
                    ? '首次使用先安装 MinerU 4.5.6，再下载模型。默认优先使用 Hugging Face 与阿里云 PyPI 镜像，可按需切换。'
                    : isOvisOcrActive
                      ? '当前使用 OvisOCR 3.0（本地 Metal），免安装 Python/MinerU；仅需下载 703 MB 视觉权重即可离线解析。'
                      : '配置本地模型下载源与 PyPI 镜像（当后续切换本地解析或下载本地权重时生效）。'}
                </p>
              </div>
              {isMineruOcrActive && setupNeeded && onOpenSetup && (
                <Button size="sm" variant="default" onClick={onOpenSetup} data-testid="open-setup">
                  完成本地解析设置
                </Button>
              )}
              {isOvisOcrActive && !ovisModelStatus?.installed && (
                <Button
                  size="sm"
                  variant="default"
                  data-testid="overview-open-ovis-download"
                  onClick={() => {
                    setSelectedProviderId(OVIS_OCR3_PROVIDER_ID)
                    setActiveTab('providers')
                  }}
                >
                  去下载 OvisOCR 3.0
                </Button>
              )}
            </div>
            <div className="space-y-1.5">
              <ModelSourceSelector
                value={config.model_source}
                onChange={(src) => void handleModelSourceChange(src)}
                layout="inline"
                testIdPrefix="overview-model-source"
              />
              <PypiMirrorSelector
                value={config.pypi_mirror ?? 'aliyun'}
                onChange={(mirror) => void handlePypiMirrorChange(mirror)}
                layout="inline"
                testIdPrefix="overview-pypi-mirror"
              />
            </div>
          </section>

          {/* Global Network Proxy Settings (last block in Overview tab) */}
          <ProxySettingsCard
            proxy={proxyConfig}
            passwordConfigured={Boolean(keyStatusMap[PROXY_PASSWORD_SECRET_ID])}
            saving={proxySaving}
            onSaveProxy={handleSaveProxy}
            onSaveProxyPassword={(pwd) => handleSaveKey(PROXY_PASSWORD_SECRET_ID, pwd)}
            onDeleteProxyPassword={() => handleDeleteKey(PROXY_PASSWORD_SECRET_ID)}
          />
        </TabsPanel>

        {/* Tab 2: Purpose-First Engine & Provider Pool (LEFT of Routing) */}
        <TabsPanel value="providers" className="space-y-3">
          {/* Purpose Filter Bar */}
          <div
            role="group"
            aria-label="按功能目的筛选引擎与供应商"
            data-testid="purpose-filter-bar"
            className="flex flex-wrap items-center justify-between gap-2 rounded-lg border border-hairline bg-surface px-3 py-2"
          >
            <div className="flex flex-wrap items-center gap-1.5">
              <span className="text-[11px] font-medium text-ink-muted mr-1">功能目的</span>
              {(
                [
                  { id: 'all' as const, label: '全部' },
                  ...PURPOSE_GROUP_META.map((p) => ({ id: p.id, label: p.shortLabel })),
                ]
              ).map((pill) => {
                const active = purposeFilter === pill.id
                return (
                  <button
                    key={pill.id}
                    type="button"
                    aria-pressed={active}
                    data-testid={`purpose-filter-${pill.id}`}
                    onClick={() => setPurposeFilter(pill.id)}
                    className={cn(
                      'rounded-md border px-2.5 py-1 text-xs font-medium transition-colors cursor-pointer',
                      active
                        ? 'border-accent-blue-border bg-accent-blue-soft text-accent-blue'
                        : 'border-hairline bg-surface-elevated text-ink-secondary hover:text-ink',
                    )}
                  >
                    {pill.label}
                  </button>
                )
              })}
            </div>
            <Button
              type="button"
              size="sm"
              variant="secondary"
              data-testid="add-custom-cloud-gateway-btn"
              onClick={() => {
                setNewGwError(null)
                setAddingCloudGateway((v) => !v)
              }}
            >
              <Plus className="h-3.5 w-3.5" aria-hidden="true" />
              <span>{SERVICE_HUB_COPY.addCustomCloudGateway}</span>
            </Button>
          </div>

          {/* Inline Create Custom Cloud Gateway Form */}
          {addingCloudGateway && (
            <form
              onSubmit={(e) => void handleCreateCustomCloudGateway(e)}
              data-testid="add-custom-cloud-gateway-form"
              className="rounded-lg border border-cloud-border bg-surface p-3.5 space-y-3"
            >
              <div className="flex items-center justify-between gap-2">
                <div className="flex items-center gap-2">
                  <h3 className="text-xs font-semibold text-ink">
                    {SERVICE_HUB_COPY.addCustomCloudGateway}
                  </h3>
                  <span className="rounded-full border border-cloud-border bg-cloud-bg px-2 py-0.5 text-[10px] font-medium text-cloud-text">
                    云端自定义
                  </span>
                </div>
                <Button
                  type="button"
                  size="icon"
                  variant="ghost"
                  aria-label="关闭添加表单"
                  onClick={() => setAddingCloudGateway(false)}
                >
                  <X className="h-3.5 w-3.5" aria-hidden="true" />
                </Button>
              </div>

              <div className="grid gap-2.5 sm:grid-cols-2 lg:grid-cols-3">
                <div className="space-y-1 text-xs">
                  <label htmlFor="new-cloud-gw-name" className="text-ink-secondary block">
                    网关名称
                  </label>
                  <input
                    id="new-cloud-gw-name"
                    type="text"
                    value={newGwName}
                    onChange={(e) => setNewGwName(e.target.value)}
                    placeholder="例如：公司 OpenAI 网关"
                    data-testid="new-cloud-gw-name"
                    className="h-8 w-full rounded-md border border-hairline bg-surface-elevated px-2.5 text-xs text-ink focus:border-accent-blue focus:outline-none"
                  />
                </div>
                <div className="space-y-1 text-xs">
                  <label htmlFor="new-cloud-gw-url" className="text-ink-secondary block">
                    接口地址（Base URL）
                  </label>
                  <input
                    id="new-cloud-gw-url"
                    type="text"
                    value={newGwBaseUrl}
                    onChange={(e) => setNewGwBaseUrl(e.target.value)}
                    placeholder="https://gateway.example.com/v1"
                    data-testid="new-cloud-gw-url"
                    className="h-8 w-full rounded-md border border-hairline bg-surface-elevated px-2.5 font-mono text-xs text-ink focus:border-accent-blue focus:outline-none"
                  />
                </div>
                <div className="space-y-1 text-xs">
                  <span className="text-ink-secondary block">协议</span>
                  <div className="flex h-8 items-center">
                    <SegmentedControl
                      value={newGwProtocol}
                      onValueChange={setNewGwProtocol}
                      ariaLabel="新云端网关协议"
                      size="sm"
                      options={[
                        { value: 'openai_compat', label: 'OpenAI 兼容', testId: 'new-cloud-gw-proto-openai' },
                        {
                          value: 'anthropic_messages',
                          label: 'Anthropic Messages',
                          testId: 'new-cloud-gw-proto-anthropic',
                        },
                      ]}
                    />
                  </div>
                </div>
              </div>

              <div className="space-y-1.5 text-xs">
                <span className="text-ink-secondary block">能力标签（按需勾选）</span>
                <div className="flex flex-wrap gap-1.5">
                  {NEW_CLOUD_GATEWAY_CAPS.map((cap) => {
                    const checked = newGwCaps.includes(cap)
                    return (
                      <label
                        key={cap}
                        data-testid={`new-cloud-gw-cap-${cap}`}
                        className={cn(
                          'inline-flex cursor-pointer items-center gap-1.5 rounded-md border px-2 py-1 text-[11px]',
                          checked
                            ? 'border-cloud-border bg-cloud-bg font-medium text-cloud-text'
                            : 'border-hairline bg-surface-elevated text-ink-secondary',
                        )}
                      >
                        <input
                          type="checkbox"
                          checked={checked}
                          onChange={() =>
                            setNewGwCaps((prev) =>
                              prev.includes(cap) ? prev.filter((c) => c !== cap) : [...prev, cap],
                            )
                          }
                          className="h-3 w-3 accent-accent-blue"
                        />
                        <span>{CAPABILITY_SHORT_LABELS[cap]}</span>
                      </label>
                    )
                  })}
                </div>
              </div>

              <div className="grid gap-2.5 sm:grid-cols-2">
                <div className="space-y-1 text-xs">
                  <label htmlFor="new-cloud-gw-models" className="text-ink-secondary block">
                    默认模型（逗号分隔，可选）
                  </label>
                  <input
                    id="new-cloud-gw-models"
                    type="text"
                    value={newGwModels}
                    onChange={(e) => setNewGwModels(e.target.value)}
                    placeholder="gpt-4.1-mini, text-embedding-3-small"
                    data-testid="new-cloud-gw-models"
                    className="h-8 w-full rounded-md border border-hairline bg-surface-elevated px-2.5 font-mono text-xs text-ink focus:border-accent-blue focus:outline-none"
                  />
                </div>
                <div className="space-y-1 text-xs">
                  <label htmlFor="new-cloud-gw-notes" className="text-ink-secondary block">
                    备注（可选）
                  </label>
                  <input
                    id="new-cloud-gw-notes"
                    type="text"
                    value={newGwNotes}
                    onChange={(e) => setNewGwNotes(e.target.value)}
                    placeholder="例如：内部代理网关"
                    data-testid="new-cloud-gw-notes"
                    className="h-8 w-full rounded-md border border-hairline bg-surface-elevated px-2.5 text-xs text-ink focus:border-accent-blue focus:outline-none"
                  />
                </div>
              </div>

              {newGwError && (
                <p role="alert" data-testid="new-cloud-gw-error" className="text-[11px] text-danger">
                  {newGwError}
                </p>
              )}

              <div className="flex justify-end gap-2">
                <Button
                  type="button"
                  size="sm"
                  variant="ghost"
                  onClick={() => setAddingCloudGateway(false)}
                >
                  取消
                </Button>
                <Button type="submit" size="sm" variant="default" data-testid="new-cloud-gw-submit">
                  创建并配置密钥
                </Button>
              </div>
            </form>
          )}

          <div className="grid gap-3.5 md:grid-cols-[240px_minmax(0,1fr)] lg:grid-cols-[264px_minmax(0,1fr)]">
            <aside className="rounded-lg border border-hairline bg-surface p-2.5 flex flex-col gap-2">
              <div className="relative">
                <Search
                  className="pointer-events-none absolute left-2.5 top-1/2 h-3.5 w-3.5 -translate-y-1/2 text-ink-muted"
                  aria-hidden="true"
                />
                <input
                  type="search"
                  value={providerQuery}
                  onChange={(e) => setProviderQuery(e.target.value)}
                  placeholder="筛选引擎、供应商或模型"
                  aria-label="筛选供应商"
                  className="h-8 w-full rounded-md border border-hairline bg-canvas pl-8 pr-2 text-xs text-ink placeholder:text-ink-muted focus:border-accent-blue focus:outline-none"
                />
              </div>

              <div
                ref={providerListRef}
                role="tablist"
                aria-label={SERVICE_HUB_COPY.poolTitle}
                aria-orientation="vertical"
                className="folio-scroll max-h-56 space-y-3 overflow-y-auto pr-0.5 md:max-h-[500px] lg:max-h-[580px]"
              >
                {groupedProviders.map((group) => (
                  <div
                    key={group.id}
                    className="space-y-1"
                    data-testid={`provider-group-${group.id}`}
                  >
                    <div className="flex items-center justify-between gap-2 px-1">
                      <span
                        className={cn(
                          'text-[11px] font-semibold tracking-wide',
                          group.kind === 'local' ? 'text-local-text' : 'text-cloud-text',
                        )}
                      >
                        {group.label}
                      </span>
                      <span className="rounded-full border border-hairline bg-canvas px-1.5 py-0.5 font-mono text-[10px] text-ink-muted tabular-nums">
                        {group.items.length}
                      </span>
                    </div>
                    <div
                      className="ml-2.5 border-l border-hairline/80 pl-2.5 space-y-0.5"
                      data-testid={`provider-group-items-${group.id}`}
                    >
                      {group.items.map((p) => {
                        const active = p.id === selectedProvider.id
                        const flatIdx = flatIdxById.get(p.id) ?? 0
                        const configured =
                          p.id === 'custom_local'
                            ? Boolean(
                                (config.provider_overrides?.[p.id]?.base_url ?? p.base_url).trim(),
                              )
                            : p.protocol === 'google_translate_free'
                              ? true
                              : p.kind === 'local'
                                ? Boolean(localProviderInstalled.get(p.id)) ||
                                  (p.id === 'mineru_local' && Boolean(mineruHealth?.reachable))
                                : Boolean(p.secret_key_id && keyStatusMap[p.secret_key_id])

                        return (
                          <button
                            key={p.id}
                            id={`provider-tab-${p.id}`}
                            type="button"
                            role="tab"
                            aria-selected={active}
                            aria-controls={`provider-panel-${p.id}`}
                            tabIndex={active ? 0 : -1}
                            onClick={() => setSelectedProviderId(p.id)}
                            onKeyDown={(e) => handleProviderKeyDown(e, flatIdx)}
                            data-testid={`provider-tab-${p.id}`}
                            className={cn(
                              'flex w-full flex-col gap-1 rounded-md border px-2 py-1.5 text-left text-xs transition-colors focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-accent-blue cursor-pointer',
                              active
                                ? 'border-accent-blue-border bg-accent-blue-soft font-semibold text-accent-blue shadow-xs'
                                : 'border-transparent text-ink-secondary hover:bg-surface-elevated hover:text-ink',
                            )}
                          >
                            <span className="flex w-full items-center justify-between gap-1.5">
                              <span className="truncate">{p.name}</span>
                              <span
                                className={cn(
                                  'h-2 w-2 shrink-0 rounded-full',
                                  configured ? 'bg-status-ok' : 'bg-hairline',
                                )}
                                aria-hidden="true"
                              />
                            </span>
                            {p.capabilities.length > 1 && (
                              <span className="flex flex-wrap gap-1">
                                {p.capabilities.slice(0, 4).map((cap) => (
                                  <span
                                    key={cap}
                                    className="rounded border border-hairline/80 bg-canvas/70 px-1 py-0 text-[9px] font-normal text-ink-muted"
                                  >
                                    {CAPABILITY_SHORT_LABELS[cap]}
                                  </span>
                                ))}
                                {p.capabilities.length > 4 && (
                                  <span className="text-[9px] font-normal text-ink-muted">
                                    +{p.capabilities.length - 4}
                                  </span>
                                )}
                              </span>
                            )}
                          </button>
                        )
                      })}
                    </div>
                  </div>
                ))}
                {groupedProviders.length === 0 && (
                  <p className="px-2 py-4 text-center text-[11px] text-ink-muted">无匹配供应商</p>
                )}
              </div>
            </aside>

            <div
              role="tabpanel"
              id={`provider-panel-${selectedProvider.id}`}
              aria-labelledby={`provider-tab-${selectedProvider.id}`}
              tabIndex={0}
              className="min-w-0"
            >
              <ProviderEditor
                key={selectedProvider.id}
                provider={selectedProvider}
                override={config.provider_overrides?.[selectedProvider.id]}
                customCloudGateway={selectedCustomGateway}
                keyConfigured={Boolean(
                  selectedProvider.secret_key_id && keyStatusMap[selectedProvider.secret_key_id],
                )}
                modelDir={config.model_dir}
                modelSource={config.model_source}
                models={scopedModels}
                offlineLock={offlineLock}
                activeDownloads={activeDownloads}
                downloadProgress={downloadProgress}
                downloadingAllModels={batchDownloadingModels}
                batchDownloadProgress={batchDownloadProgress}
                connectionTestResult={testResults[selectedProvider.id] ?? null}
                testingConnection={testingProviderId === selectedProvider.id}
                mineruHealth={mineruHealth}
                mineruBusy={mineruBusy}
                onMineruAction={handleMineruAction}
                onDeleteCustomCloudGateway={handleDeleteCustomCloudGateway}
                onOpenModelDir={handleOpenModelDir}
                onRevealModelInFinder={handleRevealModelInFinder}
                onModelSourceChange={(src) => void handleModelSourceChange(src)}
                onSaveKey={handleSaveKey}
                onDeleteKey={handleDeleteKey}
                onSaveConfig={handleSaveProviderConfig}
                onDownloadModel={handleDownloadModel}
                onDownloadAllModels={handleDownloadModelBatch}
                onRedownloadModel={handleRedownloadModel}
                onDeleteModel={handleDeleteModel}
                deletingModels={deletingModels}
                onAfterModelBatchDownload={async (modelId) => {
                  if (isMineruModelId(modelId)) {
                    await handleRestartMineruAfterDownload()
                  }
                }}
                onCancelDownload={handleCancelDownload}
                onCancelModelBatchDownload={handleCancelModelBatchDownload}
                onTestConnection={handleTestConnection}
              />
            </div>
          </div>
        </TabsPanel>

        {/* Tab 3: 8-Row Capability Routing Matrix (Purpose-Grouped with Local/Cloud Color Coding) */}
        <TabsPanel value="routing" className="space-y-3">
          <section className="overflow-hidden rounded-lg border border-hairline bg-surface">
            <div className="flex flex-wrap items-center justify-between gap-2 border-b border-hairline px-3.5 py-2.5">
              <div className="flex items-center gap-2">
                <h2 className="text-xs font-semibold text-ink">{SERVICE_HUB_COPY.routingTitle}</h2>
                <span className="inline-flex items-center gap-1 rounded-full border border-local-border bg-local-bg px-2 py-0.5 text-[10px] font-medium text-local-text">
                  本地
                </span>
                <span className="inline-flex items-center gap-1 rounded-full border border-cloud-border bg-cloud-bg px-2 py-0.5 text-[10px] font-medium text-cloud-text">
                  云端
                </span>
              </div>
              <span className="text-[11px] text-ink-muted">修改立即生效并自动切换至自定义组合</span>
            </div>

            <div className="divide-y divide-hairline">
              {PURPOSE_GROUP_META.map((purposeGroup) => {
                const groupRoutes = purposeGroup.capabilities
                  .map((cap) => config.routes.find((r) => r.capability === cap))
                  .filter((r): r is CapabilityRoute => Boolean(r))
                if (groupRoutes.length === 0) return null
                return (
                  <div key={purposeGroup.id} data-testid={`routing-purpose-${purposeGroup.id}`}>
                    <div className="bg-canvas/40 px-3.5 py-1.5 text-[11px] font-semibold text-ink-secondary">
                      {purposeGroup.label}
                    </div>
                    <div className="divide-y divide-hairline/70">
                      {groupRoutes.map((r) => {
                        const meta = CAPABILITY_META[r.capability]
                        const eligibleProviders = providers
                          .filter(
                            (p) =>
                              (r.target === 'local' || r.target === 'cloud') &&
                              p.kind === r.target &&
                              p.capabilities.includes(r.capability),
                          )
                          .sort(compareProviderNames)
                        const activeProvider = r.provider_id
                          ? providerById.get(r.provider_id)
                          : undefined
                        const routeModelOptions = activeProvider
                          ? filterModelsForCapability(activeProvider.default_models, r.capability)
                          : []
                        const allowCustomModel = activeProvider
                          ? !FIXED_MODEL_PROVIDER_IDS.has(activeProvider.id)
                          : true

                        const hasLocal = providers.some(
                          (p) => p.kind === 'local' && p.capabilities.includes(r.capability),
                        )
                        const hasCloud = providers.some(
                          (p) => p.kind === 'cloud' && p.capabilities.includes(r.capability),
                        )
                        const canFollowChat =
                          r.capability !== 'ocr' &&
                          r.capability !== 'chat' &&
                          r.capability !== 'dictionary'
                        const cloudDisabled = offlineLock && r.target !== 'cloud'

                        const targetOptions: Array<{
                          value: RouteTargetKind
                          label: string
                          disabled?: boolean
                        }> = []
                        if (hasLocal || r.target === 'local') {
                          targetOptions.push({ value: 'local', label: '本地' })
                        }
                        if (hasCloud || r.target === 'cloud') {
                          targetOptions.push({
                            value: 'cloud',
                            label: '云端',
                            disabled: cloudDisabled,
                          })
                        }
                        if (canFollowChat || r.target === 'follow_chat') {
                          targetOptions.push({
                            value: 'follow_chat',
                            label: SERVICE_HUB_COPY.followChat,
                          })
                        }
                        targetOptions.push({ value: 'disabled', label: SERVICE_HUB_COPY.disabled })

                        const rowAccentClass =
                          r.target === 'local'
                            ? 'border-l-2 border-l-local-text'
                            : r.target === 'cloud'
                              ? 'border-l-2 border-l-cloud-text'
                              : 'border-l-2 border-l-transparent'

                        return (
                          <div
                            key={r.capability}
                            className={cn(
                              'grid items-center gap-2 px-3.5 py-2 md:grid-cols-[minmax(156px,1.15fr)_136px_minmax(156px,1.05fr)_minmax(144px,1fr)_76px]',
                              rowAccentClass,
                            )}
                            data-testid={`route-row-${r.capability}`}
                          >
                            <div className="min-w-0 space-y-0.5">
                              <div className="flex items-center gap-1.5 text-xs font-medium text-ink">
                                <span>{meta.label}</span>
                                {r.target === 'local' && (
                                  <span
                                    data-testid={`route-kind-badge-${r.capability}`}
                                    className="rounded border border-local-border bg-local-bg px-1 py-0 text-[10px] font-medium text-local-text"
                                  >
                                    本地
                                  </span>
                                )}
                                {r.target === 'cloud' && (
                                  <span
                                    data-testid={`route-kind-badge-${r.capability}`}
                                    className="rounded border border-cloud-border bg-cloud-bg px-1 py-0 text-[10px] font-medium text-cloud-text"
                                  >
                                    云端
                                  </span>
                                )}
                              </div>
                              <div className="text-[11px] text-ink-muted">{meta.note}</div>
                            </div>

                            <div className="flex min-w-0 items-center gap-1">
                              <Select
                                ariaLabel={`${meta.label}运行位置`}
                                size="sm"
                                className="min-w-0 flex-1"
                                value={r.target}
                                options={targetOptions}
                                onValueChange={(next) => handleTargetChange(r.capability, next)}
                              />
                              {offlineLock && hasCloud && (
                                <InfoHint
                                  content="严格离线锁已开启，禁止切换云端路由"
                                  ariaLabel={`${meta.label}云端路由受限说明`}
                                  testId={`route-offline-hint-${r.capability}`}
                                />
                              )}
                            </div>

                            <div className="min-w-0">
                              {r.target === 'follow_chat' ? (
                                <Badge tone="neutral">{SERVICE_HUB_COPY.followChat}</Badge>
                              ) : r.target === 'disabled' ? (
                                <Badge tone="neutral">{SERVICE_HUB_COPY.disabled}</Badge>
                              ) : (
                                <Select
                                  ariaLabel={`${meta.label}供应商`}
                                  size="sm"
                                  value={r.provider_id ?? ''}
                                  className="w-full"
                                  options={
                                    eligibleProviders.length === 0
                                      ? [{ value: '', label: '无匹配供应商', disabled: true }]
                                      : eligibleProviders.map((p) => ({
                                          value: p.id,
                                          label: p.name,
                                        }))
                                  }
                                  onValueChange={(pid) => {
                                    const matched = providers.find((p) => p.id === pid)
                                    const overrideDefaultModel =
                                      pid === 'custom_local' || isCustomCloudGatewayId(pid)
                                        ? configRef.current.provider_overrides?.[pid]?.default_model?.trim() ||
                                          null
                                        : null
                                    handleUpdateRoute(r.capability, {
                                      provider_id: pid || null,
                                      model_id:
                                        overrideDefaultModel ??
                                        pickDefaultModelForCapability(matched, r.capability),
                                    })
                                  }}
                                />
                              )}
                            </div>

                            <div className="min-w-0">
                              {r.enabled && activeProvider && activeProvider.id !== 'mdx_local' ? (
                                <ModelCombobox
                                  ariaLabel={`${meta.label}模型`}
                                  size="sm"
                                  className="w-full"
                                  value={r.model_id ?? ''}
                                  options={routeModelOptions}
                                  allowCustom={allowCustomModel}
                                  placeholder={allowCustomModel ? '输入或选择模型 ID' : '选择模型'}
                                  inputTestId={`route-model-input-${r.capability}`}
                                  triggerTestId={`route-model-trigger-${r.capability}`}
                                  onValueChange={(nextModelId) => {
                                    const trimmed = nextModelId.trim()
                                    if ((r.model_id ?? '') !== trimmed) {
                                      handleUpdateRoute(r.capability, {
                                        model_id: trimmed || null,
                                      })
                                    }
                                  }}
                                />
                              ) : (
                                <span className="text-[11px] text-ink-muted">—</span>
                              )}
                            </div>

                            <div className="flex justify-end">
                              {activeProvider && (
                                <Button
                                  size="sm"
                                  variant="ghost"
                                  onClick={() => {
                                    setPurposeFilter('all')
                                    setSelectedProviderId(activeProvider.id)
                                    setActiveTab('providers')
                                  }}
                                >
                                  去配置
                                  <ArrowRight className="h-3 w-3" aria-hidden="true" />
                                </Button>
                              )}
                            </div>
                          </div>
                        )
                      })}
                    </div>
                  </div>
                )
              })}
            </div>
          </section>
        </TabsPanel>

        {/* Tab 4: Reader Typography, Active OCR Engine Config & Global Guardrails */}
        <TabsPanel value="typography" className="space-y-3">
          <section className="rounded-lg border border-hairline bg-surface p-3.5 space-y-3">
            <h2 className="text-sm font-semibold text-ink">阅读与排版</h2>
            <div className="grid items-start gap-3 sm:grid-cols-2 lg:grid-cols-3">
              <div className="space-y-1.5 text-xs">
                <span className="flex h-5 items-center text-ink-secondary">默认字体</span>
                <div className="flex h-8 items-center">
                  <SegmentedControl
                    value={typography.font_family}
                    onValueChange={(font_family) => handleTypographyPatch({ font_family })}
                    ariaLabel="默认字体"
                    size="sm"
                    options={(['sans', 'serif'] as const).map((f) => ({
                      value: f,
                      label: FONT_LABELS[f],
                    }))}
                  />
                </div>
              </div>

              <div className="space-y-1.5 text-xs">
                <span className="flex h-5 items-center text-ink-secondary">默认视图</span>
                <Select
                  ariaLabel="默认阅读视图"
                  value={typography.view_mode}
                  className="w-full"
                  options={(['original', 'split', 'pip', 'reflow'] as ViewMode[]).map((m) => ({
                    value: m,
                    label: VIEW_MODE_LABELS[m],
                  }))}
                  onValueChange={(view_mode) => handleTypographyPatch({ view_mode })}
                />
              </div>

              {(
                [
                  { key: 'font_size_px', label: '字号', min: 13, max: 22, step: 1, display: `${typography.font_size_px} px` },
                  { key: 'line_height', label: '行高', min: 1.4, max: 2.1, step: 0.05, display: typography.line_height.toFixed(2) },
                  { key: 'measure_ch', label: '栏宽', min: 52, max: 88, step: 2, display: `${typography.measure_ch} ch` },
                  { key: 'preload_pages', label: '预载页数', min: 0, max: 5, step: 1, display: `前后 ${typography.preload_pages} 页` },
                ] as const
              ).map((s) => (
                <div key={s.key} className="space-y-1.5 text-xs">
                  <label
                    htmlFor={`typo-${s.key}`}
                    className="flex h-5 items-center justify-between text-ink-secondary tabular-nums"
                  >
                    <span>{s.label}</span>
                    <span>{s.display}</span>
                  </label>
                  <div className="flex h-8 items-center">
                    <input
                      id={`typo-${s.key}`}
                      type="range"
                      min={s.min}
                      max={s.max}
                      step={s.step}
                      value={typography[s.key]}
                      onChange={(e) => handleTypographyPatch({ [s.key]: Number(e.target.value) })}
                      className="w-full"
                    />
                  </div>
                </div>
              ))}
            </div>

            <div className="flex items-center justify-between border-t border-hairline pt-3 text-xs">
              <div>
                <p className="font-medium text-ink">原版暗色反相</p>
                <p className="text-[11px] text-ink-muted">仅反相原版 PDF 页面底色，不影响应用外观主题。</p>
              </div>
              <Switch
                aria-label="原版暗色反相"
                checked={typography.original_dark_invert}
                onCheckedChange={(checked) =>
                  handleTypographyPatch({ original_dark_invert: checked })
                }
              />
            </div>
          </section>

          {/* Card 1: Engine-scoped OCR configuration (dynamically adapted to active OcrEngineDescriptor) */}
          <section
            data-testid="active-ocr-engine-config"
            className="rounded-lg border border-hairline bg-surface p-3.5 space-y-3"
          >
            <div className="flex flex-wrap items-start justify-between gap-2">
              <div className="space-y-1">
                <div className="flex flex-wrap items-center gap-2">
                  <h2 className="text-sm font-semibold text-ink">当前解析引擎配置</h2>
                  {isOcrDisabled || !activeOcrDescriptor ? (
                    <Badge tone="neutral" data-testid="active-ocr-engine-badge">
                      {SERVICE_HUB_COPY.disabled}
                    </Badge>
                  ) : (
                    <Badge
                      tone={activeOcrDescriptor.manages_local_process ? 'ok' : 'amber'}
                      data-testid="active-ocr-engine-badge"
                    >
                      {activeOcrDescriptor.display_name}
                    </Badge>
                  )}
                </div>
                {!isOcrDisabled && activeOcrDescriptor && (
                  <p className="text-[11px] text-ink-muted">{activeOcrDescriptor.runtime_summary}</p>
                )}
              </div>
              <Button
                type="button"
                size="sm"
                variant="ghost"
                data-testid="switch-ocr-engine-btn"
                onClick={() => setActiveTab('routing')}
              >
                {isOcrDisabled ? '去能力路由启用' : '切换引擎'}
                <ArrowRight className="h-3 w-3" aria-hidden="true" />
              </Button>
            </div>

            {isOcrDisabled || !activeOcrDescriptor ? (
              <p
                data-testid="active-ocr-engine-disabled"
                className="rounded-md border border-hairline bg-canvas/50 px-3 py-2.5 text-xs text-ink-secondary"
              >
                当前已关闭 OCR 解析路由，请在能力路由中启用本地或云端解析引擎。
              </p>
            ) : hasEngineSpecificParseControls ? (
              <>
                <div className="grid items-start gap-4 sm:grid-cols-2 lg:grid-cols-3">
                  {activeOcrDescriptor.supports_parse_tier &&
                    activeOcrDescriptor.parse_profiles.length > 0 && (
                      <div className="space-y-1.5 text-xs">
                        <span className="flex h-5 items-center text-ink-secondary">默认解析档位</span>
                        <Select
                          ariaLabel="默认解析档位"
                          testId="default-parse-tier-select"
                          value={normalizedActiveParseTier}
                          className="w-full"
                          options={activeOcrDescriptor.parse_profiles.map((profile) => ({
                            value: profile.tier,
                            label: profile.label,
                          }))}
                          onValueChange={(nextTier) => {
                            const nextConfig = isMineruOcrActive
                              ? withSyncedParseTier(configRef.current, nextTier)
                              : { ...configRef.current, default_parse_tier: nextTier }
                            void persistConfig(nextConfig)
                          }}
                        />
                        <p className="text-[11px] text-ink-muted">
                          {activeOcrDescriptor.parse_profiles.find(
                            (p) => p.tier === normalizedActiveParseTier,
                          )?.description ?? ''}
                        </p>
                      </div>
                    )}

                  {activeOcrDescriptor.supports_parse_mode &&
                    activeOcrDescriptor.supported_parse_modes.length > 0 && (
                      <div className="space-y-1.5 text-xs">
                        <span className="flex h-5 items-center text-ink-secondary">默认解析模式</span>
                        <Select
                          ariaLabel="默认解析模式"
                          testId="default-parse-mode-select"
                          value={
                            activeOcrDescriptor.supported_parse_modes.includes(
                              config.default_parse_mode,
                            )
                              ? config.default_parse_mode
                              : activeOcrDescriptor.supported_parse_modes[0]
                          }
                          className="w-full"
                          options={activeOcrDescriptor.supported_parse_modes.map((m: ParseMode) => ({
                            value: m,
                            label: MODE_META[m].label,
                          }))}
                          onValueChange={(default_parse_mode) =>
                            void persistConfig({ ...configRef.current, default_parse_mode })
                          }
                        />
                        <p className="text-[11px] text-ink-muted">
                          {MODE_META[
                            activeOcrDescriptor.supported_parse_modes.includes(
                              config.default_parse_mode,
                            )
                              ? config.default_parse_mode
                              : activeOcrDescriptor.supported_parse_modes[0]
                          ].note}
                        </p>
                      </div>
                    )}

                  {activeOcrDescriptor.allowed_dpi_values.length > 0 && (
                    <div className="space-y-1.5 text-xs">
                      <span className="flex h-5 items-center text-ink-secondary">渲染 DPI</span>
                      <Select
                        ariaLabel="解析引擎渲染 DPI"
                        testId="engine-dpi-select"
                        value={String(normalizedActiveDpi)}
                        className="w-full"
                        options={activeOcrDescriptor.allowed_dpi_values.map((dpi) => ({
                          value: String(dpi),
                          label: `${dpi} DPI`,
                        }))}
                        onValueChange={(nextDpi) => {
                          const parsed = Number.parseInt(nextDpi, 10)
                          if (Number.isFinite(parsed)) {
                            updateBudgetField('pdf_render_dpi', parsed)
                          }
                        }}
                      />
                      <p className="text-[11px] text-ink-muted">
                        当前引擎仅支持 {activeOcrDescriptor.allowed_dpi_values.join(' / ')} DPI。
                      </p>
                    </div>
                  )}
                </div>

                {activeOcrDescriptor.supports_image_analysis && (
                  <div className="flex items-center justify-between gap-3 border-t border-hairline pt-3 text-xs">
                    <div>
                      <p className="font-medium text-ink">图表语义分析</p>
                      <p className="text-[11px] text-ink-muted">
                        仅 MinerU 本地生效：解析时提取图表标题与描述，增加少量 VLM 耗时。
                      </p>
                    </div>
                    <Switch
                      aria-label="图表语义分析"
                      checked={config.image_analysis_enabled}
                      onCheckedChange={(v) =>
                        void persistConfig({ ...configRef.current, image_analysis_enabled: v })
                      }
                    />
                  </div>
                )}
              </>
            ) : (
              <p
                data-testid="active-ocr-engine-no-knobs"
                className="rounded-md border border-hairline bg-canvas/50 px-3 py-2.5 text-xs text-ink-secondary"
              >
                当前引擎由能力路由中的供应商与模型 ID 直接控制，无需额外设置解析档位或解析模式。
              </p>
            )}
          </section>

          {/* Card 2: Model-independent translation & global guardrails */}
          <section
            data-testid="global-guardrails-config"
            className="rounded-lg border border-hairline bg-surface p-3.5 space-y-3"
          >
            <div className="space-y-1">
              <h2 className="text-sm font-semibold text-ink">翻译与全局护栏</h2>
              <p className="text-[11px] text-ink-muted">
                以下选项与当前所选 OCR / 问答 / 翻译模型无关，对全应用统一生效。
              </p>
            </div>
            <div className="grid items-start gap-4 sm:grid-cols-2">
              <div className="space-y-1.5 text-xs">
                <span className="flex h-5 items-center text-ink-secondary">
                  {SERVICE_HUB_COPY.translationTargetLangLabel}
                </span>
                <Select
                  ariaLabel={SERVICE_HUB_COPY.translationTargetLangLabel}
                  testId="translation-target-lang-select"
                  value={config.translation_target_lang ?? 'auto'}
                  className="w-full"
                  options={TRANSLATION_TARGET_LANGS.map((lang) => ({
                    value: lang.code,
                    label: lang.label,
                  }))}
                  onValueChange={(translation_target_lang) =>
                    void persistConfig({ ...configRef.current, translation_target_lang })
                  }
                />
                <p className="text-[11px] text-ink-muted">
                  {SERVICE_HUB_COPY.translationTargetLangHint}
                </p>
              </div>

              <div className="space-y-1.5 text-xs">
                <span className="flex h-5 items-center text-ink-secondary">失败回退策略</span>
                <Select
                  ariaLabel="失败回退策略"
                  value={config.fallback_policy}
                  className="w-full"
                  options={[
                    { value: 'never_escalate_to_cloud' as FallbackPolicy, label: '永不自动上云' },
                    { value: 'ask_before_cloud' as FallbackPolicy, label: '上云前先询问' },
                  ]}
                  onValueChange={(fallback_policy) =>
                    void persistConfig({ ...configRef.current, fallback_policy })
                  }
                />
                <p className="text-[11px] text-ink-muted">
                  本地引擎不可用时是否允许询问切换云端，严格离线锁开启时始终拦截云端请求。
                </p>
              </div>
            </div>

            <div className="divide-y divide-hairline border-t border-hairline">
              {[
                {
                  label: '引用编号硬校验',
                  note: '伴读回答中自动过滤不存在的 [n] 编号。',
                  checked: config.citation_validation_enabled,
                  onChange: (v: boolean) =>
                    void persistConfig({ ...configRef.current, citation_validation_enabled: v }),
                },
                {
                  label: '翻译 LaTeX 公式保护',
                  note: '翻译前将公式替换为占位符，损坏时回退原文。',
                  checked: config.latex_shield_enabled,
                  onChange: (v: boolean) =>
                    void persistConfig({ ...configRef.current, latex_shield_enabled: v }),
                },
              ].map((item) => (
                <div key={item.label} className="flex items-center justify-between gap-3 py-3 text-xs">
                  <div>
                    <p className="font-medium text-ink">{item.label}</p>
                    <p className="text-[11px] text-ink-muted">{item.note}</p>
                  </div>
                  <Switch
                    aria-label={item.label}
                    checked={item.checked}
                    onCheckedChange={item.onChange}
                  />
                </div>
              ))}
            </div>
          </section>
        </TabsPanel>

        {/* Tab 5: Advanced Tuning & System Tools */}
        <TabsPanel value="advanced" className="space-y-3">
          <details className="rounded-lg border border-hairline bg-surface p-3.5" open>
            <summary className="flex cursor-pointer items-center gap-2 text-xs font-semibold text-ink select-none">
              <SlidersHorizontal className="h-3.5 w-3.5 text-accent-blue" aria-hidden="true" />
              <span>
                本地内存与引擎性能调参（{memoryReport?.device_profile ?? config.memory_budget.device_profile}）
              </span>
            </summary>

            <div className="mt-4 space-y-5">
              {/* Global local-model memory & rendering controls */}
              <div className="space-y-2.5" data-testid="global-memory-tuning">
                <div className="flex flex-wrap items-center gap-2">
                  <h3 className="text-xs font-semibold text-ink">通用本地内存与渲染</h3>
                  <Badge tone="neutral">全局本地模型适用</Badge>
                </div>
                <div className="grid items-start gap-4 sm:grid-cols-2 lg:grid-cols-3 text-xs">
                  {GLOBAL_LOCAL_MEMORY_FIELDS.map((f) => {
                    const draftValue =
                      f.key in budgetDrafts
                        ? (budgetDrafts[f.key] ?? '')
                        : String(config.memory_budget[f.key])
                    return (
                      <div key={f.key} className="space-y-1.5">
                        <label
                          htmlFor={`budget-${f.key}`}
                          className="flex h-5 items-center text-ink-secondary"
                        >
                          {f.label}
                        </label>
                        <input
                          id={`budget-${f.key}`}
                          type="number"
                          min={f.min}
                          max={f.max}
                          value={draftValue}
                          onChange={(e) =>
                            setBudgetDrafts((prev) => ({ ...prev, [f.key]: e.target.value }))
                          }
                          onBlur={(e) => {
                            const clamped = clampBudgetInt(
                              e.target.value,
                              f.min,
                              f.max,
                              f.fallback,
                            )
                            setBudgetDrafts((prev) => {
                              const next = { ...prev }
                              delete next[f.key]
                              return next
                            })
                            if (clamped !== config.memory_budget[f.key]) {
                              updateBudgetField(f.key, clamped)
                            }
                          }}
                          onKeyDown={(e) => {
                            if (e.key === 'Enter') {
                              if (e.nativeEvent.isComposing || e.keyCode === 229) return
                              e.currentTarget.blur()
                            }
                          }}
                          className="h-8 w-full rounded-md border border-hairline bg-canvas px-2.5 font-mono text-ink focus:border-accent-blue focus:outline-none"
                        />
                      </div>
                    )
                  })}
                </div>
              </div>

              {/* MinerU-specific engine tuning */}
              <div
                className="space-y-2.5 border-t border-hairline pt-4"
                data-testid="mineru-scoped-tuning"
              >
                <div className="flex flex-wrap items-center gap-2">
                  <h3 className="text-xs font-semibold text-ink">MinerU 专属引擎调参</h3>
                  <Badge tone={isMineruOcrActive ? 'ok' : 'neutral'}>
                    {isMineruOcrActive ? '当前生效' : '仅本地 MinerU 生效'}
                  </Badge>
                </div>
                <div className="grid items-start gap-4 sm:grid-cols-2 lg:grid-cols-3 text-xs">
                  {MINERU_TUNING_FIELDS.map((f) => {
                    const draftValue =
                      f.key in budgetDrafts
                        ? (budgetDrafts[f.key] ?? '')
                        : String(config.memory_budget[f.key])
                    return (
                      <div key={f.key} className="space-y-1.5">
                        <label
                          htmlFor={`budget-${f.key}`}
                          className="flex h-5 items-center text-ink-secondary"
                        >
                          {f.label}
                        </label>
                        <input
                          id={`budget-${f.key}`}
                          type="number"
                          min={f.min}
                          max={f.max}
                          value={draftValue}
                          onChange={(e) =>
                            setBudgetDrafts((prev) => ({ ...prev, [f.key]: e.target.value }))
                          }
                          onBlur={(e) => {
                            const clamped = clampBudgetInt(
                              e.target.value,
                              f.min,
                              f.max,
                              f.fallback,
                            )
                            setBudgetDrafts((prev) => {
                              const next = { ...prev }
                              delete next[f.key]
                              return next
                            })
                            if (clamped !== config.memory_budget[f.key]) {
                              updateBudgetField(f.key, clamped)
                            }
                          }}
                          onKeyDown={(e) => {
                            if (e.key === 'Enter') {
                              if (e.nativeEvent.isComposing || e.keyCode === 229) return
                              e.currentTarget.blur()
                            }
                          }}
                          className="h-8 w-full rounded-md border border-hairline bg-canvas px-2.5 font-mono text-ink focus:border-accent-blue focus:outline-none"
                        />
                      </div>
                    )
                  })}
                  <div className="space-y-1.5">
                    <span className="flex h-5 items-center text-ink-secondary">
                      低分扫描页自动超分
                    </span>
                    <div className="flex h-8 items-center justify-between rounded-md border border-hairline bg-canvas/50 px-2.5">
                      <span className="text-[11px] text-ink-muted">
                        {config.memory_budget.auto_upscale ? '已开启' : '已关闭'}
                      </span>
                      <Switch
                        aria-label="低分扫描页自动超分"
                        checked={config.memory_budget.auto_upscale}
                        onCheckedChange={(v) => updateBudgetField('auto_upscale', v)}
                      />
                    </div>
                  </div>
                </div>
              </div>
            </div>
          </details>

          <SystemToolsSection
            onNotice={notify}
            safeLimitMb={safeMb}
            onRestored={onLibraryRestored}
          />
        </TabsPanel>
      </Tabs>
    </div>
  )
}

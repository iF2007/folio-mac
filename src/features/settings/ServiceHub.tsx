import { ArrowRight, Check, Cpu, Pause, Play, Plus, RefreshCw, Search, SlidersHorizontal, X } from 'lucide-react'
import { useEffect, useMemo, useRef, useState } from 'react'
import { toast } from 'sonner'
import { ModelSourceSelector, PypiMirrorSelector } from '@/components/NetworkSourceControls'
import { ProxySettingsCard } from '@/components/ProxySettingsCard'
import { RouteTargetBadge, RouteTargetSelect, routeStripe } from '@/components/RouteTargetSelect'
import { StatusBadge, StatusDot, type ProviderDotState } from '@/components/ui/badge'
import { Button } from '@/components/ui/button'
import { ModelCombobox } from '@/components/ui/combobox'
import { InfoHint } from '@/components/ui/info-hint'
import { Input } from '@/components/ui/input'
import { ProgressBar } from '@/components/ui/progress-bar'
import { LabeledSelect, SectionCard, SettingSwitchRow } from '@/components/ui/section'
import { SegmentedControl } from '@/components/ui/segmented-control'
import { Select } from '@/components/ui/select'
import { Switch } from '@/components/ui/switch'
import { Tabs, TabsList, TabsPanel, TabsTab } from '@/components/ui/tabs'
import { Tooltip } from '@/components/ui/tooltip'
import { FontFamilySelect, TypographySliders } from '@/components/ui/typography-controls'
import { MODEL_SOURCE_META, TRANSLATION_TARGET_LANGS, type ServiceHubTab } from '@/lib/copy'
import { formatModelBytes } from '@/lib/format'
import { getMessages, useI18n, type Locale } from '@/lib/i18n'
import { localizeModelEntry, localizeOcrDescriptor, localizeProviderName } from '@/lib/i18n/catalog'
import {
  applyPresetToConfig, bindTauriEvent, compareProviderNames, CUSTOM_CLOUD_ID_PREFIX, DEFAULT_TYPOGRAPHY,
  effectiveCustomCloudSecretKeyId, ipc, ipcErrorMessage, isCustomCloudGatewayId, isMineruModelId,
  isTauriRuntime, listenModelDownloadProgress, migrateLegacyModelId, normalizeParseTier,
  OVIS_OCR3_MODEL_HUB_ID, OVIS_OCR3_PROVIDER_ID, PROXY_PASSWORD_SECRET_ID, TEXTIN_APP_ID_SECRET_ID, resolveProvidersWithCustomGateways,
  restartMineruIfRunning, runWithErrorToast, withSyncedParseTier,
  type AppSettings, type CapabilityId, type CapabilityRoute, type CustomCloudGateway, type FallbackPolicy,
  type MemoryBudgetReport, type MinerUHealthStatus, type ModelCatalogStatus, type ModelSource,
  type OcrEngineDescriptor, type ParseMode, type PresetBundle, type PresetId, type ProviderOverride,
  type ProviderProfile, type ProviderProtocol, type ProxyConfig, type PurposeGroup, type PypiMirror, type SaveSettings,
  type ReaderTypography, type RouteTargetKind, type ServiceHubConfig, type UpdateCheckResult,
  type UpdatePreferences, type UpdateProgressEvent, type ViewMode,
} from '@/lib/ipc'
import { FALLBACK_OCR_ENGINE_DESCRIPTORS, getOcrEngineDescriptor, mergeCustomCloudOcrDescriptors, normalizeDpiForEngine, normalizeTierForEngine } from '@/lib/ocrEngines'
import { cn } from '@/lib/utils'
import { CustomCloudGatewayFields, type CustomCloudWireProtocol } from './CustomCloudGatewayFields'
import {
  buildRouteProviderPatch, buildRouteTargetOptions, buildRouteTargetPatch,
  computeDynamicMemoryMb, createDefaultAppSettings, DEFAULT_MODEL_DIR, DEFAULT_PROXY_CONFIG, FALLBACK_MODELS, FALLBACK_PRESETS,
  FALLBACK_PROVIDERS, filterModelsForCapability, filterModelsForProvider, isModelDownloading, mergeRouteUpdate,
  modelFileStatus, pickModelForCapability, providerRouteCapabilities, providerStatus, resolveProviderDotState,
} from './defaults'
import { ProviderEditor, ProviderStatusBadges, validateHttpBaseUrl, type ConnectionTestResult, type SaveProviderConfigPayload, type TestConnectionDraftOptions } from './ProviderEditor'
import { checkRouteReadiness, didRouteSelectionChange, startMineruFromToast } from './routeReadiness'
import { SystemToolsSection, type SystemToolsSectionProps } from './SystemToolsSection'
import { useModelBatchDownload } from './useModelBatchDownload'

export { filterModelsForCapability }
export const pickDefaultModelForCapability = (provider: ProviderProfile | undefined, capability: CapabilityId): string | null =>
  pickModelForCapability(provider, capability)
export const modelSourceHost = (source: ModelSource): string =>
  MODEL_SOURCE_META.find((s) => s.id === source)?.endpoint ?? 'huggingface.co'

const DEDICATED_OCR_IDS = new Set(['mineru_cloud', 'paddleocr_vl', 'textin', 'llamaparse', 'reducto', 'azure_doc_intel'])
const FIXED_MODEL_PROVIDER_IDS = new Set(['mineru_local', OVIS_OCR3_PROVIDER_ID, 'google_translate'])
const PURPOSE_CAP_SET: Record<PurposeGroup, ReadonlySet<CapabilityId>> = {
  ocr: new Set(['ocr']), llm: new Set(['chat', 'vision_qa', 'translation', 'postprocess']),
  semantic: new Set(['embedding', 'reranker']), dictionary: new Set(['dictionary']),
}

export interface ServiceHubProps extends Pick<SystemToolsSectionProps, 'updateErrorStage'> {
  offlineLock: boolean; initialTab?: ServiceHubTab; initialProviderId?: string; typography?: ReaderTypography
  ocrDescriptors?: ReadonlyArray<OcrEngineDescriptor>; appVersion?: string; updateInfo?: UpdateCheckResult | null
  updateProgress?: UpdateProgressEvent | null; updateChecking?: boolean; updateInstalling?: boolean; updateError?: string | null
  onCheckUpdate?: () => void | Promise<void>; onInstallUpdate?: (tag?: string) => void | Promise<void>
  onOpenReleasePage?: (url: string) => void | Promise<void>
  onOfflineLockChange: (locked: boolean) => void | Promise<void>; onOfflineLockSync?: (locked: boolean) => void
  onTypographyChange?: (next: ReaderTypography) => void
  onSettingsLoaded?: (settings: AppSettings) => void; onSettingsChange?: (settings: AppSettings) => void
  settings?: AppSettings | null; onSaveSettings?: SaveSettings
  onProvidersChanged?: (providers: ProviderProfile[], descriptors?: OcrEngineDescriptor[]) => void
  onSecretsChanged?: () => void; onLibraryRestored?: () => void
  onMineruHealthChange?: (health: MinerUHealthStatus | null) => void; onModelsChanged?: () => void
  setupNeeded?: boolean; onOpenSetup?: () => void
}

type SettingsCommitOptions = { errorFallback?: string; syncOfflineLock?: boolean; refreshBudget?: boolean; syncProviders?: boolean; onRollback?: () => void }

const clampBudgetInt = (raw: string, min: number, max: number, fallback: number): number => {
  const parsed = Number.parseInt(raw, 10)
  return Number.isFinite(parsed) ? Math.min(max, Math.max(min, parsed)) : fallback
}
const normalizeServiceHubConfig = (cfg: ServiceHubConfig): ServiceHubConfig => ({
  ...cfg, model_dir: cfg.model_dir?.trim() || DEFAULT_MODEL_DIR, pypi_mirror: cfg.pypi_mirror ?? 'aliyun',
  translation_target_lang: cfg.translation_target_lang ?? 'auto', default_parse_tier: normalizeParseTier(cfg.default_parse_tier),
  routes: cfg.routes.map((r) => (r.model_id ? { ...r, model_id: migrateLegacyModelId(r.model_id) } : r)),
})
const normalizeProxyConfig = (proxy?: ProxyConfig | null): ProxyConfig => ({
  mode: proxy?.mode ?? 'system', protocol: proxy?.protocol ?? 'http', host: proxy?.host ?? '',
  port: typeof proxy?.port === 'number' && proxy.port > 0 ? proxy.port : 7890, username: proxy?.username ?? null,
})

type BudgetNumericKey = 'processing_window_size' | 'max_concurrent_windows' | 'llama_parallel' | 'pdf_render_dpi' | 'vlm_idle_unload_secs'
interface BudgetFieldSpec { key: BudgetNumericKey; min: number; max: number; fallback: number }
const GLOBAL_MEMORY_FIELDS: ReadonlyArray<BudgetFieldSpec> = [
  { key: 'vlm_idle_unload_secs', min: 15, max: 600, fallback: 90 },
  { key: 'llama_parallel', min: 1, max: 8, fallback: 6 },
  { key: 'pdf_render_dpi', min: 72, max: 300, fallback: 168 },
]
const MINERU_TUNING_FIELDS: ReadonlyArray<BudgetFieldSpec> = [
  { key: 'processing_window_size', min: 4, max: 64, fallback: 8 },
  { key: 'max_concurrent_windows', min: 1, max: 2, fallback: 1 },
]
const MEMORY_POLL_ENABLED_KEY = 'folio-memory-poll-enabled'
const MEMORY_POLL_INTERVAL_KEY = 'folio-memory-poll-interval-ms'
const MEMORY_REFRESH_INTERVALS = [1000, 2000, 5000, 10000, 30000] as const
type MemoryRefreshIntervalMs = (typeof MEMORY_REFRESH_INTERVALS)[number]
const DEFAULT_MEMORY_POLL_INTERVAL_MS: MemoryRefreshIntervalMs = 2000
const MEMORY_REFRESH_OPTIONS = MEMORY_REFRESH_INTERVALS.map((ms) => ({ value: String(ms), label: `${ms / 1000}s` }))
const loadMemoryPollEnabled = (): boolean => {
  try { return window.localStorage.getItem(MEMORY_POLL_ENABLED_KEY) !== 'false' } catch { return true }
}
const loadMemoryPollInterval = (): MemoryRefreshIntervalMs => {
  try {
    const parsed = Number.parseInt(window.localStorage.getItem(MEMORY_POLL_INTERVAL_KEY) ?? '', 10)
    if ((MEMORY_REFRESH_INTERVALS as readonly number[]).includes(parsed)) return parsed as MemoryRefreshIntervalMs
  } catch { /* ignore */ }
  return DEFAULT_MEMORY_POLL_INTERVAL_MS
}
const PROVIDER_SIDEBAR_WIDTH_KEY = 'folio-provider-sidebar-width'
const DEFAULT_PROVIDER_SIDEBAR_WIDTH = 316
const MIN_PROVIDER_SIDEBAR_WIDTH = 240
const MAX_PROVIDER_SIDEBAR_WIDTH = 480
const clampProviderSidebarWidth = (w: number): number =>
  Math.min(MAX_PROVIDER_SIDEBAR_WIDTH, Math.max(MIN_PROVIDER_SIDEBAR_WIDTH, Math.round(w)))
const loadProviderSidebarWidth = (): number => {
  try {
    const parsed = Number.parseInt(window.localStorage.getItem(PROVIDER_SIDEBAR_WIDTH_KEY) ?? '', 10)
    if (Number.isFinite(parsed)) return clampProviderSidebarWidth(parsed)
  } catch { /* ignore */ }
  return DEFAULT_PROVIDER_SIDEBAR_WIDTH
}

function BudgetNumberField({ spec, label, value, draft, onDraftChange, onCommit }: {
  spec: BudgetFieldSpec; label: string; value: number; draft?: string
  onDraftChange: (key: BudgetNumericKey, raw: string | undefined) => void; onCommit: (key: BudgetNumericKey, next: number) => void
}) {
  return (
    <div className="space-y-1.5">
      <label htmlFor={`budget-${spec.key}`} className="flex h-5 items-center text-ink-secondary">{label}</label>
      <Input
        id={`budget-${spec.key}`} type="number" min={spec.min} max={spec.max} value={draft ?? String(value)}
        onChange={(e) => onDraftChange(spec.key, e.target.value)}
        onBlur={(e) => {
          const clamped = clampBudgetInt(e.target.value, spec.min, spec.max, spec.fallback)
          onDraftChange(spec.key, undefined)
          if (clamped !== value) onCommit(spec.key, clamped)
        }}
        onKeyDown={(e) => { if (e.key === 'Enter' && !e.nativeEvent.isComposing && e.keyCode !== 229) e.currentTarget.blur() }}
        className="bg-canvas font-mono"
      />
    </div>
  )
}

type PurposeFilter = 'all' | PurposeGroup
type SidebarGroupId = 'local_ocr' | 'local_llm' | 'local_dictionary' | 'local_filtered' | 'cn' | 'us' | 'ocr' | 'custom_cloud'
const localGroupFor = (p: ProviderProfile) => p.capabilities.includes('dictionary') && p.capabilities.length === 1 ? 'local_dictionary' : p.capabilities.includes('ocr') ? 'local_ocr' : 'local_llm'
const cloudGroupFor = (p: ProviderProfile) => isCustomCloudGatewayId(p.id) || p.region === 'custom' ? 'custom_cloud' : DEDICATED_OCR_IDS.has(p.id) ? 'ocr' : p.region === 'cn' ? 'cn' : 'us'

const PROVIDER_SORT_PRIORITY: Record<string, number> = {
  mineru_local: 0,
  ovis_ocr3: 1,
  mlx_vlm: 2,
}
const compareSidebarProviders = (a: ProviderProfile, b: ProviderProfile): number => {
  const pa = PROVIDER_SORT_PRIORITY[a.id] ?? 100
  const pb = PROVIDER_SORT_PRIORITY[b.id] ?? 100
  return pa !== pb ? pa - pb : compareProviderNames(a, b)
}

const SIDEBAR_LEGEND_ITEMS: ReadonlyArray<ProviderDotState> = ['running', 'enabled', 'ready', 'warning', 'missing', 'inactive']

const DOT_SORT_PRIORITY: Record<ProviderDotState, number> = {
  running: 0,
  working: 1,
  enabled: 2,
  warning: 3,
  blocked: 4,
  error: 5,
  ready: 6,
  partial: 7,
  missing: 8,
  inactive: 9,
}

function buildSidebarGroups(
  items: ReadonlyArray<ProviderProfile>,
  purpose: PurposeFilter,
  locale: Locale,
  statuses?: ReadonlyMap<string, ReturnType<typeof providerStatus>>,
) {
  const labels = getMessages(locale).serviceHub.sidebarGroups
  const sortItems = (list: ProviderProfile[]) =>
    list.sort((a, b) => {
      if (statuses) {
        const sa = statuses.get(a.id)
        const sb = statuses.get(b.id)
        const pa = sa ? DOT_SORT_PRIORITY[resolveProviderDotState(sa)] : 99
        const pb = sb ? DOT_SORT_PRIORITY[resolveProviderDotState(sb)] : 99
        if (pa !== pb) return pa - pb
      }
      return compareSidebarProviders(a, b)
    })
  const local = items.filter((p) => p.kind === 'local'), cloud = items.filter((p) => p.kind === 'cloud')
  const groups: Array<{ id: SidebarGroupId; label: string; kind: 'local' | 'cloud'; items: ProviderProfile[] }> = []
  if (purpose === 'all') {
    for (const id of ['local_ocr', 'local_llm', 'local_dictionary'] as const) {
      const bucket = sortItems(local.filter((p) => localGroupFor(p) === id))
      if (bucket.length) groups.push({ id, label: labels[id], kind: 'local', items: bucket })
    }
  } else if (local.length) groups.push({ id: 'local_filtered', label: labels.local_filtered, kind: 'local', items: sortItems([...local]) })
  for (const id of ['cn', 'us', 'ocr', 'custom_cloud'] as const) {
    const bucket = sortItems(cloud.filter((p) => cloudGroupFor(p) === id))
    if (bucket.length) groups.push({ id, label: labels[id], kind: 'cloud', items: bucket })
  }
  return groups
}

function generateCustomCloudId(name: string, existingIds: ReadonlySet<string>): string {
  const slug = name.toLowerCase().replace(/[^a-z0-9]+/g, '_').replace(/^_+|_+$/g, '').slice(0, 24) || `gw_${Date.now().toString(36)}`
  let candidate = `${CUSTOM_CLOUD_ID_PREFIX}${slug}`, suffix = 2
  while (existingIds.has(candidate)) { const tag = `_${suffix++}`; candidate = `${CUSTOM_CLOUD_ID_PREFIX}${slug.slice(0, 32 - tag.length)}${tag}` }
  return candidate
}

const DEFAULT_NEW_GW = { name: '', protocol: 'openai_compat' as CustomCloudWireProtocol, baseUrl: '', caps: ['chat', 'vision_qa', 'translation'] as CapabilityId[], models: '', notes: '' }
const disableRoute = (r: CapabilityRoute): CapabilityRoute => ({ ...r, enabled: false, target: 'disabled', provider_id: null, model_id: null })
const PANEL_SCROLL = 'folio-scroll min-h-0 flex-1 space-y-3 overflow-y-auto pb-6'

export function ServiceHub({
  offlineLock, initialTab = 'overview', initialProviderId = 'mineru_local', typography: typographyProp,
  ocrDescriptors: ocrDescriptorsProp, appVersion, updateInfo, updateProgress, updateChecking, updateInstalling, updateError, updateErrorStage,
  onCheckUpdate, onInstallUpdate, onOpenReleasePage, onOfflineLockChange, onOfflineLockSync,
  onTypographyChange, onSettingsLoaded, onSettingsChange, settings: settingsProp, onSaveSettings, onProvidersChanged, onSecretsChanged, onLibraryRestored,
  onMineruHealthChange, onModelsChanged, setupNeeded = false, onOpenSetup,
}: ServiceHubProps) {
  const { locale, t } = useI18n()
  const sh = t.serviceHub
  const desktopConnected = isTauriRuntime()
  const baseOcrDescriptors = ocrDescriptorsProp?.length ? ocrDescriptorsProp : FALLBACK_OCR_ENGINE_DESCRIPTORS
  const [activeTab, setActiveTab] = useState<ServiceHubTab>(initialTab)
  const [presets, setPresets] = useState<PresetBundle>(FALLBACK_PRESETS)
  const [providers, setProviders] = useState<ProviderProfile[]>(FALLBACK_PROVIDERS)
  const [config, setConfig] = useState<ServiceHubConfig>(() => settingsProp ? normalizeServiceHubConfig(settingsProp.service_hub) : { ...FALLBACK_PRESETS.hybrid_fast, offline_lock: offlineLock })
  const [proxyConfig, setProxyConfig] = useState<ProxyConfig>(() => ({ ...DEFAULT_PROXY_CONFIG }))
  const [proxySaving, setProxySaving] = useState(false)
  const [localSettings, setLocalSettings] = useState<AppSettings | null>(null)
  const appSettings = settingsProp ?? localSettings
  const [localTypography, setLocalTypography] = useState<ReaderTypography>(typographyProp ?? DEFAULT_TYPOGRAPHY)
  const [catalog, setModels] = useState<ModelCatalogStatus[] | null>(null)
  const models = catalog ?? FALLBACK_MODELS
  const [keyStatusMap, setKeyStatusMap] = useState<Partial<Record<string, boolean>>>({})
  const [memoryReport, setMemoryReport] = useState<MemoryBudgetReport | null>(null)
  const [memoryPollEnabled, setMemoryPollEnabled] = useState<boolean>(loadMemoryPollEnabled)
  const [memoryPollIntervalMs, setMemoryPollIntervalMs] = useState<MemoryRefreshIntervalMs>(loadMemoryPollInterval)
  const [memoryRefreshing, setMemoryRefreshing] = useState(false)
  const [manualRefreshTick, setManualRefreshTick] = useState(0)
  const lastHealthCheckAtRef = useRef(0)
  const prevPollTriggerRef = useRef<{ activeTab: ServiceHubTab; budgetRevision: number; manualRefreshTick: number } | null>(null)
  const [mineruHealth, setMineruHealth] = useState<MinerUHealthStatus | null>(null)
  const [mineruBusy, setMineruBusy] = useState(false)
  const [mineruBusyAction, setMineruBusyAction] = useState<'check' | 'start' | 'stop' | null>(null)
  const mineruOperation = useRef({ pending: false })
  const routeCheckTokensRef = useRef<Partial<Record<CapabilityId, number>>>({})
  const runtimePoll = useRef<Promise<unknown> | null>(null)
  const [budgetRevision, setBudgetRevision] = useState(0)
  const [selectedProviderId, setSelectedProviderId] = useState(initialProviderId)
  const [purposeFilter, setPurposeFilter] = useState<PurposeFilter>('all')
  const [providerQuery, setProviderQuery] = useState('')
  const [providerSidebarWidth, setProviderSidebarWidth] = useState<number>(loadProviderSidebarWidth)
  const [resizingProviderSidebar, setResizingProviderSidebar] = useState(false)
  const providerSidebarWidthRef = useRef(providerSidebarWidth)
  providerSidebarWidthRef.current = providerSidebarWidth
  const providerDragCleanupRef = useRef<(() => void) | null>(null)
  const [addingCloudGateway, setAddingCloudGateway] = useState(false)
  const [newGw, setNewGw] = useState(DEFAULT_NEW_GW)
  const [newGwError, setNewGwError] = useState<string | null>(null)
  const [deletingModels, setDeletingModels] = useState<Record<string, boolean>>({})
  const [testResults, setTestResults] = useState<Record<string, ConnectionTestResult>>({})
  const [testingProviderId, setTestingProviderId] = useState<string | null>(null)
  const [loadError, setLoadError] = useState<string | null>(null)
  const [budgetDrafts, setBudgetDrafts] = useState<Partial<Record<BudgetNumericKey, string>>>({})
  const [saveBadge, setSaveBadge] = useState<'idle' | 'saving' | 'saved'>('idle')
  const saveBadgeTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null)
  useEffect(() => () => {
    if (saveBadgeTimerRef.current) clearTimeout(saveBadgeTimerRef.current)
    providerDragCleanupRef.current?.()
    mineruOperation.current = { pending: false }
  }, [])

  const applyProviderSidebarWidth = (next: number) => {
    const clamped = clampProviderSidebarWidth(next)
    setProviderSidebarWidth(clamped)
    try { window.localStorage.setItem(PROVIDER_SIDEBAR_WIDTH_KEY, String(clamped)) } catch { /* ignore */ }
  }
  const handleProviderResizeStart = (e: React.PointerEvent<HTMLDivElement>) => {
    e.preventDefault()
    providerDragCleanupRef.current?.()
    const startX = e.clientX
    const startWidth = providerSidebarWidthRef.current
    setResizingProviderSidebar(true)
    const onMove = (ev: PointerEvent) => {
      applyProviderSidebarWidth(startWidth + (ev.clientX - startX))
    }
    const cleanup = () => {
      setResizingProviderSidebar(false)
      window.removeEventListener('pointermove', onMove)
      window.removeEventListener('pointerup', cleanup)
      window.removeEventListener('pointercancel', cleanup)
      providerDragCleanupRef.current = null
    }
    window.addEventListener('pointermove', onMove)
    window.addEventListener('pointerup', cleanup)
    window.addEventListener('pointercancel', cleanup)
    providerDragCleanupRef.current = cleanup
  }
  const handleProviderResizeKeyDown = (e: React.KeyboardEvent<HTMLDivElement>) => {
    if (e.key === 'ArrowLeft') { e.preventDefault(); applyProviderSidebarWidth(providerSidebarWidthRef.current - 16) }
    else if (e.key === 'ArrowRight') { e.preventDefault(); applyProviderSidebarWidth(providerSidebarWidthRef.current + 16) }
    else if (e.key === 'Home') { e.preventDefault(); applyProviderSidebarWidth(MIN_PROVIDER_SIDEBAR_WIDTH) }
    else if (e.key === 'End') { e.preventDefault(); applyProviderSidebarWidth(MAX_PROVIDER_SIDEBAR_WIDTH) }
  }

  const flashSavedBadge = () => {
    setSaveBadge('saved')
    if (saveBadgeTimerRef.current) clearTimeout(saveBadgeTimerRef.current)
    saveBadgeTimerRef.current = setTimeout(() => setSaveBadge('idle'), 2600)
  }

  const ocrDescriptors = useMemo(() => mergeCustomCloudOcrDescriptors(baseOcrDescriptors, config.custom_cloud_gateways), [baseOcrDescriptors, config.custom_cloud_gateways])
  const configRef = useRef(config); configRef.current = config
  const providersRef = useRef(providers); providersRef.current = providers
  const proxyConfigRef = useRef(proxyConfig); proxyConfigRef.current = proxyConfig
  const appSettingsRef = useRef(appSettings)
  const modelsRef = useRef(models); modelsRef.current = models
  const persistQueueRef = useRef<Promise<void>>(Promise.resolve())
  const providerListRef = useRef<HTMLDivElement | null>(null)
  const typography = typographyProp ?? localTypography

  const notify = (msg: string, tone: 'info' | 'error' | 'ok' = 'info') => (tone === 'error' ? toast.error(msg) : tone === 'ok' ? toast.success(msg) : toast.info(msg))
  const runDesktop = (action: () => Promise<void>, fallback: string) =>
    runWithErrorToast(action, fallback, (msg) => notify(msg, 'error'), { requireDesktop: true, onPreview: () => notify(t.common.previewModeNotice, 'info') })

  const canRemoteDownload = () => {
    if (configRef.current.model_source === 'local') { notify(sh.localModeNoRemote, 'info'); return false }
    if (offlineLock) { notify(t.status.offlineBlocked(modelSourceHost(configRef.current.model_source)), 'error'); return false }
    if (!desktopConnected) { notify(t.common.previewModeNotice, 'info'); return false }
    return true
  }

  function recordHealth(health: MinerUHealthStatus | null) {
    setMineruHealth(health)
    onMineruHealthChange?.(health)
  }

  async function observeMineru<T extends MinerUHealthStatus | null>(
    read: () => Promise<T>,
    action: 'check' | 'start' | 'stop' | null = null,
  ): Promise<T> {
    const operation = { pending: true }
    mineruOperation.current = operation
    setMineruBusy(true)
    setMineruBusyAction(action)
    try {
      const health = await read()
      if (mineruOperation.current === operation) {
        if (health?.status === 'stopped') setMemoryReport((report) => report && ({ ...report, running_local_providers: report.running_local_providers?.filter((id) => id !== 'mineru_local') }))
        recordHealth(health)
      }
      return health
    } catch (err) {
      if (mineruOperation.current === operation) recordHealth(null)
      throw err
    } finally {
      operation.pending = false
      if (mineruOperation.current === operation) {
        setMineruBusy(false)
        setMineruBusyAction(null)
      }
    }
  }

  async function restartMineruAfterDownload() {
    try { await observeMineru(restartMineruIfRunning) }
    catch (err: unknown) { notify(ipcErrorMessage(err, sh.errors.mineruRestartAfterDownload), 'error') }
  }

  const downloader = useModelBatchDownload({
    beforeStart: canRemoteDownload,
    downloadFile: async (modelId, filename, force) => {
      try {
        const out = force ? await ipc.downloadModel(modelId, filename, true) : await ipc.downloadModel(modelId, filename)
        return { ok: true, bytesWritten: out.bytes_written }
      } catch (err: unknown) { notify(ipcErrorMessage(err, sh.errors.downloadModel), 'error'); return { ok: false, bytesWritten: 0 } }
    },
    cancelFile: async (modelId, filename) => { if (desktopConnected) await ipc.cancelModelDownload(modelId, filename) },
    onCanceled: () => notify(sh.toasts.downloadCanceled, 'info'),
    onBatchFinished: async ({ modelId, completedAll }) => {
      try { setModels(await ipc.listModelCatalog()) } catch { setModels(null) }
      onModelsChanged?.()
      if (isMineruModelId(modelId)) await restartMineruAfterDownload()
      const found = modelsRef.current.find((m) => m.entry.id === modelId)
      if (completedAll) notify(sh.toasts.downloadCompleteBatch(found ? localizeModelEntry(found, locale).displayName : modelId), 'ok')
    },
  })

  useEffect(() => { setActiveTab(initialTab) }, [initialTab])
  useEffect(() => { setSelectedProviderId(initialProviderId) }, [initialProviderId])
  useEffect(() => { if (settingsProp) applyNormalizedSettings(settingsProp) }, [settingsProp])
  useEffect(() => { setConfig((prev) => (prev.offline_lock === offlineLock ? prev : { ...prev, offline_lock: offlineLock })) }, [offlineLock])

  useEffect(() => {
    if (!desktopConnected) return
    let cancelled = false, unlisten: (() => void) | null = null
    bindTauriEvent(listenModelDownloadProgress, downloader.recordProgressEvent, () => cancelled, (fn) => { unlisten = fn })
    return () => { cancelled = true; unlisten?.() }
  }, [desktopConnected, downloader.recordProgressEvent])

  useEffect(() => {
    if (!desktopConnected) return
    let cancelled = false
    const reportError = (err: unknown) => { if (!cancelled) setLoadError(ipcErrorMessage(err, sh.errors.readConfig)) }
    const load = async <T,>(request: Promise<T>, apply: (data: T) => void) => {
      try { const data = await request; if (!cancelled) apply(data) } catch (err) { reportError(err) }
    }
    void load(ipc.listModelCatalog(), setModels)
    void load(ipc.getPresets(), (bundle) => setPresets({
      local_offline: normalizeServiceHubConfig(bundle.local_offline), hybrid_fast: normalizeServiceHubConfig(bundle.hybrid_fast),
      cloud_lite: normalizeServiceHubConfig(bundle.cloud_lite),
    }))
    const settingsReady = onSaveSettings ? Promise.resolve() : load(ipc.getSettings(), (settings) => {
      const normalized = applyNormalizedSettings(settings, 'load')
      setLocalTypography(normalized.typography); onOfflineLockSync?.(normalized.service_hub.offline_lock)
    })
    const providerList = ipc.listProviders().catch((err) => { reportError(err); return FALLBACK_PROVIDERS })
    void load(Promise.all([providerList, settingsReady]), ([list]) => {
      const resolved = appSettingsRef.current ? resolveProvidersWithCustomGateways(list, configRef.current.custom_cloud_gateways) : list
      providersRef.current = resolved; setProviders(resolved)
      const keyIds = Array.from(new Set([...resolved.map((p) => p.secret_key_id).filter((id): id is string => Boolean(id)), PROXY_PASSWORD_SECRET_ID, TEXTIN_APP_ID_SECRET_ID]))
      void load(ipc.getSecretStatus(keyIds), (statuses) => {
        const initial = Object.fromEntries(statuses.map((st) => [st.key_id, st.configured]))
        setKeyStatusMap((current) => ({ ...initial, ...current }))
      })
    })
    return () => { cancelled = true }
  }, [desktopConnected])

  useEffect(() => {
    if (!desktopConnected) return
    if (activeTab !== 'providers') {
      setMineruHealth(null)
      lastHealthCheckAtRef.current = 0
    }
    if (activeTab !== 'overview' && activeTab !== 'providers') return
    let cancelled = false
    let refreshing = false
    let visibilityRevision = 0
    let timer: number | undefined
    const visible = () => !cancelled && !document.hidden
    async function refresh(forceHealth = false) {
      if (!visible() || refreshing) return
      refreshing = true
      const revision = visibilityRevision
      // A tab switch can leave the previous view's IPC requests in flight.
      if (runtimePoll.current) await runtimePoll.current
      const operation = mineruOperation.current
      if (visible() && !operation.pending) {
        const current = () => visible() && revision === visibilityRevision && mineruOperation.current === operation
        const now = Date.now()
        const shouldCheckHealth = activeTab === 'providers' && (forceHealth || now - lastHealthCheckAtRef.current >= 5_000)
        if (shouldCheckHealth) lastHealthCheckAtRef.current = now
        setMemoryRefreshing(true)
        const poll = Promise.all([
          ipc.getMemoryBudget().catch(() => null).then((budget) => { if (current()) setMemoryReport(budget) }),
          shouldCheckHealth && ipc.checkMineruHealth().catch(() => null).then((health) => { if (current()) recordHealth(health) }),
        ])
        runtimePoll.current = poll
        await poll
        if (runtimePoll.current === poll) runtimePoll.current = null
        if (current()) setMemoryRefreshing(false)
      }
      refreshing = false
      if (visible() && memoryPollEnabled) {
        timer = window.setTimeout(() => void refresh(false), revision === visibilityRevision ? memoryPollIntervalMs : 0)
      }
    }
    const onVisibility = () => {
      visibilityRevision += 1
      window.clearTimeout(timer)
      if (document.hidden) { setMemoryReport(null); setMineruHealth(null); setMemoryRefreshing(false) }
      else void refresh(true)
    }
    document.addEventListener('visibilitychange', onVisibility)
    const prev = prevPollTriggerRef.current
    const shouldFetchNow =
      prev === null ||
      prev.activeTab !== activeTab ||
      prev.budgetRevision !== budgetRevision ||
      prev.manualRefreshTick !== manualRefreshTick
    prevPollTriggerRef.current = { activeTab, budgetRevision, manualRefreshTick }
    if (shouldFetchNow) {
      void refresh(manualRefreshTick > 0)
    } else if (memoryPollEnabled && visible()) {
      timer = window.setTimeout(() => void refresh(false), memoryPollIntervalMs)
    }
    return () => { cancelled = true; window.clearTimeout(timer); document.removeEventListener('visibilitychange', onVisibility) }
  }, [desktopConnected, activeTab, budgetRevision, memoryPollEnabled, memoryPollIntervalMs, manualRefreshTick])

  const handleToggleMemoryAutoRefresh = () => {
    setMemoryPollEnabled((prev) => {
      const next = !prev
      try { window.localStorage.setItem(MEMORY_POLL_ENABLED_KEY, String(next)) } catch { /* ignore */ }
      return next
    })
  }
  const handleChangeMemoryInterval = (raw: string) => {
    const parsed = Number.parseInt(raw, 10)
    if (!(MEMORY_REFRESH_INTERVALS as readonly number[]).includes(parsed)) return
    const next = parsed as MemoryRefreshIntervalMs
    setMemoryPollIntervalMs(next)
    try { window.localStorage.setItem(MEMORY_POLL_INTERVAL_KEY, String(next)) } catch { /* ignore */ }
  }
  const handleManualMemoryRefresh = () => {
    lastHealthCheckAtRef.current = 0
    if (!desktopConnected) {
      setMemoryRefreshing(true)
      window.setTimeout(() => setMemoryRefreshing(false), 260)
      return
    }
    setManualRefreshTick((n) => n + 1)
  }

  const persistSettings: SaveSettings = onSaveSettings ?? ((update, write = ipc.saveSettings) => {
    const saved = persistQueueRef.current.then(async () => applyNormalizedSettings(await write(update(appSettingsRef.current ?? await ipc.getSettings())), 'change'))
    persistQueueRef.current = saved.then(() => {}, () => {})
    return saved
  })

  function syncResolvedProviders(baseList: ReadonlyArray<ProviderProfile>, gateways?: ReadonlyArray<CustomCloudGateway>) {
    const merged = resolveProvidersWithCustomGateways(baseList, gateways)
    providersRef.current = merged; setProviders(merged)
    onProvidersChanged?.(merged, mergeCustomCloudOcrDescriptors(baseOcrDescriptors, gateways))
  }

  function applyNormalizedSettings(saved: AppSettings, reason?: 'load' | 'change') {
    const normalized: AppSettings = { ...saved, service_hub: normalizeServiceHubConfig(saved.service_hub), proxy: normalizeProxyConfig(saved.proxy) }
    appSettingsRef.current = normalized; configRef.current = normalized.service_hub; proxyConfigRef.current = normalized.proxy!
    if (reason) setLocalSettings(normalized)
    setConfig(normalized.service_hub); setProxyConfig(normalized.proxy!)
    if (reason === 'load') (onSettingsLoaded ?? onSettingsChange)?.(normalized)
    else if (reason === 'change') (onSettingsChange ?? onSettingsLoaded)?.(normalized)
    return normalized
  }

  async function commitSettings(change: (current: AppSettings) => Partial<AppSettings>, opts?: SettingsCommitOptions) {
    const patch = change({ ...(appSettingsRef.current ?? createDefaultAppSettings('hybrid_fast')), service_hub: configRef.current, typography, proxy: proxyConfigRef.current })
    if (patch.service_hub) {
      configRef.current = patch.service_hub; setConfig(patch.service_hub)
      if (opts?.syncProviders) syncResolvedProviders(providersRef.current, patch.service_hub.custom_cloud_gateways)
    }
    if (patch.typography) { setLocalTypography(patch.typography); onTypographyChange?.(patch.typography) }
    if (patch.proxy) { proxyConfigRef.current = patch.proxy; setProxyConfig(patch.proxy) }
    if (!desktopConnected && !onSaveSettings) {
      if (patch.updates && appSettingsRef.current) {
        const next = { ...appSettingsRef.current, updates: patch.updates }
        appSettingsRef.current = next; setLocalSettings(next); onSettingsChange?.(next)
      }
      if (opts?.syncOfflineLock && patch.service_hub) void onOfflineLockChange(patch.service_hub.offline_lock)
      flashSavedBadge()
      return
    }
    setSaveBadge('saving')
    try {
      const saved = await persistSettings((current) => ({ ...current, ...change(current) }))
      if (opts?.syncProviders && desktopConnected) {
        try {
          const [freshProviders, freshDescriptors] = await Promise.all([ipc.listProviders(), ipc.listOcrEngineDescriptors()])
          providersRef.current = freshProviders; setProviders(freshProviders)
          onProvidersChanged?.(freshProviders, freshDescriptors)
        } catch { syncResolvedProviders(providersRef.current, configRef.current.custom_cloud_gateways) }
      }
      if (opts?.syncOfflineLock && !onSaveSettings) {
        if (onOfflineLockSync) onOfflineLockSync(saved.service_hub.offline_lock)
        else await onOfflineLockChange(saved.service_hub.offline_lock)
      }
      if (desktopConnected && opts?.refreshBudget !== false && patch.service_hub) setBudgetRevision((value) => value + 1)
      flashSavedBadge()
    } catch (err: unknown) {
      if (patch.service_hub && appSettingsRef.current?.service_hub) {
        const rollback = appSettingsRef.current.service_hub
        configRef.current = rollback; setConfig(rollback)
        if (opts?.syncProviders) syncResolvedProviders(providersRef.current, rollback.custom_cloud_gateways)
      }
      opts?.onRollback?.()
      setSaveBadge('idle')
      notify(ipcErrorMessage(err, opts?.errorFallback ?? sh.errors.saveConfig), 'error')
    }
  }

  const commitHub = (update: (config: ServiceHubConfig) => ServiceHubConfig, opts?: SettingsCommitOptions) =>
    commitSettings((current) => ({ service_hub: update(current.service_hub) }), opts)

  const handleTypographyPatch = (patch: Partial<ReaderTypography>) =>
    void commitSettings((current) => ({ typography: { ...current.typography, ...patch } }), { refreshBudget: false, errorFallback: sh.errors.saveTypography })

  async function handleSaveProxy(nextProxy: ProxyConfig) {
    const normalized = normalizeProxyConfig(nextProxy), prev = proxyConfigRef.current
    setProxySaving(true)
    try { await commitSettings(() => ({ proxy: normalized }), { errorFallback: sh.errors.saveProxy, refreshBudget: false, onRollback: () => { proxyConfigRef.current = prev; setProxyConfig(prev) } }) }
    finally { setProxySaving(false) }
  }

  const handleUpdatePrefsChange = (patch: Partial<UpdatePreferences>) =>
    commitSettings((current) => ({ updates: { ...(current.updates ?? { auto_check: true, auto_update: false }), ...patch } }), { refreshBudget: false, errorFallback: sh.errors.saveUpdatePrefs })

  const handleSelectPreset = (presetId: PresetId) =>
    presetId === 'custom'
      ? commitHub((current) => ({ ...current, preset: 'custom' }))
      : commitHub((current) => applyPresetToConfig(current, presets[presetId], presetId), { syncOfflineLock: true })

  const handleUpdateRoute = (capability: CapabilityId, patch: Partial<CapabilityRoute>) => {
    const prevRoute = configRef.current.routes.find((r) => r.capability === capability)
    const nextConfig = mergeRouteUpdate(configRef.current, capability, patch, ocrDescriptors)
    const nextRoute = nextConfig.routes.find((r) => r.capability === capability)
    void commitHub((current) => mergeRouteUpdate(current, capability, patch, ocrDescriptors)).then(() => {
      if (!desktopConnected || !nextRoute || !didRouteSelectionChange(prevRoute, nextRoute)) return
      const token = (routeCheckTokensRef.current[capability] ?? 0) + 1
      routeCheckTokensRef.current[capability] = token
      void checkRouteReadiness({
        route: nextRoute,
        providers: providersRef.current,
        providerOverrides: configRef.current.provider_overrides,
        offlineLock: configRef.current.offline_lock,
        locale,
        isCurrent: () => routeCheckTokensRef.current[capability] === token,
        onMineruHealth: recordHealth,
        onConfigureProvider: openProvider,
      })
    })
  }

  const handleTargetChange = (capability: CapabilityId, target: RouteTargetKind) =>
    handleUpdateRoute(capability, buildRouteTargetPatch(providers, capability, target, configRef.current))

  async function updateNetworkSetting(
    patch: Partial<Pick<ServiceHubConfig, 'model_source' | 'pypi_mirror'>>,
    persistRemote: () => Promise<ServiceHubConfig>,
    opts: { errorMsg: string; refreshCatalog?: boolean },
  ) {
    configRef.current = { ...configRef.current, ...patch }; setConfig(configRef.current)
    if (!desktopConnected) { flashSavedBadge(); return }
    setSaveBadge('saving')
    try {
      await persistSettings((current) => current, async (current) => ({ ...current, service_hub: await persistRemote() }))
      if (opts.refreshCatalog) setModels(await ipc.listModelCatalog())
      flashSavedBadge()
    } catch (err: unknown) {
      if (appSettingsRef.current?.service_hub) { configRef.current = appSettingsRef.current.service_hub; setConfig(configRef.current) }
      setSaveBadge('idle')
      notify(ipcErrorMessage(err, opts.errorMsg), 'error')
    }
  }

  const handleModelSourceChange = (source: ModelSource) =>
    updateNetworkSetting({ model_source: source }, () => ipc.setModelSource(source), { errorMsg: sh.errors.switchModelSource, refreshCatalog: true })
  const handlePypiMirrorChange = (mirror: PypiMirror) =>
    updateNetworkSetting({ pypi_mirror: mirror }, () => ipc.setPypiMirror(mirror), { errorMsg: sh.errors.switchPypiMirror })

  async function handleSaveKey(keyId: string, value: string): Promise<boolean> {
    if (!desktopConnected) { setKeyStatusMap((prev) => ({ ...prev, [keyId]: true })); notify(t.common.previewModeNotice, 'info'); return true }
    try {
      const status = await ipc.setSecret(keyId, value)
      setKeyStatusMap((prev) => ({ ...prev, [keyId]: status.configured })); onSecretsChanged?.()
      return status.configured
    } catch (err: unknown) { notify(ipcErrorMessage(err, sh.errors.saveKey), 'error'); return false }
  }

  async function handleDeleteKey(keyId: string) {
    try {
      if (desktopConnected) await ipc.deleteSecret(keyId)
      setKeyStatusMap((p) => ({ ...p, [keyId]: false }))
      if (desktopConnected) onSecretsChanged?.()
    } catch (err: unknown) { notify(ipcErrorMessage(err, sh.errors.deleteKey), 'error') }
  }

  async function handleDownloadModel(modelId: string, filename: string, options?: { skipRestart?: boolean; force?: boolean }): Promise<boolean> {
    if (!filename.trim()) { notify(sh.errors.noPresetFiles, 'info'); return false }
    if (!canRemoteDownload()) return false
    const result = await downloader.trackFile(modelId, filename, async () => {
      try {
        const out = options?.force ? await ipc.downloadModel(modelId, filename, true) : await ipc.downloadModel(modelId, filename)
        notify(sh.toasts.downloadCompleteFile(filename, (out.bytes_written / 1_000_000).toFixed(1)), 'ok')
        if (!options?.skipRestart) {
          setModels(await ipc.listModelCatalog()); onModelsChanged?.()
          if (isMineruModelId(modelId)) await restartMineruAfterDownload()
        }
        return { ok: true, bytesWritten: out.bytes_written }
      } catch (err: unknown) { notify(ipcErrorMessage(err, sh.errors.downloadModel), 'error'); return { ok: false, bytesWritten: 0 } }
    })
    return result.ok
  }

  async function handleDeleteModel(model: ModelCatalogStatus) {
    const modelId = model.entry.id
    const modelName = localizeModelEntry(model, locale).displayName
    if (deletingModels[modelId]) return
    if (!desktopConnected) {
      setModels((prev) => prev?.map((m) => (m.entry.id === modelId ? { ...m, installed: false, deletable: false, installed_size_bytes: null } : m)) ?? null)
      notify(sh.toasts.deletedModelPreview(modelName), 'ok'); onModelsChanged?.(); return
    }
    setDeletingModels((prev) => ({ ...prev, [modelId]: true }))
    try {
      const outcome = await ipc.deleteModel(modelId)
      try { setModels(await ipc.listModelCatalog()) } catch {
        setModels((prev) => prev?.map((m) => (m.entry.id === modelId ? { ...m, installed: outcome.external_copy_present, deletable: false, installed_size_bytes: null } : m)) ?? null)
      }
      onModelsChanged?.()
      if (isMineruModelId(modelId)) { try { await observeMineru(ipc.checkMineruHealth) } catch { /* model deletion succeeded */ } }
      notify(outcome.external_copy_present ? sh.deleteModelExternalCopyNotice : sh.toasts.deletedModel(modelName, outcome.freed_bytes > 0 ? formatModelBytes(outcome.freed_bytes) : ''), outcome.external_copy_present ? 'info' : 'ok')
    } catch (err: unknown) { notify(ipcErrorMessage(err, sh.errors.deleteModel), 'error') }
    finally { setDeletingModels((prev) => { const next = { ...prev }; delete next[modelId]; return next }) }
  }

  const handleCancelDownload = (modelId: string, filename: string) =>
    desktopConnected ? runDesktop(async () => { if (await ipc.cancelModelDownload(modelId, filename)) notify(sh.toasts.downloadCanceledFile(filename), 'info') }, sh.errors.cancelDownload) : Promise.resolve()

  const recordTest = (id: string, res: ConnectionTestResult) => setTestResults((prev) => ({ ...prev, [id]: res }))

  async function handleTestConnection(providerId: string, draftBaseUrl?: string, options?: TestConnectionDraftOptions) {
    setTestingProviderId(providerId)
    try {
      if (providerId === 'mineru_local' && desktopConnected) {
        const health = await observeMineru(ipc.checkMineruHealth)
        recordTest(providerId, { ok: health.reachable, text: health.reachable ? sh.toasts.mineruRunning : health.status })
        return
      }
      const profile = providers.find((p) => p.id === providerId)
      const baseUrl = draftBaseUrl?.trim() || configRef.current.provider_overrides?.[providerId]?.base_url || profile?.base_url || providerId
      if (profile?.kind === 'cloud' && offlineLock) {
        let host = baseUrl; try { host = new URL(baseUrl).host } catch { /* raw */ }
        recordTest(providerId, { ok: false, text: t.status.offlineBlocked(host) }); return
      }
      if (desktopConnected && profile) {
        const list = options ? await ipc.testProviderConnection(providerId, draftBaseUrl, options) : await ipc.testProviderConnection(providerId, draftBaseUrl)
        const text = profile.protocol === 'local_vlm_ocr'
          ? list.length ? sh.toasts.localVlmReadyModels(list.join(locale === 'en' ? ', ' : '、')) : sh.toasts.localVlmReady
          : list.length ? sh.toasts.connectSuccessModels(list.length) : sh.toasts.connectSuccessEmpty
        recordTest(providerId, { ok: true, text, models: list })
        return
      }
      recordTest(providerId, { ok: false, text: desktopConnected ? sh.errors.providerNotFound : t.common.previewModeNotice })
    } catch (err: unknown) { recordTest(providerId, { ok: false, text: ipcErrorMessage(err, sh.errors.testConnection) }) }
    finally { setTestingProviderId(null) }
  }

  async function handleSaveProviderConfig(providerId: string, baseUrl: string, flags: SaveProviderConfigPayload) {
    const profile = providers.find((p) => p.id === providerId)
    const isCustomLocal = providerId === 'custom_local', isCustomCloud = isCustomCloudGatewayId(providerId), isCustom = isCustomLocal || isCustomCloud
    const trimmedPin = flags.providerPin.trim(), trimmedDefaultModel = flags.defaultModel?.trim() || undefined
    const nextOverride: ProviderOverride = {
      base_url: baseUrl.trim() || undefined,
      clear_thinking_enabled: profile?.supports_clear_thinking ? flags.clearThinking : undefined,
      provider_pin: profile?.supports_provider_pin && trimmedPin ? trimmedPin : undefined,
      ...(isCustom ? {
        api_protocol: flags.apiProtocol ?? 'chat_completions', default_model: trimmedDefaultModel ?? null,
        custom_headers: flags.customHeaders && Object.keys(flags.customHeaders).length ? flags.customHeaders : undefined,
        extra_body: flags.extraBody && Object.keys(flags.extraBody).length ? flags.extraBody : null,
      } : {}),
      ...(isCustomLocal && flags.reasoningLevel ? { reasoning_level: flags.reasoningLevel } : {}),
    }
    await commitHub((current) => {
      const existingGws = current.custom_cloud_gateways ?? []
      const nextGws = isCustomCloud && flags.customCloudGateway
        ? existingGws.some((g) => g.id === providerId) ? existingGws.map((g) => (g.id === providerId ? flags.customCloudGateway! : g)) : [...existingGws, flags.customCloudGateway]
        : current.custom_cloud_gateways
      const updatedCaps = isCustomCloud && flags.customCloudGateway ? new Set<CapabilityId>(flags.customCloudGateway.capabilities) : null
      const nextRoutes = current.routes.map((r) => {
        if (r.provider_id !== providerId) return r
        if (updatedCaps && !updatedCaps.has(r.capability)) return disableRoute(r)
        return isCustom && trimmedDefaultModel && !r.model_id?.trim() ? { ...r, model_id: trimmedDefaultModel } : r
      })
      return { ...current, routes: nextRoutes, provider_overrides: { ...(current.provider_overrides ?? {}), [providerId]: nextOverride }, custom_cloud_gateways: nextGws }
    },
      { syncProviders: isCustomCloud },
    )
  }

  async function handleCreateCustomCloudGateway(e: React.FormEvent) {
    e.preventDefault()
    const name = newGw.name.trim()
    if (!name) { setNewGwError(sh.errors.gatewayNameRequired); return }
    const urlErr = validateHttpBaseUrl(newGw.baseUrl, locale)
    if (urlErr) { setNewGwError(urlErr); return }
    if (!newGw.caps.length) { setNewGwError(sh.errors.gatewayCapRequired); return }
    setNewGwError(null)
    const current = configRef.current
    const id = generateCustomCloudId(name, new Set([...providers.map((p) => p.id), ...(current.custom_cloud_gateways ?? []).map((g) => g.id)]))
    const gw: CustomCloudGateway = { id, name, protocol: newGw.protocol as ProviderProtocol, base_url: newGw.baseUrl.trim(), capabilities: [...newGw.caps], default_models: newGw.models.split(/[\n,，]/).map((s) => s.trim()).filter(Boolean), notes: newGw.notes.trim() || sh.toasts.customGatewayDefaultNote }
    await commitHub((latest) => ({ ...latest, custom_cloud_gateways: [...(latest.custom_cloud_gateways ?? []), gw] }), { syncProviders: true })
    setAddingCloudGateway(false); setNewGw(DEFAULT_NEW_GW); openProvider(id)
  }

  async function handleDeleteCustomCloudGateway(gatewayId: string) {
    const current = configRef.current, existing = (current.custom_cloud_gateways ?? []).find((g) => g.id === gatewayId)
    const secretId = existing ? effectiveCustomCloudSecretKeyId(existing) : `${gatewayId}_api_key`
    await commitHub((latest) => {
      const provider_overrides = { ...(latest.provider_overrides ?? {}) }; delete provider_overrides[gatewayId]
      return { ...latest, routes: latest.routes.map((r) => r.provider_id === gatewayId ? disableRoute(r) : r), provider_overrides, custom_cloud_gateways: (latest.custom_cloud_gateways ?? []).filter((g) => g.id !== gatewayId) }
    },
      { syncProviders: true },
    )
    if (keyStatusMap[secretId]) await handleDeleteKey(secretId)
    else if (desktopConnected) await ipc.deleteSecret(secretId).catch(() => {})
    if (selectedProviderId === gatewayId) setSelectedProviderId('mineru_local')
  }

  async function handleMineruAction(action: 'check' | 'start' | 'stop') {
    if (!desktopConnected) { notify(t.common.previewModeNotice, 'info'); return }
    try {
      const health = await observeMineru(async () => {
        if (action === 'check') return ipc.checkMineruHealth()
        if (action === 'start') return ipc.startMineru()
        await ipc.stopMineru()
        return { reachable: false, status: 'stopped', endpoint: mineruHealth?.endpoint ?? providers.find((p) => p.id === 'mineru_local')?.base_url ?? '' }
      }, action)
      if (action === 'check') {
        if (health.reachable) {
          const detail = [health.version, health.device].filter(Boolean).join(' · ')
          toast.success(sh.toasts.mineruCheckOk(detail))
        } else if (health.status === 'stopped') {
          toast.info(sh.toasts.mineruCheckStopped, {
            action: { label: sh.start, onClick: () => void startMineruFromToast(locale, recordHealth) },
            duration: 6000,
          })
        } else {
          toast.warning(sh.toasts.mineruCheckUnreachable(health.status))
        }
      } else if (action === 'start') {
        if (health.reachable) notify(sh.toasts.mineruRunning, 'ok')
        else toast.warning(sh.toasts.mineruCheckUnreachable(health.status))
      } else {
        notify(sh.toasts.mineruStopped, 'info')
      }
    } catch (err: unknown) { notify(ipcErrorMessage(err, sh.errors.mineruAction), 'error') }
  }

  const providerById = useMemo(() => new Map(providers.map((p) => [p.id, p])), [providers])
  const filteredProviders = useMemo(() => {
    const q = providerQuery.trim().toLowerCase()
    return providers.filter((p) => (purposeFilter === 'all' || p.capabilities.some((c) => PURPOSE_CAP_SET[purposeFilter].has(c))) && (!q || p.name.toLowerCase().includes(q) || localizeProviderName(p, locale).toLowerCase().includes(q) || p.id.toLowerCase().includes(q) || p.protocol.toLowerCase().includes(q) || p.default_models.some((m) => m.toLowerCase().includes(q))))
  }, [providers, purposeFilter, providerQuery, locale])
  const localModelsByProvider = useMemo(() => new Map(providers.filter((p) => p.kind === 'local').map((p) => [p.id, filterModelsForProvider(p.id, models)])), [providers, models])
  const routesLoaded = !desktopConnected || Boolean(appSettings)
  const providerStatuses = useMemo(() => {
    const selected = providerRouteCapabilities(config.routes)
    return new Map(providers.map((provider) => {
      const packs = localModelsByProvider.get(provider.id) ?? []
      const downloading = packs.some((m) => isModelDownloading(m, downloader.batchDownloading, downloader.activeDownloads))
      return [provider.id, providerStatus(provider, {
        capabilities: routesLoaded ? selected.get(provider.id) ?? [] : undefined,
        files: modelFileStatus(packs, catalog !== null, downloading, locale), downloading,
        keys: keyStatusMap, override: config.provider_overrides?.[provider.id], offlineLock,
        running: memoryReport?.running_local_providers, health: mineruHealth, locale,
      })]
    }))
  }, [providers, config.routes, config.provider_overrides, routesLoaded, localModelsByProvider, catalog, downloader.batchDownloading, downloader.activeDownloads, keyStatusMap, offlineLock, memoryReport?.running_local_providers, mineruHealth, locale])
  const groupedProviders = useMemo(() => buildSidebarGroups(filteredProviders, purposeFilter, locale, providerStatuses), [filteredProviders, purposeFilter, locale, providerStatuses])
  const { flatFilteredIds, flatIdxById } = useMemo(() => {
    const ids = groupedProviders.flatMap((g) => g.items.map((p) => p.id))
    return { flatFilteredIds: ids, flatIdxById: new Map(ids.map((id, i) => [id, i])) }
  }, [groupedProviders])

  const dynamicMem = useMemo(() => computeDynamicMemoryMb(config, providers), [config, providers])
  const totalMb = memoryReport?.total_unified_memory_mb ?? config.memory_budget.total_unified_memory_mb
  const safeMb = memoryReport?.app_safe_limit_mb ?? config.memory_budget.app_safe_limit_mb
  const peakMb = desktopConnected && memoryReport ? memoryReport.peak_active_mb : dynamicMem.peakMb
  const residentMb = desktopConnected && memoryReport ? memoryReport.resident_mb : 0
  const overLimit = peakMb > safeMb, totalGb = (totalMb / 1024).toFixed(1)
  const safePct = Math.min(100, Math.round((safeMb / Math.max(1, totalMb)) * 100))
  const residentPct = Math.min(100, Math.round((residentMb / Math.max(1, totalMb)) * 100))
  const residentText = residentMb >= 1024 ? `${(residentMb / 1024).toFixed(1)} GB` : `${residentMb} MB`
  const safeGb = (safeMb / 1024).toFixed(1)
  const peakGb = (peakMb / 1024).toFixed(1)

  const activeOcrRoute = useMemo(() => config.routes.find((r) => r.capability === 'ocr'), [config.routes])
  const activeOcrProviderId = activeOcrRoute?.enabled && (activeOcrRoute.target === 'local' || activeOcrRoute.target === 'cloud') ? (activeOcrRoute.provider_id ?? null) : null
  const isOcrDisabled = !activeOcrRoute?.enabled || activeOcrRoute.target === 'disabled' || !activeOcrProviderId
  const activeOcrDescriptor = useMemo(() => {
    if (isOcrDisabled) return null
    return localizeOcrDescriptor(getOcrEngineDescriptor(activeOcrProviderId, ocrDescriptors), locale)
  }, [isOcrDisabled, activeOcrProviderId, ocrDescriptors, locale])
  const isMineruOcrActive = !isOcrDisabled && activeOcrProviderId === 'mineru_local'
  const isOvisOcrActive = !isOcrDisabled && activeOcrProviderId === OVIS_OCR3_PROVIDER_ID
  const ovisModelStatus = useMemo(() => models.find((m) => m.entry.id === OVIS_OCR3_MODEL_HUB_ID) ?? null, [models])
  const normalizedActiveParseTier = useMemo(() => normalizeTierForEngine(activeOcrProviderId, config.default_parse_tier, ocrDescriptors), [activeOcrProviderId, config.default_parse_tier, ocrDescriptors])
  const normalizedActiveDpi = useMemo(() => normalizeDpiForEngine(activeOcrProviderId, config.memory_budget.pdf_render_dpi, ocrDescriptors), [activeOcrProviderId, config.memory_budget.pdf_render_dpi, ocrDescriptors])
  const hasEngineSpecificParseControls = Boolean(activeOcrDescriptor && (activeOcrDescriptor.supports_parse_tier || activeOcrDescriptor.supports_parse_mode || activeOcrDescriptor.supports_image_analysis || activeOcrDescriptor.allowed_dpi_values.length > 0))
  const selectedProvider = providerById.get(flatIdxById.has(selectedProviderId) ? selectedProviderId : flatFilteredIds[0])
  const selectedCustomGateway = config.custom_cloud_gateways?.find((g) => g.id === selectedProvider?.id)

  function openProvider(id: string) {
    setPurposeFilter('all'); setProviderQuery(''); setSelectedProviderId(id); setActiveTab('providers')
  }

  function handleProviderKeyDown(e: React.KeyboardEvent, idx: number) {
    if (!['ArrowDown', 'ArrowUp', 'Home', 'End'].includes(e.key) || !flatFilteredIds.length) return
    e.preventDefault()
    const nextIdx = e.key === 'ArrowDown' ? (idx + 1) % flatFilteredIds.length : e.key === 'ArrowUp' ? (idx - 1 + flatFilteredIds.length) % flatFilteredIds.length : e.key === 'Home' ? 0 : flatFilteredIds.length - 1
    const nextId = flatFilteredIds[nextIdx]
    setSelectedProviderId(nextId)
    providerListRef.current?.querySelector<HTMLButtonElement>(`[data-testid="provider-tab-${nextId}"]`)?.focus()
  }

  const updateBudgetField = <K extends keyof ServiceHubConfig['memory_budget']>(key: K, val: ServiceHubConfig['memory_budget'][K]) =>
    void commitHub((current) => ({ ...current, memory_budget: { ...current.memory_budget, [key]: val } }))
  const handleBudgetDraftChange = (key: BudgetNumericKey, raw: string | undefined) =>
    setBudgetDrafts((prev) => { const next = { ...prev }; if (raw === undefined) delete next[key]; else next[key] = raw; return next })

  const serviceHubTabs: ReadonlyArray<{ id: ServiceHubTab; label: string }> = [
    { id: 'overview', label: t.serviceHubTabs.overview },
    { id: 'providers', label: t.serviceHubTabs.providers },
    { id: 'routing', label: t.serviceHubTabs.routing },
    { id: 'typography', label: t.serviceHubTabs.typography },
    { id: 'advanced', label: t.serviceHubTabs.advanced },
  ]
  const purposeGroupOrder = ['ocr', 'llm', 'semantic', 'dictionary'] as const
  const purposeGroupCaps: Record<PurposeGroup, ReadonlyArray<CapabilityId>> = {
    ocr: ['ocr'], llm: ['chat', 'vision_qa', 'translation'], semantic: ['embedding', 'reranker'], dictionary: ['dictionary'],
  }
  const presetIds: ReadonlyArray<PresetId> = ['local_offline', 'hybrid_fast', 'cloud_lite', 'custom']
  const translationLangOptions = TRANSLATION_TARGET_LANGS.map((l) => ({ value: l.code, label: l.code === 'auto' ? t.translationTargetAuto : l.label }))

  return (
    <div className="mx-auto flex min-h-0 w-full max-w-6xl flex-1 flex-col gap-3.5" data-testid="service-hub">
      <div className="flex shrink-0 flex-wrap items-center justify-between gap-2.5">
        <h1 className="text-base font-semibold tracking-tight text-ink">{sh.heading}</h1>
        {saveBadge !== 'idle' && (
          <StatusBadge state={saveBadge === 'saving' ? 'working' : 'saved'} label={saveBadge === 'saving' ? sh.saving : desktopConnected ? sh.saved : sh.previewUpdated} role="status" aria-live="polite" data-testid="settings-autosave-status" />
        )}
      </div>
      {loadError && <div role="alert" className="shrink-0 rounded-md border border-amber-highlight/40 bg-amber-soft px-3 py-1.5 text-xs text-ink">{loadError}</div>}

      <Tabs value={activeTab} onValueChange={(v) => setActiveTab(v as ServiceHubTab)} className="flex min-h-0 flex-1 flex-col gap-3.5">
        <TabsList aria-label={sh.tabsAria} className="shrink-0">
          {serviceHubTabs.map((tabItem) => <TabsTab key={tabItem.id} value={tabItem.id} data-testid={`settings-tab-${tabItem.id}`}>{tabItem.label}</TabsTab>)}
        </TabsList>

        {/* Tab 1: Overview (ProxySettingsCard MUST stay last child) */}
        <TabsPanel value="overview" className={PANEL_SCROLL}>
          <SectionCard variant="lg" className="space-y-3">
            <div className="flex flex-wrap items-center justify-between gap-3">
              <h2 className="text-xs font-semibold text-ink">{sh.presetsTitle}</h2>
              <div className="flex items-center gap-2 rounded-md border border-hairline bg-surface-elevated px-2.5 py-1">
                <StatusBadge state={offlineLock ? 'offline' : 'online'} label={offlineLock ? t.status.offlineLockOn : t.status.offlineLockOff} />
                <Switch aria-label={t.status.offlineLockToggle} checked={offlineLock} data-testid="hub-offline-lock" onCheckedChange={(checked) => void commitHub((current) => ({ ...current, offline_lock: checked }), { syncOfflineLock: true })} />
              </div>
            </div>
            <div className="grid grid-cols-1 gap-2 sm:grid-cols-2 lg:grid-cols-4">
              {presetIds.map((presetId) => {
                const preset = t.presets[presetId]
                const active = config.preset === presetId
                return (
                  <Button
                    key={presetId} type="button" variant={active ? 'selected' : 'secondary'} aria-pressed={active} onClick={() => void handleSelectPreset(presetId)} data-testid={`preset-${presetId}`}
                    className="h-auto min-w-0 flex-col items-start justify-start gap-0 whitespace-normal rounded-lg p-2.5 text-left"
                  >
                    <span className="flex w-full items-center justify-between gap-2">
                      <span className={cn('text-xs font-semibold', active ? 'text-accent-blue' : 'text-ink')}>{preset.label}</span>
                      {active && <Check className="h-3.5 w-3.5 shrink-0 text-accent-blue" aria-hidden="true" />}
                    </span>
                    <span className="mt-1 block w-full break-words text-[11px] leading-snug text-ink-secondary">{preset.description}</span>
                  </Button>
                )
              })}
            </div>
          </SectionCard>

          <details open data-testid="memory-status-details" className="relative rounded-lg border border-hairline bg-surface p-3.5">
            <summary className="cursor-pointer select-none pr-40 text-xs font-semibold text-ink">
              <span className="inline-flex min-h-6 flex-wrap items-center gap-1.5 align-middle">
                <Cpu className="h-3.5 w-3.5 text-accent-blue" aria-hidden="true" />
                <span>{sh.memoryTitle}</span>
                {overLimit && <span className="text-status-warn">{sh.memoryWarning}</span>}
              </span>
            </summary>
            <div data-testid="memory-refresh-controls" className="absolute right-3 top-2.5 flex items-center gap-1">
              <Tooltip content={sh.memoryRefreshNow} side="bottom">
                <Button
                  type="button"
                  size="icon"
                  variant="ghost"
                  aria-label={sh.memoryRefreshNow}
                  data-testid="memory-refresh-now"
                  onClick={handleManualMemoryRefresh}
                  className="size-7 text-ink-secondary hover:text-ink"
                >
                  <RefreshCw className={cn('h-3.5 w-3.5', memoryRefreshing && 'animate-spin')} aria-hidden="true" />
                </Button>
              </Tooltip>
              <Tooltip content={memoryPollEnabled ? sh.memoryAutoRefreshOn : sh.memoryAutoRefreshOff} side="bottom">
                <Button
                  type="button"
                  size="icon"
                  variant={memoryPollEnabled ? 'selected' : 'ghost'}
                  aria-label={memoryPollEnabled ? sh.memoryAutoRefreshOn : sh.memoryAutoRefreshOff}
                  aria-pressed={memoryPollEnabled}
                  data-testid="memory-auto-refresh-toggle"
                  onClick={handleToggleMemoryAutoRefresh}
                  className={cn('size-7', !memoryPollEnabled && 'text-ink-muted hover:text-ink')}
                >
                  {memoryPollEnabled ? (
                    <Pause className="h-3.5 w-3.5" aria-hidden="true" />
                  ) : (
                    <Play className="h-3.5 w-3.5" aria-hidden="true" />
                  )}
                </Button>
              </Tooltip>
              <Select
                size="sm"
                ariaLabel={sh.memoryRefreshIntervalAria}
                testId="memory-refresh-interval"
                value={String(memoryPollIntervalMs)}
                disabled={!memoryPollEnabled}
                options={MEMORY_REFRESH_OPTIONS}
                onValueChange={handleChangeMemoryInterval}
                className="w-[62px] px-1.5 font-mono"
              />
            </div>
            <div className="mt-2.5 space-y-2 text-xs text-ink-secondary">
              <p className="tabular-nums" data-testid="memory-budget-value">
                {residentMb > 0 && sh.currentResident(residentText)}
                {sh.estimatedPeak(peakGb, totalGb)}
              </p>
              <div className="relative pt-4">
                <span
                  data-testid="memory-safe-limit-label"
                  className="pointer-events-none absolute top-0 -translate-x-1/2 whitespace-nowrap text-[10px] font-medium text-amber-text tabular-nums"
                  style={{ left: `clamp(2.5rem, ${safePct}%, calc(100% - 2.5rem))` }}
                >
                  {sh.safeLimitLine(safeGb)}
                </span>
                <div className="relative">
                  <ProgressBar label={sh.peakMemoryLabel} value={peakMb} max={totalMb} tone={overLimit ? 'amber' : 'blue'} className="h-2.5 border border-hairline [&>div:first-child]:opacity-40">
                    {residentMb > 0 && <span className="absolute inset-y-0 left-0 bg-accent-blue motion-safe:transition-[width]" style={{ width: `${residentPct}%` }} title={residentText} />}
                  </ProgressBar>
                  <span
                    aria-hidden="true"
                    data-testid="memory-safe-limit-marker"
                    className="pointer-events-none absolute -bottom-[3px] -top-[3px] w-[2px] -translate-x-1/2 rounded-full bg-amber-highlight shadow-[0_0_0_1px_var(--folio-surface)]"
                    style={{ left: `${safePct}%` }}
                    title={sh.safeLimitLine(safeGb)}
                  />
                </div>
              </div>
              <div className="flex flex-wrap items-center gap-x-3 gap-y-1 text-[11px] text-ink-muted tabular-nums">
                <span className="inline-flex items-center gap-1.5">
                  <span aria-hidden="true" className="inline-block size-2 rounded-sm bg-accent-blue" />
                  <span>{sh.residentLegend(residentText)}</span>
                </span>
                <span className="inline-flex items-center gap-1.5">
                  <span aria-hidden="true" className={cn('inline-block size-2 rounded-sm opacity-45', overLimit ? 'bg-amber-highlight' : 'bg-accent-blue')} />
                  <span>{sh.peakLegend(peakGb)}</span>
                </span>
                <span className="inline-flex items-center gap-1.5">
                  <span aria-hidden="true" className="inline-block h-2.5 w-[2px] rounded-full bg-amber-highlight" />
                  <span>{sh.safeLimitLine(safeGb)}</span>
                </span>
                <span className="ml-auto">{sh.totalMemoryLabel(totalGb)}</span>
              </div>
            </div>
          </details>

          <SectionCard variant="lg" className="space-y-2.5">
            <div className="flex flex-wrap items-center justify-between gap-2.5">
              <h2 className="text-xs font-semibold text-ink">{isMineruOcrActive ? sh.localParsePrep : sh.localDownloadSources}</h2>
              {isMineruOcrActive && setupNeeded && onOpenSetup && <Button size="sm" variant="default" onClick={onOpenSetup} data-testid="open-setup">{t.setup.title}</Button>}
              {isOvisOcrActive && !ovisModelStatus?.installed && (
                <Button size="sm" variant="default" data-testid="overview-open-ovis-download" onClick={() => openProvider(OVIS_OCR3_PROVIDER_ID)}>{catalog && ovisModelStatus ? sh.goDownloadOvis : sh.viewOvisModel}</Button>
              )}
            </div>
            <div className="space-y-1.5">
              <ModelSourceSelector value={config.model_source} onChange={(src) => void handleModelSourceChange(src)} layout="inline" testIdPrefix="overview-model-source" />
              <PypiMirrorSelector value={config.pypi_mirror ?? 'aliyun'} onChange={(mirror) => void handlePypiMirrorChange(mirror)} layout="inline" testIdPrefix="overview-pypi-mirror" />
            </div>
          </SectionCard>

          <ProxySettingsCard
            proxy={proxyConfig} passwordConfigured={keyStatusMap[PROXY_PASSWORD_SECRET_ID]} saving={proxySaving}
            onSaveProxy={handleSaveProxy} onSaveProxyPassword={(pwd) => handleSaveKey(PROXY_PASSWORD_SECRET_ID, pwd)}
            onDeleteProxyPassword={() => handleDeleteKey(PROXY_PASSWORD_SECRET_ID)}
          />
        </TabsPanel>

        {/* Tab 2: Providers */}
        <TabsPanel value="providers" className="flex min-h-0 flex-1 flex-col gap-3 pb-4">
          <div data-testid="purpose-filter-bar" className="flex shrink-0 flex-wrap items-center justify-between gap-2 rounded-lg border border-hairline bg-surface px-3 py-2">
            <div className="flex flex-wrap items-center gap-1.5">
              <span className="mr-1 text-[11px] font-medium text-ink-muted">{sh.purposeFilterLabel}</span>
              <SegmentedControl<PurposeFilter> value={purposeFilter} onValueChange={setPurposeFilter} ariaLabel={sh.purposeFilterAria} testIdPrefix="purpose-filter"
                options={[{ value: 'all', label: sh.filterAll }, ...purposeGroupOrder.map((id) => ({ value: id, label: t.purposeGroups[id].shortLabel }))]} />
            </div>
            <Button type="button" size="sm" variant="secondary" data-testid="add-custom-cloud-gateway-btn" onClick={() => { setNewGwError(null); setAddingCloudGateway((v) => !v) }}>
              <Plus className="h-3.5 w-3.5" aria-hidden="true" /><span>{sh.addCustomCloudGateway}</span>
            </Button>
          </div>

          {addingCloudGateway && (
            <form onSubmit={(e) => void handleCreateCustomCloudGateway(e)} data-testid="add-custom-cloud-gateway-form" className="shrink-0 space-y-3 rounded-lg border border-cloud-border bg-surface p-3.5">
              <div className="flex items-center justify-between gap-2">
                <h3 className="text-xs font-semibold text-ink">{sh.addCustomCloudGateway}</h3>
                <Button type="button" size="icon" variant="ghost" aria-label={sh.closeAddForm} onClick={() => setAddingCloudGateway(false)}><X className="h-3.5 w-3.5" aria-hidden="true" /></Button>
              </div>
              <CustomCloudGatewayFields
                idPrefix="new-cloud-gw" testIdPrefix="new-cloud-gw" showBaseUrl
                name={newGw.name} baseUrl={newGw.baseUrl} protocol={newGw.protocol} capabilities={newGw.caps}
                modelsText={newGw.models} notes={newGw.notes} error={newGwError}
                onNameChange={(name) => setNewGw((p) => ({ ...p, name }))} onBaseUrlChange={(baseUrl) => setNewGw((p) => ({ ...p, baseUrl }))}
                onProtocolChange={(protocol) => setNewGw((p) => ({ ...p, protocol }))}
                onToggleCapability={(cap) => setNewGw((p) => ({ ...p, caps: p.caps.includes(cap) ? p.caps.filter((c) => c !== cap) : [...p.caps, cap] }))}
                onModelsTextChange={(models) => setNewGw((p) => ({ ...p, models }))} onNotesChange={(notes) => setNewGw((p) => ({ ...p, notes }))}
              />
              <div className="flex justify-end gap-2">
                <Button type="button" size="sm" variant="ghost" onClick={() => setAddingCloudGateway(false)}>{t.common.cancel}</Button>
                <Button type="submit" size="sm" variant="default" data-testid="new-cloud-gw-submit">{sh.createAndConfigureKey}</Button>
              </div>
            </form>
          )}

          <div
            className="flex min-h-0 flex-1 flex-col gap-3 md:flex-row md:gap-0"
            style={{ '--provider-sidebar-w': `${providerSidebarWidth}px` } as React.CSSProperties}
          >
            <aside
              data-testid="provider-sidebar"
              className="flex min-h-0 w-full shrink-0 flex-col gap-2 rounded-lg border border-hairline bg-surface p-2.5 md:w-[var(--provider-sidebar-w)]"
            >
              <div className="relative shrink-0">
                <Search className="pointer-events-none absolute left-2.5 top-1/2 h-3.5 w-3.5 -translate-y-1/2 text-ink-muted" aria-hidden="true" />
                <Input type="search" value={providerQuery} onChange={(e) => setProviderQuery(e.target.value)} placeholder={sh.filterProvidersPlaceholder} aria-label={sh.filterProvidersAria} className="bg-canvas pl-8 pr-2" />
              </div>
              <div role="note" aria-label={t.providerDot.legendLabel} data-testid="provider-status-legend" className="flex shrink-0 flex-wrap items-center gap-x-2.5 gap-y-1 border-b border-hairline/70 px-1 pb-2 text-[10px] text-ink-muted">
                {SIDEBAR_LEGEND_ITEMS.map((dotState) => (
                  <span key={dotState} className="inline-flex items-center gap-1 whitespace-nowrap">
                    <StatusDot state={dotState} className="size-1.5" />
                    <span>{t.providerDot[dotState]}</span>
                  </span>
                ))}
              </div>
              <div ref={providerListRef} role="tablist" aria-label={sh.poolTitle} aria-orientation="vertical" className="folio-scroll max-h-56 min-h-0 flex-1 space-y-3 overflow-y-auto pr-0.5 md:max-h-none">
                {groupedProviders.map((group) => (
                  <div key={group.id} className="space-y-1" data-testid={`provider-group-${group.id}`}>
                    <div className={cn('px-1 text-[11px] font-semibold tracking-wide', group.kind === 'local' ? 'text-local-text' : 'text-cloud-text')}>{group.label}</div>
                    <div className="ml-2.5 space-y-0.5 border-l border-hairline/80 pl-2.5" data-testid={`provider-group-items-${group.id}`}>
                      {group.items.map((p) => {
                        const active = p.id === selectedProvider?.id
                        const status = providerStatuses.get(p.id)!
                        const dotState = resolveProviderDotState(status)
                        const displayName = localizeProviderName(p, locale)
                        return (
                          <Button
                            key={p.id} id={`provider-tab-${p.id}`} type="button" variant={active ? 'selected' : 'ghost'} role="tab" aria-selected={active} aria-controls={active ? `provider-panel-${p.id}` : undefined} tabIndex={active ? 0 : -1}
                            aria-labelledby={`provider-name-${p.id}`} aria-describedby={`provider-status-${p.id}`}
                            onClick={() => setSelectedProviderId(p.id)} onKeyDown={(e) => handleProviderKeyDown(e, flatIdxById.get(p.id) ?? 0)} data-testid={`provider-tab-${p.id}`}
                            className={cn('h-auto w-full flex-col items-start gap-1 whitespace-normal px-2 py-1.5 text-left', active ? 'font-semibold shadow-xs' : 'border border-transparent')}
                          >
                            <span className="flex w-full min-w-0 items-center gap-1.5">
                              <StatusDot state={dotState} title={t.providerDot[dotState]} />
                              <span id={`provider-name-${p.id}`} className="min-w-0 truncate">{displayName}</span>
                            </span>
                            <ProviderStatusBadges status={status} id={`provider-status-${p.id}`} compact />
                          </Button>
                        )
                      })}
                    </div>
                  </div>
                ))}
                {!groupedProviders.length && <p className="px-2 py-4 text-center text-[11px] text-ink-muted">{sh.noMatchingProviders}</p>}
              </div>
            </aside>

            <div
              role="separator"
              aria-orientation="vertical"
              aria-label={sh.resizeProvidersSidebarAria}
              aria-valuemin={MIN_PROVIDER_SIDEBAR_WIDTH}
              aria-valuemax={MAX_PROVIDER_SIDEBAR_WIDTH}
              aria-valuenow={providerSidebarWidth}
              tabIndex={0}
              data-testid="provider-sidebar-resize-handle"
              onPointerDown={handleProviderResizeStart}
              onKeyDown={handleProviderResizeKeyDown}
              onDoubleClick={() => applyProviderSidebarWidth(DEFAULT_PROVIDER_SIDEBAR_WIDTH)}
              className="group/resize hidden w-3 shrink-0 cursor-col-resize select-none items-center justify-center focus-visible:outline-none md:flex"
            >
              <span
                aria-hidden="true"
                className={cn(
                  'h-10 w-0.5 rounded-full transition-colors group-focus-visible/resize:bg-accent-blue',
                  resizingProviderSidebar ? 'bg-accent-blue' : 'bg-hairline group-hover/resize:bg-accent-blue/70',
                )}
              />
            </div>

            {selectedProvider && <div role="tabpanel" id={`provider-panel-${selectedProvider.id}`} aria-labelledby={`provider-name-${selectedProvider.id}`} tabIndex={0} className="folio-scroll min-h-0 min-w-0 flex-1 overflow-y-auto pr-0.5">
              <ProviderEditor
                key={selectedProvider.id} provider={selectedProvider} override={config.provider_overrides?.[selectedProvider.id]}
                customCloudGateway={selectedCustomGateway} keyConfigured={keyStatusMap[selectedProvider.secret_key_id ?? selectedProvider.id]}
                textInAppIdConfigured={keyStatusMap[TEXTIN_APP_ID_SECRET_ID]}
                modelDir={config.model_dir} modelSource={config.model_source} models={localModelsByProvider.get(selectedProvider.id) ?? []} offlineLock={offlineLock}
                status={providerStatuses.get(selectedProvider.id)} catalogChecked={catalog !== null}
                activeDownloads={downloader.activeDownloads} downloadProgress={downloader.downloadProgress}
                downloadingAllModels={downloader.batchDownloading} batchDownloadProgress={downloader.batchProgress}
                connectionTestResult={testResults[selectedProvider.id] ?? null} testingConnection={testingProviderId === selectedProvider.id}
                mineruHealth={mineruHealth} mineruBusy={mineruBusy} mineruBusyAction={mineruBusyAction} onMineruAction={handleMineruAction}
                onDeleteCustomCloudGateway={handleDeleteCustomCloudGateway}
                onOpenModelDir={() => runDesktop(async () => { await ipc.openModelDir() }, sh.errors.openModelDir)}
                onRevealModelInFinder={(modelId) => runDesktop(async () => { await ipc.revealModelInFinder(modelId) }, sh.errors.revealModel)}
                onModelSourceChange={(src) => void handleModelSourceChange(src)} onSaveKey={handleSaveKey} onDeleteKey={handleDeleteKey}
                onSaveConfig={handleSaveProviderConfig} onDownloadModel={handleDownloadModel}
                onDownloadAllModels={(modelId, files, opts) => downloader.startBatch(modelId, files, opts)}
                onRedownloadModel={(model) => downloader.startBatch(model.entry.id, model.entry.default_files, { force: true })}
                onDeleteModel={handleDeleteModel} deletingModels={deletingModels}
                onAfterModelBatchDownload={async (modelId) => { if (isMineruModelId(modelId)) await restartMineruAfterDownload() }}
                onCancelDownload={handleCancelDownload} onCancelModelBatchDownload={(modelId) => downloader.cancelBatch(modelId)}
                onTestConnection={handleTestConnection}
              />
            </div>}
          </div>
        </TabsPanel>

        {/* Tab 3: Capability Routing */}
        <TabsPanel value="routing" className={PANEL_SCROLL}>
          <section className="overflow-hidden rounded-lg border border-hairline bg-surface">
            <h2 className="border-b border-hairline px-3.5 py-2.5 text-xs font-semibold text-ink">{sh.routingTitle}</h2>
            <div className="divide-y divide-hairline">
              {(() => {
                const chatRoute = config.routes.find((rt) => rt.capability === 'chat')
                const chatKind = chatRoute?.enabled && (chatRoute.target === 'local' || chatRoute.target === 'cloud') ? chatRoute.target : null
                return purposeGroupOrder.map((pgId) => {
                  const groupRoutes = purposeGroupCaps[pgId].map((cap) => config.routes.find((r) => r.capability === cap)).filter((r): r is CapabilityRoute => Boolean(r))
                  if (!groupRoutes.length) return null
                  return (
                    <div key={pgId} data-testid={`routing-purpose-${pgId}`}>
                      <div className="bg-canvas/40 px-3.5 py-1.5 text-[11px] font-semibold text-ink-secondary">{t.purposeGroups[pgId].label}</div>
                      <div className="divide-y divide-hairline/70">
                        {groupRoutes.map((r) => {
                          const meta = t.capabilityMeta[r.capability]
                          const eligible = providers.filter((p) => (r.target === 'local' || r.target === 'cloud') && p.kind === r.target && p.capabilities.includes(r.capability)).sort(compareSidebarProviders)
                          const activeProvider = r.provider_id ? providerById.get(r.provider_id) : undefined
                          const modelOpts = activeProvider ? filterModelsForCapability(activeProvider.default_models, r.capability) : []
                          const allowCustom = activeProvider ? !FIXED_MODEL_PROVIDER_IDS.has(activeProvider.id) : true
                          const { hasCloud, options: targetOptions } = buildRouteTargetOptions(providers, r.capability, r.target, offlineLock, { followChat: sh.followChat, disabled: sh.disabled }, true, locale)
                          return (
                            <div key={r.capability} data-testid={`route-row-${r.capability}`}
                              className={cn('grid items-center gap-2 border-l-2 px-3.5 py-2 md:grid-cols-[minmax(136px,0.9fr)_138px_minmax(196px,1.25fr)_minmax(196px,1.25fr)_auto]', routeStripe(r.enabled ? r.target : 'disabled', chatKind))}
                            >
                              <div className="min-w-0">
                                <span className="text-xs font-medium text-ink">{meta.label}</span>
                                {r.target === 'follow_chat' ? (
                                  <p className="mt-0.5 text-[11px] text-ink-muted">{sh.followChatNote}</p>
                                ) : meta.note && <p className="mt-0.5 text-[11px] text-ink-muted">{meta.note}</p>}
                              </div>
                              <div className="flex min-w-0 items-center gap-1">
                                <RouteTargetSelect ariaLabel={sh.routeTargetAria(meta.label)} size="sm" className="min-w-0 flex-1" value={r.target} followTarget={chatKind} options={targetOptions} onValueChange={(next) => handleTargetChange(r.capability, next)} />
                                {offlineLock && hasCloud && <InfoHint content={sh.offlineLockStrictHint} ariaLabel={sh.routeOfflineHintAria(meta.label)} testId={`route-offline-hint-${r.capability}`} />}
                              </div>
                              <div className="min-w-0">
                                {(r.target === 'local' || r.target === 'cloud') && (
                                    <Select ariaLabel={sh.routeProviderAria(meta.label)} size="sm" value={r.provider_id ?? ''} className="w-full"
                                      options={eligible.length ? eligible.map((p) => ({ value: p.id, label: localizeProviderName(p, locale) })) : [{ value: '', label: sh.noMatchingProviderOpt, disabled: true }]}
                                      onValueChange={(pid) => handleUpdateRoute(r.capability, buildRouteProviderPatch(providers, r.capability, pid, configRef.current, true))}
                                    />
                                  )}
                              </div>
                              <div className="flex min-w-0 items-center gap-1">
                                {r.enabled && activeProvider && activeProvider.id !== 'mdx_local' ? (
                                  <>
                                    <ModelCombobox
                                      ariaLabel={sh.routeModelAria(meta.label)} size="sm" className="min-w-0 flex-1" value={r.model_id ?? ''}
                                      options={modelOpts} allowCustom={allowCustom} placeholder={allowCustom ? sh.modelIdPlaceholder : sh.selectModelPlaceholder}
                                      inputTestId={`route-model-input-${r.capability}`} triggerTestId={`route-model-trigger-${r.capability}`}
                                      onValueChange={(val) => { const trimmed = val.trim(); if ((r.model_id ?? '') !== trimmed) handleUpdateRoute(r.capability, { model_id: trimmed || null }) }}
                                    />
                                    {r.capability === 'ocr' && activeProvider.id === OVIS_OCR3_PROVIDER_ID && <InfoHint content={sh.modelVariantHints.ovisQuant} ariaLabel={sh.ovisQuantHintAria} testId="route-ovis-quant-hint" />}
                                  </>
                                ) : <span className="text-[11px] text-ink-muted">—</span>}
                              </div>
                              <div className="flex min-w-[68px] justify-end">
                                {activeProvider && <Button size="sm" variant="ghost" onClick={() => openProvider(activeProvider.id)}>{sh.configureAction}<ArrowRight className="h-3 w-3" aria-hidden="true" /></Button>}
                              </div>
                            </div>
                          )
                        })}
                      </div>
                    </div>
                  )
                })
              })()}
            </div>
          </section>
        </TabsPanel>

        {/* Tab 4: Typography, Active OCR & Guardrails */}
        <TabsPanel value="typography" className={PANEL_SCROLL}>
          <SectionCard variant="lg" className="space-y-3">
            <h2 className="text-sm font-semibold text-ink">{sh.typographyTitle}</h2>
            <div className="grid items-start gap-3 sm:grid-cols-2 lg:grid-cols-3">
              <div className="space-y-1.5 text-xs">
                <span className="flex h-5 items-center text-ink-secondary">{sh.defaultFont}</span>
                <div className="flex h-8 items-center">
                  <FontFamilySelect value={typography.font_family} onChange={(font_family) => handleTypographyPatch({ font_family })} ariaLabel={sh.defaultFont} />
                </div>
              </div>
              <LabeledSelect label={sh.defaultView} ariaLabel={sh.defaultViewAria} value={typography.view_mode} options={(['original', 'split', 'pip', 'reflow'] as ViewMode[]).map((m) => ({ value: m, label: t.viewMode[m] }))} onValueChange={(view_mode) => handleTypographyPatch({ view_mode })} />
              <TypographySliders typography={typography} onChange={handleTypographyPatch} includePreload idPrefix="typo" />
            </div>
            <SettingSwitchRow className="border-t border-hairline pt-3" label={sh.originalDarkInvert} checked={typography.original_dark_invert} onCheckedChange={(original_dark_invert) => handleTypographyPatch({ original_dark_invert })} />
          </SectionCard>

          <SectionCard variant="lg" testId="active-ocr-engine-config" className="space-y-3">
            <div className="flex flex-wrap items-center justify-between gap-2">
              <div className="flex flex-wrap items-center gap-2">
                <h2 className="text-sm font-semibold text-ink">{sh.activeOcrConfigTitle}</h2>
                <RouteTargetBadge target={isOcrDisabled || !activeOcrDescriptor ? 'disabled' : activeOcrRoute?.target}
                  label={isOcrDisabled || !activeOcrDescriptor ? sh.disabled : activeOcrDescriptor.display_name} data-testid="active-ocr-engine-badge" />
              </div>
              <Button type="button" size="sm" variant="ghost" data-testid="switch-ocr-engine-btn" onClick={() => setActiveTab('routing')}>{isOcrDisabled ? sh.enableInRouting : sh.switchEngine}<ArrowRight className="h-3 w-3" aria-hidden="true" /></Button>
            </div>
            {isOcrDisabled || !activeOcrDescriptor ? (
              <p data-testid="active-ocr-engine-disabled" className="rounded-md border border-hairline bg-canvas/50 px-3 py-2.5 text-xs text-ink-secondary">{sh.ocrDisabledHint}</p>
            ) : hasEngineSpecificParseControls ? (
              <>
                <div className="grid items-start gap-4 sm:grid-cols-2 lg:grid-cols-3">
                  {activeOcrDescriptor.supports_parse_tier && activeOcrDescriptor.parse_profiles.length > 0 && (
                    <LabeledSelect label={sh.defaultParseTier} testId="default-parse-tier-select" value={normalizedActiveParseTier} options={activeOcrDescriptor.parse_profiles.map((p) => ({ value: p.tier, label: p.label }))}
                      onValueChange={(nextTier) => void commitHub((current) => isMineruOcrActive ? withSyncedParseTier(current, nextTier) : { ...current, default_parse_tier: nextTier })}
                      note={activeOcrDescriptor.parse_profiles.find((p) => p.tier === normalizedActiveParseTier)?.description ?? ''} />
                  )}
                  {activeOcrDescriptor.supports_parse_mode && activeOcrDescriptor.supported_parse_modes.length > 0 && (() => {
                    const effectiveMode = activeOcrDescriptor.supported_parse_modes.includes(config.default_parse_mode) ? config.default_parse_mode : activeOcrDescriptor.supported_parse_modes[0]
                    return <LabeledSelect label={sh.defaultParseMode} testId="default-parse-mode-select" value={effectiveMode} options={activeOcrDescriptor.supported_parse_modes.map((m: ParseMode) => ({ value: m, label: t.modes[m].label }))} onValueChange={(default_parse_mode) => void commitHub((current) => ({ ...current, default_parse_mode }))} note={t.modes[effectiveMode].note} />
                  })()}
                  {activeOcrDescriptor.allowed_dpi_values.length > 0 && (
                    <LabeledSelect label={sh.renderDpi} ariaLabel={sh.renderDpiAria} testId="engine-dpi-select" value={String(normalizedActiveDpi)} options={activeOcrDescriptor.allowed_dpi_values.map((dpi) => ({ value: String(dpi), label: `${dpi} DPI` }))} onValueChange={(nextDpi) => { const n = Number.parseInt(nextDpi, 10); if (Number.isFinite(n)) updateBudgetField('pdf_render_dpi', n) }} />
                  )}
                </div>
                {activeOcrDescriptor.supports_image_analysis && (
                  <SettingSwitchRow className="border-t border-hairline pt-3" label={sh.imageAnalysis} note={sh.imageAnalysisNote} checked={config.image_analysis_enabled} onCheckedChange={(image_analysis_enabled) => void commitHub((current) => ({ ...current, image_analysis_enabled }))} />
                )}
              </>
            ) : <p data-testid="active-ocr-engine-no-knobs" className="text-xs text-ink-secondary">{sh.ocrNoKnobs}</p>}
          </SectionCard>

          <SectionCard variant="lg" testId="global-guardrails-config" className="space-y-3">
            <h2 className="text-sm font-semibold text-ink">{sh.qaAndTranslationTitle}</h2>
            <div className="grid items-start gap-4 sm:grid-cols-2">
              <LabeledSelect label={sh.translationTargetLangLabel} testId="translation-target-lang-select" value={config.translation_target_lang ?? 'auto'} options={translationLangOptions} onValueChange={(translation_target_lang) => void commitHub((current) => ({ ...current, translation_target_lang }))} />
              <LabeledSelect<FallbackPolicy> label={sh.localUnavailableLabel} value={config.fallback_policy} options={[{ value: 'never_escalate_to_cloud', label: sh.localOnlyFallback }, { value: 'ask_before_cloud', label: sh.askBeforeCloud }]} onValueChange={(fallback_policy) => void commitHub((current) => ({ ...current, fallback_policy }))} note={sh.localUnavailableNote} />
            </div>
            <div className="divide-y divide-hairline border-t border-hairline">
              {([[sh.citationValidation, sh.citationValidationNote, 'citation_validation_enabled'], [sh.latexShield, sh.latexShieldNote, 'latex_shield_enabled']] as const).map(([label, note, key]) => (
                <SettingSwitchRow key={key} className="py-3" label={label} note={note} checked={config[key]} onCheckedChange={(v) => void commitHub((current) => ({ ...current, [key]: v }))} />
              ))}
            </div>
          </SectionCard>
        </TabsPanel>

        {/* Tab 5: Advanced Tuning & Tools */}
        <TabsPanel value="advanced" className={PANEL_SCROLL}>
          <details open data-testid="local-tuning-details" className="rounded-lg border border-hairline bg-surface p-3.5">
            <summary className="cursor-pointer select-none text-xs font-semibold text-ink">
              <SlidersHorizontal className="mr-1.5 inline h-3.5 w-3.5 text-accent-blue" aria-hidden="true" />
              <span>{sh.advancedTuningTitle}</span>
            </summary>
            <div className="mt-4 space-y-5">
              <div className="space-y-2.5" data-testid="global-memory-tuning">
                <h3 className="text-xs font-semibold text-ink">{sh.globalMemTuningTitle}</h3>
                <div className="grid items-start gap-4 text-xs sm:grid-cols-2 lg:grid-cols-3">
                  {GLOBAL_MEMORY_FIELDS.map((f) => <BudgetNumberField key={f.key} spec={f} label={sh.budgetFields[f.key]} value={config.memory_budget[f.key]} draft={budgetDrafts[f.key]} onDraftChange={handleBudgetDraftChange} onCommit={updateBudgetField} />)}
                </div>
              </div>
              <div className="space-y-2.5 border-t border-hairline pt-4" data-testid="mineru-scoped-tuning">
                <h3 className="text-xs font-semibold text-ink">{sh.mineruTuningTitle}</h3>
                <div className="grid items-start gap-4 text-xs sm:grid-cols-2 lg:grid-cols-3">
                  {MINERU_TUNING_FIELDS.map((f) => <BudgetNumberField key={f.key} spec={f} label={sh.budgetFields[f.key]} value={config.memory_budget[f.key]} draft={budgetDrafts[f.key]} onDraftChange={handleBudgetDraftChange} onCommit={updateBudgetField} />)}
                  <div className="space-y-1.5">
                    <span className="flex h-5 items-center text-ink-secondary">{sh.autoUpscale}</span>
                    <div className="flex h-8 items-center justify-between rounded-md border border-hairline bg-canvas/50 px-2.5">
                      <Switch aria-label={sh.autoUpscale} checked={config.memory_budget.auto_upscale} onCheckedChange={(v) => updateBudgetField('auto_upscale', v)} />
                    </div>
                  </div>
                </div>
              </div>
            </div>
          </details>
          <SystemToolsSection
            onNotice={notify} safeLimitMb={safeMb} onRestored={onLibraryRestored} appVersion={appVersion}
            updates={appSettings?.updates} updateInfo={updateInfo} updateProgress={updateProgress}
            updateChecking={updateChecking} updateInstalling={updateInstalling} updateError={updateError} updateErrorStage={updateErrorStage}
            onCheckUpdate={onCheckUpdate} onInstallUpdate={onInstallUpdate} onOpenReleasePage={onOpenReleasePage}
            onUpdatePrefsChange={handleUpdatePrefsChange}
          />
        </TabsPanel>
      </Tabs>
    </div>
  )
}

import { ArrowRight, Check, Cpu, Loader2, Lock, LockOpen, Plus, Search, SlidersHorizontal, X } from 'lucide-react'
import { useEffect, useMemo, useRef, useState } from 'react'
import { toast } from 'sonner'
import { ModelSourceSelector, PypiMirrorSelector } from '@/components/NetworkSourceControls'
import { ProxySettingsCard } from '@/components/ProxySettingsCard'
import { Badge } from '@/components/ui/badge'
import { Button } from '@/components/ui/button'
import { ModelCombobox } from '@/components/ui/combobox'
import { InfoHint } from '@/components/ui/info-hint'
import { LabeledSelect, SectionCard, SettingSwitchRow } from '@/components/ui/section'
import { SegmentedControl } from '@/components/ui/segmented-control'
import { Select } from '@/components/ui/select'
import { Switch } from '@/components/ui/switch'
import { Tabs, TabsList, TabsPanel, TabsTab } from '@/components/ui/tabs'
import {
  CAPABILITY_META, CAPABILITY_SHORT_LABELS, FONT_LABELS, MODE_META, MODEL_SOURCE_META, MODEL_VARIANT_HINTS,
  PRESET_META, PURPOSE_GROUP_META, PYPI_MIRROR_META, SERVICE_HUB_COPY, SERVICE_HUB_TABS, STATUS_COPY,
  TRANSLATION_TARGET_LANGS, VIEW_MODE_LABELS, type ServiceHubTab,
} from '@/lib/copy'
import { formatModelBytes } from '@/lib/format'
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
  buildRouteProviderPatch, buildRouteTargetOptions, buildRouteTargetPatch, computeActiveCloudCount,
  computeDynamicMemoryMb, createDefaultAppSettings, DEFAULT_MODEL_DIR, DEFAULT_PROXY_CONFIG, FALLBACK_MODELS, FALLBACK_PRESETS,
  FALLBACK_PROVIDERS, filterModelsForCapability, filterModelsForProvider, mergeRouteUpdate, pickModelForCapability,
} from './defaults'
import { ProviderEditor, validateHttpBaseUrl, type ConnectionTestResult, type SaveProviderConfigPayload, type TestConnectionDraftOptions } from './ProviderEditor'
import { SystemToolsSection } from './SystemToolsSection'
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

export interface ServiceHubProps {
  offlineLock: boolean; initialTab?: ServiceHubTab; initialProviderId?: string; typography?: ReaderTypography
  ocrDescriptors?: ReadonlyArray<OcrEngineDescriptor>; appVersion?: string; updateInfo?: UpdateCheckResult | null
  updateProgress?: UpdateProgressEvent | null; updateChecking?: boolean; updateInstalling?: boolean; updateError?: string | null
  onCheckUpdate?: () => void | Promise<void>; onInstallUpdate?: (tag?: string) => void | Promise<void>
  onOpenReleasePage?: (url: string) => void | Promise<void>
  onOfflineLockChange: (locked: boolean) => void | Promise<void>; onOfflineLockSync?: (locked: boolean) => void
  onActiveCloudCountChange: (count: number) => void; onTypographyChange?: (next: ReaderTypography) => void
  onSettingsLoaded?: (settings: AppSettings) => void; onSettingsChange?: (settings: AppSettings) => void
  settings?: AppSettings | null; onSaveSettings?: SaveSettings
  onProvidersChanged?: (providers: ProviderProfile[], descriptors?: OcrEngineDescriptor[]) => void
  onSecretsChanged?: () => void; onLibraryRestored?: () => void
  onMineruHealthChange?: (health: MinerUHealthStatus) => void; onModelsChanged?: () => void
  setupNeeded?: boolean; onOpenSetup?: () => void
}

type SettingsCommitOptions = { successNotice?: string; errorFallback?: string; syncOfflineLock?: boolean; refreshBudget?: boolean; syncProviders?: boolean; onRollback?: () => void }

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
interface BudgetFieldSpec { key: BudgetNumericKey; label: string; min: number; max: number; fallback: number }
const GLOBAL_MEMORY_FIELDS: ReadonlyArray<BudgetFieldSpec> = [
  { key: 'vlm_idle_unload_secs', label: 'VLM 空闲卸载（秒）', min: 15, max: 600, fallback: 90 },
  { key: 'llama_parallel', label: 'llama.cpp --parallel', min: 1, max: 8, fallback: 6 },
  { key: 'pdf_render_dpi', label: 'PDF 渲染 DPI', min: 72, max: 300, fallback: 168 },
]
const MINERU_TUNING_FIELDS: ReadonlyArray<BudgetFieldSpec> = [
  { key: 'processing_window_size', label: '滑动窗口页数', min: 4, max: 64, fallback: 16 },
  { key: 'max_concurrent_windows', label: '并发窗口数', min: 1, max: 2, fallback: 1 },
]

function BudgetNumberField({ spec, value, draft, onDraftChange, onCommit }: {
  spec: BudgetFieldSpec; value: number; draft?: string
  onDraftChange: (key: BudgetNumericKey, raw: string | undefined) => void; onCommit: (key: BudgetNumericKey, next: number) => void
}) {
  return (
    <div className="space-y-1.5">
      <label htmlFor={`budget-${spec.key}`} className="flex h-5 items-center text-ink-secondary">{spec.label}</label>
      <input
        id={`budget-${spec.key}`} type="number" min={spec.min} max={spec.max} value={draft ?? String(value)}
        onChange={(e) => onDraftChange(spec.key, e.target.value)}
        onBlur={(e) => {
          const clamped = clampBudgetInt(e.target.value, spec.min, spec.max, spec.fallback)
          onDraftChange(spec.key, undefined)
          if (clamped !== value) onCommit(spec.key, clamped)
        }}
        onKeyDown={(e) => { if (e.key === 'Enter' && !e.nativeEvent.isComposing && e.keyCode !== 229) e.currentTarget.blur() }}
        className="h-8 w-full rounded-md border border-hairline bg-canvas px-2.5 font-mono text-ink focus:border-accent-blue focus:outline-none"
      />
    </div>
  )
}

type PurposeFilter = 'all' | PurposeGroup
type SidebarGroupId = 'local_ocr' | 'local_llm' | 'local_dictionary' | 'local_filtered' | 'cn' | 'us' | 'ocr' | 'custom_cloud'
const localGroupFor = (p: ProviderProfile) => p.capabilities.includes('dictionary') && p.capabilities.length === 1 ? 'local_dictionary' : p.capabilities.includes('ocr') ? 'local_ocr' : 'local_llm'
const cloudGroupFor = (p: ProviderProfile) => isCustomCloudGatewayId(p.id) || p.region === 'custom' ? 'custom_cloud' : DEDICATED_OCR_IDS.has(p.id) ? 'ocr' : p.region === 'cn' ? 'cn' : 'us'

const PROVIDER_SORT_PRIORITY: Record<string, number> = {
  ovis_ocr3: 0,
  mineru_local: 1,
  mlx_vlm: 2,
}
const compareSidebarProviders = (a: ProviderProfile, b: ProviderProfile): number => {
  const pa = PROVIDER_SORT_PRIORITY[a.id] ?? 100
  const pb = PROVIDER_SORT_PRIORITY[b.id] ?? 100
  return pa !== pb ? pa - pb : compareProviderNames(a, b)
}

type ProviderState = 'active' | 'ready' | 'unconfigured'
const PROVIDER_STATE_META: Record<ProviderState, { label: string; dotClass: string }> = {
  active: { label: '运行中 / 使用中', dotClass: 'bg-status-ok ring-2 ring-status-ok/30' },
  ready: { label: '已就绪（待调用）', dotClass: 'border-[1.5px] border-status-ok bg-transparent' },
  unconfigured: { label: '未配置 / 未下载', dotClass: 'bg-hairline' },
}

function buildSidebarGroups(items: ReadonlyArray<ProviderProfile>, purpose: PurposeFilter) {
  const local = items.filter((p) => p.kind === 'local'), cloud = items.filter((p) => p.kind === 'cloud')
  const groups: Array<{ id: SidebarGroupId; label: string; kind: 'local' | 'cloud'; items: ProviderProfile[] }> = []
  if (purpose === 'all') {
    for (const [id, label] of [['local_ocr', '本地 · 文档解析 OCR'], ['local_llm', '本地 · 问答/翻译/向量引擎'], ['local_dictionary', '本地 · 离线词典']] as const) {
      const bucket = local.filter((p) => localGroupFor(p) === id).sort(compareSidebarProviders)
      if (bucket.length) groups.push({ id, label, kind: 'local', items: bucket })
    }
  } else if (local.length) groups.push({ id: 'local_filtered', label: '本地引擎', kind: 'local', items: [...local].sort(compareSidebarProviders) })
  for (const [id, label] of [['cn', '国内云端'], ['us', '海外云端'], ['ocr', '云端专用 OCR'], ['custom_cloud', '自定义云端网关']] as const) {
    const bucket = cloud.filter((p) => cloudGroupFor(p) === id).sort(compareProviderNames)
    if (bucket.length) groups.push({ id, label, kind: 'cloud', items: bucket })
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
const KindBadge = ({ kind, testId }: { kind: 'local' | 'cloud'; testId?: string }) => (
  <span data-testid={testId} className={cn('inline-flex items-center rounded-full border px-2 py-0.5 text-[10px] font-medium', kind === 'local' ? 'border-local-border bg-local-bg text-local-text' : 'border-cloud-border bg-cloud-bg text-cloud-text')}>
    {kind === 'local' ? '本地' : '云端'}
  </span>
)
const disableRoute = (r: CapabilityRoute): CapabilityRoute => ({ ...r, enabled: false, target: 'disabled', provider_id: null, model_id: null })
const TYPOGRAPHY_RANGES = [
  { key: 'font_size_px', label: '字号', min: 13, max: 22, step: 1, format: (v: number) => `${v} px` },
  { key: 'line_height', label: '行高', min: 1.4, max: 2.1, step: 0.05, format: (v: number) => v.toFixed(2) },
  { key: 'measure_ch', label: '栏宽', min: 52, max: 88, step: 2, format: (v: number) => `${v} ch` },
  { key: 'preload_pages', label: '预载页数', min: 0, max: 5, step: 1, format: (v: number) => `前后 ${v} 页` },
] as const
const PANEL_SCROLL = 'folio-scroll min-h-0 flex-1 space-y-3 overflow-y-auto pb-6'

export function ServiceHub({
  offlineLock, initialTab = 'overview', initialProviderId = 'ovis_ocr3', typography: typographyProp,
  ocrDescriptors: ocrDescriptorsProp, appVersion, updateInfo, updateProgress, updateChecking, updateInstalling, updateError,
  onCheckUpdate, onInstallUpdate, onOpenReleasePage, onOfflineLockChange, onOfflineLockSync, onActiveCloudCountChange,
  onTypographyChange, onSettingsLoaded, onSettingsChange, settings: settingsProp, onSaveSettings, onProvidersChanged, onSecretsChanged, onLibraryRestored,
  onMineruHealthChange, onModelsChanged, setupNeeded = false, onOpenSetup,
}: ServiceHubProps) {
  const desktopConnected = isTauriRuntime()
  const baseOcrDescriptors = ocrDescriptorsProp?.length ? ocrDescriptorsProp : FALLBACK_OCR_ENGINE_DESCRIPTORS
  const [activeTab, setActiveTab] = useState<ServiceHubTab>(initialTab)
  const [presets, setPresets] = useState<PresetBundle>(FALLBACK_PRESETS)
  const [providers, setProviders] = useState<ProviderProfile[]>(FALLBACK_PROVIDERS)
  const [config, setConfig] = useState<ServiceHubConfig>(() => ({ ...FALLBACK_PRESETS.hybrid_fast, offline_lock: offlineLock }))
  const [proxyConfig, setProxyConfig] = useState<ProxyConfig>(() => ({ ...DEFAULT_PROXY_CONFIG }))
  const [proxySaving, setProxySaving] = useState(false)
  const [localSettings, setLocalSettings] = useState<AppSettings | null>(null)
  const appSettings = settingsProp ?? localSettings
  const [localTypography, setLocalTypography] = useState<ReaderTypography>(typographyProp ?? DEFAULT_TYPOGRAPHY)
  const [models, setModels] = useState<ModelCatalogStatus[]>(FALLBACK_MODELS)
  const [keyStatusMap, setKeyStatusMap] = useState<Record<string, boolean>>({})
  const [memoryReport, setMemoryReport] = useState<MemoryBudgetReport | null>(null)
  const [mineruHealth, setMineruHealth] = useState<MinerUHealthStatus | null>(null)
  const [mineruBusy, setMineruBusy] = useState(false)
  const [selectedProviderId, setSelectedProviderId] = useState(initialProviderId)
  const [purposeFilter, setPurposeFilter] = useState<PurposeFilter>('all')
  const [providerQuery, setProviderQuery] = useState('')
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
  useEffect(() => () => { if (saveBadgeTimerRef.current) clearTimeout(saveBadgeTimerRef.current) }, [])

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
    runWithErrorToast(action, fallback, (msg) => notify(msg, 'error'), { requireDesktop: true, onPreview: () => notify(SERVICE_HUB_COPY.previewModeHint, 'info') })

  const canRemoteDownload = () => {
    if (configRef.current.model_source === 'local') { notify(SERVICE_HUB_COPY.localModeNoRemote, 'info'); return false }
    if (offlineLock) { notify(STATUS_COPY.offlineBlocked(modelSourceHost(configRef.current.model_source)), 'error'); return false }
    if (!desktopConnected) { notify(SERVICE_HUB_COPY.previewModeHint, 'info'); return false }
    return true
  }

  async function restartMineruAfterDownload() {
    try {
      const health = await restartMineruIfRunning()
      if (health) { setMineruHealth(health); onMineruHealthChange?.(health) }
    } catch (err: unknown) { notify(ipcErrorMessage(err, '模型已下载，但重启 MinerU 失败，请手动重启。'), 'error') }
  }

  const downloader = useModelBatchDownload({
    beforeStart: canRemoteDownload,
    downloadFile: async (modelId, filename, force) => {
      try {
        const out = force ? await ipc.downloadModel(modelId, filename, true) : await ipc.downloadModel(modelId, filename)
        return { ok: true, bytesWritten: out.bytes_written }
      } catch (err: unknown) { notify(ipcErrorMessage(err, '下载模型失败。'), 'error'); return { ok: false, bytesWritten: 0 } }
    },
    cancelFile: async (modelId, filename) => { if (desktopConnected) await ipc.cancelModelDownload(modelId, filename) },
    onCanceled: () => notify('已取消模型下载。', 'info'),
    onBatchFinished: async ({ modelId, completedAll }) => {
      try { setModels(await ipc.listModelCatalog()) } catch { /* non-fatal */ }
      onModelsChanged?.()
      if (isMineruModelId(modelId)) await restartMineruAfterDownload()
      if (completedAll) notify(`模型下载完成：${modelsRef.current.find((m) => m.entry.id === modelId)?.entry.display_name ?? modelId}。`, 'ok')
    },
  })

  useEffect(() => { setActiveTab(initialTab) }, [initialTab])
  useEffect(() => { setSelectedProviderId(initialProviderId) }, [initialProviderId])
  useEffect(() => { if (settingsProp) applyNormalizedSettings(settingsProp) }, [settingsProp])
  useEffect(() => { setConfig((prev) => (prev.offline_lock === offlineLock ? prev : { ...prev, offline_lock: offlineLock })) }, [offlineLock])
  useEffect(() => { onActiveCloudCountChange(computeActiveCloudCount(config)) }, [config, onActiveCloudCountChange])

  useEffect(() => {
    if (!desktopConnected) return
    let cancelled = false, unlisten: (() => void) | null = null
    bindTauriEvent(listenModelDownloadProgress, downloader.recordProgressEvent, () => cancelled, (fn) => { unlisten = fn })
    return () => { cancelled = true; unlisten?.() }
  }, [desktopConnected, downloader.recordProgressEvent])

  useEffect(() => {
    if (!desktopConnected) return
    let cancelled = false
    Promise.all([onSaveSettings ? Promise.resolve(null) : ipc.getSettings(), ipc.getPresets(), ipc.listProviders(), ipc.listModelCatalog(), ipc.getMemoryBudget()])
      .then(async ([settings, presetBundle, providerList, catalog, budget]) => {
        if (cancelled) return
        if (settings) {
          const normalized = applyNormalizedSettings(settings, 'load')
          setLocalTypography(normalized.typography); onOfflineLockSync?.(normalized.service_hub.offline_lock)
        }
        setPresets({
          local_offline: normalizeServiceHubConfig(presetBundle.local_offline),
          hybrid_fast: normalizeServiceHubConfig(presetBundle.hybrid_fast),
          cloud_lite: normalizeServiceHubConfig(presetBundle.cloud_lite),
        })
        const resolved = resolveProvidersWithCustomGateways(providerList, configRef.current.custom_cloud_gateways)
        providersRef.current = resolved; setProviders(resolved); setModels(catalog); setMemoryReport(budget)
        const keyIds = Array.from(new Set([...resolved.map((p) => p.secret_key_id).filter((id): id is string => Boolean(id)), PROXY_PASSWORD_SECRET_ID, TEXTIN_APP_ID_SECRET_ID]))
        const [statusesRes, healthRes] = await Promise.allSettled([keyIds.length ? ipc.getSecretStatus(keyIds) : Promise.resolve([]), ipc.checkMineruHealth()])
        if (cancelled) return
        if (statusesRes.status === 'fulfilled' && statusesRes.value.length) setKeyStatusMap(Object.fromEntries(statusesRes.value.map((st) => [st.key_id, st.configured])))
        if (healthRes.status === 'fulfilled') { setMineruHealth(healthRes.value); onMineruHealthChange?.(healthRes.value) }
      })
      .catch((err: unknown) => { if (!cancelled) setLoadError(ipcErrorMessage(err, '读取服务配置失败。')) })
    return () => { cancelled = true }
  }, [desktopConnected])

  useEffect(() => {
    if (!desktopConnected || (activeTab !== 'overview' && activeTab !== 'providers')) return
    let cancelled = false
    const timer = window.setInterval(() => {
      void ipc.getMemoryBudget().then((budget) => { if (!cancelled) setMemoryReport(budget) }).catch(() => {})
    }, 5_000)
    return () => { cancelled = true; window.clearInterval(timer) }
  }, [desktopConnected, activeTab])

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
      if (opts?.successNotice) notify(opts.successNotice, 'ok')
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
      if (desktopConnected && opts?.refreshBudget !== false && patch.service_hub) setMemoryReport(await ipc.getMemoryBudget())
      flashSavedBadge()
      if (opts?.successNotice) notify(opts.successNotice, 'ok')
    } catch (err: unknown) {
      if (patch.service_hub && appSettingsRef.current?.service_hub) {
        const rollback = appSettingsRef.current.service_hub
        configRef.current = rollback; setConfig(rollback)
        if (opts?.syncProviders) syncResolvedProviders(providersRef.current, rollback.custom_cloud_gateways)
      }
      opts?.onRollback?.()
      setSaveBadge('idle')
      notify(ipcErrorMessage(err, opts?.errorFallback ?? '保存配置失败。'), 'error')
    }
  }

  const commitHub = (update: (config: ServiceHubConfig) => ServiceHubConfig, opts?: SettingsCommitOptions) =>
    commitSettings((current) => ({ service_hub: update(current.service_hub) }), opts)

  const handleTypographyPatch = (patch: Partial<ReaderTypography>) =>
    void commitSettings((current) => ({ typography: { ...current.typography, ...patch } }), { refreshBudget: false, errorFallback: '保存排版设置失败。' })

  async function handleSaveProxy(nextProxy: ProxyConfig) {
    const normalized = normalizeProxyConfig(nextProxy), prev = proxyConfigRef.current, suffix = desktopConnected ? '' : '（预览模式）'
    const successNotice = normalized.mode === 'direct' ? `已切换为直连模式${suffix}。`
      : normalized.mode === 'system' ? `已切换为系统代理${suffix}。`
        : `已${desktopConnected ? '应用' : '保存'}自定义 ${normalized.protocol.toUpperCase()} 代理：${normalized.host}:${normalized.port}${suffix}。`
    setProxySaving(true)
    try { await commitSettings(() => ({ proxy: normalized }), { successNotice, errorFallback: '保存代理设置失败。', refreshBudget: false, onRollback: () => { proxyConfigRef.current = prev; setProxyConfig(prev) } }) }
    finally { setProxySaving(false) }
  }

  const handleUpdatePrefsChange = (patch: Partial<UpdatePreferences>) =>
    commitSettings((current) => ({ updates: { ...(current.updates ?? { auto_check: true, auto_update: false }), ...patch } }), { refreshBudget: false, errorFallback: '保存更新偏好失败。' })

  const handleSelectPreset = (presetId: PresetId) =>
    presetId === 'custom'
      ? commitHub((current) => ({ ...current, preset: 'custom' }))
      : commitHub((current) => applyPresetToConfig(current, presets[presetId], presetId), { syncOfflineLock: true, successNotice: `已切换预设：${PRESET_META.find((p) => p.id === presetId)?.label ?? presetId}` })

  const handleUpdateRoute = (capability: CapabilityId, patch: Partial<CapabilityRoute>) =>
    void commitHub((current) => mergeRouteUpdate(current, capability, patch, ocrDescriptors))

  const handleTargetChange = (capability: CapabilityId, target: RouteTargetKind) =>
    handleUpdateRoute(capability, buildRouteTargetPatch(providers, capability, target, configRef.current))

  async function updateNetworkSetting(
    patch: Partial<Pick<ServiceHubConfig, 'model_source' | 'pypi_mirror'>>,
    persistRemote: () => Promise<ServiceHubConfig>,
    opts: { successMsg: string; errorMsg: string; refreshCatalog?: boolean },
  ) {
    configRef.current = { ...configRef.current, ...patch }; setConfig(configRef.current)
    if (!desktopConnected) { flashSavedBadge(); return }
    setSaveBadge('saving')
    try {
      await persistSettings((current) => current, async (current) => ({ ...current, service_hub: await persistRemote() }))
      if (opts.refreshCatalog) setModels(await ipc.listModelCatalog())
      flashSavedBadge()
      notify(opts.successMsg, 'ok')
    } catch (err: unknown) {
      if (appSettingsRef.current?.service_hub) { configRef.current = appSettingsRef.current.service_hub; setConfig(configRef.current) }
      setSaveBadge('idle')
      notify(ipcErrorMessage(err, opts.errorMsg), 'error')
    }
  }

  const handleModelSourceChange = (source: ModelSource) =>
    updateNetworkSetting({ model_source: source }, () => ipc.setModelSource(source), { successMsg: `已切换下载源：${MODEL_SOURCE_META.find((m) => m.id === source)?.label ?? source}`, errorMsg: '切换下载源失败。', refreshCatalog: true })
  const handlePypiMirrorChange = (mirror: PypiMirror) =>
    updateNetworkSetting({ pypi_mirror: mirror }, () => ipc.setPypiMirror(mirror), { successMsg: `已切换 PyPI 镜像：${PYPI_MIRROR_META.find((m) => m.id === mirror)?.label ?? mirror}`, errorMsg: '切换 PyPI 镜像失败。' })

  async function handleSaveKey(keyId: string, value: string): Promise<boolean> {
    if (!desktopConnected) { setKeyStatusMap((prev) => ({ ...prev, [keyId]: true })); notify(SERVICE_HUB_COPY.previewModeHint, 'info'); return true }
    try {
      const status = await ipc.setSecret(keyId, value)
      setKeyStatusMap((prev) => ({ ...prev, [keyId]: status.configured })); onSecretsChanged?.()
      notify(`已加密保存密钥：${keyId}。`, 'ok'); return status.configured
    } catch (err: unknown) { notify(ipcErrorMessage(err, '保存密钥失败。'), 'error'); return false }
  }

  async function handleDeleteKey(keyId: string) {
    const prev = keyStatusMap[keyId] ?? false
    setKeyStatusMap((p) => ({ ...p, [keyId]: false }))
    if (!desktopConnected) return
    try { await ipc.deleteSecret(keyId); onSecretsChanged?.(); notify(`已删除密钥：${keyId}。`, 'ok') }
    catch (err: unknown) { setKeyStatusMap((p) => ({ ...p, [keyId]: prev })); notify(ipcErrorMessage(err, '删除密钥失败。'), 'error') }
  }

  async function handleDownloadModel(modelId: string, filename: string, options?: { skipRestart?: boolean; force?: boolean }): Promise<boolean> {
    if (!filename.trim()) { notify('暂无预置文件清单，请在本地目录放置权重。', 'info'); return false }
    if (!canRemoteDownload()) return false
    const result = await downloader.trackFile(modelId, filename, async () => {
      try {
        const out = options?.force ? await ipc.downloadModel(modelId, filename, true) : await ipc.downloadModel(modelId, filename)
        notify(`下载完成：${filename}（${(out.bytes_written / 1_000_000).toFixed(1)} MB）。`, 'ok')
        if (!options?.skipRestart) {
          setModels(await ipc.listModelCatalog()); onModelsChanged?.()
          if (isMineruModelId(modelId)) await restartMineruAfterDownload()
        }
        return { ok: true, bytesWritten: out.bytes_written }
      } catch (err: unknown) { notify(ipcErrorMessage(err, '下载模型失败。'), 'error'); return { ok: false, bytesWritten: 0 } }
    })
    return result.ok
  }

  async function handleDeleteModel(model: ModelCatalogStatus) {
    const modelId = model.entry.id
    if (deletingModels[modelId]) return
    if (!desktopConnected) {
      setModels((prev) => prev.map((m) => (m.entry.id === modelId ? { ...m, installed: false, deletable: false, installed_size_bytes: null } : m)))
      notify(`已删除模型：${model.entry.display_name}（预览模式）。`, 'ok'); onModelsChanged?.(); return
    }
    setDeletingModels((prev) => ({ ...prev, [modelId]: true }))
    try {
      const outcome = await ipc.deleteModel(modelId)
      try { setModels(await ipc.listModelCatalog()) } catch {
        setModels((prev) => prev.map((m) => (m.entry.id === modelId ? { ...m, installed: outcome.external_copy_present, deletable: false, installed_size_bytes: outcome.external_copy_present ? m.installed_size_bytes : null } : m)))
      }
      onModelsChanged?.()
      if (isMineruModelId(modelId)) { try { const h = await ipc.checkMineruHealth(); setMineruHealth(h); onMineruHealthChange?.(h) } catch { /* non-fatal */ } }
      notify(outcome.external_copy_present ? SERVICE_HUB_COPY.deleteModelExternalCopyNotice : `已删除模型：${model.entry.display_name}${outcome.freed_bytes > 0 ? `，已释放 ${formatModelBytes(outcome.freed_bytes)}` : ''}。`, outcome.external_copy_present ? 'info' : 'ok')
    } catch (err: unknown) { notify(ipcErrorMessage(err, '删除模型失败。'), 'error') }
    finally { setDeletingModels((prev) => { const next = { ...prev }; delete next[modelId]; return next }) }
  }

  const handleCancelDownload = (modelId: string, filename: string) =>
    desktopConnected ? runDesktop(async () => { if (await ipc.cancelModelDownload(modelId, filename)) notify(`已取消下载：${filename}`, 'info') }, '取消下载失败。') : Promise.resolve()

  const recordTest = (id: string, res: ConnectionTestResult, toastText = res.text, tone: 'ok' | 'error' | 'info' = res.ok ? 'ok' : 'error') => {
    setTestResults((prev) => ({ ...prev, [id]: res })); notify(toastText, tone)
  }

  async function handleTestConnection(providerId: string, draftBaseUrl?: string, options?: TestConnectionDraftOptions) {
    const start = performance.now()
    setTestingProviderId(providerId)
    try {
      if (providerId === 'mineru_local' && desktopConnected) {
        const health = await ipc.checkMineruHealth()
        setMineruHealth(health); onMineruHealthChange?.(health)
        recordTest(providerId, { ok: health.reachable, text: health.reachable ? `MinerU 本地服务正常（${health.version ?? '4.5.6'}）。` : `MinerU 未启动或不可达：${health.status}。`, latencyMs: Math.round(performance.now() - start) })
        return
      }
      const profile = providers.find((p) => p.id === providerId)
      const baseUrl = draftBaseUrl?.trim() || configRef.current.provider_overrides?.[providerId]?.base_url || profile?.base_url || providerId
      if (profile?.kind === 'cloud' && offlineLock) {
        let host = baseUrl; try { host = new URL(baseUrl).host } catch { /* raw */ }
        recordTest(providerId, { ok: false, text: STATUS_COPY.offlineBlocked(host) }); return
      }
      if (desktopConnected && profile && profile.id !== 'mdx_local') {
        const list = options ? await ipc.testProviderConnection(providerId, draftBaseUrl, options) : await ipc.testProviderConnection(providerId, draftBaseUrl)
        const text = profile.protocol === 'local_vlm_ocr'
          ? list.length ? `引擎已就绪：可用模型 ${list.join('、')}。` : '本地引擎已就绪。'
          : list.length ? `连接成功：拉取到 ${list.length} 个模型。` : '连接成功，接口未返回模型列表。'
        recordTest(providerId, { ok: true, text, latencyMs: Math.round(performance.now() - start), models: list }, `${profile.name}：${text}`, 'ok')
        return
      }
      recordTest(providerId, { ok: true, text: `连接参数已就绪：${baseUrl}` }, undefined, 'info')
    } catch (err: unknown) { recordTest(providerId, { ok: false, text: ipcErrorMessage(err, '测试连接失败。') }) }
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
      { successNotice: `已保存配置：${flags.customCloudGateway?.name ?? profile?.name ?? providerId}。`, syncProviders: isCustomCloud },
    )
  }

  async function handleCreateCustomCloudGateway(e: React.FormEvent) {
    e.preventDefault()
    const name = newGw.name.trim()
    if (!name) { setNewGwError('请填写网关名称。'); return }
    const urlErr = validateHttpBaseUrl(newGw.baseUrl)
    if (urlErr) { setNewGwError(urlErr); return }
    if (!newGw.caps.length) { setNewGwError('请至少勾选一项能力标签。'); return }
    setNewGwError(null)
    const current = configRef.current
    const id = generateCustomCloudId(name, new Set([...providers.map((p) => p.id), ...(current.custom_cloud_gateways ?? []).map((g) => g.id)]))
    const gw: CustomCloudGateway = { id, name, protocol: newGw.protocol as ProviderProtocol, base_url: newGw.baseUrl.trim(), capabilities: [...newGw.caps], default_models: newGw.models.split(/[\n,，]/).map((s) => s.trim()).filter(Boolean), notes: newGw.notes.trim() || '用户自定义云端网关。' }
    await commitHub((latest) => ({ ...latest, custom_cloud_gateways: [...(latest.custom_cloud_gateways ?? []), gw] }), { successNotice: `已添加自定义云端网关：${gw.name}。`, syncProviders: true })
    setAddingCloudGateway(false); setNewGw(DEFAULT_NEW_GW); setPurposeFilter('all'); setSelectedProviderId(id)
  }

  async function handleDeleteCustomCloudGateway(gatewayId: string) {
    const current = configRef.current, existing = (current.custom_cloud_gateways ?? []).find((g) => g.id === gatewayId)
    const secretId = existing ? effectiveCustomCloudSecretKeyId(existing) : `${gatewayId}_api_key`
    await commitHub((latest) => {
      const provider_overrides = { ...(latest.provider_overrides ?? {}) }; delete provider_overrides[gatewayId]
      return { ...latest, routes: latest.routes.map((r) => r.provider_id === gatewayId ? disableRoute(r) : r), provider_overrides, custom_cloud_gateways: (latest.custom_cloud_gateways ?? []).filter((g) => g.id !== gatewayId) }
    },
      { successNotice: `已删除自定义云端网关：${existing?.name ?? gatewayId}。`, syncProviders: true },
    )
    if (keyStatusMap[secretId]) await handleDeleteKey(secretId)
    else if (desktopConnected) await ipc.deleteSecret(secretId).catch(() => {})
    if (selectedProviderId === gatewayId) setSelectedProviderId(OVIS_OCR3_PROVIDER_ID)
  }

  async function handleMineruAction(action: 'check' | 'start' | 'stop') {
    if (!desktopConnected) { notify(SERVICE_HUB_COPY.previewModeHint, 'info'); return }
    setMineruBusy(true)
    try {
      const health: MinerUHealthStatus = action === 'check'
        ? await ipc.checkMineruHealth()
        : action === 'start' ? await ipc.startMineru()
          : (await ipc.stopMineru(), { reachable: false, status: 'stopped', endpoint: 'http://127.0.0.1:8000/v1' })
      notify(
        action === 'check' ? (health.reachable ? 'MinerU 运行正常。' : `MinerU 未就绪：${health.status}`)
          : action === 'start' ? (health.reachable ? 'MinerU 服务已启动。' : `已发起启动，当前状态：${health.status}`) : 'MinerU 服务已停止。',
        action === 'stop' || health.reachable ? 'ok' : 'info',
      )
      setMineruHealth(health); onMineruHealthChange?.(health)
    } catch (err: unknown) { notify(ipcErrorMessage(err, '操作 MinerU 失败。'), 'error') }
    finally { setMineruBusy(false) }
  }

  const providerById = useMemo(() => new Map(providers.map((p) => [p.id, p])), [providers])
  const filteredProviders = useMemo(() => {
    const q = providerQuery.trim().toLowerCase()
    return providers.filter((p) => (purposeFilter === 'all' || p.capabilities.some((c) => PURPOSE_CAP_SET[purposeFilter].has(c))) && (!q || p.name.toLowerCase().includes(q) || p.id.toLowerCase().includes(q) || p.protocol.toLowerCase().includes(q) || p.default_models.some((m) => m.toLowerCase().includes(q))))
  }, [providers, purposeFilter, providerQuery])
  const groupedProviders = useMemo(() => buildSidebarGroups(filteredProviders, purposeFilter), [filteredProviders, purposeFilter])
  const { flatFilteredIds, flatIdxById } = useMemo(() => {
    const ids = groupedProviders.flatMap((g) => g.items.map((p) => p.id))
    return { flatFilteredIds: ids, flatIdxById: new Map(ids.map((id, i) => [id, i])) }
  }, [groupedProviders])
  const localProviderInstalled = useMemo(() => {
    const installedPurposes = new Set(models.filter((m) => m.installed).map((m) => m.entry.purpose))
    return new Map(providers.filter((p) => p.kind === 'local').map((p) => [p.id, filterModelsForProvider(p.id, models).some((m) => installedPurposes.has(m.entry.purpose))]))
  }, [providers, models])
  const routedProviderIds = useMemo(() => {
    const chat = config.routes.find((r) => r.capability === 'chat')
    const chatPid = chat?.enabled && (chat.target === 'local' || chat.target === 'cloud') ? chat.provider_id : null
    const set = new Set<string>()
    for (const r of config.routes) {
      if (!r.enabled || r.target === 'disabled') continue
      const pid = r.target === 'follow_chat' ? chatPid : r.provider_id
      if (pid) set.add(pid)
    }
    return set
  }, [config.routes])
  const runningLocalProviderIds = useMemo(() => {
    const set = new Set<string>(memoryReport?.running_local_providers ?? [])
    if (mineruHealth?.reachable) set.add('mineru_local')
    return set
  }, [memoryReport?.running_local_providers, mineruHealth?.reachable])

  const dynamicMem = useMemo(() => computeDynamicMemoryMb(config, providers), [config, providers])
  const totalMb = memoryReport?.total_unified_memory_mb ?? config.memory_budget.total_unified_memory_mb
  const safeMb = memoryReport?.app_safe_limit_mb ?? config.memory_budget.app_safe_limit_mb
  const peakMb = desktopConnected && memoryReport ? memoryReport.peak_active_mb : dynamicMem.peakMb
  const naiveMb = desktopConnected && memoryReport ? memoryReport.naive_sum_mb : dynamicMem.naiveMb
  const residentMb = desktopConnected && memoryReport ? memoryReport.resident_mb : 0
  const overLimit = peakMb > safeMb, totalGb = (totalMb / 1024).toFixed(1)
  const safePct = Math.min(100, Math.round((safeMb / Math.max(1, totalMb)) * 100))
  const usedPct = Math.min(100, Math.round((peakMb / Math.max(1, totalMb)) * 100))
  const residentPct = Math.min(100, Math.round((residentMb / Math.max(1, totalMb)) * 100))
  const vlmIdleSecs = config.memory_budget.vlm_idle_unload_secs ?? memoryReport?.vlm_idle_unload_secs ?? 90

  const activeOcrRoute = useMemo(() => config.routes.find((r) => r.capability === 'ocr'), [config.routes])
  const activeOcrProviderId = activeOcrRoute?.enabled && (activeOcrRoute.target === 'local' || activeOcrRoute.target === 'cloud') ? (activeOcrRoute.provider_id ?? null) : null
  const isOcrDisabled = !activeOcrRoute?.enabled || activeOcrRoute.target === 'disabled' || !activeOcrProviderId
  const activeOcrDescriptor = useMemo(() => (isOcrDisabled ? null : getOcrEngineDescriptor(activeOcrProviderId, ocrDescriptors)), [isOcrDisabled, activeOcrProviderId, ocrDescriptors])
  const isMineruOcrActive = !isOcrDisabled && activeOcrProviderId === 'mineru_local'
  const isOvisOcrActive = !isOcrDisabled && activeOcrProviderId === OVIS_OCR3_PROVIDER_ID
  const ovisModelStatus = useMemo(() => models.find((m) => m.entry.id === OVIS_OCR3_MODEL_HUB_ID) ?? null, [models])
  const normalizedActiveParseTier = useMemo(() => normalizeTierForEngine(activeOcrProviderId, config.default_parse_tier, ocrDescriptors), [activeOcrProviderId, config.default_parse_tier, ocrDescriptors])
  const normalizedActiveDpi = useMemo(() => normalizeDpiForEngine(activeOcrProviderId, config.memory_budget.pdf_render_dpi, ocrDescriptors), [activeOcrProviderId, config.memory_budget.pdf_render_dpi, ocrDescriptors])
  const hasEngineSpecificParseControls = Boolean(activeOcrDescriptor && (activeOcrDescriptor.supports_parse_tier || activeOcrDescriptor.supports_parse_mode || activeOcrDescriptor.supports_image_analysis || activeOcrDescriptor.allowed_dpi_values.length > 0))
  const selectedProvider = providerById.get(selectedProviderId) ?? providers[0]
  const selectedCustomGateway = useMemo(() => (config.custom_cloud_gateways ?? []).find((g) => g.id === selectedProvider.id), [config.custom_cloud_gateways, selectedProvider.id])
  const scopedModels = useMemo(() => (selectedProvider.kind === 'local' ? filterModelsForProvider(selectedProvider.id, models) : []), [selectedProvider, models])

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

  return (
    <div className="mx-auto flex min-h-0 w-full max-w-5xl flex-1 flex-col gap-3.5" data-testid="service-hub">
      <div className="flex shrink-0 flex-wrap items-center justify-between gap-2.5">
        <h1 className="text-base font-semibold tracking-tight text-ink">{SERVICE_HUB_COPY.heading}</h1>
        {saveBadge !== 'idle' && (
          <Badge tone={saveBadge === 'saved' ? 'ok' : 'neutral'} role="status" aria-live="polite" data-testid="settings-autosave-status">
            {saveBadge === 'saving'
              ? <Loader2 className="h-3 w-3 animate-spin" aria-hidden="true" />
              : <Check className="h-3 w-3" aria-hidden="true" />}
            <span>{saveBadge === 'saving' ? '正在保存并生效…' : '已自动保存并生效'}</span>
          </Badge>
        )}
      </div>
      {loadError && <div role="alert" className="shrink-0 rounded-md border border-amber-highlight/40 bg-amber-soft px-3 py-1.5 text-xs text-ink">{loadError}</div>}

      <Tabs value={activeTab} onValueChange={(v) => setActiveTab(v as ServiceHubTab)} className="flex min-h-0 flex-1 flex-col gap-3.5">
        <TabsList aria-label="设置分类" className="shrink-0">
          {SERVICE_HUB_TABS.map((t) => <TabsTab key={t.id} value={t.id} data-testid={`settings-tab-${t.id}`}>{t.label}</TabsTab>)}
        </TabsList>

        {/* Tab 1: Overview (ProxySettingsCard MUST stay last child) */}
        <TabsPanel value="overview" className={PANEL_SCROLL}>
          <SectionCard variant="lg" className="space-y-3">
            <div className="flex flex-wrap items-center justify-between gap-3">
              <h2 className="text-xs font-semibold text-ink">{SERVICE_HUB_COPY.presetsTitle}</h2>
              <div className="flex items-center gap-2 rounded-md border border-hairline bg-surface-elevated px-2.5 py-1">
                {offlineLock ? <Lock className="h-3.5 w-3.5 text-status-ok" aria-hidden="true" /> : <LockOpen className="h-3.5 w-3.5 text-ink-muted" aria-hidden="true" />}
                <span className="text-xs font-medium text-ink">{offlineLock ? STATUS_COPY.offlineLockOn : STATUS_COPY.offlineLockOff}</span>
                <Switch aria-label={SERVICE_HUB_COPY.enableOfflineLock} checked={offlineLock} data-testid="hub-offline-lock" onCheckedChange={(checked) => void commitHub((current) => ({ ...current, offline_lock: checked }), { syncOfflineLock: true })} />
              </div>
            </div>
            <div className="grid grid-cols-1 gap-2 sm:grid-cols-2 lg:grid-cols-4">
              {PRESET_META.map((preset) => {
                const active = config.preset === preset.id
                return (
                  <button
                    key={preset.id} type="button" aria-pressed={active} onClick={() => void handleSelectPreset(preset.id)} data-testid={`preset-${preset.id}`}
                    className={cn('flex min-w-0 cursor-pointer flex-col items-start rounded-lg border p-2.5 text-left transition-colors focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-accent-blue', active ? 'border-accent-blue bg-accent-blue-soft ring-1 ring-accent-blue/40' : 'border-hairline bg-surface-elevated hover:border-ink-muted')}
                  >
                    <span className="flex w-full items-center justify-between gap-2">
                      <span className={cn('text-xs font-semibold', active ? 'text-accent-blue' : 'text-ink')}>{preset.label}</span>
                      {active && <Check className="h-3.5 w-3.5 shrink-0 text-accent-blue" aria-hidden="true" />}
                    </span>
                    <span className="mt-1 block w-full break-words text-[11px] leading-snug text-ink-secondary">{preset.description}</span>
                  </button>
                )
              })}
            </div>
          </SectionCard>

          <SectionCard variant="lg" className="space-y-2">
            <div className="flex flex-wrap items-center justify-between gap-2 text-xs">
              <div className="flex items-center gap-1.5 font-medium text-ink">
                <Cpu className="h-3.5 w-3.5 text-accent-blue" aria-hidden="true" />
                <span>{SERVICE_HUB_COPY.memoryTitle}</span>
                <Badge tone="neutral">{memoryReport?.device_profile ?? config.memory_budget.device_profile}</Badge>
              </div>
              <span className={cn('font-mono text-xs tabular-nums', overLimit ? 'font-semibold text-status-warn' : 'text-ink-secondary')} data-testid="memory-budget-value">
                {residentMb > 0 ? `实占 ${residentMb >= 1024 ? `${(residentMb / 1024).toFixed(2)} GB` : `${residentMb} MB`} · 预估峰值 ` : ''}
                {(peakMb / 1024).toFixed(1)} / {totalGb} GB{naiveMb !== peakMb && `（已互斥）`}
              </span>
            </div>
            <div className="relative h-2 w-full overflow-hidden rounded-full border border-hairline bg-surface-elevated" role="progressbar" aria-valuenow={peakMb} aria-valuemin={0} aria-valuemax={totalMb} aria-label={SERVICE_HUB_COPY.memoryTitle}>
              <div className={cn('h-full transition-all', overLimit ? 'bg-amber-highlight/70' : 'bg-accent-blue/35')} style={{ width: `${usedPct}%` }} />
              {residentMb > 0 && <div className="absolute bottom-0 left-0 top-0 bg-accent-blue transition-all" style={{ width: `${residentPct}%` }} title={`当前应用实占 ${residentMb} MB`} />}
              <div className="absolute bottom-0 top-0 w-px bg-amber-highlight/80" style={{ left: `${safePct}%` }} title={`${(safeMb / 1024).toFixed(1)} GB 安全线`} />
            </div>
            <div className="flex flex-wrap items-center justify-between gap-2 text-[11px] text-ink-muted">
              <span>安全线 {(safeMb / 1024).toFixed(1)} GB · VLM 空闲 {vlmIdleSecs} 秒卸载 · 每 5 秒刷新</span>
              {overLimit && <span className="font-medium text-status-warn">峰值超过安全线，将触发互斥卸载</span>}
            </div>
          </SectionCard>

          <SectionCard variant="lg" className="space-y-2.5">
            <div className="flex flex-wrap items-center justify-between gap-2.5">
              <h2 className="text-xs font-semibold text-ink">{isMineruOcrActive ? '本地解析准备' : '本地下载源与镜像'}</h2>
              {isMineruOcrActive && setupNeeded && onOpenSetup && <Button size="sm" variant="default" onClick={onOpenSetup} data-testid="open-setup">完成本地解析设置</Button>}
              {isOvisOcrActive && !ovisModelStatus?.installed && (
                <Button size="sm" variant="default" data-testid="overview-open-ovis-download" onClick={() => { setSelectedProviderId(OVIS_OCR3_PROVIDER_ID); setActiveTab('providers') }}>去下载 OvisOCR 3.0</Button>
              )}
            </div>
            <div className="space-y-1.5">
              <ModelSourceSelector value={config.model_source} onChange={(src) => void handleModelSourceChange(src)} layout="inline" testIdPrefix="overview-model-source" />
              <PypiMirrorSelector value={config.pypi_mirror ?? 'aliyun'} onChange={(mirror) => void handlePypiMirrorChange(mirror)} layout="inline" testIdPrefix="overview-pypi-mirror" />
            </div>
          </SectionCard>

          <ProxySettingsCard
            proxy={proxyConfig} passwordConfigured={Boolean(keyStatusMap[PROXY_PASSWORD_SECRET_ID])} saving={proxySaving}
            onSaveProxy={handleSaveProxy} onSaveProxyPassword={(pwd) => handleSaveKey(PROXY_PASSWORD_SECRET_ID, pwd)}
            onDeleteProxyPassword={() => handleDeleteKey(PROXY_PASSWORD_SECRET_ID)}
          />
        </TabsPanel>

        {/* Tab 2: Providers */}
        <TabsPanel value="providers" className="flex min-h-0 flex-1 flex-col gap-3 pb-4">
          <div role="group" aria-label="按功能目的筛选引擎与供应商" data-testid="purpose-filter-bar" className="flex shrink-0 flex-wrap items-center justify-between gap-2 rounded-lg border border-hairline bg-surface px-3 py-2">
            <div className="flex flex-wrap items-center gap-1.5">
              <span className="mr-1 text-[11px] font-medium text-ink-muted">功能目的</span>
              {[{ id: 'all' as const, label: '全部' }, ...PURPOSE_GROUP_META.map((p) => ({ id: p.id, label: p.shortLabel }))].map((pill) => (
                <button key={pill.id} type="button" aria-pressed={purposeFilter === pill.id} data-testid={`purpose-filter-${pill.id}`} onClick={() => setPurposeFilter(pill.id)}
                  className={cn('cursor-pointer rounded-md border px-2.5 py-1 text-xs font-medium transition-colors', purposeFilter === pill.id ? 'border-accent-blue-border bg-accent-blue-soft text-accent-blue' : 'border-hairline bg-surface-elevated text-ink-secondary hover:text-ink')}
                >{pill.label}</button>
              ))}
            </div>
            <Button type="button" size="sm" variant="secondary" data-testid="add-custom-cloud-gateway-btn" onClick={() => { setNewGwError(null); setAddingCloudGateway((v) => !v) }}>
              <Plus className="h-3.5 w-3.5" aria-hidden="true" /><span>{SERVICE_HUB_COPY.addCustomCloudGateway}</span>
            </Button>
          </div>

          {addingCloudGateway && (
            <form onSubmit={(e) => void handleCreateCustomCloudGateway(e)} data-testid="add-custom-cloud-gateway-form" className="shrink-0 space-y-3 rounded-lg border border-cloud-border bg-surface p-3.5">
              <div className="flex items-center justify-between gap-2">
                <div className="flex items-center gap-2">
                  <h3 className="text-xs font-semibold text-ink">{SERVICE_HUB_COPY.addCustomCloudGateway}</h3>
                  <span className="rounded-full border border-cloud-border bg-cloud-bg px-2 py-0.5 text-[10px] font-medium text-cloud-text">云端自定义</span>
                </div>
                <Button type="button" size="icon" variant="ghost" aria-label="关闭添加表单" onClick={() => setAddingCloudGateway(false)}><X className="h-3.5 w-3.5" aria-hidden="true" /></Button>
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
                <Button type="button" size="sm" variant="ghost" onClick={() => setAddingCloudGateway(false)}>取消</Button>
                <Button type="submit" size="sm" variant="default" data-testid="new-cloud-gw-submit">创建并配置密钥</Button>
              </div>
            </form>
          )}

          <div className="grid min-h-0 flex-1 gap-3.5 md:grid-cols-[240px_minmax(0,1fr)] lg:grid-cols-[264px_minmax(0,1fr)]">
            <aside className="flex min-h-0 flex-col gap-2 rounded-lg border border-hairline bg-surface p-2.5">
              <div className="relative shrink-0">
                <Search className="pointer-events-none absolute left-2.5 top-1/2 h-3.5 w-3.5 -translate-y-1/2 text-ink-muted" aria-hidden="true" />
                <input type="search" value={providerQuery} onChange={(e) => setProviderQuery(e.target.value)} placeholder="筛选引擎、供应商或模型" aria-label="筛选供应商" className="h-8 w-full rounded-md border border-hairline bg-canvas pl-8 pr-2 text-xs text-ink placeholder:text-ink-muted focus:border-accent-blue focus:outline-none" />
              </div>
              <div data-testid="provider-status-legend" className="flex shrink-0 flex-wrap items-center gap-x-2.5 gap-y-1 px-1 text-[10px] text-ink-muted">
                {(['active', 'ready', 'unconfigured'] as const).map((st) => (
                  <span key={st} className="inline-flex items-center gap-1">
                    <span className={cn('h-2 w-2 rounded-full', PROVIDER_STATE_META[st].dotClass)} aria-hidden="true" />
                    <span>{st === 'active' ? '使用中' : st === 'ready' ? '已就绪' : '未配置'}</span>
                  </span>
                ))}
              </div>
              <div ref={providerListRef} role="tablist" aria-label={SERVICE_HUB_COPY.poolTitle} aria-orientation="vertical" className="folio-scroll max-h-56 min-h-0 flex-1 space-y-3 overflow-y-auto pr-0.5 md:max-h-none">
                {groupedProviders.map((group) => (
                  <div key={group.id} className="space-y-1" data-testid={`provider-group-${group.id}`}>
                    <div className="flex items-center justify-between gap-2 px-1">
                      <span className={cn('text-[11px] font-semibold tracking-wide', group.kind === 'local' ? 'text-local-text' : 'text-cloud-text')}>{group.label}</span>
                      <span className="rounded-full border border-hairline bg-canvas px-1.5 py-0.5 font-mono text-[10px] text-ink-muted tabular-nums">{group.items.length}</span>
                    </div>
                    <div className="ml-2.5 space-y-0.5 border-l border-hairline/80 pl-2.5" data-testid={`provider-group-items-${group.id}`}>
                      {group.items.map((p) => {
                        const active = p.id === selectedProvider.id
                        const isRouted = routedProviderIds.has(p.id)
                        const isRunningLocal = runningLocalProviderIds.has(p.id)
                        const isReady = p.id === 'custom_local' ? Boolean((config.provider_overrides?.[p.id]?.base_url ?? p.base_url).trim())
                          : p.protocol === 'google_translate_free' ? true
                            : p.id === 'mdx_local' ? isRouted || isRunningLocal
                              : p.kind === 'local' ? Boolean(localProviderInstalled.get(p.id)) || isRunningLocal
                                : Boolean(p.secret_key_id && keyStatusMap[p.secret_key_id] && (p.id !== 'textin' || keyStatusMap[TEXTIN_APP_ID_SECRET_ID]))
                        const providerState: ProviderState = isRunningLocal || (isRouted && isReady) ? 'active' : isReady ? 'ready' : 'unconfigured'
                        const stateLabel = isRunningLocal ? '进程运行中' : providerState === 'active' ? '当前路由使用中' : providerState === 'ready' ? (p.kind === 'local' ? '模型已下载，可按需加载' : '已配密钥，待路由使用') : (p.kind === 'local' ? '未下载模型或未启动' : '未配置密钥')
                        return (
                          <button
                            key={p.id} id={`provider-tab-${p.id}`} type="button" role="tab" aria-selected={active} aria-controls={`provider-panel-${p.id}`} tabIndex={active ? 0 : -1}
                            onClick={() => setSelectedProviderId(p.id)} onKeyDown={(e) => handleProviderKeyDown(e, flatIdxById.get(p.id) ?? 0)} data-testid={`provider-tab-${p.id}`} data-provider-state={providerState}
                            className={cn('flex w-full cursor-pointer flex-col gap-1 rounded-md border px-2 py-1.5 text-left text-xs transition-colors focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-accent-blue', active ? 'border-accent-blue-border bg-accent-blue-soft font-semibold text-accent-blue shadow-xs' : 'border-transparent text-ink-secondary hover:bg-surface-elevated hover:text-ink')}
                          >
                            <span className="flex w-full items-center justify-between gap-1.5">
                              <span className="truncate">{p.name}</span>
                              <span title={stateLabel} aria-label={stateLabel} data-testid={`provider-dot-${p.id}`} className={cn('h-2 w-2 shrink-0 rounded-full', PROVIDER_STATE_META[providerState].dotClass)} />
                            </span>
                            {p.capabilities.length > 1 && (
                              <span className="flex flex-wrap gap-1">
                                {p.capabilities.slice(0, 4).map((cap) => <span key={cap} className="rounded border border-hairline/80 bg-canvas/70 px-1 py-0 text-[9px] font-normal text-ink-muted">{CAPABILITY_SHORT_LABELS[cap]}</span>)}
                                {p.capabilities.length > 4 && <span className="text-[9px] font-normal text-ink-muted">+{p.capabilities.length - 4}</span>}
                              </span>
                            )}
                          </button>
                        )
                      })}
                    </div>
                  </div>
                ))}
                {!groupedProviders.length && <p className="px-2 py-4 text-center text-[11px] text-ink-muted">无匹配供应商</p>}
              </div>
            </aside>

            <div role="tabpanel" id={`provider-panel-${selectedProvider.id}`} aria-labelledby={`provider-tab-${selectedProvider.id}`} tabIndex={0} className="folio-scroll min-h-0 min-w-0 overflow-y-auto pr-0.5">
              <ProviderEditor
                key={selectedProvider.id} provider={selectedProvider} override={config.provider_overrides?.[selectedProvider.id]}
                customCloudGateway={selectedCustomGateway} keyConfigured={Boolean(selectedProvider.secret_key_id && keyStatusMap[selectedProvider.secret_key_id])}
                textInAppIdConfigured={Boolean(keyStatusMap[TEXTIN_APP_ID_SECRET_ID])}
                modelDir={config.model_dir} modelSource={config.model_source} models={scopedModels} offlineLock={offlineLock}
                activeDownloads={downloader.activeDownloads} downloadProgress={downloader.downloadProgress}
                downloadingAllModels={downloader.batchDownloading} batchDownloadProgress={downloader.batchProgress}
                connectionTestResult={testResults[selectedProvider.id] ?? null} testingConnection={testingProviderId === selectedProvider.id}
                mineruHealth={mineruHealth} mineruBusy={mineruBusy} onMineruAction={handleMineruAction}
                onDeleteCustomCloudGateway={handleDeleteCustomCloudGateway}
                onOpenModelDir={() => runDesktop(async () => { await ipc.openModelDir() }, '打开模型目录失败。')}
                onRevealModelInFinder={(modelId) => runDesktop(async () => { await ipc.revealModelInFinder(modelId) }, '在访达中定位模型失败。')}
                onModelSourceChange={(src) => void handleModelSourceChange(src)} onSaveKey={handleSaveKey} onDeleteKey={handleDeleteKey}
                onSaveConfig={handleSaveProviderConfig} onDownloadModel={handleDownloadModel}
                onDownloadAllModels={(modelId, files, opts) => downloader.startBatch(modelId, files, opts)}
                onRedownloadModel={(model) => downloader.startBatch(model.entry.id, model.entry.default_files, { force: true })}
                onDeleteModel={handleDeleteModel} deletingModels={deletingModels}
                onAfterModelBatchDownload={async (modelId) => { if (isMineruModelId(modelId)) await restartMineruAfterDownload() }}
                onCancelDownload={handleCancelDownload} onCancelModelBatchDownload={(modelId) => downloader.cancelBatch(modelId)}
                onTestConnection={handleTestConnection}
              />
            </div>
          </div>
        </TabsPanel>

        {/* Tab 3: Capability Routing */}
        <TabsPanel value="routing" className={PANEL_SCROLL}>
          <section className="overflow-hidden rounded-lg border border-hairline bg-surface">
            <div className="flex flex-wrap items-center justify-between gap-2 border-b border-hairline px-3.5 py-2.5">
              <div className="flex items-center gap-2">
                <h2 className="text-xs font-semibold text-ink">{SERVICE_HUB_COPY.routingTitle}</h2>
                <KindBadge kind="local" /><KindBadge kind="cloud" />
              </div>
            </div>
            <div className="divide-y divide-hairline">
              {PURPOSE_GROUP_META.map((purposeGroup) => {
                const groupRoutes = purposeGroup.capabilities.map((cap) => config.routes.find((r) => r.capability === cap)).filter((r): r is CapabilityRoute => Boolean(r))
                if (!groupRoutes.length) return null
                return (
                  <div key={purposeGroup.id} data-testid={`routing-purpose-${purposeGroup.id}`}>
                    <div className="bg-canvas/40 px-3.5 py-1.5 text-[11px] font-semibold text-ink-secondary">{purposeGroup.label}</div>
                    <div className="divide-y divide-hairline/70">
                      {groupRoutes.map((r) => {
                        const meta = CAPABILITY_META[r.capability]
                        const eligible = providers.filter((p) => (r.target === 'local' || r.target === 'cloud') && p.kind === r.target && p.capabilities.includes(r.capability)).sort(compareSidebarProviders)
                        const activeProvider = r.provider_id ? providerById.get(r.provider_id) : undefined
                        const modelOpts = activeProvider ? filterModelsForCapability(activeProvider.default_models, r.capability) : []
                        const allowCustom = activeProvider ? !FIXED_MODEL_PROVIDER_IDS.has(activeProvider.id) : true
                        const { hasCloud, options: targetOptions } = buildRouteTargetOptions(providers, r.capability, r.target, offlineLock, { followChat: SERVICE_HUB_COPY.followChat, disabled: SERVICE_HUB_COPY.disabled }, true)
                        return (
                          <div key={r.capability} data-testid={`route-row-${r.capability}`}
                            className={cn('grid items-center gap-2 border-l-2 px-3.5 py-2 md:grid-cols-[minmax(156px,1.15fr)_136px_minmax(156px,1.05fr)_minmax(144px,1fr)_76px]', r.target === 'local' ? 'border-l-local-text' : r.target === 'cloud' ? 'border-l-cloud-text' : 'border-l-transparent')}
                          >
                            <div className="min-w-0">
                              <div className="flex items-center gap-1.5 text-xs font-medium text-ink">
                                <span>{meta.label}</span>
                                {(r.target === 'local' || r.target === 'cloud') && <KindBadge kind={r.target} testId={`route-kind-badge-${r.capability}`} />}
                              </div>
                            </div>
                            <div className="flex min-w-0 items-center gap-1">
                              <Select ariaLabel={`${meta.label}运行位置`} size="sm" className="min-w-0 flex-1" value={r.target} options={targetOptions} onValueChange={(next) => handleTargetChange(r.capability, next)} />
                              {offlineLock && hasCloud && <InfoHint content="严格离线锁已开启，禁止切换云端路由" ariaLabel={`${meta.label}云端路由受限说明`} testId={`route-offline-hint-${r.capability}`} />}
                            </div>
                            <div className="min-w-0">
                              {r.target === 'follow_chat' ? <Badge tone="neutral">{SERVICE_HUB_COPY.followChat}</Badge>
                                : r.target === 'disabled' ? <Badge tone="neutral">{SERVICE_HUB_COPY.disabled}</Badge> : (
                                  <Select ariaLabel={`${meta.label}供应商`} size="sm" value={r.provider_id ?? ''} className="w-full"
                                    options={eligible.length ? eligible.map((p) => ({ value: p.id, label: p.name })) : [{ value: '', label: '无匹配供应商', disabled: true }]}
                                    onValueChange={(pid) => handleUpdateRoute(r.capability, buildRouteProviderPatch(providers, r.capability, pid, configRef.current, true))}
                                  />
                                )}
                            </div>
                            <div className="flex min-w-0 items-center gap-1">
                              {r.enabled && activeProvider && activeProvider.id !== 'mdx_local' ? (
                                <>
                                  <ModelCombobox
                                    ariaLabel={`${meta.label}模型`} size="sm" className="min-w-0 flex-1" value={r.model_id ?? ''}
                                    options={modelOpts} allowCustom={allowCustom} placeholder={allowCustom ? '输入或选择模型 ID' : '选择模型'}
                                    inputTestId={`route-model-input-${r.capability}`} triggerTestId={`route-model-trigger-${r.capability}`}
                                    onValueChange={(val) => { const trimmed = val.trim(); if ((r.model_id ?? '') !== trimmed) handleUpdateRoute(r.capability, { model_id: trimmed || null }) }}
                                  />
                                  {r.capability === 'ocr' && activeProvider.id === OVIS_OCR3_PROVIDER_ID && <InfoHint content={MODEL_VARIANT_HINTS.ovisQuant} ariaLabel="查看 OvisOCR 3.0 量化版本说明" testId="route-ovis-quant-hint" />}
                                </>
                              ) : <span className="text-[11px] text-ink-muted">—</span>}
                            </div>
                            <div className="flex justify-end">
                              {activeProvider && <Button size="sm" variant="ghost" onClick={() => { setPurposeFilter('all'); setSelectedProviderId(activeProvider.id); setActiveTab('providers') }}>去配置<ArrowRight className="h-3 w-3" aria-hidden="true" /></Button>}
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

        {/* Tab 4: Typography, Active OCR & Guardrails */}
        <TabsPanel value="typography" className={PANEL_SCROLL}>
          <SectionCard variant="lg" className="space-y-3">
            <h2 className="text-sm font-semibold text-ink">阅读与排版</h2>
            <div className="grid items-start gap-3 sm:grid-cols-2 lg:grid-cols-3">
              <div className="space-y-1.5 text-xs">
                <span className="flex h-5 items-center text-ink-secondary">默认字体</span>
                <div className="flex h-8 items-center">
                  <SegmentedControl value={typography.font_family} onValueChange={(font_family) => handleTypographyPatch({ font_family })} ariaLabel="默认字体" size="sm" options={(['sans', 'serif'] as const).map((f) => ({ value: f, label: FONT_LABELS[f] }))} />
                </div>
              </div>
              <LabeledSelect label="默认视图" ariaLabel="默认阅读视图" value={typography.view_mode} options={(['original', 'split', 'pip', 'reflow'] as ViewMode[]).map((m) => ({ value: m, label: VIEW_MODE_LABELS[m] }))} onValueChange={(view_mode) => handleTypographyPatch({ view_mode })} />
              {TYPOGRAPHY_RANGES.map((s) => (
                <div key={s.key} className="space-y-1.5 text-xs">
                  <label htmlFor={`typo-${s.key}`} className="flex h-5 items-center justify-between text-ink-secondary tabular-nums"><span>{s.label}</span><span>{s.format(typography[s.key])}</span></label>
                  <div className="flex h-8 items-center">
                    <input id={`typo-${s.key}`} type="range" min={s.min} max={s.max} step={s.step} value={typography[s.key]} onChange={(e) => handleTypographyPatch({ [s.key]: Number(e.target.value) })} className="w-full" />
                  </div>
                </div>
              ))}
            </div>
            <SettingSwitchRow className="border-t border-hairline pt-3" label="原版暗色反相" checked={typography.original_dark_invert} onCheckedChange={(original_dark_invert) => handleTypographyPatch({ original_dark_invert })} />
          </SectionCard>

          <SectionCard variant="lg" testId="active-ocr-engine-config" className="space-y-3">
            <div className="flex flex-wrap items-center justify-between gap-2">
              <div className="flex flex-wrap items-center gap-2">
                <h2 className="text-sm font-semibold text-ink">当前解析引擎配置</h2>
                <Badge tone={isOcrDisabled || !activeOcrDescriptor ? 'neutral' : activeOcrDescriptor.manages_local_process ? 'ok' : 'amber'} data-testid="active-ocr-engine-badge">
                  {isOcrDisabled || !activeOcrDescriptor ? SERVICE_HUB_COPY.disabled : activeOcrDescriptor.display_name}
                </Badge>
              </div>
              <Button type="button" size="sm" variant="ghost" data-testid="switch-ocr-engine-btn" onClick={() => setActiveTab('routing')}>{isOcrDisabled ? '去能力路由启用' : '切换引擎'}<ArrowRight className="h-3 w-3" aria-hidden="true" /></Button>
            </div>
            {isOcrDisabled || !activeOcrDescriptor ? (
              <p data-testid="active-ocr-engine-disabled" className="rounded-md border border-hairline bg-canvas/50 px-3 py-2.5 text-xs text-ink-secondary">当前已关闭 OCR 解析路由，请在能力路由中启用本地或云端解析引擎。</p>
            ) : hasEngineSpecificParseControls ? (
              <>
                <div className="grid items-start gap-4 sm:grid-cols-2 lg:grid-cols-3">
                  {activeOcrDescriptor.supports_parse_tier && activeOcrDescriptor.parse_profiles.length > 0 && (
                    <LabeledSelect label="默认解析档位" testId="default-parse-tier-select" value={normalizedActiveParseTier} options={activeOcrDescriptor.parse_profiles.map((p) => ({ value: p.tier, label: p.label }))}
                      onValueChange={(nextTier) => void commitHub((current) => isMineruOcrActive ? withSyncedParseTier(current, nextTier) : { ...current, default_parse_tier: nextTier })}
                      note={activeOcrDescriptor.parse_profiles.find((p) => p.tier === normalizedActiveParseTier)?.description ?? ''} />
                  )}
                  {activeOcrDescriptor.supports_parse_mode && activeOcrDescriptor.supported_parse_modes.length > 0 && (() => {
                    const effectiveMode = activeOcrDescriptor.supported_parse_modes.includes(config.default_parse_mode) ? config.default_parse_mode : activeOcrDescriptor.supported_parse_modes[0]
                    return <LabeledSelect label="默认解析模式" testId="default-parse-mode-select" value={effectiveMode} options={activeOcrDescriptor.supported_parse_modes.map((m: ParseMode) => ({ value: m, label: MODE_META[m].label }))} onValueChange={(default_parse_mode) => void commitHub((current) => ({ ...current, default_parse_mode }))} note={MODE_META[effectiveMode].note} />
                  })()}
                  {activeOcrDescriptor.allowed_dpi_values.length > 0 && (
                    <LabeledSelect label="渲染 DPI" ariaLabel="解析引擎渲染 DPI" testId="engine-dpi-select" value={String(normalizedActiveDpi)} options={activeOcrDescriptor.allowed_dpi_values.map((dpi) => ({ value: String(dpi), label: `${dpi} DPI` }))} onValueChange={(nextDpi) => { const n = Number.parseInt(nextDpi, 10); if (Number.isFinite(n)) updateBudgetField('pdf_render_dpi', n) }} note={`当前引擎仅支持 ${activeOcrDescriptor.allowed_dpi_values.join(' / ')} DPI。`} />
                  )}
                </div>
                {activeOcrDescriptor.supports_image_analysis && (
                  <SettingSwitchRow className="border-t border-hairline pt-3" label="图表语义分析" note="仅 MinerU 本地生效：解析时提取图表标题与描述，增加少量 VLM 耗时。" checked={config.image_analysis_enabled} onCheckedChange={(image_analysis_enabled) => void commitHub((current) => ({ ...current, image_analysis_enabled }))} />
                )}
              </>
            ) : <p data-testid="active-ocr-engine-no-knobs" className="rounded-md border border-hairline bg-canvas/50 px-3 py-2.5 text-xs text-ink-secondary">当前引擎由能力路由中的供应商与模型 ID 直接控制，无需额外设置解析档位或解析模式。</p>}
          </SectionCard>

          <SectionCard variant="lg" testId="global-guardrails-config" className="space-y-3">
            <h2 className="text-sm font-semibold text-ink">翻译与全局护栏</h2>
            <div className="grid items-start gap-4 sm:grid-cols-2">
              <LabeledSelect label={SERVICE_HUB_COPY.translationTargetLangLabel} testId="translation-target-lang-select" value={config.translation_target_lang ?? 'auto'} options={TRANSLATION_TARGET_LANGS.map((l) => ({ value: l.code, label: l.label }))} onValueChange={(translation_target_lang) => void commitHub((current) => ({ ...current, translation_target_lang }))} />
              <LabeledSelect label="失败回退策略" value={config.fallback_policy} options={[{ value: 'never_escalate_to_cloud' as FallbackPolicy, label: '永不自动上云' }, { value: 'ask_before_cloud' as FallbackPolicy, label: '上云前先询问' }]} onValueChange={(fallback_policy) => void commitHub((current) => ({ ...current, fallback_policy }))} />
            </div>
            <div className="divide-y divide-hairline border-t border-hairline">
              {([['引用编号硬校验', '过滤不存在的 [n] 引用编号。', 'citation_validation_enabled'], ['翻译 LaTeX 公式保护', '公式占位保护，损坏时回退原文。', 'latex_shield_enabled']] as const).map(([label, note, key]) => (
                <SettingSwitchRow key={key} className="py-3" label={label} note={note} checked={config[key]} onCheckedChange={(v) => void commitHub((current) => ({ ...current, [key]: v }))} />
              ))}
            </div>
          </SectionCard>
        </TabsPanel>

        {/* Tab 5: Advanced Tuning & Tools */}
        <TabsPanel value="advanced" className={PANEL_SCROLL}>
          <details className="rounded-lg border border-hairline bg-surface p-3.5" open>
            <summary className="flex cursor-pointer select-none items-center gap-2 text-xs font-semibold text-ink">
              <SlidersHorizontal className="h-3.5 w-3.5 text-accent-blue" aria-hidden="true" />
              <span>本地内存与引擎性能调参（{memoryReport?.device_profile ?? config.memory_budget.device_profile}）</span>
            </summary>
            <div className="mt-4 space-y-5">
              <div className="space-y-2.5" data-testid="global-memory-tuning">
                <div className="flex flex-wrap items-center gap-2"><h3 className="text-xs font-semibold text-ink">通用本地内存与渲染</h3><Badge tone="neutral">全局本地模型适用</Badge></div>
                <div className="grid items-start gap-4 text-xs sm:grid-cols-2 lg:grid-cols-3">
                  {GLOBAL_MEMORY_FIELDS.map((f) => <BudgetNumberField key={f.key} spec={f} value={config.memory_budget[f.key]} draft={budgetDrafts[f.key]} onDraftChange={handleBudgetDraftChange} onCommit={updateBudgetField} />)}
                </div>
              </div>
              <div className="space-y-2.5 border-t border-hairline pt-4" data-testid="mineru-scoped-tuning">
                <div className="flex flex-wrap items-center gap-2"><h3 className="text-xs font-semibold text-ink">MinerU 专属引擎调参</h3><Badge tone={isMineruOcrActive ? 'ok' : 'neutral'}>{isMineruOcrActive ? '当前生效' : '仅本地 MinerU 生效'}</Badge></div>
                <div className="grid items-start gap-4 text-xs sm:grid-cols-2 lg:grid-cols-3">
                  {MINERU_TUNING_FIELDS.map((f) => <BudgetNumberField key={f.key} spec={f} value={config.memory_budget[f.key]} draft={budgetDrafts[f.key]} onDraftChange={handleBudgetDraftChange} onCommit={updateBudgetField} />)}
                  <div className="space-y-1.5">
                    <span className="flex h-5 items-center text-ink-secondary">低分扫描页自动超分</span>
                    <div className="flex h-8 items-center justify-between rounded-md border border-hairline bg-canvas/50 px-2.5">
                      <span className="text-[11px] text-ink-muted">{config.memory_budget.auto_upscale ? '已开启' : '已关闭'}</span>
                      <Switch aria-label="低分扫描页自动超分" checked={config.memory_budget.auto_upscale} onCheckedChange={(v) => updateBudgetField('auto_upscale', v)} />
                    </div>
                  </div>
                </div>
              </div>
            </div>
          </details>
          <SystemToolsSection
            onNotice={notify} safeLimitMb={safeMb} onRestored={onLibraryRestored} appVersion={appVersion}
            updates={appSettings?.updates} updateInfo={updateInfo} updateProgress={updateProgress}
            updateChecking={updateChecking} updateInstalling={updateInstalling} updateError={updateError}
            onCheckUpdate={onCheckUpdate} onInstallUpdate={onInstallUpdate} onOpenReleasePage={onOpenReleasePage}
            onUpdatePrefsChange={handleUpdatePrefsChange}
          />
        </TabsPanel>
      </Tabs>
    </div>
  )
}

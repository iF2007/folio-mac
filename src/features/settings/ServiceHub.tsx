import {
  ArrowRight,
  Check,
  Cpu,
  Globe,
  Lock,
  LockOpen,
  Play,
  RefreshCw,
  Search,
  SlidersHorizontal,
  Square,
  Trash2,
} from 'lucide-react'
import { useEffect, useMemo, useRef, useState } from 'react'
import { toast } from 'sonner'
import { ModelSourceSelector, PypiMirrorSelector } from '@/components/NetworkSourceControls'
import { Badge } from '@/components/ui/badge'
import { Button } from '@/components/ui/button'
import { Select } from '@/components/ui/select'
import { Switch } from '@/components/ui/switch'
import { Tabs, TabsList, TabsPanel, TabsTab } from '@/components/ui/tabs'
import { Tooltip } from '@/components/ui/tooltip'
import {
  CAPABILITY_META,
  FONT_LABELS,
  MODE_META,
  MODEL_SOURCE_META,
  PRESET_META,
  PYPI_MIRROR_META,
  SERVICE_HUB_COPY,
  SERVICE_HUB_TABS,
  STATUS_COPY,
  TIER_META,
  VIEW_MODE_LABELS,
  type ServiceHubTab,
} from '@/lib/copy'
import { mapPool, SETUP_DOWNLOAD_CONCURRENCY } from '@/lib/downloadPool'
import {
  applyPresetToConfig,
  DEFAULT_PROXY_CONFIG,
  DEFAULT_TYPOGRAPHY,
  ipc,
  ipcErrorMessage,
  isMineruModelId,
  isTauriRuntime,
  listenModelDownloadProgress,
  migrateLegacyModelId,
  normalizeParseTier,
  PARSE_TIERS,
  PROXY_PASSWORD_SECRET_KEY,
  restartMineruIfRunning,
  withSyncedParseTier,
  type AppSettings,
  type CapabilityId,
  type CapabilityRoute,
  type FallbackPolicy,
  type MemoryBudgetReport,
  type MinerUHealthStatus,
  type ModelCatalogStatus,
  type ModelSource,
  type ParseMode,
  type PresetBundle,
  type PresetId,
  type ProviderOverride,
  type ProviderProbeDraft,
  type ProviderProfile,
  type ProxyConfig,
  type ProxyMode,
  type ProxyProtocol,
  type PypiMirror,
  type ReaderTypography,
  type RouteTargetKind,
  type ServiceHubConfig,
  type ViewMode,
} from '@/lib/ipc'
import {
  filterModelsForCapability,
  pickDefaultModelForCapability,
  syncCustomGatewayModelToRoutes,
} from '@/lib/routing'
import { cn } from '@/lib/utils'
import {
  computeActiveCloudCount,
  computeDynamicMemoryMb,
  FALLBACK_MODELS,
  FALLBACK_PRESETS,
  FALLBACK_PROVIDERS,
  filterModelsForProvider,
} from './defaults'
import {
  ProviderEditor,
  type ConnectionTestResult,
  type ModelPackDownloadProgress,
  type ProviderSaveFlags,
} from './ProviderEditor'
import { SystemToolsSection } from './SystemToolsSection'

export { filterModelsForCapability, pickDefaultModelForCapability }

const DEDICATED_OCR_IDS = new Set([
  'mineru_cloud',
  'paddleocr_vl',
  'textin',
  'llamaparse',
  'reducto',
  'azure_doc_intel',
])

export interface ServiceHubProps {
  offlineLock: boolean
  initialTab?: ServiceHubTab
  initialProviderId?: string
  typography?: ReaderTypography
  serviceHubConfig?: ServiceHubConfig
  onServiceHubConfigChange?: (next: ServiceHubConfig) => void
  onOfflineLockChange: (locked: boolean) => void | Promise<void>
  /** Pure React state sync setter (does NOT invoke IPC write). */
  onOfflineLockSync?: (locked: boolean) => void
  onActiveCloudCountChange: (count: number) => void
  onTypographyChange?: (next: ReaderTypography) => void
  onSettingsLoaded?: (settings: AppSettings) => void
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

function clampBudgetInt(raw: string, min: number, max: number, fallback: number): number {
  const parsed = Number.parseInt(raw, 10)
  if (!Number.isFinite(parsed)) return fallback
  return Math.min(max, Math.max(min, parsed))
}

function validateCustomProxyDraft(host: string, portStr: string): {
  error: string | null
  host: string
  port: number
} {
  const trimmedHost = host.trim()
  if (!trimmedHost) {
    return { error: '请填写代理主机地址（例如 127.0.0.1）。', host: '', port: 0 }
  }
  if (/[\s/?#@]/.test(trimmedHost) || trimmedHost.includes('://')) {
    return { error: '代理主机不能包含协议前缀、空白或路径字符。', host: trimmedHost, port: 0 }
  }
  const port = Number.parseInt(portStr.trim(), 10)
  if (!Number.isFinite(port) || !/^\d+$/.test(portStr.trim()) || port < 1 || port > 65535) {
    return { error: '代理端口必须是 1 到 65535 之间的整数。', host: trimmedHost, port: 0 }
  }
  return { error: null, host: trimmedHost, port }
}

function normalizeServiceHubConfig(cfg: ServiceHubConfig): ServiceHubConfig {
  return {
    ...cfg,
    pypi_mirror: cfg.pypi_mirror ?? 'aliyun',
    proxy: cfg.proxy ?? { ...DEFAULT_PROXY_CONFIG },
    default_parse_tier: normalizeParseTier(cfg.default_parse_tier),
    routes: cfg.routes.map((r) =>
      r.model_id ? { ...r, model_id: migrateLegacyModelId(r.model_id) } : r,
    ),
  }
}

type BudgetNumericKey =
  | 'processing_window_size'
  | 'max_concurrent_windows'
  | 'llama_parallel'
  | 'pdf_render_dpi'
  | 'vlm_idle_unload_secs'

const ADVANCED_TUNING_FIELDS: ReadonlyArray<{
  key: BudgetNumericKey
  label: string
  min: number
  max: number
  fallback: number
}> = [
  { key: 'processing_window_size', label: '滑动窗口页数', min: 4, max: 64, fallback: 16 },
  { key: 'max_concurrent_windows', label: '并发窗口数', min: 1, max: 2, fallback: 1 },
  { key: 'llama_parallel', label: 'llama.cpp --parallel', min: 1, max: 8, fallback: 2 },
  { key: 'pdf_render_dpi', label: 'PDF 渲染 DPI', min: 72, max: 300, fallback: 168 },
  { key: 'vlm_idle_unload_secs', label: 'VLM 空闲卸载（秒）', min: 15, max: 600, fallback: 90 },
]

function groupLabelFor(p: ProviderProfile): 'local' | 'cn' | 'us' | 'ocr' {
  if (p.kind === 'local') return 'local'
  if (DEDICATED_OCR_IDS.has(p.id)) return 'ocr'
  return p.region === 'cn' ? 'cn' : 'us'
}

const GROUP_META: ReadonlyArray<{ id: 'local' | 'cn' | 'us' | 'ocr'; label: string }> = [
  { id: 'local', label: '本地' },
  { id: 'cn', label: '国内云端' },
  { id: 'us', label: '海外云端' },
  { id: 'ocr', label: '专用 OCR' },
]

export function ServiceHub({
  offlineLock,
  initialTab = 'overview',
  initialProviderId = 'mineru_local',
  typography: typographyProp,
  serviceHubConfig: serviceHubConfigProp,
  onServiceHubConfigChange,
  onOfflineLockChange,
  onOfflineLockSync,
  onActiveCloudCountChange,
  onTypographyChange,
  onSettingsLoaded,
  onSecretsChanged,
  onLibraryRestored,
  onMineruHealthChange,
  onModelsChanged,
  setupNeeded = false,
  onOpenSetup,
}: ServiceHubProps) {
  const desktopConnected = isTauriRuntime()
  const [activeTab, setActiveTab] = useState<ServiceHubTab>(initialTab)
  const [presets, setPresets] = useState<PresetBundle>(FALLBACK_PRESETS)
  const [providers, setProviders] = useState<ProviderProfile[]>(FALLBACK_PROVIDERS)
  const [config, setConfig] = useState<ServiceHubConfig>(() =>
    serviceHubConfigProp
      ? normalizeServiceHubConfig({ ...serviceHubConfigProp, offline_lock: offlineLock })
      : {
          ...FALLBACK_PRESETS.hybrid_fast,
          offline_lock: offlineLock,
        },
  )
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
  const [providerQuery, setProviderQuery] = useState('')
  const [batchDownloadingModels, setBatchDownloadingModels] = useState<Record<string, boolean>>({})
  const [modelPackProgress, setModelPackProgress] = useState<
    Record<string, ModelPackDownloadProgress>
  >({})
  const [fetchedModelsByProvider, setFetchedModelsByProvider] = useState<Record<string, string[]>>(
    {},
  )
  const [testResults, setTestResults] = useState<Record<string, ConnectionTestResult>>({})
  const [testingProviderId, setTestingProviderId] = useState<string | null>(null)
  const [loadError, setLoadError] = useState<string | null>(null)
  const [modelDrafts, setModelDrafts] = useState<Record<string, string>>({})
  const [budgetDrafts, setBudgetDrafts] = useState<Partial<Record<BudgetNumericKey, string>>>({})
  const savedProxy: ProxyConfig = config.proxy ?? DEFAULT_PROXY_CONFIG
  const [proxyModeDraft, setProxyModeDraft] = useState<ProxyMode>(savedProxy.mode)
  const [proxyProtocolDraft, setProxyProtocolDraft] = useState<ProxyProtocol>(savedProxy.protocol)
  const [proxyHostDraft, setProxyHostDraft] = useState<string>(savedProxy.host)
  const [proxyPortDraft, setProxyPortDraft] = useState<string>(String(savedProxy.port || 7890))
  const [proxyUsernameDraft, setProxyUsernameDraft] = useState<string>(savedProxy.username ?? '')
  const [proxyPasswordDraft, setProxyPasswordDraft] = useState<string>('')
  const [proxyValidationError, setProxyValidationError] = useState<string | null>(null)
  const [savingProxy, setSavingProxy] = useState(false)

  useEffect(() => {
    const p = config.proxy ?? DEFAULT_PROXY_CONFIG
    setProxyModeDraft(p.mode)
    setProxyProtocolDraft(p.protocol)
    setProxyHostDraft(p.host)
    setProxyPortDraft(String(p.port || 7890))
    setProxyUsernameDraft(p.username ?? '')
    setProxyValidationError(null)
  }, [config.proxy])

  const batchDownloadingRef = useRef(batchDownloadingModels)
  batchDownloadingRef.current = batchDownloadingModels
  const canceledModelsRef = useRef<Set<string>>(new Set())
  const inFlightFilesByModelRef = useRef<Map<string, Set<string>>>(new Map())
  const batchFileProgressByModelRef = useRef<
    Map<string, Map<string, { downloaded: number; total: number }>>
  >(new Map())
  const batchMetaByModelRef = useRef<
    Map<string, { completedFiles: number; totalFiles: number; expectedTotalBytes: number }>
  >(new Map())
  const modelsRef = useRef(models)
  modelsRef.current = models
  const configRef = useRef(config)
  configRef.current = config
  const lastSyncedExternalConfigRef = useRef<ServiceHubConfig | undefined>(serviceHubConfigProp)
  const appSettingsRef = useRef(appSettings)
  appSettingsRef.current = appSettings
  const persistQueueRef = useRef<Promise<void>>(Promise.resolve())
  const providerListRef = useRef<HTMLDivElement | null>(null)

  const typography = typographyProp ?? localTypography

  function emitConfigChange(next: ServiceHubConfig) {
    lastSyncedExternalConfigRef.current = next
    onServiceHubConfigChange?.(next)
  }

  function recomputeModelPackProgress(modelId: string) {
    const meta = batchMetaByModelRef.current.get(modelId)
    const fileMap = batchFileProgressByModelRef.current.get(modelId)
    if (!meta || !fileMap) return
    let sumDownloaded = 0
    let sumTotal = 0
    for (const entry of fileMap.values()) {
      sumDownloaded += entry.downloaded
      sumTotal += entry.total
    }
    const totalBytes = Math.max(meta.expectedTotalBytes, sumTotal)
    setModelPackProgress((prev) => {
      const existing = prev[modelId]
      const downloadedBytes = Math.max(existing?.downloadedBytes ?? 0, sumDownloaded)
      return {
        ...prev,
        [modelId]: {
          completedFiles: meta.completedFiles,
          totalFiles: meta.totalFiles,
          downloadedBytes,
          totalBytes: Math.max(existing?.totalBytes ?? 0, totalBytes),
        },
      }
    })
  }

  useEffect(() => {
    setActiveTab(initialTab)
  }, [initialTab])

  useEffect(() => {
    setSelectedProviderId(initialProviderId)
  }, [initialProviderId])

  useEffect(() => {
    if (!serviceHubConfigProp || serviceHubConfigProp === lastSyncedExternalConfigRef.current) {
      return
    }
    lastSyncedExternalConfigRef.current = serviceHubConfigProp
    const normalized = normalizeServiceHubConfig(serviceHubConfigProp)
    configRef.current = normalized
    setConfig(normalized)
    if (appSettingsRef.current) {
      const nextSettings = { ...appSettingsRef.current, service_hub: normalized }
      appSettingsRef.current = nextSettings
      setAppSettings(nextSettings)
    }
  }, [serviceHubConfigProp])

  useEffect(() => {
    setConfig((prev) => {
      if (prev.offline_lock === offlineLock) return prev
      const next = { ...prev, offline_lock: offlineLock }
      configRef.current = next
      return next
    })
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
      const fileMap = batchFileProgressByModelRef.current.get(evt.model_id)
      if (!fileMap) return
      const prev = fileMap.get(evt.filename)
      fileMap.set(evt.filename, {
        downloaded: Math.max(prev?.downloaded ?? 0, evt.downloaded_bytes),
        total: evt.total_bytes ?? prev?.total ?? 0,
      })
      recomputeModelPackProgress(evt.model_id)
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
        }
        appSettingsRef.current = normalizedSettings
        configRef.current = normalizedSettings.service_hub
        setAppSettings(normalizedSettings)
        setConfig(normalizedSettings.service_hub)
        emitConfigChange(normalizedSettings.service_hub)
        setLocalTypography(normalizedSettings.typography)
        setPresets({
          local_offline: normalizeServiceHubConfig(presetBundle.local_offline),
          hybrid_fast: normalizeServiceHubConfig(presetBundle.hybrid_fast),
          cloud_lite: normalizeServiceHubConfig(presetBundle.cloud_lite),
        })
        setProviders(providerList)
        setModels(catalog)
        setMemoryReport(budget)
        onOfflineLockSync?.(normalizedSettings.service_hub.offline_lock)
        onSettingsLoaded?.(normalizedSettings)

        const keyIds = Array.from(
          new Set([
            ...providerList
              .map((p) => p.secret_key_id)
              .filter((id): id is string => Boolean(id)),
            PROXY_PASSWORD_SECRET_KEY,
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

  function persistConfig(
    nextConfig: ServiceHubConfig,
    opts?: { successNotice?: string; syncOfflineLock?: boolean; refreshCatalog?: boolean },
  ): Promise<void> {
    configRef.current = nextConfig
    setConfig(nextConfig)
    emitConfigChange(nextConfig)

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
        })
        appSettingsRef.current = saved
        configRef.current = saved.service_hub
        setAppSettings(saved)
        setConfig(saved.service_hub)
        emitConfigChange(saved.service_hub)
        onSettingsLoaded?.(saved)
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
          emitConfigChange(rollback)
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
        const saved = await ipc.saveSettings({ ...latest, typography: next, service_hub: configRef.current })
        appSettingsRef.current = saved
        setAppSettings(saved)
        onSettingsLoaded?.(saved)
      } catch (err: unknown) {
        notify(ipcErrorMessage(err, '保存排版设置失败。'), 'error')
      }
    })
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
      model_id: pickDefaultModelForCapability(
        firstMatch,
        capability,
        firstMatch ? configRef.current.provider_overrides?.[firstMatch.id] : undefined,
      ),
    })
  }

  async function updateNetworkSetting(
    patch: Partial<Pick<ServiceHubConfig, 'model_source' | 'pypi_mirror'>>,
    persistNetwork: () => Promise<ServiceHubConfig>,
    opts: { successMsg: string; errorMsg: string; refreshCatalog?: boolean },
  ) {
    const nextConfig = { ...configRef.current, ...patch }
    configRef.current = nextConfig
    setConfig(nextConfig)
    emitConfigChange(nextConfig)
    if (!desktopConnected) return
    await enqueuePersist(async () => {
      try {
        const updated = await persistNetwork()
        configRef.current = updated
        setConfig(updated)
        emitConfigChange(updated)
        if (appSettingsRef.current) {
          const nextSettings = { ...appSettingsRef.current, service_hub: updated }
          appSettingsRef.current = nextSettings
          setAppSettings(nextSettings)
          onSettingsLoaded?.(nextSettings)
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
          emitConfigChange(rollback)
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

  async function handleSaveKey(keyId: string, value: string) {
    if (!desktopConnected) {
      setKeyStatusMap((prev) => ({ ...prev, [keyId]: true }))
      notify(SERVICE_HUB_COPY.previewModeHint, 'info')
      return
    }
    try {
      const status = await ipc.setSecret(keyId, value)
      setKeyStatusMap((prev) => ({ ...prev, [keyId]: status.configured }))
      onSecretsChanged?.()
      notify(`已加密保存密钥：${keyId}。`, 'ok')
    } catch (err: unknown) {
      notify(ipcErrorMessage(err, '保存密钥失败。'), 'error')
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

  async function handleDownloadModelBatch(
    modelId: string,
    files: ModelCatalogStatus['entry']['default_files'],
  ) {
    if (batchDownloadingRef.current[modelId]) return
    if (files.length === 0) {
      notify('暂无预置下载包，请在本地目录放置权重。', 'info')
      return
    }
    const activeSource = configRef.current.model_source
    if (activeSource === 'local') {
      notify(SERVICE_HUB_COPY.localModeNoRemote, 'info')
      return
    }
    if (offlineLock) {
      notify(STATUS_COPY.offlineBlocked(modelSourceHost(activeSource)), 'error')
      return
    }
    if (!desktopConnected) {
      notify(SERVICE_HUB_COPY.previewModeHint, 'info')
      return
    }
    const catalogItem = modelsRef.current.find((m) => m.entry.id === modelId)
    const displayName = catalogItem?.entry.display_name ?? modelId
    if (activeSource === 'modelscope' && catalogItem && !catalogItem.entry.modelscope_repo) {
      notify(SERVICE_HUB_COPY.modelscopeMissingRepo, 'error')
      return
    }

    canceledModelsRef.current.delete(modelId)
    const inFlightSet = new Set<string>()
    inFlightFilesByModelRef.current.set(modelId, inFlightSet)

    const fileMap = new Map<string, { downloaded: number; total: number }>()
    let expectedTotalBytes = 0
    for (const file of files) {
      const sz = file.size_bytes ?? 0
      expectedTotalBytes += sz
      fileMap.set(file.filename, { downloaded: 0, total: sz })
    }
    batchFileProgressByModelRef.current.set(modelId, fileMap)
    batchMetaByModelRef.current.set(modelId, {
      completedFiles: 0,
      totalFiles: files.length,
      expectedTotalBytes,
    })

    setBatchDownloadingModels((prev) => ({ ...prev, [modelId]: true }))
    setModelPackProgress((prev) => ({
      ...prev,
      [modelId]: {
        completedFiles: 0,
        totalFiles: files.length,
        downloadedBytes: 0,
        totalBytes: expectedTotalBytes,
      },
    }))

    let anySucceeded = false
    let totalBytesWritten = 0
    try {
      await mapPool(files, SETUP_DOWNLOAD_CONCURRENCY, async (file) => {
        if (canceledModelsRef.current.has(modelId)) {
          throw new Error('已取消模型下载。')
        }
        inFlightSet.add(file.filename)
        try {
          const out = await ipc.downloadModel(modelId, file.filename)
          const doneBytes = out.bytes_written || file.size_bytes || 0
          totalBytesWritten += doneBytes
          fileMap.set(file.filename, {
            downloaded: doneBytes,
            total: file.size_bytes ?? doneBytes,
          })
          const meta = batchMetaByModelRef.current.get(modelId)
          if (meta) {
            meta.completedFiles += 1
          }
          recomputeModelPackProgress(modelId)
          anySucceeded = true
          if (canceledModelsRef.current.has(modelId)) {
            throw new Error('已取消模型下载。')
          }
        } finally {
          inFlightSet.delete(file.filename)
        }
      })

      if (!canceledModelsRef.current.has(modelId)) {
        setModels(await ipc.listModelCatalog())
        const sizeNote =
          totalBytesWritten > 0 ? `（${(totalBytesWritten / 1_000_000).toFixed(1)} MB）` : ''
        notify(`下载完成：${displayName}${sizeNote}。`, 'ok')
      }
    } catch (err: unknown) {
      if (canceledModelsRef.current.has(modelId)) {
        notify(`已取消下载：${displayName}。`, 'info')
      } else {
        // Strict no cross-source fallback: surface the error from the selected source directly.
        notify(ipcErrorMessage(err, '下载模型失败。'), 'error')
      }
      if (anySucceeded) {
        try {
          setModels(await ipc.listModelCatalog())
        } catch {
          // Ignore secondary refresh error after failure/cancellation.
        }
      }
    } finally {
      if (anySucceeded) {
        onModelsChanged?.()
        if (isMineruModelId(modelId)) {
          await handleRestartMineruAfterDownload()
        }
      }
      canceledModelsRef.current.delete(modelId)
      inFlightFilesByModelRef.current.delete(modelId)
      batchFileProgressByModelRef.current.delete(modelId)
      batchMetaByModelRef.current.delete(modelId)
      setBatchDownloadingModels((prev) => {
        const next = { ...prev }
        delete next[modelId]
        return next
      })
      setModelPackProgress((prev) => {
        if (!(modelId in prev)) return prev
        const next = { ...prev }
        delete next[modelId]
        return next
      })
    }
  }

  async function handleCancelModelBatch(modelId: string) {
    canceledModelsRef.current.add(modelId)
    if (!desktopConnected) return
    const inFlight = Array.from(inFlightFilesByModelRef.current.get(modelId) ?? [])
    if (inFlight.length === 0) return
    try {
      await Promise.allSettled(
        inFlight.map((filename) => ipc.cancelModelDownload(modelId, filename)),
      )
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

  async function handleRevealModel(modelId: string) {
    if (!desktopConnected) {
      notify(SERVICE_HUB_COPY.previewModeHint, 'info')
      return
    }
    try {
      await ipc.revealModelInFinder(modelId)
    } catch (err: unknown) {
      notify(ipcErrorMessage(err, '在 Finder 中查看模型失败。'), 'error')
    }
  }

  async function handleFetchProviderModels(
    providerId: string,
    draftBaseUrl?: string,
    draftApiKey?: string,
    customHeaders?: Record<string, string>,
  ): Promise<string[]> {
    if (!desktopConnected) {
      throw new Error(SERVICE_HUB_COPY.previewModeHint)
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
        // Keep raw label when URL is malformed.
      }
      throw new Error(STATUS_COPY.offlineBlocked(host))
    }
    const rawList = await ipc.listProviderModels(
      providerId,
      draftBaseUrl?.trim() || null,
      draftApiKey?.trim() || null,
      customHeaders && Object.keys(customHeaders).length > 0 ? customHeaders : null,
    )
    const normalized = Array.from(new Set(rawList.map((m) => m.trim()).filter(Boolean)))
    setFetchedModelsByProvider((prev) => ({ ...prev, [providerId]: normalized }))
    return normalized
  }

  async function handleTestConnection(
    providerId: string,
    draftBaseUrl?: string,
    draft?: ProviderProbeDraft,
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
        configRef.current.provider_overrides?.[providerId]?.base_url ?? profile?.base_url ?? providerId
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
        const list = await ipc.testProviderConnection(providerId, draftBaseUrl, draft ?? null)
        const latencyMs = Math.round(performance.now() - start)
        const text =
          list.length > 0
            ? `连接成功：拉取到 ${list.length} 个模型。`
            : '连接成功，接口未返回模型列表。'
        setTestResults((prev) => ({ ...prev, [providerId]: { ok: true, text, latencyMs } }))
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
    flags: ProviderSaveFlags,
  ) {
    const current = configRef.current
    const profile = providers.find((p) => p.id === providerId)
    const prevOverride = current.provider_overrides?.[providerId]
    const trimmedUrl = baseUrl.trim()
    const trimmedPin = flags.providerPin.trim()
    const hasDefaultModelUpdate = flags.defaultModel !== undefined
    const nextDefaultModel = hasDefaultModelUpdate
      ? flags.defaultModel?.trim() || undefined
      : prevOverride?.default_model?.trim() || undefined
    const nextOverride: ProviderOverride = {
      base_url: trimmedUrl || undefined,
      ...(nextDefaultModel ? { default_model: nextDefaultModel } : {}),
      clear_thinking_enabled: profile?.supports_clear_thinking ? flags.clearThinking : undefined,
      provider_pin: profile?.supports_provider_pin && trimmedPin ? trimmedPin : undefined,
      ...(providerId === 'custom_local' && flags.gatewayProtocol
        ? { gateway_protocol: flags.gatewayProtocol }
        : {}),
      ...(providerId === 'custom_local' &&
      flags.customHeaders &&
      Object.keys(flags.customHeaders).length > 0
        ? { custom_headers: flags.customHeaders }
        : {}),
      ...(providerId === 'custom_local' &&
      flags.extraBody &&
      Object.keys(flags.extraBody).length > 0
        ? { extra_body: flags.extraBody }
        : {}),
    }
    let nextConfig: ServiceHubConfig = {
      ...current,
      provider_overrides: {
        ...(current.provider_overrides ?? {}),
        [providerId]: nextOverride,
      },
    }
    if (hasDefaultModelUpdate) {
      nextConfig = syncCustomGatewayModelToRoutes(
        nextConfig,
        providerId,
        prevOverride?.default_model,
        flags.defaultModel,
      )
    }
    await persistConfig(nextConfig, {
      successNotice: `已保存配置：${profile?.name ?? providerId}。`,
    })
  }

  async function handleSelectProxyMode(mode: ProxyMode) {
    setProxyModeDraft(mode)
    setProxyValidationError(null)
    if (mode === 'custom') return
    const current = configRef.current
    const prevProxy = current.proxy ?? DEFAULT_PROXY_CONFIG
    const nextProxy: ProxyConfig = {
      ...prevProxy,
      mode,
    }
    await persistConfig(
      { ...current, proxy: nextProxy },
      {
        successNotice: mode === 'direct' ? '已切换为直连模式。' : '已切换为跟随系统代理。',
      },
    )
  }

  async function handleSaveCustomProxy() {
    const validated = validateCustomProxyDraft(proxyHostDraft, proxyPortDraft)
    if (validated.error) {
      setProxyValidationError(validated.error)
      return
    }
    setProxyValidationError(null)
    setSavingProxy(true)
    try {
      const password = proxyPasswordDraft.trim()
      if (password) {
        if (desktopConnected) {
          const status = await ipc.setSecret(PROXY_PASSWORD_SECRET_KEY, password)
          setKeyStatusMap((prev) => ({ ...prev, [PROXY_PASSWORD_SECRET_KEY]: status.configured }))
        } else {
          setKeyStatusMap((prev) => ({ ...prev, [PROXY_PASSWORD_SECRET_KEY]: true }))
        }
        setProxyPasswordDraft('')
      }
      const trimmedUser = proxyUsernameDraft.trim()
      const nextProxy: ProxyConfig = {
        mode: 'custom',
        protocol: proxyProtocolDraft,
        host: validated.host,
        port: validated.port,
        ...(trimmedUser ? { username: trimmedUser } : { username: null }),
      }
      await persistConfig(
        { ...configRef.current, proxy: nextProxy },
        {
          successNotice: `已保存自定义代理（${proxyProtocolDraft.toUpperCase()} ${validated.host}:${validated.port}）。`,
        },
      )
    } catch (err: unknown) {
      notify(ipcErrorMessage(err, '保存代理设置失败。'), 'error')
    } finally {
      setSavingProxy(false)
    }
  }

  async function handleClearProxyPassword() {
    await handleDeleteKey(PROXY_PASSWORD_SECRET_KEY)
    setProxyPasswordDraft('')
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
    if (!q) return providers
    return providers.filter(
      (p) =>
        p.name.toLowerCase().includes(q) ||
        p.id.toLowerCase().includes(q) ||
        p.protocol.toLowerCase().includes(q),
    )
  }, [providers, providerQuery])

  const groupedProviders = useMemo(() => {
    return GROUP_META.map((g) => ({
      ...g,
      items: filteredProviders.filter((p) => groupLabelFor(p) === g.id),
    })).filter((g) => g.items.length > 0)
  }, [filteredProviders])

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

  const selectedProvider = providerById.get(selectedProviderId) ?? providers[0]
  const cloudCount = useMemo(() => computeActiveCloudCount(config), [config])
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
    <div className="mx-auto w-full max-w-5xl space-y-5 pb-10" data-testid="service-hub">
      {/* Header */}
      <div className="flex flex-wrap items-start justify-between gap-4">
        <div className="space-y-1">
          <h1 className="text-lg font-semibold tracking-tight text-ink">
            {SERVICE_HUB_COPY.heading}
          </h1>
          <p className="text-xs text-ink-secondary">{SERVICE_HUB_COPY.subtitle}</p>
        </div>
        <div className="flex items-center gap-2">
          <Badge tone={cloudCount > 0 ? 'amber' : 'neutral'}>
            {STATUS_COPY.activeCloudBadge(cloudCount)}
          </Badge>
          <Badge tone="neutral">{config.memory_budget.device_profile}</Badge>
        </div>
      </div>

      {loadError && (
        <div
          role="alert"
          className="rounded-md border border-amber-highlight/40 bg-amber-soft px-3.5 py-2 text-xs text-ink"
        >
          {loadError}
        </div>
      )}

      {/* 5 Progressive-Disclosure Tabs */}
      <Tabs
        value={activeTab}
        onValueChange={(v) => setActiveTab(v as ServiceHubTab)}
        className="space-y-5"
      >
        <TabsList aria-label="设置分类">
          {SERVICE_HUB_TABS.map((t) => (
            <TabsTab key={t.id} value={t.id} data-testid={`settings-tab-${t.id}`}>
              {t.label}
            </TabsTab>
          ))}
        </TabsList>

        {/* Tab 1: Presets & Overview */}
        <TabsPanel value="overview" className="space-y-4">
          <section className="rounded-lg border border-hairline bg-surface p-4 space-y-4">
            <div className="flex flex-wrap items-start justify-between gap-3">
              <div className="space-y-1">
                <h2 className="text-xs font-semibold text-ink">{SERVICE_HUB_COPY.presetsTitle}</h2>
                <p className="text-[11px] text-ink-muted">一键切换 8 项能力的本地/云端组合，保留已填写的密钥与目录。</p>
              </div>
              <div className="flex items-center gap-2.5 rounded-md border border-hairline bg-surface-elevated px-3 py-2">
                {offlineLock ? (
                  <Lock className="h-3.5 w-3.5 text-status-ok" aria-hidden="true" />
                ) : (
                  <LockOpen className="h-3.5 w-3.5 text-ink-muted" aria-hidden="true" />
                )}
                <div className="text-xs">
                  <div className="font-medium text-ink">
                    {offlineLock ? STATUS_COPY.offlineLockOn : STATUS_COPY.offlineLockOff}
                  </div>
                  <div className="text-[11px] text-ink-muted">{SERVICE_HUB_COPY.neverEscalate}</div>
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

            <div className="grid grid-cols-1 gap-2.5 sm:grid-cols-2 lg:grid-cols-4">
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
                      'flex min-w-0 flex-col items-start rounded-lg border p-3 text-left transition-colors focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-accent-blue cursor-pointer',
                      active
                        ? 'border-selected-border bg-selected-bg ring-1 ring-selected-ring'
                        : 'border-hairline bg-surface-elevated hover:border-ink-muted',
                    )}
                  >
                    <span className="flex w-full items-center justify-between gap-1.5">
                      <span
                        className={cn(
                          'text-xs font-semibold',
                          active ? 'text-selected-ink' : 'text-ink',
                        )}
                      >
                        {preset.label}
                      </span>
                      {active && (
                        <Check
                          className="h-3.5 w-3.5 shrink-0 text-selected-ink"
                          aria-hidden="true"
                        />
                      )}
                    </span>
                    <span className="mt-1 block w-full break-words text-[11px] leading-relaxed text-ink-secondary">
                      {preset.description}
                    </span>
                  </button>
                )
              })}
            </div>
          </section>

          {/* Dynamic Unified Memory Budget Bar */}
          <section className="rounded-lg border border-hairline bg-surface p-4 space-y-2.5">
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
              className="relative h-2.5 w-full overflow-hidden rounded-full border border-hairline bg-surface-elevated"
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
                className="absolute bottom-0 top-0 -translate-x-1/2"
                style={{ left: `${safePct}%` }}
              >
                <Tooltip
                  content={`${(safeMb / 1024).toFixed(1)} GB 安全线`}
                  side="top"
                  className="h-full"
                >
                  <span className="flex h-full w-2 items-stretch justify-center">
                    <span className="h-full w-px bg-amber-highlight/80" />
                  </span>
                </Tooltip>
              </div>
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

          <section className="rounded-lg border border-hairline bg-surface p-4 space-y-3">
            <div className="flex flex-wrap items-start justify-between gap-3">
              <div className="space-y-1">
                <h2 className="text-xs font-semibold text-ink">本地解析准备</h2>
                <p className="text-[11px] text-ink-muted">
                  首次使用先安装 MinerU 4.5.6，再下载模型。默认优先使用 Hugging Face 下载源与阿里云 PyPI 镜像，可按需切换。
                </p>
              </div>
              {setupNeeded && onOpenSetup && (
                <Button size="sm" variant="default" onClick={onOpenSetup} data-testid="open-setup">
                  完成本地解析设置
                </Button>
              )}
            </div>
            <div className="space-y-2">
              <ModelSourceSelector
                value={config.model_source}
                onChange={(src) => void handleModelSourceChange(src)}
                testIdPrefix="overview-model-source"
              />
              <PypiMirrorSelector
                value={config.pypi_mirror ?? 'aliyun'}
                onChange={(mirror) => void handlePypiMirrorChange(mirror)}
                testIdPrefix="overview-pypi-mirror"
              />
            </div>
          </section>

          {/* Global Network Proxy Card */}
          <section
            className="rounded-lg border border-hairline bg-surface p-4 space-y-3"
            data-testid="proxy-settings-section"
          >
            <div className="flex flex-wrap items-start justify-between gap-2">
              <div className="space-y-1">
                <div className="flex items-center gap-2">
                  <Globe className="h-3.5 w-3.5 text-accent-blue" aria-hidden="true" />
                  <h2 className="text-xs font-semibold text-ink">{SERVICE_HUB_COPY.proxyTitle}</h2>
                  <Badge tone={savedProxy.mode === 'custom' ? 'blue' : 'neutral'}>
                    {savedProxy.mode === 'direct'
                      ? '直连'
                      : savedProxy.mode === 'system'
                        ? '跟随系统'
                        : savedProxy.protocol === 'socks5'
                          ? 'SOCKS5 代理'
                          : 'HTTP 代理'}
                  </Badge>
                </div>
                <p className="text-[11px] text-ink-muted">{SERVICE_HUB_COPY.proxySubtitle}</p>
              </div>
            </div>

            <div
              className="grid grid-cols-1 gap-2 sm:grid-cols-3"
              role="radiogroup"
              aria-label={SERVICE_HUB_COPY.proxyTitle}
            >
              {(
                [
                  {
                    id: 'direct' as const,
                    label: '直连',
                    note: '忽略系统代理与环境变量，直接发起网络请求',
                  },
                  {
                    id: 'system' as const,
                    label: '系统代理',
                    note: '跟随 macOS 系统网络代理与环境变量设置',
                  },
                  {
                    id: 'custom' as const,
                    label: '自定义代理',
                    note: '手动指定 HTTP 或 SOCKS5 代理服务器',
                  },
                ] as const
              ).map((opt) => {
                const active = proxyModeDraft === opt.id
                return (
                  <button
                    key={opt.id}
                    type="button"
                    role="radio"
                    aria-checked={active}
                    data-testid={`proxy-mode-${opt.id}`}
                    onClick={() => void handleSelectProxyMode(opt.id)}
                    className={cn(
                      'flex cursor-pointer flex-col items-start rounded-lg border p-2.5 text-left transition-colors focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-accent-blue',
                      active
                        ? 'border-selected-border bg-selected-bg ring-1 ring-selected-ring'
                        : 'border-hairline bg-surface-elevated hover:border-ink-muted',
                    )}
                  >
                    <span className="flex w-full items-center justify-between gap-1.5">
                      <span
                        className={cn(
                          'text-xs font-semibold',
                          active ? 'text-selected-ink' : 'text-ink',
                        )}
                      >
                        {opt.label}
                      </span>
                      {active && (
                        <Check
                          className="h-3.5 w-3.5 shrink-0 text-selected-ink"
                          aria-hidden="true"
                        />
                      )}
                    </span>
                    <span className="mt-0.5 text-[11px] leading-relaxed text-ink-secondary">
                      {opt.note}
                    </span>
                  </button>
                )
              })}
            </div>

            {proxyModeDraft === 'custom' && (
              <div className="space-y-3 rounded-md border border-hairline bg-surface-elevated p-3">
                <div className="grid gap-3 sm:grid-cols-[auto_minmax(0,1fr)_110px]">
                  <div className="space-y-1 text-xs">
                    <span className="block text-ink-secondary">代理协议</span>
                    <div className="flex gap-1.5" role="radiogroup" aria-label="代理协议">
                      {(
                        [
                          { id: 'http' as const, label: 'HTTP' },
                          { id: 'socks5' as const, label: 'SOCKS5' },
                        ] as const
                      ).map((p) => {
                        const active = proxyProtocolDraft === p.id
                        return (
                          <Button
                            key={p.id}
                            size="sm"
                            variant={active ? 'selected' : 'secondary'}
                            role="radio"
                            aria-checked={active}
                            data-testid={`proxy-protocol-${p.id}`}
                            onClick={() => setProxyProtocolDraft(p.id)}
                          >
                            {p.label}
                          </Button>
                        )
                      })}
                    </div>
                  </div>

                  <label className="space-y-1 text-xs">
                    <span className="block text-ink-secondary">代理主机</span>
                    <input
                      type="text"
                      value={proxyHostDraft}
                      onChange={(e) => {
                        setProxyHostDraft(e.target.value)
                        if (proxyValidationError) setProxyValidationError(null)
                      }}
                      placeholder="127.0.0.1"
                      aria-label="代理主机"
                      data-testid="proxy-host-input"
                      className="w-full rounded-md border border-hairline bg-surface px-2.5 py-1.5 font-mono text-xs text-ink placeholder:text-ink-muted focus:border-accent-blue focus:outline-none"
                    />
                  </label>

                  <label className="space-y-1 text-xs">
                    <span className="block text-ink-secondary">代理端口</span>
                    <input
                      type="number"
                      min={1}
                      max={65535}
                      value={proxyPortDraft}
                      onChange={(e) => {
                        setProxyPortDraft(e.target.value)
                        if (proxyValidationError) setProxyValidationError(null)
                      }}
                      placeholder="7890"
                      aria-label="代理端口"
                      data-testid="proxy-port-input"
                      className="w-full rounded-md border border-hairline bg-surface px-2.5 py-1.5 font-mono text-xs text-ink placeholder:text-ink-muted focus:border-accent-blue focus:outline-none"
                    />
                  </label>
                </div>

                <div className="space-y-1.5 border-t border-hairline/70 pt-2.5">
                  <span className="block text-[11px] font-medium text-ink-secondary">
                    认证（可选）
                  </span>
                  <div className="grid gap-2.5 sm:grid-cols-2">
                    <input
                      type="text"
                      value={proxyUsernameDraft}
                      onChange={(e) => setProxyUsernameDraft(e.target.value)}
                      placeholder="用户名（可选）"
                      aria-label="代理用户名"
                      data-testid="proxy-username-input"
                      className="w-full rounded-md border border-hairline bg-surface px-2.5 py-1.5 font-mono text-xs text-ink placeholder:text-ink-muted focus:border-accent-blue focus:outline-none"
                    />
                    <div className="flex items-center gap-1.5">
                      <input
                        type="password"
                        value={proxyPasswordDraft}
                        onChange={(e) => setProxyPasswordDraft(e.target.value)}
                        placeholder={
                          keyStatusMap[PROXY_PASSWORD_SECRET_KEY]
                            ? '已加密保存（留空保持不变）'
                            : '密码（可选，加密存储）'
                        }
                        aria-label="代理密码"
                        data-testid="proxy-password-input"
                        className="min-w-0 flex-1 rounded-md border border-hairline bg-surface px-2.5 py-1.5 font-mono text-xs text-ink placeholder:text-ink-muted focus:border-accent-blue focus:outline-none"
                      />
                      {keyStatusMap[PROXY_PASSWORD_SECRET_KEY] && (
                        <Button
                          size="sm"
                          variant="ghost"
                          data-testid="proxy-clear-password-btn"
                          onClick={() => void handleClearProxyPassword()}
                        >
                          <Trash2 className="h-3.5 w-3.5" aria-hidden="true" />
                          <span>{SERVICE_HUB_COPY.proxyClearPassword}</span>
                        </Button>
                      )}
                    </div>
                  </div>
                </div>

                {proxyValidationError && (
                  <p
                    role="alert"
                    data-testid="proxy-validation-error"
                    className="text-[11px] text-status-warn"
                  >
                    {proxyValidationError}
                  </p>
                )}

                <div className="flex justify-end">
                  <Button
                    size="sm"
                    variant="default"
                    disabled={savingProxy}
                    data-testid="proxy-save-btn"
                    onClick={() => void handleSaveCustomProxy()}
                  >
                    {SERVICE_HUB_COPY.proxySave}
                  </Button>
                </div>
              </div>
            )}
          </section>

          {/* Local MinerU Process Card */}
          <section className="flex flex-wrap items-center justify-between gap-3 rounded-lg border border-hairline bg-surface p-4">
            <div className="min-w-0 flex-1 space-y-1">
              <div className="flex flex-wrap items-center gap-2 text-xs font-semibold text-ink">
                <span>MinerU 4.5.6 本地服务</span>
                <Badge tone={mineruHealth?.reachable ? 'ok' : 'neutral'} data-testid="mineru-status-badge">
                  {mineruHealth?.reachable
                    ? `运行中${mineruHealth.version ? ` · ${mineruHealth.version}` : ''}`
                    : !mineruHealth
                      ? '未检测'
                      : mineruHealth.status === 'stopped'
                        ? '已停止'
                        : '未启动'}
                </Badge>
              </div>
              <p className="font-mono text-[11px] text-ink-muted">
                {mineruHealth?.endpoint ?? 'http://127.0.0.1:8000/v1'} · 小模型 ONNX + 可选 VLM 精排
              </p>
              {mineruHealth &&
                !mineruHealth.reachable &&
                mineruHealth.status &&
                mineruHealth.status !== 'stopped' && (
                  <p
                    data-testid="mineru-status-detail"
                    className="break-words text-[11px] text-ink-secondary"
                  >
                    {mineruHealth.status}
                  </p>
                )}
            </div>
            <div className="flex shrink-0 items-center gap-1.5">
              <Button size="sm" variant="secondary" disabled={mineruBusy} onClick={() => void handleMineruAction('check')}>
                <RefreshCw className="h-3.5 w-3.5" aria-hidden="true" />
                检查状态
              </Button>
              <Button size="sm" variant="default" disabled={mineruBusy} onClick={() => void handleMineruAction('start')}>
                <Play className="h-3.5 w-3.5" aria-hidden="true" />
                启动
              </Button>
              <Button size="sm" variant="ghost" disabled={mineruBusy} onClick={() => void handleMineruAction('stop')}>
                <Square className="h-3.5 w-3.5" aria-hidden="true" />
                停止
              </Button>
            </div>
          </section>

          {!desktopConnected && (
            <p className="text-[11px] text-ink-muted">{SERVICE_HUB_COPY.previewModeHint}</p>
          )}
        </TabsPanel>

        {/* Tab 2: 8-Row Capability Routing Matrix */}
        <TabsPanel value="routing" className="space-y-4">
          <section className="overflow-hidden rounded-lg border border-hairline bg-surface">
            <div className="flex items-center justify-between border-b border-hairline px-4 py-3">
              <h2 className="text-xs font-semibold text-ink">{SERVICE_HUB_COPY.routingTitle}</h2>
              <span className="text-[11px] text-ink-muted">修改立即生效并自动切换至自定义组合</span>
            </div>

            <div className="divide-y divide-hairline">
              {config.routes.map((r) => {
                const meta = CAPABILITY_META[r.capability]
                const eligibleProviders = providers.filter(
                  (p) =>
                    (r.target === 'local' || r.target === 'cloud') &&
                    p.kind === r.target &&
                    p.capabilities.includes(r.capability),
                )
                const activeProvider = r.provider_id ? providerById.get(r.provider_id) : undefined
                const draftKey = r.capability
                const modelValue =
                  draftKey in modelDrafts ? modelDrafts[draftKey] : r.model_id ?? ''

                const targetOptions: Array<{ value: RouteTargetKind; label: string }> = [
                  { value: 'local', label: '本地' },
                  { value: 'cloud', label: '云端' },
                  ...(r.capability !== 'chat'
                    ? [{ value: 'follow_chat' as const, label: SERVICE_HUB_COPY.followChat }]
                    : []),
                  { value: 'disabled', label: SERVICE_HUB_COPY.disabled },
                ]

                return (
                  <div
                    key={r.capability}
                    className="grid items-center gap-2.5 px-4 py-3 md:grid-cols-[minmax(156px,1.15fr)_112px_minmax(152px,1.05fr)_minmax(144px,1fr)_80px]"
                    data-testid={`route-row-${r.capability}`}
                  >
                    <div className="min-w-0 space-y-0.5">
                      <div className="text-xs font-medium text-ink">{meta.label}</div>
                      <div className="text-[11px] text-ink-muted">{meta.note}</div>
                    </div>

                    <div className="min-w-0">
                      <Select
                        ariaLabel={`${meta.label}运行位置`}
                        size="sm"
                        className="w-full"
                        value={r.target}
                        options={targetOptions}
                        onValueChange={(next) => handleTargetChange(r.capability, next)}
                      />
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
                              : eligibleProviders.map((p) => ({ value: p.id, label: p.name }))
                          }
                          onValueChange={(pid) => {
                            const matched = providers.find((p) => p.id === pid)
                            setModelDrafts((prev) => {
                              const next = { ...prev }
                              delete next[draftKey]
                              return next
                            })
                            handleUpdateRoute(r.capability, {
                              provider_id: pid || null,
                              model_id: pickDefaultModelForCapability(
                                matched,
                                r.capability,
                                matched ? configRef.current.provider_overrides?.[matched.id] : undefined,
                              ),
                            })
                          }}
                        />
                      )}
                    </div>

                    <div className="min-w-0">
                      {r.enabled && activeProvider && activeProvider.id !== 'mdx_local' ? (
                        <>
                          <input
                            type="text"
                            list={`models-${r.capability}`}
                            aria-label={`${meta.label}模型`}
                            value={modelValue}
                            placeholder="输入或选择模型 ID"
                            onChange={(e) =>
                              setModelDrafts((prev) => ({ ...prev, [draftKey]: e.target.value }))
                            }
                            onBlur={(e) => {
                              const val = e.target.value.trim()
                              setModelDrafts((prev) => {
                                const next = { ...prev }
                                delete next[draftKey]
                                return next
                              })
                              if ((r.model_id ?? '') !== val) {
                                handleUpdateRoute(r.capability, { model_id: val || null })
                              }
                            }}
                            onKeyDown={(e) => {
                              if (e.key === 'Enter') {
                                if (e.nativeEvent.isComposing || e.keyCode === 229) return
                                e.currentTarget.blur()
                              }
                            }}
                            className="h-7 w-full rounded-md border border-hairline bg-surface-elevated px-2 font-mono text-[11px] text-ink placeholder:text-ink-muted focus:border-accent-blue focus:outline-none"
                          />
                          <datalist id={`models-${r.capability}`}>
                            {Array.from(
                              new Set([
                                ...(config.provider_overrides?.[activeProvider.id]?.default_model
                                  ? [
                                      config.provider_overrides[activeProvider.id].default_model!.trim(),
                                    ]
                                  : []),
                                ...(fetchedModelsByProvider[activeProvider.id] ?? []),
                                ...filterModelsForCapability(
                                  activeProvider.default_models,
                                  r.capability,
                                ),
                              ]),
                            )
                              .filter(Boolean)
                              .map((m) => (
                                <option key={m} value={m} />
                              ))}
                          </datalist>
                        </>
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
          </section>
        </TabsPanel>

        {/* Tab 3: Grouped, Searchable Provider Pool + Modular ProviderEditor */}
        <TabsPanel value="providers" className="space-y-4">
          <div className="grid gap-4 md:grid-cols-[248px_minmax(0,1fr)] lg:grid-cols-[276px_minmax(0,1fr)]">
            <aside className="flex flex-col gap-2.5 rounded-lg border border-hairline bg-surface p-2.5">
              <div className="relative">
                <Search
                  className="pointer-events-none absolute left-2.5 top-1/2 h-3.5 w-3.5 -translate-y-1/2 text-ink-muted"
                  aria-hidden="true"
                />
                <input
                  type="search"
                  value={providerQuery}
                  onChange={(e) => setProviderQuery(e.target.value)}
                  placeholder="筛选供应商或协议"
                  aria-label="筛选供应商"
                  className="h-8 w-full rounded-md border border-hairline bg-canvas pl-8 pr-2 text-xs text-ink placeholder:text-ink-muted focus:border-accent-blue focus:outline-none"
                />
              </div>

              <div
                ref={providerListRef}
                role="tablist"
                aria-label={SERVICE_HUB_COPY.poolTitle}
                aria-orientation="vertical"
                className="folio-scroll max-h-52 space-y-4 overflow-y-auto pr-0.5 md:max-h-[480px] lg:max-h-[560px]"
              >
                {groupedProviders.map((group, groupIdx) => (
                  <div
                    key={group.id}
                    className={cn(
                      'space-y-1.5',
                      groupIdx > 0 && 'border-t border-hairline/70 pt-3',
                    )}
                  >
                    <div className="flex items-center justify-between px-2 py-0.5 text-[11px] font-semibold tracking-wide text-ink-secondary">
                      <span>{group.label}</span>
                      <span className="font-mono text-[10px] font-medium text-ink-muted tabular-nums">
                        {group.items.length}
                      </span>
                    </div>
                    <div
                      data-testid={`provider-group-items-${group.id}`}
                      className="ml-3 border-l border-hairline pl-3.5 space-y-1"
                    >
                      {group.items.map((p) => {
                        const active = p.id === selectedProvider.id
                        const flatIdx = flatIdxById.get(p.id) ?? 0
                        const isNoKeyCloud =
                          p.kind === 'cloud' && !p.requires_api_key && !p.secret_key_id
                        const configured =
                          p.id === 'custom_local'
                            ? Boolean(
                                (config.provider_overrides?.[p.id]?.base_url ?? p.base_url).trim(),
                              )
                            : p.kind === 'local'
                              ? Boolean(localProviderInstalled.get(p.id)) ||
                                (p.id === 'mineru_local' && Boolean(mineruHealth?.reachable))
                              : !p.requires_api_key ||
                                Boolean(p.secret_key_id && keyStatusMap[p.secret_key_id])
                        const statusTooltip = isNoKeyCloud
                          ? '已就绪 · 无需 API Key'
                          : configured
                            ? '已配置'
                            : '未配置'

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
                              'relative flex w-full cursor-pointer items-center justify-between gap-2 rounded-md border px-2.5 py-1.5 text-left text-xs transition-colors focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-accent-blue',
                              active
                                ? 'border-selected-border bg-selected-bg font-semibold text-selected-ink shadow-xs'
                                : 'border-transparent text-ink-secondary hover:bg-surface-elevated hover:text-ink',
                            )}
                          >
                            {active && (
                              <span
                                aria-hidden="true"
                                className="pointer-events-none absolute bottom-1.5 left-0.5 top-1.5 w-[2.5px] rounded-full bg-accent-blue"
                              />
                            )}
                            <span className="truncate">{p.name}</span>
                            <Tooltip content={statusTooltip} side="right">
                              <span
                                data-testid={`provider-status-${p.id}`}
                                data-configured={configured ? 'true' : 'false'}
                                className={cn(
                                  'h-2 w-2 shrink-0 rounded-full',
                                  configured ? 'bg-status-ok' : 'bg-hairline',
                                )}
                                aria-hidden="true"
                              />
                            </Tooltip>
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
                keyConfigured={Boolean(
                  selectedProvider.secret_key_id && keyStatusMap[selectedProvider.secret_key_id],
                )}
                modelDir={config.model_dir}
                modelSource={config.model_source}
                models={scopedModels}
                offlineLock={offlineLock}
                cachedModels={fetchedModelsByProvider[selectedProvider.id]}
                downloadingModels={batchDownloadingModels}
                modelPackProgress={modelPackProgress}
                connectionTestResult={testResults[selectedProvider.id] ?? null}
                testingConnection={testingProviderId === selectedProvider.id}
                onOpenModelDir={handleOpenModelDir}
                onRevealModel={handleRevealModel}
                onModelSourceChange={(src) => void handleModelSourceChange(src)}
                onSaveKey={handleSaveKey}
                onDeleteKey={handleDeleteKey}
                onSaveConfig={handleSaveProviderConfig}
                onFetchModels={handleFetchProviderModels}
                onDownloadModelPack={handleDownloadModelBatch}
                onCancelModelPack={handleCancelModelBatch}
                onAfterModelBatchDownload={async (modelId) => {
                  if (isMineruModelId(modelId)) {
                    await handleRestartMineruAfterDownload()
                  }
                }}
                onTestConnection={handleTestConnection}
              />
            </div>
          </div>
        </TabsPanel>

        {/* Tab 4: Reader Typography, Parse Defaults & Guardrails */}
        <TabsPanel value="typography" className="space-y-4">
          <section className="rounded-lg border border-hairline bg-surface p-5 space-y-4">
            <h2 className="text-sm font-semibold text-ink">阅读与排版</h2>
            <div className="grid gap-4 sm:grid-cols-2 lg:grid-cols-3">
              <div className="space-y-1.5 text-xs">
                <span className="text-ink-secondary">默认字体</span>
                <div className="flex gap-1.5">
                  {(['sans', 'serif'] as const).map((f) => (
                    <Button
                      key={f}
                      size="sm"
                      variant={typography.font_family === f ? 'selected' : 'secondary'}
                      aria-pressed={typography.font_family === f}
                      onClick={() => handleTypographyPatch({ font_family: f })}
                      className="flex-1"
                    >
                      {FONT_LABELS[f]}
                    </Button>
                  ))}
                </div>
              </div>

              <div className="space-y-1.5 text-xs">
                <span className="text-ink-secondary">默认视图</span>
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
                <label key={s.key} className="space-y-1.5 text-xs">
                  <span className="flex justify-between text-ink-secondary tabular-nums">
                    <span>{s.label}</span>
                    <span>{s.display}</span>
                  </span>
                  <input
                    type="range"
                    min={s.min}
                    max={s.max}
                    step={s.step}
                    value={typography[s.key]}
                    onChange={(e) => handleTypographyPatch({ [s.key]: Number(e.target.value) })}
                    className="w-full"
                  />
                </label>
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

          <section className="rounded-lg border border-hairline bg-surface p-5 space-y-4">
            <h2 className="text-sm font-semibold text-ink">解析默认档与护栏</h2>
            <div className="grid gap-4 sm:grid-cols-3">
              <div className="space-y-1.5 text-xs">
                <span className="text-ink-secondary">默认解析档位</span>
                <Select
                  ariaLabel="默认解析档位"
                  value={normalizeParseTier(config.default_parse_tier)}
                  className="w-full"
                  options={PARSE_TIERS.map((t) => ({
                    value: t,
                    label: TIER_META[t].label,
                  }))}
                  onValueChange={(default_parse_tier) =>
                    void persistConfig(withSyncedParseTier(configRef.current, default_parse_tier))
                  }
                />
              </div>

              <div className="space-y-1.5 text-xs">
                <span className="text-ink-secondary">默认解析模式</span>
                <Select
                  ariaLabel="默认解析模式"
                  value={config.default_parse_mode}
                  className="w-full"
                  options={(['auto', 'txt', 'ocr'] as ParseMode[]).map((m) => ({
                    value: m,
                    label: MODE_META[m].label,
                  }))}
                  onValueChange={(default_parse_mode) =>
                    void persistConfig({ ...configRef.current, default_parse_mode })
                  }
                />
              </div>

              <div className="space-y-1.5 text-xs">
                <span className="text-ink-secondary">失败回退策略</span>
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
              </div>
            </div>

            <div className="divide-y divide-hairline border-t border-hairline">
              {[
                {
                  label: '图表语义分析',
                  note: '解析时提取图表标题与描述，增加少量 VLM 耗时。',
                  checked: config.image_analysis_enabled,
                  onChange: (v: boolean) =>
                    void persistConfig({ ...configRef.current, image_analysis_enabled: v }),
                },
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
        <TabsPanel value="advanced" className="space-y-4">
          <details className="rounded-lg border border-hairline bg-surface p-4">
            <summary className="flex cursor-pointer items-center gap-2 text-xs font-semibold text-ink select-none">
              <SlidersHorizontal className="h-3.5 w-3.5 text-accent-blue" aria-hidden="true" />
              <span>
                MinerU / {memoryReport?.device_profile ?? config.memory_budget.device_profile} 性能调参
              </span>
            </summary>
            <div className="mt-4 grid gap-4 sm:grid-cols-2 lg:grid-cols-3 text-xs">
              {ADVANCED_TUNING_FIELDS.map((f) => {
                const draftValue =
                  f.key in budgetDrafts ? budgetDrafts[f.key] ?? '' : String(config.memory_budget[f.key])
                return (
                  <label key={f.key} className="space-y-1">
                    <span className="text-ink-secondary">{f.label}</span>
                    <input
                      type="number"
                      min={f.min}
                      max={f.max}
                      value={draftValue}
                      onChange={(e) =>
                        setBudgetDrafts((prev) => ({ ...prev, [f.key]: e.target.value }))
                      }
                      onBlur={(e) => {
                        const clamped = clampBudgetInt(e.target.value, f.min, f.max, f.fallback)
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
                      className="h-8 w-full rounded-md border border-hairline bg-canvas px-2.5 font-mono text-ink"
                    />
                  </label>
                )
              })}
              <div className="flex items-center justify-between gap-2 pt-4">
                <span className="text-ink-secondary">低分扫描页自动超分</span>
                <Switch
                  aria-label="低分扫描页自动超分"
                  checked={config.memory_budget.auto_upscale}
                  onCheckedChange={(v) => updateBudgetField('auto_upscale', v)}
                />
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

import { Cpu, Lock, LockOpen, ShieldCheck } from 'lucide-react'
import { useEffect, useRef, useState } from 'react'
import { Badge } from '@/components/ui/badge'
import { Button } from '@/components/ui/button'
import { Switch } from '@/components/ui/switch'
import {
  CAPABILITY_META,
  MODEL_SOURCE_META,
  PRESET_META,
  SERVICE_HUB_COPY,
  STATUS_COPY,
} from '@/lib/copy'
import {
  ipc,
  isTauriRuntime,
  type AppSettings,
  type CapabilityId,
  type CapabilityRoute,
  type MemoryBudgetReport,
  type ModelCatalogStatus,
  type ModelSource,
  type PresetBundle,
  type PresetId,
  type ProviderOverride,
  type ProviderProfile,
  type RouteTargetKind,
  type ServiceHubConfig,
} from '@/lib/ipc'
import { cn } from '@/lib/utils'
import {
  computeActiveCloudCount,
  computeDynamicMemoryMb,
  FALLBACK_MODELS,
  FALLBACK_PRESETS,
  FALLBACK_PROVIDERS,
} from './defaults'
import { ProviderEditor } from './ProviderEditor'
import { SystemToolsSection } from './SystemToolsSection'

export interface ServiceHubProps {
  offlineLock: boolean
  onOfflineLockChange: (locked: boolean) => void | Promise<void>
  /** Pure React state sync setter (does NOT invoke IPC write). */
  onOfflineLockSync?: (locked: boolean) => void
  onActiveCloudCountChange: (count: number) => void
}

export function modelSourceHost(source: ModelSource): string {
  return MODEL_SOURCE_META.find((s) => s.id === source)?.endpoint ?? 'huggingface.co'
}

export function ServiceHub({
  offlineLock,
  onOfflineLockChange,
  onOfflineLockSync,
  onActiveCloudCountChange,
}: ServiceHubProps) {
  const desktopConnected = isTauriRuntime()
  const [presets, setPresets] = useState<PresetBundle>(FALLBACK_PRESETS)
  const [providers, setProviders] = useState<ProviderProfile[]>(FALLBACK_PROVIDERS)
  const [config, setConfig] = useState<ServiceHubConfig>(() => ({
    ...FALLBACK_PRESETS.hybrid_fast,
    offline_lock: offlineLock,
  }))
  const [appSettings, setAppSettings] = useState<AppSettings | null>(null)
  const [models, setModels] = useState<ModelCatalogStatus[]>(FALLBACK_MODELS)
  const [keyStatusMap, setKeyStatusMap] = useState<Record<string, boolean>>({})
  const [memoryReport, setMemoryReport] = useState<MemoryBudgetReport | null>(null)
  const [selectedProviderId, setSelectedProviderId] = useState<string>('mineru_local')
  const [notice, setNotice] = useState<string | null>(null)

  const configRef = useRef(config)
  configRef.current = config
  const appSettingsRef = useRef(appSettings)
  appSettingsRef.current = appSettings
  const persistQueueRef = useRef<Promise<void>>(Promise.resolve())

  useEffect(() => {
    setConfig((prev) =>
      prev.offline_lock === offlineLock ? prev : { ...prev, offline_lock: offlineLock },
    )
  }, [offlineLock])

  useEffect(() => {
    onActiveCloudCountChange(computeActiveCloudCount(config))
  }, [config, onActiveCloudCountChange])

  useEffect(() => {
    if (!desktopConnected) {
      return
    }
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
        appSettingsRef.current = settings
        configRef.current = settings.service_hub
        setAppSettings(settings)
        setConfig(settings.service_hub)
        setPresets(presetBundle)
        setProviders(providerList)
        setModels(catalog)
        setMemoryReport(budget)
        // Read-only React sync; never trigger an IPC write merely from opening Settings.
        onOfflineLockSync?.(settings.service_hub.offline_lock)

        const keyIds = providerList
          .map((p) => p.secret_key_id)
          .filter((id): id is string => Boolean(id))
        if (keyIds.length > 0) {
          const statuses = await ipc.getSecretStatus(keyIds)
          if (cancelled) return
          const map: Record<string, boolean> = {}
          for (const st of statuses) {
            map[st.key_id] = st.configured
          }
          setKeyStatusMap(map)
        }
      })
      .catch((err: unknown) => {
        if (cancelled) return
        setNotice(err instanceof Error ? err.message : '读取服务配置失败。')
      })
    return () => {
      cancelled = true
    }
  }, [desktopConnected])

  function enqueuePersist(task: () => Promise<void>): Promise<void> {
    const next = persistQueueRef.current.then(task, task)
    persistQueueRef.current = next.catch(() => {})
    return next
  }

  function persistConfig(
    nextConfig: ServiceHubConfig,
    opts?: { successNotice?: string; syncOfflineLock?: boolean },
  ): Promise<void> {
    configRef.current = nextConfig
    setConfig(nextConfig)
    setNotice(opts?.successNotice ?? null)

    if (!desktopConnected) {
      if (opts?.syncOfflineLock) {
        void onOfflineLockChange(nextConfig.offline_lock)
      }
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
          service_hub: nextConfig,
        })
        appSettingsRef.current = saved
        configRef.current = saved.service_hub
        setAppSettings(saved)
        setConfig(saved.service_hub)
        if (opts?.syncOfflineLock) {
          if (onOfflineLockSync) {
            onOfflineLockSync(saved.service_hub.offline_lock)
          } else {
            await onOfflineLockChange(saved.service_hub.offline_lock)
          }
        }
        const budget = await ipc.getMemoryBudget()
        setMemoryReport(budget)
        if (opts?.successNotice) {
          setNotice(opts.successNotice)
        }
      } catch (err: unknown) {
        const rollback = appSettingsRef.current?.service_hub
        if (rollback) {
          configRef.current = rollback
          setConfig(rollback)
        }
        setNotice(err instanceof Error ? err.message : '保存配置失败。')
      }
    })
  }

  async function handleSelectPreset(presetId: PresetId) {
    const current = configRef.current
    if (presetId === 'custom') {
      await persistConfig({ ...current, preset: 'custom' })
      return
    }
    const template = presets[presetId]
    const nextConfig: ServiceHubConfig = {
      ...template,
      model_dir: current.model_dir,
      model_source: current.model_source,
      provider_overrides: current.provider_overrides,
      preset: presetId,
    }
    await persistConfig(nextConfig, { syncOfflineLock: true })
  }

  function handleUpdateRoute(capability: CapabilityId, patch: Partial<CapabilityRoute>) {
    const current = configRef.current
    const nextRoutes = current.routes.map((r) =>
      r.capability === capability ? { ...r, ...patch } : r,
    )
    void persistConfig({
      ...current,
      preset: 'custom',
      routes: nextRoutes,
    })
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
      model_id: firstMatch?.default_models[0] ?? null,
    })
  }

  async function handleModelSourceChange(source: ModelSource) {
    const nextConfig = { ...configRef.current, model_source: source }
    configRef.current = nextConfig
    setConfig(nextConfig)
    setNotice(null)
    if (!desktopConnected) {
      return
    }
    await enqueuePersist(async () => {
      try {
        const updated = await ipc.setModelSource(source)
        configRef.current = updated
        setConfig(updated)
        if (appSettingsRef.current) {
          const nextSettings = { ...appSettingsRef.current, service_hub: updated }
          appSettingsRef.current = nextSettings
          setAppSettings(nextSettings)
        }
        const catalog = await ipc.listModelCatalog()
        setModels(catalog)
      } catch (err: unknown) {
        const rollback = appSettingsRef.current?.service_hub
        if (rollback) {
          configRef.current = rollback
          setConfig(rollback)
        }
        setNotice(err instanceof Error ? err.message : '切换下载源失败。')
      }
    })
  }

  async function handleSaveKey(keyId: string, value: string) {
    setKeyStatusMap((prev) => ({ ...prev, [keyId]: true }))
    setNotice(null)
    if (!desktopConnected) {
      setNotice(SERVICE_HUB_COPY.previewModeHint)
      return
    }
    try {
      await ipc.setSecret(keyId, value)
      setNotice(`已加密保存密钥：${keyId}。`)
    } catch (err: unknown) {
      setKeyStatusMap((prev) => ({ ...prev, [keyId]: false }))
      setNotice(err instanceof Error ? err.message : '保存密钥失败。')
    }
  }

  async function handleDeleteKey(keyId: string) {
    setKeyStatusMap((prev) => ({ ...prev, [keyId]: false }))
    setNotice(null)
    if (!desktopConnected) {
      return
    }
    try {
      await ipc.deleteSecret(keyId)
      setNotice(`已删除密钥：${keyId}。`)
    } catch (err: unknown) {
      setNotice(err instanceof Error ? err.message : '删除密钥失败。')
    }
  }

  async function handleDownloadModel(modelId: string, filename: string) {
    if (!filename.trim()) {
      setNotice('暂无预置文件清单，请在本地目录放置权重。')
      return
    }
    if (config.model_source === 'local') {
      setNotice(SERVICE_HUB_COPY.localModeNoRemote)
      return
    }
    if (offlineLock) {
      setNotice(STATUS_COPY.offlineBlocked(modelSourceHost(config.model_source)))
      return
    }
    if (!desktopConnected) {
      setNotice(SERVICE_HUB_COPY.previewModeHint)
      return
    }
    try {
      const out = await ipc.downloadModel(modelId, filename)
      setNotice(`下载并校验完成：${out.target_path}（${out.bytes_written} 字节）。`)
      const catalog = await ipc.listModelCatalog()
      setModels(catalog)
    } catch (err: unknown) {
      setNotice(err instanceof Error ? err.message : '下载模型失败。')
    }
  }

  async function handleTestConnection(providerId: string) {
    if (providerId === 'mineru_local' && desktopConnected) {
      try {
        const health = await ipc.checkMineruHealth()
        setNotice(
          health.reachable
            ? `MinerU 本地服务正常（${health.version ?? '4.5.3'}）。`
            : `MinerU 未启动或不可达：${health.status}。`,
        )
      } catch (err: unknown) {
        setNotice(err instanceof Error ? err.message : '检查连接失败。')
      }
      return
    }
    const profile = providers.find((p) => p.id === providerId)
    const effectiveBaseUrl =
      configRef.current.provider_overrides?.[providerId]?.base_url ?? profile?.base_url ?? providerId
    if (profile && profile.kind === 'cloud' && offlineLock) {
      try {
        const host = new URL(effectiveBaseUrl).host
        setNotice(STATUS_COPY.offlineBlocked(host))
      } catch {
        setNotice(STATUS_COPY.offlineBlocked(effectiveBaseUrl))
      }
      return
    }
    if (desktopConnected && profile && profile.id !== 'mdx_local') {
      try {
        const models = await ipc.testProviderConnection(providerId)
        setNotice(
          models.length > 0
            ? `连接成功（${profile.name}）：拉取到 ${models.length} 个模型。`
            : `连接成功（${profile.name}），接口未返回模型列表。`,
        )
      } catch (err: unknown) {
        setNotice(err instanceof Error ? err.message : '测试连接失败。')
      }
      return
    }
    setNotice(`连接参数已就绪：${effectiveBaseUrl}。`)
  }

  async function handleSaveProviderConfig(
    providerId: string,
    baseUrl: string,
    flags: { clearThinking: boolean; providerPin: string },
  ) {
    const current = configRef.current
    const profile = providers.find((p) => p.id === providerId)
    const trimmedUrl = baseUrl.trim()
    const trimmedPin = flags.providerPin.trim()
    const nextOverride: ProviderOverride = {
      base_url: trimmedUrl || undefined,
      clear_thinking_enabled: profile?.supports_clear_thinking ? flags.clearThinking : undefined,
      provider_pin: profile?.supports_provider_pin && trimmedPin ? trimmedPin : undefined,
    }
    const nextOverrides: Record<string, ProviderOverride> = {
      ...(current.provider_overrides ?? {}),
      [providerId]: nextOverride,
    }
    await persistConfig(
      {
        ...current,
        provider_overrides: nextOverrides,
      },
      { successNotice: `已保存配置：${providerId}。` },
    )
  }

  // Dynamic memory calculation (prefers live backend report, computes accurately in preview mode)
  const dynamicMem = computeDynamicMemoryMb(config, providers)
  const totalMb = memoryReport?.total_unified_memory_mb ?? config.memory_budget.total_unified_memory_mb
  const safeMb = memoryReport?.app_safe_limit_mb ?? config.memory_budget.app_safe_limit_mb
  const peakMb = desktopConnected && memoryReport ? memoryReport.peak_active_mb : dynamicMem.peakMb
  const naiveMb = desktopConnected && memoryReport ? memoryReport.naive_sum_mb : dynamicMem.naiveMb
  const overLimit = peakMb > safeMb
  const peakGb = (peakMb / 1024).toFixed(1)
  const totalGb = (totalMb / 1024).toFixed(1)
  const safePct = Math.min(100, Math.round((safeMb / Math.max(1, totalMb)) * 100))
  const usedPct = Math.min(100, Math.round((peakMb / Math.max(1, totalMb)) * 100))

  const selectedProvider =
    providers.find((p) => p.id === selectedProviderId) ?? providers[0]
  const cloudCount = computeActiveCloudCount(config)

  return (
    <div className="mx-auto w-full max-w-5xl space-y-6 pb-8" data-testid="service-hub">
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

      {notice && (
        <div
          role="status"
          className="rounded-md border border-hairline bg-surface-elevated px-3.5 py-2 text-xs text-ink"
        >
          {notice}
        </div>
      )}

      {/* Top Global Control Bar: 4 Presets + Strict Offline Lock + Unified Memory Bar */}
      <section className="rounded-lg border border-hairline bg-surface p-4 space-y-4">
        <div className="flex flex-wrap items-center justify-between gap-3">
          <div className="space-y-1">
            <h2 className="text-xs font-semibold text-ink">{SERVICE_HUB_COPY.presetsTitle}</h2>
            <div className="flex flex-wrap items-center gap-1.5" role="group" aria-label={SERVICE_HUB_COPY.presetsTitle}>
              {PRESET_META.map((preset) => {
                const active = config.preset === preset.id
                return (
                  <Button
                    key={preset.id}
                    size="sm"
                    variant={active ? 'default' : 'secondary'}
                    aria-pressed={active}
                    onClick={() => void handleSelectPreset(preset.id)}
                    data-testid={`preset-${preset.id}`}
                  >
                    {preset.label}
                  </Button>
                )
              })}
            </div>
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
              <div className="text-[11px] text-ink-muted">
                {SERVICE_HUB_COPY.neverEscalate}
              </div>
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

        {/* Dynamic Unified Memory Budget Bar */}
        <div className="space-y-2 border-t border-hairline pt-3">
          <div className="flex flex-wrap items-center justify-between gap-2 text-xs">
            <div className="flex items-center gap-1.5 font-medium text-ink">
              <Cpu className="h-3.5 w-3.5 text-accent-blue" aria-hidden="true" />
              <span>{SERVICE_HUB_COPY.memoryTitle}</span>
            </div>
            <span
              className={cn(
                'font-mono text-xs tabular-nums',
                overLimit ? 'text-status-warn font-semibold' : 'text-ink-secondary',
              )}
              data-testid="memory-budget-value"
            >
              {peakGb} / {totalGb} GB
              {naiveMb !== peakMb && `（常驻合计 ${(naiveMb / 1024).toFixed(1)} GB，已启用互斥调度）`}
            </span>
          </div>

          <div
            className="relative h-2.5 w-full overflow-hidden rounded-full bg-surface-elevated border border-hairline"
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
              className="absolute top-0 bottom-0 w-px bg-amber-highlight/80"
              style={{ left: `${safePct}%` }}
              title="8.5 GB 安全线"
            />
          </div>

          <div className="flex flex-wrap items-center justify-between gap-2 text-[11px] text-ink-muted">
            <span>{SERVICE_HUB_COPY.memoryNote}</span>
            {overLimit && (
              <span className="font-medium text-status-warn">
                {SERVICE_HUB_COPY.memoryWarning}
              </span>
            )}
          </div>
        </div>
      </section>

      {/* 8-Row Capability Routing Matrix */}
      <section className="rounded-lg border border-hairline bg-surface overflow-hidden">
        <div className="flex items-center justify-between border-b border-hairline px-4 py-3">
          <h2 className="text-xs font-semibold text-ink">{SERVICE_HUB_COPY.routingTitle}</h2>
          <span className="flex items-center gap-1 text-[11px] text-ink-muted">
            <ShieldCheck className="h-3.5 w-3.5 text-status-ok" aria-hidden="true" />
            <span>{SERVICE_HUB_COPY.neverEscalate}</span>
          </span>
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
            const activeProvider = providers.find((p) => p.id === r.provider_id)

            return (
              <div
                key={r.capability}
                className="grid items-center gap-3 px-4 py-2.5 md:grid-cols-[minmax(180px,1.2fr)_140px_minmax(180px,1.2fr)_minmax(140px,1fr)]"
                data-testid={`route-row-${r.capability}`}
              >
                <div className="space-y-0.5">
                  <div className="text-xs font-medium text-ink">{meta.label}</div>
                  <div className="text-[11px] text-ink-muted">{meta.note}</div>
                </div>

                <div>
                  <select
                    aria-label={`${meta.label}运行位置`}
                    value={r.target}
                    onChange={(e) =>
                      handleTargetChange(r.capability, e.target.value as RouteTargetKind)
                    }
                    className="w-full rounded-md border border-hairline bg-surface-elevated px-2 py-1 text-xs text-ink focus:border-accent-blue focus:outline-none"
                  >
                    <option value="local">本地</option>
                    <option value="cloud">云端</option>
                    {r.capability !== 'chat' && (
                      <option value="follow_chat">{SERVICE_HUB_COPY.followChat}</option>
                    )}
                    <option value="disabled">{SERVICE_HUB_COPY.disabled}</option>
                  </select>
                </div>

                <div>
                  {r.target === 'follow_chat' ? (
                    <Badge tone="neutral">{SERVICE_HUB_COPY.followChat}</Badge>
                  ) : r.target === 'disabled' ? (
                    <Badge tone="neutral">{SERVICE_HUB_COPY.disabled}</Badge>
                  ) : (
                    <select
                      aria-label={`${meta.label}供应商`}
                      value={r.provider_id ?? ''}
                      onChange={(e) => {
                        const pid = e.target.value || null
                        const matched = providers.find((p) => p.id === pid)
                        handleUpdateRoute(r.capability, {
                          provider_id: pid,
                          model_id: matched?.default_models[0] ?? null,
                        })
                      }}
                      className="w-full rounded-md border border-hairline bg-surface-elevated px-2 py-1 text-xs text-ink focus:border-accent-blue focus:outline-none"
                    >
                      {eligibleProviders.length === 0 && (
                        <option value="">无匹配供应商</option>
                      )}
                      {eligibleProviders.map((p) => (
                        <option key={p.id} value={p.id}>
                          {p.name}
                        </option>
                      ))}
                    </select>
                  )}
                </div>

                <div className="truncate text-[11px] font-mono text-ink-secondary">
                  {r.enabled && activeProvider
                    ? r.model_id ?? activeProvider.default_models[0] ?? '默认模型'
                    : SERVICE_HUB_COPY.neverEscalate}
                </div>
              </div>
            )
          })}
        </div>
      </section>

      {/* Bottom Unified Engine & Provider Pool with single declarative ProviderEditor */}
      <section className="rounded-lg border border-hairline bg-surface p-4 space-y-4">
        <div className="flex flex-wrap items-center justify-between gap-2">
          <h2 className="text-xs font-semibold text-ink">{SERVICE_HUB_COPY.poolTitle}</h2>
          <div className="flex flex-wrap items-center gap-1.5" role="tablist" aria-label={SERVICE_HUB_COPY.poolTitle}>
            {providers.map((p) => {
              const active = p.id === selectedProvider.id
              return (
                <button
                  key={p.id}
                  type="button"
                  role="tab"
                  aria-selected={active}
                  onClick={() => setSelectedProviderId(p.id)}
                  data-testid={`provider-tab-${p.id}`}
                  className={cn(
                    'rounded-md border px-2.5 py-1 text-[11px] font-medium transition-colors cursor-pointer',
                    active
                      ? 'border-accent-blue bg-accent-blue-soft text-accent-blue'
                      : 'border-hairline bg-surface-elevated text-ink-secondary hover:text-ink',
                  )}
                >
                  {p.name}
                </button>
              )
            })}
          </div>
        </div>

        <ProviderEditor
          key={selectedProvider.id}
          provider={selectedProvider}
          override={config.provider_overrides?.[selectedProvider.id]}
          keyConfigured={Boolean(
            selectedProvider.secret_key_id && keyStatusMap[selectedProvider.secret_key_id],
          )}
          modelDir={config.model_dir}
          modelSource={config.model_source}
          models={selectedProvider.kind === 'local' ? models : []}
          offlineLock={offlineLock}
          onModelDirChange={(dir) => {
            const next = { ...configRef.current, model_dir: dir }
            configRef.current = next
            setConfig(next)
          }}
          onModelDirBlur={(dir) => {
            const trimmed = dir.trim()
            if (!trimmed) return
            const persistedDir = appSettingsRef.current?.service_hub.model_dir.trim()
            if (persistedDir !== undefined && trimmed === persistedDir) {
              return
            }
            if (!desktopConnected && trimmed === configRef.current.model_dir.trim()) {
              return
            }
            void persistConfig(
              { ...configRef.current, model_dir: trimmed },
              { successNotice: '已保存模型目录。' },
            )
          }}
          onModelSourceChange={(src) => void handleModelSourceChange(src)}
          onSaveKey={handleSaveKey}
          onDeleteKey={handleDeleteKey}
          onSaveConfig={handleSaveProviderConfig}
          onDownloadModel={handleDownloadModel}
          onTestConnection={handleTestConnection}
        />

        {!desktopConnected && (
          <p className="text-[11px] text-ink-muted">{SERVICE_HUB_COPY.previewModeHint}</p>
        )}
      </section>

      <SystemToolsSection onNotice={setNotice} />
    </div>
  )
}

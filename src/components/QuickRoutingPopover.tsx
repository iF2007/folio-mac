import { ArrowRight, Loader2, RefreshCw, Route } from 'lucide-react'
import { useMemo, useState } from 'react'
import { Badge } from '@/components/ui/badge'
import { Button } from '@/components/ui/button'
import { InfoHint } from '@/components/ui/info-hint'
import { Popover, PopoverContent, PopoverTrigger } from '@/components/ui/popover'
import { Select } from '@/components/ui/select'
import { Tooltip } from '@/components/ui/tooltip'
import { FALLBACK_PROVIDERS } from '@/features/settings/defaults'
import { CAPABILITY_META, PURPOSE_GROUP_META, SERVICE_HUB_COPY } from '@/lib/copy'
import {
  compareProviderNames,
  OCR_ONLY_MODEL_RE,
  type CapabilityId,
  type CapabilityRoute,
  type OcrEngineDescriptor,
  type ProviderOverride,
  type ProviderProfile,
  type RouteTargetKind,
  type ServiceHubConfig,
} from '@/lib/ipc'
import { FALLBACK_OCR_ENGINE_DESCRIPTORS, withSyncedOcrRoute } from '@/lib/ocrEngines'
import { cn } from '@/lib/utils'

interface PopoverPurposeGroup {
  id: string
  label: string
  capabilities: ReadonlyArray<CapabilityId>
}

const POPOVER_GROUPS: ReadonlyArray<PopoverPurposeGroup> = [
  {
    id: 'ocr',
    label: PURPOSE_GROUP_META[0].shortLabel, // 文档解析
    capabilities: ['ocr'],
  },
  {
    id: 'llm',
    label: PURPOSE_GROUP_META[1].shortLabel, // 问答与翻译
    capabilities: ['chat', 'vision_qa', 'translation'],
  },
  {
    id: 'semantic',
    label: PURPOSE_GROUP_META[2].shortLabel, // 向量与重排
    capabilities: ['embedding', 'reranker'],
  },
  {
    id: 'dict_post',
    label: '词典与后处理',
    capabilities: ['dictionary', 'postprocess'],
  },
]

const RERANK_MODEL_RE = /rerank/i
const EMBEDDING_MODEL_RE = /embed|bge-m3/i

export function pickModelForCapability(
  provider: ProviderProfile | undefined,
  capability: CapabilityId,
  override?: ProviderOverride,
): string | null {
  const overrideModel = override?.default_model?.trim()
  if (overrideModel) return overrideModel
  if (!provider || provider.default_models.length === 0) return null
  if (capability === 'dictionary') return null
  if (capability === 'reranker') {
    return provider.default_models.find((m) => RERANK_MODEL_RE.test(m)) ?? null
  }
  if (capability === 'embedding') {
    return (
      provider.default_models.find(
        (m) => EMBEDDING_MODEL_RE.test(m) && !RERANK_MODEL_RE.test(m),
      ) ?? null
    )
  }
  if (capability === 'ocr') {
    return (
      provider.default_models.find((m) => OCR_ONLY_MODEL_RE.test(m)) ??
      provider.default_models.find(
        (m) => !EMBEDDING_MODEL_RE.test(m) && !RERANK_MODEL_RE.test(m),
      ) ??
      null
    )
  }
  return (
    provider.default_models.find(
      (m) =>
        !EMBEDDING_MODEL_RE.test(m) &&
        !RERANK_MODEL_RE.test(m) &&
        !OCR_ONLY_MODEL_RE.test(m),
    ) ?? null
  )
}

function defaultRouteFor(capability: CapabilityId): CapabilityRoute {
  return {
    capability,
    enabled: false,
    target: 'disabled',
    provider_id: null,
    model_id: null,
    fallback_policy: 'never_escalate_to_cloud',
  }
}

function rerunButtonLabel(cap: CapabilityId): string {
  switch (cap) {
    case 'ocr':
      return '重新解析'
    case 'translation':
      return '重译本页'
    case 'dictionary':
      return '重新查词'
    default:
      return '重新回答'
  }
}

export interface QuickRoutingPopoverProps {
  config: ServiceHubConfig
  providers?: ReadonlyArray<ProviderProfile>
  ocrDescriptors?: ReadonlyArray<OcrEngineDescriptor>
  offlineLock: boolean
  saving?: boolean
  onOpenChange?: (open: boolean) => void
  onUpdateRoute: (capability: CapabilityId, nextRoute: CapabilityRoute) => void | Promise<void>
  onOpenDetailedSettings: () => void
  onRerunCapability?: (cap: CapabilityId, route: CapabilityRoute) => void | Promise<void>
  canRerunCapability?: (cap: CapabilityId) => boolean
  rerunningCapabilities?: Partial<Record<CapabilityId, boolean>>
  autoRerunCapabilities?: ReadonlyArray<CapabilityId>
}

export function QuickRoutingPopover({
  config,
  providers = FALLBACK_PROVIDERS,
  ocrDescriptors = FALLBACK_OCR_ENGINE_DESCRIPTORS,
  offlineLock,
  saving = false,
  onOpenChange,
  onUpdateRoute,
  onOpenDetailedSettings,
  onRerunCapability,
  canRerunCapability,
  rerunningCapabilities,
  autoRerunCapabilities = [],
}: QuickRoutingPopoverProps) {
  const [open, setOpen] = useState(false)
  const [switchedCaps, setSwitchedCaps] = useState<Set<CapabilityId>>(() => new Set())

  const handleOpenChange = (next: boolean) => {
    setOpen(next)
    if (!next) {
      setSwitchedCaps(new Set())
    }
    onOpenChange?.(next)
  }

  const providerById = useMemo(
    () => new Map(providers.map((p) => [p.id, p])),
    [providers],
  )

  const routesByCap = useMemo(() => {
    const map = new Map<CapabilityId, CapabilityRoute>()
    for (const r of config.routes) map.set(r.capability, r)
    return map
  }, [config.routes])

  const enabledCount = useMemo(
    () => config.routes.filter((r) => r.enabled && r.target !== 'disabled').length,
    [config.routes],
  )

  const autoRerunSet = useMemo(
    () => new Set<CapabilityId>(autoRerunCapabilities),
    [autoRerunCapabilities],
  )

  function markSwitched(cap: CapabilityId) {
    setSwitchedCaps((prev) => {
      if (prev.has(cap)) return prev
      const next = new Set(prev)
      next.add(cap)
      return next
    })
  }

  function emitRouteUpdate(cap: CapabilityId, draft: CapabilityRoute) {
    markSwitched(cap)
    if (cap === 'ocr') {
      const synced = withSyncedOcrRoute(config, draft, ocrDescriptors)
      const syncedOcr = synced.routes.find((r) => r.capability === 'ocr') ?? draft
      void onUpdateRoute(cap, syncedOcr)
      return
    }
    void onUpdateRoute(cap, draft)
  }

  function handleTargetChange(cap: CapabilityId, current: CapabilityRoute, target: RouteTargetKind) {
    if (target === 'disabled') {
      emitRouteUpdate(cap, {
        ...current,
        enabled: false,
        target: 'disabled',
        provider_id: null,
        model_id: null,
      })
      return
    }
    if (target === 'follow_chat') {
      emitRouteUpdate(cap, {
        ...current,
        enabled: true,
        target: 'follow_chat',
        provider_id: null,
        model_id: null,
      })
      return
    }
    const candidates = providers
      .filter((p) => p.kind === target && p.capabilities.includes(cap))
      .sort(compareProviderNames)
    const chosen =
      candidates.find((p) => p.id === current.provider_id) ?? candidates[0]
    const override = chosen ? config.provider_overrides?.[chosen.id] : undefined
    emitRouteUpdate(cap, {
      ...current,
      enabled: true,
      target,
      provider_id: chosen?.id ?? null,
      model_id: pickModelForCapability(chosen, cap, override),
    })
  }

  function handleProviderChange(cap: CapabilityId, current: CapabilityRoute, providerId: string) {
    const profile = providerById.get(providerId)
    const override = config.provider_overrides?.[providerId]
    emitRouteUpdate(cap, {
      ...current,
      enabled: true,
      target: profile?.kind ?? current.target,
      provider_id: providerId,
      model_id: pickModelForCapability(profile, cap, override),
    })
  }

  const chatRoute = routesByCap.get('chat')
  const chatKind: 'local' | 'cloud' | null =
    chatRoute?.enabled && (chatRoute.target === 'local' || chatRoute.target === 'cloud')
      ? chatRoute.target
      : null

  return (
    <Popover open={open} onOpenChange={handleOpenChange}>
      <Tooltip content="快速切换全部能力路由" side="bottom">
        <PopoverTrigger
          render={
            <Button
              type="button"
              size="sm"
              variant="ghost"
              aria-label="能力路由快捷切换"
              data-testid="quick-routing-trigger"
              className={cn(
                'h-7 gap-1.5 border px-2 text-[11px]',
                open
                  ? 'border-accent-blue-border bg-accent-blue-soft font-semibold text-accent-blue hover:bg-accent-blue-soft hover:text-accent-blue'
                  : 'border-hairline bg-surface-elevated text-ink-secondary hover:border-ink-muted hover:text-ink',
              )}
            >
              <Route className="h-3.5 w-3.5 shrink-0" aria-hidden="true" />
              <span className="whitespace-nowrap">能力路由</span>
            </Button>
          }
        />
      </Tooltip>

      <PopoverContent
        align="end"
        sideOffset={8}
        data-testid="quick-routing-popover"
        className="w-[580px] max-w-[94vw] space-y-2.5 p-3"
      >
        <div className="flex items-start justify-between gap-2 border-b border-hairline pb-2">
          <div className="space-y-0.5">
            <div className="flex flex-wrap items-center gap-2">
              <span className="text-xs font-semibold text-ink">快速切换能力路由</span>
              <Badge tone="neutral">{enabledCount} / 8 已启用</Badge>
              <span className="inline-flex items-center gap-2 text-[10px]">
                <span className="inline-flex items-center gap-1 rounded-full border border-local-border bg-local-bg px-1.5 py-0.5 font-medium text-local-text">
                  <span className="h-1.5 w-1.5 rounded-full bg-local-text" aria-hidden="true" />
                  本地
                </span>
                <span className="inline-flex items-center gap-1 rounded-full border border-cloud-border bg-cloud-bg px-1.5 py-0.5 font-medium text-cloud-text">
                  <span className="h-1.5 w-1.5 rounded-full bg-cloud-text" aria-hidden="true" />
                  云端
                </span>
              </span>
            </div>
            <p className="text-[11px] text-ink-muted">
              按功能分组切换并立即保存；未自动重跑的能力可点击右侧按钮重新执行。
            </p>
          </div>
          {offlineLock && (
            <div className="flex shrink-0 items-center gap-1">
              <Badge tone="ok">离线锁</Badge>
              <InfoHint
                content="严格离线锁已开启，禁止切换云端路由"
                ariaLabel="离线锁路由限制说明"
                testId="quick-routing-offline-hint"
                side="bottom"
              />
            </div>
          )}
        </div>

        <div className="folio-scroll max-h-[64vh] space-y-2.5 overflow-y-auto pr-0.5">
          {POPOVER_GROUPS.map((group) => (
            <div
              key={group.id}
              data-testid={`quick-route-group-${group.id}`}
              className="space-y-1"
            >
              <div className="flex items-center gap-1.5 px-1 text-[10px] font-semibold tracking-wide text-ink-muted">
                <span>{group.label}</span>
                <span className="h-px flex-1 bg-hairline/70" aria-hidden="true" />
              </div>

              <div className="space-y-1">
                {group.capabilities.map((cap) => {
                  const route = routesByCap.get(cap) ?? defaultRouteFor(cap)
                  const meta = CAPABILITY_META[cap]
                  const hasLocal = providers.some(
                    (p) => p.kind === 'local' && p.capabilities.includes(cap),
                  )
                  const hasCloud = providers.some(
                    (p) => p.kind === 'cloud' && p.capabilities.includes(cap),
                  )
                  const canFollowChat = cap !== 'ocr' && cap !== 'chat' && cap !== 'dictionary'
                  const cloudDisabled = hasCloud && offlineLock && route.target !== 'cloud'
                  const targetOptions: Array<{
                    value: RouteTargetKind
                    label: string
                    disabled?: boolean
                  }> = []
                  if (hasLocal) targetOptions.push({ value: 'local', label: '本地' })
                  if (hasCloud) {
                    targetOptions.push({
                      value: 'cloud',
                      label: '云端',
                      disabled: cloudDisabled,
                    })
                  }
                  if (canFollowChat) {
                    targetOptions.push({ value: 'follow_chat', label: SERVICE_HUB_COPY.followChat })
                  }
                  targetOptions.push({ value: 'disabled', label: '关闭' })

                  const currentTarget: RouteTargetKind = route.enabled ? route.target : 'disabled'
                  const effectiveKind: 'local' | 'cloud' | 'neutral' =
                    currentTarget === 'local'
                      ? 'local'
                      : currentTarget === 'cloud'
                        ? 'cloud'
                        : currentTarget === 'follow_chat' && chatKind
                          ? chatKind
                          : 'neutral'

                  const matchingProviders =
                    currentTarget === 'local' || currentTarget === 'cloud'
                      ? providers
                          .filter((p) => p.kind === currentTarget && p.capabilities.includes(cap))
                          .sort(compareProviderNames)
                      : []

                  const showProviderSelect =
                    (currentTarget === 'local' || currentTarget === 'cloud') &&
                    matchingProviders.length > 0

                  const canRerun =
                    Boolean(onRerunCapability) &&
                    currentTarget !== 'disabled' &&
                    Boolean(canRerunCapability?.(cap))
                  const isSwitched = switchedCaps.has(cap)
                  const isAutoRerun = autoRerunSet.has(cap)
                  const isRerunning = Boolean(rerunningCapabilities?.[cap])
                  const showAutoNotice = isSwitched && isAutoRerun && cap === 'translation'
                  const showOcrHint = isSwitched && cap === 'ocr' && canRerun

                  const rowBorderClass =
                    currentTarget === 'local'
                      ? 'border-hairline/75 border-l-2 border-l-local-text'
                      : currentTarget === 'cloud'
                        ? 'border-hairline/75 border-l-2 border-l-cloud-text'
                        : 'border-hairline/70'

                  const targetSelectClass =
                    currentTarget === 'local'
                      ? 'border-local-border bg-local-bg text-local-text font-medium'
                      : currentTarget === 'cloud'
                        ? 'border-cloud-border bg-cloud-bg text-cloud-text font-medium'
                        : 'text-ink-secondary'

                  return (
                    <div
                      key={cap}
                      data-testid={`quick-route-row-${cap}`}
                      data-route-kind={currentTarget}
                      data-effective-kind={effectiveKind}
                      className={cn(
                        'rounded-md border bg-surface px-2.5 py-1.5 transition-colors',
                        rowBorderClass,
                      )}
                    >
                      <div className="grid grid-cols-[minmax(124px,1.05fr)_112px_minmax(168px,1.35fr)_auto] items-center gap-2">
                        <div className="min-w-0">
                          <div className="flex items-center gap-1.5">
                            <span
                              aria-hidden="true"
                              className={cn(
                                'h-1.5 w-1.5 shrink-0 rounded-full',
                                currentTarget === 'local'
                                  ? 'bg-local-text'
                                  : currentTarget === 'cloud'
                                    ? 'bg-cloud-text'
                                    : 'bg-ink-muted/45',
                              )}
                            />
                            <span className="truncate text-[11px] font-medium text-ink">
                              {meta.label}
                            </span>
                          </div>
                          {route.model_id && showProviderSelect && (
                            <div
                              className="truncate pl-3 font-mono text-[10px] text-ink-muted"
                              title={route.model_id}
                            >
                              {route.model_id}
                            </div>
                          )}
                        </div>

                        <div className="flex items-center gap-1">
                          <Select
                            ariaLabel={`${meta.label} 路由目标`}
                            testId={`quick-route-target-${cap}`}
                            size="sm"
                            disabled={saving}
                            value={currentTarget}
                            className={cn('min-w-0 flex-1', targetSelectClass)}
                            options={targetOptions}
                            onValueChange={(nextTarget) => handleTargetChange(cap, route, nextTarget)}
                          />
                          {cloudDisabled && (
                            <InfoHint
                              content="严格离线锁已开启，禁止切换云端路由"
                              ariaLabel={`${meta.label}云端选项禁用说明`}
                              testId={`quick-route-offline-hint-${cap}`}
                              side="top"
                            />
                          )}
                        </div>

                        {showProviderSelect ? (
                          <Select
                            ariaLabel={`${meta.label} 供应商`}
                            testId={`quick-route-provider-${cap}`}
                            size="sm"
                            disabled={saving}
                            value={route.provider_id ?? matchingProviders[0]?.id ?? ''}
                            options={matchingProviders.map((p) => ({
                              value: p.id,
                              label: p.name,
                            }))}
                            onValueChange={(pid) => handleProviderChange(cap, route, pid)}
                          />
                        ) : (
                          <span className="truncate px-1.5 text-[11px] text-ink-muted">
                            {currentTarget === 'follow_chat'
                              ? `跟随主问答${chatKind === 'local' ? '（本地）' : chatKind === 'cloud' ? '（云端）' : ''}`
                              : '已关闭'}
                          </span>
                        )}

                        <div className="flex min-w-[76px] items-center justify-end">
                          {canRerun ? (
                            <Button
                              type="button"
                              size="sm"
                              variant={isSwitched && !isAutoRerun ? 'default' : 'secondary'}
                              disabled={saving || isRerunning}
                              data-testid={`quick-route-rerun-${cap}`}
                              onClick={() => void onRerunCapability?.(cap, route)}
                              className="h-6 gap-1 px-2 text-[10px]"
                            >
                              {isRerunning ? (
                                <Loader2 className="h-3 w-3 animate-spin" aria-hidden="true" />
                              ) : (
                                <RefreshCw className="h-3 w-3" aria-hidden="true" />
                              )}
                              <span>{rerunButtonLabel(cap)}</span>
                            </Button>
                          ) : null}
                        </div>
                      </div>

                      {(showOcrHint || showAutoNotice) && (
                        <div className="mt-1 flex items-center justify-between gap-2 pl-3 text-[10px]">
                          {showOcrHint ? (
                            <span
                              data-testid="quick-route-ocr-hint"
                              className="text-amber-text"
                            >
                              切换后需点击「重新解析」以新引擎重跑当前页
                            </span>
                          ) : (
                            <span
                              data-testid="quick-route-translation-auto-hint"
                              className="text-status-ok"
                            >
                              已自动重译当前页，也可点击「重译本页」强制刷新
                            </span>
                          )}
                        </div>
                      )}
                    </div>
                  )
                })}
              </div>
            </div>
          ))}
        </div>

        <div className="flex items-center justify-between border-t border-hairline pt-2">
          <span className="text-[10px] text-ink-muted">支持全部 8 项能力按功能分组即时路由</span>
          <button
            type="button"
            data-testid="quick-routing-open-settings"
            onClick={() => {
              setOpen(false)
              onOpenDetailedSettings()
            }}
            className="inline-flex items-center gap-1 text-xs font-medium text-accent-blue hover:underline cursor-pointer"
          >
            <span>详细配置</span>
            <ArrowRight className="h-3 w-3" aria-hidden="true" />
          </button>
        </div>
      </PopoverContent>
    </Popover>
  )
}

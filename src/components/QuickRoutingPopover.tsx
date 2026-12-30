import { ArrowRight, Loader2, RefreshCw, Route } from 'lucide-react'
import { useMemo, useState } from 'react'
import { Badge } from '@/components/ui/badge'
import { Button } from '@/components/ui/button'
import { InfoHint } from '@/components/ui/info-hint'
import { Popover, PopoverContent, PopoverTrigger } from '@/components/ui/popover'
import { Select } from '@/components/ui/select'
import { Tooltip } from '@/components/ui/tooltip'
import {
  buildRouteProviderPatch, buildRouteTargetOptions, buildRouteTargetPatch,
  FALLBACK_PROVIDERS, mergeRouteUpdate, pickModelForCapability,
} from '@/features/settings/defaults'
import { CAPABILITY_META, PURPOSE_GROUP_META, SERVICE_HUB_COPY } from '@/lib/copy'
import { compareProviderNames, type CapabilityId, type CapabilityRoute, type OcrEngineDescriptor, type ProviderProfile, type RouteTargetKind, type ServiceHubConfig } from '@/lib/ipc'
import { FALLBACK_OCR_ENGINE_DESCRIPTORS } from '@/lib/ocrEngines'
import { cn } from '@/lib/utils'

export { pickModelForCapability }

const POPOVER_GROUPS: ReadonlyArray<{ id: string; label: string; capabilities: ReadonlyArray<CapabilityId> }> = [
  { id: 'ocr', label: PURPOSE_GROUP_META[0].shortLabel, capabilities: ['ocr'] },
  { id: 'llm', label: PURPOSE_GROUP_META[1].shortLabel, capabilities: ['chat', 'vision_qa', 'translation'] },
  { id: 'semantic', label: PURPOSE_GROUP_META[2].shortLabel, capabilities: ['embedding', 'reranker'] },
  { id: 'dict_post', label: '词典与后处理', capabilities: ['dictionary', 'postprocess'] },
]
const RERUN_LABELS: Partial<Record<CapabilityId, string>> = { ocr: '重新解析', translation: '重译本页', dictionary: '重新查词' }
const defaultRoute = (capability: CapabilityId): CapabilityRoute =>
  ({ capability, enabled: false, target: 'disabled', provider_id: null, model_id: null, fallback_policy: 'never_escalate_to_cloud' })

export interface QuickRoutingPopoverProps {
  config: ServiceHubConfig; providers?: ReadonlyArray<ProviderProfile>; ocrDescriptors?: ReadonlyArray<OcrEngineDescriptor>
  offlineLock: boolean; saving?: boolean; onOpenChange?: (open: boolean) => void
  onUpdateRoute: (capability: CapabilityId, nextRoute: CapabilityRoute) => void | Promise<unknown>
  onOpenDetailedSettings: () => void
  onRerunCapability?: (cap: CapabilityId, route: CapabilityRoute) => void | Promise<void>
  canRerunCapability?: (cap: CapabilityId) => boolean
  rerunningCapabilities?: Partial<Record<CapabilityId, boolean>>
}

export function QuickRoutingPopover({
  config, providers = FALLBACK_PROVIDERS, ocrDescriptors = FALLBACK_OCR_ENGINE_DESCRIPTORS,
  offlineLock, saving = false, onOpenChange, onUpdateRoute, onOpenDetailedSettings,
  onRerunCapability, canRerunCapability, rerunningCapabilities,
}: QuickRoutingPopoverProps) {
  const [openedRoutes, setOpenedRoutes] = useState<ReadonlyMap<CapabilityId, CapabilityRoute> | null>(null)
  const open = openedRoutes !== null
  const routesByCap = useMemo(() => new Map(config.routes.map((r) => [r.capability, r])), [config.routes])

  function handleOpenChange(next: boolean) {
    setOpenedRoutes(next ? routesByCap : null)
    onOpenChange?.(next)
  }

  function emitPatch(cap: CapabilityId, patch: Partial<CapabilityRoute>) {
    const nextRoute = mergeRouteUpdate(config, cap, patch, ocrDescriptors).routes.find((r) => r.capability === cap)
    if (nextRoute) void onUpdateRoute(cap, nextRoute)
  }

  const chatRoute = routesByCap.get('chat')
  const chatKind = chatRoute?.enabled && (chatRoute.target === 'local' || chatRoute.target === 'cloud') ? chatRoute.target : null

  return (
    <Popover open={open} onOpenChange={handleOpenChange}>
      <Tooltip content="快速切换能力路由" side="bottom">
        <PopoverTrigger render={
          <Button type="button" size="sm" variant="ghost" aria-label="能力路由快捷切换" data-testid="quick-routing-trigger"
            className={cn('h-7 gap-1.5 border px-2 text-[11px]', open ? 'border-accent-blue-border bg-accent-blue-soft font-semibold text-accent-blue hover:bg-accent-blue-soft hover:text-accent-blue' : 'border-hairline bg-surface-elevated text-ink-secondary hover:border-ink-muted hover:text-ink')}
          >
            <Route className="h-3.5 w-3.5 shrink-0" aria-hidden="true" /><span className="whitespace-nowrap">能力路由</span>
          </Button>
        } />
      </Tooltip>

      <PopoverContent align="end" sideOffset={8} data-testid="quick-routing-popover" className="w-[580px] max-w-[94vw] space-y-2.5 p-3">
        <div className="flex items-center justify-between gap-2 border-b border-hairline pb-2">
          <span className="inline-flex items-center gap-2 text-[10px]">
            {([['local', '本地'], ['cloud', '云端']] as const).map(([k, lbl]) => (
              <span key={k} className={cn('inline-flex items-center gap-1 rounded-full border px-1.5 py-0.5 font-medium', k === 'local' ? 'border-local-border bg-local-bg text-local-text' : 'border-cloud-border bg-cloud-bg text-cloud-text')}>
                <span className={cn('h-1.5 w-1.5 rounded-full', k === 'local' ? 'bg-local-text' : 'bg-cloud-text')} aria-hidden="true" />{lbl}
              </span>
            ))}
          </span>
          {offlineLock && (
            <div className="flex shrink-0 items-center gap-1">
              <Badge tone="ok">离线锁</Badge>
              <InfoHint content="严格离线锁已开启，禁止切换云端路由" ariaLabel="离线锁路由限制说明" testId="quick-routing-offline-hint" side="bottom" />
            </div>
          )}
        </div>

        <div className="folio-scroll max-h-[64vh] space-y-2.5 overflow-y-auto pr-0.5">
          {POPOVER_GROUPS.map((group) => (
            <div key={group.id} data-testid={`quick-route-group-${group.id}`} className="space-y-1">
              <div className="flex items-center gap-1.5 px-1 text-[10px] font-semibold tracking-wide text-ink-muted">
                <span>{group.label}</span><span className="h-px flex-1 bg-hairline/70" aria-hidden="true" />
              </div>
              <div className="space-y-1">
                {group.capabilities.map((cap) => {
                  const route = routesByCap.get(cap) ?? defaultRoute(cap)
                  const meta = CAPABILITY_META[cap]
                  const { cloudDisabled, options: targetOptions } = buildRouteTargetOptions(providers, cap, route.target, offlineLock, { followChat: SERVICE_HUB_COPY.followChat, disabled: '关闭' })
                  const currentTarget: RouteTargetKind = route.enabled ? route.target : 'disabled'
                  const effectiveKind = currentTarget === 'local' || currentTarget === 'cloud' ? currentTarget : currentTarget === 'follow_chat' && chatKind ? chatKind : 'neutral'
                  const matching = currentTarget === 'local' || currentTarget === 'cloud' ? providers.filter((p) => p.kind === currentTarget && p.capabilities.includes(cap)).sort(compareProviderNames) : []
                  const showProviderSelect = matching.length > 0
                  const canRerun = Boolean(onRerunCapability) && currentTarget !== 'disabled' && Boolean(canRerunCapability?.(cap))
                  const prior = openedRoutes?.get(cap) ?? defaultRoute(cap)
                  const isSwitched = open && (prior.target !== route.target || prior.provider_id !== route.provider_id || prior.model_id !== route.model_id)
                  const isRerunning = Boolean(rerunningCapabilities?.[cap])
                  const showOcrHint = isSwitched && cap === 'ocr' && canRerun
                  return (
                    <div key={cap} data-testid={`quick-route-row-${cap}`} data-route-kind={currentTarget} data-effective-kind={effectiveKind}
                      className={cn('rounded-md border bg-surface px-2.5 py-1.5 transition-colors', currentTarget === 'local' ? 'border-hairline/75 border-l-2 border-l-local-text' : currentTarget === 'cloud' ? 'border-hairline/75 border-l-2 border-l-cloud-text' : 'border-hairline/70')}
                    >
                      <div className="grid grid-cols-[minmax(124px,1.05fr)_112px_minmax(168px,1.35fr)_auto] items-center gap-2">
                        <div className="min-w-0">
                          <div className="flex items-center gap-1.5">
                            <span aria-hidden="true" className={cn('h-1.5 w-1.5 shrink-0 rounded-full', currentTarget === 'local' ? 'bg-local-text' : currentTarget === 'cloud' ? 'bg-cloud-text' : 'bg-ink-muted/45')} />
                            <span className="truncate text-[11px] font-medium text-ink">{meta.label}</span>
                          </div>
                          {route.model_id && showProviderSelect && <div className="truncate pl-3 font-mono text-[10px] text-ink-muted" title={route.model_id}>{route.model_id}</div>}
                        </div>
                        <div className="flex items-center gap-1">
                          <Select ariaLabel={`${meta.label} 路由目标`} testId={`quick-route-target-${cap}`} size="sm" disabled={saving} value={currentTarget}
                            className={cn('min-w-0 flex-1', currentTarget === 'local' ? 'border-local-border bg-local-bg text-local-text font-medium' : currentTarget === 'cloud' ? 'border-cloud-border bg-cloud-bg text-cloud-text font-medium' : 'text-ink-secondary')}
                            options={targetOptions}
                            onValueChange={(nextTarget) => emitPatch(cap, buildRouteTargetPatch(providers, cap, nextTarget, config, route.provider_id))}
                          />
                          {cloudDisabled && <InfoHint content="严格离线锁已开启，禁止切换云端路由" ariaLabel={`${meta.label}云端选项禁用说明`} testId={`quick-route-offline-hint-${cap}`} side="top" />}
                        </div>
                        {showProviderSelect ? (
                          <Select ariaLabel={`${meta.label} 供应商`} testId={`quick-route-provider-${cap}`} size="sm" disabled={saving}
                            value={route.provider_id ?? matching[0]?.id ?? ''} options={matching.map((p) => ({ value: p.id, label: p.name }))}
                            onValueChange={(pid) => emitPatch(cap, buildRouteProviderPatch(providers, cap, pid, config))}
                          />
                        ) : currentTarget === 'follow_chat' ? (
                          <span className="truncate px-1.5 text-[11px] text-ink-muted">
                            {`跟随主问答${chatKind === 'local' ? '（本地）' : chatKind === 'cloud' ? '（云端）' : ''}`}
                          </span>
                        ) : null}
                        <div className="col-start-4 flex min-w-[76px] items-center justify-end">
                          {canRerun && (
                            <Button type="button" size="sm" variant={isSwitched ? 'default' : 'secondary'} disabled={saving || isRerunning} data-testid={`quick-route-rerun-${cap}`} onClick={() => void onRerunCapability?.(cap, route)} className="h-6 gap-1 px-2 text-[10px]">
                              {isRerunning ? <Loader2 className="h-3 w-3 animate-spin" aria-hidden="true" /> : <RefreshCw className="h-3 w-3" aria-hidden="true" />}
                              <span>{RERUN_LABELS[cap] ?? '重新回答'}</span>
                            </Button>
                          )}
                        </div>
                      </div>
                      {showOcrHint && (
                        <p data-testid="quick-route-ocr-hint" className="mt-1 pl-3 text-[10px] text-amber-text">使用新引擎需重新解析本页。</p>
                      )}
                    </div>
                  )
                })}
              </div>
            </div>
          ))}
        </div>

        <div className="flex justify-end border-t border-hairline pt-2">
          <button type="button" data-testid="quick-routing-open-settings" onClick={() => { handleOpenChange(false); onOpenDetailedSettings() }} className="inline-flex items-center gap-1 text-xs font-medium text-accent-blue hover:underline cursor-pointer">
            <span>详细配置</span><ArrowRight className="h-3 w-3" aria-hidden="true" />
          </button>
        </div>
      </PopoverContent>
    </Popover>
  )
}

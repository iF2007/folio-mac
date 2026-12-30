import { ArrowRight, Loader2, RefreshCw, Route } from 'lucide-react'
import { useMemo, useState } from 'react'
import { RouteTargetBadge, RouteTargetSelect, routeStripe } from '@/components/RouteTargetSelect'
import { StatusBadge } from '@/components/ui/badge'
import { Button } from '@/components/ui/button'
import { InfoHint } from '@/components/ui/info-hint'
import { Popover, PopoverContent, PopoverTrigger } from '@/components/ui/popover'
import { Select } from '@/components/ui/select'
import { Tooltip } from '@/components/ui/tooltip'
import {
  buildRouteProviderPatch, buildRouteTargetOptions, buildRouteTargetPatch,
  FALLBACK_PROVIDERS, mergeRouteUpdate, pickModelForCapability,
} from '@/features/settings/defaults'
import { useI18n } from '@/lib/i18n'
import { localizeProviderName } from '@/lib/i18n/catalog'
import { compareProviderNames, type CapabilityId, type CapabilityRoute, type OcrEngineDescriptor, type ProviderProfile, type RouteTargetKind, type ServiceHubConfig } from '@/lib/ipc'
import { FALLBACK_OCR_ENGINE_DESCRIPTORS } from '@/lib/ocrEngines'
import { cn } from '@/lib/utils'

export { pickModelForCapability }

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
  const { locale, t } = useI18n()
  const qr = t.quickRouting
  const popoverGroups: ReadonlyArray<{ id: string; label: string; capabilities: ReadonlyArray<CapabilityId> }> = [
    { id: 'ocr', label: t.purposeGroups.ocr.shortLabel, capabilities: ['ocr'] },
    { id: 'llm', label: t.purposeGroups.llm.shortLabel, capabilities: ['chat', 'vision_qa', 'translation'] },
    { id: 'semantic', label: t.purposeGroups.semantic.shortLabel, capabilities: ['embedding', 'reranker'] },
    { id: 'dictionary', label: t.purposeGroups.dictionary.shortLabel, capabilities: ['dictionary'] },
  ]
  const rerunLabels: Partial<Record<CapabilityId, string>> = {
    ocr: qr.rerunOcr, translation: qr.rerunTranslation, dictionary: qr.rerunDictionary,
  }
  const [openedRoutes, setOpenedRoutes] = useState<ReadonlyMap<CapabilityId, CapabilityRoute> | null>(null)
  const open = openedRoutes !== null
  const routesByCap = useMemo(() => new Map(config.routes.map((r) => [r.capability, r])), [config.routes])
  const anyCanRerun = Boolean(onRerunCapability) && popoverGroups.some((g) => g.capabilities.some((cap) => {
    const r = routesByCap.get(cap)
    return Boolean(r?.enabled && r.target !== 'disabled' && canRerunCapability?.(cap))
  }))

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
      <Tooltip content={qr.tooltip} side="bottom">
        <PopoverTrigger render={
          <Button type="button" size="sm" variant={open ? 'selected' : 'secondary'} aria-label={qr.triggerAria} data-testid="quick-routing-trigger"
            className="px-2 text-[11px]"
          >
            <Route className="h-3.5 w-3.5 shrink-0" aria-hidden="true" /><span className="whitespace-nowrap">{qr.triggerLabel}</span>
          </Button>
        } />
      </Tooltip>

      <PopoverContent align="end" sideOffset={8} data-testid="quick-routing-popover" className={cn('max-w-[95vw] space-y-2.5 p-3', anyCanRerun ? 'w-[700px]' : 'w-[640px]')}>
        <div className="flex items-center justify-between gap-2 border-b border-hairline pb-2">
          <span className="inline-flex items-center gap-2 text-[10px]">
            <StatusBadge state="local" /><StatusBadge state="cloud" />
          </span>
          {offlineLock && (
            <div className="flex shrink-0 items-center gap-1">
              <StatusBadge state="offline" label={t.status.offlineLockShort} />
              <InfoHint content={t.serviceHub.offlineLockStrictHint} ariaLabel={qr.offlineHintAria} testId="quick-routing-offline-hint" side="bottom" />
            </div>
          )}
        </div>

        <div className="folio-scroll max-h-[64vh] space-y-2.5 overflow-y-auto pr-0.5">
          {popoverGroups.map((group) => (
            <div key={group.id} data-testid={`quick-route-group-${group.id}`} className="space-y-1">
              <div className="flex items-center gap-1.5 px-1 text-[10px] font-semibold tracking-wide text-ink-muted">
                <span>{group.label}</span><span className="h-px flex-1 bg-hairline/70" aria-hidden="true" />
              </div>
              <div className="space-y-1">
                {group.capabilities.map((cap) => {
                  const route = routesByCap.get(cap) ?? defaultRoute(cap)
                  const meta = t.capabilityMeta[cap]
                  const { cloudDisabled, options: targetOptions } = buildRouteTargetOptions(providers, cap, route.target, offlineLock, { followChat: t.serviceHub.followChat, disabled: qr.disabledOpt }, false, locale)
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
                      className={cn('rounded-md border border-l-2 border-hairline/75 bg-surface px-2.5 py-1.5 transition-colors', routeStripe(currentTarget, chatKind))}
                    >
                      <div className={cn('grid items-center gap-2', anyCanRerun ? 'grid-cols-[minmax(136px,0.9fr)_132px_minmax(228px,1.5fr)_auto]' : 'grid-cols-[minmax(144px,0.95fr)_134px_minmax(248px,1.6fr)]')}>
                        <div className="min-w-0">
                          <div className="flex items-center gap-1.5">
                            <RouteTargetBadge target={currentTarget} followTarget={chatKind} iconOnly />
                            <span className="truncate text-[11px] font-medium text-ink">{meta.label}</span>
                          </div>
                          {route.model_id && showProviderSelect && (
                            <Tooltip content={route.model_id} side="top" trigger={
                              <div className="truncate pl-3 font-mono text-[10px] text-ink-muted">{route.model_id}</div>
                            } />
                          )}
                        </div>
                        <div className="flex items-center gap-1">
                          <RouteTargetSelect ariaLabel={qr.targetAria(meta.label)} testId={`quick-route-target-${cap}`} size="sm" disabled={saving} value={currentTarget} followTarget={chatKind}
                            className="min-w-0 flex-1"
                            options={targetOptions}
                            onValueChange={(nextTarget) => emitPatch(cap, buildRouteTargetPatch(providers, cap, nextTarget, config, route.provider_id))}
                          />
                          {cloudDisabled && <InfoHint content={t.serviceHub.offlineLockStrictHint} ariaLabel={qr.cloudDisabledAria(meta.label)} testId={`quick-route-offline-hint-${cap}`} side="top" />}
                        </div>
                        {showProviderSelect ? (
                          <Select ariaLabel={qr.providerAria(meta.label)} testId={`quick-route-provider-${cap}`} size="sm" disabled={saving}
                            value={route.provider_id ?? matching[0]?.id ?? ''} options={matching.map((p) => ({ value: p.id, label: localizeProviderName(p, locale) }))}
                            onValueChange={(pid) => emitPatch(cap, buildRouteProviderPatch(providers, cap, pid, config))}
                          />
                        ) : currentTarget === 'follow_chat' ? (
                          <span className="min-w-0"><RouteTargetBadge target={chatKind ?? 'disabled'} label={chatKind ? t.serviceHub.followChat : qr.chatNotEnabled} /></span>
                        ) : null}
                        {anyCanRerun && (
                          <div className="flex items-center justify-end">
                            {canRerun && (
                              <Button type="button" size="sm" variant={isSwitched ? 'default' : 'secondary'} disabled={saving || isRerunning} data-testid={`quick-route-rerun-${cap}`} onClick={() => void onRerunCapability?.(cap, route)} className="h-6 gap-1 px-2 text-[10px]">
                                {isRerunning ? <Loader2 className="h-3 w-3 animate-spin" aria-hidden="true" /> : <RefreshCw className="h-3 w-3" aria-hidden="true" />}
                                <span>{rerunLabels[cap] ?? qr.rerunDefault}</span>
                              </Button>
                            )}
                          </div>
                        )}
                      </div>
                      {showOcrHint && (
                        <p data-testid="quick-route-ocr-hint" className="mt-1 pl-3 text-[10px] text-amber-text">{qr.ocrHint}</p>
                      )}
                    </div>
                  )
                })}
              </div>
            </div>
          ))}
        </div>

        <div className="flex justify-end border-t border-hairline pt-2">
          <Button type="button" size="sm" variant="ghost" data-testid="quick-routing-open-settings" onClick={() => { handleOpenChange(false); onOpenDetailedSettings() }} className="text-accent-blue">
            <span>{qr.openSettings}</span><ArrowRight className="h-3 w-3" aria-hidden="true" />
          </Button>
        </div>
      </PopoverContent>
    </Popover>
  )
}

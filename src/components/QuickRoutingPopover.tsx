import { useState } from 'react'
import { ArrowUpRight, Lock, SlidersHorizontal } from 'lucide-react'
import { Badge } from '@/components/ui/badge'
import { Button } from '@/components/ui/button'
import { Popover, PopoverContent, PopoverTrigger } from '@/components/ui/popover'
import { Select } from '@/components/ui/select'
import { Tooltip } from '@/components/ui/tooltip'
import type { CapabilityId, ProviderProfile, ServiceHubConfig } from '@/lib/ipc'
import {
  ALL_CAPABILITIES,
  applyQuickRouteChoice,
  buildQuickRouteOptions,
  encodeRouteChoice,
} from '@/lib/routing'

const CAPABILITY_LABELS: Record<CapabilityId, string> = {
  ocr: '文档解析',
  chat: '伴读问答',
  vision_qa: '视觉问答',
  translation: '双语翻译',
  embedding: '向量检索',
  reranker: '检索重排',
  dictionary: '离线词典',
  postprocess: '公式纠偏',
}

export interface QuickRoutingPopoverProps {
  config: ServiceHubConfig
  providers: ReadonlyArray<ProviderProfile>
  offlineLock: boolean
  onChangeConfig: (next: ServiceHubConfig, capability: CapabilityId) => void
  onOpenDetailedSettings: () => void
}

export function QuickRoutingPopover({
  config,
  providers,
  offlineLock,
  onChangeConfig,
  onOpenDetailedSettings,
}: QuickRoutingPopoverProps) {
  const [open, setOpen] = useState(false)

  return (
    <Popover open={open} onOpenChange={setOpen}>
      <Tooltip content="快速切换全部 8 项能力路由" side="bottom">
        <PopoverTrigger
          data-testid="quick-routing-trigger"
          aria-label="快速能力路由"
          className="inline-flex h-7 items-center gap-1.5 whitespace-nowrap rounded-md border border-hairline bg-surface-elevated px-2 text-xs font-medium text-ink transition-colors hover:border-ink-muted hover:bg-surface cursor-pointer focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-accent-blue"
        >
          <SlidersHorizontal className="h-3.5 w-3.5 text-ink-muted" aria-hidden="true" />
          <span>路由</span>
        </PopoverTrigger>
      </Tooltip>
      <PopoverContent className="w-[340px] p-0" side="bottom" align="end">
        <div className="flex items-center justify-between gap-2 border-b border-hairline px-3 py-2.5">
          <div className="min-w-0">
            <div className="text-xs font-semibold text-ink">快速能力路由</div>
            <div className="text-[11px] text-ink-muted">切换全部 8 项能力的运行来源</div>
          </div>
          {offlineLock ? (
            <Badge tone="ok" className="shrink-0 gap-1">
              <Lock className="h-2.5 w-2.5" aria-hidden="true" />
              仅本地
            </Badge>
          ) : null}
        </div>

        <div className="max-h-[360px] divide-y divide-hairline overflow-y-auto px-3 py-1 folio-scroll">
          {ALL_CAPABILITIES.map((cap) => {
            const route = config.routes.find((r) => r.capability === cap)
            const options = buildQuickRouteOptions(cap, providers, offlineLock)
            const value = encodeRouteChoice(route)
            const label = CAPABILITY_LABELS[cap] ?? cap

            return (
              <div
                key={cap}
                data-testid={`quick-route-row-${cap}`}
                className="flex items-center justify-between gap-3 py-2"
              >
                <span className="shrink-0 text-xs font-medium text-ink">{label}</span>
                <Select
                  testId={`quick-route-select-${cap}`}
                  ariaLabel={`${label}路由`}
                  size="sm"
                  className="w-[200px]"
                  value={value}
                  options={options.map((opt) => ({
                    value: opt.value,
                    label: opt.label,
                    disabled: opt.disabled,
                  }))}
                  onValueChange={(choice) => {
                    const next = applyQuickRouteChoice(config, cap, choice, providers)
                    if (next !== config) {
                      onChangeConfig(next, cap)
                    }
                  }}
                />
              </div>
            )
          })}
        </div>

        <div className="flex items-center justify-between border-t border-hairline bg-surface/60 px-3 py-2">
          <span className="text-[11px] text-ink-muted">模型与回退策略可在设置中细调</span>
          <Button
            type="button"
            variant="ghost"
            size="sm"
            data-testid="quick-routing-open-settings"
            className="h-7 gap-1 px-2 text-xs text-accent-blue hover:text-accent-blue"
            onClick={() => {
              setOpen(false)
              onOpenDetailedSettings()
            }}
          >
            <span>详细配置</span>
            <ArrowUpRight className="h-3.5 w-3.5" aria-hidden="true" />
          </Button>
        </div>
      </PopoverContent>
    </Popover>
  )
}

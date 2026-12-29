import { Tooltip as BaseTooltip } from '@base-ui/react/tooltip'
import { Info } from 'lucide-react'
import type { ComponentProps } from 'react'
import { TOOLTIP_CLOSE_DELAY_MS, TOOLTIP_DELAY_MS } from '@/components/ui/tooltip'
import { cn } from '@/lib/utils'

export interface InfoHintProps {
  content: string
  ariaLabel?: string
  side?: ComponentProps<typeof BaseTooltip.Positioner>['side']
  className?: string
  testId?: string
}

export function InfoHint({
  content,
  ariaLabel = '查看说明',
  side = 'top',
  className,
  testId,
}: InfoHintProps) {
  return (
    <BaseTooltip.Root>
      <BaseTooltip.Trigger
        delay={TOOLTIP_DELAY_MS}
        closeDelay={TOOLTIP_CLOSE_DELAY_MS}
        render={
          <button
            type="button"
            aria-label={ariaLabel}
            data-testid={testId}
            className={cn(
              'inline-flex h-4 w-4 shrink-0 items-center justify-center rounded-full text-ink-muted transition-colors hover:text-ink focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-accent-blue cursor-help',
              className,
            )}
          />
        }
      >
        <Info className="h-3.5 w-3.5" aria-hidden="true" />
      </BaseTooltip.Trigger>
      <BaseTooltip.Portal>
        <BaseTooltip.Positioner side={side} sideOffset={8} className="z-[60]">
          <BaseTooltip.Popup className="max-w-xs whitespace-normal break-words rounded-md border border-hairline bg-surface-elevated px-2.5 py-1.5 text-[11px] font-medium leading-relaxed text-ink shadow-md">
            {content}
          </BaseTooltip.Popup>
        </BaseTooltip.Positioner>
      </BaseTooltip.Portal>
    </BaseTooltip.Root>
  )
}

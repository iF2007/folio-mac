import { Tooltip as BaseTooltip } from '@base-ui/react/tooltip'
import type { ComponentProps, ReactNode } from 'react'
import { cn } from '@/lib/utils'

/** Unified fast tooltip hover delay across the app (strictly < 250ms baseline and <= 300ms). */
export const TOOLTIP_DELAY_MS = 120

export function TooltipProvider({ children }: { children: ReactNode }) {
  return (
    <BaseTooltip.Provider delay={TOOLTIP_DELAY_MS} closeDelay={0} timeout={400}>
      {children}
    </BaseTooltip.Provider>
  )
}

export interface TooltipProps {
  content?: string | null
  side?: ComponentProps<typeof BaseTooltip.Positioner>['side']
  sideOffset?: number
  delay?: number
  disabled?: boolean
  className?: string
  children: ReactNode
}

export function Tooltip({
  content,
  side = 'right',
  sideOffset = 8,
  delay,
  disabled = false,
  className,
  children,
}: TooltipProps) {
  const trimmed = content?.trim() ?? ''
  if (disabled || trimmed.length === 0) {
    return <>{children}</>
  }

  return (
    <BaseTooltip.Root>
      <BaseTooltip.Trigger
        delay={delay ?? TOOLTIP_DELAY_MS}
        closeDelay={0}
        render={<span className={cn('inline-flex', className)}>{children}</span>}
      />
      <BaseTooltip.Portal>
        <BaseTooltip.Positioner side={side} sideOffset={sideOffset} className="z-50">
          <BaseTooltip.Popup className="max-w-xs break-words rounded-md border border-hairline bg-surface-elevated px-2 py-1 text-[11px] font-medium text-ink shadow-md">
            {trimmed}
          </BaseTooltip.Popup>
        </BaseTooltip.Positioner>
      </BaseTooltip.Portal>
    </BaseTooltip.Root>
  )
}

import { Tooltip as BaseTooltip } from '@base-ui/react/tooltip'
import type { ComponentProps, ReactNode } from 'react'

export const TOOLTIP_DELAY_MS = 100
export const TOOLTIP_CLOSE_DELAY_MS = 0

export function TooltipProvider({
  delay = TOOLTIP_DELAY_MS,
  closeDelay = TOOLTIP_CLOSE_DELAY_MS,
  children,
}: {
  delay?: number
  closeDelay?: number
  children: ReactNode
}) {
  return (
    <BaseTooltip.Provider delay={delay} closeDelay={closeDelay}>
      {children}
    </BaseTooltip.Provider>
  )
}

export function Tooltip({
  content,
  side = 'right',
  delay = TOOLTIP_DELAY_MS,
  children,
}: {
  content: string
  side?: ComponentProps<typeof BaseTooltip.Positioner>['side']
  delay?: number
  children: ReactNode
}) {
  return (
    <BaseTooltip.Root>
      <BaseTooltip.Trigger
        delay={delay}
        closeDelay={TOOLTIP_CLOSE_DELAY_MS}
        render={<span className="inline-flex">{children}</span>}
      />
      <BaseTooltip.Portal>
        <BaseTooltip.Positioner side={side} sideOffset={8} className="z-50">
          <BaseTooltip.Popup className="rounded-md border border-hairline bg-surface-elevated px-2 py-1 text-[11px] font-medium text-ink shadow-md">
            {content}
          </BaseTooltip.Popup>
        </BaseTooltip.Positioner>
      </BaseTooltip.Portal>
    </BaseTooltip.Root>
  )
}

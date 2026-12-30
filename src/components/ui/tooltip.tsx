import { Tooltip as BaseTooltip } from '@base-ui/react/tooltip'
import type { ComponentProps, ReactElement, ReactNode } from 'react'
import { cn } from '@/lib/utils'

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
  popupClassName,
  children,
  trigger,
}: {
  content: ReactNode
  side?: ComponentProps<typeof BaseTooltip.Positioner>['side']
  delay?: number
  popupClassName?: string
} & ({ children: ReactNode; trigger?: never } | { children?: never; trigger: ReactElement })) {
  return (
    <BaseTooltip.Root>
      <BaseTooltip.Trigger
        delay={delay}
        closeDelay={TOOLTIP_CLOSE_DELAY_MS}
        render={trigger ?? <span className="inline-flex">{children}</span>}
      />
      <BaseTooltip.Portal>
        <BaseTooltip.Positioner side={side} sideOffset={8} className="z-[60]">
          <BaseTooltip.Popup
            className={cn(
              'max-w-xs whitespace-normal break-words rounded-md border border-hairline bg-surface-elevated px-2.5 py-1.5 text-[11px] font-medium leading-relaxed text-ink shadow-md',
              popupClassName,
            )}
          >
            {content}
          </BaseTooltip.Popup>
        </BaseTooltip.Positioner>
      </BaseTooltip.Portal>
    </BaseTooltip.Root>
  )
}

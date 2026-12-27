import { Popover as BasePopover } from '@base-ui/react/popover'
import type { ComponentProps } from 'react'
import { cn } from '@/lib/utils'

export const Popover = BasePopover.Root
export const PopoverTrigger = BasePopover.Trigger
export const PopoverClose = BasePopover.Close

export function PopoverContent({
  className,
  side = 'bottom',
  align = 'end',
  sideOffset = 6,
  ...props
}: ComponentProps<typeof BasePopover.Popup> & {
  side?: ComponentProps<typeof BasePopover.Positioner>['side']
  align?: ComponentProps<typeof BasePopover.Positioner>['align']
  sideOffset?: number
}) {
  return (
    <BasePopover.Portal>
      <BasePopover.Positioner side={side} align={align} sideOffset={sideOffset} className="z-40">
        <BasePopover.Popup
          className={cn(
            'rounded-lg border border-hairline bg-surface-elevated p-3 text-xs text-ink shadow-xl focus:outline-none',
            className,
          )}
          {...props}
        />
      </BasePopover.Positioner>
    </BasePopover.Portal>
  )
}

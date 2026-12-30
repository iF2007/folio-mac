import { Check, type LucideIcon } from 'lucide-react'
import { useState, type ReactNode } from 'react'
import { Button } from '@/components/ui/button'
import { Popover, PopoverContent, PopoverTrigger } from '@/components/ui/popover'
import { Tooltip } from '@/components/ui/tooltip'
import { cn } from '@/lib/utils'

export const OPTION_POPUP_CLASS =
  'rounded-lg border border-hairline bg-surface-elevated p-1.5 text-xs text-ink shadow-xl focus:outline-none'

export const OPTION_ITEM_ACTIVE_CLASS = 'bg-accent-blue-soft font-semibold text-accent-blue'

export interface HeaderOptionItem<T extends string> {
  value: T
  label: string
  secondaryLabel?: string
  leading?: ReactNode
  testId?: string
}

export function HeaderOptionMenu<T extends string>({
  value,
  options,
  triggerLabel,
  triggerLeading,
  triggerAriaLabel,
  triggerTooltip,
  triggerTestId,
  menuTitle,
  menuTestId,
  menuClassName,
  className,
  onSelect,
}: {
  value: T
  options: ReadonlyArray<HeaderOptionItem<T>>
  triggerLabel: string
  triggerLeading: ReactNode
  triggerAriaLabel: string
  triggerTooltip: string
  triggerTestId: string
  menuTitle: string
  menuTestId: string
  menuClassName?: string
  className?: string
  onSelect: (next: T) => void
}) {
  const [open, setOpen] = useState(false)

  return (
    <Popover open={open} onOpenChange={setOpen}>
      <Tooltip content={triggerTooltip} side="bottom">
        <PopoverTrigger render={
          <Button
            type="button"
            variant="ghost"
            size="sm"
            aria-label={triggerAriaLabel}
            aria-haspopup="menu"
            data-testid={triggerTestId}
            className={cn('gap-1.5 px-2', className)}
          >
            {triggerLeading}
            <span className="whitespace-nowrap">{triggerLabel}</span>
          </Button>
        } />
      </Tooltip>
      <PopoverContent
        align="end"
        sideOffset={6}
        role="menu"
        data-testid={menuTestId}
        className={cn(OPTION_POPUP_CLASS, 'w-44 space-y-0.5', menuClassName)}
      >
        <p className="px-2 py-1 text-[10px] font-semibold text-ink-muted">{menuTitle}</p>
        {options.map((opt) => {
          const active = opt.value === value
          return (
            <button
              key={opt.value}
              type="button"
              role="menuitemradio"
              aria-checked={active}
              data-testid={opt.testId}
              onClick={() => {
                onSelect(opt.value)
                setOpen(false)
              }}
              className={cn(
                'flex w-full cursor-pointer items-center justify-between gap-2 rounded-md px-2.5 py-1.5 text-left text-xs transition-colors',
                active ? OPTION_ITEM_ACTIVE_CLASS : 'text-ink hover:bg-surface',
              )}
            >
              <span className="flex min-w-0 items-center gap-2">
                {opt.leading}
                <span className="flex min-w-0 flex-col leading-tight">
                  <span className="truncate">{opt.label}</span>
                  {opt.secondaryLabel && (
                    <span className="truncate text-[10px] font-normal text-ink-muted">{opt.secondaryLabel}</span>
                  )}
                </span>
              </span>
              {active && <Check className="h-3.5 w-3.5 shrink-0 text-accent-blue" aria-hidden="true" />}
            </button>
          )
        })}
      </PopoverContent>
    </Popover>
  )
}

export function renderMenuIcon(Icon: LucideIcon) {
  return <Icon className="h-3.5 w-3.5 shrink-0" aria-hidden="true" />
}

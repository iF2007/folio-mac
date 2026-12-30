import { Select as BaseSelect } from '@base-ui/react/select'
import { Check, ChevronDown } from 'lucide-react'
import { OPTION_POPUP_CLASS } from '@/components/HeaderOptionMenu'
import { useHoverTooltip } from '@/components/ui/tooltip'
import { useI18n } from '@/lib/i18n'
import { cn } from '@/lib/utils'

export interface SelectOption<T extends string = string> {
  value: T
  label: string
  disabled?: boolean
}

export interface SelectProps<T extends string = string> {
  value: T
  onValueChange: (value: T) => void
  options: ReadonlyArray<SelectOption<T>>
  ariaLabel: string
  placeholder?: string
  disabled?: boolean
  size?: 'sm' | 'md'
  className?: string
  testId?: string
}

export function Select<T extends string = string>({
  value,
  onValueChange,
  options,
  ariaLabel,
  placeholder,
  disabled,
  size = 'md',
  className,
  testId,
}: SelectProps<T>) {
  const { t } = useI18n()
  const hover = useHoverTooltip()
  const resolvedPlaceholder = placeholder ?? t.common.placeholderSelect
  const selectedLabel = options.find((opt) => opt.value === value)?.label
  const displayText = selectedLabel ?? resolvedPlaceholder

  return (
    <>
      <BaseSelect.Root
        value={value}
        disabled={disabled}
        onOpenChange={(open) => { if (open) hover.hide() }}
        onValueChange={(next) => {
          hover.hide()
          if (next !== null) onValueChange(next as T)
        }}
      >
        <BaseSelect.Trigger
          aria-label={ariaLabel}
          data-testid={testId}
          onPointerEnter={(e) => hover.show(e.currentTarget, displayText, 'top')}
          onPointerLeave={hover.hide}
          onBlur={hover.hide}
          className={cn(
            'inline-flex min-w-0 max-w-full items-center justify-between gap-2 overflow-hidden rounded-md border border-hairline bg-surface-elevated text-ink transition-colors hover:border-ink-muted focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-accent-blue disabled:cursor-not-allowed disabled:opacity-50 cursor-pointer',
            size === 'sm' ? 'h-7 px-2 text-[11px]' : 'h-8 px-2.5 text-xs',
            className,
          )}
        >
          <BaseSelect.Value
            placeholder={resolvedPlaceholder}
            className="min-w-0 flex-1 truncate text-left whitespace-nowrap"
          >
            {displayText}
          </BaseSelect.Value>
          <BaseSelect.Icon className="shrink-0 text-ink-muted">
            <ChevronDown className="h-3.5 w-3.5 shrink-0" aria-hidden="true" />
          </BaseSelect.Icon>
        </BaseSelect.Trigger>
        <BaseSelect.Portal>
          <BaseSelect.Positioner sideOffset={4} alignItemWithTrigger={false} className="z-50">
            <BaseSelect.Popup
              onPointerLeave={hover.hide}
              className={cn('max-h-64 min-w-[var(--anchor-width)] max-w-[min(440px,90vw)] overflow-y-auto folio-scroll', OPTION_POPUP_CLASS)}
            >
              {options.map((opt) => (
                <BaseSelect.Item
                  key={opt.value}
                  value={opt.value}
                  disabled={opt.disabled}
                  onPointerEnter={(e) => hover.show(e.currentTarget, opt.label, 'right')}
                  onPointerLeave={hover.hide}
                  className="flex cursor-pointer items-center justify-between gap-3 rounded-md px-2.5 py-1.5 text-xs text-ink outline-none select-none data-[selected]:bg-accent-blue-soft data-[selected]:font-semibold data-[selected]:text-accent-blue data-[highlighted]:bg-surface data-[disabled]:cursor-not-allowed data-[disabled]:opacity-50"
                >
                  <BaseSelect.ItemText className="min-w-0 flex-1 truncate">{opt.label}</BaseSelect.ItemText>
                  <BaseSelect.ItemIndicator>
                    <Check className="h-3.5 w-3.5 shrink-0 text-accent-blue" aria-hidden="true" />
                  </BaseSelect.ItemIndicator>
                </BaseSelect.Item>
              ))}
            </BaseSelect.Popup>
          </BaseSelect.Positioner>
        </BaseSelect.Portal>
      </BaseSelect.Root>
      {hover.overlay}
    </>
  )
}

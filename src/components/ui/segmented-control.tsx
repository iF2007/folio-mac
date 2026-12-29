import type { ReactNode } from 'react'
import { cn } from '@/lib/utils'

export interface SegmentedControlOption<T extends string = string> {
  value: T
  label: ReactNode
  disabled?: boolean
  testId?: string
  ariaLabel?: string
}

export interface SegmentedControlProps<T extends string = string> {
  value: T
  onValueChange: (value: T) => void
  options: ReadonlyArray<SegmentedControlOption<T>>
  ariaLabel: string
  size?: 'sm' | 'md'
  disabled?: boolean
  testIdPrefix?: string
  className?: string
}

export function SegmentedControl<T extends string = string>({
  value,
  onValueChange,
  options,
  ariaLabel,
  size = 'sm',
  disabled = false,
  testIdPrefix,
  className,
}: SegmentedControlProps<T>) {
  return (
    <div
      role="group"
      aria-label={ariaLabel}
      className={cn(
        'inline-flex flex-wrap items-center gap-0.5 rounded-md border border-hairline bg-canvas/70 p-0.5',
        className,
      )}
    >
      {options.map((option) => {
        const active = value === option.value
        const isDisabled = disabled || Boolean(option.disabled)
        return (
          <button
            key={option.value}
            type="button"
            aria-pressed={active}
            aria-label={option.ariaLabel}
            disabled={isDisabled}
            data-testid={
              option.testId ?? (testIdPrefix ? `${testIdPrefix}-${option.value}` : undefined)
            }
            onClick={() => {
              if (!isDisabled) onValueChange(option.value)
            }}
            className={cn(
              'inline-flex items-center justify-center gap-1 rounded-[5px] font-medium whitespace-nowrap select-none transition-colors focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-accent-blue disabled:pointer-events-none disabled:opacity-50 cursor-pointer',
              size === 'sm' ? 'h-6 px-2 text-xs' : 'h-7 px-2.5 text-xs',
              active
                ? 'bg-accent-blue-btn text-white shadow-xs ring-1 ring-accent-blue/60'
                : 'text-ink-secondary hover:bg-surface-elevated hover:text-ink',
            )}
          >
            {option.label}
          </button>
        )
      })}
    </div>
  )
}

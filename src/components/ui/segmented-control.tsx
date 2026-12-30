import type { ReactNode } from 'react'
import { Button } from '@/components/ui/button'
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
          <Button
            key={option.value}
            type="button"
            size="sm"
            variant={active ? 'default' : 'ghost'}
            aria-pressed={active}
            aria-label={option.ariaLabel}
            disabled={isDisabled}
            data-testid={
              option.testId ?? (testIdPrefix ? `${testIdPrefix}-${option.value}` : undefined)
            }
            onClick={() => onValueChange(option.value)}
            className={cn('gap-1 rounded-[5px]', size === 'sm' && 'h-6 px-2')}
          >
            {option.label}
          </Button>
        )
      })}
    </div>
  )
}

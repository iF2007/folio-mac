import type { ReactNode } from 'react'
import { InfoHint } from '@/components/ui/info-hint'
import { Input } from '@/components/ui/input'
import { Select } from '@/components/ui/select'
import { Switch } from '@/components/ui/switch'
import { cn } from '@/lib/utils'

export function SectionCard({
  variant = 'surface',
  testId,
  className,
  children,
}: {
  variant?: 'surface' | 'canvas' | 'lg'
  testId?: string
  className?: string
  children: ReactNode
}) {
  const base =
    variant === 'lg'
      ? 'rounded-lg border border-hairline bg-surface p-3.5'
      : variant === 'canvas'
        ? 'rounded-md border border-hairline bg-canvas/50 p-3'
        : 'rounded-md border border-hairline bg-surface p-3.5'
  return (
    <section data-testid={testId} className={cn(base, className)}>
      {children}
    </section>
  )
}

export function ActionWithHint({
  hint,
  hintAriaLabel,
  hintTestId,
  children,
}: {
  hint?: string | null
  hintAriaLabel: string
  hintTestId: string
  children: ReactNode
}) {
  return (
    <span className="inline-flex items-center gap-1">
      {children}
      {hint && <InfoHint content={hint} ariaLabel={hintAriaLabel} testId={hintTestId} />}
    </span>
  )
}

export function LabeledInput({
  id,
  label,
  value,
  onChange,
  placeholder,
  testId,
  className,
  mono = true,
  inputClassName,
}: {
  id: string
  label: string
  value: string
  onChange: (v: string) => void
  placeholder?: string
  testId?: string
  className?: string
  mono?: boolean
  inputClassName?: string
}) {
  return (
    <div className={cn('space-y-1.5 text-xs', className)}>
      <label htmlFor={id} className="flex h-5 items-center text-ink-secondary">
        {label}
      </label>
      <Input
        id={id}
        type="text"
        value={value}
        onChange={(e) => onChange(e.target.value)}
        placeholder={placeholder}
        data-testid={testId}
        className={cn(mono && 'font-mono', inputClassName)}
      />
    </div>
  )
}

export function SettingSwitchRow({
  label,
  note,
  checked,
  onCheckedChange,
  className,
  testId,
  hint,
  hintAriaLabel,
  hintTestId,
}: {
  label: string
  note?: string
  checked: boolean
  onCheckedChange: (checked: boolean) => void
  className?: string
  testId?: string
  hint?: string
  hintAriaLabel?: string
  hintTestId?: string
}) {
  return (
    <div className={cn('flex items-center justify-between gap-3 text-xs', className)}>
      <div className="space-y-0.5">
        <div className="flex items-center gap-1.5">
          <span className="font-medium text-ink">{label}</span>
          {hint && hintAriaLabel && hintTestId && (
            <InfoHint content={hint} ariaLabel={hintAriaLabel} testId={hintTestId} />
          )}
        </div>
        {note && <p className="text-[11px] text-ink-muted">{note}</p>}
      </div>
      <Switch
        aria-label={label}
        data-testid={testId}
        checked={checked}
        onCheckedChange={onCheckedChange}
      />
    </div>
  )
}

export function LabeledSelect<T extends string>({
  label,
  ariaLabel,
  testId,
  value,
  options,
  onValueChange,
  note,
}: {
  label: string
  ariaLabel?: string
  testId?: string
  value: T
  options: ReadonlyArray<{ value: T; label: string }>
  onValueChange: (next: T) => void
  note?: string
}) {
  return (
    <div className="space-y-1.5 text-xs">
      <span className="flex h-5 items-center text-ink-secondary">{label}</span>
      <Select
        ariaLabel={ariaLabel ?? label}
        testId={testId}
        value={value}
        className="w-full"
        options={options}
        onValueChange={onValueChange}
      />
      {note && <p className="text-[11px] text-ink-muted">{note}</p>}
    </div>
  )
}

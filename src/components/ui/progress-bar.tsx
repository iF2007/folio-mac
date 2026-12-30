import type { ComponentProps } from 'react'
import { cn } from '@/lib/utils'

const fills = { blue: 'bg-accent-blue', amber: 'bg-amber-highlight', danger: 'bg-danger' } as const

export function ProgressBar({ value, max = 100, label, size = 'md', tone = 'blue', className, children, ...props }: ComponentProps<'div'> & {
  value: number
  max?: number
  label: string
  size?: 'sm' | 'md'
  tone?: keyof typeof fills
}) {
  const limit = Number.isFinite(max) && max > 0 ? max : 100
  const current = Number.isFinite(value) ? Math.max(0, Math.min(limit, value)) : 0
  return (
    <div role="progressbar" aria-label={label} aria-valuemin={0} aria-valuemax={limit} aria-valuenow={current} className={cn('relative w-full overflow-hidden rounded-full bg-surface-elevated', size === 'sm' ? 'h-1' : 'h-1.5', className)} {...props}>
      <div className={cn('h-full motion-safe:transition-[width]', fills[tone])} style={{ width: String(current / limit * 100) + '%' }} />
      {children}
    </div>
  )
}

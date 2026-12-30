import type { ReactNode } from 'react'
import { cn } from '@/lib/utils'

export interface EmptyStateProps {
  icon?: ReactNode
  heading: string
  description: string
  actions?: ReactNode
  footer?: ReactNode
  className?: string
}

export function EmptyState({
  icon,
  heading,
  description,
  actions,
  footer,
  className,
}: EmptyStateProps) {
  return (
    <div
      className={cn(
        'rounded-lg border border-hairline bg-surface p-8 text-center',
        className,
      )}
    >
      {icon && (
        <div className="mx-auto mb-3 flex h-10 w-10 items-center justify-center rounded-full border border-hairline bg-surface-elevated text-ink-secondary">
          {icon}
        </div>
      )}
      <h2 className="text-sm font-semibold text-ink">{heading}</h2>
      {description && (
        <p className="mx-auto mt-1.5 max-w-md text-xs leading-relaxed text-ink-secondary">{description}</p>
      )}
      {actions && (
        <div className="mt-4 flex flex-wrap items-center justify-center gap-2">{actions}</div>
      )}
      {footer && <div className="mt-4 text-[11px] text-ink-muted">{footer}</div>}
    </div>
  )
}

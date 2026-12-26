import type { ReactNode } from 'react'
import { cn } from '@/lib/utils'

export interface EmptyStateProps {
  icon?: ReactNode
  heading: string
  description: string
  details?: ReadonlyArray<string>
  actions?: ReactNode
  footer?: ReactNode
  className?: string
}

export function EmptyState({
  icon,
  heading,
  description,
  details,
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
      <p className="mx-auto mt-1.5 max-w-md text-xs leading-relaxed text-ink-secondary">
        {description}
      </p>
      {actions && (
        <div className="mt-4 flex flex-wrap items-center justify-center gap-2">{actions}</div>
      )}
      {details && details.length > 0 && (
        <ul className="mx-auto mt-5 max-w-md space-y-1 border-t border-hairline pt-4 text-left text-[11px] text-ink-muted">
          {details.map((line) => (
            <li key={line} className="flex items-start gap-2">
              <span className="mt-1.5 h-1 w-1 shrink-0 rounded-full bg-ink-muted" aria-hidden="true" />
              <span>{line}</span>
            </li>
          ))}
        </ul>
      )}
      {footer && <div className="mt-4 text-[11px] text-ink-muted">{footer}</div>}
    </div>
  )
}

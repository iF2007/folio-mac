import { cva, type VariantProps } from 'class-variance-authority'
import type { HTMLAttributes } from 'react'
import { cn } from '@/lib/utils'

const badgeVariants = cva(
  'inline-flex items-center gap-1.5 rounded-full border px-2.5 py-0.5 text-[11px] font-medium tabular-nums whitespace-nowrap',
  {
    variants: {
      tone: {
        neutral: 'border-hairline bg-surface-elevated text-ink-secondary',
        blue: 'border-accent-blue/30 bg-accent-blue-soft text-accent-blue',
        amber: 'border-amber-highlight/35 bg-amber-soft text-amber-text',
        ok: 'border-status-ok/30 bg-status-ok/10 text-status-ok',
        danger: 'border-danger/35 bg-danger/10 text-danger',
      },
    },
    defaultVariants: {
      tone: 'neutral',
    },
  },
)

export interface BadgeProps
  extends HTMLAttributes<HTMLSpanElement>,
    VariantProps<typeof badgeVariants> {}

export function Badge({ className, tone, ...props }: BadgeProps) {
  return <span className={cn(badgeVariants({ tone }), className)} {...props} />
}

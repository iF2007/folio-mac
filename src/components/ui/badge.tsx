import { cva, type VariantProps } from 'class-variance-authority'
import {
  Check, CircleAlert, CircleArrowUp, CircleCheck, CircleDashed, CircleHelp, CircleMinus,
  CirclePause, Cloud, Download, GitMerge, HardDrive, KeyRound, Layers, LoaderCircle, Lock, LockOpen,
  Monitor, Plug, ShieldOff, TriangleAlert, type LucideIcon,
} from 'lucide-react'
import type { HTMLAttributes } from 'react'
import { useI18n } from '@/lib/i18n'
import { cn } from '@/lib/utils'

const badgeVariants = cva(
  'inline-flex items-center gap-1.5 rounded-full border px-2.5 py-0.5 text-[11px] font-medium tabular-nums whitespace-nowrap',
  {
    variants: {
      tone: {
        neutral: 'border-hairline bg-surface-elevated text-ink-secondary',
        muted: 'border-dashed border-ink-muted/45 bg-transparent text-ink-muted',
        ready: 'border-status-ready/35 bg-status-ready/10 text-status-ready',
        blue: 'border-accent-blue/35 bg-accent-blue-soft text-accent-blue',
        amber: 'border-amber-highlight/40 bg-amber-soft text-amber-text',
        ok: 'border-status-ok/35 bg-status-ok/12 text-status-ok',
        danger: 'border-danger/35 bg-danger/10 text-danger',
        local: 'border-local-border bg-local-bg text-local-text',
        cloud: 'border-cloud-border bg-cloud-bg text-cloud-text',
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

type StatusTone = NonNullable<VariantProps<typeof badgeVariants>['tone']>

const STATUS_META = {
  enabled: { tone: 'blue', Icon: CircleCheck },
  disabled: { tone: 'neutral', Icon: CircleMinus },
  available: { tone: 'ready', Icon: HardDrive },
  missing: { tone: 'muted', Icon: Download },
  partial: { tone: 'amber', Icon: Layers },
  working: { tone: 'blue', Icon: LoaderCircle },
  running: { tone: 'ok', Icon: null },
  stopped: { tone: 'neutral', Icon: CirclePause },
  external: { tone: 'neutral', Icon: Plug },
  configured: { tone: 'ready', Icon: KeyRound },
  unconfigured: { tone: 'muted', Icon: CircleDashed },
  saved: { tone: 'ok', Icon: Check },
  unknown: { tone: 'muted', Icon: CircleHelp },
  warning: { tone: 'amber', Icon: TriangleAlert },
  error: { tone: 'danger', Icon: CircleAlert },
  success: { tone: 'ok', Icon: Check },
  update: { tone: 'blue', Icon: CircleArrowUp },
  blocked: { tone: 'amber', Icon: ShieldOff },
  local: { tone: 'local', Icon: Monitor },
  cloud: { tone: 'cloud', Icon: Cloud },
  follow: { tone: 'neutral', Icon: GitMerge },
  offline: { tone: 'ok', Icon: Lock },
  online: { tone: 'neutral', Icon: LockOpen },
} as const satisfies Record<string, { tone: StatusTone; Icon: LucideIcon | null }>

export type StatusKind = keyof typeof STATUS_META

export type ProviderDotState =
  | 'running'
  | 'working'
  | 'error'
  | 'blocked'
  | 'warning'
  | 'enabled'
  | 'ready'
  | 'partial'
  | 'missing'
  | 'inactive'

const DOT_CLASSES: Record<ProviderDotState, string> = {
  running: 'bg-status-ok ring-2 ring-status-ok/30',
  working: 'bg-accent-blue ring-2 ring-accent-blue/25 motion-safe:animate-pulse',
  error: 'bg-danger ring-2 ring-danger/25',
  blocked: 'bg-amber-highlight ring-2 ring-amber-highlight/25',
  warning: 'bg-amber-highlight ring-2 ring-amber-highlight/25',
  enabled: 'bg-accent-blue',
  ready: 'bg-status-ready',
  partial: 'bg-amber-highlight/80',
  missing: 'border border-dashed border-ink-muted/75 bg-transparent',
  inactive: 'border border-ink-muted/55 bg-transparent',
}

export function StatusDot({
  state,
  title,
  className,
}: {
  state: ProviderDotState
  title?: string
  className?: string
}) {
  return (
    <span
      aria-hidden="true"
      data-status-dot={state}
      title={title}
      className={cn('inline-block size-2 shrink-0 rounded-full', DOT_CLASSES[state], className)}
    />
  )
}

export function StatusBadge({ state, label, iconOnly = false, className, ...props }: Omit<BadgeProps, 'tone' | 'children'> & {
  state: StatusKind
  label?: string
  iconOnly?: boolean
}) {
  const { t } = useI18n()
  const { tone, Icon } = STATUS_META[state]
  const text = label ?? t.status[state]
  return (
    <Badge tone={tone} data-state={state} role={iconOnly ? 'img' : undefined} aria-label={iconOnly ? text : undefined}
      title={iconOnly ? text : undefined} className={cn(iconOnly && 'justify-center p-0.5', className)} {...props}>
      {state === 'running' ? (
        <span aria-hidden="true" className="inline-block size-1.5 shrink-0 rounded-full bg-status-ok ring-2 ring-status-ok/30" />
      ) : Icon ? (
        <Icon aria-hidden="true" className={cn('size-3 shrink-0', state === 'working' && 'motion-safe:animate-spin')} />
      ) : null}
      {!iconOnly && <span className="truncate">{text}</span>}
    </Badge>
  )
}

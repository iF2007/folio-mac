import { cva, type VariantProps } from 'class-variance-authority'
import {
  Activity, Check, CircleAlert, CircleArrowUp, CircleCheck, CircleDashed, CircleHelp, CircleMinus,
  CirclePause, Cloud, Download, GitMerge, HardDrive, KeyRound, Layers, LoaderCircle, Lock, LockOpen,
  Monitor, Plug, ShieldOff, TriangleAlert,
} from 'lucide-react'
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

const statuses = {
  enabled: ['已启用', 'ok', CircleCheck],
  disabled: ['未启用', 'neutral', CircleMinus],
  available: ['本地已有', 'blue', HardDrive],
  missing: ['未下载', 'neutral', Download],
  partial: ['部分已有', 'amber', Layers],
  working: ['进行中', 'blue', LoaderCircle],
  running: ['运行中', 'ok', Activity],
  stopped: ['已停止', 'neutral', CirclePause],
  external: ['外部服务', 'neutral', Plug],
  configured: ['已配置', 'blue', KeyRound],
  unconfigured: ['未配置', 'neutral', CircleDashed],
  saved: ['已保存', 'ok', Check],
  unknown: ['未检测', 'neutral', CircleHelp],
  warning: ['需处理', 'amber', TriangleAlert],
  error: ['失败', 'danger', CircleAlert],
  success: ['已完成', 'ok', Check],
  update: ['有新版本', 'blue', CircleArrowUp],
  blocked: ['已阻止', 'amber', ShieldOff],
  local: ['本地', 'local', Monitor],
  cloud: ['云端', 'cloud', Cloud],
  follow: ['跟随主问答', 'neutral', GitMerge],
  offline: ['离线锁已开启', 'ok', Lock],
  online: ['离线锁已关闭', 'neutral', LockOpen],
} as const

export type StatusKind = keyof typeof statuses

export function StatusBadge({ state, label, iconOnly = false, className, ...props }: Omit<BadgeProps, 'tone' | 'children'> & {
  state: StatusKind
  label?: string
  iconOnly?: boolean
}) {
  const [defaultLabel, tone, Icon] = statuses[state]
  const text = label ?? defaultLabel
  return (
    <Badge tone={tone} data-state={state} role={iconOnly ? 'img' : undefined} aria-label={iconOnly ? text : undefined}
      title={iconOnly ? text : undefined} className={cn(iconOnly && 'justify-center p-0.5', className)} {...props}>
      <Icon aria-hidden="true" className={cn('size-3 shrink-0', state === 'working' && 'motion-safe:animate-spin')} />
      {!iconOnly && <span className="truncate">{text}</span>}
    </Badge>
  )
}

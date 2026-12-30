import type { ComponentProps } from 'react'
import { StatusBadge } from '@/components/ui/badge'
import { Select, type SelectProps } from '@/components/ui/select'
import type { RouteTargetKind } from '@/lib/ipc'
import { cn } from '@/lib/utils'

const routes = {
  local: { stripe: 'border-l-local-text', control: 'border-local-border bg-local-bg text-local-text' },
  cloud: { stripe: 'border-l-cloud-text', control: 'border-cloud-border bg-cloud-bg text-cloud-text' },
  disabled: { stripe: 'border-l-transparent', control: 'text-ink-secondary' },
  follow_chat: { stripe: 'border-l-transparent', control: 'text-ink-secondary' },
} as const

const resolveVisualTarget = (target: RouteTargetKind, followTarget?: 'local' | 'cloud' | null): RouteTargetKind =>
  target === 'follow_chat' && (followTarget === 'local' || followTarget === 'cloud') ? followTarget : target

export const routeStripe = (target: RouteTargetKind, followTarget?: 'local' | 'cloud' | null) =>
  routes[resolveVisualTarget(target, followTarget)].stripe

export function RouteTargetBadge({ target, followTarget, ...props }: Omit<ComponentProps<typeof StatusBadge>, 'state'> & { target?: RouteTargetKind; followTarget?: 'local' | 'cloud' | null }) {
  const effective = target ? resolveVisualTarget(target, followTarget) : undefined
  return <StatusBadge state={effective === 'follow_chat' ? 'follow' : effective ?? 'unknown'} {...props} />
}

export function RouteTargetSelect({ className, value, followTarget, ...props }: SelectProps<RouteTargetKind> & { followTarget?: 'local' | 'cloud' | null }) {
  const effective = resolveVisualTarget(value, followTarget)
  return <Select {...props} value={value} className={cn(routes[effective].control, className)} />
}

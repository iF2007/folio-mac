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

export const routeStripe = (target: RouteTargetKind) => routes[target].stripe

export function RouteTargetBadge({ target, ...props }: Omit<ComponentProps<typeof StatusBadge>, 'state'> & { target?: RouteTargetKind }) {
  return <StatusBadge state={target === 'follow_chat' ? 'follow' : target ?? 'unknown'} {...props} />
}

export function RouteTargetSelect({ className, value, ...props }: SelectProps<RouteTargetKind>) {
  return <Select {...props} value={value} className={cn(routes[value].control, className)} />
}

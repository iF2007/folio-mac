import { Switch as BaseSwitch } from '@base-ui/react/switch'
import type { ComponentProps } from 'react'
import { cn } from '@/lib/utils'

export function Switch({
  className,
  ...props
}: ComponentProps<typeof BaseSwitch.Root>) {
  return (
    <BaseSwitch.Root
      className={cn(
        'relative inline-flex h-5 w-9 shrink-0 cursor-pointer items-center rounded-full border border-ink-muted/45 bg-hairline transition-colors focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-accent-blue data-[checked]:border-accent-blue-border data-[checked]:bg-accent-blue-btn data-[checked]:shadow-xs',
        className,
      )}
      {...props}
    >
      <BaseSwitch.Thumb className="pointer-events-none block h-3.5 w-3.5 translate-x-0.5 rounded-full bg-white shadow-sm ring-1 ring-black/15 transition-transform data-[checked]:translate-x-[18px] data-[checked]:ring-0" />
    </BaseSwitch.Root>
  )
}

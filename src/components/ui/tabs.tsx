import { Tabs as BaseTabs } from '@base-ui/react/tabs'
import type { ComponentProps } from 'react'
import { cn } from '@/lib/utils'

export const Tabs = BaseTabs.Root

export function TabsList({
  className,
  ...props
}: ComponentProps<typeof BaseTabs.List>) {
  return (
    <BaseTabs.List
      className={cn(
        'flex shrink-0 items-center gap-1 overflow-x-auto border-b border-hairline',
        className,
      )}
      {...props}
    />
  )
}

export function TabsTab({
  className,
  ...props
}: ComponentProps<typeof BaseTabs.Tab>) {
  return (
    <BaseTabs.Tab
      className={cn(
        'folio-tab-underline shrink-0 whitespace-nowrap rounded-t-md px-3 py-2 text-xs font-medium text-ink-secondary transition-colors hover:bg-surface-elevated/60 hover:text-ink focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-accent-blue aria-selected:bg-accent-blue-soft/60 aria-selected:font-semibold aria-selected:text-accent-blue cursor-pointer',
        className,
      )}
      {...props}
    />
  )
}

export function TabsPanel({
  className,
  ...props
}: ComponentProps<typeof BaseTabs.Panel>) {
  return (
    <BaseTabs.Panel
      className={cn('focus-visible:outline-none', className)}
      {...props}
    />
  )
}

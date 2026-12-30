import { Info } from 'lucide-react'
import type { ComponentProps } from 'react'
import { Button } from '@/components/ui/button'
import { Tooltip } from '@/components/ui/tooltip'
import { cn } from '@/lib/utils'

export interface InfoHintProps {
  content: string
  ariaLabel?: string
  side?: ComponentProps<typeof Tooltip>['side']
  className?: string
  testId?: string
}

export function InfoHint({
  content,
  ariaLabel = '查看说明',
  side = 'top',
  className,
  testId,
}: InfoHintProps) {
  return (
    <Tooltip content={content} side={side} trigger={
      <Button type="button" variant="ghost" size="icon" aria-label={ariaLabel} data-testid={testId}
        className={cn('size-4 shrink-0 cursor-help rounded-full text-ink-muted', className)}>
        <Info className="size-3.5" aria-hidden="true" />
      </Button>
    } />
  )
}

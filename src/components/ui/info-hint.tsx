import { Info } from 'lucide-react'
import type { ComponentProps } from 'react'
import { Button } from '@/components/ui/button'
import { Tooltip } from '@/components/ui/tooltip'
import { useI18n } from '@/lib/i18n'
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
  ariaLabel,
  side = 'top',
  className,
  testId,
}: InfoHintProps) {
  const { t } = useI18n()
  return (
    <Tooltip content={content} side={side} trigger={
      <Button type="button" variant="ghost" size="icon" aria-label={ariaLabel ?? t.common.viewHint} data-testid={testId}
        className={cn('size-4 shrink-0 cursor-help rounded-full text-ink-muted', className)}>
        <Info className="size-3.5" aria-hidden="true" />
      </Button>
    } />
  )
}

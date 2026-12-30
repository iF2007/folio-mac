import { Tooltip as BaseTooltip } from '@base-ui/react/tooltip'
import { useCallback, useEffect, useRef, useState, type ComponentProps, type ReactElement, type ReactNode } from 'react'
import { createPortal } from 'react-dom'
import { cn } from '@/lib/utils'

export const TOOLTIP_DELAY_MS = 100
export const TOOLTIP_CLOSE_DELAY_MS = 0

export const TOOLTIP_POPUP_CLASS =
  'max-w-xs whitespace-normal break-words rounded-md border border-hairline bg-surface-elevated px-2.5 py-1.5 text-[11px] font-medium leading-relaxed text-ink shadow-md'

export function TooltipProvider({
  delay = TOOLTIP_DELAY_MS,
  closeDelay = TOOLTIP_CLOSE_DELAY_MS,
  children,
}: {
  delay?: number
  closeDelay?: number
  children: ReactNode
}) {
  return (
    <BaseTooltip.Provider delay={delay} closeDelay={closeDelay}>
      {children}
    </BaseTooltip.Provider>
  )
}

export function Tooltip({
  content,
  side = 'right',
  delay = TOOLTIP_DELAY_MS,
  popupClassName,
  children,
  trigger,
}: {
  content: ReactNode
  side?: ComponentProps<typeof BaseTooltip.Positioner>['side']
  delay?: number
  popupClassName?: string
} & ({ children: ReactNode; trigger?: never } | { children?: never; trigger: ReactElement })) {
  return (
    <BaseTooltip.Root>
      <BaseTooltip.Trigger
        delay={delay}
        closeDelay={TOOLTIP_CLOSE_DELAY_MS}
        render={trigger ?? <span className="inline-flex">{children}</span>}
      />
      <BaseTooltip.Portal>
        <BaseTooltip.Positioner side={side} sideOffset={8} className="z-[60]">
          <BaseTooltip.Popup className={cn(TOOLTIP_POPUP_CLASS, popupClassName)}>
            {content}
          </BaseTooltip.Popup>
        </BaseTooltip.Positioner>
      </BaseTooltip.Portal>
    </BaseTooltip.Root>
  )
}

/** Lightweight single-timer hover tooltip shared by Select and ModelCombobox triggers and items. */
export function useHoverTooltip(delay = TOOLTIP_DELAY_MS) {
  const timerRef = useRef<number | null>(null)
  const [tip, setTip] = useState<{ text: string; top: number; left: number; side: 'top' | 'right' } | null>(null)

  const hide = useCallback(() => {
    if (timerRef.current !== null) {
      window.clearTimeout(timerRef.current)
      timerRef.current = null
    }
    setTip(null)
  }, [])

  const show = useCallback(
    (el: HTMLElement | null, text: string, side: 'top' | 'right' = 'top') => {
      if (!el || !text.trim()) return
      if (timerRef.current !== null) window.clearTimeout(timerRef.current)
      timerRef.current = window.setTimeout(() => {
        timerRef.current = null
        const rect = el.getBoundingClientRect()
        if (side === 'right') {
          const left = Math.min(window.innerWidth - 16, rect.right + 8)
          const top = Math.max(8, Math.min(window.innerHeight - 36, rect.top + rect.height / 2))
          setTip({ text, top, left, side })
        } else {
          const left = Math.max(8, Math.min(window.innerWidth - 8, rect.left + rect.width / 2))
          const top = Math.max(8, rect.top - 8)
          setTip({ text, top, left, side })
        }
      }, delay)
    },
    [delay],
  )

  useEffect(() => () => {
    if (timerRef.current !== null) window.clearTimeout(timerRef.current)
  }, [])

  const overlay =
    tip && typeof document !== 'undefined'
      ? createPortal(
          <div
            role="tooltip"
            className={cn(
              'pointer-events-none fixed z-[70]',
              TOOLTIP_POPUP_CLASS,
              tip.side === 'right' ? '-translate-y-1/2' : '-translate-x-1/2 -translate-y-full',
            )}
            style={{ top: tip.top, left: tip.left }}
          >
            {tip.text}
          </div>,
          document.body,
        )
      : null

  return { show, hide, overlay }
}

import { act, fireEvent, render, screen } from '@testing-library/react'
import { afterEach, describe, expect, it, vi } from 'vitest'
import {
  Tooltip,
  TOOLTIP_CLOSE_DELAY_MS,
  TOOLTIP_DELAY_MS,
  TooltipProvider,
} from './tooltip'

describe('Tooltip speed & rendering', () => {
  afterEach(() => {
    vi.useRealTimers()
  })

  it('uses a hover delay strictly below the 250ms baseline and <= 300ms', () => {
    expect(TOOLTIP_DELAY_MS).toBeGreaterThan(0)
    expect(TOOLTIP_DELAY_MS).toBeLessThan(250)
    expect(TOOLTIP_DELAY_MS).toBeLessThanOrEqual(300)
    expect(TOOLTIP_CLOSE_DELAY_MS).toBe(0)
  })

  it('opens tooltip popup within TOOLTIP_DELAY_MS on mouse hover', () => {
    vi.useFakeTimers()

    render(
      <TooltipProvider>
        <Tooltip content="在访达中查看">
          <button type="button">触发按钮</button>
        </Tooltip>
      </TooltipProvider>,
    )

    const button = screen.getByRole('button', { name: '触发按钮' })
    const triggerWrapper = button.parentElement as HTMLElement

    fireEvent.pointerEnter(triggerWrapper, { pointerType: 'mouse' })
    fireEvent.mouseEnter(triggerWrapper)
    fireEvent.mouseMove(triggerWrapper, { clientX: 10, clientY: 10 })

    act(() => {
      vi.advanceTimersByTime(TOOLTIP_DELAY_MS - 10)
    })
    expect(screen.queryByText('在访达中查看')).not.toBeInTheDocument()

    act(() => {
      vi.advanceTimersByTime(10)
    })
    expect(screen.getByText('在访达中查看')).toBeInTheDocument()
  })
})

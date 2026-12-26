import { fireEvent, render, screen, within } from '@testing-library/react'
import { describe, expect, it } from 'vitest'
import App from './App'
import {
  BANNED_COPY_WORDS,
  EXCLUDED_SCOPE_TERMS,
  NAV_ITEMS,
  SECTION_EMPTY_STATES,
  STATUS_COPY,
} from './lib/copy'

describe('Quiet Atelier Shell', () => {
  it('renders exactly the four rail navigation items (书库 / 阅读 / 摘录 / 设置)', () => {
    render(<App />)
    const nav = screen.getByRole('navigation', { name: '主导航' })
    const buttons = within(nav).getAllByRole('button')
    expect(buttons.map((b) => b.getAttribute('aria-label'))).toEqual([
      '书库',
      '阅读',
      '摘录',
      '设置',
    ])
  })

  it('switches active section when rail buttons are clicked', () => {
    render(<App />)
    fireEvent.click(screen.getByRole('button', { name: '设置' }))
    expect(screen.getByRole('heading', { name: '服务与模型' })).toBeInTheDocument()

    fireEvent.click(screen.getByRole('button', { name: '摘录' }))
    expect(screen.getByRole('heading', { name: '摘录' })).toBeInTheDocument()
  })

  it('defaults to dark theme and cycles dark -> light -> system', () => {
    render(<App />)
    expect(document.documentElement.dataset.theme).toBe('dark')
    const toggle = screen.getByTestId('theme-toggle')
    expect(toggle).toHaveTextContent('深色')

    fireEvent.click(toggle)
    expect(document.documentElement.dataset.theme).toBe('light')
    expect(toggle).toHaveTextContent('浅色')
    expect(
      document.querySelector('meta[name="color-scheme"]')?.getAttribute('content'),
    ).toBe('light')

    fireEvent.click(toggle)
    expect(toggle).toHaveTextContent('跟随系统')
    expect(
      document.querySelector('meta[name="color-scheme"]')?.getAttribute('content'),
    ).toBe('light dark')
  })

  it('displays active cloud count badge and updates offline lock status accurately', () => {
    render(<App />)
    expect(screen.getByTestId('cloud-count-badge')).toHaveTextContent(
      '当前 0 项使用云端',
    )
    expect(screen.getByTestId('offline-lock-status')).toHaveTextContent(
      STATUS_COPY.offlineLockOff,
    )

    fireEvent.click(screen.getByRole('switch', { name: STATUS_COPY.offlineLockToggle }))
    expect(screen.getByTestId('offline-lock-status')).toHaveTextContent(
      STATUS_COPY.offlineLockOn,
    )
  })

  it('contains zero banned AI-fluff words and zero excluded scope terms in UI copy', () => {
    const allCopy = [
      ...NAV_ITEMS.map((item) => item.label),
      STATUS_COPY.activeCloudBadge(0),
      STATUS_COPY.offlineLockOn,
      STATUS_COPY.offlineLockOff,
      STATUS_COPY.offlineBlocked('api.deepseek.com'),
      STATUS_COPY.desktopDisconnected,
      ...Object.values(SECTION_EMPTY_STATES).flatMap((s) => [
        s.heading,
        s.description,
        s.actionLabel,
        ...s.details,
      ]),
    ].join('\n')

    for (const banned of BANNED_COPY_WORDS) {
      expect(allCopy, `found banned word: ${banned}`).not.toContain(banned)
    }
    for (const excluded of EXCLUDED_SCOPE_TERMS) {
      expect(allCopy, `found excluded term: ${excluded}`).not.toContain(excluded)
    }
  })
})

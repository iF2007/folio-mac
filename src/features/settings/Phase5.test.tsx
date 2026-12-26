import { fireEvent, render, screen } from '@testing-library/react'
import { beforeAll, describe, expect, it, vi } from 'vitest'
import { CommandPalette } from './CommandPalette'
import { SystemToolsSection } from './SystemToolsSection'

beforeAll(() => {
  if (typeof globalThis.ResizeObserver === 'undefined') {
    globalThis.ResizeObserver = class {
      observe() {}
      unobserve() {}
      disconnect() {}
    } as unknown as typeof ResizeObserver
  }
  if (!Element.prototype.scrollIntoView) {
    Element.prototype.scrollIntoView = () => {}
  }
})

describe('Phase 5 CommandPalette and SystemToolsSection', () => {
  it('CommandPalette renders commands and invokes selected action', () => {
    const onNavigate = vi.fn()
    const onOpenChange = vi.fn()
    render(
      <CommandPalette
        open
        books={[]}
        offlineLock={false}
        onOpenChange={onOpenChange}
        onNavigate={onNavigate}
        onImport={vi.fn()}
        onOpenBook={vi.fn()}
        onToggleOfflineLock={vi.fn()}
        onToggleSplitPip={vi.fn()}
        onToggleBilingual={vi.fn()}
        onToggleCompanion={vi.fn()}
        onCycleTheme={vi.fn()}
      />,
    )
    expect(screen.getByTestId('command-palette')).toBeInTheDocument()
    fireEvent.click(screen.getByText('打开服务与模型设置'))
    expect(onNavigate).toHaveBeenCalledWith('settings')
    expect(onOpenChange).toHaveBeenCalledWith(false)
  })

  it('SystemToolsSection defaults MCP server OFF and states credential-free backup', () => {
    render(<SystemToolsSection onNotice={vi.fn()} />)
    const mcpSwitch = screen.getByRole('switch', { name: '切换本机只读 MCP 服务' })
    expect(mcpSwitch).toHaveAttribute('aria-checked', 'false')
    expect(screen.getByText(/自动剔除 secrets 表密文与 master\.dek 主密钥/)).toBeInTheDocument()
    expect(screen.getByText('离线 .mdx 词典')).toBeInTheDocument()
    expect(screen.getByText('性能基准台（MINERU_PROFILE_STAGES=1）')).toBeInTheDocument()
  })
})

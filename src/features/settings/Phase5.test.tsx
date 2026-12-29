import { fireEvent, render, screen } from '@testing-library/react'
import { describe, expect, it, vi } from 'vitest'
import { CommandPalette } from './CommandPalette'
import { SystemToolsSection } from './SystemToolsSection'

describe('Phase 5 CommandPalette and SystemToolsSection', () => {
  it('CommandPalette renders commands, invokes selected action, and closes on Escape', () => {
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
        onSetTheme={vi.fn()}
        onApplyPreset={vi.fn()}
        onToggleFont={vi.fn()}
        onReparseCurrentPage={vi.fn()}
        onSearchDocument={vi.fn()}
      />,
    )
    expect(screen.getByTestId('command-palette')).toBeInTheDocument()
    fireEvent.keyDown(document, { key: 'Escape' })
    expect(onOpenChange).toHaveBeenCalledWith(false)

    fireEvent.click(screen.getByText('打开服务与模型设置'))
    expect(onNavigate).toHaveBeenCalledWith('settings')
  })

  it('CommandPalette hides PDF-only split/bilingual/reparse actions when reading an EPUB (B14)', () => {
    render(
      <CommandPalette
        open
        books={[]}
        offlineLock={false}
        activeBookFormat="epub"
        onOpenChange={vi.fn()}
        onNavigate={vi.fn()}
        onImport={vi.fn()}
        onOpenBook={vi.fn()}
        onToggleOfflineLock={vi.fn()}
        onToggleSplitPip={vi.fn()}
        onToggleBilingual={vi.fn()}
        onToggleCompanion={vi.fn()}
        onCycleTheme={vi.fn()}
        onSetTheme={vi.fn()}
        onApplyPreset={vi.fn()}
        onToggleFont={vi.fn()}
        onReparseCurrentPage={vi.fn()}
        onSearchDocument={vi.fn()}
      />,
    )
    expect(screen.queryByText('切换分屏/画中画')).not.toBeInTheDocument()
    expect(screen.queryByText('切换交错双语')).not.toBeInTheDocument()
    expect(screen.queryByText('重排当前页')).not.toBeInTheDocument()
    expect(screen.getByText('开关伴读面板')).toBeInTheDocument()
    expect(screen.getByText('切换字体')).toBeInTheDocument()
  })

  it('SystemToolsSection shows live MCP badge and real MinerU stage placeholder', () => {
    render(<SystemToolsSection onNotice={vi.fn()} />)
    const mcpSwitch = screen.getByRole('switch', { name: '切换本机只读 MCP 服务' })
    expect(mcpSwitch).toHaveAttribute('aria-checked', 'false')
    expect(screen.getByTestId('mcp-status-badge')).toHaveTextContent('已关闭')

    fireEvent.click(mcpSwitch)
    expect(mcpSwitch).toHaveAttribute('aria-checked', 'true')
    expect(screen.getByTestId('mcp-status-badge')).toHaveTextContent('已开启')

    expect(screen.getByText(/自动剔除 secrets 表密文与 master\.dek 主密钥/)).toBeInTheDocument()
    expect(screen.getByText('离线 .mdx 词典')).toBeInTheDocument()
    expect(screen.getByText('性能基准台（MINERU_PROFILE_STAGES=1）')).toBeInTheDocument()
    expect(
      screen.getByPlaceholderText(/MinerU stage: name=layout, elapsed_s=0\.420500, pid=12345/),
    ).toBeInTheDocument()
  })

  it('SystemToolsSection renders GitHub update card with check/install/release controls, progress, and toggles', () => {
    const onCheckUpdate = vi.fn()
    const onInstallUpdate = vi.fn()
    const onOpenReleasePage = vi.fn()
    const onUpdatePrefsChange = vi.fn()

    render(
      <SystemToolsSection
        onNotice={vi.fn()}
        appVersion="0.1.1-alpha.4"
        updates={{ auto_check: true, auto_update: false }}
        updateInfo={{
          current_version: '0.1.1-alpha.4',
          latest_version: '0.1.2-alpha.1',
          latest_tag: 'v0.1.2-alpha.1',
          release_url: 'https://github.com/example/folio-mac/releases/tag/v0.1.2-alpha.1',
          is_prerelease: true,
          has_update: true,
        }}
        updateProgress={{
          stage: 'downloading',
          downloaded_bytes: 5_000_000,
          total_bytes: 10_000_000,
        }}
        onCheckUpdate={onCheckUpdate}
        onInstallUpdate={onInstallUpdate}
        onOpenReleasePage={onOpenReleasePage}
        onUpdatePrefsChange={onUpdatePrefsChange}
      />,
    )

    expect(screen.getByTestId('app-update-card')).toBeInTheDocument()
    expect(screen.getByTestId('app-version-badge')).toHaveTextContent('v0.1.1-alpha.4')
    expect(screen.getByTestId('app-update-status-badge')).toHaveTextContent('发现新版本 v0.1.2-alpha.1')
    expect(screen.getByTestId('app-update-progress')).toHaveTextContent('正在下载更新包')
    expect(screen.getByTestId('app-update-progress')).toHaveTextContent('50%')

    fireEvent.click(screen.getByTestId('open-release-page-btn'))
    expect(onOpenReleasePage).toHaveBeenCalledWith(
      'https://github.com/example/folio-mac/releases/tag/v0.1.2-alpha.1',
    )

    const autoCheck = screen.getByTestId('update-auto-check-switch')
    const autoUpdate = screen.getByTestId('update-auto-update-switch')
    expect(autoCheck).toHaveAttribute('aria-checked', 'true')
    expect(autoUpdate).toHaveAttribute('aria-checked', 'false')
    fireEvent.click(autoCheck)
    expect(onUpdatePrefsChange).toHaveBeenCalledWith({ auto_check: false })
    fireEvent.click(autoUpdate)
    expect(onUpdatePrefsChange).toHaveBeenCalledWith({ auto_update: true })
    expect(screen.getByTestId('update-auto-update-hint')).toBeInTheDocument()
  })
})

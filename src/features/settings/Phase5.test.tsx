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

  it('SystemToolsSection explains MCP access and backup scope and leaves connection and benchmark details closed', () => {
    render(<SystemToolsSection onNotice={vi.fn()} />)
    const mcpSwitch = screen.getByRole('switch', { name: '切换本机只读 MCP 服务' })
    expect(mcpSwitch).toHaveAttribute('aria-checked', 'false')
    expect(screen.getByText('开启后，本机 MCP 客户端可读取资源库。')).toBeInTheDocument()

    const addressSummary = screen.getByText('连接地址')
    expect(addressSummary.closest('details')).not.toHaveAttribute('open')
    fireEvent.click(addressSummary)
    expect(screen.getByText('127.0.0.1:47120')).toBeVisible()

    fireEvent.click(mcpSwitch)
    expect(mcpSwitch).toHaveAttribute('aria-checked', 'true')

    expect(screen.getByText(/包括资源库文档、摘录和设置/)).toBeInTheDocument()
    expect(screen.getByText(/移除密钥栏保存的 API Key 和可识别的凭据/)).toBeInTheDocument()
    expect(screen.getByText(/恢复后可能需要重新填写凭据/)).toBeInTheDocument()
    expect(screen.getByText('离线 .mdx 词典')).toBeInTheDocument()
    const benchmarkSummary = screen.getByText('性能基准')
    expect(benchmarkSummary.closest('details')).not.toHaveAttribute('open')
    fireEvent.click(benchmarkSummary)
    expect(screen.getByRole('textbox', { name: '基准日志输入' })).toBeVisible()
    expect(screen.getByRole('button', { name: '解析日志' })).toBeVisible()

    fireEvent.click(screen.getByRole('button', { name: '恢复备份' }))
    const restoreDialog = screen.getByRole('dialog', { name: '恢复备份？' })
    expect(restoreDialog).toHaveTextContent('备份会替换现有资源库、摘录和设置。恢复后可能需要重新填写凭据。')
  })

  it('SystemToolsSection renders GitHub update card with check/install/release controls, progress, and toggles', () => {
    const onCheckUpdate = vi.fn()
    const onInstallUpdate = vi.fn()
    const onOpenReleasePage = vi.fn()
    const onUpdatePrefsChange = vi.fn()

    const props = {
      onNotice: vi.fn(),
      appVersion: '0.1.1-alpha.6',
      updates: { auto_check: true, auto_update: false },
      updateInfo: {
        current_version: '0.1.1-alpha.6',
        latest_version: '0.1.2-alpha.1',
        latest_tag: 'v0.1.2-alpha.1',
        release_url: 'https://github.com/example/folio-mac/releases/tag/v0.1.2-alpha.1',
        is_prerelease: true,
        has_update: true,
      },
      onCheckUpdate, onInstallUpdate, onOpenReleasePage, onUpdatePrefsChange,
    }
    const { rerender } = render(
      <SystemToolsSection {...props}
        updateProgress={{
          stage: 'downloading',
          downloaded_bytes: 5_000_000,
          total_bytes: 10_000_000,
        }}
      />,
    )

    expect(screen.getByTestId('app-update-card')).toBeInTheDocument()
    expect(screen.getByTestId('app-version-badge')).toHaveTextContent('v0.1.1-alpha.6')
    expect(screen.getByTestId('app-update-status-badge')).toHaveTextContent('发现新版本 v0.1.2-alpha.1')
    expect(screen.getByTestId('app-update-progress')).toHaveTextContent('正在下载更新包')
    expect(screen.getByTestId('app-update-progress')).toHaveTextContent('50%')
    const progress = screen.getByRole('progressbar', { name: '更新包下载进度' })
    expect(progress).toHaveAttribute('aria-valuenow', '50')
    expect(progress).toHaveAttribute('aria-valuemax', '100')
    expect(screen.getByRole('button', { name: '安装更新' })).toBeDisabled()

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
    expect(screen.getByText(/需要开启启动时检查/)).toBeInTheDocument()
    expect(screen.getByText(/安装后会重启 Folio/)).toBeInTheDocument()

    rerender(<SystemToolsSection {...props} updateProgress={{ stage: 'verifying', downloaded_bytes: 10_000_000, total_bytes: 10_000_000 }} />)
    expect(screen.getByTestId('app-update-progress')).toHaveTextContent(/^正在校验更新包$/)

    rerender(<SystemToolsSection {...props} updateProgress={{ stage: 'completed', downloaded_bytes: 10_000_000 }} />)
    expect(screen.getByTestId('app-update-status-badge')).toHaveTextContent('更新包已准备好')
    expect(screen.queryByRole('progressbar', { name: '更新包下载进度' })).not.toBeInTheDocument()
    expect(screen.getByText('请在访达中手动替换应用。')).toBeVisible()

    rerender(<SystemToolsSection {...props} />)
    fireEvent.click(screen.getByRole('button', { name: '安装更新' }))
    expect(onInstallUpdate).toHaveBeenCalledWith('v0.1.2-alpha.1')
  })

  it.each([
    ['check', '检查更新失败'],
    ['install', '安装更新失败'],
    [undefined, '更新失败'],
  ] as const)('labels an update error from %s', (stage, summary) => {
    render(<SystemToolsSection onNotice={vi.fn()} updateError="网络连接中断" updateErrorStage={stage} />)
    expect(screen.getByTestId('app-update-status-badge')).toHaveTextContent(new RegExp('^' + summary + '$'))
    expect(screen.getByRole('alert')).toHaveTextContent('网络连接中断')
  })
})

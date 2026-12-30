import { act, fireEvent, render, screen, waitFor } from '@testing-library/react'
import { describe, expect, it, vi } from 'vitest'
import { FALLBACK_PRESETS } from '@/features/settings/defaults'
import { SETUP_COPY } from '@/lib/copy'
import { ipc, type AppSettings, type SetupStatus } from '@/lib/ipc'
import { SetupDialog } from './SetupDialog'

const settings: AppSettings = {
  theme: 'dark',
  locale: 'zh-CN',
  typography: {
    font_family: 'sans',
    font_size_px: 16,
    line_height: 1.75,
    measure_ch: 68,
    preload_pages: 2,
    original_dark_invert: false,
    view_mode: 'split',
  },
  service_hub: FALLBACK_PRESETS.hybrid_fast,
  setup: {
    completed: false,
    deferred: false,
    auto_start_mineru: true,
    mineru_choice: 'local',
    pack_choice: 'recommended',
  },
}

const missingStatus: SetupStatus = {
  runtime: {
    mineru_api_found: false,
    mineru_api_path: null,
    mineru_version: null,
    mineru_version_ok: false,
    python_found: true,
    python_version: '3.12',
    python_ok: true,
    uv_found: true,
    onnx_ready: false,
    torch_ready: false,
    gguf_ready: false,
    mlx_ready: false,
    small_backend: 'onnx',
    vlm_engine: 'llama-cpp',
    default_tier: 'standard',
    required_models: ['MinerU-4.5_models_onnx', 'MinerU2.5-Pro-2605-1.2B-GGUF'],
    missing_models: ['MinerU-4.5_models_onnx', 'MinerU2.5-Pro-2605-1.2B-GGUF'],
    downloads: [
      {
        model_id: 'MinerU-4.5_models_onnx',
        filename: 'Table/unet.onnx',
        size_bytes: 8_335_007,
        installed: false,
      },
    ],
    runtime_ready: false,
    install_hint:
      'uv venv --python 3.12 ~/mineru-venv && uv pip install --python ~/mineru-venv/bin/python -U mineru==4.5.6',
  },
  setup: settings.setup!,
  mineru_reachable: false,
  local_ocr: true,
  show_setup: true,
}

function makeStatusWithVersion(version: string, versionOk: boolean): SetupStatus {
  return {
    ...missingStatus,
    runtime: {
      ...missingStatus.runtime,
      mineru_api_found: true,
      mineru_api_path: '/Users/test/mineru-venv/bin/mineru-api',
      mineru_version: version,
      mineru_version_ok: versionOk,
    },
  }
}

describe('SetupDialog', () => {
  it('shows what is missing, the pending download size, and the next action with manual installation folded', () => {
    render(
      <SetupDialog
        open
        status={missingStatus}
        settings={settings}
        offlineLock={false}
        onOpenChange={vi.fn()}
        onStatusChange={vi.fn()}
        onSettingsChange={vi.fn()}
      />,
    )
    expect(screen.getByTestId('setup-dialog')).toBeInTheDocument()
    expect(screen.getByRole('heading', { name: '配置 MinerU' })).toBeVisible()
    expect(screen.getByText('未找到 MinerU').closest('[data-state]')).toHaveAttribute('data-state', 'missing')
    expect(screen.getByText(SETUP_COPY.modelsMissing).closest('[data-state]')).toHaveAttribute('data-state', 'missing')
    expect(screen.getByText(missingStatus.runtime.missing_models.join('、'))).toBeVisible()
    expect(screen.getByText('待下载 1 个文件，合计 8.3 MB')).toBeVisible()
    expect(screen.getByRole('button', { name: '安装 MinerU' })).toBeEnabled()
    const command = screen.getByTestId('setup-install-command')
    expect(command.closest('details')).not.toHaveAttribute('open')
    expect(command).not.toBeVisible()
    fireEvent.click(screen.getByText('手动安装命令'))
    expect(command).toBeVisible()
    expect(command).toHaveTextContent(missingStatus.runtime.install_hint)
    expect(screen.getByRole('button', { name: '复制命令' })).toBeVisible()
    expect(screen.getByText('常用模型包')).toBeVisible()
    expect(screen.getByTestId('setup-pack-variant-hint')).toBeInTheDocument()
    expect(screen.getByText('先安装 MinerU，再下载模型。')).toBeInTheDocument()
    expect(screen.getByRole('button', { name: '下载所选模型' })).toBeDisabled()
  })

  it('lets the user switch download source in Hugging Face -> hf-mirror -> ModelScope order and shows read-only default model path', async () => {
    render(
      <SetupDialog
        open
        status={missingStatus}
        settings={settings}
        offlineLock={false}
        onOpenChange={vi.fn()}
        onStatusChange={vi.fn()}
        onSettingsChange={vi.fn()}
      />,
    )
    const group = screen.getByRole('group', { name: SETUP_COPY.downloadSource })
    const buttons = Array.from(group.querySelectorAll('button')).map((b) => b.textContent)
    expect(buttons).toEqual(['Hugging Face', 'hf-mirror', 'ModelScope'])
    const path = screen.getByTestId('setup-readonly-model-dir')
    expect(path.closest('details')).not.toHaveAttribute('open')
    expect(path).not.toBeVisible()
    fireEvent.click(screen.getByText('路径详情'))
    expect(path).toBeVisible()
    expect(path).toHaveTextContent(
      '~/Library/Application Support/com.folio-mac.app/models',
    )
    await act(async () => { fireEvent.click(screen.getByRole('radio', { name: /仅小模型/ })) })
    expect(screen.getByText('约 433 MB，可使用预览和基础档。')).toBeInTheDocument()
  })

  it('blocks download when MinerU version is below 4.5.0 (P0-1)', () => {
    render(
      <SetupDialog
        open
        status={makeStatusWithVersion('4.0.12', false)}
        settings={settings}
        offlineLock={false}
        onOpenChange={vi.fn()}
        onStatusChange={vi.fn()}
        onSettingsChange={vi.fn()}
      />,
    )
    expect(screen.getByText(SETUP_COPY.mineruIncompatible)).toBeInTheDocument()
    expect(screen.getByText(SETUP_COPY.downloadBlockedVersion)).toBeInTheDocument()
    expect(screen.getByRole('button', { name: '下载所选模型' })).toBeDisabled()
    expect(screen.queryByText(SETUP_COPY.mineruUpgrade)).not.toBeInTheDocument()
  })

  it('shows recommended upgrade hint for 4.5.0..4.5.5 while allowing download (P0-1)', () => {
    render(
      <SetupDialog
        open
        status={makeStatusWithVersion('4.5.3', true)}
        settings={settings}
        offlineLock={false}
        onOpenChange={vi.fn()}
        onStatusChange={vi.fn()}
        onSettingsChange={vi.fn()}
      />,
    )
    expect(screen.getByText(SETUP_COPY.mineruUpgrade)).toBeInTheDocument()
    expect(screen.queryByText(SETUP_COPY.mineruIncompatible)).not.toBeInTheDocument()
    expect(screen.getByRole('button', { name: '下载所选模型' })).not.toBeDisabled()
  })

  it('keeps an unreadable MinerU version and an empty model checklist unknown', () => {
    const status = makeStatusWithVersion('unreadable', false)
    render(<SetupDialog open settings={settings} offlineLock={false} onOpenChange={vi.fn()} onStatusChange={vi.fn()}
      status={{ ...status, runtime: { ...status.runtime, required_models: [], missing_models: [], downloads: [] } }} />)

    expect(screen.getByText('MinerU 版本未知').closest('[data-state]')).toHaveAttribute('data-state', 'unknown')
    expect(screen.getByText('模型状态未知').closest('[data-state]')).toHaveAttribute('data-state', 'unknown')
    expect(screen.queryByText(SETUP_COPY.modelsReady)).not.toBeInTheDocument()
    expect(screen.queryByText(SETUP_COPY.downloadBlockedVersion)).not.toBeInTheDocument()
    expect(screen.getByRole('button', { name: SETUP_COPY.download })).toBeDisabled()
    expect(screen.getByRole('button', { name: SETUP_COPY.reinstallNow })).toBeEnabled()
  })

  it('does not show the previous pack as ready while checking a new selection or after the check fails', async () => {
    const status = makeStatusWithVersion('4.5.6', true)
    status.runtime = { ...status.runtime, missing_models: [], downloads: [], runtime_ready: true }
    let resolveFirst!: (status: SetupStatus) => void, rejectLatest!: (error: Error) => void
    const probe = vi.spyOn(ipc, 'getSetupStatus')
      .mockImplementationOnce(() => new Promise((resolve) => { resolveFirst = resolve }))
      .mockImplementationOnce(() => new Promise((_, reject) => { rejectLatest = reject }))
    const onStatusChange = vi.fn()
    try {
      render(<SetupDialog open settings={settings} offlineLock={false} onOpenChange={vi.fn()} onStatusChange={onStatusChange} status={status} />)
      expect(screen.getByText(SETUP_COPY.modelsReady)).toBeVisible()
      fireEvent.click(screen.getByRole('radio', { name: /仅小模型/ }))
      expect(screen.getByText('正在检查模型').closest('[data-state]')).toHaveAttribute('data-state', 'working')
      expect(screen.getByRole('button', { name: SETUP_COPY.start })).toBeDisabled()
      expect(screen.queryByText(SETUP_COPY.modelsReady)).not.toBeInTheDocument()
      fireEvent.click(screen.getByRole('radio', { name: /常用模型包/ }))
      await act(async () => rejectLatest(new Error('读取模型清单失败')))
      await act(async () => resolveFirst(status))
      expect(onStatusChange).not.toHaveBeenCalled()
      expect(screen.getByText('模型检查失败').closest('[data-state]')).toHaveAttribute('data-state', 'error')
      expect(screen.getByRole('button', { name: SETUP_COPY.start })).toBeDisabled()
      expect(screen.queryByText(SETUP_COPY.modelsReady)).not.toBeInTheDocument()
    } finally { probe.mockRestore() }
  })

  it('does not falsely flag 4.5.6 or newer versions as needing upgrade (P0-1)', () => {
    const { rerender } = render(
      <SetupDialog
        open
        status={makeStatusWithVersion('4.5.6', true)}
        settings={settings}
        offlineLock={false}
        onOpenChange={vi.fn()}
        onStatusChange={vi.fn()}
        onSettingsChange={vi.fn()}
      />,
    )
    expect(screen.queryByText(SETUP_COPY.mineruUpgrade)).not.toBeInTheDocument()
    expect(screen.queryByText(SETUP_COPY.mineruIncompatible)).not.toBeInTheDocument()
    expect(screen.queryByRole('button', { name: '复制命令' })).not.toBeInTheDocument()
    expect(screen.getByRole('button', { name: '下载所选模型' })).not.toBeDisabled()

    rerender(
      <SetupDialog
        open
        status={makeStatusWithVersion('4.5.7', true)}
        settings={settings}
        offlineLock={false}
        onOpenChange={vi.fn()}
        onStatusChange={vi.fn()}
        onSettingsChange={vi.fn()}
      />,
    )
    expect(screen.queryByText(SETUP_COPY.mineruUpgrade)).not.toBeInTheDocument()
    expect(screen.queryByText(SETUP_COPY.mineruIncompatible)).not.toBeInTheDocument()
    expect(screen.queryByRole('button', { name: '复制命令' })).not.toBeInTheDocument()
  })

  it('persists basic tier for small_only and restarts running MinerU once after batch download (P0-8, P1-4)', async () => {
    ;(window as unknown as Record<string, unknown>).__TAURI_INTERNALS__ = { mock: true }
    const multiFileStatus: SetupStatus = {
      ...makeStatusWithVersion('4.5.6', true),
      runtime: {
        ...makeStatusWithVersion('4.5.6', true).runtime,
        downloads: [
          { model_id: 'MinerU-4.5_models_onnx', filename: 'Table/unet.onnx', size_bytes: 100, installed: false },
          { model_id: 'MinerU-4.5_models_onnx', filename: 'Table/LynxTSR/head.onnx', size_bytes: 100, installed: false },
        ],
      },
    }
    const readyStatus: SetupStatus = {
      ...multiFileStatus,
      runtime: {
        ...multiFileStatus.runtime,
        missing_models: [],
        downloads: multiFileStatus.runtime.downloads.map((d) => ({ ...d, installed: true })),
        runtime_ready: true,
      },
    }
    const savedHistory: AppSettings[] = []
    const spySave = vi.spyOn(ipc, 'saveSettings').mockImplementation(async (next) => {
      savedHistory.push(structuredClone(next))
      return next
    })
    let setupCalls = 0
    const spyStatus = vi.spyOn(ipc, 'getSetupStatus').mockImplementation(async () => {
      setupCalls += 1
      return setupCalls <= 2 ? multiFileStatus : readyStatus
    })
    const spyDownload = vi.spyOn(ipc, 'downloadModel').mockResolvedValue({
      target_path: '/tmp/x',
      bytes_written: 100,
      sha256: 'abc',
    })
    const spyHealth = vi.spyOn(ipc, 'checkMineruHealth').mockResolvedValue({
      reachable: true,
      status: 'ok',
      version: '4.5.6',
      endpoint: 'http://127.0.0.1:8000/v1',
    })
    const spyStop = vi.spyOn(ipc, 'stopMineru').mockResolvedValue()
    const spyStart = vi.spyOn(ipc, 'startMineru').mockResolvedValue({
      reachable: true,
      status: 'ok',
      version: '4.5.6',
      endpoint: 'http://127.0.0.1:8000/v1',
    })
    const onOpenChange = vi.fn()

    try {
      render(
        <SetupDialog
          open
          status={multiFileStatus}
          settings={settings}
          offlineLock={false}
          onOpenChange={onOpenChange}
          onStatusChange={vi.fn()}
          onSettingsChange={vi.fn()}
        />,
      )
      fireEvent.click(screen.getByRole('radio', { name: /仅小模型/ }))
      fireEvent.click(screen.getByRole('button', { name: '下载所选模型' }))

      await waitFor(() => {
        expect(onOpenChange).toHaveBeenCalledWith(false)
      })
      expect(savedHistory[0]?.service_hub.default_parse_tier).toBe('basic')
      expect(spyDownload).toHaveBeenCalledTimes(2)
      expect(spyHealth).toHaveBeenCalledTimes(1)
      expect(spyStop).toHaveBeenCalledTimes(1)
      expect(spyStart).toHaveBeenCalledTimes(1)
      // B9: refresh() is called again after startMineru() so reachability updates immediately
      expect(spyStatus.mock.calls.length).toBeGreaterThanOrEqual(4)
    } finally {
      delete (window as unknown as Record<string, unknown>).__TAURI_INTERNALS__
      spySave.mockRestore()
      spyStatus.mockRestore()
      spyDownload.mockRestore()
      spyHealth.mockRestore()
      spyStop.mockRestore()
      spyStart.mockRestore()
    }
  })

  it('displays an incompatible Python version and keeps Python and uv paths in details (B1, B17)', () => {
    const incompatibleStatus: SetupStatus = {
      ...missingStatus,
      runtime: {
        ...makeStatusWithVersion('4.5.3', true).runtime,
        python_found: true,
        python_version: '3.15.3',
        python_path: '/opt/homebrew/bin/python3',
        python_ok: false,
        uv_found: true,
        uv_path: '/opt/local/bin/uv',
        mineru_api_path: '/opt/local/bin/mineru-api',
      },
    }
    render(
      <SetupDialog
        open
        status={incompatibleStatus}
        settings={settings}
        offlineLock={false}
        onOpenChange={vi.fn()}
        onStatusChange={vi.fn()}
        onSettingsChange={vi.fn()}
      />,
    )
    expect(screen.getByText(SETUP_COPY.pythonOld)).toBeInTheDocument()
    expect(screen.getByText(/已检测到.*Python 3.15.3/)).toBeVisible()
    const paths = ['/opt/homebrew/bin/python3', '/opt/local/bin/uv', '/opt/local/bin/mineru-api']
    for (const path of paths) expect(screen.getByText(path)).not.toBeVisible()
    fireEvent.click(screen.getByText('路径详情'))
    for (const path of paths) expect(screen.getByText(path)).toBeVisible()
    expect(screen.getByTestId('setup-install-mineru')).toBeDisabled()
  })

  it('supports switching PyPI mirror, one-click MinerU install, and cancellation recovery (B4, B12, L5)', async () => {
    const installCtrl: { reject?: (err: Error) => void } = {}
    const updatedHub = { ...settings.service_hub, pypi_mirror: 'tsinghua' as const }
    const spyMirror = vi.spyOn(ipc, 'setPypiMirror').mockResolvedValue(updatedHub)
    const spyStatus = vi.spyOn(ipc, 'getSetupStatus').mockResolvedValue({
      ...missingStatus,
      runtime: {
        ...missingStatus.runtime,
        install_hint: 'uv pip install -i https://pypi.tuna.tsinghua.edu.cn/simple -U mineru==4.5.6',
      },
    })
    const spyInstall = vi.spyOn(ipc, 'installMineru').mockImplementation(
      () =>
        new Promise((_, reject) => {
          installCtrl.reject = reject
        }),
    )
    const spyCancelInstall = vi.spyOn(ipc, 'cancelMineruInstall').mockResolvedValue(true)
    const onStatusChange = vi.fn()
    const onSettingsChange = vi.fn()

    try {
      render(
        <SetupDialog
          open
          status={missingStatus}
          settings={settings}
          offlineLock={false}
          onOpenChange={vi.fn()}
          onStatusChange={onStatusChange}
          onSettingsChange={onSettingsChange}
        />,
      )
      fireEvent.click(screen.getByTestId('setup-pypi-mirror-tsinghua'))
      await waitFor(() => {
        expect(spyMirror).toHaveBeenCalledWith('tsinghua')
        expect(spyStatus).toHaveBeenCalledTimes(1)
      })

      fireEvent.click(screen.getByTestId('setup-install-mineru'))
      const cancelBtn = await screen.findByTestId('setup-cancel-install')
      expect(spyInstall).toHaveBeenCalledTimes(1)
      expect(screen.getByText(SETUP_COPY.installing).closest('[data-state]')).toHaveAttribute('data-state', 'working')

      fireEvent.click(cancelBtn)
      await waitFor(() => {
        expect(spyCancelInstall).toHaveBeenCalledTimes(1)
      })

      installCtrl.reject?.(new Error('已取消 MinerU 安装。'))
      expect(await screen.findByText(SETUP_COPY.installCanceled)).toBeInTheDocument()
      await waitFor(() => {
        expect(spyStatus).toHaveBeenCalledTimes(2)
      })
    } finally {
      spyMirror.mockRestore()
      spyStatus.mockRestore()
      spyInstall.mockRestore()
      spyCancelInstall.mockRestore()
    }
  })

  it('refreshes status after handleStart and restores standard tier when upgrading from small_only to recommended (B3, B9)', async () => {
    const basicSettings: AppSettings = {
      ...settings,
      service_hub: { ...settings.service_hub, default_parse_tier: 'basic' },
      setup: { ...settings.setup!, pack_choice: 'small_only' },
    }
    const readyStatus: SetupStatus = {
      ...makeStatusWithVersion('4.5.6', true),
      runtime: {
        ...makeStatusWithVersion('4.5.6', true).runtime,
        missing_models: [],
        downloads: [],
        runtime_ready: true,
      },
      mineru_reachable: true,
    }
    const spyStart = vi.spyOn(ipc, 'startMineru').mockResolvedValue({
      reachable: true,
      status: 'ok',
      version: '4.5.6',
      endpoint: 'http://127.0.0.1:8000/v1',
    })
    const spyStatus = vi.spyOn(ipc, 'getSetupStatus').mockResolvedValue(readyStatus)
    const savedHistory: AppSettings[] = []
    const spySave = vi.spyOn(ipc, 'saveSettings').mockImplementation(async (next) => {
      savedHistory.push(structuredClone(next))
      return next
    })
    const onStatusChange = vi.fn()
    const onOpenChange = vi.fn()

    try {
      render(
        <SetupDialog
          open
          status={readyStatus}
          settings={basicSettings}
          offlineLock={false}
          onOpenChange={onOpenChange}
          onStatusChange={onStatusChange}
          onSettingsChange={vi.fn()}
        />,
      )
      fireEvent.click(screen.getByRole('radio', { name: /常用模型包/ }))
      await waitFor(() => expect(screen.getByRole('button', { name: SETUP_COPY.start })).toBeEnabled())
      fireEvent.click(screen.getByRole('button', { name: SETUP_COPY.start }))
      await waitFor(() => {
        expect(onOpenChange).toHaveBeenCalledWith(false)
      })
      expect(spyStart).toHaveBeenCalledTimes(1)
      expect(onStatusChange).toHaveBeenLastCalledWith(readyStatus)
      expect(savedHistory[0]?.service_hub.default_parse_tier).toBe('standard')
    } finally {
      spyStart.mockRestore()
      spyStatus.mockRestore()
      spySave.mockRestore()
    }
  })

  it('switches from completed files to byte progress once sizes are known and allows canceling the download (U1)', async () => {
    const readyMineruStatus = makeStatusWithVersion('4.5.6', true)
    const file = readyMineruStatus.runtime.downloads[0]
    readyMineruStatus.runtime.downloads = [
      { ...file, size_bytes: null },
      { ...file, filename: 'known.onnx', size_bytes: 100 },
    ]
    const downloadCtrl: { reject?: (err: Error) => void } = {}
    const spySave = vi.spyOn(ipc, 'saveSettings').mockImplementation(async (next) => next)
    const spyStatus = vi.spyOn(ipc, 'getSetupStatus').mockResolvedValue(readyMineruStatus)
    const progressEvents = vi.spyOn(await import('@/lib/ipc'), 'listenModelDownloadProgress').mockResolvedValue(vi.fn())
    const spyDownload = vi.spyOn(ipc, 'downloadModel').mockImplementation(
      (_id, filename) => filename === 'known.onnx'
        ? Promise.resolve({ target_path: '/tmp/known.onnx', bytes_written: 100, sha256: 'abc' })
        : new Promise((_, reject) => { downloadCtrl.reject = reject }),
    )
    const spyCancel = vi.spyOn(ipc, 'cancelModelDownload').mockResolvedValue(true)

    try {
      render(
        <SetupDialog
          open
          status={readyMineruStatus}
          settings={settings}
          offlineLock={false}
          onOpenChange={vi.fn()}
          onStatusChange={vi.fn()}
          onSettingsChange={vi.fn()}
        />,
      )
      fireEvent.click(screen.getByRole('button', { name: SETUP_COPY.download }))
      const cancelBtn = await screen.findByTestId('setup-cancel-download')
      const progressBanner = screen.getByTestId('setup-download-progress')
      await waitFor(() => expect(progressBanner).toHaveTextContent(SETUP_COPY.downloadingCount(1, 2)))
      const bar = screen.getByRole('progressbar', { name: '模型下载进度' })
      expect(bar).toHaveAttribute('aria-valuenow', '1')
      expect(bar).toHaveAttribute('aria-valuemax', '2')
      expect(bar).toHaveAttribute('aria-valuetext', '已完成 1 / 2 个文件')
      expect(progressBanner).not.toHaveTextContent('%')
      const emit = progressEvents.mock.calls[0][0]
      act(() => emit({ model_id: file.model_id, filename: 'another-batch', downloaded_bytes: 1000, total_bytes: 2000 }))
      act(() => emit({ model_id: file.model_id, filename: file.filename, downloaded_bytes: 50, total_bytes: 100 }))
      expect(bar).toHaveAttribute('aria-valuenow', '75')
      expect(bar).toHaveAttribute('aria-valuemax', '100')
      expect(bar).toHaveAttribute('aria-valuetext', '75%')
      // Concrete model filename must NOT be exposed in SetupDialog download progress
      expect(progressBanner.textContent).not.toContain('Table/unet.onnx')
      fireEvent.click(cancelBtn)
      await waitFor(() => {
        expect(spyCancel).toHaveBeenCalledWith('MinerU-4.5_models_onnx', 'Table/unet.onnx')
      })
      downloadCtrl.reject?.(new Error('已取消下载'))
      await waitFor(() => {
        expect(screen.queryByTestId('setup-download-progress')).not.toBeInTheDocument()
      })
    } finally {
      spySave.mockRestore()
      spyStatus.mockRestore()
      spyDownload.mockRestore()
      spyCancel.mockRestore()
      progressEvents.mockRestore()
    }
  })

  it('renders InfoHint explanations next to disabled install and download buttons', () => {
    const { rerender } = render(
      <SetupDialog
        open
        status={{
          ...missingStatus,
          runtime: { ...missingStatus.runtime, python_ok: false },
        }}
        settings={settings}
        offlineLock={false}
        onOpenChange={vi.fn()}
        onStatusChange={vi.fn()}
        onSettingsChange={vi.fn()}
      />,
    )
    expect(screen.getByTestId('setup-install-mineru')).toBeDisabled()
    expect(screen.getByTestId('setup-install-disabled-hint')).toBeInTheDocument()
    expect(screen.getByRole('button', { name: SETUP_COPY.download })).toBeDisabled()
    expect(screen.getByTestId('setup-download-disabled-hint')).toBeInTheDocument()

    // Offline lock disables both install & download with InfoHint
    rerender(
      <SetupDialog
        open
        status={missingStatus}
        settings={settings}
        offlineLock={true}
        onOpenChange={vi.fn()}
        onStatusChange={vi.fn()}
        onSettingsChange={vi.fn()}
      />,
    )
    expect(screen.getByTestId('setup-install-mineru')).toBeDisabled()
    expect(screen.getByTestId('setup-install-disabled-hint')).toBeInTheDocument()
    expect(screen.getByRole('button', { name: SETUP_COPY.download })).toBeDisabled()
    expect(screen.getByTestId('setup-download-disabled-hint')).toBeInTheDocument()

    // Ready MinerU 4.5.6 online -> no disabled hints
    rerender(
      <SetupDialog
        open
        status={makeStatusWithVersion('4.5.6', true)}
        settings={settings}
        offlineLock={false}
        onOpenChange={vi.fn()}
        onStatusChange={vi.fn()}
        onSettingsChange={vi.fn()}
      />,
    )
    expect(screen.queryByTestId('setup-install-disabled-hint')).not.toBeInTheDocument()
    expect(screen.queryByTestId('setup-download-disabled-hint')).not.toBeInTheDocument()
  })
})

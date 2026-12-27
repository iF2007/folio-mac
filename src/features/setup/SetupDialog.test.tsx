import { fireEvent, render, screen, waitFor } from '@testing-library/react'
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
  it('asks the user to install MinerU and choose a model pack', () => {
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
    expect(screen.getByText('准备本地解析')).toBeInTheDocument()
    expect(screen.getByText('未找到 mineru-api')).toBeInTheDocument()
    expect(
      screen.getByText(
        'uv venv --python 3.12 ~/mineru-venv && uv pip install --python ~/mineru-venv/bin/python -U mineru==4.5.6',
      ),
    ).toBeInTheDocument()
    expect(screen.getByRole('button', { name: '复制命令' })).toBeInTheDocument()
    expect(screen.getByText('推荐：ONNX 小模型 + GGUF 视觉模型')).toBeInTheDocument()
    expect(screen.getByText('先安装 MinerU，再下载模型。')).toBeInTheDocument()
    expect(screen.getByRole('button', { name: '下载所选模型' })).toBeDisabled()
  })

  it('lets the user switch download source and pack size before MinerU is installed', () => {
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
    expect(screen.getByRole('button', { name: 'Hugging Face' })).toBeInTheDocument()
    fireEvent.click(screen.getByRole('radio', { name: /仅小模型/ }))
    expect(screen.getByText('约 433 MB。适合 flash 和 basic。之后仍可再下载视觉模型。')).toBeInTheDocument()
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
})

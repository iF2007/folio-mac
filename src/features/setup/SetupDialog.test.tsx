import { fireEvent, render, screen } from '@testing-library/react'
import { describe, expect, it, vi } from 'vitest'
import type { AppSettings, SetupStatus } from '@/lib/ipc'
import { FALLBACK_PRESETS } from '@/features/settings/defaults'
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
    default_tier: 'high',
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
    expect(screen.getByText('约 433 MB。适合 flash 和 medium。之后仍可再下载视觉模型。')).toBeInTheDocument()
  })
})

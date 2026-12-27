import { fireEvent, render, screen, waitFor } from '@testing-library/react'
import { useState } from 'react'
import { describe, expect, it, vi } from 'vitest'
import { BANNED_COPY_WORDS, EXCLUDED_SCOPE_TERMS, SERVICE_HUB_COPY } from '@/lib/copy'
import type { AppSettings } from '@/lib/ipc'
import { FALLBACK_PROVIDERS, filterModelsForProvider } from './defaults'
import { ServiceHub } from './ServiceHub'

function Harness() {
  const [offlineLock, setOfflineLock] = useState(false)
  const [cloudCount, setCloudCount] = useState(0)
  return (
    <div>
      <span data-testid="harness-lock">{offlineLock ? 'locked' : 'unlocked'}</span>
      <span data-testid="harness-cloud">{cloudCount}</span>
      <ServiceHub
        offlineLock={offlineLock}
        onOfflineLockChange={setOfflineLock}
        onActiveCloudCountChange={setCloudCount}
      />
    </div>
  )
}

describe('Unified ServiceHub (5-tab Progressive Disclosure)', () => {
  it('syncs all 29 provider presets and filters models per runtime', async () => {
    const { FALLBACK_MODELS } = await import('./defaults')
    expect(FALLBACK_PROVIDERS).toHaveLength(29)
    expect(FALLBACK_PROVIDERS.some((p) => p.id === 'custom_local')).toBe(true)
    expect(FALLBACK_MODELS).toHaveLength(9)
    expect(FALLBACK_MODELS.find((m) => m.entry.id === 'MinerU-4.5_models_torch')?.entry.default_files).toHaveLength(15)
    expect(FALLBACK_MODELS.find((m) => m.entry.id === 'MinerU-4.5_models_onnx')?.entry.default_files).toHaveLength(15)
    expect(filterModelsForProvider('mdx_local', FALLBACK_MODELS)).toHaveLength(0)
    expect(filterModelsForProvider('ollama', FALLBACK_MODELS)).toHaveLength(0)
    expect(filterModelsForProvider('mineru_local', FALLBACK_MODELS).length).toBeGreaterThan(0)
    expect(
      filterModelsForProvider('omlx', FALLBACK_MODELS).some((m) => m.entry.purpose === 'ocr_small_mps'),
    ).toBe(false)
  })

  it('renders all 4 scene presets with descriptions and switches routes, offline lock, and memory bar dynamically', async () => {
    render(<Harness />)

    expect(screen.getByText('本地解析准备')).toBeInTheDocument()
    expect(screen.getByTestId('overview-model-source-hf_mirror')).toBeInTheDocument()
    expect(screen.getByTestId('preset-local_offline')).toBeInTheDocument()
    expect(screen.getByTestId('preset-hybrid_fast')).toBeInTheDocument()
    expect(screen.getByTestId('preset-cloud_lite')).toBeInTheDocument()
    expect(screen.getByTestId('preset-custom')).toBeInTheDocument()
    expect(screen.getByText(/8 项全部本地执行/)).toBeInTheDocument()

    // Default hybrid_fast: 0 cloud, ~4.1 GB
    expect(screen.getByTestId('harness-cloud')).toHaveTextContent('0')
    expect(screen.getByTestId('harness-lock')).toHaveTextContent('unlocked')
    expect(screen.getByTestId('memory-budget-value')).toHaveTextContent('4.1 / 16.0 GB')

    fireEvent.click(screen.getByTestId('preset-local_offline'))
    await waitFor(() => {
      expect(screen.getByTestId('harness-lock')).toHaveTextContent('locked')
      expect(screen.getByTestId('harness-cloud')).toHaveTextContent('0')
      expect(screen.getByTestId('memory-budget-value')).toHaveTextContent('5.9 / 16.0 GB')
    })

    fireEvent.click(screen.getByTestId('preset-cloud_lite'))
    await waitFor(() => {
      expect(screen.getByTestId('harness-lock')).toHaveTextContent('unlocked')
      expect(screen.getByTestId('harness-cloud')).toHaveTextContent('5')
      expect(screen.getByTestId('memory-budget-value')).toHaveTextContent('0.0 / 16.0 GB')
    })
  })

  it('renders all 8 capability routing rows with editable model inputs', () => {
    render(<Harness />)
    fireEvent.click(screen.getByTestId('settings-tab-routing'))
    for (const cap of [
      'ocr',
      'chat',
      'vision_qa',
      'translation',
      'embedding',
      'reranker',
      'dictionary',
      'postprocess',
    ]) {
      expect(screen.getByTestId(`route-row-${cap}`), `missing row ${cap}`).toBeInTheDocument()
    }
    expect(screen.getByLabelText('OCR / 文档解析模型')).toBeInTheDocument()
  })

  it('renders multi-file mmproj downloads, download sources, and cloud controls via ProviderEditor', () => {
    render(<Harness />)
    fireEvent.click(screen.getByTestId('settings-tab-providers'))

    fireEvent.click(screen.getByTestId('provider-tab-llama_cpp'))
    expect(screen.getByTestId('hf-repo-tencent/Hy-MT3-1.8B-GGUF')).toBeInTheDocument()
    fireEvent.click(screen.getByTestId('provider-tab-mineru_local'))

    // Multi-file download includes mmproj!
    expect(
      screen.getByTestId('download-MinerU2.5-Pro-2605-1.2B-GGUF-mmproj-MinerU2.5-Pro-2605-1.2B-Q8_0.gguf'),
    ).toBeInTheDocument()
    expect(
      screen.getByTestId('download-MinerU2.5-Pro-2605-1.2B-GGUF-MinerU2.5-Pro-2605-1.2B-Q8_0.gguf'),
    ).toBeInTheDocument()

    // Download source toggles
    fireEvent.click(screen.getByTestId('model-source-hf_mirror'))
    expect(screen.getByText(SERVICE_HUB_COPY.hfMirrorEnvHint)).toBeInTheDocument()

    fireEvent.click(screen.getByTestId('model-source-local'))
    expect(screen.getByText(SERVICE_HUB_COPY.localModeNoRemote)).toBeInTheDocument()
    const dlButtons = screen.getAllByRole('button', { name: /下载/ })
    expect(dlButtons.every((b) => (b as HTMLButtonElement).disabled)).toBe(true)

    // Switch to Zhipu GLM -> renders API Key input + clear_thinking switch
    fireEvent.click(screen.getByTestId('provider-tab-zhipu_glm'))
    expect(screen.getByPlaceholderText(SERVICE_HUB_COPY.apiKeyPlaceholder)).toBeInTheDocument()
    expect(
      screen.getByRole('switch', { name: SERVICE_HUB_COPY.clearThinkingLabel }),
    ).toBeInTheDocument()

    // Switch to OpenRouter -> renders provider pin field
    fireEvent.click(screen.getByTestId('provider-tab-openrouter'))
    expect(
      screen.getByPlaceholderText(SERVICE_HUB_COPY.providerPinPlaceholder),
    ).toBeInTheDocument()

    // Custom local gateway exposes editable URL + optional API Key, without model downloads.
    fireEvent.click(screen.getByTestId('provider-tab-custom_local'))
    expect(screen.getByDisplayValue('http://127.0.0.1:1234/v1')).toBeInTheDocument()
    expect(screen.getByPlaceholderText(SERVICE_HUB_COPY.apiKeyPlaceholder)).toBeInTheDocument()
    expect(screen.queryByLabelText(SERVICE_HUB_COPY.modelDirLabel)).not.toBeInTheDocument()
    expect(screen.queryByText(SERVICE_HUB_COPY.modelSourceTitle)).not.toBeInTheDocument()
  })

  it('contains zero banned AI-fluff words and zero excluded scope terms across all 5 tabs', () => {
    const { container } = render(<Harness />)
    const textParts: string[] = [container.textContent ?? '']
    for (const tab of ['routing', 'providers', 'typography', 'advanced'] as const) {
      fireEvent.click(screen.getByTestId(`settings-tab-${tab}`))
      textParts.push(container.textContent ?? '')
    }
    fireEvent.click(screen.getByTestId('settings-tab-providers'))
    fireEvent.click(screen.getByTestId('provider-tab-zhipu_glm'))
    textParts.push(container.textContent ?? '')
    fireEvent.click(screen.getByTestId('provider-tab-openrouter'))
    textParts.push(container.textContent ?? '')

    const combined = textParts.join('\n')
    for (const banned of BANNED_COPY_WORDS) {
      expect(combined, `found banned word: ${banned}`).not.toContain(banned)
    }
    for (const excluded of EXCLUDED_SCOPE_TERMS) {
      expect(combined, `found excluded term: ${excluded}`).not.toContain(excluded)
    }
  })

  it('persists model_dir, provider overrides, clear_thinking OFF, and avoids racing setOfflineLock writes', async () => {
    const { FALLBACK_PRESETS, FALLBACK_MODELS } = await import('./defaults')
    const { ipc } = await import('@/lib/ipc')

    let persistedSettings: AppSettings = {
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
      service_hub: structuredClone(FALLBACK_PRESETS.hybrid_fast),
    }

    ;(window as unknown as Record<string, unknown>).__TAURI_INTERNALS__ = { mock: true }

    const spyGetSettings = vi.spyOn(ipc, 'getSettings').mockImplementation(async () =>
      structuredClone(persistedSettings),
    )
    const spySaveSettings = vi.spyOn(ipc, 'saveSettings').mockImplementation(async (next) => {
      persistedSettings = structuredClone(next)
      return structuredClone(persistedSettings)
    })
    const spySetOfflineLock = vi.spyOn(ipc, 'setOfflineLock').mockImplementation(async (locked) => {
      persistedSettings.service_hub.offline_lock = locked
      return locked
    })
    const spyGetPresets = vi.spyOn(ipc, 'getPresets').mockResolvedValue(structuredClone(FALLBACK_PRESETS))
    const spyListProviders = vi.spyOn(ipc, 'listProviders').mockResolvedValue(structuredClone(FALLBACK_PROVIDERS))
    const spyListModels = vi.spyOn(ipc, 'listModelCatalog').mockResolvedValue(structuredClone(FALLBACK_MODELS))
    const spyGetMemory = vi.spyOn(ipc, 'getMemoryBudget').mockResolvedValue({
      device_profile: 'M1 Pro 16GB',
      total_unified_memory_mb: 16384,
      app_safe_limit_mb: 8704,
      naive_sum_mb: 4180,
      peak_active_mb: 4180,
      resident_mb: 0,
      active_local_providers: ['mineru_local', 'omlx', 'mdx_local'],
      mutual_exclusion_groups: [],
      over_safe_limit: false,
      pressure_level: 'normal',
      vlm_idle_unload_secs: 90,
      translator_idle_unload_secs: 180,
      summary: 'ok',
    })
    const spyGetSecretStatus = vi.spyOn(ipc, 'getSecretStatus').mockResolvedValue([])
    const spyMineruHealth = vi.spyOn(ipc, 'checkMineruHealth').mockResolvedValue({
      reachable: false,
      status: 'stopped',
      endpoint: 'http://127.0.0.1:8000/v1',
    })

    function DesktopHarness() {
      const [lock, setLock] = useState(false)
      const [, setCloud] = useState(0)
      return (
        <ServiceHub
          offlineLock={lock}
          onOfflineLockChange={async (v) => {
            await ipc.setOfflineLock(v)
            setLock(v)
          }}
          onOfflineLockSync={setLock}
          onActiveCloudCountChange={setCloud}
        />
      )
    }

    try {
      render(<DesktopHarness />)

      await waitFor(() => {
        expect(spyGetSettings).toHaveBeenCalledTimes(1)
      })
      expect(spySetOfflineLock).not.toHaveBeenCalled()

      fireEvent.click(screen.getByTestId('hub-offline-lock'))
      await waitFor(() => {
        expect(spySaveSettings).toHaveBeenCalledTimes(1)
      })
      expect(persistedSettings.service_hub.offline_lock).toBe(true)
      expect(spySetOfflineLock).not.toHaveBeenCalled()

      fireEvent.click(screen.getByTestId('settings-tab-providers'))
      const modelDirInput = screen.getByLabelText(SERVICE_HUB_COPY.modelDirLabel)
      fireEvent.change(modelDirInput, { target: { value: '/Volumes/SSD/folio-models' } })
      fireEvent.blur(modelDirInput)
      await waitFor(() => {
        expect(persistedSettings.service_hub.model_dir).toBe('/Volumes/SSD/folio-models')
      })

      fireEvent.click(screen.getByTestId('provider-tab-zhipu_glm'))
      const urlInput = screen.getByLabelText(SERVICE_HUB_COPY.baseUrlLabel)
      fireEvent.change(urlInput, { target: { value: 'https://custom-glm.example/v4' } })
      const ctSwitch = screen.getByRole('switch', { name: SERVICE_HUB_COPY.clearThinkingLabel })
      expect(ctSwitch).toHaveAttribute('aria-checked', 'true')
      fireEvent.click(ctSwitch)
      expect(ctSwitch).toHaveAttribute('aria-checked', 'false')
      fireEvent.click(screen.getByRole('button', { name: SERVICE_HUB_COPY.saveConfig }))

      await waitFor(() => {
        expect(persistedSettings.service_hub.provider_overrides?.zhipu_glm).toEqual({
          base_url: 'https://custom-glm.example/v4',
          clear_thinking_enabled: false,
          provider_pin: undefined,
        })
      })

      fireEvent.click(screen.getByTestId('provider-tab-openrouter'))
      const pinInput = screen.getByPlaceholderText(SERVICE_HUB_COPY.providerPinPlaceholder)
      fireEvent.change(pinInput, { target: { value: 'Anthropic, Google' } })
      fireEvent.click(screen.getByRole('button', { name: SERVICE_HUB_COPY.saveConfig }))
      await waitFor(() => {
        expect(persistedSettings.service_hub.provider_overrides?.openrouter?.provider_pin).toBe(
          'Anthropic, Google',
        )
      })

      fireEvent.click(screen.getByTestId('provider-tab-zhipu_glm'))
      expect(screen.getByLabelText(SERVICE_HUB_COPY.baseUrlLabel)).toHaveValue(
        'https://custom-glm.example/v4',
      )
      expect(
        screen.getByRole('switch', { name: SERVICE_HUB_COPY.clearThinkingLabel }),
      ).toHaveAttribute('aria-checked', 'false')
    } finally {
      delete (window as unknown as Record<string, unknown>).__TAURI_INTERNALS__
      spyGetSettings.mockRestore()
      spySaveSettings.mockRestore()
      spySetOfflineLock.mockRestore()
      spyGetPresets.mockRestore()
      spyListProviders.mockRestore()
      spyListModels.mockRestore()
      spyGetMemory.mockRestore()
      spyGetSecretStatus.mockRestore()
      spyMineruHealth.mockRestore()
    }
  })

  it('uses active model_source endpoint in offline-blocked notice', async () => {
    const { modelSourceHost } = await import('./ServiceHub')
    const { STATUS_COPY } = await import('@/lib/copy')

    expect(modelSourceHost('huggingface')).toBe('huggingface.co')
    expect(modelSourceHost('hf_mirror')).toBe('hf-mirror.com')
    expect(modelSourceHost('modelscope')).toBe('modelscope.cn')
    expect(STATUS_COPY.offlineBlocked(modelSourceHost('hf_mirror'))).toBe(
      '严格离线锁已开启，已阻止请求 hf-mirror.com。',
    )
  })
})

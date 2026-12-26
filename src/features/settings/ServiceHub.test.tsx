import { fireEvent, render, screen, waitFor } from '@testing-library/react'
import { describe, expect, it } from 'vitest'
import { useState } from 'react'
import { BANNED_COPY_WORDS, EXCLUDED_SCOPE_TERMS, SERVICE_HUB_COPY } from '@/lib/copy'
import type { AppSettings } from '@/lib/ipc'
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

describe('Unified ServiceHub', () => {
  it('renders all 4 scene presets and switches routes, offline lock, and memory bar dynamically', async () => {
    render(<Harness />)

    expect(screen.getByTestId('preset-local_offline')).toBeInTheDocument()
    expect(screen.getByTestId('preset-hybrid_fast')).toBeInTheDocument()
    expect(screen.getByTestId('preset-cloud_lite')).toBeInTheDocument()
    expect(screen.getByTestId('preset-custom')).toBeInTheDocument()

    // Default hybrid_fast: 0 cloud, ~4.1 GB
    expect(screen.getByTestId('harness-cloud')).toHaveTextContent('0')
    expect(screen.getByTestId('harness-lock')).toHaveTextContent('unlocked')
    expect(screen.getByTestId('memory-budget-value')).toHaveTextContent('4.1 / 16.0 GB')

    // Switch to 全本地离线 -> enables strict offline lock & updates memory to include llama_cpp (5.9 GB)
    fireEvent.click(screen.getByTestId('preset-local_offline'))
    await waitFor(() => {
      expect(screen.getByTestId('harness-lock')).toHaveTextContent('locked')
      expect(screen.getByTestId('harness-cloud')).toHaveTextContent('0')
      expect(screen.getByTestId('memory-budget-value')).toHaveTextContent('5.9 / 16.0 GB')
    })

    // Switch to 全云端轻装 -> 5 cloud capabilities, 0.0 GB local大模型 (24 MB mdx_local)
    fireEvent.click(screen.getByTestId('preset-cloud_lite'))
    await waitFor(() => {
      expect(screen.getByTestId('harness-lock')).toHaveTextContent('unlocked')
      expect(screen.getByTestId('harness-cloud')).toHaveTextContent('5')
      expect(screen.getByTestId('memory-budget-value')).toHaveTextContent('0.0 / 16.0 GB')
    })
  })

  it('renders all 8 capability routing rows', () => {
    render(<Harness />)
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
  })

  it('renders local download sources and cloud secret/flag controls via single ProviderEditor', () => {
    render(<Harness />)

    // Local runtime MinerU shows all 4 download sources + hf-mirror env hint
    expect(screen.getByTestId('model-source-huggingface')).toBeInTheDocument()
    expect(screen.getByTestId('model-source-hf_mirror')).toBeInTheDocument()
    expect(screen.getByTestId('model-source-modelscope')).toBeInTheDocument()
    expect(screen.getByTestId('model-source-local')).toBeInTheDocument()

    fireEvent.click(screen.getByTestId('model-source-hf_mirror'))
    expect(screen.getByText(SERVICE_HUB_COPY.hfMirrorEnvHint)).toBeInTheDocument()

    // Switch to local mode -> disables remote download button
    fireEvent.click(screen.getByTestId('model-source-local'))
    expect(screen.getByText(SERVICE_HUB_COPY.localModeNoRemote)).toBeInTheDocument()
    const dlButtons = screen.getAllByRole('button', { name: SERVICE_HUB_COPY.downloadModel })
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
  })

  it('contains zero banned AI-fluff words and zero excluded scope terms across all rendered text', () => {
    const { container } = render(<Harness />)
    const textParts: string[] = [container.textContent ?? '']

    // Also inspect cloud provider editor text (GLM + OpenRouter)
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

  it('disables download when default_files is empty instead of falling back to config.json', () => {
    render(<Harness />)
    // MinerU-4.5_models_torch has empty default_files in FALLBACK_MODELS
    expect(screen.getAllByText(/暂无预置文件清单/).length).toBeGreaterThan(0)
    const dlButtons = screen.getAllByRole('button', { name: SERVICE_HUB_COPY.downloadModel })
    expect(dlButtons.some((b) => (b as HTMLButtonElement).disabled)).toBe(true)
    expect(dlButtons.some((b) => !(b as HTMLButtonElement).disabled)).toBe(true)
  })

  it('persists model_dir and provider overrides, allows toggling clear_thinking OFF, and avoids mount/racing set_offline_lock writes', async () => {
    const { vi } = await import('vitest')
    const { FALLBACK_PRESETS, FALLBACK_PROVIDERS, FALLBACK_MODELS } = await import('./defaults')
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

    const calls: string[] = []
    ;(window as unknown as Record<string, unknown>).__TAURI_INTERNALS__ = { mock: true }

    const spyGetSettings = vi.spyOn(ipc, 'getSettings').mockImplementation(async () => {
      calls.push('getSettings')
      return structuredClone(persistedSettings)
    })
    const spySaveSettings = vi.spyOn(ipc, 'saveSettings').mockImplementation(async (next) => {
      calls.push('saveSettings')
      persistedSettings = structuredClone(next)
      return structuredClone(persistedSettings)
    })
    const spySetOfflineLock = vi.spyOn(ipc, 'setOfflineLock').mockImplementation(async (locked) => {
      calls.push('setOfflineLock')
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
      // 1. Opening Settings MUST NOT call setOfflineLock!
      expect(spySetOfflineLock).not.toHaveBeenCalled()

      // 2. Toggling offline lock uses a single saveSettings write (0 racing setOfflineLock calls)
      fireEvent.click(screen.getByTestId('hub-offline-lock'))
      await waitFor(() => {
        expect(spySaveSettings).toHaveBeenCalledTimes(1)
      })
      expect(persistedSettings.service_hub.offline_lock).toBe(true)
      expect(spySetOfflineLock).not.toHaveBeenCalled()

      // 3. Editing model_dir persists on blur
      const modelDirInput = screen.getByLabelText(SERVICE_HUB_COPY.modelDirLabel)
      fireEvent.change(modelDirInput, { target: { value: '/Volumes/SSD/folio-models' } })
      fireEvent.blur(modelDirInput)
      await waitFor(() => {
        expect(persistedSettings.service_hub.model_dir).toBe('/Volumes/SSD/folio-models')
      })

      // 4. Switching to Zhipu GLM, changing base_url, toggling clear_thinking OFF, and saving persists override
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

      // Switching away and back preserves BOTH the custom base_url AND clear_thinking = OFF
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
    }
  })

  it('uses active model_source endpoint in offline-blocked notice instead of hardcoded huggingface.co', async () => {
    const { modelSourceHost } = await import('./ServiceHub')
    const { STATUS_COPY } = await import('@/lib/copy')

    expect(modelSourceHost('huggingface')).toBe('huggingface.co')
    expect(modelSourceHost('hf_mirror')).toBe('hf-mirror.com')
    expect(modelSourceHost('modelscope')).toBe('modelscope.cn')
    expect(STATUS_COPY.offlineBlocked(modelSourceHost('hf_mirror'))).toBe(
      '严格离线锁已开启，已阻止请求 hf-mirror.com。',
    )
    expect(STATUS_COPY.offlineBlocked(modelSourceHost('modelscope'))).toBe(
      '严格离线锁已开启，已阻止请求 modelscope.cn。',
    )
  })
})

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
    expect(screen.getByTestId('overview-model-source-modelscope')).toBeInTheDocument()
    expect(screen.getByTestId('overview-model-source-hf_mirror')).toBeInTheDocument()
    expect(screen.getByTestId('overview-pypi-mirror-aliyun')).toBeInTheDocument()
    expect(screen.getByTestId('overview-pypi-mirror-tsinghua')).toBeInTheDocument()
    expect(screen.getByTestId('overview-pypi-mirror-official')).toBeInTheDocument()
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

  it('renders multi-file mmproj downloads, download sources, ModelScope fallback hint, and cloud controls via ProviderEditor', () => {
    render(<Harness />)
    fireEvent.click(screen.getByTestId('settings-tab-providers'))

    // Default model_source is ModelScope: embeddinggemma-2 has no ModelScope repo -> shows one-click switch to HF-Mirror (B4)
    fireEvent.click(screen.getByTestId('provider-tab-omlx'))
    expect(screen.getByTestId('modelscope-missing-google/embeddinggemma-2')).toBeInTheDocument()
    fireEvent.click(screen.getByTestId('switch-hf-mirror-google/embeddinggemma-2'))
    expect(screen.queryByTestId('modelscope-missing-google/embeddinggemma-2')).not.toBeInTheDocument()

    // With HF-Mirror active, alternate Hugging Face variant lookup is enabled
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

  it('filters default models by capability and never assigns embed/rerank/ocr models to chat or translation (P0-7)', async () => {
    const { pickDefaultModelForCapability } = await import('./ServiceHub')
    const byId = (id: string) => FALLBACK_PROVIDERS.find((p) => p.id === id)

    expect(pickDefaultModelForCapability(byId('omlx'), 'chat')).toBeNull()
    expect(pickDefaultModelForCapability(byId('omlx'), 'translation')).toBeNull()
    expect(pickDefaultModelForCapability(byId('omlx'), 'embedding')).toBe('embeddinggemma-2')

    expect(pickDefaultModelForCapability(byId('dashscope'), 'chat')).toBeNull()
    expect(pickDefaultModelForCapability(byId('dashscope'), 'translation')).toBeNull()
    expect(pickDefaultModelForCapability(byId('dashscope'), 'ocr')).toBe('qwen3.5-ocr')
    expect(pickDefaultModelForCapability(byId('dashscope'), 'embedding')).toBe('qwen3.7-text-embedding')
    expect(pickDefaultModelForCapability(byId('dashscope'), 'reranker')).toBe('qwen3.7-text-rerank')

    expect(pickDefaultModelForCapability(byId('siliconflow'), 'chat')).toBeNull()
    expect(pickDefaultModelForCapability(byId('siliconflow'), 'translation')).toBeNull()
    expect(pickDefaultModelForCapability(byId('siliconflow'), 'reranker')).toBe('Qwen/Qwen3-Reranker-0.6B')

    expect(pickDefaultModelForCapability(byId('mistral'), 'chat')).toBeNull()
    expect(pickDefaultModelForCapability(byId('mistral'), 'translation')).toBeNull()
    expect(pickDefaultModelForCapability(byId('mistral'), 'ocr')).toBe('mistral-ocr-4-1')

    expect(pickDefaultModelForCapability(byId('zhipu_glm'), 'chat')).toBe('glm-5.4')
    expect(pickDefaultModelForCapability(byId('zhipu_glm'), 'ocr')).toBe('zai-org/glm-ocr')
    expect(pickDefaultModelForCapability(byId('openai'), 'chat')).toBe('gpt-6.3-astra')
    expect(pickDefaultModelForCapability(byId('openai'), 'embedding')).toBe('text-embedding-3-small')
    expect(pickDefaultModelForCapability(byId('mineru_local'), 'ocr')).toBe('MinerU-4.5-standard')
  })

  it('clamps advanced tuning fields to Rust engine_config bounds on blur without blocking multi-digit typing (P0-7, U2)', () => {
    render(<Harness />)
    fireEvent.click(screen.getByTestId('settings-tab-advanced'))

    const concurrentInput = screen.getByLabelText('并发窗口数') as HTMLInputElement
    expect(concurrentInput.min).toBe('1')
    expect(concurrentInput.max).toBe('2')
    fireEvent.change(concurrentInput, { target: { value: '4' } })
    expect(concurrentInput.value).toBe('4')
    fireEvent.blur(concurrentInput)
    expect(concurrentInput.value).toBe('2')

    const dpiInput = screen.getByLabelText('PDF 渲染 DPI') as HTMLInputElement
    expect(dpiInput.min).toBe('72')
    expect(dpiInput.max).toBe('300')
    fireEvent.change(dpiInput, { target: { value: '600' } })
    fireEvent.blur(dpiInput)
    expect(dpiInput.value).toBe('300')
    fireEvent.change(dpiInput, { target: { value: '20' } })
    fireEvent.blur(dpiInput)
    expect(dpiInput.value).toBe('72')

    const windowInput = screen.getByLabelText('滑动窗口页数') as HTMLInputElement
    expect(windowInput.min).toBe('4')
    expect(windowInput.max).toBe('64')
    fireEvent.change(windowInput, { target: { value: '128' } })
    fireEvent.blur(windowInput)
    expect(windowInput.value).toBe('64')
  })

  it('calls backend openModelDir for ~/ paths, persists pypi_mirror, and keeps MinerU badge compact (B4, B8, B13)', async () => {
    const { FALLBACK_PRESETS, FALLBACK_MODELS } = await import('./defaults')
    const { ipc } = await import('@/lib/ipc')

    ;(window as unknown as Record<string, unknown>).__TAURI_INTERNALS__ = { mock: true }
    const longErr = 'MinerU 尚未启动或本地端口不可达：请检查 ~/mineru-venv 环境后重试'
    const baseSettings: AppSettings = {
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

    const spyGetSettings = vi.spyOn(ipc, 'getSettings').mockResolvedValue(baseSettings)
    const spyGetPresets = vi.spyOn(ipc, 'getPresets').mockResolvedValue(structuredClone(FALLBACK_PRESETS))
    const spyListProviders = vi.spyOn(ipc, 'listProviders').mockResolvedValue(structuredClone(FALLBACK_PROVIDERS))
    const spyListModels = vi.spyOn(ipc, 'listModelCatalog').mockResolvedValue(structuredClone(FALLBACK_MODELS))
    const spyGetMemory = vi.spyOn(ipc, 'getMemoryBudget').mockResolvedValue({
      device_profile: 'Apple M5 16GB',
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
    const spySecret = vi.spyOn(ipc, 'getSecretStatus').mockResolvedValue([])
    const spyHealth = vi.spyOn(ipc, 'checkMineruHealth').mockResolvedValue({
      reachable: false,
      status: longErr,
      endpoint: 'http://127.0.0.1:8000/v1',
    })
    const spySetPypi = vi.spyOn(ipc, 'setPypiMirror').mockResolvedValue({
      ...baseSettings.service_hub,
      pypi_mirror: 'tsinghua',
    })
    const spyOpenModelDir = vi
      .spyOn(ipc, 'openModelDir')
      .mockResolvedValue('/tmp/com.folio-mac.app/models')

    try {
      render(<Harness />)
      await waitFor(() => {
        expect(screen.getByTestId('mineru-status-detail')).toHaveTextContent(longErr)
      })
      // B13: Badge stays compact while full sentence wraps underneath
      expect(screen.getByTestId('mineru-status-badge')).toHaveTextContent('未启动')

      // B4: Overview PyPI mirror calls set_pypi_mirror
      fireEvent.click(screen.getByTestId('overview-pypi-mirror-tsinghua'))
      await waitFor(() => {
        expect(spySetPypi).toHaveBeenCalledWith('tsinghua')
      })

      // B8: Opening ~/ model dir invokes open_model_dir directly
      fireEvent.click(screen.getByTestId('settings-tab-providers'))
      fireEvent.click(screen.getByRole('button', { name: '打开模型目录' }))
      await waitFor(() => {
        expect(spyOpenModelDir).toHaveBeenCalledTimes(1)
      })

      // U2: Advanced tuning title reflects live device_profile
      fireEvent.click(screen.getByTestId('settings-tab-advanced'))
      expect(screen.getByText('MinerU / Apple M5 16GB 性能调参')).toBeInTheDocument()
    } finally {
      delete (window as unknown as Record<string, unknown>).__TAURI_INTERNALS__
      spyGetSettings.mockRestore()
      spyGetPresets.mockRestore()
      spyListProviders.mockRestore()
      spyListModels.mockRestore()
      spyGetMemory.mockRestore()
      spySecret.mockRestore()
      spyHealth.mockRestore()
      spySetPypi.mockRestore()
      spyOpenModelDir.mockRestore()
    }
  })

  it('aligns defaults, isMineruModelId, applyPresetToConfig, and computeDynamicMemoryMb with Rust (D8, B16)', async () => {
    const { FALLBACK_PRESETS, computeDynamicMemoryMb } = await import('./defaults')
    const { applyPresetToConfig, hasLocalMineruOcrRoute, isMineruModelId, withSyncedParseTier } =
      await import('@/lib/ipc')

    expect(FALLBACK_PRESETS.hybrid_fast.model_source).toBe('modelscope')
    expect(FALLBACK_PRESETS.hybrid_fast.pypi_mirror).toBe('aliyun')
    expect(FALLBACK_PRESETS.hybrid_fast.model_dir).toBe(
      '~/Library/Application Support/com.folio-mac.app/models',
    )

    expect(hasLocalMineruOcrRoute(FALLBACK_PRESETS.hybrid_fast)).toBe(true)
    expect(hasLocalMineruOcrRoute(FALLBACK_PRESETS.cloud_lite)).toBe(false)

    const syncedBasic = withSyncedParseTier(FALLBACK_PRESETS.hybrid_fast, 'basic')
    expect(syncedBasic.default_parse_tier).toBe('basic')
    expect(syncedBasic.routes.find((r) => r.capability === 'ocr')?.model_id).toBe('MinerU-4.5-basic')

    const syncedCloud = withSyncedParseTier(FALLBACK_PRESETS.cloud_lite, 'basic')
    expect(syncedCloud.default_parse_tier).toBe('basic')
    expect(syncedCloud.routes.find((r) => r.capability === 'ocr')?.model_id).toBe('vlm')

    expect(isMineruModelId('MinerU-4.5_models_onnx')).toBe(true)
    expect(isMineruModelId('ggml-org/GLM-OCR-GGUF')).toBe(false)

    const merged = applyPresetToConfig(
      {
        ...FALLBACK_PRESETS.hybrid_fast,
        model_dir: '/custom/models',
        model_source: 'hf_mirror',
        pypi_mirror: 'tsinghua',
        provider_overrides: { deepseek: { base_url: 'https://example.com/v1' } },
      },
      FALLBACK_PRESETS.local_offline,
      'local_offline',
    )
    expect(merged.model_dir).toBe('/custom/models')
    expect(merged.model_source).toBe('hf_mirror')
    expect(merged.pypi_mirror).toBe('tsinghua')
    expect(merged.provider_overrides?.deepseek?.base_url).toBe('https://example.com/v1')

    // >16GB host disables mutual exclusion (matching Rust memory_guard.rs)
    const heavyChatProvider = {
      ...FALLBACK_PROVIDERS[1],
      id: 'heavy_chat',
      estimated_memory_mb: 3200,
    }
    const cfg16 = structuredClone(FALLBACK_PRESETS.hybrid_fast)
    cfg16.routes = cfg16.routes.map((r) =>
      r.capability === 'chat' ? { ...r, provider_id: 'heavy_chat' } : r,
    )
    const mem16 = computeDynamicMemoryMb(cfg16, [...FALLBACK_PROVIDERS, heavyChatProvider])
    expect(mem16.mutualExcluded).toBe(true)
    expect(mem16.peakMb).toBeLessThan(mem16.naiveMb)

    const cfg32 = structuredClone(cfg16)
    cfg32.memory_budget.total_unified_memory_mb = 32_768
    const mem32 = computeDynamicMemoryMb(cfg32, [...FALLBACK_PROVIDERS, heavyChatProvider])
    expect(mem32.mutualExcluded).toBe(false)
    expect(mem32.peakMb).toBe(mem32.naiveMb)
  })

  it('normalizes legacy ParseTier values and MinerU model IDs (P0-8)', async () => {
    const { migrateLegacyModelId, normalizeParseTier } = await import('@/lib/ipc')
    expect(normalizeParseTier('flash')).toBe('flash')
    expect(normalizeParseTier('medium')).toBe('basic')
    expect(normalizeParseTier('basic')).toBe('basic')
    expect(normalizeParseTier('high')).toBe('standard')
    expect(normalizeParseTier('standard')).toBe('standard')
    expect(normalizeParseTier('xhigh')).toBe('advanced')
    expect(normalizeParseTier('advanced')).toBe('advanced')

    expect(migrateLegacyModelId('MinerU-4.5-medium')).toBe('MinerU-4.5-basic')
    expect(migrateLegacyModelId('MinerU-4.5-high')).toBe('MinerU-4.5-standard')
    expect(migrateLegacyModelId('MinerU-4.5-xhigh')).toBe('MinerU-4.5-advanced')
    expect(migrateLegacyModelId('deepseek-v4-pro')).toBe('deepseek-v4-pro')
  })

  it('disables download-all against re-entry and restarts running MinerU only once after batch completion (P1-4)', async () => {
    const { FALLBACK_MODELS } = await import('./defaults')
    const { ProviderEditor } = await import('./ProviderEditor')
    const { ipc } = await import('@/lib/ipc')

    ;(window as unknown as Record<string, unknown>).__TAURI_INTERNALS__ = { mock: true }
    const mineruProvider = FALLBACK_PROVIDERS.find((p) => p.id === 'mineru_local')!
    const ggufModel = FALLBACK_MODELS.find((m) => m.entry.id === 'MinerU2.5-Pro-2605-1.2B-GGUF')!

    const resolvers: Array<() => void> = []
    const onDownloadModel = vi.fn(
      () =>
        new Promise<boolean>((resolve) => {
          resolvers.push(() => resolve(true))
        }),
    )
    const spyHealth = vi.spyOn(ipc, 'checkMineruHealth').mockResolvedValue({
      reachable: true,
      status: 'ok',
      endpoint: 'http://127.0.0.1:8000/v1',
    })
    const spyStop = vi.spyOn(ipc, 'stopMineru').mockResolvedValue()
    const spyStart = vi.spyOn(ipc, 'startMineru').mockResolvedValue({
      reachable: true,
      status: 'ok',
      endpoint: 'http://127.0.0.1:8000/v1',
    })

    try {
      render(
        <ProviderEditor
          provider={mineruProvider}
          keyConfigured={false}
          modelDir="/tmp/models"
          modelSource="huggingface"
          models={[ggufModel]}
          offlineLock={false}
          onModelDirChange={vi.fn()}
          onModelSourceChange={vi.fn()}
          onSaveKey={vi.fn()}
          onDeleteKey={vi.fn()}
          onSaveConfig={vi.fn()}
          onDownloadModel={onDownloadModel}
          onTestConnection={vi.fn()}
        />,
      )

      const btn = screen.getByTestId('download-all-MinerU2.5-Pro-2605-1.2B-GGUF') as HTMLButtonElement
      expect(btn.disabled).toBe(false)
      fireEvent.click(btn)

      await waitFor(() => {
        expect(btn.disabled).toBe(true)
        expect(onDownloadModel).toHaveBeenCalledTimes(2)
      })
      // Second click while downloading is ignored
      fireEvent.click(btn)
      expect(onDownloadModel).toHaveBeenCalledTimes(2)

      for (const resolve of resolvers) resolve()

      await waitFor(() => {
        expect(btn.disabled).toBe(false)
      })
      expect(spyHealth).toHaveBeenCalledTimes(1)
      expect(spyStop).toHaveBeenCalledTimes(1)
      expect(spyStart).toHaveBeenCalledTimes(1)
    } finally {
      delete (window as unknown as Record<string, unknown>).__TAURI_INTERNALS__
      spyHealth.mockRestore()
      spyStop.mockRestore()
      spyStart.mockRestore()
    }
  })
})

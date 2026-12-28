import { act, fireEvent, render, screen, waitFor } from '@testing-library/react'
import { useState } from 'react'
import { describe, expect, it, vi } from 'vitest'
import { BANNED_COPY_WORDS, EXCLUDED_SCOPE_TERMS, SERVICE_HUB_COPY } from '@/lib/copy'
import { DEFAULT_TYPOGRAPHY, ipc, type AppSettings, type ModelDownloadProgressEvent, type ServiceHubConfig } from '@/lib/ipc'
import { FALLBACK_MODELS, FALLBACK_PRESETS, FALLBACK_PROVIDERS, filterModelsForProvider } from './defaults'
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

function makeBaseSettings(serviceHub?: ServiceHubConfig): AppSettings {
  return {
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
    service_hub: structuredClone(serviceHub ?? FALLBACK_PRESETS.hybrid_fast),
  }
}

describe('Unified ServiceHub (5-tab Progressive Disclosure)', () => {
  it('syncs all 30 provider presets (including google_translate_free) and filters models per runtime', () => {
    expect(FALLBACK_PROVIDERS).toHaveLength(30)
    expect(FALLBACK_PROVIDERS.some((p) => p.id === 'custom_local')).toBe(true)
    const googleFree = FALLBACK_PROVIDERS.find((p) => p.id === 'google_translate_free')
    expect(googleFree).toBeDefined()
    expect(googleFree?.requires_api_key).toBe(false)
    expect(googleFree?.secret_key_id).toBeNull()
    expect(googleFree?.protocol).toBe('google_translate_free')

    expect(FALLBACK_MODELS).toHaveLength(9)
    expect(
      FALLBACK_MODELS.find((m) => m.entry.id === 'MinerU-4.5_models_torch')?.entry.default_files,
    ).toHaveLength(15)
    expect(
      FALLBACK_MODELS.find((m) => m.entry.id === 'MinerU-4.5_models_onnx')?.entry.default_files,
    ).toHaveLength(15)
    expect(filterModelsForProvider('mdx_local', FALLBACK_MODELS)).toHaveLength(0)
    expect(filterModelsForProvider('ollama', FALLBACK_MODELS)).toHaveLength(0)
    expect(filterModelsForProvider('mineru_local', FALLBACK_MODELS).length).toBeGreaterThan(0)
    expect(
      filterModelsForProvider('omlx', FALLBACK_MODELS).some(
        (m) => m.entry.purpose === 'ocr_small_mps',
      ),
    ).toBe(false)
  })

  it('renders all 4 scene presets with clear selected styling, 3-source order, offline lock, and dynamic memory bar', async () => {
    render(<Harness />)

    expect(screen.getByText('本地解析准备')).toBeInTheDocument()
    const sourceGroup = screen.getByRole('group', { name: SERVICE_HUB_COPY.modelSourceTitle })
    const sourceButtons = Array.from(sourceGroup.querySelectorAll('button')).map((b) =>
      b.textContent?.trim(),
    )
    expect(sourceButtons).toEqual(['Hugging Face', 'hf-mirror', 'ModelScope'])
    expect(screen.getByTestId('overview-model-source-huggingface')).toHaveAttribute(
      'aria-pressed',
      'true',
    )
    expect(screen.getByTestId('overview-model-source-hf_mirror')).toBeInTheDocument()
    expect(screen.getByTestId('overview-model-source-modelscope')).toBeInTheDocument()
    expect(screen.queryByTestId('overview-model-source-local')).not.toBeInTheDocument()

    expect(screen.getByTestId('overview-pypi-mirror-aliyun')).toBeInTheDocument()
    expect(screen.getByTestId('overview-pypi-mirror-tsinghua')).toBeInTheDocument()
    expect(screen.getByTestId('overview-pypi-mirror-official')).toBeInTheDocument()

    const hybridPreset = screen.getByTestId('preset-hybrid_fast')
    const offlinePreset = screen.getByTestId('preset-local_offline')
    expect(hybridPreset.className).toContain('border-selected-border')
    expect(hybridPreset.className).toContain('bg-selected-bg')
    expect(offlinePreset.className).not.toContain('bg-selected-bg')
    expect(screen.getByTestId('preset-cloud_lite')).toBeInTheDocument()
    expect(screen.getByTestId('preset-custom')).toBeInTheDocument()
    expect(screen.getByText(/8 项全部本地执行/)).toBeInTheDocument()

    // Default hybrid_fast: 0 cloud, ~4.1 GB
    expect(screen.getByTestId('harness-cloud')).toHaveTextContent('0')
    expect(screen.getByTestId('harness-lock')).toHaveTextContent('unlocked')
    expect(screen.getByTestId('memory-budget-value')).toHaveTextContent('4.1 / 16.0 GB')

    fireEvent.click(offlinePreset)
    await waitFor(() => {
      expect(screen.getByTestId('harness-lock')).toHaveTextContent('locked')
      expect(screen.getByTestId('harness-cloud')).toHaveTextContent('0')
      expect(screen.getByTestId('memory-budget-value')).toHaveTextContent('5.9 / 16.0 GB')
      expect(offlinePreset.className).toContain('border-selected-border')
      expect(offlinePreset.className).toContain('bg-selected-bg')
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

  it('renders significantly indented sidebar groups, modular right-hand sections, and green no-key status for google_translate_free (R1.1, R1.3)', () => {
    render(<Harness />)
    fireEvent.click(screen.getByTestId('settings-tab-providers'))

    // All 4 groups render with indented child containers and left guide border
    for (const groupId of ['local', 'cn', 'us', 'ocr'] as const) {
      const itemsContainer = screen.getByTestId(`provider-group-items-${groupId}`)
      expect(itemsContainer).toBeInTheDocument()
      expect(itemsContainer.className).toContain('ml-3')
      expect(itemsContainer.className).toContain('border-l')
      expect(itemsContainer.className).toContain('pl-3.5')
    }

    // Selected sidebar tab uses unified selection tokens
    const activeTab = screen.getByTestId('provider-tab-mineru_local')
    expect(activeTab.className).toContain('border-selected-border')
    expect(activeTab.className).toContain('bg-selected-bg')

    // Modular section cards on mineru_local
    expect(screen.getByTestId('provider-section-overview')).toBeInTheDocument()
    expect(screen.getByTestId('provider-section-connection')).toBeInTheDocument()
    expect(screen.getByText('连接与凭据')).toBeInTheDocument()
    expect(screen.getByTestId('provider-section-models')).toBeInTheDocument()
    expect(screen.getByText('本地模型与下载')).toBeInTheDocument()
    expect(screen.getByTestId('provider-section-footer')).toBeInTheDocument()

    // No-key cloud provider google_translate_free shows ready green dot and no API key input
    const googleDot = screen.getByTestId('provider-status-google_translate_free')
    expect(googleDot).toHaveAttribute('data-configured', 'true')
    expect(googleDot.className).toContain('bg-status-ok')

    // Key-required cloud provider without saved key remains unconfigured
    const deepseekDot = screen.getByTestId('provider-status-deepseek')
    expect(deepseekDot).toHaveAttribute('data-configured', 'false')

    fireEvent.click(screen.getByTestId('provider-tab-google_translate_free'))
    expect(screen.getByTestId('provider-no-key-badge')).toBeInTheDocument()
    expect(screen.getByTestId('provider-no-key-notice')).toHaveTextContent(
      SERVICE_HUB_COPY.noKeyRequired,
    )
    expect(screen.queryByPlaceholderText(SERVICE_HUB_COPY.apiKeyPlaceholder)).not.toBeInTheDocument()
  })

  it('hides concrete model filenames, makes default download path strictly read-only, and orders 3 download sources without fallback (R3)', () => {
    const { container } = render(<Harness />)
    fireEvent.click(screen.getByTestId('settings-tab-providers'))

    // Read-only default download path with zero editable <input>
    const readonlyPath = screen.getByTestId('model-dir-readonly')
    expect(readonlyPath.tagName).not.toBe('INPUT')
    expect(readonlyPath).toHaveTextContent(
      '~/Library/Application Support/com.folio-mac.app/models',
    )
    const inputs = Array.from(container.querySelectorAll('input'))
    expect(
      inputs.some((input) => input.value.includes('com.folio-mac.app/models')),
      'default download path must not be rendered inside an editable input',
    ).toBe(false)

    // Strict 3-source ordering: Hugging Face -> hf-mirror -> ModelScope, default Hugging Face
    const sourceGroup = screen.getByRole('group', { name: SERVICE_HUB_COPY.modelSourceTitle })
    const sourceLabels = Array.from(sourceGroup.querySelectorAll('button')).map((b) =>
      b.textContent?.trim(),
    )
    expect(sourceLabels).toEqual(['Hugging Face', 'hf-mirror', 'ModelScope'])
    expect(screen.getByTestId('model-source-huggingface')).toHaveAttribute('aria-pressed', 'true')
    expect(screen.queryByTestId('model-source-local')).not.toBeInTheDocument()

    // Package-level download buttons exist, and zero concrete filenames appear across local runtimes
    expect(screen.getByTestId('download-model-pack-MinerU-4.5_models_onnx')).toBeInTheDocument()
    expect(
      screen.getByTestId('download-model-pack-MinerU2.5-Pro-2605-1.2B-GGUF'),
    ).toBeInTheDocument()

    for (const localId of ['mineru_local', 'llama_cpp', 'omlx', 'mlx_vlm', 'mlx_lm']) {
      fireEvent.click(screen.getByTestId(`provider-tab-${localId}`))
      const editorText = screen.getByTestId(`provider-editor-${localId}`).textContent ?? ''
      expect(editorText).not.toMatch(/\.onnx\b/i)
      expect(editorText).not.toMatch(/\.safetensors\b/i)
      expect(editorText).not.toMatch(/\.gguf\b/i)
      expect(screen.queryByTestId(`hf-repo-tencent/Hy-MT3-1.8B-GGUF`)).not.toBeInTheDocument()
    }

    // Switching to hf-mirror shows env hint
    fireEvent.click(screen.getByTestId('provider-tab-mineru_local'))
    fireEvent.click(screen.getByTestId('model-source-hf_mirror'))
    expect(screen.getByText(SERVICE_HUB_COPY.hfMirrorEnvHint)).toBeInTheDocument()

    // Switching to ModelScope on omlx shows static warning for embeddinggemma-2 without auto-switch
    fireEvent.click(screen.getByTestId('provider-tab-omlx'))
    fireEvent.click(screen.getByTestId('model-source-modelscope'))
    expect(screen.getByTestId('modelscope-missing-google/embeddinggemma-2')).toHaveTextContent(
      SERVICE_HUB_COPY.modelscopeMissingRepo,
    )
    expect(screen.queryByTestId('switch-hf-mirror-google/embeddinggemma-2')).not.toBeInTheDocument()
    expect(screen.getByTestId('model-source-modelscope')).toHaveAttribute('aria-pressed', 'true')

    // Cloud provider modular sections: Zhipu GLM + OpenRouter + Custom local gateway
    fireEvent.click(screen.getByTestId('provider-tab-zhipu_glm'))
    expect(screen.getByPlaceholderText(SERVICE_HUB_COPY.apiKeyPlaceholder)).toBeInTheDocument()
    expect(screen.getByTestId('provider-section-advanced')).toBeInTheDocument()
    expect(
      screen.getByRole('switch', { name: SERVICE_HUB_COPY.clearThinkingLabel }),
    ).toBeInTheDocument()

    fireEvent.click(screen.getByTestId('provider-tab-openrouter'))
    expect(
      screen.getByPlaceholderText(SERVICE_HUB_COPY.providerPinPlaceholder),
    ).toBeInTheDocument()

    fireEvent.click(screen.getByTestId('provider-tab-custom_local'))
    expect(screen.getByDisplayValue('http://127.0.0.1:1234/v1')).toBeInTheDocument()
    expect(screen.getByTestId('provider-section-custom-model')).toBeInTheDocument()
    expect(screen.getByTestId('custom-gateway-fetch-models')).toBeInTheDocument()
    expect(screen.getByTestId('custom-gateway-model-input')).toBeInTheDocument()
    expect(screen.queryByTestId('provider-section-models')).not.toBeInTheDocument()
  })

  it('fetches, filters, selects, and saves custom gateway models, and allows manual input when fetch fails (R1.2)', async () => {
    const { ipc } = await import('@/lib/ipc')
    const baseHub = structuredClone(FALLBACK_PRESETS.hybrid_fast)
    baseHub.routes = baseHub.routes.map((r) => {
      if (r.capability === 'chat') {
        return { ...r, enabled: true, target: 'local', provider_id: 'custom_local', model_id: null }
      }
      if (r.capability === 'translation') {
        return {
          ...r,
          enabled: true,
          target: 'local',
          provider_id: 'custom_local',
          model_id: 'explicit-translate-override',
        }
      }
      return r
    })
    let persisted = makeBaseSettings(baseHub)

    ;(window as unknown as Record<string, unknown>).__TAURI_INTERNALS__ = { mock: true }

    const spyGetSettings = vi.spyOn(ipc, 'getSettings').mockImplementation(async () =>
      structuredClone(persisted),
    )
    const spySaveSettings = vi.spyOn(ipc, 'saveSettings').mockImplementation(async (next) => {
      persisted = structuredClone(next)
      return structuredClone(persisted)
    })
    const spyGetPresets = vi
      .spyOn(ipc, 'getPresets')
      .mockResolvedValue(structuredClone(FALLBACK_PRESETS))
    const spyListProviders = vi
      .spyOn(ipc, 'listProviders')
      .mockResolvedValue(structuredClone(FALLBACK_PROVIDERS))
    const spyListModels = vi
      .spyOn(ipc, 'listModelCatalog')
      .mockResolvedValue(structuredClone(FALLBACK_MODELS))
    const spyGetMemory = vi.spyOn(ipc, 'getMemoryBudget').mockResolvedValue({
      device_profile: 'M1 Pro 16GB',
      total_unified_memory_mb: 16384,
      app_safe_limit_mb: 8704,
      naive_sum_mb: 4180,
      peak_active_mb: 4180,
      resident_mb: 0,
      active_local_providers: ['mineru_local'],
      mutual_exclusion_groups: [],
      over_safe_limit: false,
      pressure_level: 'normal',
      vlm_idle_unload_secs: 90,
      translator_idle_unload_secs: 180,
      summary: 'ok',
    })
    const spyGetSecretStatus = vi.spyOn(ipc, 'getSecretStatus').mockResolvedValue([])
    const spyHealth = vi.spyOn(ipc, 'checkMineruHealth').mockResolvedValue({
      reachable: false,
      status: 'stopped',
      endpoint: 'http://127.0.0.1:8000/v1',
    })
    const spyListProviderModels = vi
      .spyOn(ipc, 'listProviderModels')
      .mockResolvedValueOnce(['qwen3-coder-30b', 'llama-4-scout', 'deepseek-r1-distill'])
      .mockRejectedValueOnce(new Error('HTTP 404 Not Found'))

    try {
      render(
        <ServiceHub
          offlineLock={false}
          initialTab="providers"
          initialProviderId="custom_local"
          onOfflineLockChange={vi.fn()}
          onActiveCloudCountChange={vi.fn()}
        />,
      )

      await waitFor(() => {
        expect(spyGetSettings).toHaveBeenCalledTimes(1)
      })

      // Draft API key and base URL are passed when fetching models
      const apiKeyInput = screen.getByPlaceholderText(SERVICE_HUB_COPY.apiKeyPlaceholder)
      fireEvent.change(apiKeyInput, { target: { value: 'draft-gw-token' } })
      fireEvent.click(screen.getByTestId('custom-gateway-fetch-models'))

      await waitFor(() => {
        expect(spyListProviderModels).toHaveBeenCalledWith(
          'custom_local',
          'http://127.0.0.1:1234/v1',
          'draft-gw-token',
          null,
        )
        expect(screen.getByTestId('custom-gateway-model-list')).toBeInTheDocument()
      })
      expect(screen.getByTestId('custom-gateway-model-count')).toHaveTextContent('已拉取 3 个模型')

      // Search filter narrows options
      const filterInput = screen.getByTestId('custom-gateway-model-filter')
      fireEvent.change(filterInput, { target: { value: 'llama' } })
      expect(screen.getByTestId('custom-gateway-model-option-llama-4-scout')).toBeInTheDocument()
      expect(
        screen.queryByTestId('custom-gateway-model-option-qwen3-coder-30b'),
      ).not.toBeInTheDocument()

      // Clicking a fetched model fills input & applies selected styling
      fireEvent.click(screen.getByTestId('custom-gateway-model-option-llama-4-scout'))
      expect(screen.getByTestId('custom-gateway-model-input')).toHaveValue('llama-4-scout')
      expect(
        screen.getByTestId('custom-gateway-model-option-llama-4-scout').className,
      ).toContain('bg-selected-bg')

      // Save persists override.default_model and syncs unset custom_local routes without clobbering explicit override
      fireEvent.click(screen.getByRole('button', { name: SERVICE_HUB_COPY.saveConfig }))
      await waitFor(() => {
        expect(persisted.service_hub.provider_overrides?.custom_local?.default_model).toBe(
          'llama-4-scout',
        )
      })
      expect(persisted.service_hub.routes.find((r) => r.capability === 'chat')?.model_id).toBe(
        'llama-4-scout',
      )
      expect(
        persisted.service_hub.routes.find((r) => r.capability === 'translation')?.model_id,
      ).toBe('explicit-translate-override')

      // When fetch fails, shows inline error AND manual model ID entry still saves & syncs
      fireEvent.click(screen.getByTestId('custom-gateway-fetch-models'))
      const alert = await screen.findByTestId('custom-gateway-fetch-error')
      expect(alert).toHaveAttribute('role', 'alert')
      expect(alert).toHaveTextContent('HTTP 404 Not Found')

      const modelInput = screen.getByTestId('custom-gateway-model-input')
      fireEvent.change(modelInput, { target: { value: 'manual-custom-model-v2' } })
      fireEvent.click(screen.getByRole('button', { name: SERVICE_HUB_COPY.saveConfig }))

      await waitFor(() => {
        expect(persisted.service_hub.provider_overrides?.custom_local?.default_model).toBe(
          'manual-custom-model-v2',
        )
      })
      expect(persisted.service_hub.routes.find((r) => r.capability === 'chat')?.model_id).toBe(
        'manual-custom-model-v2',
      )
    } finally {
      delete (window as unknown as Record<string, unknown>).__TAURI_INTERNALS__
      spyGetSettings.mockRestore()
      spySaveSettings.mockRestore()
      spyGetPresets.mockRestore()
      spyListProviders.mockRestore()
      spyListModels.mockRestore()
      spyGetMemory.mockRestore()
      spyGetSecretStatus.mockRestore()
      spyHealth.mockRestore()
      spyListProviderModels.mockRestore()
    }
  })

  it('reveals installed models in Finder, tracks monotonic pack progress, cancels in-flight batch downloads, and never auto-falls back on error (R3)', async () => {
    const ipcMod = await import('@/lib/ipc')
    const { ipc } = ipcMod
    ;(window as unknown as Record<string, unknown>).__TAURI_INTERNALS__ = { mock: true }

    let progressHandler: ((evt: ModelDownloadProgressEvent) => void) | null = null
    const spyListen = vi
      .spyOn(ipcMod, 'listenModelDownloadProgress')
      .mockImplementation(async (handler) => {
        progressHandler = handler
        return () => {
          progressHandler = null
        }
      })

    const catalogWithInstalled = FALLBACK_MODELS.map((m) =>
      m.entry.id === 'MinerU-4.5_models_onnx' ? { ...m, installed: true } : m,
    )
    const spyGetSettings = vi.spyOn(ipc, 'getSettings').mockResolvedValue(makeBaseSettings())
    const spyGetPresets = vi
      .spyOn(ipc, 'getPresets')
      .mockResolvedValue(structuredClone(FALLBACK_PRESETS))
    const spyListProviders = vi
      .spyOn(ipc, 'listProviders')
      .mockResolvedValue(structuredClone(FALLBACK_PROVIDERS))
    const spyListModels = vi.spyOn(ipc, 'listModelCatalog').mockResolvedValue(catalogWithInstalled)
    const spyGetMemory = vi.spyOn(ipc, 'getMemoryBudget').mockResolvedValue({
      device_profile: 'M1 Pro 16GB',
      total_unified_memory_mb: 16384,
      app_safe_limit_mb: 8704,
      naive_sum_mb: 4180,
      peak_active_mb: 4180,
      resident_mb: 0,
      active_local_providers: ['mineru_local'],
      mutual_exclusion_groups: [],
      over_safe_limit: false,
      pressure_level: 'normal',
      vlm_idle_unload_secs: 90,
      translator_idle_unload_secs: 180,
      summary: 'ok',
    })
    const spySecrets = vi.spyOn(ipc, 'getSecretStatus').mockResolvedValue([])
    const spyHealth = vi.spyOn(ipc, 'checkMineruHealth').mockResolvedValue({
      reachable: false,
      status: 'stopped',
      endpoint: 'http://127.0.0.1:8000/v1',
    })
    const spyReveal = vi
      .spyOn(ipc, 'revealModelInFinder')
      .mockResolvedValue('/tmp/models/MinerU-4.5_models_onnx')
    const spySetModelSource = vi.spyOn(ipc, 'setModelSource')
    const spyCancel = vi.spyOn(ipc, 'cancelModelDownload').mockResolvedValue(true)

    const pendingByFile = new Map<
      string,
      {
        resolve: (val: { target_path: string; bytes_written: number; sha256: string }) => void
        reject: (err: Error) => void
      }
    >()
    const spyDownload = vi.spyOn(ipc, 'downloadModel').mockImplementation(
      (_modelId, filename) =>
        new Promise((resolve, reject) => {
          pendingByFile.set(filename, { resolve, reject })
        }),
    )

    try {
      render(
        <ServiceHub
          offlineLock={false}
          initialTab="providers"
          initialProviderId="mineru_local"
          onOfflineLockChange={vi.fn()}
          onActiveCloudCountChange={vi.fn()}
        />,
      )

      // Installed model shows "在 Finder 中查看" and invokes revealModelInFinder
      const revealBtn = await screen.findByTestId('reveal-model-MinerU-4.5_models_onnx')
      expect(revealBtn).toHaveTextContent(SERVICE_HUB_COPY.revealInFinder)
      fireEvent.click(revealBtn)
      await waitFor(() => {
        expect(spyReveal).toHaveBeenCalledWith('MinerU-4.5_models_onnx')
      })

      // Multi-file batch download shows monotonic aggregated progress without exposing filenames
      fireEvent.click(screen.getByTestId('download-model-pack-MinerU2.5-Pro-2605-1.2B-GGUF'))
      await waitFor(() => {
        expect(spyDownload).toHaveBeenCalledTimes(2)
      })
      const progressBox = screen.getByTestId('model-pack-progress-MinerU2.5-Pro-2605-1.2B-GGUF')
      expect(progressBox.textContent).not.toContain('.gguf')

      // File 1 completes -> aggregated progress stays > 0% (never resets to 0%)
      await act(async () => {
        progressHandler?.({
          model_id: 'MinerU2.5-Pro-2605-1.2B-GGUF',
          filename: 'MinerU2.5-Pro-2605-1.2B-Q8_0.gguf',
          downloaded_bytes: 531_066_496,
          total_bytes: 531_066_496,
        })
        pendingByFile.get('MinerU2.5-Pro-2605-1.2B-Q8_0.gguf')?.resolve({
          target_path: '/tmp/a',
          bytes_written: 531_066_496,
          sha256: 'abc',
        })
      })
      await waitFor(() => {
        expect(progressBox).toHaveTextContent('1 / 2')
        expect(progressBox).toHaveTextContent('43%')
      })

      // Cancel aborts remaining in-flight file
      fireEvent.click(screen.getByTestId('cancel-download-MinerU2.5-Pro-2605-1.2B-GGUF'))
      await waitFor(() => {
        expect(spyCancel).toHaveBeenCalledWith(
          'MinerU2.5-Pro-2605-1.2B-GGUF',
          'mmproj-MinerU2.5-Pro-2605-1.2B-Q8_0.gguf',
        )
      })
      await act(async () => {
        pendingByFile
          .get('mmproj-MinerU2.5-Pro-2605-1.2B-Q8_0.gguf')
          ?.reject(new Error('canceled'))
      })
      await waitFor(() => {
        expect(
          screen.queryByTestId('model-pack-progress-MinerU2.5-Pro-2605-1.2B-GGUF'),
        ).not.toBeInTheDocument()
      })

      // Cancel on a 15-file batch (> concurrency 4) aborts all 4 in-flight files and blocks queued files
      pendingByFile.clear()
      spyDownload.mockClear()
      spyCancel.mockClear()
      fireEvent.click(screen.getByTestId('download-model-pack-MinerU-4.5_models_torch'))
      await waitFor(() => {
        expect(spyDownload).toHaveBeenCalledTimes(4)
      })
      fireEvent.click(screen.getByTestId('cancel-download-MinerU-4.5_models_torch'))
      await waitFor(() => {
        expect(spyCancel).toHaveBeenCalledTimes(4)
      })
      await act(async () => {
        for (const entry of pendingByFile.values()) {
          entry.reject(new Error('canceled'))
        }
      })
      await waitFor(() => {
        expect(
          screen.queryByTestId('model-pack-progress-MinerU-4.5_models_torch'),
        ).not.toBeInTheDocument()
      })
      // Remaining 11 queued files must never have started
      expect(spyDownload).toHaveBeenCalledTimes(4)

      // On download failure from selected source, never auto-switches source
      spyDownload.mockRejectedValue(new Error('HTTP 502 from huggingface.co'))
      fireEvent.click(screen.getByTestId('download-model-pack-ggml-org/GLM-OCR-GGUF'))
      await waitFor(() => {
        expect(
          screen.queryByTestId('model-pack-progress-ggml-org/GLM-OCR-GGUF'),
        ).not.toBeInTheDocument()
      })
      expect(spySetModelSource).not.toHaveBeenCalled()
      expect(screen.getByTestId('model-source-huggingface')).toHaveAttribute('aria-pressed', 'true')
    } finally {
      delete (window as unknown as Record<string, unknown>).__TAURI_INTERNALS__
      spyListen.mockRestore()
      spyGetSettings.mockRestore()
      spyGetPresets.mockRestore()
      spyListProviders.mockRestore()
      spyListModels.mockRestore()
      spyGetMemory.mockRestore()
      spySecrets.mockRestore()
      spyHealth.mockRestore()
      spyReveal.mockRestore()
      spySetModelSource.mockRestore()
      spyCancel.mockRestore()
      spyDownload.mockRestore()
    }
  })

  it('supports bidirectional sync via controlled serviceHubConfig and onServiceHubConfigChange props (R2)', async () => {
    const onConfigChange = vi.fn()

    function ControlledHarness() {
      const [hubConfig, setHubConfig] = useState<ServiceHubConfig>(() =>
        structuredClone(FALLBACK_PRESETS.hybrid_fast),
      )
      return (
        <div>
          <button
            type="button"
            data-testid="external-set-google-translate"
            onClick={() =>
              setHubConfig((prev) => ({
                ...prev,
                preset: 'custom',
                routes: prev.routes.map((r) =>
                  r.capability === 'translation'
                    ? {
                        ...r,
                        enabled: true,
                        target: 'cloud',
                        provider_id: 'google_translate_free',
                        model_id: 'google-gtx',
                      }
                    : r,
                ),
              }))
            }
          >
            外部切换翻译
          </button>
          <span data-testid="external-preset">{hubConfig.preset}</span>
          <ServiceHub
            offlineLock={hubConfig.offline_lock}
            initialTab="routing"
            serviceHubConfig={hubConfig}
            onServiceHubConfigChange={(next) => {
              onConfigChange(next)
              setHubConfig(next)
            }}
            onOfflineLockChange={vi.fn()}
            onActiveCloudCountChange={vi.fn()}
          />
        </div>
      )
    }

    render(<ControlledHarness />)

    // External update propagates into ServiceHub routing tab immediately
    fireEvent.click(screen.getByTestId('external-set-google-translate'))
    await waitFor(() => {
      const translationRow = screen.getByTestId('route-row-translation')
      expect(translationRow).toHaveTextContent('Google 翻译（免 Key）')
    })

    // Internal update inside ServiceHub propagates back via onServiceHubConfigChange
    fireEvent.click(screen.getByTestId('settings-tab-overview'))
    fireEvent.click(screen.getByTestId('preset-cloud_lite'))
    await waitFor(() => {
      expect(screen.getByTestId('external-preset')).toHaveTextContent('cloud_lite')
      expect(onConfigChange).toHaveBeenCalled()
    })
  })

  it('contains zero banned AI-fluff words, zero excluded scope terms, and zero native title attributes across all 5 tabs', () => {
    const { container } = render(<Harness />)
    const textParts: string[] = [container.textContent ?? '']
    expect(container.querySelectorAll('[title]').length).toBe(0)

    for (const tab of ['routing', 'providers', 'typography', 'advanced'] as const) {
      fireEvent.click(screen.getByTestId(`settings-tab-${tab}`))
      textParts.push(container.textContent ?? '')
      expect(
        container.querySelectorAll('[title]').length,
        `unexpected native title attribute on tab ${tab}`,
      ).toBe(0)
    }

    fireEvent.click(screen.getByTestId('settings-tab-providers'))
    for (const pid of ['mineru_local', 'custom_local', 'zhipu_glm', 'openrouter', 'google_translate_free']) {
      fireEvent.click(screen.getByTestId(`provider-tab-${pid}`))
      textParts.push(container.textContent ?? '')
      expect(
        container.querySelectorAll('[title]').length,
        `unexpected native title attribute on provider ${pid}`,
      ).toBe(0)
    }

    const combined = textParts.join('\n')
    for (const banned of BANNED_COPY_WORDS) {
      expect(combined, `found banned word: ${banned}`).not.toContain(banned)
    }
    for (const excluded of EXCLUDED_SCOPE_TERMS) {
      expect(combined, `found excluded term: ${excluded}`).not.toContain(excluded)
    }
  })

  it('persists provider overrides, clear_thinking OFF, and avoids racing setOfflineLock writes while keeping model_dir read-only', async () => {
    const { ipc } = await import('@/lib/ipc')

    let persistedSettings = makeBaseSettings()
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
    const spyGetPresets = vi
      .spyOn(ipc, 'getPresets')
      .mockResolvedValue(structuredClone(FALLBACK_PRESETS))
    const spyListProviders = vi
      .spyOn(ipc, 'listProviders')
      .mockResolvedValue(structuredClone(FALLBACK_PROVIDERS))
    const spyListModels = vi
      .spyOn(ipc, 'listModelCatalog')
      .mockResolvedValue(structuredClone(FALLBACK_MODELS))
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
      expect(screen.getByTestId('model-dir-readonly')).toHaveTextContent(
        '~/Library/Application Support/com.folio-mac.app/models',
      )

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
    expect(pickDefaultModelForCapability(byId('dashscope'), 'embedding')).toBe(
      'qwen3.7-text-embedding',
    )
    expect(pickDefaultModelForCapability(byId('dashscope'), 'reranker')).toBe(
      'qwen3.7-text-rerank',
    )

    expect(pickDefaultModelForCapability(byId('siliconflow'), 'chat')).toBeNull()
    expect(pickDefaultModelForCapability(byId('siliconflow'), 'translation')).toBeNull()
    expect(pickDefaultModelForCapability(byId('siliconflow'), 'reranker')).toBe(
      'Qwen/Qwen3-Reranker-0.6B',
    )

    expect(pickDefaultModelForCapability(byId('mistral'), 'chat')).toBeNull()
    expect(pickDefaultModelForCapability(byId('mistral'), 'translation')).toBeNull()
    expect(pickDefaultModelForCapability(byId('mistral'), 'ocr')).toBe('mistral-ocr-4-1')

    expect(pickDefaultModelForCapability(byId('zhipu_glm'), 'chat')).toBe('glm-5.4')
    expect(pickDefaultModelForCapability(byId('zhipu_glm'), 'ocr')).toBe('zai-org/glm-ocr')
    expect(pickDefaultModelForCapability(byId('openai'), 'chat')).toBe('gpt-6.3-astra')
    expect(pickDefaultModelForCapability(byId('openai'), 'embedding')).toBe(
      'text-embedding-3-small',
    )
    expect(pickDefaultModelForCapability(byId('mineru_local'), 'ocr')).toBe('MinerU-4.5-standard')
    expect(pickDefaultModelForCapability(byId('google_translate_free'), 'translation')).toBe(
      'google-gtx',
    )
    expect(
      pickDefaultModelForCapability(byId('custom_local'), 'chat', {
        default_model: 'local-qwen-32b',
      }),
    ).toBe('local-qwen-32b')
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
    const { ipc } = await import('@/lib/ipc')

    ;(window as unknown as Record<string, unknown>).__TAURI_INTERNALS__ = { mock: true }
    const longErr = 'MinerU 尚未启动或本地端口不可达：请检查 ~/mineru-venv 环境后重试'
    const baseSettings = makeBaseSettings()

    const spyGetSettings = vi.spyOn(ipc, 'getSettings').mockResolvedValue(baseSettings)
    const spyGetPresets = vi
      .spyOn(ipc, 'getPresets')
      .mockResolvedValue(structuredClone(FALLBACK_PRESETS))
    const spyListProviders = vi
      .spyOn(ipc, 'listProviders')
      .mockResolvedValue(structuredClone(FALLBACK_PROVIDERS))
    const spyListModels = vi
      .spyOn(ipc, 'listModelCatalog')
      .mockResolvedValue(structuredClone(FALLBACK_MODELS))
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
    const { computeDynamicMemoryMb } = await import('./defaults')
    const { applyPresetToConfig, hasLocalMineruOcrRoute, isMineruModelId, withSyncedParseTier } =
      await import('@/lib/ipc')

    expect(FALLBACK_PRESETS.hybrid_fast.model_source).toBe('huggingface')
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

  it('disables download-model-pack against re-entry and restarts running MinerU only once after batch completion (P1-4)', async () => {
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
          onModelSourceChange={vi.fn()}
          onSaveKey={vi.fn()}
          onDeleteKey={vi.fn()}
          onSaveConfig={vi.fn()}
          onDownloadModel={onDownloadModel}
          onTestConnection={vi.fn()}
        />,
      )

      const btn = screen.getByTestId(
        'download-model-pack-MinerU2.5-Pro-2605-1.2B-GGUF',
      ) as HTMLButtonElement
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

  it('configures custom gateway protocol, custom HTTP headers, and extra body JSON with validation and persistence (R2)', async () => {
    ;(window as unknown as Record<string, unknown>).__TAURI_INTERNALS__ = { mock: true }
    let persistedSettings: AppSettings = {
      theme: 'dark',
      locale: 'zh-CN',
      typography: DEFAULT_TYPOGRAPHY,
      service_hub: structuredClone(FALLBACK_PRESETS.hybrid_fast),
    }

    const spyGetSettings = vi
      .spyOn(ipc, 'getSettings')
      .mockImplementation(async () => structuredClone(persistedSettings))
    const spySaveSettings = vi.spyOn(ipc, 'saveSettings').mockImplementation(async (next) => {
      persistedSettings = structuredClone(next)
      return next
    })
    const spyGetPresets = vi.spyOn(ipc, 'getPresets').mockResolvedValue(FALLBACK_PRESETS)
    const spyListProviders = vi.spyOn(ipc, 'listProviders').mockResolvedValue(FALLBACK_PROVIDERS)
    const spyListModels = vi.spyOn(ipc, 'listModelCatalog').mockResolvedValue(FALLBACK_MODELS)
    const spyGetMemory = vi.spyOn(ipc, 'getMemoryBudget').mockResolvedValue({
      device_profile: 'M1 Pro 16GB',
      total_unified_memory_mb: 16384,
      app_safe_limit_mb: 8704,
      naive_sum_mb: 4180,
      peak_active_mb: 4180,
      resident_mb: 4180,
      active_local_providers: ['mineru_local'],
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
    const spyTestConn = vi.spyOn(ipc, 'testProviderConnection').mockResolvedValue(['gpt-resp-1'])

    try {
      render(
        <ServiceHub
          offlineLock={false}
          initialTab="providers"
          initialProviderId="custom_local"
          onOfflineLockChange={vi.fn()}
          onActiveCloudCountChange={vi.fn()}
        />,
      )

      await waitFor(() => {
        expect(spyGetSettings).toHaveBeenCalledTimes(1)
      })

      // Default protocol is chat_completions; switch to responses
      expect(screen.getByTestId('custom-gateway-protocol-chat_completions')).toHaveAttribute(
        'aria-checked',
        'true',
      )
      fireEvent.click(screen.getByTestId('custom-gateway-protocol-responses'))
      expect(screen.getByTestId('custom-gateway-protocol-responses')).toHaveAttribute(
        'aria-checked',
        'true',
      )

      // Add forbidden header -> shows inline error and disables save
      fireEvent.click(screen.getByTestId('custom-gateway-add-header'))
      fireEvent.change(screen.getByTestId('custom-gateway-header-key-0'), {
        target: { value: 'Host' },
      })
      fireEvent.change(screen.getByTestId('custom-gateway-header-val-0'), {
        target: { value: 'evil.example' },
      })
      expect(screen.getByTestId('custom-gateway-headers-error')).toBeInTheDocument()
      expect(screen.getByRole('button', { name: SERVICE_HUB_COPY.saveConfig })).toBeDisabled()

      // Fix header to valid custom header
      fireEvent.change(screen.getByTestId('custom-gateway-header-key-0'), {
        target: { value: 'X-Gateway-Tenant' },
      })
      fireEvent.change(screen.getByTestId('custom-gateway-header-val-0'), {
        target: { value: 'team-alpha' },
      })
      expect(screen.queryByTestId('custom-gateway-headers-error')).not.toBeInTheDocument()

      // Invalid extra body JSON array -> shows error and disables save
      const extraBodyInput = screen.getByTestId('custom-gateway-extra-body-input')
      fireEvent.change(extraBodyInput, { target: { value: '[1, 2, 3]' } })
      expect(screen.getByTestId('custom-gateway-extra-body-error')).toBeInTheDocument()
      expect(screen.getByRole('button', { name: SERVICE_HUB_COPY.saveConfig })).toBeDisabled()

      // Valid extra body JSON object
      fireEvent.change(extraBodyInput, {
        target: { value: '{"reasoning":{"effort":"low"}}' },
      })
      expect(screen.queryByTestId('custom-gateway-extra-body-error')).not.toBeInTheDocument()

      // Test connection passes draft protocol/headers/extra_body
      fireEvent.click(screen.getByRole('button', { name: SERVICE_HUB_COPY.testConnection }))
      await waitFor(() => {
        expect(spyTestConn).toHaveBeenCalledWith('custom_local', 'http://127.0.0.1:1234/v1', {
          gateway_protocol: 'responses',
          custom_headers: { 'X-Gateway-Tenant': 'team-alpha' },
          extra_body: { reasoning: { effort: 'low' } },
        })
      })

      // Save persists protocol, headers, and extra_body
      fireEvent.click(screen.getByRole('button', { name: SERVICE_HUB_COPY.saveConfig }))
      await waitFor(() => {
        expect(persistedSettings.service_hub.provider_overrides?.custom_local).toMatchObject({
          base_url: 'http://127.0.0.1:1234/v1',
          gateway_protocol: 'responses',
          custom_headers: { 'X-Gateway-Tenant': 'team-alpha' },
          extra_body: { reasoning: { effort: 'low' } },
        })
      })
    } finally {
      delete (window as unknown as Record<string, unknown>).__TAURI_INTERNALS__
      spyGetSettings.mockRestore()
      spySaveSettings.mockRestore()
      spyGetPresets.mockRestore()
      spyListProviders.mockRestore()
      spyListModels.mockRestore()
      spyGetMemory.mockRestore()
      spyGetSecretStatus.mockRestore()
      spyMineruHealth.mockRestore()
      spyTestConn.mockRestore()
    }
  })

  it('configures global proxy modes (direct, system, custom HTTP/SOCKS5) with validation and encrypted password before saveSettings (R3)', async () => {
    ;(window as unknown as Record<string, unknown>).__TAURI_INTERNALS__ = { mock: true }
    let persistedSettings: AppSettings = {
      theme: 'dark',
      locale: 'zh-CN',
      typography: DEFAULT_TYPOGRAPHY,
      service_hub: structuredClone(FALLBACK_PRESETS.hybrid_fast),
    }
    const callOrder: string[] = []

    const spyGetSettings = vi
      .spyOn(ipc, 'getSettings')
      .mockImplementation(async () => structuredClone(persistedSettings))
    const spySaveSettings = vi.spyOn(ipc, 'saveSettings').mockImplementation(async (next) => {
      callOrder.push('saveSettings')
      persistedSettings = structuredClone(next)
      return next
    })
    const spySetSecret = vi.spyOn(ipc, 'setSecret').mockImplementation(async (keyId) => {
      callOrder.push(`setSecret:${keyId}`)
      return { key_id: keyId, configured: true }
    })
    const spyGetPresets = vi.spyOn(ipc, 'getPresets').mockResolvedValue(FALLBACK_PRESETS)
    const spyListProviders = vi.spyOn(ipc, 'listProviders').mockResolvedValue(FALLBACK_PROVIDERS)
    const spyListModels = vi.spyOn(ipc, 'listModelCatalog').mockResolvedValue(FALLBACK_MODELS)
    const spyGetMemory = vi.spyOn(ipc, 'getMemoryBudget').mockResolvedValue({
      device_profile: 'M1 Pro 16GB',
      total_unified_memory_mb: 16384,
      app_safe_limit_mb: 8704,
      naive_sum_mb: 4180,
      peak_active_mb: 4180,
      resident_mb: 4180,
      active_local_providers: ['mineru_local'],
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

    try {
      render(
        <ServiceHub
          offlineLock={false}
          initialTab="overview"
          onOfflineLockChange={vi.fn()}
          onActiveCloudCountChange={vi.fn()}
        />,
      )

      await waitFor(() => {
        expect(spyGetSettings).toHaveBeenCalledTimes(1)
        expect(spyGetSecretStatus).toHaveBeenCalled()
      })
      // Initial getSecretStatus includes global_proxy_password
      expect(spyGetSecretStatus.mock.calls[0]?.[0]).toContain('global_proxy_password')

      // Switch to direct -> saves immediately
      fireEvent.click(screen.getByTestId('proxy-mode-direct'))
      await waitFor(() => {
        expect(persistedSettings.service_hub.proxy?.mode).toBe('direct')
      })

      // Switch to custom -> opens form, invalid empty host shows error
      fireEvent.click(screen.getByTestId('proxy-mode-custom'))
      fireEvent.click(screen.getByTestId('proxy-save-btn'))
      expect(screen.getByTestId('proxy-validation-error')).toBeInTheDocument()

      // Fill SOCKS5 proxy + credentials
      callOrder.length = 0
      fireEvent.click(screen.getByTestId('proxy-protocol-socks5'))
      fireEvent.change(screen.getByTestId('proxy-host-input'), {
        target: { value: '127.0.0.1' },
      })
      fireEvent.change(screen.getByTestId('proxy-port-input'), {
        target: { value: '1080' },
      })
      fireEvent.change(screen.getByTestId('proxy-username-input'), {
        target: { value: 'proxy-user' },
      })
      fireEvent.change(screen.getByTestId('proxy-password-input'), {
        target: { value: 'proxy-pass' },
      })
      fireEvent.click(screen.getByTestId('proxy-save-btn'))

      await waitFor(() => {
        expect(persistedSettings.service_hub.proxy).toEqual({
          mode: 'custom',
          protocol: 'socks5',
          host: '127.0.0.1',
          port: 1080,
          username: 'proxy-user',
        })
      })
      // Password encrypted via setSecret BEFORE saveSettings
      expect(spySetSecret).toHaveBeenCalledWith('global_proxy_password', 'proxy-pass')
      expect(callOrder).toEqual(['setSecret:global_proxy_password', 'saveSettings'])
    } finally {
      delete (window as unknown as Record<string, unknown>).__TAURI_INTERNALS__
      spyGetSettings.mockRestore()
      spySaveSettings.mockRestore()
      spySetSecret.mockRestore()
      spyGetPresets.mockRestore()
      spyListProviders.mockRestore()
      spyListModels.mockRestore()
      spyGetMemory.mockRestore()
      spyGetSecretStatus.mockRestore()
      spyMineruHealth.mockRestore()
    }
  })
})

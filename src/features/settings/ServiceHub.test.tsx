import { fireEvent, render, screen, waitFor } from '@testing-library/react'
import { useState } from 'react'
import { describe, expect, it, vi } from 'vitest'
import { TooltipProvider } from '@/components/ui/tooltip'
import {
  BANNED_COPY_WORDS,
  EXCLUDED_SCOPE_TERMS,
  MODEL_SOURCE_META,
  SERVICE_HUB_COPY,
} from '@/lib/copy'
import { PROXY_PASSWORD_SECRET_ID, type AppSettings } from '@/lib/ipc'
import {
  createDefaultAppSettings,
  DEFAULT_MODEL_DIR,
  DEFAULT_PROXY_CONFIG,
  FALLBACK_PROVIDERS,
  filterModelsForProvider,
} from './defaults'
import { ServiceHub } from './ServiceHub'

function clickSelectOption(option: HTMLElement) {
  fireEvent.pointerDown(option)
  fireEvent.mouseDown(option)
  fireEvent.pointerUp(option)
  fireEvent.mouseUp(option)
  fireEvent.click(option)
}

function Harness() {
  const [offlineLock, setOfflineLock] = useState(false)
  const [cloudCount, setCloudCount] = useState(0)
  return (
    <TooltipProvider>
      <span data-testid="harness-lock">{offlineLock ? 'locked' : 'unlocked'}</span>
      <span data-testid="harness-cloud">{cloudCount}</span>
      <ServiceHub
        offlineLock={offlineLock}
        onOfflineLockChange={setOfflineLock}
        onActiveCloudCountChange={setCloudCount}
      />
    </TooltipProvider>
  )
}

describe('Unified ServiceHub (5-tab Progressive Disclosure)', () => {
  it('syncs all 31 provider presets (including ovis_ocr3 & google_translate) and filters models per runtime', async () => {
    const { FALLBACK_MODELS } = await import('./defaults')
    expect(FALLBACK_PROVIDERS).toHaveLength(31)
    expect(FALLBACK_PROVIDERS.filter((p) => p.kind === 'local')).toHaveLength(9)
    expect(FALLBACK_PROVIDERS.some((p) => p.id === 'custom_local')).toBe(true)

    const ovisOcr3 = FALLBACK_PROVIDERS.find((p) => p.id === 'ovis_ocr3')
    expect(ovisOcr3).toBeDefined()
    expect(ovisOcr3?.name).toBe('OvisOCR 3.0（本地 Metal）')
    expect(ovisOcr3?.protocol).toBe('local_vlm_ocr')
    expect(ovisOcr3?.base_url).toBe('http://127.0.0.1:18090/v1')
    expect(ovisOcr3?.requires_api_key).toBe(false)
    expect(ovisOcr3?.secret_key_id).toBeNull()
    expect(ovisOcr3?.estimated_memory_mb).toBe(1390)
    expect(ovisOcr3?.capabilities).toEqual(['ocr'])
    expect(ovisOcr3?.default_models).toEqual(['OvisOCR3-Q4_K_M', 'OvisOCR3-Q8_0'])

    const googleTranslate = FALLBACK_PROVIDERS.find((p) => p.id === 'google_translate')
    expect(googleTranslate).toBeDefined()
    expect(googleTranslate?.protocol).toBe('google_translate_free')
    expect(googleTranslate?.requires_api_key).toBe(false)
    expect(googleTranslate?.capabilities).toEqual(['translation'])
    expect(googleTranslate?.default_models).toEqual(['google-translate-free'])

    expect(FALLBACK_MODELS).toHaveLength(10)
    expect(FALLBACK_MODELS.find((m) => m.entry.id === 'MinerU-4.5_models_torch')?.entry.default_files).toHaveLength(15)
    expect(FALLBACK_MODELS.find((m) => m.entry.id === 'MinerU-4.5_models_onnx')?.entry.default_files).toHaveLength(15)
    const ovisModel = FALLBACK_MODELS.find((m) => m.entry.id === 'OvisOCR3-GGUF')
    expect(ovisModel).toBeDefined()
    expect(ovisModel?.entry.purpose).toBe('ocr_vlm_ovis')
    expect(ovisModel?.entry.hf_repo).toBe('prithivMLmods/ATH-MaaS-OvisOCR3-GGUF')
    expect(ovisModel?.entry.modelscope_repo).toBe('prithivMLmods/ATH-MaaS-OvisOCR3-GGUF')
    expect(ovisModel?.entry.total_size_bytes).toBe(736_644_000)
    expect(ovisModel?.entry.default_files).toEqual([
      {
        filename: 'OvisOCR3.Q4_K_M.gguf',
        size_bytes: 529_297_568,
        sha256: 'c7b0faf006f146883dedaf1e3c886088e3a36eb8abbbb21f95122ec5c0166e1e',
      },
      {
        filename: 'OvisOCR3.mmproj-bf16.gguf',
        size_bytes: 207_346_432,
        sha256: 'b75172bce7c24944f02b8dd6cf434b3d027b7cd89f94cde73dfd07f863d281ec',
      },
    ])

    expect(filterModelsForProvider('mdx_local', FALLBACK_MODELS)).toHaveLength(0)
    expect(filterModelsForProvider('ollama', FALLBACK_MODELS)).toHaveLength(0)
    expect(filterModelsForProvider('mineru_local', FALLBACK_MODELS).length).toBeGreaterThan(0)
    expect(filterModelsForProvider('ovis_ocr3', FALLBACK_MODELS).map((m) => m.entry.id)).toEqual([
      'OvisOCR3-GGUF',
    ])
    expect(
      filterModelsForProvider('llama_cpp', FALLBACK_MODELS).some(
        (m) => m.entry.purpose === 'ocr_vlm_ovis',
      ),
    ).toBe(false)
    expect(
      filterModelsForProvider('omlx', FALLBACK_MODELS).some((m) => m.entry.purpose === 'ocr_small_mps'),
    ).toBe(false)
  })

  it('orders model download sources as Hugging Face -> hf-mirror -> ModelScope -> 本地离线 with Hugging Face default', () => {
    expect(MODEL_SOURCE_META.map((m) => m.id)).toEqual([
      'huggingface',
      'hf_mirror',
      'modelscope',
      'local',
    ])
    expect(MODEL_SOURCE_META.map((m) => m.label)).toEqual([
      'Hugging Face',
      'hf-mirror',
      'ModelScope',
      '本地离线',
    ])

    render(<Harness />)
    const group = screen.getByRole('group', { name: SERVICE_HUB_COPY.modelSourceTitle })
    const buttons = Array.from(group.querySelectorAll('button')).map((b) => b.textContent)
    expect(buttons).toEqual(['Hugging Face', 'hf-mirror', 'ModelScope', '本地离线'])
    expect(screen.getByTestId('overview-model-source-huggingface')).toHaveAttribute(
      'aria-pressed',
      'true',
    )
  })

  it('renders all 4 scene presets with descriptions and switches routes, offline lock, and memory bar dynamically', async () => {
    render(<Harness />)

    expect(screen.getByText('本地解析准备')).toBeInTheDocument()
    expect(screen.getByTestId('overview-model-source-huggingface')).toBeInTheDocument()
    expect(screen.getByTestId('overview-model-source-hf_mirror')).toBeInTheDocument()
    expect(screen.getByTestId('overview-model-source-modelscope')).toBeInTheDocument()
    expect(screen.getByTestId('overview-pypi-mirror-aliyun')).toBeInTheDocument()
    expect(screen.getByTestId('overview-pypi-mirror-tsinghua')).toBeInTheDocument()
    expect(screen.getByTestId('overview-pypi-mirror-official')).toBeInTheDocument()
    expect(screen.getByTestId('proxy-settings-card')).toBeInTheDocument()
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

  it('renders indented provider sidebar groups, read-only model path, hidden concrete files, and google_translate no-key badge', () => {
    render(<Harness />)
    fireEvent.click(screen.getByTestId('settings-tab-providers'))

    // Sidebar indentation under category groups
    for (const groupId of ['local', 'cn', 'us', 'ocr']) {
      const container = screen.getByTestId(`provider-group-items-${groupId}`)
      expect(container.className).toContain('ml-3')
      expect(container.className).toContain('pl-3')
    }

    // Default provider mineru_local: read-only model dir, NO editable input, NO concrete filenames
    const readOnlyDir = screen.getByTestId('readonly-model-dir')
    expect(readOnlyDir).toHaveTextContent(DEFAULT_MODEL_DIR)
    expect(readOnlyDir.tagName).toBe('CODE')
    expect(screen.queryByRole('textbox', { name: SERVICE_HUB_COPY.modelDirLabel })).not.toBeInTheDocument()

    // Concrete filenames and AlternateVersionDownload must NOT be rendered
    expect(screen.queryByText(/mmproj-MinerU2\.5-Pro-2605-1\.2B-Q8_0\.gguf/)).not.toBeInTheDocument()
    expect(screen.queryByText(/Table\/unet\.onnx/)).not.toBeInTheDocument()
    expect(screen.queryByTestId('hf-repo-tencent/Hy-MT3-1.8B-GGUF')).not.toBeInTheDocument()

    // Pack-level download button exists for MinerU packs
    expect(screen.getByTestId('download-model-MinerU2.5-Pro-2605-1.2B-GGUF')).toBeInTheDocument()

    // Switch to omlx: embedding/reranker models are unsupported for in-app download and show InfoHint
    fireEvent.click(screen.getByTestId('provider-tab-omlx'))
    expect(screen.getByTestId('model-unsupported-hint-google/embeddinggemma-2')).toBeInTheDocument()
    expect(
      screen.queryByTestId('download-model-google/embeddinggemma-2'),
    ).not.toBeInTheDocument()
    fireEvent.click(screen.getByTestId('model-source-hf_mirror'))
    expect(screen.getByText(SERVICE_HUB_COPY.hfMirrorEnvHint)).toBeInTheDocument()

    // Back to mineru_local & local offline disables download buttons and renders disabled reason InfoHint
    fireEvent.click(screen.getByTestId('provider-tab-mineru_local'))
    fireEvent.click(screen.getByTestId('model-source-local'))
    expect(screen.getByText(SERVICE_HUB_COPY.localModeNoRemote)).toBeInTheDocument()
    const dlBtn = screen.getByTestId('download-model-MinerU2.5-Pro-2605-1.2B-GGUF') as HTMLButtonElement
    expect(dlBtn.disabled).toBe(true)
    expect(
      screen.getByTestId('model-download-disabled-hint-MinerU2.5-Pro-2605-1.2B-GGUF'),
    ).toBeInTheDocument()

    // Zhipu GLM -> API key + clear_thinking switch
    fireEvent.click(screen.getByTestId('provider-tab-zhipu_glm'))
    expect(screen.getByPlaceholderText(SERVICE_HUB_COPY.apiKeyPlaceholder)).toBeInTheDocument()
    expect(
      screen.getByRole('switch', { name: SERVICE_HUB_COPY.clearThinkingLabel }),
    ).toBeInTheDocument()

    // OpenRouter -> provider pin field
    fireEvent.click(screen.getByTestId('provider-tab-openrouter'))
    expect(
      screen.getByPlaceholderText(SERVICE_HUB_COPY.providerPinPlaceholder),
    ).toBeInTheDocument()

    // Google Translate -> no API key badge, no API Key input
    fireEvent.click(screen.getByTestId('provider-tab-google_translate'))
    expect(screen.getByTestId('no-api-key-badge')).toHaveTextContent(SERVICE_HUB_COPY.noApiKeyRequired)
    expect(screen.queryByPlaceholderText(SERVICE_HUB_COPY.apiKeyPlaceholder)).not.toBeInTheDocument()

    // Custom local gateway exposes protocol, model input, headers, extra_body, without model storage
    fireEvent.click(screen.getByTestId('provider-tab-custom_local'))
    expect(screen.getByDisplayValue('http://127.0.0.1:1234/v1')).toBeInTheDocument()
    expect(screen.getByTestId('custom-protocol-chat_completions')).toBeInTheDocument()
    expect(screen.getByTestId('custom-protocol-responses')).toBeInTheDocument()
    expect(screen.getByTestId('custom-gateway-model-input')).toBeInTheDocument()
    expect(screen.getByTestId('custom-header-add')).toBeInTheDocument()
    expect(screen.getByTestId('custom-extra-body-input')).toBeInTheDocument()
    expect(screen.queryByTestId('readonly-model-dir')).not.toBeInTheDocument()
  })

  it('contains zero banned AI-fluff words and zero excluded scope terms across all 5 tabs', () => {
    const { container } = render(<Harness />)
    const textParts: string[] = [container.textContent ?? '']
    for (const tab of ['routing', 'providers', 'typography', 'advanced'] as const) {
      fireEvent.click(screen.getByTestId(`settings-tab-${tab}`))
      textParts.push(container.textContent ?? '')
    }
    fireEvent.click(screen.getByTestId('settings-tab-providers'))
    for (const pid of ['ovis_ocr3', 'zhipu_glm', 'openrouter', 'custom_local', 'google_translate']) {
      fireEvent.click(screen.getByTestId(`provider-tab-${pid}`))
      textParts.push(container.textContent ?? '')
    }

    const combined = textParts.join('\n')
    for (const banned of BANNED_COPY_WORDS) {
      expect(combined, `found banned word: ${banned}`).not.toContain(banned)
    }
    for (const excluded of EXCLUDED_SCOPE_TERMS) {
      expect(combined, `found excluded term: ${excluded}`).not.toContain(excluded)
    }
  })

  it('supports Global Proxy configuration (direct/system/custom HTTP & SOCKS5) and encrypted proxy_password secret storage', async () => {
    const { FALLBACK_PRESETS, FALLBACK_MODELS } = await import('./defaults')
    const { ipc } = await import('@/lib/ipc')

    let persistedSettings: AppSettings = createDefaultAppSettings('hybrid_fast')
    ;(window as unknown as Record<string, unknown>).__TAURI_INTERNALS__ = { mock: true }

    const spyGetSettings = vi.spyOn(ipc, 'getSettings').mockImplementation(async () =>
      structuredClone(persistedSettings),
    )
    const spySaveSettings = vi.spyOn(ipc, 'saveSettings').mockImplementation(async (next) => {
      persistedSettings = structuredClone(next)
      return structuredClone(persistedSettings)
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
    const spySecretStatus = vi.spyOn(ipc, 'getSecretStatus').mockResolvedValue([
      { key_id: PROXY_PASSWORD_SECRET_ID, configured: false },
    ])
    const spySetSecret = vi.spyOn(ipc, 'setSecret').mockResolvedValue({
      key_id: PROXY_PASSWORD_SECRET_ID,
      configured: true,
    })
    const spyDeleteSecret = vi.spyOn(ipc, 'deleteSecret').mockResolvedValue(true)
    const spyHealth = vi.spyOn(ipc, 'checkMineruHealth').mockResolvedValue({
      reachable: false,
      status: 'stopped',
      endpoint: 'http://127.0.0.1:8000/v1',
    })

    try {
      render(<Harness />)
      await waitFor(() => {
        expect(spyGetSettings).toHaveBeenCalledTimes(1)
      })
      expect(spySecretStatus).toHaveBeenCalledWith(expect.arrayContaining([PROXY_PASSWORD_SECRET_ID]))

      // Switch to Direct mode
      fireEvent.click(screen.getByTestId('proxy-mode-direct'))
      await waitFor(() => {
        expect(persistedSettings.proxy?.mode).toBe('direct')
      })

      const saveCallsBeforeInvalid = spySaveSettings.mock.calls.length

      // Switch to Custom mode -> validates empty host
      fireEvent.click(screen.getByTestId('proxy-mode-custom'))
      fireEvent.click(screen.getByTestId('proxy-save-btn'))
      expect(screen.getByTestId('proxy-validation-error')).toBeInTheDocument()
      expect(spySaveSettings).toHaveBeenCalledTimes(saveCallsBeforeInvalid)

      // Rejects host:port pasted into host field
      fireEvent.change(screen.getByTestId('proxy-host-input'), {
        target: { value: '127.0.0.1:7890' },
      })
      fireEvent.change(screen.getByTestId('proxy-port-input'), {
        target: { value: '7890' },
      })
      fireEvent.click(screen.getByTestId('proxy-save-btn'))
      expect(screen.getByTestId('proxy-validation-error')).toHaveTextContent(/端口/)
      expect(spySaveSettings).toHaveBeenCalledTimes(saveCallsBeforeInvalid)

      // Rejects malformed ports ("1080abc", "7890.5", "", "0", "70000") without calling saveSettings
      fireEvent.change(screen.getByTestId('proxy-host-input'), {
        target: { value: '127.0.0.1' },
      })
      for (const badPort of ['1080abc', '7890.5', '', '0', '70000']) {
        fireEvent.change(screen.getByTestId('proxy-port-input'), {
          target: { value: badPort },
        })
        fireEvent.click(screen.getByTestId('proxy-save-btn'))
        expect(screen.getByTestId('proxy-validation-error')).toBeInTheDocument()
        expect(spySaveSettings).toHaveBeenCalledTimes(saveCallsBeforeInvalid)
      }

      // Configure SOCKS5 host/port/username and save
      fireEvent.click(screen.getByTestId('proxy-protocol-socks5'))
      fireEvent.change(screen.getByTestId('proxy-host-input'), {
        target: { value: '127.0.0.1' },
      })
      fireEvent.change(screen.getByTestId('proxy-port-input'), {
        target: { value: '1080' },
      })
      fireEvent.change(screen.getByTestId('proxy-username-input'), {
        target: { value: 'alice' },
      })
      fireEvent.click(screen.getByTestId('proxy-save-btn'))

      await waitFor(() => {
        expect(persistedSettings.proxy).toEqual({
          mode: 'custom',
          protocol: 'socks5',
          host: '127.0.0.1',
          port: 1080,
          username: 'alice',
        })
      })
      // Password MUST NEVER be persisted on AppSettings.proxy
      expect('password' in (persistedSettings.proxy ?? {})).toBe(false)

      // Failed proxy password save preserves draft input instead of clearing it
      spySetSecret.mockRejectedValueOnce(new Error('keychain locked'))
      const pwdInput = screen.getByTestId('proxy-password-input') as HTMLInputElement
      fireEvent.change(pwdInput, { target: { value: 's3cret-pass' } })
      fireEvent.click(screen.getByTestId('proxy-password-save'))
      await waitFor(() => {
        expect(spySetSecret).toHaveBeenCalledWith(PROXY_PASSWORD_SECRET_ID, 's3cret-pass')
      })
      expect(pwdInput.value).toBe('s3cret-pass')

      // Successful save clears draft input and updates badge
      fireEvent.click(screen.getByTestId('proxy-password-save'))
      await waitFor(() => {
        expect(screen.getByTestId('proxy-password-status')).toHaveTextContent('已存密码')
        expect(pwdInput.value).toBe('')
      })

      fireEvent.click(screen.getByTestId('proxy-password-delete'))
      await waitFor(() => {
        expect(spyDeleteSecret).toHaveBeenCalledWith(PROXY_PASSWORD_SECRET_ID)
        expect(screen.getByTestId('proxy-password-status')).toHaveTextContent('未存密码')
      })
    } finally {
      delete (window as unknown as Record<string, unknown>).__TAURI_INTERNALS__
      spyGetSettings.mockRestore()
      spySaveSettings.mockRestore()
      spyGetPresets.mockRestore()
      spyListProviders.mockRestore()
      spyListModels.mockRestore()
      spyGetMemory.mockRestore()
      spySecretStatus.mockRestore()
      spySetSecret.mockRestore()
      spyDeleteSecret.mockRestore()
      spyHealth.mockRestore()
    }
  })

  it('persists custom_local protocol, custom headers, extra_body, fetched model selection, and manual model ID', async () => {
    const { FALLBACK_PRESETS, FALLBACK_MODELS } = await import('./defaults')
    const { ipc } = await import('@/lib/ipc')

    let persistedSettings: AppSettings = createDefaultAppSettings('hybrid_fast')
    persistedSettings.service_hub.routes = persistedSettings.service_hub.routes.map((r) =>
      r.capability === 'chat'
        ? { ...r, target: 'local', provider_id: 'custom_local', model_id: null }
        : r,
    )
    ;(window as unknown as Record<string, unknown>).__TAURI_INTERNALS__ = { mock: true }

    const spyGetSettings = vi.spyOn(ipc, 'getSettings').mockImplementation(async () =>
      structuredClone(persistedSettings),
    )
    const spySaveSettings = vi.spyOn(ipc, 'saveSettings').mockImplementation(async (next) => {
      persistedSettings = structuredClone(next)
      return structuredClone(persistedSettings)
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
      active_local_providers: ['mineru_local', 'custom_local', 'mdx_local'],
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
    const spyTestConn = vi
      .spyOn(ipc, 'testProviderConnection')
      .mockResolvedValue(['qwen3-8b', 'gpt-4.1-mini'])

    try {
      render(<Harness />)
      await waitFor(() => {
        expect(spyGetSettings).toHaveBeenCalledTimes(1)
      })

      fireEvent.click(screen.getByTestId('settings-tab-providers'))
      fireEvent.click(screen.getByTestId('provider-tab-custom_local'))

      // Switch protocol to Responses
      fireEvent.click(screen.getByTestId('custom-protocol-responses'))

      // Add custom HTTP header
      fireEvent.click(screen.getByTestId('custom-header-add'))
      fireEvent.change(screen.getByTestId('custom-header-name-0'), {
        target: { value: 'X-Tenant-Id' },
      })
      fireEvent.change(screen.getByTestId('custom-header-value-0'), {
        target: { value: 'team-alpha' },
      })

      // Invalid extra body shows error & blocks save
      fireEvent.change(screen.getByTestId('custom-extra-body-input'), {
        target: { value: '[1, 2, 3]' },
      })
      expect(screen.getByTestId('custom-extra-body-error')).toBeInTheDocument()

      // Valid JSON object extra_body
      fireEvent.change(screen.getByTestId('custom-extra-body-input'), {
        target: { value: '{"top_p": 0.9, "reasoning": {"effort": "medium"}}' },
      })
      expect(screen.queryByTestId('custom-extra-body-error')).not.toBeInTheDocument()

      // Fetch model list passing draft options
      fireEvent.click(screen.getByTestId('custom-gateway-fetch-models'))
      await waitFor(() => {
        expect(spyTestConn).toHaveBeenCalledWith('custom_local', 'http://127.0.0.1:1234/v1', {
          apiProtocol: 'responses',
          customHeaders: { 'X-Tenant-Id': 'team-alpha' },
          extraBody: { top_p: 0.9, reasoning: { effort: 'medium' } },
        })
      })

      // Pick a model from fetched pills, then verify manual override works too
      const pill = await screen.findByRole('button', { name: 'qwen3-8b' })
      fireEvent.click(pill)
      expect(screen.getByTestId('custom-gateway-model-input')).toHaveValue('qwen3-8b')

      fireEvent.change(screen.getByTestId('custom-gateway-model-input'), {
        target: { value: 'custom-deployed-model' },
      })

      // Save configuration
      fireEvent.click(screen.getByRole('button', { name: SERVICE_HUB_COPY.saveConfig }))
      await waitFor(() => {
        expect(persistedSettings.service_hub.provider_overrides?.custom_local).toEqual({
          base_url: 'http://127.0.0.1:1234/v1',
          clear_thinking_enabled: undefined,
          provider_pin: undefined,
          api_protocol: 'responses',
          default_model: 'custom-deployed-model',
          custom_headers: { 'X-Tenant-Id': 'team-alpha' },
          extra_body: { top_p: 0.9, reasoning: { effort: 'medium' } },
        })
      })
      // Empty chat route targeting custom_local receives the saved default model
      expect(
        persistedSettings.service_hub.routes.find((r) => r.capability === 'chat')?.model_id,
      ).toBe('custom-deployed-model')
    } finally {
      delete (window as unknown as Record<string, unknown>).__TAURI_INTERNALS__
      spyGetSettings.mockRestore()
      spySaveSettings.mockRestore()
      spyGetPresets.mockRestore()
      spyListProviders.mockRestore()
      spyListModels.mockRestore()
      spyGetMemory.mockRestore()
      spySecrets.mockRestore()
      spyHealth.mockRestore()
      spyTestConn.mockRestore()
    }
  })

  it('reveals installed models in Finder via revealModelInFinder and persists provider overrides cleanly', async () => {
    const { FALLBACK_PRESETS, FALLBACK_MODELS } = await import('./defaults')
    const { ipc } = await import('@/lib/ipc')

    let persistedSettings: AppSettings = createDefaultAppSettings('hybrid_fast')
    ;(window as unknown as Record<string, unknown>).__TAURI_INTERNALS__ = { mock: true }

    const installedCatalog = FALLBACK_MODELS.map((m) =>
      m.entry.id === 'MinerU-4.5_models_onnx' ? { ...m, installed: true } : m,
    )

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
    const spyListModels = vi.spyOn(ipc, 'listModelCatalog').mockResolvedValue(installedCatalog)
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
    const spyReveal = vi
      .spyOn(ipc, 'revealModelInFinder')
      .mockResolvedValue('/Users/test/Library/Application Support/com.folio-mac.app/models/MinerU-4.5_models_onnx')

    function DesktopHarness() {
      const [lock, setLock] = useState(false)
      const [, setCloud] = useState(0)
      return (
        <TooltipProvider>
          <ServiceHub
            offlineLock={lock}
            onOfflineLockChange={async (v) => {
              await ipc.setOfflineLock(v)
              setLock(v)
            }}
            onOfflineLockSync={setLock}
            onActiveCloudCountChange={setCloud}
          />
        </TooltipProvider>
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
      // Reveal in Finder button is shown for installed MinerU ONNX pack, not for uninstalled GGUF
      const revealBtn = screen.getByTestId('reveal-model-MinerU-4.5_models_onnx')
      expect(screen.queryByTestId('reveal-model-MinerU2.5-Pro-2605-1.2B-GGUF')).not.toBeInTheDocument()
      fireEvent.click(revealBtn)
      await waitFor(() => {
        expect(spyReveal).toHaveBeenCalledWith('MinerU-4.5_models_onnx')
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
      spyReveal.mockRestore()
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
    expect(pickDefaultModelForCapability(byId('ovis_ocr3'), 'ocr')).toBe('OvisOCR3-Q4_K_M')
    expect(pickDefaultModelForCapability(byId('ovis_ocr3'), 'chat')).toBeNull()
    expect(pickDefaultModelForCapability(byId('google_translate'), 'translation')).toBe(
      'google-translate-free',
    )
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
    const baseSettings: AppSettings = createDefaultAppSettings('hybrid_fast')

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

      // U2: Advanced tuning title reflects live device_profile and separates global vs MinerU tuning
      fireEvent.click(screen.getByTestId('settings-tab-advanced'))
      expect(screen.getByText('本地内存与引擎性能调参（Apple M5 16GB）')).toBeInTheDocument()
      expect(screen.getByTestId('global-memory-tuning')).toBeInTheDocument()
      expect(screen.getByTestId('mineru-scoped-tuning')).toBeInTheDocument()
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

    expect(FALLBACK_PRESETS.hybrid_fast.model_source).toBe('huggingface')
    expect(FALLBACK_PRESETS.hybrid_fast.pypi_mirror).toBe('aliyun')
    expect(FALLBACK_PRESETS.hybrid_fast.translation_target_lang).toBe('auto')
    expect(FALLBACK_PRESETS.hybrid_fast.model_dir).toBe(DEFAULT_MODEL_DIR)
    expect(DEFAULT_PROXY_CONFIG).toEqual({
      mode: 'system',
      protocol: 'http',
      host: '',
      port: 7890,
      username: null,
    })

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
        translation_target_lang: 'ja',
        provider_overrides: { deepseek: { base_url: 'https://example.com/v1' } },
      },
      FALLBACK_PRESETS.local_offline,
      'local_offline',
    )
    expect(merged.model_dir).toBe('/custom/models')
    expect(merged.model_source).toBe('hf_mirror')
    expect(merged.pypi_mirror).toBe('tsinghua')
    expect(merged.translation_target_lang).toBe('ja')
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

  it('tracks aggregate pack download progress, supports batch cancel, and restarts running MinerU only once after completion (P1-4)', async () => {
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
    const onCancelDownload = vi.fn()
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
        <TooltipProvider>
          <ProviderEditor
            provider={mineruProvider}
            keyConfigured={false}
            modelDir={DEFAULT_MODEL_DIR}
            modelSource="huggingface"
            models={[ggufModel]}
            offlineLock={false}
            onModelSourceChange={vi.fn()}
            onSaveKey={vi.fn()}
            onDeleteKey={vi.fn()}
            onSaveConfig={vi.fn()}
            onDownloadModel={onDownloadModel}
            onCancelDownload={onCancelDownload}
            onTestConnection={vi.fn()}
          />
        </TooltipProvider>,
      )

      const btn = screen.getByTestId('download-model-MinerU2.5-Pro-2605-1.2B-GGUF') as HTMLButtonElement
      expect(btn.disabled).toBe(false)
      fireEvent.click(btn)

      await waitFor(() => {
        expect(onDownloadModel).toHaveBeenCalledTimes(2)
        expect(screen.getByTestId('model-progress-MinerU2.5-Pro-2605-1.2B-GGUF')).toHaveTextContent(
          '已完成 0 / 2',
        )
        expect(screen.getByTestId('cancel-model-MinerU2.5-Pro-2605-1.2B-GGUF')).toBeInTheDocument()
      })

      for (const resolve of resolvers) resolve()

      await waitFor(() => {
        expect(screen.getByTestId('download-model-MinerU2.5-Pro-2605-1.2B-GGUF')).toBeInTheDocument()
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

  it('cancels all active files when clicking batch cancel on a model pack download', async () => {
    const { FALLBACK_MODELS } = await import('./defaults')
    const { ProviderEditor } = await import('./ProviderEditor')

    const mineruProvider = FALLBACK_PROVIDERS.find((p) => p.id === 'mineru_local')!
    const ggufModel = FALLBACK_MODELS.find((m) => m.entry.id === 'MinerU2.5-Pro-2605-1.2B-GGUF')!

    const rejectors: Array<(err: Error) => void> = []
    const onDownloadModel = vi.fn(
      () =>
        new Promise<boolean>((_, reject) => {
          rejectors.push(reject)
        }),
    )
    const onCancelDownload = vi.fn()

    render(
      <TooltipProvider>
        <ProviderEditor
          provider={mineruProvider}
          keyConfigured={false}
          modelDir={DEFAULT_MODEL_DIR}
          modelSource="huggingface"
          models={[ggufModel]}
          offlineLock={false}
          onModelSourceChange={vi.fn()}
          onSaveKey={vi.fn()}
          onDeleteKey={vi.fn()}
          onSaveConfig={vi.fn()}
          onDownloadModel={onDownloadModel}
          onCancelDownload={onCancelDownload}
          onTestConnection={vi.fn()}
        />
      </TooltipProvider>,
    )

    fireEvent.click(screen.getByTestId('download-model-MinerU2.5-Pro-2605-1.2B-GGUF'))
    const cancelBtn = await screen.findByTestId('cancel-model-MinerU2.5-Pro-2605-1.2B-GGUF')
    fireEvent.click(cancelBtn)

    await waitFor(() => {
      expect(onCancelDownload).toHaveBeenCalledTimes(2)
      expect(onCancelDownload).toHaveBeenCalledWith(
        'MinerU2.5-Pro-2605-1.2B-GGUF',
        'MinerU2.5-Pro-2605-1.2B-Q8_0.gguf',
      )
      expect(onCancelDownload).toHaveBeenCalledWith(
        'MinerU2.5-Pro-2605-1.2B-GGUF',
        'mmproj-MinerU2.5-Pro-2605-1.2B-Q8_0.gguf',
      )
    })

    for (const reject of rejectors) reject(new Error('canceled'))
    await waitFor(() => {
      expect(screen.getByTestId('download-model-MinerU2.5-Pro-2605-1.2B-GGUF')).toBeInTheDocument()
    })
  })

  it('validates proxy host/port strictly (accepts IPv6 literals, rejects host:port and non-integer ports)', async () => {
    const { validateProxyDraft } = await import('@/components/ProxySettingsCard')

    // Valid IPv4, domain, and IPv6 literals (bracketed & unbracketed)
    expect(validateProxyDraft('custom', '127.0.0.1', '7890')).toEqual({ error: null, parsedPort: 7890 })
    expect(validateProxyDraft('custom', 'proxy.example.com', '1080')).toEqual({ error: null, parsedPort: 1080 })
    expect(validateProxyDraft('custom', '::1', '7890')).toEqual({ error: null, parsedPort: 7890 })
    expect(validateProxyDraft('custom', '[::1]', '7890')).toEqual({ error: null, parsedPort: 7890 })
    expect(validateProxyDraft('custom', 'fe80::1', '8080')).toEqual({ error: null, parsedPort: 8080 })
    expect(validateProxyDraft('custom', '[2001:db8::1]', '8080')).toEqual({ error: null, parsedPort: 8080 })

    // Rejects host:port pasted into host box
    expect(validateProxyDraft('custom', '127.0.0.1:7890', '7890').error).toMatch(/端口/)
    expect(validateProxyDraft('custom', 'proxy.local:8080', '8080').error).toMatch(/端口/)
    expect(validateProxyDraft('custom', '[::1]:7890', '7890').error).toMatch(/端口/)

    // Rejects non-integer / trailing-garbage / out-of-range ports
    for (const badPort of ['1080abc', '7890.5', '', '0', '65536', '70000', '-1']) {
      expect(validateProxyDraft('custom', '127.0.0.1', badPort).error).not.toBeNull()
    }
  })

  it('awaits onSaveKey in ProviderEditor and only clears API Key draft when save succeeds', async () => {
    const { ProviderEditor } = await import('./ProviderEditor')
    const openai = FALLBACK_PROVIDERS.find((p) => p.id === 'openai')!
    const onSaveKey = vi
      .fn<(keyId: string, value: string) => Promise<boolean>>()
      .mockResolvedValueOnce(false)
      .mockResolvedValueOnce(true)

    render(
      <TooltipProvider>
        <ProviderEditor
          provider={openai}
          keyConfigured={false}
          modelDir={DEFAULT_MODEL_DIR}
          modelSource="huggingface"
          models={[]}
          offlineLock={false}
          onModelSourceChange={vi.fn()}
          onSaveKey={onSaveKey}
          onDeleteKey={vi.fn()}
          onSaveConfig={vi.fn()}
          onDownloadModel={vi.fn()}
          onTestConnection={vi.fn()}
        />
      </TooltipProvider>,
    )

    const input = screen.getByPlaceholderText(SERVICE_HUB_COPY.apiKeyPlaceholder) as HTMLInputElement
    const saveBtn = screen.getByRole('button', { name: SERVICE_HUB_COPY.saveKey })
    fireEvent.change(input, { target: { value: 'sk-test-12345' } })

    // Failed save preserves the draft
    fireEvent.click(saveBtn)
    await waitFor(() => {
      expect(onSaveKey).toHaveBeenCalledTimes(1)
    })
    expect(input.value).toBe('sk-test-12345')

    // Successful save clears the draft
    fireEvent.click(saveBtn)
    await waitFor(() => {
      expect(onSaveKey).toHaveBeenCalledTimes(2)
      expect(input.value).toBe('')
    })
  })

  it('renders OvisOCR 3.0 zero-friction card without API key clutter, shows OvisOCR3-GGUF download/Finder controls, and lights up ready dot when installed', async () => {
    const { FALLBACK_PRESETS, FALLBACK_MODELS } = await import('./defaults')
    const { ipc, isOvisOcrModelId } = await import('@/lib/ipc')

    expect(isOvisOcrModelId('OvisOCR3-Q4_K_M')).toBe(true)
    expect(isOvisOcrModelId('OvisOCR3-GGUF')).toBe(true)
    expect(isOvisOcrModelId('ovisocr3-q4')).toBe(true)
    expect(isOvisOcrModelId('MinerU-4.5-standard')).toBe(false)

    ;(window as unknown as Record<string, unknown>).__TAURI_INTERNALS__ = { mock: true }
    const installedOvisCatalog = FALLBACK_MODELS.map((m) =>
      m.entry.id === 'OvisOCR3-GGUF' ? { ...m, installed: true } : m,
    )

    const spyGetSettings = vi
      .spyOn(ipc, 'getSettings')
      .mockResolvedValue(createDefaultAppSettings('hybrid_fast'))
    const spyGetPresets = vi
      .spyOn(ipc, 'getPresets')
      .mockResolvedValue(structuredClone(FALLBACK_PRESETS))
    const spyListProviders = vi
      .spyOn(ipc, 'listProviders')
      .mockResolvedValue(structuredClone(FALLBACK_PROVIDERS))
    const spyListModels = vi
      .spyOn(ipc, 'listModelCatalog')
      .mockResolvedValueOnce(structuredClone(FALLBACK_MODELS))
      .mockResolvedValue(installedOvisCatalog)
    const spyGetMemory = vi.spyOn(ipc, 'getMemoryBudget').mockResolvedValue({
      device_profile: 'M1 Pro 16GB',
      total_unified_memory_mb: 16384,
      app_safe_limit_mb: 8704,
      naive_sum_mb: 1670,
      peak_active_mb: 1670,
      resident_mb: 0,
      active_local_providers: ['ovis_ocr3', 'omlx', 'mdx_local'],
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
      .mockResolvedValue('/Users/test/Library/Application Support/com.folio-mac.app/models/OvisOCR3-GGUF')
    const spyTestConn = vi
      .spyOn(ipc, 'testProviderConnection')
      .mockResolvedValue(['OvisOCR3-Q4_K_M'])

    try {
      // Uninstalled state: shows one-click download button (703 MB), no API Key / custom gateway clutter
      const firstRender = render(
        <TooltipProvider>
          <ServiceHub
            offlineLock={false}
            initialTab="providers"
            initialProviderId="ovis_ocr3"
            onOfflineLockChange={vi.fn()}
            onActiveCloudCountChange={vi.fn()}
          />
        </TooltipProvider>,
      )

      await waitFor(() => {
        expect(screen.getByTestId('provider-editor-ovis_ocr3')).toBeInTheDocument()
      })
      expect(screen.getByTestId('local-vlm-ocr-summary')).toBeInTheDocument()
      expect(screen.getByTestId('no-api-key-badge')).toHaveTextContent(
        SERVICE_HUB_COPY.noApiKeyRequired,
      )
      expect(screen.queryByPlaceholderText(SERVICE_HUB_COPY.apiKeyPlaceholder)).not.toBeInTheDocument()
      expect(screen.queryByTestId('custom-gateway-config')).not.toBeInTheDocument()
      expect(screen.getByTestId('readonly-model-dir')).toHaveTextContent(DEFAULT_MODEL_DIR)
      expect(screen.getByTestId('model-card-OvisOCR3-GGUF')).toBeInTheDocument()
      expect(screen.getByTestId('download-model-OvisOCR3-GGUF')).toHaveTextContent(
        SERVICE_HUB_COPY.downloadOvisOcr3,
      )
      expect(screen.queryByTestId('reveal-model-OvisOCR3-GGUF')).not.toBeInTheDocument()
      expect(screen.getByTestId('test-connection-btn')).toHaveTextContent(
        SERVICE_HUB_COPY.checkLocalVlmReady,
      )

      // Readiness check succeeds cleanly via testProviderConnection
      fireEvent.click(screen.getByTestId('test-connection-btn'))
      await waitFor(() => {
        expect(spyTestConn).toHaveBeenCalledWith('ovis_ocr3', 'http://127.0.0.1:18090/v1')
        expect(screen.getByTestId('connection-test-result')).toHaveTextContent(/OvisOCR3-Q4_K_M/)
      })

      firstRender.unmount()

      // Installed state: green status dot in sidebar + Reveal in Finder control
      render(
        <TooltipProvider>
          <ServiceHub
            offlineLock={false}
            initialTab="providers"
            initialProviderId="ovis_ocr3"
            onOfflineLockChange={vi.fn()}
            onActiveCloudCountChange={vi.fn()}
          />
        </TooltipProvider>,
      )

      const revealBtn = await screen.findByTestId('reveal-model-OvisOCR3-GGUF')
      const ovisTab = screen.getByTestId('provider-tab-ovis_ocr3')
      expect(ovisTab.querySelector('.bg-status-ok')).not.toBeNull()

      fireEvent.click(revealBtn)
      await waitFor(() => {
        expect(spyReveal).toHaveBeenCalledWith('OvisOCR3-GGUF')
      })
    } finally {
      delete (window as unknown as Record<string, unknown>).__TAURI_INTERNALS__
      spyGetSettings.mockRestore()
      spyGetPresets.mockRestore()
      spyListProviders.mockRestore()
      spyListModels.mockRestore()
      spyGetMemory.mockRestore()
      spySecrets.mockRestore()
      spyHealth.mockRestore()
      spyReveal.mockRestore()
      spyTestConn.mockRestore()
    }
  })

  it('uses ModelCombobox without native <datalist> in Tab 2 capability routing and syncs MinerU model <-> parse tier bidirectionally', async () => {
    const { FALLBACK_PRESETS, FALLBACK_MODELS } = await import('./defaults')
    const { ipc } = await import('@/lib/ipc')

    let persistedSettings: AppSettings = createDefaultAppSettings('hybrid_fast')
    ;(window as unknown as Record<string, unknown>).__TAURI_INTERNALS__ = { mock: true }

    const spyGetSettings = vi.spyOn(ipc, 'getSettings').mockImplementation(async () =>
      structuredClone(persistedSettings),
    )
    const spySaveSettings = vi.spyOn(ipc, 'saveSettings').mockImplementation(async (next) => {
      persistedSettings = structuredClone(next)
      return structuredClone(persistedSettings)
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
    const spySecrets = vi.spyOn(ipc, 'getSecretStatus').mockResolvedValue([])
    const spyHealth = vi.spyOn(ipc, 'checkMineruHealth').mockResolvedValue({
      reachable: false,
      status: 'stopped',
      endpoint: 'http://127.0.0.1:8000/v1',
    })

    try {
      const { container } = render(<Harness />)
      await waitFor(() => {
        expect(spyGetSettings).toHaveBeenCalledTimes(1)
      })

      fireEvent.click(screen.getByTestId('settings-tab-routing'))
      // Native <datalist> MUST be completely removed in favor of ModelCombobox
      expect(container.querySelectorAll('datalist')).toHaveLength(0)

      // Open MinerU OCR ModelCombobox (fixed options: allowCustom=false) and select MinerU-4.5-basic
      const ocrModelTrigger = screen.getByTestId('route-model-trigger-ocr')
      fireEvent.click(ocrModelTrigger)
      const basicOption = await screen.findByRole('option', { name: 'MinerU-4.5-basic' })
      fireEvent.click(basicOption)

      await waitFor(() => {
        expect(persistedSettings.service_hub.default_parse_tier).toBe('basic')
        expect(
          persistedSettings.service_hub.routes.find((r) => r.capability === 'ocr')?.model_id,
        ).toBe('MinerU-4.5-basic')
      })

      // Switch to Tab 4 -> active engine config reflects basic tier and changing to advanced syncs back to MinerU-4.5-advanced
      fireEvent.click(screen.getByTestId('settings-tab-typography'))
      const tierTrigger = screen.getByTestId('default-parse-tier-select')
      expect(tierTrigger).toHaveTextContent('本地小模型（basic）')
      fireEvent.click(tierTrigger)
      clickSelectOption(await screen.findByRole('option', { name: '全量视觉（advanced）' }))

      await waitFor(() => {
        expect(persistedSettings.service_hub.default_parse_tier).toBe('advanced')
        expect(
          persistedSettings.service_hub.routes.find((r) => r.capability === 'ocr')?.model_id,
        ).toBe('MinerU-4.5-advanced')
      })
    } finally {
      delete (window as unknown as Record<string, unknown>).__TAURI_INTERNALS__
      spyGetSettings.mockRestore()
      spySaveSettings.mockRestore()
      spyGetPresets.mockRestore()
      spyListProviders.mockRestore()
      spyListModels.mockRestore()
      spyGetMemory.mockRestore()
      spySecrets.mockRestore()
      spyHealth.mockRestore()
    }
  })

  it('dynamically adapts Tab 1 overview & Tab 4 parse engine settings across mineru_local, ovis_ocr3, textin, and paddleocr_vl', async () => {
    const { FALLBACK_PRESETS, FALLBACK_MODELS } = await import('./defaults')
    const { ipc } = await import('@/lib/ipc')

    let persistedSettings: AppSettings = createDefaultAppSettings('hybrid_fast')
    persistedSettings.service_hub.default_parse_tier = 'advanced'
    ;(window as unknown as Record<string, unknown>).__TAURI_INTERNALS__ = { mock: true }

    const spyGetSettings = vi.spyOn(ipc, 'getSettings').mockImplementation(async () =>
      structuredClone(persistedSettings),
    )
    const spySaveSettings = vi.spyOn(ipc, 'saveSettings').mockImplementation(async (next) => {
      persistedSettings = structuredClone(next)
      return structuredClone(persistedSettings)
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

    try {
      render(<Harness />)
      await waitFor(() => {
        expect(spyGetSettings).toHaveBeenCalledTimes(1)
      })

      // 1. MinerU local: Tab 4 shows 4 tiers, parse mode, and image analysis switch
      fireEvent.click(screen.getByTestId('settings-tab-typography'))
      expect(screen.getByTestId('active-ocr-engine-badge')).toHaveTextContent('MinerU 4.5.6（本地 ONNX）')
      expect(screen.getByTestId('default-parse-tier-select')).toBeInTheDocument()
      expect(screen.getByTestId('default-parse-mode-select')).toBeInTheDocument()
      expect(screen.getByRole('switch', { name: '图表语义分析' })).toBeInTheDocument()
      expect(screen.queryByTestId('engine-dpi-select')).not.toBeInTheDocument()

      // 2. Switch OCR route to ovis_ocr3 -> advanced normalizes to standard; Tab 4 shows only 2 OvisOCR tiers and hides parse mode & image analysis
      fireEvent.click(screen.getByTestId('settings-tab-routing'))
      fireEvent.click(screen.getByLabelText('OCR / 文档解析供应商'))
      clickSelectOption(await screen.findByRole('option', { name: 'OvisOCR 3.0（本地 Metal）' }))
      await waitFor(() => {
        expect(persistedSettings.service_hub.default_parse_tier).toBe('standard')
      })

      // Tab 1 now renders OvisOCR 3.0 status card (NOT MinerU hero)
      fireEvent.click(screen.getByTestId('settings-tab-overview'))
      expect(screen.getByTestId('ovis-status-badge')).toBeInTheDocument()
      expect(screen.queryByTestId('mineru-status-badge')).not.toBeInTheDocument()

      // Tab 4 shows OvisOCR 3.0 with 2 tiers only
      fireEvent.click(screen.getByTestId('settings-tab-typography'))
      expect(screen.getByTestId('active-ocr-engine-badge')).toHaveTextContent('OvisOCR 3.0（本地 Metal）')
      expect(screen.queryByTestId('default-parse-mode-select')).not.toBeInTheDocument()
      expect(screen.queryByRole('switch', { name: '图表语义分析' })).not.toBeInTheDocument()
      fireEvent.click(screen.getByTestId('default-parse-tier-select'))
      const ovisOptions = screen.getAllByRole('option').map((el) => el.textContent)
      expect(ovisOptions).toEqual(['快速 · Markdown 对齐', '标准 · 结构化识别'])
      clickSelectOption(screen.getByRole('option', { name: '快速 · Markdown 对齐' }))
      await waitFor(() => {
        expect(persistedSettings.service_hub.default_parse_tier).toBe('basic')
      })

      // 3. Switch OCR route to cloud -> TextIn: hides parse tier & image analysis, shows parse mode + allowed DPI (72/144/216)
      fireEvent.click(screen.getByTestId('settings-tab-routing'))
      fireEvent.click(screen.getByLabelText('OCR / 文档解析运行位置'))
      clickSelectOption(await screen.findByRole('option', { name: '云端' }))
      fireEvent.click(screen.getByLabelText('OCR / 文档解析供应商'))
      clickSelectOption(await screen.findByRole('option', { name: '合合 TextIn xParse' }))
      await waitFor(() => {
        expect(
          persistedSettings.service_hub.routes.find((r) => r.capability === 'ocr')?.provider_id,
        ).toBe('textin')
      })

      fireEvent.click(screen.getByTestId('settings-tab-typography'))
      expect(screen.getByTestId('active-ocr-engine-badge')).toHaveTextContent('合合 TextIn xParse')
      expect(screen.queryByTestId('default-parse-tier-select')).not.toBeInTheDocument()
      expect(screen.getByTestId('default-parse-mode-select')).toBeInTheDocument()
      expect(screen.getByTestId('engine-dpi-select')).toHaveTextContent('144 DPI')
      expect(screen.queryByRole('switch', { name: '图表语义分析' })).not.toBeInTheDocument()

      // 4. Switch OCR route to PaddleOCR-VL 1.8: renders crisp no-extra-knobs summary while keeping global guardrails
      fireEvent.click(screen.getByTestId('settings-tab-routing'))
      fireEvent.click(screen.getByLabelText('OCR / 文档解析供应商'))
      clickSelectOption(await screen.findByRole('option', { name: 'PaddleOCR-VL 1.8' }))
      await waitFor(() => {
        expect(
          persistedSettings.service_hub.routes.find((r) => r.capability === 'ocr')?.provider_id,
        ).toBe('paddleocr_vl')
      })

      fireEvent.click(screen.getByTestId('settings-tab-typography'))
      expect(screen.getByTestId('active-ocr-engine-badge')).toHaveTextContent('PaddleOCR-VL 1.8')
      expect(screen.getByTestId('active-ocr-engine-no-knobs')).toBeInTheDocument()
      expect(screen.getByTestId('global-guardrails-config')).toBeInTheDocument()
      expect(screen.getByTestId('translation-target-lang-select')).toBeInTheDocument()
      expect(screen.getByRole('switch', { name: '引用编号硬校验' })).toBeInTheDocument()
      expect(screen.getByRole('switch', { name: '翻译 LaTeX 公式保护' })).toBeInTheDocument()
    } finally {
      delete (window as unknown as Record<string, unknown>).__TAURI_INTERNALS__
      spyGetSettings.mockRestore()
      spySaveSettings.mockRestore()
      spyGetPresets.mockRestore()
      spyListProviders.mockRestore()
      spyListModels.mockRestore()
      spyGetMemory.mockRestore()
      spySecrets.mockRestore()
      spyHealth.mockRestore()
    }
  })

  it('supports model delete with confirmation, force re-download (3-arg), normal download (2-arg), unsupported InfoHint, and mlx_lm empty state', async () => {
    const { FALLBACK_PRESETS, FALLBACK_MODELS } = await import('./defaults')
    const { ipc } = await import('@/lib/ipc')

    // Verify fixed provider_ids assignments
    expect(
      filterModelsForProvider('mineru_local', FALLBACK_MODELS).map((m) => m.entry.id),
    ).toEqual([
      'MinerU-4.5_models_torch',
      'MinerU-4.5_models_onnx',
      'MinerU2.5-Pro-2605-1.2B-GGUF',
    ])
    expect(filterModelsForProvider('mlx_lm', FALLBACK_MODELS)).toHaveLength(0)
    expect(
      filterModelsForProvider('llama_cpp', FALLBACK_MODELS).some(
        (m) => m.entry.id === 'MinerU2.5-Pro-2605-1.2B-GGUF',
      ),
    ).toBe(false)

    ;(window as unknown as Record<string, unknown>).__TAURI_INTERNALS__ = { mock: true }
    let catalogState = FALLBACK_MODELS.map((m) =>
      m.entry.id === 'OvisOCR3-GGUF'
        ? { ...m, installed: true, deletable: true, installed_size_bytes: 736_644_000 }
        : m,
    )

    const spyGetSettings = vi
      .spyOn(ipc, 'getSettings')
      .mockResolvedValue(createDefaultAppSettings('hybrid_fast'))
    const spyGetPresets = vi
      .spyOn(ipc, 'getPresets')
      .mockResolvedValue(structuredClone(FALLBACK_PRESETS))
    const spyListProviders = vi
      .spyOn(ipc, 'listProviders')
      .mockResolvedValue(structuredClone(FALLBACK_PROVIDERS))
    const spyListModels = vi.spyOn(ipc, 'listModelCatalog').mockImplementation(async () =>
      structuredClone(catalogState),
    )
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
    const spyDownload = vi.spyOn(ipc, 'downloadModel').mockResolvedValue({
      target_path: '/tmp/model.gguf',
      bytes_written: 1234,
      sha256: 'abc',
    })
    const spyDelete = vi.spyOn(ipc, 'deleteModel').mockImplementation(async (modelId) => {
      catalogState = catalogState.map((m) =>
        m.entry.id === modelId
          ? { ...m, installed: false, deletable: false, installed_size_bytes: null }
          : m,
      )
      return {
        model_id: modelId,
        removed_paths: [`/models/${modelId}`],
        freed_bytes: 736_644_000,
        external_copy_present: false,
      }
    })
    const onModelsChanged = vi.fn()

    try {
      render(
        <TooltipProvider>
          <ServiceHub
            offlineLock={false}
            initialTab="providers"
            initialProviderId="ovis_ocr3"
            onOfflineLockChange={vi.fn()}
            onActiveCloudCountChange={vi.fn()}
            onModelsChanged={onModelsChanged}
          />
        </TooltipProvider>,
      )

      // 1. Installed OvisOCR 3.0 -> re-download calls 3-arg downloadModel(..., true)
      const redownloadBtn = await screen.findByTestId('redownload-model-OvisOCR3-GGUF')
      fireEvent.click(redownloadBtn)
      await waitFor(() => {
        expect(spyDownload).toHaveBeenCalledWith('OvisOCR3-GGUF', 'OvisOCR3.Q4_K_M.gguf', true)
        expect(spyDownload).toHaveBeenCalledWith('OvisOCR3-GGUF', 'OvisOCR3.mmproj-bf16.gguf', true)
      })
      spyDownload.mockClear()

      // 2. Delete OvisOCR 3.0 -> opens ConfirmDialog -> confirms -> calls deleteModel & refreshes catalog
      fireEvent.click(screen.getByTestId('delete-model-OvisOCR3-GGUF'))
      const confirmBtn = await screen.findByRole('button', {
        name: SERVICE_HUB_COPY.deleteModelConfirmAction,
      })
      fireEvent.click(confirmBtn)
      await waitFor(() => {
        expect(spyDelete).toHaveBeenCalledWith('OvisOCR3-GGUF')
        expect(onModelsChanged).toHaveBeenCalled()
        expect(screen.getByTestId('download-model-OvisOCR3-GGUF')).toBeInTheDocument()
      })

      // 3. Normal download on uninstalled model MUST keep 2-arg call (no 3rd arg)
      fireEvent.click(screen.getByTestId('download-model-OvisOCR3-GGUF'))
      await waitFor(() => {
        expect(spyDownload).toHaveBeenCalledWith('OvisOCR3-GGUF', 'OvisOCR3.Q4_K_M.gguf')
        expect(spyDownload).toHaveBeenCalledWith('OvisOCR3-GGUF', 'OvisOCR3.mmproj-bf16.gguf')
      })

      // 4. llama_cpp shows Hy-MT3 downloadable with external-runtime InfoHint & GLM-OCR unsupported InfoHint
      fireEvent.click(screen.getByTestId('provider-tab-llama_cpp'))
      expect(screen.getByTestId('download-model-tencent/Hy-MT3-1.8B-GGUF')).toBeInTheDocument()
      expect(screen.getByTestId('model-external-hint-tencent/Hy-MT3-1.8B-GGUF')).toBeInTheDocument()
      expect(screen.getByTestId('model-unsupported-hint-ggml-org/GLM-OCR-GGUF')).toBeInTheDocument()
      expect(
        screen.queryByTestId('download-model-ggml-org/GLM-OCR-GGUF'),
      ).not.toBeInTheDocument()

      // 5. mlx_lm shows clean empty state with InfoHint (no GGUF misassignment)
      fireEvent.click(screen.getByTestId('provider-tab-mlx_lm'))
      expect(screen.getByTestId('mlx-lm-empty-models')).toBeInTheDocument()
      expect(screen.getByTestId('mlx-lm-empty-hint')).toBeInTheDocument()
    } finally {
      delete (window as unknown as Record<string, unknown>).__TAURI_INTERNALS__
      spyGetSettings.mockRestore()
      spyGetPresets.mockRestore()
      spyListProviders.mockRestore()
      spyListModels.mockRestore()
      spyGetMemory.mockRestore()
      spySecrets.mockRestore()
      spyHealth.mockRestore()
      spyDownload.mockRestore()
      spyDelete.mockRestore()
    }
  })

  it('enforces Tab 2 target option parity with QuickRoutingPopover, offlineLock hints, and disabled OCR state in Tab 1 & Tab 4', async () => {
    render(
      <TooltipProvider>
        <ServiceHub
          offlineLock={true}
          initialTab="routing"
          onOfflineLockChange={vi.fn()}
          onActiveCloudCountChange={vi.fn()}
        />
      </TooltipProvider>,
    )

    // Offline lock renders InfoHint next to cloud-capable rows (e.g. ocr) and not next to dictionary (local-only)
    expect(screen.getByTestId('route-offline-hint-ocr')).toBeInTheDocument()
    expect(screen.queryByTestId('route-offline-hint-dictionary')).not.toBeInTheDocument()

    // OCR target selector: offers local, disabled cloud, disabled; MUST NOT offer follow_chat
    fireEvent.click(screen.getByLabelText('OCR / 文档解析运行位置'))
    const ocrTargetOpts = screen.getAllByRole('option')
    expect(ocrTargetOpts.map((el) => el.textContent)).toEqual(['本地', '云端', SERVICE_HUB_COPY.disabled])
    expect(screen.getByRole('option', { name: '云端' })).toHaveAttribute('aria-disabled', 'true')
    expect(screen.queryByRole('option', { name: SERVICE_HUB_COPY.followChat })).not.toBeInTheDocument()

    // Switch OCR route to disabled
    clickSelectOption(screen.getByRole('option', { name: SERVICE_HUB_COPY.disabled }))

    // Dictionary target selector: local + disabled ONLY (no cloud, no follow_chat)
    fireEvent.click(screen.getByLabelText('快速查词运行位置'))
    expect(screen.getAllByRole('option').map((el) => el.textContent)).toEqual([
      '本地',
      SERVICE_HUB_COPY.disabled,
    ])
    fireEvent.keyDown(document.activeElement ?? document.body, { key: 'Escape' })

    // Tab 1 shows disabled OCR engine card (NOT MinerU local service)
    fireEvent.click(screen.getByTestId('settings-tab-overview'))
    expect(screen.getByTestId('ocr-disabled-badge')).toHaveTextContent(SERVICE_HUB_COPY.disabled)
    expect(screen.getByTestId('overview-enable-ocr-btn')).toBeInTheDocument()
    expect(screen.queryByTestId('mineru-status-badge')).not.toBeInTheDocument()

    // Tab 4 shows disabled OCR engine card with NO MinerU tier/mode/image-analysis controls
    fireEvent.click(screen.getByTestId('settings-tab-typography'))
    expect(screen.getByTestId('active-ocr-engine-badge')).toHaveTextContent(
      SERVICE_HUB_COPY.disabled,
    )
    expect(screen.getByTestId('active-ocr-engine-disabled')).toBeInTheDocument()
    expect(screen.queryByTestId('default-parse-tier-select')).not.toBeInTheDocument()
    expect(screen.queryByTestId('default-parse-mode-select')).not.toBeInTheDocument()
    expect(screen.queryByRole('switch', { name: '图表语义分析' })).not.toBeInTheDocument()
  })

  it('shows validation reason tooltip on disabled Test/Fetch/Save buttons when custom_local has invalid JSON or headers', async () => {
    const { ProviderEditor } = await import('./ProviderEditor')
    const customLocal = FALLBACK_PROVIDERS.find((p) => p.id === 'custom_local')!

    render(
      <TooltipProvider delay={0} closeDelay={0}>
        <ProviderEditor
          provider={customLocal}
          keyConfigured={false}
          modelDir={DEFAULT_MODEL_DIR}
          modelSource="huggingface"
          models={[]}
          offlineLock={false}
          onModelSourceChange={vi.fn()}
          onSaveKey={vi.fn()}
          onDeleteKey={vi.fn()}
          onSaveConfig={vi.fn()}
          onDownloadModel={vi.fn()}
          onTestConnection={vi.fn()}
        />
      </TooltipProvider>,
    )

    fireEvent.change(screen.getByTestId('custom-extra-body-input'), {
      target: { value: '[1, 2, 3]' },
    })

    const expectedReason = '额外请求体必须是 JSON 对象（例如 {"top_p": 0.9}）。'
    const testBtn = screen.getByTestId('test-connection-btn')
    const fetchBtn = screen.getByTestId('custom-gateway-fetch-models')
    const saveBtn = screen.getByRole('button', { name: SERVICE_HUB_COPY.saveConfig })

    expect(testBtn).toBeDisabled()
    expect(fetchBtn).toBeDisabled()
    expect(saveBtn).toBeDisabled()

    // Hovering each disabled button's tooltip trigger reveals the exact validation reason
    for (const btn of [testBtn, fetchBtn, saveBtn]) {
      const trigger = btn.parentElement!
      fireEvent.pointerEnter(trigger, { pointerType: 'mouse' })
      fireEvent.mouseEnter(trigger)
      fireEvent.mouseMove(trigger, { clientX: 10, clientY: 10 })
      await waitFor(() => {
        // At least 2 occurrences: the inline alert + the active tooltip popup
        expect(screen.getAllByText(expectedReason).length).toBeGreaterThanOrEqual(2)
      })
      fireEvent.pointerLeave(trigger, { pointerType: 'mouse' })
      fireEvent.mouseLeave(trigger)
    }
  })
})

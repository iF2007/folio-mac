import { act, fireEvent, render, screen, waitFor, within } from '@testing-library/react'
import { useState } from 'react'
import { describe, expect, it, vi } from 'vitest'
import { TooltipProvider } from '@/components/ui/tooltip'
import { MODEL_SOURCE_META, SERVICE_HUB_COPY } from '@/lib/copy'
import { BANNED_COPY_WORDS, EXCLUDED_SCOPE_TERMS } from '@/test/copyPolicies'
import { PROXY_PASSWORD_SECRET_ID, type AppSettings, type MemoryBudgetReport, type MinerUHealthStatus } from '@/lib/ipc'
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
  return (
    <TooltipProvider>
      <span data-testid="harness-lock">{offlineLock ? 'locked' : 'unlocked'}</span>
      <ServiceHub
        offlineLock={offlineLock}
        onOfflineLockChange={setOfflineLock}
      />
    </TooltipProvider>
  )
}

describe('Unified ServiceHub (5-tab Progressive Disclosure)', () => {
  it('syncs curated 28 provider presets (6 CN incl. Tencent, 6 US excl. Fireworks/Together, sorted A→Z) and aligns model bindings per runtime', async () => {
    const { FALLBACK_MODELS } = await import('./defaults')
    expect(FALLBACK_PROVIDERS).toHaveLength(28)
    expect(FALLBACK_PROVIDERS.filter((p) => p.kind === 'local')).toHaveLength(9)
    expect(FALLBACK_PROVIDERS.some((p) => p.id === 'custom_local')).toBe(true)

    // Curated 6 CN LLM providers sorted A→Z (with Tencent, without MiniMax/SiliconFlow)
    const dedicatedOcrIds = new Set([
      'azure_doc_intel',
      'llamaparse',
      'mineru_cloud',
      'paddleocr_vl',
      'reducto',
      'textin',
    ])
    const cnLlm = FALLBACK_PROVIDERS.filter(
      (p) => p.kind === 'cloud' && p.region === 'cn' && !dedicatedOcrIds.has(p.id),
    )
    expect(cnLlm.map((p) => p.id)).toEqual([
      'dashscope',
      'deepseek',
      'moonshot',
      'tencent',
      'volc_ark',
      'zhipu_glm',
    ])
    expect(cnLlm.map((p) => p.name)).toEqual([
      'Alibaba DashScope（阿里云百炼 / Qwen）',
      'DeepSeek',
      'Moonshot Kimi',
      'Tencent Hunyuan（腾讯混元）',
      'Volcengine Ark（火山引擎豆包）',
      'Zhipu GLM（智谱 Z.ai）',
    ])

    // Curated 6 US LLM providers sorted A→Z (Fireworks & Together strictly removed)
    const usLlm = FALLBACK_PROVIDERS.filter(
      (p) =>
        p.kind === 'cloud' &&
        p.region === 'us' &&
        !dedicatedOcrIds.has(p.id) &&
        p.id !== 'google_translate',
    )
    expect(usLlm.map((p) => p.id)).toEqual([
      'anthropic',
      'gemini',
      'mistral',
      'openai',
      'openrouter',
      'xai',
    ])
    expect(FALLBACK_PROVIDERS.some((p) => p.id === 'fireworks')).toBe(false)
    expect(FALLBACK_PROVIDERS.some((p) => p.id === 'together')).toBe(false)
    expect(FALLBACK_PROVIDERS.some((p) => p.id === 'minimax')).toBe(false)
    expect(FALLBACK_PROVIDERS.some((p) => p.id === 'siliconflow')).toBe(false)

    // Dedicated OCR (6) sorted A→Z
    const dedicatedOcr = FALLBACK_PROVIDERS.filter((p) => dedicatedOcrIds.has(p.id))
    expect(dedicatedOcr.map((p) => p.name)).toEqual([
      'Azure Document Intelligence v4',
      'LlamaParse v2',
      'MinerU Cloud（/api/v4）',
      'PaddleOCR-VL 1.8',
      'Reducto Parse',
      'TextIn xParse（合合）',
    ])

    const ovisOcr3 = FALLBACK_PROVIDERS.find((p) => p.id === 'ovis_ocr3')
    expect(ovisOcr3).toBeDefined()
    expect(ovisOcr3?.name).toBe('OvisOCR 3.0（本地 Metal）')
    expect(ovisOcr3?.protocol).toBe('local_vlm_ocr')
    expect(ovisOcr3?.base_url).toBe('http://127.0.0.1:47140/v1')
    expect(ovisOcr3?.requires_api_key).toBe(false)
    expect(ovisOcr3?.secret_key_id).toBeNull()
    expect(ovisOcr3?.estimated_memory_mb).toBe(1260)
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

    // Strict model <-> runtime alignment (embeddinggemma-2 on omlx only, Qwen3-Reranker on llama_cpp only)
    expect(filterModelsForProvider('omlx', FALLBACK_MODELS).map((m) => m.entry.id)).toEqual([
      'google/embeddinggemma-2',
      'Qwen/Qwen3-Embedding-0.6B',
    ])
    expect(filterModelsForProvider('llama_cpp', FALLBACK_MODELS).map((m) => m.entry.id)).toEqual([
      'Qwen/Qwen3-Reranker-0.6B',
      'tencent/Hy-MT3-1.8B-GGUF',
      'ggml-org/GLM-OCR-GGUF',
    ])
    expect(filterModelsForProvider('mdx_local', FALLBACK_MODELS)).toHaveLength(0)
    expect(filterModelsForProvider('ollama', FALLBACK_MODELS)).toHaveLength(0)
    expect(filterModelsForProvider('mineru_local', FALLBACK_MODELS).length).toBeGreaterThan(0)
    expect(filterModelsForProvider('ovis_ocr3', FALLBACK_MODELS).map((m) => m.entry.id)).toEqual([
      'OvisOCR3-GGUF',
    ])
  })

  it('orders download sources and labels local-only files separately from the offline preset', () => {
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
      '仅本地文件',
    ])

    render(<Harness />)
    const group = screen.getByRole('group', { name: SERVICE_HUB_COPY.modelSourceTitle })
    const buttons = Array.from(group.querySelectorAll('button')).map((b) => b.textContent)
    expect(buttons).toEqual(['Hugging Face', 'hf-mirror', 'ModelScope', '仅本地文件'])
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
    expect(screen.getByTestId('preset-local_offline')).toHaveTextContent('断网锁定')
    expect(screen.getByTestId('preset-hybrid_fast')).toHaveTextContent('允许联网')
    expect(screen.getByTestId('preset-cloud_lite')).toHaveTextContent('云端主力')

    expect(screen.getByTestId('harness-lock')).toHaveTextContent('unlocked')
    expect(screen.getByRole('switch', { name: '切换离线锁' })).toHaveAttribute('aria-checked', 'false')
    const memoryValue = screen.getByTestId('memory-budget-value')
    expect(memoryValue.closest('details')).toHaveAttribute('open')
    expect(memoryValue).toBeVisible()
    expect(screen.getByTestId('memory-safe-limit-marker')).toBeInTheDocument()
    expect(screen.getByTestId('memory-refresh-now')).toBeInTheDocument()
    expect(screen.getByTestId('memory-auto-refresh-toggle')).toHaveAttribute('aria-pressed', 'true')
    expect(screen.getByTestId('memory-refresh-interval')).toHaveTextContent('2s')
    fireEvent.click(screen.getByTestId('memory-auto-refresh-toggle'))
    expect(screen.getByTestId('memory-auto-refresh-toggle')).toHaveAttribute('aria-pressed', 'false')
    expect(window.localStorage.getItem('folio-memory-poll-enabled')).toBe('false')
    expect(screen.getByTestId('memory-refresh-interval')).toBeDisabled()
    fireEvent.click(screen.getByTestId('memory-auto-refresh-toggle'))
    expect(window.localStorage.getItem('folio-memory-poll-enabled')).toBe('true')
    expect(screen.getByRole('progressbar', { name: '预估内存峰值' })).toHaveAttribute('aria-valuemax', '16384')
    // Default hybrid_fast uses MinerU (3,900 MB) + omlx (256) + mdx (24) = 4.1 GB
    expect(screen.getByTestId('memory-budget-value')).toHaveTextContent('4.1 / 16.0 GB')

    fireEvent.click(screen.getByTestId('preset-local_offline'))
    await waitFor(() => {
      expect(screen.getByTestId('harness-lock')).toHaveTextContent('locked')
      expect(screen.getByRole('switch', { name: '切换离线锁' })).toHaveAttribute('aria-checked', 'true')
      expect(screen.getByTestId('memory-budget-value')).toHaveTextContent('5.9 / 16.0 GB')
    })

    fireEvent.click(screen.getByTestId('preset-cloud_lite'))
    await waitFor(() => {
      expect(screen.getByTestId('harness-lock')).toHaveTextContent('unlocked')
      expect(screen.getByTestId('memory-budget-value')).toHaveTextContent('0.0 / 16.0 GB')
    })
    fireEvent.click(screen.getByTestId('settings-tab-routing'))
    expect(screen.getByLabelText('OCR / 文档解析运行位置')).toHaveTextContent('云端')
  })

  it('renders the 7 implemented routing rows (excluding config-only postprocess) with editable model inputs', () => {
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
    ]) {
      expect(screen.getByTestId(`route-row-${cap}`), `missing row ${cap}`).toBeInTheDocument()
    }
    expect(screen.queryByTestId('route-row-postprocess')).not.toBeInTheDocument()
    expect(screen.getByLabelText('OCR / 文档解析模型')).toBeInTheDocument()
  })

  it('orders tabs with 引擎与供应商 LEFT of 模型分配 and renders zero content below ProxySettingsCard in overview', () => {
    render(<Harness />)

    // Tab order: overview -> providers -> routing -> typography -> advanced
    const tabList = screen.getByRole('tablist', { name: '设置分类' })
    const tabLabels = Array.from(tabList.querySelectorAll('[role="tab"]')).map((el) => el.textContent)
    expect(tabLabels).toEqual([
      '预设与概览',
      '引擎与供应商',
      '模型分配',
      '阅读与排版',
      '高级与工具',
    ])

    // Nothing rendered below ProxySettingsCard in overview tab
    const proxyCard = screen.getByTestId('proxy-settings-card')
    expect(proxyCard.nextElementSibling).toBeNull()
    expect(screen.queryByTestId('overview-ocr-engine-card')).not.toBeInTheDocument()
  })

  it('groups providers by purpose, keeps a read-only model directory, and shows only relevant controls', () => {
    render(<Harness />)
    fireEvent.click(screen.getByTestId('settings-tab-providers'))

    // Purpose filter bar exists and defaults to 'all'
    expect(screen.getByTestId('purpose-filter-bar')).toBeInTheDocument()
    expect(screen.getByTestId('purpose-filter-all')).toHaveAttribute('aria-pressed', 'true')

    // Local engines are NEVER in one flat wall; grouped by primary purpose with zero duplicates
    expect(screen.queryByTestId('provider-group-local')).not.toBeInTheDocument()
    for (const groupId of ['local_ocr', 'local_llm', 'local_dictionary', 'cn', 'us', 'ocr']) {
      const container = screen.getByTestId(`provider-group-items-${groupId}`)
      expect(container.className).toContain('ml-2.5')
      expect(container.className).toContain('pl-2.5')
    }

    // Every provider appears at most ONCE in the sidebar (single entity + multi-tag)
    const providerTabs = screen
      .getByRole('tablist', { name: SERVICE_HUB_COPY.poolTitle })
      .querySelectorAll('[role="tab"]')
    const tabIds = Array.from(providerTabs).map((el) => el.getAttribute('data-testid'))
    expect(new Set(tabIds).size).toBe(tabIds.length)
    expect(tabIds).toHaveLength(28)

    // Filtering by 向量与重排 narrows cleanly to semantic-capable engines/providers only
    fireEvent.click(screen.getByTestId('purpose-filter-semantic'))
    expect(screen.getByTestId('provider-tab-omlx')).toBeInTheDocument()
    expect(screen.getByTestId('provider-tab-llama_cpp')).toBeInTheDocument()
    expect(screen.getByTestId('provider-tab-dashscope')).toBeInTheDocument()
    expect(screen.getByTestId('provider-tab-tencent')).toBeInTheDocument()
    expect(screen.getByTestId('provider-tab-openai')).toBeInTheDocument()
    expect(screen.queryByTestId('provider-tab-mineru_local')).not.toBeInTheDocument()
    expect(screen.queryByTestId('provider-tab-deepseek')).not.toBeInTheDocument()

    // Back to all: local OCR sidebar orders MinerU 4.5.6 first, OvisOCR 3.0 second
    fireEvent.click(screen.getByTestId('purpose-filter-all'))
    const localOcrTabs = Array.from(
      screen.getByTestId('provider-group-items-local_ocr').querySelectorAll('[role="tab"]'),
    ).map((el) => el.getAttribute('data-testid'))
    expect(localOcrTabs.slice(0, 2)).toEqual(['provider-tab-mineru_local', 'provider-tab-ovis_ocr3'])

    // Default selected provider is mineru_local
    expect(screen.getByTestId('provider-editor-mineru_local')).toBeInTheDocument()
    const readOnlyDir = screen.getByTestId('readonly-model-dir')
    expect(readOnlyDir).toHaveTextContent(DEFAULT_MODEL_DIR)
    expect(readOnlyDir.tagName).toBe('CODE')
    expect(screen.getByText('模型目录')).toBeInTheDocument()
    expect(screen.getByTestId('mineru-service-controls')).toBeInTheDocument()
    expect(screen.queryByRole('textbox', { name: SERVICE_HUB_COPY.modelDirLabel })).not.toBeInTheDocument()

    // Concrete filenames and AlternateVersionDownload must NOT be rendered
    expect(screen.queryByText(/mmproj-MinerU2\.5-Pro-2605-1\.2B-Q8_0\.gguf/)).not.toBeInTheDocument()
    expect(screen.queryByText(/Table\/unet\.onnx/)).not.toBeInTheDocument()
    expect(screen.queryByTestId('hf-repo-tencent/Hy-MT3-1.8B-GGUF')).not.toBeInTheDocument()

    // Pack-level download button exists for MinerU packs
    expect(screen.getByTestId('download-model-MinerU2.5-Pro-2605-1.2B-GGUF')).toBeInTheDocument()

    // Switch to omlx: capability map remains in details; unsupported models are hidden from download list
    fireEvent.click(screen.getByTestId('provider-tab-omlx'))
    expect(screen.getByTestId('engine-capability-map-omlx')).toHaveTextContent('embeddinggemma-2')
    expect(screen.queryByTestId('model-card-google/embeddinggemma-2')).not.toBeInTheDocument()
    expect(screen.queryByTestId('model-card-Qwen/Qwen3-Embedding-0.6B')).not.toBeInTheDocument()
    expect(
      screen.queryByTestId('download-model-google/embeddinggemma-2'),
    ).not.toBeInTheDocument()
    fireEvent.click(screen.getByTestId('model-source-hf_mirror'))
    expect(screen.queryByText(/HF_ENDPOINT|HF_HUB_DISABLE_XET/)).not.toBeInTheDocument()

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

    // Google Translate names the keyless service in the list and has no API Key input
    fireEvent.click(screen.getByTestId('provider-tab-google_translate'))
    expect(screen.getByTestId('provider-tab-google_translate')).toHaveTextContent('免 API Key')
    expect(screen.queryByPlaceholderText(SERVICE_HUB_COPY.apiKeyPlaceholder)).not.toBeInTheDocument()

    // Custom local gateway exposes protocol, reasoning level selector, model input, headers, extra_body, without model storage
    fireEvent.click(screen.getByTestId('provider-tab-custom_local'))
    expect(screen.getByDisplayValue('http://127.0.0.1:1234/v1')).toBeInTheDocument()
    expect(screen.getByTestId('custom-protocol-chat_completions')).toBeInTheDocument()
    expect(screen.getByTestId('custom-protocol-responses')).toBeInTheDocument()
    expect(screen.getByTestId('custom-local-reasoning-level-select')).toBeInTheDocument()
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
    persistedSettings.service_hub.routes = persistedSettings.service_hub.routes.map((r) =>
      r.capability === 'ocr' ? { ...r, provider_id: 'mineru_local', model_id: 'MinerU-4.5-standard' } : r,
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

      // Pick a fetched model, then verify manual override works too.
      fireEvent.click(await screen.findByTestId('custom-gateway-model-select'))
      clickSelectOption(await screen.findByRole('option', { name: 'qwen3-8b' }))
      expect(screen.getByTestId('custom-gateway-model-input')).toHaveValue('qwen3-8b')

      fireEvent.change(screen.getByTestId('custom-gateway-model-input'), {
        target: { value: 'custom-deployed-model' },
      })

      // Select Reasoning Level (`xhigh`) on custom_local
      fireEvent.click(screen.getByTestId('custom-local-reasoning-level-select'))
      clickSelectOption(await screen.findByRole('option', { name: 'xhigh · 超高推理' }))
      expect(screen.getByText('可用强度取决于模型。')).toBeVisible()
      expect(screen.queryByText(/注入 reasoning_effort/)).not.toBeInTheDocument()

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
          reasoning_level: 'xhigh',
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
    persistedSettings.service_hub.routes = persistedSettings.service_hub.routes.map((r) =>
      r.capability === 'ocr' ? { ...r, provider_id: 'mineru_local', model_id: 'MinerU-4.5-standard' } : r,
    )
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
      return (
        <TooltipProvider>
          <ServiceHub
            offlineLock={lock}
            onOfflineLockChange={async (v) => {
              await ipc.setOfflineLock(v)
              setLock(v)
            }}
            onOfflineLockSync={setLock}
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
      fireEvent.click(screen.getByTestId('provider-tab-mineru_local'))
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
      '离线锁已开启，无法连接 hf-mirror.com。',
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

    expect(pickDefaultModelForCapability(byId('tencent'), 'chat')).toBe('hunyuan-turbos-latest')
    expect(pickDefaultModelForCapability(byId('tencent'), 'embedding')).toBe('hunyuan-embedding')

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
    expect(concurrentInput.closest('details')).toHaveAttribute('open')
    expect(concurrentInput).toBeVisible()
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
    expect(windowInput.value).toBe('8')
    expect(windowInput.min).toBe('4')
    expect(windowInput.max).toBe('64')
    fireEvent.change(windowInput, { target: { value: '128' } })
    fireEvent.blur(windowInput)
    expect(windowInput.value).toBe('64')

    // Modifying VLM idle unload seconds acknowledges the save.
    const vlmIdleInput = screen.getByLabelText('VLM 空闲卸载（秒）') as HTMLInputElement
    fireEvent.change(vlmIdleInput, { target: { value: '240' } })
    fireEvent.blur(vlmIdleInput)
    expect(vlmIdleInput.value).toBe('240')
    expect(screen.getByTestId('settings-autosave-status')).toHaveTextContent(/^已更新预览$/)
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
      // B4: Overview PyPI mirror calls set_pypi_mirror
      fireEvent.click(screen.getByTestId('overview-pypi-mirror-tsinghua'))
      await waitFor(() => {
        expect(spySetPypi).toHaveBeenCalledWith('tsinghua')
        expect(screen.getByTestId('settings-autosave-status')).toHaveTextContent(/^已保存$/)
      })

      // B13 + B8: MinerU lifecycle controls & open_model_dir are inside mineru_local editor in providers tab
      fireEvent.click(screen.getByTestId('settings-tab-providers'))
      fireEvent.click(screen.getByTestId('provider-tab-mineru_local'))
      await waitFor(() => {
        expect(screen.getByTestId('mineru-status-detail')).toHaveTextContent(longErr)
      })
      expect(screen.getByTestId('mineru-status-badge')).toHaveTextContent('不可用')

      fireEvent.click(screen.getByRole('button', { name: '打开模型目录' }))
      await waitFor(() => {
        expect(spyOpenModelDir).toHaveBeenCalledTimes(1)
      })

      // U2: Advanced tuning expands by default showing global and MinerU controls.
      fireEvent.click(screen.getByTestId('settings-tab-advanced'))
      expect(screen.getByTestId('global-memory-tuning')).toBeVisible()
      expect(screen.getByTestId('mineru-scoped-tuning')).toBeVisible()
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

    const mineruHub = {
      ...structuredClone(FALLBACK_PRESETS.hybrid_fast),
      routes: structuredClone(FALLBACK_PRESETS.hybrid_fast).routes.map((r) =>
        r.capability === 'ocr' ? { ...r, provider_id: 'mineru_local', model_id: 'MinerU-4.5-standard' } : r,
      ),
    }
    expect(hasLocalMineruOcrRoute(mineruHub)).toBe(true)
    const syncedBasic = withSyncedParseTier(mineruHub, 'basic')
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
    const cfg16 = structuredClone(mineruHub)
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
    const gguf = FALLBACK_MODELS.find((m) => m.entry.id === 'MinerU2.5-Pro-2605-1.2B-GGUF')!
    const ggufModel = { ...gguf, entry: { ...gguf.entry, default_files: gguf.entry.default_files.map((f, i) => i ? { ...f, size_bytes: null } : f) } }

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

      await act(async () => resolvers[0]())
      const progress = screen.getByRole('progressbar', { name: `${gguf.entry.display_name}下载进度` })
      expect(progress).toHaveAttribute('aria-valuenow', '1')
      expect(progress).toHaveAttribute('aria-valuemax', '2')
      expect(progress).toHaveAttribute('aria-valuetext', '已完成 1 / 2 个文件')
      expect(screen.getByTestId(`model-progress-${gguf.entry.id}`)).not.toHaveTextContent('%')
      for (const resolve of resolvers.slice(1)) resolve()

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

  it('distinguishes downloaded and configured providers from selected and running providers', async () => {
    const { FALLBACK_PRESETS, FALLBACK_MODELS } = await import('./defaults')
    const { ipc, isOvisOcrModelId } = await import('@/lib/ipc')

    expect(isOvisOcrModelId('OvisOCR3-Q4_K_M')).toBe(true)
    expect(isOvisOcrModelId('OvisOCR3-GGUF')).toBe(true)
    expect(isOvisOcrModelId('ovisocr3-q4')).toBe(true)
    expect(isOvisOcrModelId('MinerU-4.5-standard')).toBe(false)

    ;(window as unknown as Record<string, unknown>).__TAURI_INTERNALS__ = { mock: true }
    const gguf = FALLBACK_MODELS.find((m) => m.entry.id === 'MinerU2.5-Pro-2605-1.2B-GGUF')!
    const catalog = FALLBACK_MODELS.map((m) => {
      if ([gguf.entry.id, 'OvisOCR3-GGUF'].includes(m.entry.id)) return { ...m, installed: true }
      if (m.entry.id === 'MinerU-4.5_models_onnx') return { ...m, installed_size_bytes: 8192 }
      return m
    })

    const ovisRoutedSettings: AppSettings = {
      ...createDefaultAppSettings('hybrid_fast'),
      service_hub: {
        ...createDefaultAppSettings('hybrid_fast').service_hub,
        routes: createDefaultAppSettings('hybrid_fast').service_hub.routes.map((r) =>
          r.capability === 'ocr' ? { ...r, provider_id: 'ovis_ocr3', model_id: 'OvisOCR3-Q4_K_M' } : r,
        ),
      },
    }
    const spyGetSettings = vi
      .spyOn(ipc, 'getSettings')
      .mockResolvedValue(ovisRoutedSettings)
    const spyGetPresets = vi
      .spyOn(ipc, 'getPresets')
      .mockResolvedValue(structuredClone(FALLBACK_PRESETS))
    const spyListProviders = vi
      .spyOn(ipc, 'listProviders')
      .mockResolvedValue(structuredClone(FALLBACK_PROVIDERS))
    const spyListModels = vi
      .spyOn(ipc, 'listModelCatalog')
      .mockResolvedValueOnce(structuredClone(FALLBACK_MODELS))
      .mockResolvedValue(catalog)
    const budget: MemoryBudgetReport = {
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
    }
    const spyGetMemory = vi.spyOn(ipc, 'getMemoryBudget').mockResolvedValueOnce(budget)
      .mockResolvedValue({ ...budget, running_local_providers: ['ovis_ocr3', 'mdx_local', 'mineru_local'] })
    const spySecrets = vi.spyOn(ipc, 'getSecretStatus').mockRejectedValueOnce(new Error('读取凭据状态失败')).mockResolvedValue([
      { key_id: 'openai', configured: true },
      { key_id: 'textin_secret', configured: true },
    ])
    const spyHealth = vi.spyOn(ipc, 'checkMineruHealth').mockResolvedValue({
      reachable: true,
      status: 'running',
      endpoint: 'http://127.0.0.1:8000/v1',
    })
    const spyReveal = vi
      .spyOn(ipc, 'revealModelInFinder')
      .mockResolvedValue('/Users/test/Library/Application Support/com.folio-mac.app/models/OvisOCR3-GGUF')
    const spyTestConn = vi
      .spyOn(ipc, 'testProviderConnection')
      .mockResolvedValue(['OvisOCR3-Q4_K_M'])
    let finishDownload!: () => void
    const download = new Promise<void>((resolve) => { finishDownload = resolve })
    const spyDownload = vi.spyOn(ipc, 'downloadModel').mockImplementation(async () => {
      await download
      return { target_path: '/tmp/folio-test-model', bytes_written: 32, sha256: '' }
    })
    const spyStop = vi.spyOn(ipc, 'stopMineru').mockResolvedValue()
    const spyStart = vi.spyOn(ipc, 'startMineru').mockResolvedValue({ reachable: true, status: 'ok', endpoint: 'http://127.0.0.1:8000/v1' })
    const panel = (settings: AppSettings = ovisRoutedSettings) => (
      <TooltipProvider><ServiceHub settings={settings} offlineLock={false} initialTab="providers" initialProviderId="ovis_ocr3" onOfflineLockChange={vi.fn()} /></TooltipProvider>
    )

    try {
      // Uninstalled state: shows one-click download button (703 MB), no API Key / custom gateway clutter
      const firstRender = render(panel())

      await waitFor(() => {
        expect(screen.getByRole('tab', { name: 'OvisOCR 3.0（本地 Metal）' })).toHaveAccessibleDescription('路由已选用 未下载 运行未检测')
      })
      expect(screen.getByTestId('local-vlm-ocr-summary')).toBeInTheDocument()
      expect(screen.getByTestId('provider-tab-ovis_ocr3')).not.toHaveTextContent('运行中')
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
        expect(spyTestConn).toHaveBeenCalledWith('ovis_ocr3', 'http://127.0.0.1:47140/v1')
        expect(screen.getByTestId('connection-test-result')).toHaveTextContent(/OvisOCR3-Q4_K_M/)
      })

      fireEvent.click(screen.getByTestId('provider-tab-openai'))
      expect(screen.getByRole('alert')).toHaveTextContent('读取凭据状态失败')
      expect(screen.getByLabelText('API Key')).toHaveAccessibleDescription('未检测')
      expect(screen.getByTestId('provider-tab-openai')).toHaveAccessibleDescription('路由未选用 凭据未检测')
      firstRender.unmount()

      // The next desktop report also observes managed processes and a loaded dictionary.
      const secondRender = render(panel())

      const revealBtn = await screen.findByTestId('reveal-model-OvisOCR3-GGUF')
      const ovisTab = screen.getByTestId('provider-tab-ovis_ocr3')
      expect(ovisTab).toHaveAccessibleDescription('路由已选用 本地已有 运行中')
      const summary = within(screen.getByTestId('provider-editor-ovis_ocr3')).getByRole('status', { name: '供应商状态' })
      for (const label of ['路由已选用 · OCR', '本地已有', '运行中']) expect(within(summary).getByText(label)).toBeVisible()
      await waitFor(() => {
        expect(screen.getByTestId('provider-tab-mineru_local')).toHaveAccessibleDescription('路由未选用 部分已有 运行中')
        expect(screen.getByTestId('provider-tab-mdx_local')).toHaveAccessibleDescription('路由已选用 已加载')
        expect(screen.getByTestId('provider-tab-openai')).toHaveAccessibleDescription('路由未选用 已配置')
        expect(screen.getByTestId('provider-tab-textin')).toHaveAccessibleDescription('路由未选用 凭据未检测')
      })

      fireEvent.click(revealBtn)
      await waitFor(() => {
        expect(spyReveal).toHaveBeenCalledWith('OvisOCR3-GGUF')
      })

      fireEvent.click(screen.getByTestId('provider-tab-textin'))
      expect(screen.getByLabelText('Secret Code')).toHaveAccessibleDescription('已保存')
      expect(screen.getByLabelText('App ID')).toHaveAccessibleDescription('未检测')

      const mineru = screen.getByTestId('provider-tab-mineru_local')
      fireEvent.click(mineru)
      expect(screen.getByTestId('model-card-MinerU-4.5_models_onnx')).toHaveTextContent('文件不完整')
      fireEvent.click(screen.getByTestId(`redownload-model-${gguf.entry.id}`))
      await waitFor(() => expect(spyDownload).toHaveBeenCalledTimes(gguf.entry.default_files.length))
      expect(mineru).toHaveAccessibleDescription('路由未选用 部分已有 下载中 运行中')
      const model = within(screen.getByTestId(`model-card-${gguf.entry.id}`))
      expect(model.getByText('本地已有')).toBeVisible()
      expect(model.getByText('下载中')).toBeVisible()
      expect(model.getByRole('progressbar', { name: `${gguf.entry.display_name}下载进度` })).toHaveAttribute('aria-valuenow', '0')
      await act(async () => finishDownload())
      await waitFor(() => expect(mineru).toHaveAccessibleDescription('路由未选用 部分已有 运行中'))
      fireEvent.click(within(screen.getByTestId('mineru-service-controls')).getByRole('button', { name: '停止' }))
      await waitFor(() => expect(mineru).toHaveAccessibleDescription('路由未选用 部分已有 已停止'))
      expect(screen.getByRole('status', { name: 'MinerU 服务状态' })).toHaveTextContent('已停止')
      const settings = createDefaultAppSettings()
      settings.service_hub.routes = settings.service_hub.routes.map((r) => r.capability === 'ocr' ? { ...r, provider_id: 'mineru_local' } : r)
      secondRender.rerender(panel(settings))
      expect(mineru).toHaveAccessibleDescription('路由已选用 部分已有 已停止')
      expect(ovisTab).toHaveAccessibleDescription('路由未选用 本地已有 运行中')
    } finally {
      finishDownload()
      spyDownload.mockRestore()
      spyStop.mockRestore()
      spyStart.mockRestore()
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

  it('keeps cloud route choice, credential status, offline restrictions and keyboard tab selection independent', async () => {
    const settings = createDefaultAppSettings('cloud_lite')
    const panel = (offlineLock: boolean) => <TooltipProvider><ServiceHub settings={settings} initialTab="providers" initialProviderId="deepseek" offlineLock={offlineLock} onOfflineLockChange={vi.fn()} /></TooltipProvider>
    const { rerender } = render(panel(false))
    const tab = screen.getByRole('tab', { name: 'DeepSeek' })
    const keyInput = screen.getByLabelText('API Key')
    expect(tab).toHaveAccessibleDescription('路由已选用 凭据未检测')
    expect(keyInput).toHaveAccessibleDescription('未检测')
    expect(screen.queryByText('未配置')).not.toBeInTheDocument()
    expect(screen.getByRole('status', { name: '供应商状态' })).toHaveTextContent('路由已选用 · 问答、视觉、翻译')

    fireEvent.change(keyInput, { target: { value: 'preview-test-value' } })
    fireEvent.keyDown(keyInput, { key: 'Enter' })
    await waitFor(() => expect(keyInput).toHaveAccessibleDescription('已保存'))
    expect(tab).toHaveAccessibleDescription('路由已选用 已配置')
    rerender(panel(true))
    expect(tab).toHaveAccessibleDescription('路由已选用 已配置 离线锁限制')
    expect(screen.getByTestId('test-connection-btn')).toBeDisabled()
    fireEvent.click(screen.getByRole('button', { name: SERVICE_HUB_COPY.deleteKey }))
    await waitFor(() => expect(keyInput).toHaveAccessibleDescription('未配置'))
    expect(tab).toHaveAccessibleDescription('路由已选用 未配置 离线锁限制')

    fireEvent.keyDown(tab, { key: 'Home' })
    const firstLocalOcr = screen.getByRole('tab', { name: 'MinerU 4.5.6（本地 ONNX）', selected: true })
    expect(firstLocalOcr).toHaveFocus()
    expect(firstLocalOcr).toHaveAccessibleDescription('路由未选用 文件未检测 运行未检测')
    expect(tab).toHaveAttribute('aria-selected', 'false')
    expect(tab).toHaveAccessibleDescription('路由已选用 未配置 离线锁限制')
    fireEvent.keyDown(firstLocalOcr, { key: 'ArrowDown' })
    const ovis = screen.getByRole('tab', { name: 'OvisOCR 3.0（本地 Metal）', selected: true })
    expect(ovis).toHaveAccessibleDescription('路由未选用 文件未检测 运行未检测')
    expect(screen.getByTestId('test-connection-btn')).toBeEnabled()
    expect(screen.getByTestId('download-model-OvisOCR3-GGUF')).toBeDisabled()

    const search = screen.getByRole('searchbox', { name: '筛选供应商' })
    fireEvent.change(search, { target: { value: 'ollama' } })
    const external = screen.getByRole('tab', { name: 'Ollama', selected: true })
    expect(external).toHaveAttribute('tabindex', '0')
    expect(external).toHaveAccessibleDescription('路由未选用 外部服务')
    expect(screen.getByRole('tabpanel', { name: 'Ollama' })).toBeVisible()
    const endpoint = screen.getByLabelText(SERVICE_HUB_COPY.baseUrlLabel)
    fireEvent.change(endpoint, { target: { value: 'https://models.example/api' } })
    expect(screen.getByTestId('test-connection-btn')).toBeDisabled()
    fireEvent.change(endpoint, { target: { value: 'http://[::1]:11434/v1' } })
    expect(screen.getByTestId('test-connection-btn')).toBeEnabled()
  })

  it('polls visible runtime status without overlap and preserves independent observations on failure and manual stop', async () => {
    const { ipc } = await import('@/lib/ipc')
    const { FALLBACK_PRESETS } = await import('./defaults')
    const budget: MemoryBudgetReport = {
      device_profile: 'Test', total_unified_memory_mb: 16384, app_safe_limit_mb: 8704, naive_sum_mb: 1000, peak_active_mb: 1000, resident_mb: 64,
      active_local_providers: [], running_local_providers: ['ovis_ocr3', 'mineru_local'], mutual_exclusion_groups: [], over_safe_limit: false,
      pressure_level: 'normal', vlm_idle_unload_secs: 90, translator_idle_unload_secs: 180, summary: '',
    }
    const health: MinerUHealthStatus = { reachable: true, status: 'ok', endpoint: 'http://127.0.0.1:8000/v1' }
    vi.useFakeTimers()
    window.localStorage.setItem('folio-memory-poll-interval-ms', '5000')
    ;(window as unknown as Record<string, unknown>).__TAURI_INTERNALS__ = { mock: true }
    vi.spyOn(ipc, 'getSettings').mockResolvedValue(createDefaultAppSettings())
    vi.spyOn(ipc, 'getPresets').mockResolvedValue(FALLBACK_PRESETS)
    vi.spyOn(ipc, 'listProviders').mockResolvedValue(FALLBACK_PROVIDERS)
    vi.spyOn(ipc, 'listModelCatalog').mockRejectedValue(new Error('模型目录读取失败'))
    vi.spyOn(ipc, 'getSecretStatus').mockResolvedValue([{ key_id: 'openai', configured: true }])
    vi.spyOn(ipc, 'stopMineru').mockResolvedValue()
    const memory = vi.spyOn(ipc, 'getMemoryBudget').mockResolvedValue(budget)
    const check = vi.spyOn(ipc, 'checkMineruHealth').mockResolvedValue(health)
    const onHealth = vi.fn()
    const view = render(<ServiceHub offlineLock={false} initialTab="providers" initialProviderId="mineru_local" onOfflineLockChange={vi.fn()} onMineruHealthChange={onHealth} />)
    try {
      await act(async () => {})
      expect(screen.getByRole('alert')).toHaveTextContent('模型目录读取失败')
      const mineru = screen.getByTestId('provider-tab-mineru_local')
      const ovis = screen.getByTestId('provider-tab-ovis_ocr3')
      expect(mineru).toHaveAccessibleDescription('路由已选用 文件未检测 运行中')
      expect(ovis).toHaveAccessibleDescription('路由未选用 文件未检测 运行中')
      expect(screen.getByTestId('provider-tab-openai')).toHaveAccessibleDescription('路由未选用 已配置')

      let finishBudget!: (result: MemoryBudgetReport) => void, finishHealth!: (result: MinerUHealthStatus) => void
      memory.mockImplementationOnce(() => new Promise((resolve) => { finishBudget = resolve }))
      check.mockImplementationOnce(() => new Promise((resolve) => { finishHealth = resolve }))
      await act(() => vi.advanceTimersByTimeAsync(20_000))
      expect(memory).toHaveBeenCalledTimes(2)
      expect(check).toHaveBeenCalledTimes(2)
      await act(async () => { fireEvent.click(screen.getByRole('button', { name: '停止' })) })
      await act(async () => { finishBudget(budget); finishHealth(health) })
      expect(mineru).toHaveAccessibleDescription('路由已选用 文件未检测 已停止')
      expect(onHealth).toHaveBeenLastCalledWith(expect.objectContaining({ status: 'stopped' }))

      memory.mockRejectedValueOnce(new Error('进程列表不可读'))
      check.mockRejectedValueOnce(new Error('服务检查失败'))
      await act(() => vi.advanceTimersByTimeAsync(5_000))
      expect(mineru).toHaveAccessibleDescription('路由已选用 文件未检测 运行未检测')
      expect(ovis).toHaveAccessibleDescription('路由未选用 文件未检测 运行未检测')
      expect(onHealth).toHaveBeenLastCalledWith(null)

      fireEvent.click(screen.getByTestId('settings-tab-typography'))
      await act(() => vi.advanceTimersByTimeAsync(10_000))
      expect(memory).toHaveBeenCalledTimes(3)
      expect(check).toHaveBeenCalledTimes(3)
      fireEvent.click(screen.getByTestId('settings-tab-overview'))
      await act(() => vi.advanceTimersByTimeAsync(5_000))
      expect(memory.mock.calls.length).toBeGreaterThan(3)
      expect(check).toHaveBeenCalledTimes(3)
    } finally {
      view.unmount(); vi.useRealTimers(); vi.restoreAllMocks()
      window.localStorage.removeItem('folio-memory-poll-interval-ms')
      delete (window as unknown as Record<string, unknown>).__TAURI_INTERNALS__
    }
  })

  it('polls memory every 2s by default, pauses when toggled off, and supports manual refresh', async () => {
    const { ipc } = await import('@/lib/ipc')
    const { FALLBACK_PRESETS } = await import('./defaults')
    const budget: MemoryBudgetReport = {
      device_profile: 'Test', total_unified_memory_mb: 16384, app_safe_limit_mb: 8704, naive_sum_mb: 1000, peak_active_mb: 1000, resident_mb: 128,
      active_local_providers: [], running_local_providers: [], mutual_exclusion_groups: [], over_safe_limit: false,
      pressure_level: 'normal', vlm_idle_unload_secs: 90, translator_idle_unload_secs: 180, summary: '',
    }
    vi.useFakeTimers()
    window.localStorage.removeItem('folio-memory-poll-enabled')
    window.localStorage.removeItem('folio-memory-poll-interval-ms')
    ;(window as unknown as Record<string, unknown>).__TAURI_INTERNALS__ = { mock: true }
    vi.spyOn(ipc, 'getSettings').mockResolvedValue(createDefaultAppSettings())
    vi.spyOn(ipc, 'getPresets').mockResolvedValue(FALLBACK_PRESETS)
    vi.spyOn(ipc, 'listProviders').mockResolvedValue(FALLBACK_PROVIDERS)
    vi.spyOn(ipc, 'listModelCatalog').mockResolvedValue([])
    vi.spyOn(ipc, 'getSecretStatus').mockResolvedValue([])
    const memory = vi.spyOn(ipc, 'getMemoryBudget').mockResolvedValue(budget)
    const view = render(<TooltipProvider><ServiceHub offlineLock={false} initialTab="overview" onOfflineLockChange={vi.fn()} /></TooltipProvider>)
    try {
      await act(async () => {})
      expect(memory).toHaveBeenCalledTimes(1)
      await act(() => vi.advanceTimersByTimeAsync(2_000))
      expect(memory).toHaveBeenCalledTimes(2)
      await act(async () => { fireEvent.click(screen.getByTestId('memory-auto-refresh-toggle')) })
      await act(() => vi.advanceTimersByTimeAsync(10_000))
      expect(memory).toHaveBeenCalledTimes(2)
      await act(async () => { fireEvent.click(screen.getByTestId('memory-refresh-now')) })
      expect(memory).toHaveBeenCalledTimes(3)
    } finally {
      view.unmount(); vi.useRealTimers(); vi.restoreAllMocks()
      window.localStorage.removeItem('folio-memory-poll-enabled')
      window.localStorage.removeItem('folio-memory-poll-interval-ms')
      delete (window as unknown as Record<string, unknown>).__TAURI_INTERNALS__
    }
  })

  it('uses ModelCombobox without native <datalist> in Tab 2 capability routing and syncs MinerU model <-> parse tier bidirectionally', async () => {
    const { FALLBACK_PRESETS, FALLBACK_MODELS } = await import('./defaults')
    const { ipc } = await import('@/lib/ipc')

    let persistedSettings: AppSettings = createDefaultAppSettings('hybrid_fast')
    persistedSettings.service_hub.routes = persistedSettings.service_hub.routes.map((r) =>
      r.capability === 'ocr' ? { ...r, provider_id: 'mineru_local', model_id: 'MinerU-4.5-standard' } : r,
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
    persistedSettings.service_hub.routes = persistedSettings.service_hub.routes.map((r) =>
      r.capability === 'ocr' ? { ...r, provider_id: 'mineru_local', model_id: 'MinerU-4.5-standard' } : r,
    )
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

      // 2. Switch OCR route to ovis_ocr3 -> advanced is directly supported; Tab 4 shows 3 OvisOCR tiers and hides parse mode & image analysis
      fireEvent.click(screen.getByTestId('settings-tab-routing'))
      fireEvent.click(screen.getByLabelText('OCR / 文档解析供应商'))
      clickSelectOption(await screen.findByRole('option', { name: 'OvisOCR 3.0（本地 Metal）' }))
      await waitFor(() => {
        expect(persistedSettings.service_hub.default_parse_tier).toBe('advanced')
      })

      // Tab 1 renders nothing below ProxySettingsCard (overview-ocr-engine-card removed)
      fireEvent.click(screen.getByTestId('settings-tab-overview'))
      expect(screen.queryByTestId('overview-ocr-engine-card')).not.toBeInTheDocument()
      expect(screen.getByTestId('proxy-settings-card').nextElementSibling).toBeNull()

      // Tab 4 shows OvisOCR 3.0 with 3 tiers (basic / standard / advanced)
      fireEvent.click(screen.getByTestId('settings-tab-typography'))
      expect(screen.getByTestId('active-ocr-engine-badge')).toHaveTextContent('OvisOCR 3.0（本地 Metal）')
      expect(screen.queryByTestId('default-parse-mode-select')).not.toBeInTheDocument()
      expect(screen.queryByRole('switch', { name: '图表语义分析' })).not.toBeInTheDocument()
      fireEvent.click(screen.getByTestId('default-parse-tier-select'))
      const ovisOptions = screen.getAllByRole('option').map((el) => el.textContent)
      expect(ovisOptions).toEqual([
        '快速 · Markdown 对齐',
        '标准 · 快速识别',
        '高精 · 原生结构化 JSON',
      ])
      clickSelectOption(screen.getByRole('option', { name: '快速 · Markdown 对齐' }))
      await waitFor(() => {
        expect(persistedSettings.service_hub.default_parse_tier).toBe('basic')
      })

      // 3. Switch OCR route to cloud -> TextIn: hides parse tier & image analysis, shows parse mode + allowed DPI (72/144/216)
      fireEvent.click(screen.getByTestId('settings-tab-routing'))
      fireEvent.click(screen.getByLabelText('OCR / 文档解析运行位置'))
      clickSelectOption(await screen.findByRole('option', { name: '云端' }))
      fireEvent.click(screen.getByLabelText('OCR / 文档解析供应商'))
      clickSelectOption(await screen.findByRole('option', { name: 'TextIn xParse（合合）' }))
      await waitFor(() => {
        expect(
          persistedSettings.service_hub.routes.find((r) => r.capability === 'ocr')?.provider_id,
        ).toBe('textin')
      })

      fireEvent.click(screen.getByTestId('settings-tab-typography'))
      expect(screen.getByTestId('active-ocr-engine-badge')).toHaveTextContent('TextIn xParse（合合）')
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
      expect(screen.getByLabelText('本地模型不可用时')).toHaveTextContent('仅本地回退')
      expect(screen.getByText('用于问答和翻译。')).toBeVisible()
      fireEvent.click(screen.getByLabelText('本地模型不可用时'))
      expect(await screen.findByRole('option', { name: '询问后使用云端' })).toBeVisible()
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

    const ovisRoutedSettings: AppSettings = {
      ...createDefaultAppSettings('hybrid_fast'),
      service_hub: {
        ...createDefaultAppSettings('hybrid_fast').service_hub,
        routes: createDefaultAppSettings('hybrid_fast').service_hub.routes.map((r) =>
          r.capability === 'ocr' ? { ...r, provider_id: 'ovis_ocr3', model_id: 'OvisOCR3-Q4_K_M' } : r,
        ),
      },
    }
    const spyGetSettings = vi
      .spyOn(ipc, 'getSettings')
      .mockResolvedValue(ovisRoutedSettings)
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

      // 4. llama_cpp shows Hy-MT3 downloadable with purpose note & external-runtime InfoHint; hides unsupported GLM-OCR & Qwen3-Reranker
      fireEvent.click(screen.getByTestId('provider-tab-llama_cpp'))
      expect(screen.getByTestId('download-model-tencent/Hy-MT3-1.8B-GGUF')).toBeInTheDocument()
      expect(screen.getByTestId('model-external-hint-tencent/Hy-MT3-1.8B-GGUF')).toBeInTheDocument()
      expect(screen.getByTestId('model-note-tencent/Hy-MT3-1.8B-GGUF')).toHaveTextContent('本地双语翻译权重（Q8_0），供外部 llama-server 加载用于交错翻译。')
      expect(screen.queryByTestId('model-card-ggml-org/GLM-OCR-GGUF')).not.toBeInTheDocument()
      expect(screen.queryByTestId('model-card-Qwen/Qwen3-Reranker-0.6B')).not.toBeInTheDocument()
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

    // Tab 1 renders nothing below ProxySettingsCard
    fireEvent.click(screen.getByTestId('settings-tab-overview'))
    expect(screen.queryByTestId('overview-ocr-engine-card')).not.toBeInTheDocument()
    expect(screen.getByTestId('proxy-settings-card').nextElementSibling).toBeNull()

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

  it('supports Cloud Custom Gateway add, edit, routing sync, and delete with secret cleanup', async () => {
    const { FALLBACK_PRESETS, FALLBACK_MODELS } = await import('./defaults')
    const { ipc } = await import('@/lib/ipc')

    let persistedSettings: AppSettings = createDefaultAppSettings('hybrid_fast')
    persistedSettings.service_hub.routes = persistedSettings.service_hub.routes.map((r) =>
      r.capability === 'ocr' ? { ...r, provider_id: 'mineru_local', model_id: 'MinerU-4.5-standard' } : r,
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
    const spyListProviders = vi.spyOn(ipc, 'listProviders').mockImplementation(async () => {
      const { resolveProvidersWithCustomGateways } = await import('@/lib/ipc')
      return resolveProvidersWithCustomGateways(
        FALLBACK_PROVIDERS,
        persistedSettings.service_hub.custom_cloud_gateways,
      )
    })
    const spyListDescriptors = vi.spyOn(ipc, 'listOcrEngineDescriptors').mockImplementation(async () => {
      const { FALLBACK_OCR_ENGINE_DESCRIPTORS, mergeCustomCloudOcrDescriptors } = await import(
        '@/lib/ocrEngines'
      )
      return mergeCustomCloudOcrDescriptors(
        FALLBACK_OCR_ENGINE_DESCRIPTORS,
        persistedSettings.service_hub.custom_cloud_gateways,
      )
    })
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
    const spyDeleteSecret = vi.spyOn(ipc, 'deleteSecret').mockResolvedValue(true)
    const spyHealth = vi.spyOn(ipc, 'checkMineruHealth').mockResolvedValue({
      reachable: false,
      status: 'stopped',
      endpoint: 'http://127.0.0.1:8000/v1',
    })
    const onProvidersChanged = vi.fn()

    try {
      render(
        <TooltipProvider>
          <ServiceHub
            offlineLock={false}
            initialTab="providers"
            onOfflineLockChange={vi.fn()}
            onProvidersChanged={onProvidersChanged}
          />
        </TooltipProvider>,
      )

      await waitFor(() => {
        expect(spyGetSettings).toHaveBeenCalledTimes(1)
      })

      // Open create form
      fireEvent.click(screen.getByTestId('add-custom-cloud-gateway-btn'))
      expect(screen.getByTestId('add-custom-cloud-gateway-form')).toBeInTheDocument()

      // Fill new custom cloud gateway
      fireEvent.change(screen.getByTestId('new-cloud-gw-name'), {
        target: { value: 'Acme Relay' },
      })
      fireEvent.change(screen.getByTestId('new-cloud-gw-url'), {
        target: { value: 'https://relay.acme.test/v1' },
      })
      fireEvent.change(screen.getByTestId('new-cloud-gw-models'), {
        target: { value: 'acme-chat-1, acme-embed-1' },
      })
      // Also enable embedding tag
      fireEvent.click(screen.getByTestId('new-cloud-gw-cap-embedding').querySelector('input')!)
      fireEvent.click(screen.getByTestId('new-cloud-gw-submit'))

      await waitFor(() => {
        expect(persistedSettings.service_hub.custom_cloud_gateways).toHaveLength(1)
      })
      const created = persistedSettings.service_hub.custom_cloud_gateways![0]
      expect(created.id).toBe('custom_cloud_acme_relay')
      expect(created.name).toBe('Acme Relay')
      expect(created.protocol).toBe('openai_compat')
      expect(created.base_url).toBe('https://relay.acme.test/v1')
      expect(created.capabilities).toContain('embedding')
      expect(created.default_models).toEqual(['acme-chat-1', 'acme-embed-1'])
      expect(onProvidersChanged).toHaveBeenCalled()

      // Sidebar shows custom_cloud group and auto-selected editor
      expect(await screen.findByTestId('provider-group-custom_cloud')).toBeInTheDocument()
      expect(
        await screen.findByTestId('provider-editor-custom_cloud_acme_relay'),
      ).toBeInTheDocument()

      // Footer displays exact metadata validation error when gateway name is cleared
      fireEvent.change(screen.getByTestId('custom-cloud-name-input'), {
        target: { value: '' },
      })
      expect(await screen.findByTestId('custom-gateway-footer-error')).toHaveTextContent(
        '自定义云端网关名称不能为空。',
      )

      // Route embedding to this custom cloud gateway first
      fireEvent.click(screen.getByTestId('settings-tab-routing'))
      fireEvent.click(screen.getByLabelText('语义向量运行位置'))
      clickSelectOption(await screen.findByRole('option', { name: '云端' }))
      fireEvent.click(screen.getByLabelText('语义向量供应商'))
      clickSelectOption(await screen.findByRole('option', { name: 'Acme Relay' }))
      await waitFor(() => {
        const embRoute = persistedSettings.service_hub.routes.find(
          (r) => r.capability === 'embedding',
        )
        expect(embRoute?.provider_id).toBe('custom_cloud_acme_relay')
        expect(embRoute?.enabled).toBe(true)
      })

      // Edit gateway name, switch to Anthropic Messages protocol, and UNCHECK embedding -> dangling embedding route MUST be disabled & cleared
      fireEvent.click(screen.getByTestId('settings-tab-providers'))
      fireEvent.click(screen.getByTestId('provider-tab-custom_cloud_acme_relay'))
      fireEvent.change(screen.getByTestId('custom-cloud-name-input'), {
        target: { value: 'Acme Claude Relay' },
      })
      fireEvent.click(screen.getByTestId('custom-cloud-proto-anthropic_messages'))
      fireEvent.click(screen.getByTestId('custom-cloud-cap-embedding').querySelector('input')!)
      fireEvent.click(screen.getByRole('button', { name: SERVICE_HUB_COPY.saveConfig }))

      await waitFor(() => {
        expect(persistedSettings.service_hub.custom_cloud_gateways?.[0]?.name).toBe(
          'Acme Claude Relay',
        )
        expect(persistedSettings.service_hub.custom_cloud_gateways?.[0]?.protocol).toBe(
          'anthropic_messages',
        )
        expect(persistedSettings.service_hub.custom_cloud_gateways?.[0]?.capabilities).not.toContain(
          'embedding',
        )
        const embRoute = persistedSettings.service_hub.routes.find(
          (r) => r.capability === 'embedding',
        )
        expect(embRoute?.enabled).toBe(false)
        expect(embRoute?.target).toBe('disabled')
        expect(embRoute?.provider_id).toBeNull()
        expect(embRoute?.model_id).toBeNull()
      })

      // Delete custom cloud gateway via ConfirmDialog
      fireEvent.click(screen.getByTestId('delete-custom-cloud-gateway-btn'))
      const confirmDeleteBtn = await screen.findByRole('button', { name: '确认删除' })
      fireEvent.click(confirmDeleteBtn)

      await waitFor(() => {
        expect(persistedSettings.service_hub.custom_cloud_gateways).toEqual([])
        expect(spyDeleteSecret).toHaveBeenCalledWith('custom_cloud_acme_relay_api_key')
      })
      expect(screen.queryByTestId('provider-tab-custom_cloud_acme_relay')).not.toBeInTheDocument()
    } finally {
      delete (window as unknown as Record<string, unknown>).__TAURI_INTERNALS__
      spyGetSettings.mockRestore()
      spySaveSettings.mockRestore()
      spyGetPresets.mockRestore()
      spyListProviders.mockRestore()
      spyListDescriptors.mockRestore()
      spyListModels.mockRestore()
      spyGetMemory.mockRestore()
      spySecrets.mockRestore()
      spyDeleteSecret.mockRestore()
      spyHealth.mockRestore()
    }
  })

  it('renders post-download prep InfoHints, multi-version model InfoHints, and full-height provider list classes', async () => {
    const { FALLBACK_MODELS } = await import('./defaults')
    const { LOCAL_MODEL_PREP_HINTS, MODEL_VARIANT_HINTS } = await import('@/lib/copy')
    const { ProviderEditor } = await import('./ProviderEditor')

    render(<Harness />)
    fireEvent.click(screen.getByTestId('settings-tab-providers'))

    // Left provider list uses full available height (no md:max-h-[500px] / lg:max-h-[580px] cap)
    const providerList = screen.getByRole('tablist', { name: SERVICE_HUB_COPY.poolTitle })
    expect(providerList.className).toContain('flex-1')
    expect(providerList.className).toContain('min-h-0')
    expect(providerList.className).toContain('md:max-h-none')
    expect(providerList.className).not.toContain('md:max-h-[500px]')
    expect(providerList.className).not.toContain('lg:max-h-[580px]')

    // Default selected provider is MinerU 4.5.6 -> prep hint + small model & pack variant hints exist
    expect(screen.getByTestId('local-model-prep-hint-mineru_local')).toBeInTheDocument()
    expect(screen.getByTestId('model-variant-hint-MinerU-4.5_models_onnx')).toBeInTheDocument()
    expect(screen.getByTestId('model-variant-hint-MinerU-4.5_models_torch')).toBeInTheDocument()
    expect(screen.getByTestId('model-variant-hint-MinerU2.5-Pro-2605-1.2B-GGUF')).toBeInTheDocument()

    // Switch to OvisOCR 3.0 -> prep hint + quant hint
    fireEvent.click(screen.getByTestId('provider-tab-ovis_ocr3'))
    expect(screen.getByTestId('local-model-prep-hint-ovis_ocr3')).toBeInTheDocument()
    expect(screen.getByTestId('model-variant-hint-OvisOCR3-GGUF')).toBeInTheDocument()

    // Switch to llama.cpp -> prep hint + Hy-MT3 hint
    fireEvent.click(screen.getByTestId('provider-tab-llama_cpp'))
    expect(screen.getByTestId('local-model-prep-hint-llama_cpp')).toBeInTheDocument()
    expect(screen.getByTestId('model-variant-hint-tencent/Hy-MT3-1.8B-GGUF')).toBeInTheDocument()

    // Verify routing matrix shows OvisOCR quantization InfoHint when ovis_ocr3 is routed
    fireEvent.click(screen.getByTestId('settings-tab-routing'))
    fireEvent.click(screen.getByLabelText('OCR / 文档解析供应商'))
    const ovisOpt = await screen.findByRole('option', { name: 'OvisOCR 3.0（本地 Metal）' })
    clickSelectOption(ovisOpt)
    expect(await screen.findByTestId('route-ovis-quant-hint')).toBeInTheDocument()

    // Spot-check hint copy stays accurate and concise
    expect(LOCAL_MODEL_PREP_HINTS.ovis_ocr3).toContain('按需加载')
    expect(LOCAL_MODEL_PREP_HINTS.mineru_local).toContain('启动 MinerU')
    expect(LOCAL_MODEL_PREP_HINTS.llama_cpp).toContain('通过 llama-server 加载')
    expect(MODEL_VARIANT_HINTS.mineruSmall).toContain('ONNX')
    expect(MODEL_VARIANT_HINTS.ovisQuant).toContain('Q4 为默认')
    expect(MODEL_VARIANT_HINTS.hyMt3).toContain('内存不足')

    // Standalone ProviderEditor sanity check for OvisOCR3-GGUF hint
    const ovisProvider = FALLBACK_PROVIDERS.find((p) => p.id === 'ovis_ocr3')!
    const ovisModel = FALLBACK_MODELS.find((m) => m.entry.id === 'OvisOCR3-GGUF')!
    render(
      <TooltipProvider>
        <ProviderEditor
          provider={ovisProvider}
          keyConfigured={false}
          modelDir={DEFAULT_MODEL_DIR}
          modelSource="huggingface"
          models={[ovisModel]}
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
    expect(screen.getAllByTestId('model-variant-hint-OvisOCR3-GGUF').length).toBeGreaterThanOrEqual(1)
  })

  it('defaults Engines & Providers sidebar to 316px and supports keyboard resize with persistence and double-click reset', () => {
    window.localStorage.removeItem('folio-provider-sidebar-width')
    const { unmount } = render(<Harness />)
    fireEvent.click(screen.getByTestId('settings-tab-providers'))
    const handle = screen.getByTestId('provider-sidebar-resize-handle')
    expect(handle).toHaveAttribute('aria-valuenow', '316')

    fireEvent.keyDown(handle, { key: 'ArrowRight' })
    expect(handle).toHaveAttribute('aria-valuenow', '332')
    expect(window.localStorage.getItem('folio-provider-sidebar-width')).toBe('332')

    unmount()
    render(<Harness />)
    fireEvent.click(screen.getByTestId('settings-tab-providers'))
    const remounted = screen.getByTestId('provider-sidebar-resize-handle')
    expect(remounted).toHaveAttribute('aria-valuenow', '332')

    fireEvent.doubleClick(remounted)
    expect(remounted).toHaveAttribute('aria-valuenow', '316')
    expect(window.localStorage.getItem('folio-provider-sidebar-width')).toBe('316')
    window.localStorage.removeItem('folio-provider-sidebar-width')
  })
})

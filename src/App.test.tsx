import { act, fireEvent, render, screen, waitFor, within } from '@testing-library/react'
import { describe, expect, it, vi } from 'vitest'
import { FALLBACK_PRESETS, FALLBACK_PROVIDERS } from './features/settings/defaults'
import App from './App'
import {
  BANNED_COPY_WORDS,
  EXCLUDED_SCOPE_TERMS,
  MODEL_SOURCE_META,
  NAV_ITEMS,
  PYPI_MIRROR_META,
  SECTION_EMPTY_STATES,
  SERVICE_HUB_COPY,
  SETUP_COPY,
  STATUS_COPY,
  TIER_META,
} from './lib/copy'
import { ipc, type AppSettings, type BookRecord, type ParsedBlockRow } from './lib/ipc'

function assertCleanCopy(text: string, label: string) {
  for (const banned of BANNED_COPY_WORDS) {
    expect(text, `[${label}] found banned word: ${banned}`).not.toContain(banned)
  }
  for (const excluded of EXCLUDED_SCOPE_TERMS) {
    expect(text, `[${label}] found excluded term: ${excluded}`).not.toContain(excluded)
  }
}

describe('Quiet Atelier Shell', () => {
  it('renders exactly the four rail navigation items (书库 / 阅读 / 摘录 / 设置)', () => {
    render(<App />)
    const nav = screen.getByRole('navigation', { name: '主导航' })
    const buttons = within(nav).getAllByRole('button')
    expect(buttons.map((b) => b.getAttribute('aria-label'))).toEqual([
      '书库',
      '阅读',
      '摘录',
      '设置',
    ])
  })

  it('switches active section when rail buttons are clicked', async () => {
    render(<App />)
    fireEvent.click(screen.getByRole('button', { name: '设置' }))
    expect(await screen.findByRole('heading', { name: '服务与模型' })).toBeInTheDocument()

    fireEvent.click(screen.getByRole('button', { name: '摘录' }))
    expect(await screen.findByRole('heading', { name: '摘录' })).toBeInTheDocument()
  })

  it('defaults to dark theme and cycles dark -> light -> system', () => {
    render(<App />)
    expect(document.documentElement.dataset.theme).toBe('dark')
    const toggle = screen.getByTestId('theme-toggle')
    expect(toggle).toHaveTextContent('深色')

    fireEvent.click(toggle)
    expect(document.documentElement.dataset.theme).toBe('light')
    expect(toggle).toHaveTextContent('浅色')
    expect(
      document.querySelector('meta[name="color-scheme"]')?.getAttribute('content'),
    ).toBe('light')

    fireEvent.click(toggle)
    expect(toggle).toHaveTextContent('跟随系统')
    expect(
      document.querySelector('meta[name="color-scheme"]')?.getAttribute('content'),
    ).toBe('light dark')
  })

  it('displays active cloud count badge and updates offline lock status accurately', () => {
    render(<App />)
    expect(screen.getByTestId('cloud-count-badge')).toHaveTextContent('云端 0 项')
    expect(screen.getByTestId('offline-lock-status')).toHaveTextContent(
      STATUS_COPY.offlineLockOff,
    )

    fireEvent.click(screen.getByRole('switch', { name: STATUS_COPY.offlineLockToggle }))
    expect(screen.getByTestId('offline-lock-status')).toHaveTextContent(
      STATUS_COPY.offlineLockOn,
    )
  })

  it('contains zero banned AI-fluff words and zero excluded scope terms across all views & copy tables', async () => {
    const tableCopy = [
      ...NAV_ITEMS.map((item) => item.label),
      STATUS_COPY.activeCloudBadge(0),
      STATUS_COPY.offlineLockOn,
      STATUS_COPY.offlineLockOff,
      STATUS_COPY.offlineBlocked('api.deepseek.com'),
      STATUS_COPY.desktopDisconnected,
      ...Object.values(SECTION_EMPTY_STATES).flatMap((s) => [
        s.heading,
        s.description,
        s.actionLabel,
        ...s.details,
      ]),
      ...Object.values(SETUP_COPY),
      ...Object.values(SERVICE_HUB_COPY),
      ...MODEL_SOURCE_META.map((m) => m.label),
      ...PYPI_MIRROR_META.map((m) => m.label),
      ...Object.values(TIER_META).flatMap((t) => [t.short, t.label, t.note]),
    ].join('\n')
    assertCleanCopy(tableCopy, 'copy.ts')

    const { container } = render(<App />)
    assertCleanCopy(container.textContent ?? '', 'library')

    fireEvent.click(screen.getByRole('button', { name: '阅读' }))
    await screen.findByText('当前无打开文档')
    assertCleanCopy(container.textContent ?? '', 'reader-empty')

    fireEvent.click(screen.getByRole('button', { name: '摘录' }))
    await screen.findByRole('heading', { name: '摘录' })
    assertCleanCopy(container.textContent ?? '', 'excerpts')

    fireEvent.click(screen.getByRole('button', { name: '设置' }))
    await screen.findByRole('heading', { name: '服务与模型' })
    assertCleanCopy(container.textContent ?? '', 'settings-overview')
    for (const tab of ['routing', 'providers', 'typography', 'advanced'] as const) {
      fireEvent.click(screen.getByTestId(`settings-tab-${tab}`))
      assertCleanCopy(container.textContent ?? '', `settings-${tab}`)
    }
  })

  it('does not call startMineru on mount and polls health at 15s only on library/settings without recreating timer (P1-4)', async () => {
    vi.useFakeTimers()
    ;(window as unknown as Record<string, unknown>).__TAURI_INTERNALS__ = {
      transformCallback: () => 0,
      invoke: async () => 0,
      unregisterCallback: () => {},
    }
    ;(window as unknown as Record<string, unknown>).__TAURI_EVENT_PLUGIN_INTERNALS__ = {
      unregisterListener: () => {},
    }
    const spyListBooks = vi.spyOn(ipc, 'listBooks').mockResolvedValue([])
    const spyListExcerpts = vi.spyOn(ipc, 'listExcerpts').mockResolvedValue([])
    const spyNativePdf = vi.spyOn(ipc, 'getNativePdfAvailable').mockResolvedValue(true)
    const spyAppInfo = vi.spyOn(ipc, 'getAppInfo').mockResolvedValue({
      name: 'Folio',
      version: '0.1.0-alpha.8',
      platform: 'macos',
      arch: 'aarch64',
      target_baseline: 'M1 Pro 16GB',
      active_cloud_count: 0,
      offline_lock: false,
    })
    const spySettings = vi.spyOn(ipc, 'getSettings').mockResolvedValue({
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
      setup: {
        completed: true,
        deferred: false,
        auto_start_mineru: true,
        mineru_choice: 'local',
        pack_choice: 'recommended',
      },
    })
    const spyChatReadiness = vi.spyOn(ipc, 'checkChatReadiness').mockResolvedValue({
      configured: true,
      provider_id: 'omlx',
      model_id: null,
      has_cloud_key: false,
    })
    const spySetupStatus = vi.spyOn(ipc, 'getSetupStatus').mockResolvedValue({
      runtime: {
        mineru_api_found: true,
        mineru_api_path: '/Users/test/mineru-venv/bin/mineru-api',
        mineru_version: '4.5.6',
        mineru_version_ok: true,
        python_found: true,
        python_version: '3.12',
        python_ok: true,
        uv_found: true,
        onnx_ready: true,
        torch_ready: false,
        gguf_ready: true,
        mlx_ready: false,
        small_backend: 'onnx',
        vlm_engine: 'llama-cpp',
        default_tier: 'standard',
        required_models: [],
        missing_models: [],
        downloads: [],
        runtime_ready: true,
        install_hint: '',
      },
      setup: {
        completed: true,
        deferred: false,
        auto_start_mineru: true,
        mineru_choice: 'local',
        pack_choice: 'recommended',
      },
      mineru_reachable: false,
      local_ocr: true,
      show_setup: false,
    })
    const spyStartMineru = vi.spyOn(ipc, 'startMineru').mockResolvedValue({
      reachable: true,
      status: 'ok',
      endpoint: 'http://127.0.0.1:8000/v1',
    })
    const spyHealth = vi.spyOn(ipc, 'checkMineruHealth').mockResolvedValue({
      reachable: true,
      status: 'ok',
      endpoint: 'http://127.0.0.1:8000/v1',
    })
    const spyListJobs = vi.spyOn(ipc, 'listParseJobs').mockResolvedValue([])
    const spySetInterval = vi.spyOn(window, 'setInterval')

    let unmountApp: (() => void) | null = null
    try {
      const rendered = render(<App />)
      unmountApp = rendered.unmount
      // All 7 startup IPC probes fire concurrently on mount (zero sequential waterfall).
      expect(spyListBooks).toHaveBeenCalledTimes(1)
      expect(spyListExcerpts).toHaveBeenCalledTimes(1)
      expect(spyNativePdf).toHaveBeenCalledTimes(1)
      expect(spyAppInfo).toHaveBeenCalledTimes(1)
      expect(spySettings).toHaveBeenCalledTimes(1)
      expect(spyChatReadiness).toHaveBeenCalledTimes(1)
      expect(spySetupStatus).toHaveBeenCalledTimes(1)
      await act(async () => {
        await Promise.resolve()
        await Promise.resolve()
        await Promise.resolve()
      })

      expect(spyStartMineru).not.toHaveBeenCalled()
      // Health polling timer uses 15_000ms (not 4_000ms)
      const healthIntervals = spySetInterval.mock.calls.filter(([, ms]) => ms === 15_000)
      expect(healthIntervals).toHaveLength(1)
      expect(spySetInterval.mock.calls.some(([, ms]) => ms === 4000)).toBe(false)

      // 4 seconds elapsed should not poll
      await act(async () => {
        vi.advanceTimersByTime(4_000)
      })
      expect(spyHealth).toHaveBeenCalledTimes(0)

      // Switch to reader -> timer is NOT recreated and 15s tick does NOT poll health
      fireEvent.click(screen.getByRole('button', { name: '阅读' }))
      expect(spySetInterval.mock.calls.filter(([, ms]) => ms === 15_000)).toHaveLength(1)
      await act(async () => {
        vi.advanceTimersByTime(15_000)
      })
      expect(spyHealth).toHaveBeenCalledTimes(0)

      // Switch back to library -> timer still NOT recreated and next 15s tick polls once
      fireEvent.click(screen.getByRole('button', { name: '书库' }))
      expect(spySetInterval.mock.calls.filter(([, ms]) => ms === 15_000)).toHaveLength(1)
      await act(async () => {
        vi.advanceTimersByTime(15_000)
      })
      expect(spyHealth).toHaveBeenCalledTimes(1)
    } finally {
      unmountApp?.()
      vi.useRealTimers()
      delete (window as unknown as Record<string, unknown>).__TAURI_INTERNALS__
      delete (window as unknown as Record<string, unknown>).__TAURI_EVENT_PLUGIN_INTERNALS__
      spyListBooks.mockRestore()
      spyListExcerpts.mockRestore()
      spyNativePdf.mockRestore()
      spyAppInfo.mockRestore()
      spySettings.mockRestore()
      spyChatReadiness.mockRestore()
      spySetupStatus.mockRestore()
      spyStartMineru.mockRestore()
      spyHealth.mockRestore()
      spyListJobs.mockRestore()
      spySetInterval.mockRestore()
    }
  })

  it('hydrates fast local workspace state without waiting on slow getSetupStatus probe (B2)', async () => {
    ;(window as unknown as Record<string, unknown>).__TAURI_INTERNALS__ = {
      transformCallback: () => 0,
      invoke: async () => 0,
      unregisterCallback: () => {},
    }
    ;(window as unknown as Record<string, unknown>).__TAURI_EVENT_PLUGIN_INTERNALS__ = {
      unregisterListener: () => {},
    }
    let resolveSetup: ((value: Awaited<ReturnType<typeof ipc.getSetupStatus>>) => void) | null = null
    const spyListBooks = vi.spyOn(ipc, 'listBooks').mockResolvedValue([
      {
        id: 'bk_fast',
        title: 'Fast Hydrated Paper',
        authors_json: '[]',
        file_path: '/tmp/fast.pdf',
        file_sha256: 'sha',
        file_format: 'pdf',
        page_count: 5,
        last_page_idx: 0,
        parse_tier: 'standard',
        parse_mode: 'auto',
        engine_id: 'mineru_local',
        added_at: 1,
        updated_at: 1,
      },
    ])
    const spyListExcerpts = vi.spyOn(ipc, 'listExcerpts').mockResolvedValue([])
    const spyNativePdf = vi.spyOn(ipc, 'getNativePdfAvailable').mockResolvedValue(true)
    const spyAppInfo = vi.spyOn(ipc, 'getAppInfo').mockResolvedValue({
      name: 'Folio',
      version: '0.1.0-alpha.8',
      platform: 'macos',
      arch: 'aarch64',
      target_baseline: 'M1 Pro 16GB',
      active_cloud_count: 0,
      offline_lock: true,
    })
    const spySettings = vi.spyOn(ipc, 'getSettings').mockResolvedValue({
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
      service_hub: structuredClone(FALLBACK_PRESETS.local_offline),
      setup: {
        completed: true,
        deferred: false,
        auto_start_mineru: true,
        mineru_choice: 'local',
        pack_choice: 'recommended',
      },
    })
    const spyChatReadiness = vi.spyOn(ipc, 'checkChatReadiness').mockReturnValue(new Promise(() => {}))
    const spySetupStatus = vi.spyOn(ipc, 'getSetupStatus').mockReturnValue(
      new Promise((resolve) => {
        resolveSetup = resolve
      }),
    )
    const spyListJobs = vi.spyOn(ipc, 'listParseJobs').mockResolvedValue([])

    let unmountApp: (() => void) | null = null
    try {
      const rendered = render(<App />)
      unmountApp = rendered.unmount
      // Books and offline lock hydrate immediately even while getSetupStatus & checkChatReadiness are pending.
      expect(await screen.findByText('Fast Hydrated Paper')).toBeInTheDocument()
      expect(screen.getByTestId('offline-lock-status')).toHaveTextContent(STATUS_COPY.offlineLockOn)
      expect(resolveSetup).not.toBeNull()
    } finally {
      unmountApp?.()
      delete (window as unknown as Record<string, unknown>).__TAURI_INTERNALS__
      delete (window as unknown as Record<string, unknown>).__TAURI_EVENT_PLUGIN_INTERNALS__
      spyListBooks.mockRestore()
      spyListExcerpts.mockRestore()
      spyNativePdf.mockRestore()
      spyAppInfo.mockRestore()
      spySettings.mockRestore()
      spyChatReadiness.mockRestore()
      spySetupStatus.mockRestore()
      spyListJobs.mockRestore()
    }
  })

  it('QuickRoutingPopover exposes all 8 capabilities outside Settings, respects offline lock, and jumps to Settings Routing tab (R1.3)', async () => {
    render(<App />)

    // Trigger is accessible from Library (non-settings view)
    const trigger = screen.getByTestId('quick-routing-trigger')
    fireEvent.click(trigger)

    for (const cap of [
      'ocr',
      'chat',
      'vision_qa',
      'translation',
      'embedding',
      'reranker',
      'dictionary',
      'postprocess',
    ] as const) {
      expect(await screen.findByTestId(`quick-route-row-${cap}`)).toBeInTheDocument()
      expect(screen.getByTestId(`quick-route-select-${cap}`)).toBeInTheDocument()
    }

    // Switch translation to keyless Google Translate in preview mode
    fireEvent.click(screen.getByTestId('quick-route-select-translation'))
    const googleOpt = await screen.findByRole('option', { name: /Google 翻译/ })
    fireEvent.pointerDown(googleOpt)
    fireEvent.mouseDown(googleOpt)
    fireEvent.pointerUp(googleOpt)
    fireEvent.mouseUp(googleOpt)
    fireEvent.click(googleOpt)

    await waitFor(() => {
      expect(screen.getByTestId('cloud-count-badge')).toHaveTextContent('云端 1 项')
    })

    // Turn on offline lock (which closes the popover on outside click), then reopen popover -> cloud options are disabled
    fireEvent.click(screen.getByRole('switch', { name: STATUS_COPY.offlineLockToggle }))
    fireEvent.click(trigger)
    fireEvent.click(await screen.findByTestId('quick-route-select-translation'))
    const disabledGoogleOpt = await screen.findByRole('option', { name: /Google 翻译/ })
    expect(disabledGoogleOpt).toHaveAttribute('aria-disabled', 'true')
    fireEvent.keyDown(disabledGoogleOpt, { key: 'Escape' })

    // Footer button opens Settings -> Routing tab
    fireEvent.click(screen.getByTestId('quick-routing-open-settings'))
    expect(await screen.findByRole('heading', { name: '服务与模型' })).toBeInTheDocument()
    expect(screen.getByTestId('settings-tab-routing')).toHaveAttribute('aria-selected', 'true')
  })

  it('wires R1.8 translation end-to-end: sourceLang=auto, default target=auto, explicit target selection, and one-click google_translate_free switch', async () => {
    ;(window as unknown as Record<string, unknown>).__TAURI_INTERNALS__ = {
      transformCallback: () => 0,
      invoke: async () => 0,
      unregisterCallback: () => {},
    }
    ;(window as unknown as Record<string, unknown>).__TAURI_EVENT_PLUGIN_INTERNALS__ = {
      unregisterListener: () => {},
    }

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
        view_mode: 'reflow',
      },
      service_hub: structuredClone(FALLBACK_PRESETS.hybrid_fast),
      setup: {
        completed: true,
        deferred: false,
        auto_start_mineru: true,
        mineru_choice: 'local',
        pack_choice: 'recommended',
      },
    }

    const book: BookRecord = {
      id: 'bk_trans',
      title: 'Attention Paper',
      authors_json: '["Vaswani"]',
      file_path: '/tmp/attention.pdf',
      file_format: 'pdf',
      file_sha256: 'h_trans',
      page_count: 1,
      parse_tier: 'standard',
      parse_mode: 'balanced',
      last_page_idx: 0,
      added_at: 1_700_000_000_000,
      updated_at: 1_700_000_000_000,
    }
    const block: ParsedBlockRow = {
      id: 'blk_1',
      book_id: 'bk_trans',
      page_idx: 0,
      block_index: 0,
      block_type: 'paragraph',
      text: 'The dominant sequence transduction models are based on complex recurrent networks.',
      tokenized_text: 'the dominant sequence transduction models',
      latex: null,
      bbox_json: '[0.1,0.1,0.9,0.2]',
    }

    const spyListBooks = vi.spyOn(ipc, 'listBooks').mockResolvedValue([book])
    const spyListExcerpts = vi.spyOn(ipc, 'listExcerpts').mockResolvedValue([])
    const spyNativePdf = vi.spyOn(ipc, 'getNativePdfAvailable').mockResolvedValue(false)
    const spyAppInfo = vi.spyOn(ipc, 'getAppInfo').mockResolvedValue({
      name: 'Folio',
      version: '0.1.0-alpha.8',
      platform: 'macos',
      arch: 'aarch64',
      target_baseline: 'M1 Pro 16GB',
      active_cloud_count: 0,
      offline_lock: false,
    })
    const spySettings = vi
      .spyOn(ipc, 'getSettings')
      .mockImplementation(async () => structuredClone(persistedSettings))
    const spySaveSettings = vi.spyOn(ipc, 'saveSettings').mockImplementation(async (next) => {
      persistedSettings = structuredClone(next)
      return structuredClone(persistedSettings)
    })
    const spyProviders = vi
      .spyOn(ipc, 'listProviders')
      .mockResolvedValue(structuredClone(FALLBACK_PROVIDERS))
    const spyChatReadiness = vi.spyOn(ipc, 'checkChatReadiness').mockResolvedValue({
      configured: true,
      provider_id: 'omlx',
      model_id: 'Qwen3.5-4B',
      has_cloud_key: false,
    })
    const spySetupStatus = vi.spyOn(ipc, 'getSetupStatus').mockResolvedValue({
      runtime: {
        mineru_api_found: true,
        mineru_api_path: '/usr/local/bin/mineru-api',
        mineru_version: '4.5.6',
        mineru_version_ok: true,
        python_found: true,
        python_version: '3.12',
        python_ok: true,
        uv_found: true,
        onnx_ready: true,
        torch_ready: false,
        gguf_ready: true,
        mlx_ready: false,
        small_backend: 'onnx',
        vlm_engine: 'llama-cpp',
        default_tier: 'standard',
        required_models: [],
        missing_models: [],
        downloads: [],
        runtime_ready: true,
        install_hint: '',
      },
      setup: {
        completed: true,
        deferred: false,
        auto_start_mineru: true,
        mineru_choice: 'local',
        pack_choice: 'recommended',
      },
      mineru_reachable: true,
      local_ocr: true,
      show_setup: false,
    })
    const spyListJobs = vi.spyOn(ipc, 'listParseJobs').mockResolvedValue([])
    const spyGetBlocks = vi.spyOn(ipc, 'getBookBlocks').mockResolvedValue([block])
    const spyToc = vi.spyOn(ipc, 'getBookToc').mockResolvedValue([])
    const spySnaps = vi.spyOn(ipc, 'listPageSnapshots').mockResolvedValue([])
    const spyConvs = vi.spyOn(ipc, 'listConversations').mockResolvedValue([])
    const spyViewport = vi.spyOn(ipc, 'updateViewportPriority').mockResolvedValue(undefined)
    const spyTranslate = vi.spyOn(ipc, 'translateBlocks').mockResolvedValue([
      {
        block_id: 'blk_1',
        source_text: block.text,
        translated_text: '主流的序列转导模型基于复杂的循环网络。',
        from_cache: false,
        shield_fallback: false,
      },
    ])

    const origClientHeight = Object.getOwnPropertyDescriptor(HTMLElement.prototype, 'clientHeight')
    const origOffsetHeight = Object.getOwnPropertyDescriptor(HTMLElement.prototype, 'offsetHeight')
    const origScrollHeight = Object.getOwnPropertyDescriptor(HTMLElement.prototype, 'scrollHeight')
    const rectSpy = vi.spyOn(HTMLElement.prototype, 'getBoundingClientRect').mockReturnValue({
      x: 0,
      y: 0,
      width: 800,
      height: 120,
      top: 0,
      left: 0,
      bottom: 120,
      right: 800,
      toJSON: () => {},
    })
    Object.defineProperty(HTMLElement.prototype, 'clientHeight', {
      configurable: true,
      get: () => 800,
    })
    Object.defineProperty(HTMLElement.prototype, 'offsetHeight', {
      configurable: true,
      get: () => 120,
    })
    Object.defineProperty(HTMLElement.prototype, 'scrollHeight', {
      configurable: true,
      get: () => 800,
    })

    let unmountApp: (() => void) | null = null
    try {
      const rendered = render(<App />)
      unmountApp = rendered.unmount

      // Open book from library
      await screen.findByText('Attention Paper')
      fireEvent.click(screen.getByRole('button', { name: '打开阅读' }))
      await screen.findByRole('button', { name: '切换双语对照' })

      // Enable bilingual translation -> calls translateBlocks with sourceLang='auto', targetLang='auto'
      fireEvent.click(screen.getByRole('button', { name: '切换双语对照' }))
      await waitFor(() => {
        expect(spyTranslate).toHaveBeenCalledWith(
          'bk_trans',
          [expect.objectContaining({ block_id: 'blk_1' })],
          'auto',
          'auto',
        )
      })

      // Select explicit target language 'ja' -> persists and re-translates with targetLang='ja'
      fireEvent.click(screen.getByTestId('translation-target-lang-select'))
      const jaOption = await screen.findByRole('option', { name: '日语' })
      fireEvent.pointerDown(jaOption)
      fireEvent.mouseDown(jaOption)
      fireEvent.pointerUp(jaOption)
      fireEvent.mouseUp(jaOption)
      fireEvent.click(jaOption)

      await waitFor(() => {
        expect(persistedSettings.service_hub.translation_target_lang).toBe('ja')
        expect(spyTranslate).toHaveBeenCalledWith(
          'bk_trans',
          [expect.objectContaining({ block_id: 'blk_1' })],
          'auto',
          'ja',
        )
      })

      // One-click switch to keyless Google Translate
      fireEvent.click(screen.getByTestId('use-google-free-translate-btn'))
      await waitFor(() => {
        const transRoute = persistedSettings.service_hub.routes.find(
          (r) => r.capability === 'translation',
        )
        expect(transRoute?.provider_id).toBe('google_translate_free')
        expect(transRoute?.target).toBe('cloud')
      })
    } finally {
      unmountApp?.()
      rectSpy.mockRestore()
      if (origClientHeight) {
        Object.defineProperty(HTMLElement.prototype, 'clientHeight', origClientHeight)
      }
      if (origOffsetHeight) {
        Object.defineProperty(HTMLElement.prototype, 'offsetHeight', origOffsetHeight)
      }
      if (origScrollHeight) {
        Object.defineProperty(HTMLElement.prototype, 'scrollHeight', origScrollHeight)
      }
      delete (window as unknown as Record<string, unknown>).__TAURI_INTERNALS__
      delete (window as unknown as Record<string, unknown>).__TAURI_EVENT_PLUGIN_INTERNALS__
      spyListBooks.mockRestore()
      spyListExcerpts.mockRestore()
      spyNativePdf.mockRestore()
      spyAppInfo.mockRestore()
      spySettings.mockRestore()
      spySaveSettings.mockRestore()
      spyProviders.mockRestore()
      spyChatReadiness.mockRestore()
      spySetupStatus.mockRestore()
      spyListJobs.mockRestore()
      spyGetBlocks.mockRestore()
      spyToc.mockRestore()
      spySnaps.mockRestore()
      spyConvs.mockRestore()
      spyViewport.mockRestore()
      spyTranslate.mockRestore()
    }
  })
})

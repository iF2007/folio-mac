import { act, fireEvent, render, screen, waitFor, within } from '@testing-library/react'
import { describe, expect, it, vi } from 'vitest'
import {
  FALLBACK_MODELS,
  FALLBACK_PRESETS,
  FALLBACK_PROVIDERS,
} from './features/settings/defaults'
import App from './App'
import {
  MODEL_SOURCE_META,
  NAV_ITEMS,
  PYPI_MIRROR_META,
  SECTION_EMPTY_STATES,
  SERVICE_HUB_COPY,
  SETUP_COPY,
  STATUS_COPY,
  TIER_META,
} from './lib/copy'
import { BANNED_COPY_WORDS, EXCLUDED_SCOPE_TERMS } from './test/copyPolicies'
import { ipc, type AppSettings } from './lib/ipc'

function assertCleanCopy(text: string, label: string) {
  for (const banned of BANNED_COPY_WORDS) {
    expect(text, `[${label}] found banned word: ${banned}`).not.toContain(banned)
  }
  for (const excluded of EXCLUDED_SCOPE_TERMS) {
    expect(text, `[${label}] found excluded term: ${excluded}`).not.toContain(excluded)
  }
}

describe('Quiet Atelier Shell', () => {
  it('renders the four rail navigation items plus the sidebar collapse toggle', () => {
    render(<App />)
    const nav = screen.getByRole('navigation', { name: '主导航' })
    const buttons = within(nav).getAllByRole('button')
    expect(buttons.map((b) => b.getAttribute('aria-label'))).toEqual([
      '资源库',
      '阅读',
      '摘录',
      '设置',
      '收起主导航栏',
    ])
  })

  it('switches active section when rail buttons are clicked', async () => {
    render(<App />)
    fireEvent.click(screen.getByRole('button', { name: '设置' }))
    expect(await screen.findByRole('heading', { name: '服务与模型' })).toBeInTheDocument()

    fireEvent.click(screen.getByRole('button', { name: '摘录' }))
    expect(await screen.findByRole('heading', { name: '摘录' })).toBeInTheDocument()
  })

  it('defaults to dark theme and switches via the unified theme dropdown menu', async () => {
    render(<App />)
    expect(document.documentElement.dataset.theme).toBe('dark')
    const toggle = screen.getByTestId('theme-toggle')
    expect(toggle).toHaveTextContent('深色')

    fireEvent.click(toggle)
    const lightMenu = await screen.findByTestId('theme-menu')
    fireEvent.click(within(lightMenu).getByTestId('theme-option-light'))
    expect(document.documentElement.dataset.theme).toBe('light')
    expect(toggle).toHaveTextContent('浅色')
    expect(
      document.querySelector('meta[name="color-scheme"]')?.getAttribute('content'),
    ).toBe('light')

    fireEvent.click(toggle)
    const sysMenu = await screen.findByTestId('theme-menu')
    fireEvent.click(within(sysMenu).getByTestId('theme-option-system'))
    expect(toggle).toHaveTextContent('跟随系统')
    expect(
      document.querySelector('meta[name="color-scheme"]')?.getAttribute('content'),
    ).toBe('light dark')
  })

  it('defaults main sidebar to expanded, toggles collapse, and persists state in localStorage', () => {
    window.localStorage.removeItem('folio-sidebar-collapsed')
    const { unmount } = render(<App />)
    const sidebar = screen.getByTestId('main-sidebar')
    expect(sidebar).toHaveAttribute('data-collapsed', 'false')
    expect(screen.getByTestId('sidebar-toggle')).toHaveAttribute('aria-expanded', 'true')

    fireEvent.click(screen.getByTestId('sidebar-toggle'))
    expect(sidebar).toHaveAttribute('data-collapsed', 'true')
    expect(window.localStorage.getItem('folio-sidebar-collapsed')).toBe('true')

    unmount()
    render(<App />)
    expect(screen.getByTestId('main-sidebar')).toHaveAttribute('data-collapsed', 'true')
    fireEvent.click(screen.getByTestId('sidebar-toggle'))
    expect(screen.getByTestId('main-sidebar')).toHaveAttribute('data-collapsed', 'false')
    expect(window.localStorage.getItem('folio-sidebar-collapsed')).toBe('false')
  })

  it('updates the top-bar offline lock without showing a cloud count', async () => {
    render(<App />)
    expect(screen.queryByText(/^云端 [0-9]+ 项$/)).not.toBeInTheDocument()
    expect(screen.getByTestId('offline-lock-status')).toHaveTextContent(
      STATUS_COPY.offlineLockOff,
    )

    await act(async () => { fireEvent.click(screen.getByRole('switch', { name: STATUS_COPY.offlineLockToggle })) })
    expect(screen.getByTestId('offline-lock-status')).toHaveTextContent(
      STATUS_COPY.offlineLockOn,
    )
  })

  it('contains zero banned AI-fluff words and zero excluded scope terms across all views & copy tables', async () => {
    const tableCopy = [
      ...NAV_ITEMS.map((item) => item.label),
      STATUS_COPY.offlineLockOn,
      STATUS_COPY.offlineLockOff,
      STATUS_COPY.offlineBlocked('api.deepseek.com'),
      STATUS_COPY.desktopDisconnected,
      ...Object.values(SECTION_EMPTY_STATES).flatMap((s) => [
        s.heading,
        s.description,
        s.actionLabel,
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
      version: '0.1.1-alpha.6',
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
      service_hub: {
        ...structuredClone(FALLBACK_PRESETS.hybrid_fast),
        routes: structuredClone(FALLBACK_PRESETS.hybrid_fast).routes.map((r) =>
          r.capability === 'ocr' ? { ...r, provider_id: 'mineru_local', model_id: 'MinerU-4.5-standard' } : r,
        ),
      },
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
      fireEvent.click(screen.getByRole('button', { name: '资源库' }))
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
      version: '0.1.1-alpha.6',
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

  it('opens QuickRoutingPopover outside Settings, lists all 8 capabilities, switches routes with persistence & refreshes setupNeeded, and navigates to Settings routing tab (R1.3)', async () => {
    ;(window as unknown as Record<string, unknown>).__TAURI_INTERNALS__ = {
      transformCallback: () => 0,
      invoke: async () => 0,
      unregisterCallback: () => {},
    }
    ;(window as unknown as Record<string, unknown>).__TAURI_EVENT_PLUGIN_INTERNALS__ = {
      unregisterListener: () => {},
    }

    let persisted = {
      theme: 'dark' as const,
      locale: 'zh-CN',
      typography: {
        font_family: 'sans' as const,
        font_size_px: 16,
        line_height: 1.75,
        measure_ch: 68,
        preload_pages: 2,
        original_dark_invert: false,
        view_mode: 'split' as const,
      },
      service_hub: {
        ...structuredClone(FALLBACK_PRESETS.hybrid_fast),
        routes: structuredClone(FALLBACK_PRESETS.hybrid_fast).routes.map((r) =>
          r.capability === 'ocr' ? { ...r, provider_id: 'mineru_local', model_id: 'MinerU-4.5-standard' } : r,
        ),
      },
      setup: {
        completed: true,
        deferred: false,
        auto_start_mineru: true,
        mineru_choice: 'local' as const,
        pack_choice: 'recommended' as const,
      },
    }

    const spyListBooks = vi.spyOn(ipc, 'listBooks').mockResolvedValue([])
    const spyListExcerpts = vi.spyOn(ipc, 'listExcerpts').mockResolvedValue([])
    const spyNativePdf = vi.spyOn(ipc, 'getNativePdfAvailable').mockResolvedValue(true)
    const spyAppInfo = vi.spyOn(ipc, 'getAppInfo').mockResolvedValue({
      name: 'Folio',
      version: '0.1.1-alpha.6',
      platform: 'macos',
      arch: 'aarch64',
      target_baseline: 'M1 Pro 16GB',
      active_cloud_count: 0,
      offline_lock: false,
    })
    const spySettings = vi.spyOn(ipc, 'getSettings').mockImplementation(async () => structuredClone(persisted))
    const spySaveSettings = vi.spyOn(ipc, 'saveSettings').mockImplementation(async (next) => {
      persisted = structuredClone(next) as typeof persisted
      return structuredClone(persisted)
    })
    const spyListProviders = vi
      .spyOn(ipc, 'listProviders')
      .mockResolvedValue(structuredClone(FALLBACK_PROVIDERS))
    const spyChatReadiness = vi.spyOn(ipc, 'checkChatReadiness').mockResolvedValue({
      configured: true,
      provider_id: 'omlx',
      model_id: null,
      has_cloud_key: false,
    })
    const spySetupStatus = vi.spyOn(ipc, 'getSetupStatus').mockImplementation(async () => {
      const localOcr = persisted.service_hub.routes.some(
        (r) =>
          r.capability === 'ocr' &&
          r.enabled &&
          r.target === 'local' &&
          r.provider_id === 'mineru_local',
      )
      return {
        runtime: {
          mineru_api_found: false,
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
          required_models: ['MinerU-4.5_models_onnx'],
          missing_models: ['MinerU-4.5_models_onnx'],
          downloads: [],
          runtime_ready: false,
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
        local_ocr: localOcr,
        show_setup: false,
      }
    })
    const spyListJobs = vi.spyOn(ipc, 'listParseJobs').mockResolvedValue([])
    const spyPresets = vi.spyOn(ipc, 'getPresets').mockResolvedValue(structuredClone(FALLBACK_PRESETS))
    const spyCatalog = vi.spyOn(ipc, 'listModelCatalog').mockResolvedValue([])
    const spyBudget = vi.spyOn(ipc, 'getMemoryBudget').mockResolvedValue({
      device_profile: 'M1 Pro 16GB',
      total_unified_memory_mb: 16_384,
      app_safe_limit_mb: 8_704,
      naive_sum_mb: 256,
      peak_active_mb: 256,
      resident_mb: 0,
      active_local_providers: ['omlx'],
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

    const selectOption = async (testId: string, label: string) => {
      const trigger = await screen.findByTestId(testId)
      fireEvent.click(trigger)
      const opt = await screen.findByRole('option', { name: label })
      fireEvent.pointerDown(opt)
      fireEvent.mouseDown(opt)
      fireEvent.pointerUp(opt)
      fireEvent.mouseUp(opt)
      fireEvent.click(opt)
    }

    let unmountApp: (() => void) | null = null
    try {
      const rendered = render(<App />)
      unmountApp = rendered.unmount

      // On Library view (outside Settings), local OCR requires setup initially
      expect(await screen.findByRole('button', { name: '配置 MinerU' })).toBeInTheDocument()

      // Open Quick Routing Popover from global header (no rerun column outside Reader -> w-[640px])
      fireEvent.click(screen.getByTestId('quick-routing-trigger'))
      const quickPopover = await screen.findByTestId('quick-routing-popover')
      expect(quickPopover.className).toContain('w-[640px]')

      // All 7 implemented capability rows are rendered; config-only postprocess is hidden
      for (const cap of [
        'ocr',
        'chat',
        'vision_qa',
        'translation',
        'embedding',
        'reranker',
        'dictionary',
      ]) {
        expect(screen.getByTestId(`quick-route-row-${cap}`)).toBeInTheDocument()
      }
      expect(screen.queryByTestId('quick-route-row-postprocess')).not.toBeInTheDocument()

      // Switching OCR to cloud persists the custom preset and clears the local setup action.
      await selectOption('quick-route-target-ocr', '云端')
      await waitFor(() => {
        expect(spySaveSettings).toHaveBeenCalled()
        expect(persisted.service_hub.preset).toBe('custom')
        expect(
          persisted.service_hub.routes.find((r) => r.capability === 'ocr')?.target,
        ).toBe('cloud')
      })
      await waitFor(() => {
        expect(screen.queryByText(/^云端 [0-9]+ 项$/)).not.toBeInTheDocument()
        expect(screen.queryByRole('button', { name: '配置 MinerU' })).not.toBeInTheDocument()
      })

      // Switch translation to cloud -> pick Google 翻译（免 API Key）
      await selectOption('quick-route-target-translation', '云端')
      await waitFor(() => {
        expect(
          persisted.service_hub.routes.find((r) => r.capability === 'translation')?.target,
        ).toBe('cloud')
      })
      await selectOption('quick-route-provider-translation', 'Google 翻译（免 API Key）')
      await waitFor(() => {
        const trRoute = persisted.service_hub.routes.find((r) => r.capability === 'translation')
        expect(trRoute?.provider_id).toBe('google_translate')
        expect(trRoute?.model_id).toBe('google-translate-free')
      })

      // Switch translation to local -> A→Z sorted local candidates pick llama_cpp first
      // (Hy-MT3-1.8B-Q8_0), then explicitly switching to oMLX keeps model_id: null
      // (never assigns embeddinggemma-2 to translation!).
      await selectOption('quick-route-target-translation', '本地')
      await waitFor(() => {
        const trRoute = persisted.service_hub.routes.find((r) => r.capability === 'translation')
        expect(trRoute?.target).toBe('local')
        expect(trRoute?.provider_id).toBe('llama_cpp')
        expect(trRoute?.model_id).toBe('Hy-MT3-1.8B-Q8_0')
      })

      await selectOption('quick-route-provider-translation', 'oMLX（本地连续批处理）')
      await waitFor(() => {
        const trRoute = persisted.service_hub.routes.find((r) => r.capability === 'translation')
        expect(trRoute?.target).toBe('local')
        expect(trRoute?.provider_id).toBe('omlx')
        expect(trRoute?.model_id).toBeNull()
      })

      // Switch chat to local -> oMLX also keeps model_id: null (never assigns embeddinggemma-2)
      await selectOption('quick-route-provider-chat', 'oMLX（本地连续批处理）')
      await waitFor(() => {
        const chatRoute = persisted.service_hub.routes.find((r) => r.capability === 'chat')
        expect(chatRoute?.provider_id).toBe('omlx')
        expect(chatRoute?.model_id).toBeNull()
      })

      // Footer link jumps directly to Settings -> 模型分配 tab
      fireEvent.click(screen.getByTestId('quick-routing-open-settings'))
      expect(await screen.findByRole('heading', { name: '服务与模型' })).toBeInTheDocument()
      expect(screen.getByTestId('settings-tab-routing')).toHaveAttribute('aria-selected', 'true')
      expect(spyHealth).not.toHaveBeenCalled()
      fireEvent.click(screen.getByTestId('settings-tab-providers'))
      await waitFor(() => {
        expect(spyHealth).toHaveBeenCalled()
      })
      await act(async () => {
        await Promise.resolve()
        await Promise.resolve()
      })
    } finally {
      unmountApp?.()
      delete (window as unknown as Record<string, unknown>).__TAURI_INTERNALS__
      delete (window as unknown as Record<string, unknown>).__TAURI_EVENT_PLUGIN_INTERNALS__
      spyListBooks.mockRestore()
      spyListExcerpts.mockRestore()
      spyNativePdf.mockRestore()
      spyAppInfo.mockRestore()
      spySettings.mockRestore()
      spySaveSettings.mockRestore()
      spyListProviders.mockRestore()
      spyChatReadiness.mockRestore()
      spySetupStatus.mockRestore()
      spyListJobs.mockRestore()
      spyPresets.mockRestore()
      spyCatalog.mockRestore()
      spyBudget.mockRestore()
      spySecrets.mockRestore()
      spyHealth.mockRestore()
    }
  })

  it('recognizes provider_overrides.custom_local.default_model as a configured chat model in syncSettingsSummary (R1.1 + R2)', async () => {
    ;(window as unknown as Record<string, unknown>).__TAURI_INTERNALS__ = {
      transformCallback: () => 0,
      invoke: async () => 0,
      unregisterCallback: () => {},
    }
    ;(window as unknown as Record<string, unknown>).__TAURI_EVENT_PLUGIN_INTERNALS__ = {
      unregisterListener: () => {},
    }

    const customHub = structuredClone(FALLBACK_PRESETS.hybrid_fast)
    customHub.routes = customHub.routes.map((r) =>
      r.capability === 'chat'
        ? { ...r, enabled: true, target: 'local', provider_id: 'custom_local', model_id: null }
        : r,
    )
    customHub.provider_overrides = {
      custom_local: {
        base_url: 'http://127.0.0.1:1234/v1',
        api_protocol: 'responses',
        default_model: 'qwen3-8b',
      },
    }

    const book = {
      id: 'bk_gw',
      title: 'Gateway Readiness Paper',
      authors_json: '[]',
      file_path: '/tmp/gw.pdf',
      file_sha256: 'sha',
      file_format: 'pdf',
      page_count: 1,
      last_page_idx: 0,
      parse_tier: 'standard',
      parse_mode: 'auto',
      engine_id: 'mineru_local',
      added_at: 1,
      updated_at: 1,
    }

    const spyListBooks = vi.spyOn(ipc, 'listBooks').mockResolvedValue([book])
    const spyListExcerpts = vi.spyOn(ipc, 'listExcerpts').mockResolvedValue([])
    const spyNativePdf = vi.spyOn(ipc, 'getNativePdfAvailable').mockResolvedValue(false)
    const spyAppInfo = vi.spyOn(ipc, 'getAppInfo').mockResolvedValue({
      name: 'Folio',
      version: '0.1.1-alpha.6',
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
        view_mode: 'reflow',
      },
      service_hub: customHub,
      setup: {
        completed: true,
        deferred: false,
        auto_start_mineru: true,
        mineru_choice: 'local',
        pack_choice: 'recommended',
      },
    })
    // Keep checkChatReadiness pending so syncSettingsSummary's local readiness logic drives UI
    const spyChatReadiness = vi.spyOn(ipc, 'checkChatReadiness').mockReturnValue(new Promise(() => {}))
    const spySetupStatus = vi.spyOn(ipc, 'getSetupStatus').mockReturnValue(new Promise(() => {}))
    const spyListJobs = vi.spyOn(ipc, 'listParseJobs').mockResolvedValue([])
    const spyGetBlocks = vi.spyOn(ipc, 'getBookBlocks').mockResolvedValue([])
    const spyNativeBlocks = vi.spyOn(ipc, 'getBookNativeBlocks').mockResolvedValue([])
    const spyToc = vi.spyOn(ipc, 'getBookToc').mockResolvedValue([])
    const spySnaps = vi.spyOn(ipc, 'listPageSnapshots').mockResolvedValue([])
    const spyConvs = vi.spyOn(ipc, 'listConversations').mockResolvedValue([])
    const spyViewport = vi.spyOn(ipc, 'updateViewportPriority').mockResolvedValue()

    let unmountApp: (() => void) | null = null
    try {
      const rendered = render(<App />)
      unmountApp = rendered.unmount

      fireEvent.click(await screen.findByRole('button', { name: '打开阅读' }))
      const toggle = await screen.findByRole('button', { name: '开关伴读面板' })
      await act(async () => {
        fireEvent.click(toggle)
        await import('./features/companion/CompanionPanel')
      })
      expect(await screen.findByTestId('companion-panel', undefined, { timeout: 5000 })).toBeInTheDocument()
      expect(screen.queryByTestId('companion-unconfigured-banner')).not.toBeInTheDocument()
      expect(screen.getByText(/custom_local · qwen3-8b/)).toBeInTheDocument()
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
      spyGetBlocks.mockRestore()
      spyNativeBlocks.mockRestore()
      spyToc.mockRestore()
      spySnaps.mockRestore()
      spyConvs.mockRestore()
      spyViewport.mockRestore()
    }
  })

  it('fetches persisted settings via ipc.getSettings before writing quick route update when desktop startup hydration is still pending', async () => {
    ;(window as unknown as Record<string, unknown>).__TAURI_INTERNALS__ = {
      transformCallback: () => 0,
      invoke: async () => 0,
      unregisterCallback: () => {},
    }
    ;(window as unknown as Record<string, unknown>).__TAURI_EVENT_PLUGIN_INTERNALS__ = {
      unregisterListener: () => {},
    }

    const persistedOnDisk = {
      theme: 'light' as const,
      locale: 'zh-CN',
      typography: {
        font_family: 'serif' as const,
        font_size_px: 19,
        line_height: 1.9,
        measure_ch: 74,
        preload_pages: 3,
        original_dark_invert: true,
        view_mode: 'reflow' as const,
      },
      service_hub: {
        ...structuredClone(FALLBACK_PRESETS.hybrid_fast),
        provider_overrides: {
          custom_local: {
            base_url: 'http://127.0.0.1:9999/v1',
            api_protocol: 'responses' as const,
            default_model: 'preserved-model',
          },
        },
      },
      proxy: {
        mode: 'custom' as const,
        protocol: 'socks5' as const,
        host: '127.0.0.1',
        port: 1080,
        username: null,
      },
    }

    let getSettingsCallCount = 0
    const spyListBooks = vi.spyOn(ipc, 'listBooks').mockResolvedValue([])
    const spyListExcerpts = vi.spyOn(ipc, 'listExcerpts').mockResolvedValue([])
    const spyNativePdf = vi.spyOn(ipc, 'getNativePdfAvailable').mockResolvedValue(true)
    const spyAppInfo = vi.spyOn(ipc, 'getAppInfo').mockResolvedValue({
      name: 'Folio',
      version: '0.1.1-alpha.6',
      platform: 'macos',
      arch: 'aarch64',
      target_baseline: 'M1 Pro 16GB',
      active_cloud_count: 0,
      offline_lock: false,
    })
    // First call (mount hydration) hangs; second call (write-path hydration) resolves with real disk settings.
    const spyGetSettings = vi.spyOn(ipc, 'getSettings').mockImplementation(() => {
      getSettingsCallCount += 1
      if (getSettingsCallCount === 1) return new Promise(() => {})
      return Promise.resolve(structuredClone(persistedOnDisk))
    })
    const spySaveSettings = vi.spyOn(ipc, 'saveSettings').mockImplementation(async (next) => next)
    const spyListProviders = vi
      .spyOn(ipc, 'listProviders')
      .mockResolvedValue(structuredClone(FALLBACK_PROVIDERS))
    const spyChatReadiness = vi.spyOn(ipc, 'checkChatReadiness').mockResolvedValue({
      configured: true,
      provider_id: 'omlx',
      model_id: null,
      has_cloud_key: false,
    })
    const spySetupStatus = vi.spyOn(ipc, 'getSetupStatus').mockReturnValue(new Promise(() => {}))
    const spyListJobs = vi.spyOn(ipc, 'listParseJobs').mockResolvedValue([])

    let unmountApp: (() => void) | null = null
    try {
      const rendered = render(<App />)
      unmountApp = rendered.unmount

      fireEvent.click(screen.getByTestId('quick-routing-trigger'))
      const targetTrigger = await screen.findByTestId('quick-route-target-ocr')
      fireEvent.click(targetTrigger)
      const cloudOpt = await screen.findByRole('option', { name: '云端' })
      fireEvent.pointerDown(cloudOpt)
      fireEvent.mouseDown(cloudOpt)
      fireEvent.pointerUp(cloudOpt)
      fireEvent.mouseUp(cloudOpt)
      fireEvent.click(cloudOpt)

      await waitFor(() => {
        expect(spySaveSettings).toHaveBeenCalledTimes(1)
      })
      const savedArg = spySaveSettings.mock.calls[0][0]
      expect(savedArg.typography.font_size_px).toBe(19)
      expect(savedArg.proxy?.mode).toBe('custom')
      expect(savedArg.service_hub.provider_overrides?.custom_local?.default_model).toBe(
        'preserved-model',
      )
      expect(
        savedArg.service_hub.routes.find((r) => r.capability === 'ocr')?.target,
      ).toBe('cloud')
      await act(async () => {
        await Promise.resolve()
        await Promise.resolve()
      })
    } finally {
      unmountApp?.()
      delete (window as unknown as Record<string, unknown>).__TAURI_INTERNALS__
      delete (window as unknown as Record<string, unknown>).__TAURI_EVENT_PLUGIN_INTERNALS__
      spyListBooks.mockRestore()
      spyListExcerpts.mockRestore()
      spyNativePdf.mockRestore()
      spyAppInfo.mockRestore()
      spyGetSettings.mockRestore()
      spySaveSettings.mockRestore()
      spyListProviders.mockRestore()
      spyChatReadiness.mockRestore()
      spySetupStatus.mockRestore()
      spyListJobs.mockRestore()
    }
  })

  it('invalidates cached translations when translation provider_overrides change (default_model / api_protocol / base_url)', async () => {
    ;(window as unknown as Record<string, unknown>).__TAURI_INTERNALS__ = {
      transformCallback: () => 0,
      invoke: async () => 0,
      unregisterCallback: () => {},
    }
    ;(window as unknown as Record<string, unknown>).__TAURI_EVENT_PLUGIN_INTERNALS__ = {
      unregisterListener: () => {},
    }
    const origOffsetHeight = Object.getOwnPropertyDescriptor(HTMLElement.prototype, 'offsetHeight')
    const origClientHeight = Object.getOwnPropertyDescriptor(HTMLElement.prototype, 'clientHeight')
    Object.defineProperty(HTMLElement.prototype, 'offsetHeight', { configurable: true, value: 800 })
    Object.defineProperty(HTMLElement.prototype, 'clientHeight', { configurable: true, value: 800 })
    const rectSpy = vi.spyOn(HTMLElement.prototype, 'getBoundingClientRect').mockReturnValue({
      x: 0,
      y: 0,
      width: 1100,
      height: 800,
      top: 0,
      left: 0,
      bottom: 800,
      right: 1100,
      toJSON: () => {},
    })

    const customHub = structuredClone(FALLBACK_PRESETS.hybrid_fast)
    customHub.routes = customHub.routes.map((r) =>
      r.capability === 'translation'
        ? { ...r, enabled: true, target: 'local', provider_id: 'custom_local', model_id: null }
        : r,
    )
    customHub.provider_overrides = {
      custom_local: {
        base_url: 'http://127.0.0.1:1234/v1',
        api_protocol: 'chat_completions',
        default_model: 'model-v1',
      },
    }
    let persisted = {
      theme: 'dark' as const,
      locale: 'zh-CN',
      typography: {
        font_family: 'sans' as const,
        font_size_px: 16,
        line_height: 1.75,
        measure_ch: 68,
        preload_pages: 2,
        original_dark_invert: false,
        view_mode: 'reflow' as const,
      },
      service_hub: customHub,
      setup: {
        completed: true,
        deferred: false,
        auto_start_mineru: true,
        mineru_choice: 'local' as const,
        pack_choice: 'recommended' as const,
      },
    }
    const book = {
      id: 'bk_ov',
      title: 'Override Re-translate Paper',
      authors_json: '[]',
      file_path: '/tmp/ov.pdf',
      file_sha256: 'sha',
      file_format: 'pdf',
      page_count: 1,
      last_page_idx: 0,
      parse_tier: 'standard',
      parse_mode: 'auto',
      engine_id: 'mineru_local',
      added_at: 1,
      updated_at: 1,
    }
    const block = {
      id: 'blk_ov_1',
      book_id: 'bk_ov',
      page_idx: 0,
      block_index: 0,
      block_type: 'text',
      bbox_json: '{"x0":0.1,"y0":0.1,"x1":0.9,"y1":0.2}',
      text: 'Hello gateway translation',
      tokenized_text: 'Hello gateway translation',
    }

    const spyListBooks = vi.spyOn(ipc, 'listBooks').mockResolvedValue([book])
    const spyListExcerpts = vi.spyOn(ipc, 'listExcerpts').mockResolvedValue([])
    const spyNativePdf = vi.spyOn(ipc, 'getNativePdfAvailable').mockResolvedValue(false)
    const spyAppInfo = vi.spyOn(ipc, 'getAppInfo').mockResolvedValue({
      name: 'Folio',
      version: '0.1.1-alpha.6',
      platform: 'macos',
      arch: 'aarch64',
      target_baseline: 'M1 Pro 16GB',
      active_cloud_count: 0,
      offline_lock: false,
    })
    const spyGetSettings = vi.spyOn(ipc, 'getSettings').mockImplementation(async () => structuredClone(persisted))
    const spySaveSettings = vi.spyOn(ipc, 'saveSettings').mockImplementation(async (next) => {
      persisted = structuredClone(next) as typeof persisted
      return structuredClone(persisted)
    })
    const spyPresets = vi.spyOn(ipc, 'getPresets').mockResolvedValue(structuredClone(FALLBACK_PRESETS))
    const spyProviders = vi.spyOn(ipc, 'listProviders').mockResolvedValue(structuredClone(FALLBACK_PROVIDERS))
    const spyCatalog = vi.spyOn(ipc, 'listModelCatalog').mockResolvedValue([])
    const spyBudget = vi.spyOn(ipc, 'getMemoryBudget').mockResolvedValue({
      device_profile: 'M1 Pro 16GB',
      total_unified_memory_mb: 16_384,
      app_safe_limit_mb: 8_704,
      naive_sum_mb: 256,
      peak_active_mb: 256,
      resident_mb: 0,
      active_local_providers: ['omlx'],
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
    const spyChatReadiness = vi.spyOn(ipc, 'checkChatReadiness').mockResolvedValue({
      configured: true,
      provider_id: 'omlx',
      model_id: null,
      has_cloud_key: false,
    })
    const spySetupStatus = vi.spyOn(ipc, 'getSetupStatus').mockReturnValue(new Promise(() => {}))
    const spyListJobs = vi.spyOn(ipc, 'listParseJobs').mockResolvedValue([])
    const spyGetBlocks = vi.spyOn(ipc, 'getBookBlocks').mockResolvedValue([block])
    const spyToc = vi.spyOn(ipc, 'getBookToc').mockResolvedValue([])
    const spySnaps = vi.spyOn(ipc, 'listPageSnapshots').mockResolvedValue([])
    const spyConvs = vi.spyOn(ipc, 'listConversations').mockResolvedValue([])
    const spyViewport = vi.spyOn(ipc, 'updateViewportPriority').mockResolvedValue()
    let trCall = 0
    const spyTranslate = vi.spyOn(ipc, 'translateBlocks').mockImplementation(async () => {
      trCall += 1
      return [
        {
          block_id: 'blk_ov_1',
          source_text: 'Hello gateway translation',
          translated_text: `译文版本 ${trCall}`,
          from_cache: false,
          shield_fallback: false,
        },
      ]
    })

    let unmountApp: (() => void) | null = null
    try {
      const rendered = render(<App />)
      unmountApp = rendered.unmount

      fireEvent.click(await screen.findByRole('button', { name: '打开阅读' }))
      expect(await screen.findByText('Hello gateway translation')).toBeInTheDocument()
      fireEvent.click(screen.getByRole('button', { name: '切换双语对照' }))
      expect(await screen.findByText('译文版本 1')).toBeInTheDocument()

      // Change custom_local override default_model in Settings -> Providers -> Save
      fireEvent.click(screen.getByRole('button', { name: '设置' }))
      fireEvent.click(await screen.findByTestId('settings-tab-providers'))
      fireEvent.click(await screen.findByTestId('provider-tab-custom_local'))
      const modelInput = await screen.findByTestId('custom-gateway-model-input')
      fireEvent.change(modelInput, { target: { value: 'model-v2' } })
      fireEvent.click(screen.getByRole('button', { name: '保存配置' }))

      await waitFor(() => {
        expect(persisted.service_hub.provider_overrides?.custom_local?.default_model).toBe(
          'model-v2',
        )
      })

      // Return to Reader -> stale translation was cleared and immediately re-translated
      fireEvent.click(screen.getByRole('button', { name: '阅读' }))
      expect(await screen.findByText('译文版本 2')).toBeInTheDocument()
      expect(spyTranslate).toHaveBeenCalledTimes(2)
    } finally {
      unmountApp?.()
      if (origOffsetHeight) Object.defineProperty(HTMLElement.prototype, 'offsetHeight', origOffsetHeight)
      else delete (HTMLElement.prototype as unknown as Record<string, unknown>).offsetHeight
      if (origClientHeight) Object.defineProperty(HTMLElement.prototype, 'clientHeight', origClientHeight)
      else delete (HTMLElement.prototype as unknown as Record<string, unknown>).clientHeight
      rectSpy.mockRestore()
      delete (window as unknown as Record<string, unknown>).__TAURI_INTERNALS__
      delete (window as unknown as Record<string, unknown>).__TAURI_EVENT_PLUGIN_INTERNALS__
      spyListBooks.mockRestore()
      spyListExcerpts.mockRestore()
      spyNativePdf.mockRestore()
      spyAppInfo.mockRestore()
      spyGetSettings.mockRestore()
      spySaveSettings.mockRestore()
      spyPresets.mockRestore()
      spyProviders.mockRestore()
      spyCatalog.mockRestore()
      spyBudget.mockRestore()
      spySecrets.mockRestore()
      spyHealth.mockRestore()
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

  it('auto-selects OvisOCR3-Q4_K_M in QuickRoutingPopover, shows OvisOCR 3.0 readiness in LibraryView without MinerU setup dialog, and opens ovis_ocr3 settings on pill click', async () => {
    ;(window as unknown as Record<string, unknown>).__TAURI_INTERNALS__ = {
      transformCallback: () => 0,
      invoke: async () => 0,
      unregisterCallback: () => {},
    }
    ;(window as unknown as Record<string, unknown>).__TAURI_EVENT_PLUGIN_INTERNALS__ = {
      unregisterListener: () => {},
    }

    const ovisHub = structuredClone(FALLBACK_PRESETS.hybrid_fast)
    ovisHub.routes = ovisHub.routes.map((r) =>
      r.capability === 'ocr'
        ? {
            ...r,
            enabled: true,
            target: 'local',
            provider_id: 'ovis_ocr3',
            model_id: 'OvisOCR3-Q4_K_M',
          }
        : r,
    )
    let persisted = {
      theme: 'dark' as const,
      locale: 'zh-CN',
      typography: {
        font_family: 'sans' as const,
        font_size_px: 16,
        line_height: 1.75,
        measure_ch: 68,
        preload_pages: 2,
        original_dark_invert: false,
        view_mode: 'split' as const,
      },
      service_hub: ovisHub,
      setup: {
        completed: false,
        deferred: false,
        auto_start_mineru: true,
        mineru_choice: 'local' as const,
        pack_choice: 'recommended' as const,
      },
    }
    let ovisInstalled = false

    const spyListBooks = vi.spyOn(ipc, 'listBooks').mockResolvedValue([])
    const spyListExcerpts = vi.spyOn(ipc, 'listExcerpts').mockResolvedValue([])
    const spyNativePdf = vi.spyOn(ipc, 'getNativePdfAvailable').mockResolvedValue(true)
    const spyAppInfo = vi.spyOn(ipc, 'getAppInfo').mockResolvedValue({
      name: 'Folio',
      version: '0.1.1-alpha.6',
      platform: 'macos',
      arch: 'aarch64',
      target_baseline: 'M1 Pro 16GB',
      active_cloud_count: 0,
      offline_lock: false,
    })
    const spyGetSettings = vi
      .spyOn(ipc, 'getSettings')
      .mockImplementation(async () => structuredClone(persisted))
    const spySaveSettings = vi.spyOn(ipc, 'saveSettings').mockImplementation(async (next) => {
      persisted = structuredClone(next) as typeof persisted
      return structuredClone(persisted)
    })
    const spyPresets = vi
      .spyOn(ipc, 'getPresets')
      .mockResolvedValue(structuredClone(FALLBACK_PRESETS))
    const spyProviders = vi
      .spyOn(ipc, 'listProviders')
      .mockResolvedValue(structuredClone(FALLBACK_PROVIDERS))
    const spyCatalog = vi.spyOn(ipc, 'listModelCatalog').mockImplementation(async () =>
      FALLBACK_MODELS.map((m) =>
        m.entry.id === 'OvisOCR3-GGUF' ? { ...m, installed: ovisInstalled } : m,
      ),
    )
    const spyBudget = vi.spyOn(ipc, 'getMemoryBudget').mockResolvedValue({
      device_profile: 'M1 Pro 16GB',
      total_unified_memory_mb: 16_384,
      app_safe_limit_mb: 8_704,
      naive_sum_mb: 1_670,
      peak_active_mb: 1_670,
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
    const spyChatReadiness = vi.spyOn(ipc, 'checkChatReadiness').mockResolvedValue({
      configured: true,
      provider_id: 'omlx',
      model_id: null,
      has_cloud_key: false,
    })
    // Even if backend reports show_setup=true & MinerU missing, App must NOT pop MinerU SetupDialog when ovis_ocr3 is routed
    const spySetupStatus = vi.spyOn(ipc, 'getSetupStatus').mockResolvedValue({
      runtime: {
        mineru_api_found: false,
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
        required_models: ['MinerU-4.5_models_onnx'],
        missing_models: ['MinerU-4.5_models_onnx'],
        downloads: [],
        runtime_ready: false,
        install_hint: '',
      },
      setup: {
        completed: false,
        deferred: false,
        auto_start_mineru: true,
        mineru_choice: 'local',
        pack_choice: 'recommended',
      },
      mineru_reachable: false,
      local_ocr: true,
      show_setup: true,
    })
    const spyListJobs = vi.spyOn(ipc, 'listParseJobs').mockResolvedValue([])

    const selectOption = async (testId: string, label: string) => {
      const trigger = await screen.findByTestId(testId)
      fireEvent.click(trigger)
      const opt = await screen.findByRole('option', { name: label })
      fireEvent.pointerDown(opt)
      fireEvent.mouseDown(opt)
      fireEvent.pointerUp(opt)
      fireEvent.mouseUp(opt)
      fireEvent.click(opt)
    }

    let unmountApp: (() => void) | null = null
    try {
      const rendered = render(<App />)
      unmountApp = rendered.unmount

      // The missing-model action opens the OvisOCR configuration.
      const pill = await screen.findByTestId('ocr-readiness-pill')
      expect(pill).toHaveTextContent('缺少 OCR 模型')
      expect(screen.queryByTestId('setup-dialog')).not.toBeInTheDocument()
      expect(screen.queryByRole('button', { name: '配置 MinerU' })).not.toBeInTheDocument()

      // Clicking the OvisOCR 3.0 readiness pill navigates directly to Settings -> Providers -> ovis_ocr3
      fireEvent.click(pill)
      expect(await screen.findByTestId('provider-editor-ovis_ocr3')).toBeInTheDocument()

      // Switch back to Library, then test QuickRoutingPopover switching MinerU -> OvisOCR 3.0 auto-selects OvisOCR3-Q4_K_M
      fireEvent.click(screen.getByRole('button', { name: '资源库' }))
      fireEvent.click(screen.getByTestId('quick-routing-trigger'))
      await selectOption('quick-route-provider-ocr', 'MinerU 4.5.6（本地 ONNX）')
      await waitFor(() => {
        const ocrRoute = persisted.service_hub.routes.find((r) => r.capability === 'ocr')
        expect(ocrRoute?.provider_id).toBe('mineru_local')
        expect(ocrRoute?.model_id).toBe('MinerU-4.5-standard')
      })
      expect(await screen.findByRole('button', { name: '配置 MinerU' })).toBeInTheDocument()

      // Mark OvisOCR3-GGUF as installed and switch back to OvisOCR 3.0 via QuickRoutingPopover
      ovisInstalled = true
      await selectOption('quick-route-provider-ocr', 'OvisOCR 3.0（本地 Metal）')
      await waitFor(() => {
        const ocrRoute = persisted.service_hub.routes.find((r) => r.capability === 'ocr')
        expect(ocrRoute?.provider_id).toBe('ovis_ocr3')
        expect(ocrRoute?.model_id).toBe('OvisOCR3-Q4_K_M')
      })
      await waitFor(() => expect(screen.queryByTestId('readiness-strip')).not.toBeInTheDocument())

      // A cloud route has no local OCR setup action.
      await selectOption('quick-route-target-ocr', '云端')
      await waitFor(() => {
        const ocrRoute = persisted.service_hub.routes.find((r) => r.capability === 'ocr')
        expect(ocrRoute?.target).toBe('cloud')
      })
      await waitFor(() => {
        expect(screen.queryByTestId('ocr-readiness-pill')).not.toBeInTheDocument()
      })
      expect(screen.queryByRole('button', { name: 'MinerU 服务不可达，查看配置' })).not.toBeInTheDocument()
    } finally {
      unmountApp?.()
      delete (window as unknown as Record<string, unknown>).__TAURI_INTERNALS__
      delete (window as unknown as Record<string, unknown>).__TAURI_EVENT_PLUGIN_INTERNALS__
      spyListBooks.mockRestore()
      spyListExcerpts.mockRestore()
      spyNativePdf.mockRestore()
      spyAppInfo.mockRestore()
      spyGetSettings.mockRestore()
      spySaveSettings.mockRestore()
      spyPresets.mockRestore()
      spyProviders.mockRestore()
      spyCatalog.mockRestore()
      spyBudget.mockRestore()
      spySecrets.mockRestore()
      spyHealth.mockRestore()
      spyChatReadiness.mockRestore()
      spySetupStatus.mockRestore()
      spyListJobs.mockRestore()
    }
  })

  it('skips 15s checkMineruHealth polling and avoids MinerU small_only formula-upgrade clamping when ovis_ocr3 is routed', async () => {
    vi.useFakeTimers()
    ;(window as unknown as Record<string, unknown>).__TAURI_INTERNALS__ = {
      transformCallback: () => 0,
      invoke: async () => 0,
      unregisterCallback: () => {},
    }
    ;(window as unknown as Record<string, unknown>).__TAURI_EVENT_PLUGIN_INTERNALS__ = {
      unregisterListener: () => {},
    }
    const origOffsetHeight = Object.getOwnPropertyDescriptor(HTMLElement.prototype, 'offsetHeight')
    const origClientHeight = Object.getOwnPropertyDescriptor(HTMLElement.prototype, 'clientHeight')
    Object.defineProperty(HTMLElement.prototype, 'offsetHeight', { configurable: true, value: 800 })
    Object.defineProperty(HTMLElement.prototype, 'clientHeight', { configurable: true, value: 800 })
    const rectSpy = vi.spyOn(HTMLElement.prototype, 'getBoundingClientRect').mockReturnValue({
      x: 0,
      y: 0,
      width: 1100,
      height: 800,
      top: 0,
      left: 0,
      bottom: 800,
      right: 1100,
      toJSON: () => {},
    })

    const ovisHub = structuredClone(FALLBACK_PRESETS.hybrid_fast)
    ovisHub.routes = ovisHub.routes.map((r) =>
      r.capability === 'ocr'
        ? {
            ...r,
            enabled: true,
            target: 'local',
            provider_id: 'ovis_ocr3',
            model_id: 'OvisOCR3-Q4_K_M',
          }
        : r,
    )
    const book = {
      id: 'bk_ovis_eq',
      title: 'Ovis Formula Paper',
      authors_json: '[]',
      file_path: '/tmp/ovis_eq.pdf',
      file_sha256: 'sha',
      file_format: 'pdf',
      page_count: 1,
      last_page_idx: 0,
      parse_tier: 'flash',
      parse_mode: 'auto',
      engine_id: 'ovis_ocr3',
      added_at: 1,
      updated_at: 1,
    }
    const eqBlock = {
      id: 'eq_ovis_0',
      book_id: 'bk_ovis_eq',
      page_idx: 0,
      block_index: 0,
      block_type: 'equation',
      bbox_json: '{"x0":0.1,"y0":0.1,"x1":0.9,"y1":0.25}',
      text: '',
      tokenized_text: '',
      latex: null,
      image_path: 'images/eq_0.webp',
    }
    const ovisSettings = {
      theme: 'dark' as const,
      locale: 'zh-CN',
      typography: {
        font_family: 'sans' as const,
        font_size_px: 16,
        line_height: 1.75,
        measure_ch: 68,
        preload_pages: 2,
        original_dark_invert: false,
        view_mode: 'reflow' as const,
      },
      service_hub: ovisHub,
      setup: {
        completed: true,
        deferred: false,
        auto_start_mineru: true,
        mineru_choice: 'local' as const,
        pack_choice: 'small_only' as const,
      },
    }

    const spyListBooks = vi.spyOn(ipc, 'listBooks').mockResolvedValue([book])
    const spyListExcerpts = vi.spyOn(ipc, 'listExcerpts').mockResolvedValue([])
    const spyNativePdf = vi.spyOn(ipc, 'getNativePdfAvailable').mockResolvedValue(false)
    const spyAppInfo = vi.spyOn(ipc, 'getAppInfo').mockResolvedValue({
      name: 'Folio',
      version: '0.1.1-alpha.6',
      platform: 'macos',
      arch: 'aarch64',
      target_baseline: 'M1 Pro 16GB',
      active_cloud_count: 0,
      offline_lock: false,
    })
    const spyGetSettings = vi.spyOn(ipc, 'getSettings').mockResolvedValue(ovisSettings)
    const spyCatalog = vi.spyOn(ipc, 'listModelCatalog').mockResolvedValue(
      FALLBACK_MODELS.map((m) =>
        m.entry.id === 'OvisOCR3-GGUF' ? { ...m, installed: true } : m,
      ),
    )
    const spyChatReadiness = vi.spyOn(ipc, 'checkChatReadiness').mockResolvedValue({
      configured: true,
      provider_id: 'omlx',
      model_id: null,
      has_cloud_key: false,
    })
    const spySetupStatus = vi.spyOn(ipc, 'getSetupStatus').mockResolvedValue({
      runtime: {
        mineru_api_found: false,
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
        default_tier: 'basic',
        required_models: [],
        missing_models: [],
        downloads: [],
        runtime_ready: false,
        install_hint: '',
      },
      setup: ovisSettings.setup,
      mineru_reachable: false,
      local_ocr: false,
      show_setup: false,
    })
    const spyHealth = vi.spyOn(ipc, 'checkMineruHealth').mockResolvedValue({
      reachable: false,
      status: 'stopped',
      endpoint: 'http://127.0.0.1:8000/v1',
    })
    const spyListJobs = vi.spyOn(ipc, 'listParseJobs').mockResolvedValue([])
    const spyGetBlocks = vi.spyOn(ipc, 'getBookBlocks').mockResolvedValue([eqBlock])
    const spyToc = vi.spyOn(ipc, 'getBookToc').mockResolvedValue([])
    const spySnaps = vi.spyOn(ipc, 'listPageSnapshots').mockResolvedValue([])
    const spyConvs = vi.spyOn(ipc, 'listConversations').mockResolvedValue([])
    const spyViewport = vi.spyOn(ipc, 'updateViewportPriority').mockResolvedValue()
    const spyReparse = vi.spyOn(ipc, 'reparsePage').mockResolvedValue({
      blocks: [eqBlock],
      snapshots: [],
      engine_id: 'ovis_ocr3',
      tier: 'standard',
    })

    let unmountApp: (() => void) | null = null
    try {
      const rendered = render(<App />)
      unmountApp = rendered.unmount

      await act(async () => {
        await Promise.resolve()
        await Promise.resolve()
        await Promise.resolve()
        await Promise.resolve()
      })

      expect(screen.queryByTestId('readiness-strip')).not.toBeInTheDocument()

      // Advance past multiple 15s polling windows on Library -> checkMineruHealth must NEVER fire
      await act(async () => {
        vi.advanceTimersByTime(45_000)
      })
      expect(spyHealth).toHaveBeenCalledTimes(0)

      // Open book in Reader -> even though legacy MinerU setup.pack_choice is 'small_only',
      // formula upgrade under ovis_ocr3 must request 'standard' (not clamped to 'basic').
      vi.useRealTimers()
      fireEvent.click(await screen.findByRole('button', { name: '打开阅读' }))
      const upgradeBtn = await screen.findByRole('button', { name: '升档重排' })
      fireEvent.click(upgradeBtn)
      await waitFor(() => {
        expect(spyReparse).toHaveBeenCalledWith('bk_ovis_eq', 0, 'standard', 'auto')
      })
    } finally {
      unmountApp?.()
      vi.useRealTimers()
      if (origOffsetHeight) Object.defineProperty(HTMLElement.prototype, 'offsetHeight', origOffsetHeight)
      else delete (HTMLElement.prototype as unknown as Record<string, unknown>).offsetHeight
      if (origClientHeight) Object.defineProperty(HTMLElement.prototype, 'clientHeight', origClientHeight)
      else delete (HTMLElement.prototype as unknown as Record<string, unknown>).clientHeight
      rectSpy.mockRestore()
      delete (window as unknown as Record<string, unknown>).__TAURI_INTERNALS__
      delete (window as unknown as Record<string, unknown>).__TAURI_EVENT_PLUGIN_INTERNALS__
      spyListBooks.mockRestore()
      spyListExcerpts.mockRestore()
      spyNativePdf.mockRestore()
      spyAppInfo.mockRestore()
      spyGetSettings.mockRestore()
      spyCatalog.mockRestore()
      spyChatReadiness.mockRestore()
      spySetupStatus.mockRestore()
      spyHealth.mockRestore()
      spyListJobs.mockRestore()
      spyGetBlocks.mockRestore()
      spyToc.mockRestore()
      spySnaps.mockRestore()
      spyConvs.mockRestore()
      spyViewport.mockRestore()
      spyReparse.mockRestore()
    }
  })

  it('QuickRoutingPopover shows offline lock InfoHint and normalizes default_parse_tier when switching OCR engines', async () => {
    const { QuickRoutingPopover } = await import('@/components/QuickRoutingPopover')
    const config = structuredClone(FALLBACK_PRESETS.hybrid_fast)
    config.default_parse_tier = 'advanced'
    const onUpdateRoute = vi.fn()

    render(
      <QuickRoutingPopover
        config={config}
        providers={FALLBACK_PROVIDERS}
        offlineLock
        onUpdateRoute={onUpdateRoute}
        onOpenDetailedSettings={vi.fn()}
      />,
    )

    fireEvent.click(screen.getByTestId('quick-routing-trigger'))
    const hintBtn = await screen.findByTestId('quick-routing-offline-hint')
    fireEvent.focus(hintBtn)
    expect(await screen.findByText('严格离线锁已开启，禁止切换云端路由')).toBeInTheDocument()
    expect(screen.getByTestId('quick-route-offline-hint-ocr')).toBeInTheDocument()

    // Switch OCR provider to OvisOCR 3.0 -> route updates cleanly
    fireEvent.click(screen.getByTestId('quick-route-provider-ocr'))
    const ovisOpt = await screen.findByRole('option', { name: 'OvisOCR 3.0（本地 Metal）' })
    fireEvent.pointerDown(ovisOpt)
    fireEvent.mouseDown(ovisOpt)
    fireEvent.pointerUp(ovisOpt)
    fireEvent.mouseUp(ovisOpt)
    fireEvent.click(ovisOpt)

    await waitFor(() => {
      expect(onUpdateRoute).toHaveBeenCalledWith(
        'ocr',
        expect.objectContaining({
          capability: 'ocr',
          provider_id: 'ovis_ocr3',
          model_id: 'OvisOCR3-Q4_K_M',
        }),
      )
    })

    // Also verify App-level QuickRoutingPopover normalizes default_parse_tier when switching MinerU(flash) -> OvisOCR 3.0 (flash -> basic, while advanced is now supported directly)
    const { withSyncedOcrRoute } = await import('@/lib/ocrEngines')
    const flashConfig = { ...config, default_parse_tier: 'flash' as const }
    const syncedFlash = withSyncedOcrRoute(flashConfig, {
      target: 'local',
      provider_id: 'ovis_ocr3',
      model_id: 'OvisOCR3-Q4_K_M',
    })
    expect(syncedFlash.default_parse_tier).toBe('basic')
    const syncedAdvanced = withSyncedOcrRoute(config, {
      target: 'local',
      provider_id: 'ovis_ocr3',
      model_id: 'OvisOCR3-Q4_K_M',
    })
    expect(syncedAdvanced.default_parse_tier).toBe('advanced')
  })

  it('does not masquerade as mineru_local in ReaderView or LibraryView when OCR route is disabled', async () => {
    ;(window as unknown as Record<string, unknown>).__TAURI_INTERNALS__ = {
      transformCallback: () => 0,
      invoke: async () => 0,
      unregisterCallback: () => {},
    }
    ;(window as unknown as Record<string, unknown>).__TAURI_EVENT_PLUGIN_INTERNALS__ = {
      unregisterListener: () => {},
    }

    const disabledHub = structuredClone(FALLBACK_PRESETS.hybrid_fast)
    disabledHub.routes = disabledHub.routes.map((r) =>
      r.capability === 'ocr'
        ? { ...r, enabled: false, target: 'disabled', provider_id: null, model_id: null }
        : r,
    )
    const book = {
      id: 'bk_disabled_ocr',
      title: 'Disabled OCR Book',
      authors_json: '[]',
      file_path: '/tmp/disabled.pdf',
      file_sha256: 'sha',
      file_format: 'pdf',
      page_count: 1,
      last_page_idx: 0,
      parse_tier: 'standard',
      parse_mode: 'auto',
      engine_id: null,
      added_at: 1,
      updated_at: 1,
    }
    const spyListBooks = vi.spyOn(ipc, 'listBooks').mockResolvedValue([book])
    const spyListExcerpts = vi.spyOn(ipc, 'listExcerpts').mockResolvedValue([])
    const spyNativePdf = vi.spyOn(ipc, 'getNativePdfAvailable').mockResolvedValue(false)
    const spyAppInfo = vi.spyOn(ipc, 'getAppInfo').mockResolvedValue({
      name: 'Folio',
      version: '0.1.1-alpha.6',
      platform: 'macos',
      arch: 'aarch64',
      target_baseline: 'M1 Pro 16GB',
      active_cloud_count: 0,
      offline_lock: false,
    })
    const spyGetSettings = vi.spyOn(ipc, 'getSettings').mockResolvedValue({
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
      service_hub: disabledHub,
    })
    const spyChatReadiness = vi.spyOn(ipc, 'checkChatReadiness').mockResolvedValue({
      configured: true,
      provider_id: 'omlx',
      model_id: null,
      has_cloud_key: false,
    })
    const spySetupStatus = vi.spyOn(ipc, 'getSetupStatus').mockResolvedValue({
      runtime: {
        mineru_api_found: false,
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
        required_models: [],
        missing_models: [],
        downloads: [],
        runtime_ready: false,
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
    const spyListJobs = vi.spyOn(ipc, 'listParseJobs').mockResolvedValue([])
    const spyGetBlocks = vi.spyOn(ipc, 'getBookBlocks').mockResolvedValue([])
    const spyNativeBlocks = vi.spyOn(ipc, 'getBookNativeBlocks').mockResolvedValue([])
    const spyToc = vi.spyOn(ipc, 'getBookToc').mockResolvedValue([])
    const spySnaps = vi.spyOn(ipc, 'listPageSnapshots').mockResolvedValue([])
    const spyConvs = vi.spyOn(ipc, 'listConversations').mockResolvedValue([])
    const spyViewport = vi.spyOn(ipc, 'updateViewportPriority').mockResolvedValue()

    let unmountApp: (() => void) | null = null
    try {
      const rendered = render(<App />)
      unmountApp = rendered.unmount

      await screen.findByTestId('book-card-bk_disabled_ocr')
      // LibraryView readiness strip must NOT show MinerU pill or setup blocker
      expect(screen.queryByTestId('ocr-readiness-pill')).not.toBeInTheDocument()
      expect(screen.queryByRole('button', { name: '配置 MinerU' })).not.toBeInTheDocument()

      // ReaderView popover shows disabled descriptor ("已关闭") with no MinerU tier selector
      fireEvent.click(screen.getByRole('button', { name: '打开阅读' }))
      fireEvent.click(await screen.findByTestId('reader-more-trigger'))
      expect(await screen.findByTestId('reader-active-ocr-badge')).toHaveTextContent('已关闭')
      expect(screen.queryByTestId('reader-reparse-tier-select')).not.toBeInTheDocument()
      expect(screen.getByTestId('reflow-empty-page').textContent).not.toContain('MinerU 4.5.6')
    } finally {
      unmountApp?.()
      delete (window as unknown as Record<string, unknown>).__TAURI_INTERNALS__
      delete (window as unknown as Record<string, unknown>).__TAURI_EVENT_PLUGIN_INTERNALS__
      spyListBooks.mockRestore()
      spyListExcerpts.mockRestore()
      spyNativePdf.mockRestore()
      spyAppInfo.mockRestore()
      spyGetSettings.mockRestore()
      spyChatReadiness.mockRestore()
      spySetupStatus.mockRestore()
      spyListJobs.mockRestore()
      spyGetBlocks.mockRestore()
      spyNativeBlocks.mockRestore()
      spyToc.mockRestore()
      spySnaps.mockRestore()
      spyConvs.mockRestore()
      spyViewport.mockRestore()
    }
  })

  it('QuickRoutingPopover uses 700px width when rerun actions exist, purpose-first groups, distinct Local vs Cloud tokens, and A→Z provider sorting', async () => {
    const { QuickRoutingPopover } = await import('@/components/QuickRoutingPopover')
    const config = structuredClone(FALLBACK_PRESETS.hybrid_fast)
    config.routes = config.routes.filter((r) => r.capability !== 'dictionary').map((r) =>
      r.capability === 'chat'
        ? { ...r, enabled: true, target: 'cloud', provider_id: 'openai', model_id: 'gpt-6.3-astra' }
        : r,
    )

    render(
      <QuickRoutingPopover
        config={config}
        providers={FALLBACK_PROVIDERS}
        offlineLock={false}
        onUpdateRoute={vi.fn()}
        onRerunCapability={vi.fn()}
        canRerunCapability={() => true}
        onOpenDetailedSettings={vi.fn()}
      />,
    )

    fireEvent.click(screen.getByTestId('quick-routing-trigger'))
    const popover = await screen.findByTestId('quick-routing-popover')
    expect(popover.className).toContain('w-[700px]')
    expect(popover.className).toContain('max-w-[95vw]')

    // Purpose-first grouping sections rendered in order (excluding config-only postprocess)
    expect(screen.getByTestId('quick-route-group-ocr')).toBeInTheDocument()
    expect(screen.getByTestId('quick-route-group-llm')).toBeInTheDocument()
    expect(screen.getByTestId('quick-route-group-semantic')).toBeInTheDocument()
    expect(screen.getByTestId('quick-route-group-dictionary')).toBeInTheDocument()
    expect(screen.queryByTestId('quick-route-row-postprocess')).not.toBeInTheDocument()
    expect(popover).not.toHaveTextContent(/8 (已启用|项能力)/)
    expect(screen.getByTestId('quick-route-row-dictionary')).toHaveAttribute('data-route-kind', 'disabled')
    expect(screen.queryByTestId('quick-route-rerun-dictionary')).not.toBeInTheDocument()

    // Distinct Local vs Cloud semantic markers & token classes
    const ocrRow = screen.getByTestId('quick-route-row-ocr')
    const chatRow = screen.getByTestId('quick-route-row-chat')
    expect(ocrRow).toHaveAttribute('data-route-kind', 'local')
    expect(ocrRow.className).toContain('border-l-local-text')
    expect(screen.getByTestId('quick-route-target-ocr').className).toContain('text-local-text')
    expect(chatRow).toHaveAttribute('data-route-kind', 'cloud')
    expect(chatRow.className).toContain('border-l-cloud-text')
    expect(screen.getByTestId('quick-route-target-chat').className).toContain('text-cloud-text')

    // Cloud chat provider dropdown is sorted alphabetically A→Z
    fireEvent.click(screen.getByTestId('quick-route-provider-chat'))
    const optionTexts = (await screen.findAllByRole('option')).map((o) => o.textContent ?? '')
    const sortedCopy = [...optionTexts].sort((a, b) =>
      a.localeCompare(b, 'en', { sensitivity: 'base' }),
    )
    expect(optionTexts).toEqual(sortedCopy)
    expect(optionTexts).toContain('Tencent Hunyuan（腾讯混元）')
    expect(optionTexts.join(' ')).not.toMatch(/Fireworks|Together/i)
  })

  it('re-executes OCR (normalized tier), translation, companion (reusing last query+selection), and dictionary lookup from Reader QuickRoutingPopover', async () => {
    ;(window as unknown as Record<string, unknown>).__TAURI_INTERNALS__ = {
      transformCallback: () => 0,
      invoke: async () => 0,
      unregisterCallback: () => {},
    }
    ;(window as unknown as Record<string, unknown>).__TAURI_EVENT_PLUGIN_INTERNALS__ = {
      unregisterListener: () => {},
    }

    const origOffsetHeight = Object.getOwnPropertyDescriptor(HTMLElement.prototype, 'offsetHeight')
    const origClientHeight = Object.getOwnPropertyDescriptor(HTMLElement.prototype, 'clientHeight')
    Object.defineProperty(HTMLElement.prototype, 'offsetHeight', { configurable: true, value: 800 })
    Object.defineProperty(HTMLElement.prototype, 'clientHeight', { configurable: true, value: 800 })
    const rectSpy = vi.spyOn(HTMLElement.prototype, 'getBoundingClientRect').mockReturnValue({
      x: 0,
      y: 0,
      width: 640,
      height: 800,
      top: 0,
      left: 0,
      bottom: 800,
      right: 640,
      toJSON: () => {},
    } as DOMRect)

    const book = {
      id: 'bk_rerun',
      title: 'Quick Rerun Paper',
      authors_json: '[]',
      file_path: '/tmp/rerun.pdf',
      file_sha256: 'sha_rerun',
      file_format: 'pdf',
      page_count: 2,
      last_page_idx: 0,
      parse_tier: 'advanced',
      parse_mode: 'auto',
      engine_id: 'mineru_local',
      added_at: 1,
      updated_at: 1,
    }
    const pageBlock = {
      id: 'blk_rerun_0',
      book_id: 'bk_rerun',
      page_idx: 0,
      block_index: 0,
      block_type: 'text',
      bbox_json: '[0.1,0.1,0.9,0.25]',
      text: 'Quantum entanglement enables nonlocal correlations.',
      tokenized_text: 'quantum entanglement enables nonlocal correlations',
      content_html: null,
      latex: null,
      image_path: null,
      level: null,
      rotation_deg: 0,
    }

    let persisted: AppSettings = {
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
      service_hub: {
        ...structuredClone(FALLBACK_PRESETS.hybrid_fast),
        routes: structuredClone(FALLBACK_PRESETS.hybrid_fast).routes.map((r) =>
          r.capability === 'ocr' ? { ...r, provider_id: 'mineru_local', model_id: 'MinerU-4.5-standard' } : r,
        ),
        default_parse_tier: 'flash',
      },
    }

    const spyListBooks = vi.spyOn(ipc, 'listBooks').mockResolvedValue([book])
    const spyListExcerpts = vi.spyOn(ipc, 'listExcerpts').mockResolvedValue([])
    const spyNativePdf = vi.spyOn(ipc, 'getNativePdfAvailable').mockResolvedValue(false)
    const spyAppInfo = vi.spyOn(ipc, 'getAppInfo').mockResolvedValue({
      name: 'Folio',
      version: '0.1.1-alpha.6',
      platform: 'macos',
      arch: 'aarch64',
      target_baseline: 'M1 Pro 16GB',
      active_cloud_count: 0,
      offline_lock: false,
    })
    const spyGetSettings = vi.spyOn(ipc, 'getSettings').mockImplementation(async () => persisted)
    const spySaveSettings = vi.spyOn(ipc, 'saveSettings').mockImplementation(async (next) => {
      persisted = next
      return next
    })
    const spyListProviders = vi
      .spyOn(ipc, 'listProviders')
      .mockResolvedValue(structuredClone(FALLBACK_PROVIDERS))
    const spyChatReadiness = vi.spyOn(ipc, 'checkChatReadiness').mockResolvedValue({
      configured: true,
      provider_id: 'omlx',
      model_id: 'qwen3',
      has_cloud_key: false,
    })
    const spySetupStatus = vi.spyOn(ipc, 'getSetupStatus').mockResolvedValue({
      runtime: {
        mineru_api_found: true,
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
    const spyGetBlocks = vi.spyOn(ipc, 'getBookBlocks').mockResolvedValue([pageBlock])
    const spyToc = vi.spyOn(ipc, 'getBookToc').mockResolvedValue([])
    const spySnaps = vi.spyOn(ipc, 'listPageSnapshots').mockResolvedValue([])
    const spyConvs = vi.spyOn(ipc, 'listConversations').mockResolvedValue([])
    const spyViewport = vi.spyOn(ipc, 'updateViewportPriority').mockResolvedValue()
    const spyCatalog = vi.spyOn(ipc, 'listModelCatalog').mockResolvedValue([])
    const spyReparse = vi.spyOn(ipc, 'reparsePage').mockImplementation(async (_bid, pIdx) => ({
      blocks: [{ ...pageBlock, id: `blk_rerun_${pIdx}`, page_idx: pIdx }],
      snapshots: [],
      engine_id: 'ovis_ocr3',
      tier: 'standard',
    }))
    const spyTranslate = vi.spyOn(ipc, 'translateBlocks').mockResolvedValue([
      {
        block_id: 'blk_rerun_0',
        source_text: pageBlock.text,
        translated_text: '量子纠缠支持非定域关联。',
        from_cache: false,
        shield_fallback: false,
      },
    ])
    let askCallCount = 0
    const spyAsk = vi.spyOn(ipc, 'askCompanion').mockImplementation(async () => ({
      conversation_id: 'conv_rerun_1',
      message_id: `msg_rerun_${++askCallCount}`,
      content: '这是基于当前路由的回答。',
      reasoning_content: null,
      citations: [],
      valid_refs: [],
      invalid_refs: [],
      model: 'deepseek-v4-pro',
    }))
    const spyLookup = vi.spyOn(ipc, 'lookupWord').mockResolvedValue({
      word: 'entanglement',
      resolved_word: 'entanglement',
      dict_name: 'OALD',
      html: '<p>quantum correlation</p>',
    })

    const selectOption = async (testId: string, label: string) => {
      const trigger = await screen.findByTestId(testId)
      fireEvent.click(trigger)
      const opt = await screen.findByRole('option', { name: label })
      fireEvent.pointerDown(opt)
      fireEvent.mouseDown(opt)
      fireEvent.pointerUp(opt)
      fireEvent.mouseUp(opt)
      fireEvent.click(opt)
    }

    let unmountApp: (() => void) | null = null
    try {
      const rendered = render(<App />)
      unmountApp = rendered.unmount

      // Open book into Reader view
      await screen.findByTestId('book-card-bk_rerun')
      fireEvent.click(screen.getByRole('button', { name: '打开阅读' }))
      expect(await screen.findByText(/Quantum entanglement/)).toBeInTheDocument()

      // 1) Select text -> Ask Companion so lastCompanionRequestRef captures query + selectedText
      const blockEl = screen.getByText(/Quantum entanglement/)
      const origSel1 = window.getSelection
      window.getSelection = (() =>
        ({
          toString: () => 'Quantum entanglement',
          isCollapsed: false,
        }) as unknown as Selection) as typeof window.getSelection
      try {
        fireEvent.mouseUp(blockEl)
      } finally {
        window.getSelection = origSel1
      }
      fireEvent.click(await screen.findByRole('button', { name: '问伴读' }))
      const composer = await screen.findByLabelText('伴读提问输入')
      fireEvent.change(composer, { target: { value: '解释量子纠缠的物理含义' } })
      fireEvent.click(screen.getByRole('button', { name: '发送问题' }))
      await waitFor(() => {
        expect(spyAsk).toHaveBeenCalledTimes(1)
        expect(spyAsk).toHaveBeenLastCalledWith(
          expect.objectContaining({
            selected_text: 'Quantum entanglement',
          }),
        )
      })

      // An unsuccessful save leaves the existing OCR route and its instructions unchanged.
      fireEvent.click(screen.getByTestId('quick-routing-trigger'))
      spySaveSettings.mockRejectedValueOnce('无法保存路由')
      await selectOption('quick-route-provider-ocr', 'OvisOCR 3.0（本地 Metal）')
      expect(await screen.findByText('无法保存路由')).toBeInTheDocument()
      expect(screen.queryByTestId('quick-route-ocr-hint')).not.toBeInTheDocument()
      expect(screen.getByTestId('quick-route-provider-ocr')).toHaveTextContent('MinerU')

      // Switching to OvisOCR normalizes flash to basic.
      await selectOption('quick-route-provider-ocr', 'OvisOCR 3.0（本地 Metal）')
      await waitFor(() => {
        expect(screen.getByTestId('quick-route-ocr-hint')).toBeInTheDocument()
      })
      // Switching OCR does NOT auto-rerun until user clicks 「重新解析」
      expect(spyReparse).not.toHaveBeenCalled()
      fireEvent.click(screen.getByTestId('quick-route-rerun-ocr'))
      await waitFor(() => {
        expect(spyReparse).toHaveBeenNthCalledWith(1, 'bk_rerun', 0, 'basic', 'auto', 'ovis_ocr3')
        expect(spyReparse).toHaveBeenNthCalledWith(2, 'bk_rerun', 1, 'basic', 'auto', 'ovis_ocr3')
      })
      await waitFor(() => {
        expect(screen.getByTestId('quick-route-rerun-ocr')).not.toBeDisabled()
      })

      // 3) Click 「重译本页」 -> forces translation execution ONCE (deduped against ReflowPane 120ms effect)
      fireEvent.click(screen.getByTestId('quick-route-rerun-translation'))
      await waitFor(() => {
        expect(spyTranslate).toHaveBeenCalledWith(
          'bk_rerun',
          [{ block_id: 'blk_rerun_0', page_idx: 0, text: pageBlock.text }],
          'auto',
          'auto',
          null,
          true,
        )
      })
      await new Promise((r) => setTimeout(r, 200))
      expect(spyTranslate).toHaveBeenCalledTimes(1)

      // 4) Switch chat provider -> click 「重新回答」 -> re-runs lastCompanionRequestRef
      await selectOption('quick-route-target-chat', '云端')
      await waitFor(() => {
        expect(
          persisted.service_hub.routes.find((r) => r.capability === 'chat')?.target,
        ).toBe('cloud')
      })
      fireEvent.click(screen.getByTestId('quick-route-rerun-chat'))
      await waitFor(() => {
        expect(spyAsk).toHaveBeenCalledTimes(2)
        expect(spyAsk).toHaveBeenLastCalledWith(
          expect.objectContaining({
            book_id: 'bk_rerun',
            question: '解释量子纠缠的物理含义',
            selected_text: 'Quantum entanglement',
            thinking_mode: 'default',
          }),
        )
      })

      // 5) Dictionary lookup state enables 「重新查词」 -> re-invokes ipc.lookupWord
      expect(screen.getAllByTestId('companion-message-selection')).toHaveLength(2)
      const blockElDict = screen.getByTestId('reflow-block-blk_rerun_0')
      const origSelection = window.getSelection
      window.getSelection = (() =>
        ({
          toString: () => 'entanglement',
          isCollapsed: false,
        }) as unknown as Selection) as typeof window.getSelection
      try {
        fireEvent.mouseUp(blockElDict)
      } finally {
        window.getSelection = origSelection
      }
      fireEvent.click(await screen.findByRole('button', { name: '查词' }))
      await waitFor(() => {
        expect(spyLookup).toHaveBeenCalledWith('entanglement')
      })

      fireEvent.click(screen.getByTestId('quick-routing-trigger'))
      const rerunDictBtn = await screen.findByTestId('quick-route-rerun-dictionary')
      fireEvent.click(rerunDictBtn)
      await waitFor(() => {
        expect(spyLookup).toHaveBeenCalledTimes(2)
        expect(spyLookup).toHaveBeenLastCalledWith('entanglement')
      })
    } finally {
      unmountApp?.()
      if (origOffsetHeight) Object.defineProperty(HTMLElement.prototype, 'offsetHeight', origOffsetHeight)
      else delete (HTMLElement.prototype as unknown as Record<string, unknown>).offsetHeight
      if (origClientHeight) Object.defineProperty(HTMLElement.prototype, 'clientHeight', origClientHeight)
      else delete (HTMLElement.prototype as unknown as Record<string, unknown>).clientHeight
      rectSpy.mockRestore()
      delete (window as unknown as Record<string, unknown>).__TAURI_INTERNALS__
      delete (window as unknown as Record<string, unknown>).__TAURI_EVENT_PLUGIN_INTERNALS__
      spyListBooks.mockRestore()
      spyListExcerpts.mockRestore()
      spyNativePdf.mockRestore()
      spyAppInfo.mockRestore()
      spyGetSettings.mockRestore()
      spySaveSettings.mockRestore()
      spyListProviders.mockRestore()
      spyChatReadiness.mockRestore()
      spySetupStatus.mockRestore()
      spyListJobs.mockRestore()
      spyGetBlocks.mockRestore()
      spyToc.mockRestore()
      spySnaps.mockRestore()
      spyConvs.mockRestore()
      spyViewport.mockRestore()
      spyCatalog.mockRestore()
      spyReparse.mockRestore()
      spyTranslate.mockRestore()
      spyAsk.mockRestore()
      spyLookup.mockRestore()
    }
  })

  it('syncs newly added Custom Cloud Gateway from ServiceHub into QuickRoutingPopover immediately via onProvidersChanged', async () => {
    render(<App />)

    // Navigate to Settings -> 引擎与供应商 tab
    fireEvent.click(screen.getByRole('button', { name: '设置' }))
    const providersTab = await screen.findByTestId('settings-tab-providers')
    fireEvent.click(providersTab)

    // Add a new Custom Cloud Gateway in ServiceHub
    const addBtn = await screen.findByTestId('add-custom-cloud-gateway-btn')
    fireEvent.click(addBtn)

    const nameInput = await screen.findByTestId('new-cloud-gw-name')
    const urlInput = screen.getByTestId('new-cloud-gw-url')
    fireEvent.change(nameInput, { target: { value: 'Acme Relay Cloud' } })
    fireEvent.change(urlInput, { target: { value: 'https://relay.acme.example/v1' } })
    fireEvent.click(screen.getByTestId('new-cloud-gw-submit'))

    // Immediately open QuickRoutingPopover -> switch chat to cloud -> new custom gateway is selectable
    fireEvent.click(screen.getByTestId('quick-routing-trigger'))
    fireEvent.click(await screen.findByTestId('quick-route-target-chat'))
    const cloudOpt = await screen.findByRole('option', { name: '云端' })
    fireEvent.pointerDown(cloudOpt)
    fireEvent.mouseDown(cloudOpt)
    fireEvent.pointerUp(cloudOpt)
    fireEvent.mouseUp(cloudOpt)
    fireEvent.click(cloudOpt)

    fireEvent.click(await screen.findByTestId('quick-route-provider-chat'))
    expect(await screen.findByRole('option', { name: 'Acme Relay Cloud' })).toBeInTheDocument()
  })

  it('navigates MinerU readiness pill to Settings -> providers -> mineru_local and marks model-less Custom Cloud Gateway chat as unconfigured (F-H2, F-M5)', async () => {
    ;(window as unknown as Record<string, unknown>).__TAURI_INTERNALS__ = {
      transformCallback: () => 0,
      invoke: async () => 0,
      unregisterCallback: () => {},
    }
    ;(window as unknown as Record<string, unknown>).__TAURI_EVENT_PLUGIN_INTERNALS__ = {
      unregisterListener: () => {},
    }

    const customHub = structuredClone(FALLBACK_PRESETS.hybrid_fast)
    customHub.custom_cloud_gateways = [
      {
        id: 'custom_cloud_empty',
        name: 'Empty Model Cloud',
        protocol: 'openai_compat',
        base_url: 'https://empty.example/v1',
        capabilities: ['chat'],
        default_models: [],
        notes: '',
      },
    ]
    customHub.routes = customHub.routes.map((r) =>
      r.capability === 'chat'
        ? { ...r, enabled: true, target: 'cloud', provider_id: 'custom_cloud_empty', model_id: null }
        : r.capability === 'ocr'
          ? { ...r, enabled: true, target: 'local', provider_id: 'mineru_local', model_id: 'MinerU-4.5-standard' }
          : r,
    )

    const book = {
      id: 'bk_f_h2',
      title: 'Readiness & Custom Cloud Check',
      authors_json: '[]',
      file_path: '/tmp/fh2.pdf',
      file_sha256: 'sha_fh2',
      file_format: 'pdf',
      page_count: 1,
      last_page_idx: 0,
      parse_tier: 'standard',
      parse_mode: 'auto',
      engine_id: 'mineru_local',
      added_at: 1,
      updated_at: 1,
    }

    const spyListBooks = vi.spyOn(ipc, 'listBooks').mockResolvedValue([book])
    const spyListExcerpts = vi.spyOn(ipc, 'listExcerpts').mockResolvedValue([])
    const spyNativePdf = vi.spyOn(ipc, 'getNativePdfAvailable').mockResolvedValue(false)
    const spyAppInfo = vi.spyOn(ipc, 'getAppInfo').mockResolvedValue({
      name: 'Folio',
      version: '0.1.1-alpha.6',
      platform: 'macos',
      arch: 'aarch64',
      target_baseline: 'M1 Pro 16GB',
      active_cloud_count: 1,
      offline_lock: false,
    })
    const spyGetSettings = vi.spyOn(ipc, 'getSettings').mockResolvedValue({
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
      service_hub: customHub,
    })
    // Delay checkChatReadiness so syncSettingsSummary's heuristic is directly exercised first
    const spyChatReadiness = vi
      .spyOn(ipc, 'checkChatReadiness')
      .mockImplementation(() => new Promise(() => {}))
    const spySetupStatus = vi.spyOn(ipc, 'getSetupStatus').mockResolvedValue({
      runtime: {
        mineru_api_found: true,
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
    const spyListJobs = vi.spyOn(ipc, 'listParseJobs').mockResolvedValue([])
    const spyGetBlocks = vi.spyOn(ipc, 'getBookBlocks').mockResolvedValue([])
    const spyNativeBlocks = vi.spyOn(ipc, 'getBookNativeBlocks').mockResolvedValue([])
    const spyToc = vi.spyOn(ipc, 'getBookToc').mockResolvedValue([])
    const spySnaps = vi.spyOn(ipc, 'listPageSnapshots').mockResolvedValue([])
    const spyConvs = vi.spyOn(ipc, 'listConversations').mockResolvedValue([])
    const spyViewport = vi.spyOn(ipc, 'updateViewportPriority').mockResolvedValue()
    const spyPresets = vi.spyOn(ipc, 'getPresets').mockResolvedValue(FALLBACK_PRESETS)
    const spyProviders = vi.spyOn(ipc, 'listProviders').mockResolvedValue(FALLBACK_PROVIDERS)
    const spyCatalog = vi.spyOn(ipc, 'listModelCatalog').mockResolvedValue([])
    const spyBudget = vi.spyOn(ipc, 'getMemoryBudget').mockResolvedValue({
      device_profile: 'M1 Pro 16GB',
      total_unified_memory_mb: 16384,
      app_safe_limit_mb: 8704,
      naive_sum_mb: 3900,
      peak_active_mb: 3900,
      resident_mb: 24,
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

    let unmountApp: (() => void) | null = null
    try {
      const rendered = render(<App />)
      unmountApp = rendered.unmount

      // F-M5: Open book -> open Companion -> unconfigured banner shown for model-less Custom Cloud Gateway
      await screen.findByTestId('book-card-bk_f_h2')
      fireEvent.click(screen.getByRole('button', { name: '打开阅读' }))
      // F-H2: ReflowPane empty-page hint directs user to 「设置 → 引擎与供应商」
      expect(await screen.findByTestId('reflow-empty-page')).toHaveTextContent(
        '设置 → 引擎与供应商',
      )
      fireEvent.click(screen.getByRole('button', { name: '开关伴读面板' }))
      expect(await screen.findByTestId('companion-unconfigured-banner')).toBeInTheDocument()

      // F-H2: Go back to Library -> click MinerU readiness pill -> opens Settings -> providers -> mineru_local
      fireEvent.click(screen.getByRole('button', { name: '资源库' }))
      const pill = await screen.findByRole('button', { name: 'MinerU 服务不可达，查看配置' })
      fireEvent.click(pill)
      expect(await screen.findByTestId('settings-tab-providers')).toHaveAttribute(
        'aria-selected',
        'true',
      )
      expect(await screen.findByTestId('provider-editor-mineru_local')).toBeInTheDocument()
    } finally {
      unmountApp?.()
      delete (window as unknown as Record<string, unknown>).__TAURI_INTERNALS__
      delete (window as unknown as Record<string, unknown>).__TAURI_EVENT_PLUGIN_INTERNALS__
      spyListBooks.mockRestore()
      spyListExcerpts.mockRestore()
      spyNativePdf.mockRestore()
      spyAppInfo.mockRestore()
      spyGetSettings.mockRestore()
      spyChatReadiness.mockRestore()
      spySetupStatus.mockRestore()
      spyListJobs.mockRestore()
      spyGetBlocks.mockRestore()
      spyNativeBlocks.mockRestore()
      spyToc.mockRestore()
      spySnaps.mockRestore()
      spyConvs.mockRestore()
      spyViewport.mockRestore()
      spyPresets.mockRestore()
      spyProviders.mockRestore()
      spyCatalog.mockRestore()
      spyBudget.mockRestore()
      spySecrets.mockRestore()
      spyHealth.mockRestore()
    }
  })
})

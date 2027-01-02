import fs from 'node:fs'
import path from 'node:path'
import { act, cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react'
import { useState } from 'react'
import { toast } from 'sonner'
import { describe, expect, it, vi } from 'vitest'
import App from '@/App'
import { ExcerptsView } from '@/features/excerpts/ExcerptsView'
import { ReaderView } from '@/features/reader/ReaderView'
import {
  FALLBACK_MODELS,
  FALLBACK_PRESETS,
  FALLBACK_PROVIDERS,
} from '@/features/settings/defaults'
import { ServiceHub } from '@/features/settings/ServiceHub'
import { SetupDialog } from '@/features/setup/SetupDialog'
import { SERVICE_HUB_COPY, SETUP_COPY, STATUS_COPY } from '@/lib/copy'
import { BANNED_COPY_WORDS, EXCLUDED_SCOPE_TERMS } from '@/test/copyPolicies'
import {
  ipc,
  type AppSettings,
  type BookRecord,
  type CompanionReply,
  type ExcerptRecord,
  type MinerUPackChoice,
  type ParsedBlockRow,
  type ReaderTypography,
  type SetupDownloadItem,
  type SetupStatus,
  type TranslateBlockResult,
} from '@/lib/ipc'

const REPO_ROOT = path.resolve(process.cwd())

function deferred<T>() {
  let resolve!: (value: T) => void
  let reject!: (reason?: unknown) => void
  const promise = new Promise<T>((res, rej) => {
    resolve = res
    reject = rej
  })
  return { promise, resolve, reject }
}

/** Deterministic in-memory Tauri 2 event bridge + desktop runtime marker. */
function installMockTauriRuntime() {
  let nextCbId = 1
  let nextEventId = 1
  const callbacks = new Map<number, (payload: unknown) => void>()
  const eventListeners = new Map<string, Map<number, number>>()

  ;(window as unknown as Record<string, unknown>).__TAURI_INTERNALS__ = {
    transformCallback: (cb: (payload: unknown) => void) => {
      const id = nextCbId++
      callbacks.set(id, cb)
      return id
    },
    unregisterCallback: (id: number) => {
      callbacks.delete(id)
    },
    invoke: async (cmd: string, args?: Record<string, unknown>) => {
      if (cmd === 'plugin:event|listen' && args) {
        const event = String(args.event)
        const handlerId = Number(args.handler)
        const eventId = nextEventId++
        const bucket = eventListeners.get(event) ?? new Map<number, number>()
        bucket.set(eventId, handlerId)
        eventListeners.set(event, bucket)
        return eventId
      }
      if (cmd === 'plugin:event|unlisten' && args) {
        const event = String(args.event)
        const eventId = Number(args.eventId)
        eventListeners.get(event)?.delete(eventId)
        return null
      }
      return 0
    },
  }

  ;(window as unknown as Record<string, unknown>).__TAURI_EVENT_PLUGIN_INTERNALS__ = {
    unregisterListener: (event: string, eventId: number) => {
      eventListeners.get(event)?.delete(eventId)
    },
  }

  return {
    emit(event: string, payload: unknown) {
      const bucket = eventListeners.get(event)
      if (!bucket) return
      for (const [id, cbId] of bucket.entries()) {
        const cb = callbacks.get(cbId)
        cb?.({ event, id, payload })
      }
    },
    cleanup() {
      callbacks.clear()
      eventListeners.clear()
      delete (window as unknown as Record<string, unknown>).__TAURI_INTERNALS__
      delete (window as unknown as Record<string, unknown>).__TAURI_EVENT_PLUGIN_INTERNALS__
    },
  }
}

function mockVirtualizerLayout() {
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
  })
  return () => {
    if (origOffsetHeight) {
      Object.defineProperty(HTMLElement.prototype, 'offsetHeight', origOffsetHeight)
    } else {
      delete (HTMLElement.prototype as unknown as Record<string, unknown>).offsetHeight
    }
    if (origClientHeight) {
      Object.defineProperty(HTMLElement.prototype, 'clientHeight', origClientHeight)
    } else {
      delete (HTMLElement.prototype as unknown as Record<string, unknown>).clientHeight
    }
    rectSpy.mockRestore()
  }
}

const BASE_TYPOGRAPHY: ReaderTypography = {
  font_family: 'sans',
  font_size_px: 16,
  line_height: 1.75,
  measure_ch: 68,
  preload_pages: 2,
  original_dark_invert: false,
  view_mode: 'split',
}

function makeSettings(overrides?: Partial<AppSettings>): AppSettings {
  return {
    theme: 'dark',
    locale: 'zh-CN',
    typography: { ...BASE_TYPOGRAPHY },
    service_hub: structuredClone(FALLBACK_PRESETS.hybrid_fast),
    setup: {
      completed: false,
      deferred: false,
      auto_start_mineru: true,
      mineru_choice: 'local',
      pack_choice: 'recommended',
    },
    ...overrides,
  }
}

const ONNX_MODEL = FALLBACK_MODELS.find((m) => m.entry.id === 'MinerU-4.5_models_onnx')!
const GGUF_MODEL = FALLBACK_MODELS.find((m) => m.entry.id === 'MinerU2.5-Pro-2605-1.2B-GGUF')!

function makeDownloads(opts: {
  packChoice: MinerUPackChoice
  onnxInstalled: boolean
  ggufInstalled: boolean
}): SetupDownloadItem[] {
  const onnxItems: SetupDownloadItem[] = ONNX_MODEL.entry.default_files.map((f) => ({
    model_id: ONNX_MODEL.entry.id,
    filename: f.filename,
    size_bytes: f.size_bytes ?? 0,
    installed: opts.onnxInstalled,
  }))
  if (opts.packChoice === 'small_only') {
    return onnxItems
  }
  const ggufItems: SetupDownloadItem[] = GGUF_MODEL.entry.default_files.map((f) => ({
    model_id: GGUF_MODEL.entry.id,
    filename: f.filename,
    size_bytes: f.size_bytes ?? 0,
    installed: opts.ggufInstalled,
  }))
  return [...onnxItems, ...ggufItems]
}

function makeSetupStatus(opts: {
  packChoice: MinerUPackChoice
  mineruFound: boolean
  onnxInstalled: boolean
  ggufInstalled: boolean
  reachable?: boolean
  localOcr?: boolean
  showSetup?: boolean
}): SetupStatus {
  const downloads = makeDownloads(opts)
  const missing: string[] = []
  if (!opts.onnxInstalled) missing.push(ONNX_MODEL.entry.id)
  if (opts.packChoice !== 'small_only' && !opts.ggufInstalled) missing.push(GGUF_MODEL.entry.id)
  const runtimeReady = opts.mineruFound && missing.length === 0
  return {
    runtime: {
      mineru_api_found: opts.mineruFound,
      mineru_api_path: opts.mineruFound ? '/Users/tester/mineru-venv/bin/mineru-api' : null,
      mineru_version: opts.mineruFound ? '4.5.6' : null,
      mineru_version_ok: opts.mineruFound,
      python_found: true,
      python_version: '3.12.12',
      python_path: '/opt/homebrew/bin/python3.12',
      python_ok: true,
      uv_found: true,
      uv_path: '/Users/tester/.local/bin/uv',
      onnx_ready: opts.onnxInstalled,
      torch_ready: false,
      gguf_ready: opts.ggufInstalled,
      mlx_ready: false,
      small_backend: 'onnx',
      vlm_engine: 'llama-cpp',
      default_tier: opts.packChoice === 'small_only' ? 'basic' : 'standard',
      required_models:
        opts.packChoice === 'small_only'
          ? [ONNX_MODEL.entry.id]
          : [ONNX_MODEL.entry.id, GGUF_MODEL.entry.id],
      missing_models: missing,
      downloads,
      runtime_ready: runtimeReady,
      install_hint:
        'uv venv --python /opt/homebrew/bin/python3.12 --no-python-downloads ~/mineru-venv\nuv pip install --python ~/mineru-venv/bin/python -i https://mirrors.aliyun.com/pypi/simple -U mineru==4.5.6',
    },
    setup: {
      completed: false,
      deferred: false,
      auto_start_mineru: true,
      mineru_choice: 'local',
      pack_choice: opts.packChoice,
    },
    mineru_reachable: opts.reachable ?? false,
    local_ocr: opts.localOcr ?? true,
    show_setup: opts.showSetup ?? false,
  }
}

function makeBook(overrides: Partial<BookRecord> & { id: string; title: string }): BookRecord {
  return {
    authors_json: '[]',
    file_path: `/tmp/${overrides.id}.pdf`,
    file_sha256: `sha_${overrides.id}`,
    file_format: 'pdf',
    page_count: 5,
    last_page_idx: 0,
    parse_tier: 'standard',
    parse_mode: 'auto',
    engine_id: 'mineru_local',
    added_at: 1,
    updated_at: 1,
    ...overrides,
  }
}

function makeBlock(
  bookId: string,
  id: string,
  text: string,
  pageIdx = 0,
  extra?: Partial<ParsedBlockRow>,
): ParsedBlockRow {
  return {
    id,
    book_id: bookId,
    page_idx: pageIdx,
    block_index: 0,
    block_type: 'text',
    bbox_json: '{"x0":0.1,"y0":0.1,"x1":0.9,"y1":0.25}',
    text,
    tokenized_text: text,
    ...extra,
  }
}

function mockDesktopApp(books: BookRecord[], hub = structuredClone(FALLBACK_PRESETS.hybrid_fast)) {
  const runtime = installMockTauriRuntime()
  const restoreLayout = mockVirtualizerLayout()
  let settings = makeSettings({
    service_hub: hub, updates: { auto_check: false, auto_update: false },
    setup: { completed: true, deferred: false, auto_start_mineru: true, mineru_choice: 'local', pack_choice: 'recommended' },
  })
  const getBooks = vi.spyOn(ipc, 'listBooks').mockResolvedValue(books)
  vi.spyOn(ipc, 'listExcerpts').mockResolvedValue([])
  const nativePdf = vi.spyOn(ipc, 'getNativePdfAvailable').mockResolvedValue(false)
  vi.spyOn(ipc, 'getAppInfo').mockResolvedValue({ name: 'Folio', version: '0.1.1-alpha.6', platform: 'macos', arch: 'aarch64', target_baseline: 'M1 Pro 16GB', active_cloud_count: 0, offline_lock: false })
  vi.spyOn(ipc, 'getSettings').mockImplementation(async () => structuredClone(settings))
  const saveSettings = vi.spyOn(ipc, 'saveSettings').mockImplementation(async (next) => { settings = structuredClone(next); return structuredClone(next) })
  vi.spyOn(ipc, 'getPresets').mockResolvedValue(FALLBACK_PRESETS)
  vi.spyOn(ipc, 'listProviders').mockResolvedValue(FALLBACK_PROVIDERS)
  vi.spyOn(ipc, 'listModelCatalog').mockResolvedValue([])
  const budget = vi.spyOn(ipc, 'getMemoryBudget').mockResolvedValue({ device_profile: 'M1 Pro 16GB', total_unified_memory_mb: 16384, app_safe_limit_mb: 8704, naive_sum_mb: 24, peak_active_mb: 24, resident_mb: 0, active_local_providers: [], mutual_exclusion_groups: [], over_safe_limit: false, pressure_level: 'normal', vlm_idle_unload_secs: 90, translator_idle_unload_secs: 180, summary: 'ok' })
  vi.spyOn(ipc, 'getSecretStatus').mockResolvedValue([])
  vi.spyOn(ipc, 'checkMineruHealth').mockResolvedValue({ reachable: false, status: 'stopped', endpoint: 'http://127.0.0.1:8000/v1' })
  vi.spyOn(ipc, 'checkChatReadiness').mockResolvedValue({ configured: true, provider_id: 'omlx', model_id: 'chat-test', has_cloud_key: false })
  vi.spyOn(ipc, 'getSetupStatus').mockResolvedValue(makeSetupStatus({ packChoice: 'recommended', mineruFound: true, onnxInstalled: true, ggufInstalled: true, showSetup: false }))
  vi.spyOn(ipc, 'listParseJobs').mockResolvedValue([])
  vi.spyOn(ipc, 'listDictionaries').mockResolvedValue([])
  vi.spyOn(ipc, 'getMcpConfig').mockResolvedValue({ enabled: false, bind_addr: '127.0.0.1:47120', read_only: true })
  const getBlocks = vi.spyOn(ipc, 'getBookBlocks').mockResolvedValue([])
  const getNative = vi.spyOn(ipc, 'getBookNativeBlocks').mockResolvedValue([])
  vi.spyOn(ipc, 'getBookToc').mockResolvedValue([])
  const snapshots = vi.spyOn(ipc, 'listPageSnapshots').mockResolvedValue([])
  vi.spyOn(ipc, 'listConversations').mockResolvedValue([])
  const priority = vi.spyOn(ipc, 'updateViewportPriority').mockResolvedValue()
  const progress = vi.spyOn(ipc, 'updateBookProgress').mockResolvedValue()
  return {
    runtime, nativePdf, getBooks, getBlocks, getNative, budget, progress, priority, snapshots, saveSettings,
    readSettings: () => settings,
    async openBook(book: BookRecord) {
      fireEvent.click(within(await screen.findByTestId('book-card-' + book.id)).getByRole('button', { name: '打开阅读' }))
      await screen.findByLabelText(book.file_format === 'epub' ? '当前章节' : '当前页码')
    },
    cleanup() { cleanup(); restoreLayout(); vi.restoreAllMocks(); vi.unstubAllGlobals(); runtime.cleanup() },
  }
}

describe('Reader and settings async boundaries', () => {
  it('clears a loaded book immediately when switching and invalidates pending reads when deleting the current book', async () => {
    const a = makeBook({ id: 'alpha', title: 'Loaded Alpha' })
    const b = makeBook({ id: 'beta', title: 'Pending Beta' })
    const app = mockDesktopApp([a, b])
    const beta = deferred<ParsedBlockRow[]>()
    app.getBlocks.mockImplementation((id) => id === a.id ? Promise.resolve([makeBlock(id, 'old', 'Alpha-only source')]) : beta.promise)
    vi.spyOn(ipc, 'deleteBook').mockResolvedValue(true)
    try {
      render(<App />)
      await app.openBook(a)
      expect(await screen.findByText('Alpha-only source')).toBeInTheDocument()
      fireEvent.click(screen.getByRole('button', { name: '资源库' }))
      await app.openBook(b)
      expect(screen.queryByText('Alpha-only source')).not.toBeInTheDocument()
      fireEvent.click(screen.getByRole('button', { name: '资源库' }))
      fireEvent.click(within(screen.getByTestId('book-card-beta')).getByRole('button', { name: '移除 Pending Beta' }))
      fireEvent.click(await screen.findByRole('button', { name: '移除文档' }))
      await waitFor(() => expect(screen.queryByTestId('book-card-beta')).not.toBeInTheDocument())
      await act(async () => beta.resolve([makeBlock(b.id, 'beta', 'Beta after delete')]))
      fireEvent.click(screen.getByRole('button', { name: '阅读' }))
      expect(await screen.findByText('当前无打开文档')).toBeInTheDocument()
      expect(screen.queryByText('Beta after delete')).not.toBeInTheDocument()
    } finally { app.cleanup() }
  })

  it('loads the current PDF page first and searches a later native page with OCR disabled', async () => {
    const book = makeBook({ id: 'native', title: 'Native PDF', page_count: 3 })
    const hub = structuredClone(FALLBACK_PRESETS.hybrid_fast)
    hub.routes = hub.routes.map((r) => r.capability === 'ocr' ? { ...r, enabled: false, target: 'disabled' } : r)
    const app = mockDesktopApp([book], hub)
    const first = makeBlock(book.id, 'first', 'Native first page')
    const second = makeBlock(book.id, 'second', 'Native second page', 1)
    const third = makeBlock(book.id, 'third', 'Unique third page', 2)
    app.nativePdf.mockResolvedValue(true)
    app.getNative.mockImplementation(async (_id, page) => page === undefined ? [first, second, third] : [[first], [second], [third]][page])
    try {
      render(<App />)
      await app.openBook(book)
      expect(await screen.findByText(first.text)).toBeInTheDocument()
      expect(app.getBlocks.mock.calls).toEqual([[book.id, 0]])
      await act(async () => app.runtime.emit('parse-job-updated', { book_id: book.id, page_idx: 0, status: 'failed', error: '模拟解析失败' }))
      expect(await screen.findByText('模拟解析失败')).toBeInTheDocument()
      expect(screen.getByText(first.text)).toBeInTheDocument()
      expect(app.getBlocks.mock.calls).toEqual([[book.id, 0]])
      fireEvent.click(screen.getByRole('button', { name: '下一页' }))
      expect(await screen.findByText(second.text)).toBeInTheDocument()
      await act(async () => app.runtime.emit('parse-job-updated', { book_id: book.id, page_idx: 2, status: 'canceled' }))
      expect(app.getBlocks.mock.calls).toEqual([[book.id, 0], [book.id, 1]])
      fireEvent.click(screen.getByRole('button', { name: '上一页' }))
      expect(await screen.findByText(first.text)).toBeInTheDocument()
      fireEvent.keyDown(window, { key: 'f', metaKey: true })
      const query = await screen.findByRole('searchbox', { name: '文档内搜索' })
      fireEvent.change(query, { target: { value: 'Unique THIRD' } })
      expect(await screen.findByText('1 / 1')).toBeInTheDocument()
      app.progress.mockClear(); app.priority.mockClear(); app.snapshots.mockClear()
      fireEvent.keyDown(query, { key: 'Enter' })
      expect(await screen.findByText(third.text)).toBeInTheDocument()
      expect(app.progress.mock.calls).toEqual([[book.id, 2]])
      expect(app.priority.mock.calls).toEqual([[book.id, [2]]])
      expect(app.snapshots.mock.calls).toEqual([[book.id, 2]])
    } finally { app.cleanup() }
  })

  it('preserves newer offscreen blocks and empty pages when whole-book search returns later', async () => {
    const book = makeBook({ id: 'batch', title: 'OCR batch', page_count: 5 })
    const app = mockDesktopApp([book])
    const whole = deferred<ParsedBlockRow[]>()
    const slowPage = deferred<ParsedBlockRow[]>()
    const first = makeBlock(book.id, 'p0', 'Ready page zero')
    const fast = makeBlock(book.id, 'p2', 'Fresh OCR hit', 2, { latex: 'formula-token', content_html: '<span>html-token</span>' })
    app.getBlocks.mockImplementation((_id, page) => page == null ? whole.promise : page === 0 ? Promise.resolve([first]) : page === 2 ? Promise.resolve([fast]) : slowPage.promise)
    try {
      render(<App />)
      await app.openBook(book)
      expect(await screen.findByText(first.text)).toBeInTheDocument()
      fireEvent.keyDown(window, { key: 'f', metaKey: true })
      fireEvent.change(await screen.findByRole('searchbox', { name: '文档内搜索' }), { target: { value: 'OCR hit' } })
      await waitFor(() => expect(app.getBlocks).toHaveBeenCalledWith(book.id, null))
      act(() => {
        for (const page_idx of [2, 3, 3]) app.runtime.emit('parse-job-updated', { book_id: book.id, page_idx, status: 'completed' })
      })
      await waitFor(() => expect(app.getBlocks.mock.calls.filter(([, page]) => page === 2 || page === 3)).toEqual([[book.id, 2], [book.id, 3]]))
      expect(screen.getByText('正在读取全文…')).toBeInTheDocument()
      expect(screen.queryByText('0 处匹配')).not.toBeInTheDocument()
      await act(async () => slowPage.resolve([]))
      await act(async () => whole.resolve([first, makeBlock(book.id, 'p2', 'Old OCR hit', 2), makeBlock(book.id, 'p3', 'Removed OCR hit', 3)]))
      expect(await screen.findByText('1 / 1')).toBeInTheDocument()
      fireEvent.click(screen.getByRole('button', { name: '下一处匹配' }))
      expect(await screen.findByText('Fresh OCR hit')).toBeInTheDocument()
      const query = screen.getByRole('searchbox', { name: '文档内搜索' })
      for (const value of ['FORMULA-token', '<span>html-token']) {
        fireEvent.change(query, { target: { value } })
        expect(screen.getByText('1 / 1')).toBeInTheDocument()
      }
      fireEvent.change(query, { target: { value: 'Absent phrase' } })
      expect(screen.getByText('0 处匹配')).toBeInTheDocument()
      expect(app.getBlocks.mock.calls.filter(([, page]) => page == null)).toEqual([[book.id, null]])
    } finally { app.cleanup() }
  })

  it('ignores an old book search and can retry an incomplete native search', async () => {
    const a = makeBook({ id: 'search-old', title: 'Old search' })
    const b = makeBook({ id: 'search-new', title: 'New search', page_count: 2 })
    const app = mockDesktopApp([a, b])
    const old = deferred<ParsedBlockRow[]>(), missing = deferred<ParsedBlockRow[]>()
    const parsed = makeBlock(b.id, 'parsed', 'Already parsed')
    const hit = makeBlock(b.id, 'native-hit', 'Native-only match', 1)
    app.nativePdf.mockResolvedValue(true)
    app.getBlocks.mockImplementation(async (id, page) => id === a.id ? (page === null ? old.promise : []) : [parsed])
    app.getNative.mockImplementation((_id, page) => page === 1 ? missing.promise : Promise.resolve([]))
    const search = async () => {
      fireEvent.keyDown(window, { key: 'f', metaKey: true })
      fireEvent.change(await screen.findByRole('searchbox', { name: '文档内搜索' }), { target: { value: 'Native-only match' } })
    }
    try {
      render(<App />)
      await app.openBook(a)
      await search()
      await waitFor(() => expect(app.getBlocks).toHaveBeenCalledWith(a.id, null))
      fireEvent.click(screen.getByRole('button', { name: '资源库' }))
      await app.openBook(b)
      expect(screen.queryByRole('searchbox', { name: '文档内搜索' })).not.toBeInTheDocument()
      await search()
      await waitFor(() => expect(app.getNative).toHaveBeenCalledWith(b.id, 1))
      await act(async () => old.resolve([]))
      expect(screen.getByText('正在读取全文…')).toBeInTheDocument()
      await act(async () => missing.reject('第二页读取失败'))
      expect(await screen.findByText('第二页读取失败')).toBeInTheDocument()
      expect(screen.queryByText('0 处匹配')).not.toBeInTheDocument()
      app.getNative.mockResolvedValue([hit])
      fireEvent.click(screen.getByRole('button', { name: '重试全文搜索' }))
      expect(await screen.findByText('1 / 1')).toBeInTheDocument()
      fireEvent.click(screen.getByRole('button', { name: '下一处匹配' }))
      expect(await screen.findByText(hit.text)).toBeInTheDocument()
    } finally { app.cleanup() }
  })

  it('keeps EPUB chapter and snapshot results on their requested page even during the first load', async () => {
    const book = makeBook({ id: 'epub-open', title: 'Pending EPUB', file_format: 'epub', page_count: 2 })
    const app = mockDesktopApp([book])
    const firstChapter = deferred<Awaited<ReturnType<typeof ipc.getEpubChapter>>>()
    const firstSnapshots = deferred<Awaited<ReturnType<typeof ipc.listPageSnapshots>>>()
    const chapter = (index: number, text: string) => ({ index, page_count: 2, title: text, html: '<p>' + text + '</p>', text })
    const snapshot = (page_idx: number, engine_id: string) => ({ book_id: book.id, page_idx, tier: 'basic', engine_id, schema_version: '1', updated_at: page_idx })
    vi.spyOn(ipc, 'getEpubChapter').mockImplementation((_id, page) => page ? Promise.resolve(chapter(1, 'Second chapter')) : firstChapter.promise)
    vi.spyOn(ipc, 'getSnapshotPayload').mockResolvedValue('{"text":"Second chapter payload"}')
    app.snapshots.mockImplementation((_id, page) => page ? Promise.resolve([snapshot(1, 'second-page-engine')]) : firstSnapshots.promise)
    try {
      render(<App />)
      await app.openBook(book)
      expect(screen.getByRole('button', { name: '上一章' })).toBeDisabled()
      fireEvent.click(screen.getByRole('button', { name: '下一章' }))
      expect(screen.queryByText(/second-page-engine/)).not.toBeInTheDocument()
      fireEvent.click(screen.getByTestId('reader-more-trigger'))
      const details = await screen.findByText('解析详情')
      expect(details.closest('details')).not.toHaveAttribute('open')
      fireEvent.click(details)
      const nextSnapshot = await screen.findByRole('button', { name: /second-page-engine/ })
      await act(async () => { firstChapter.resolve(chapter(0, 'Late first chapter')); firstSnapshots.resolve([snapshot(0, 'old-page-engine')]) })
      expect(screen.getByTestId('epub-sandbox-iframe').getAttribute('srcdoc')).toContain('Second chapter')
      expect(screen.queryByText(/old-page-engine/)).not.toBeInTheDocument()
      fireEvent.click(nextSnapshot)
      expect(await screen.findByRole('heading', { name: '解析快照 · 第 2 章' })).toBeInTheDocument()
      expect(screen.getByText(/Second chapter payload/)).toBeInTheDocument()
    } finally { app.cleanup() }
  })

  it('finishes canceled cloud requests quietly and allows translation and companion retries', async () => {
    const book = makeBook({ id: 'canceled', title: 'Cloud confirmation' })
    const app = mockDesktopApp([book])
    const source = makeBlock(book.id, 'source', 'Source awaiting translation')
    const translation = deferred<TranslateBlockResult[]>(), answer = deferred<CompanionReply>()
    const toastError = vi.spyOn(toast, 'error')
    app.getBlocks.mockImplementation(async (_id, page) => page === 0 ? [source] : [])
    const translate = vi.spyOn(ipc, 'translateBlocks').mockReturnValueOnce(translation.promise)
      .mockRejectedValueOnce('已取消本次请求').mockRejectedValueOnce('已取消本次请求').mockResolvedValue([{
        block_id: source.id, source_text: source.text, translated_text: '重试得到译文', from_cache: false, shield_fallback: false,
      }])
    vi.spyOn(ipc, 'askCompanion').mockReturnValueOnce(answer.promise).mockResolvedValue({
      conversation_id: 'retry', message_id: 'reply', content: '重试得到回答', citations: [], valid_refs: [], invalid_refs: [], model: 'test',
    })
    try {
      render(<App />)
      await app.openBook(book)
      await screen.findByText(source.text)
      const bilingual = screen.getByRole('button', { name: '切换双语对照' })
      fireEvent.click(bilingual)
      await waitFor(() => expect(translate).toHaveBeenCalledTimes(1))
      await act(async () => translation.reject('已取消本次请求'))
      expect(toastError).not.toHaveBeenCalledWith('已取消本次请求')
      await act(async () => app.runtime.emit('parse-job-updated', { book_id: book.id, page_idx: 0, status: 'completed' }))
      await act(async () => { await new Promise((resolve) => setTimeout(resolve, 160)) })
      expect(translate).toHaveBeenCalledTimes(1)

      fireEvent.click(screen.getByRole('button', { name: '下一页' }))
      expect(screen.getByLabelText('当前页码')).toHaveValue('2')
      fireEvent.click(screen.getByRole('button', { name: '上一页' }))
      await waitFor(() => expect(translate).toHaveBeenCalledTimes(2))
      fireEvent.click(bilingual)
      const routing = screen.getByTestId('quick-routing-trigger')
      fireEvent.click(routing)
      const retranslate = await screen.findByRole('button', { name: '重译本页' })
      fireEvent.click(retranslate)
      await waitFor(() => expect(translate).toHaveBeenCalledTimes(3))
      await waitFor(() => expect(retranslate).toBeEnabled())
      expect(bilingual).toHaveAttribute('aria-pressed', 'false')
      expect(toastError).not.toHaveBeenCalledWith('已取消本次请求')
      fireEvent.click(retranslate)
      expect(await screen.findByText('重试得到译文')).toBeInTheDocument()
      fireEvent.click(routing)
      expect(routing).toHaveAttribute('aria-expanded', 'false')

      const companionToggle = screen.getByRole('button', { name: '开关伴读面板' })
      fireEvent.click(companionToggle)
      expect(companionToggle).toHaveAttribute('aria-pressed', 'true')
      const composer = await screen.findByLabelText('伴读提问输入', undefined, { timeout: 5000 })
      const send = screen.getByRole('button', { name: '发送问题' })
      fireEvent.change(composer, { target: { value: 'Explain the source' } })
      fireEvent.click(send)
      expect(screen.getByText('正在生成…')).toBeInTheDocument()
      await act(async () => answer.reject('已取消本次请求'))
      expect(screen.queryByText('正在生成…')).not.toBeInTheDocument()
      expect(within(screen.getByTestId('companion-panel')).queryByRole('alert')).not.toBeInTheDocument()
      expect(screen.queryByTestId('companion-unconfigured-banner')).not.toBeInTheDocument()
      fireEvent.change(composer, { target: { value: 'Explain the source again' } })
      expect(send).toBeEnabled()
      fireEvent.click(send)
      expect(await screen.findByText('重试得到回答')).toBeInTheDocument()
    } finally { app.cleanup() }
  })

  it('scopes reply, reasoning, done and error events to the current companion request', async () => {
    const book = makeBook({ id: 'stream', title: 'Companion streams' })
    const app = mockDesktopApp([book])
    const old = deferred<CompanionReply>(), fresh = deferred<CompanionReply>()
    const ask = vi.spyOn(ipc, 'askCompanion').mockReturnValueOnce(old.promise).mockReturnValueOnce(fresh.promise)
    try {
      render(<App />)
      await app.openBook(book)
      fireEvent.click(screen.getByRole('button', { name: '开关伴读面板' }))
      const composer = await screen.findByLabelText('伴读提问输入', undefined, { timeout: 5000 })
      fireEvent.change(composer, { target: { value: 'Old question' } })
      fireEvent.click(screen.getByRole('button', { name: '发送问题' }))
      fireEvent.click(screen.getByRole('button', { name: '新对话' }))
      fireEvent.change(composer, { target: { value: 'New question' } })
      fireEvent.click(screen.getByRole('button', { name: '发送问题' }))
      const oldId = ask.mock.calls[0][0].request_id ?? 'old', newId = ask.mock.calls[1][0].request_id ?? 'new'
      act(() => {
        const emit = (request_id: string, kind: string, text?: string) => app.runtime.emit('companion-stream', { request_id, conversation_id: 'stream', kind, text })
        emit(oldId, 'delta', 'Old content'); emit(oldId, 'reasoning_delta', 'Old reasoning'); emit(oldId, 'done'); emit(oldId, 'error', 'Old error')
        emit(newId, 'reasoning_delta', 'Fresh reasoning'); emit(newId, 'delta', 'Fresh streamed content'); emit(newId, 'done')
      })
      expect(await screen.findByText('Fresh streamed content')).toBeInTheDocument()
      expect(screen.getByText('Fresh reasoning')).toBeInTheDocument()
      for (const text of ['Old content', 'Old reasoning', 'Old error']) expect(screen.queryByText(text)).not.toBeInTheDocument()
      await act(async () => old.reject('late old request'))
      await act(async () => fresh.resolve({ conversation_id: 'fresh', message_id: 'm', content: 'Fresh final answer', citations: [], valid_refs: [], invalid_refs: [], model: 'test' }))
      expect(await screen.findByText('Fresh final answer')).toBeInTheDocument()
    } finally { app.cleanup() }
  })

  it.each(['image/jpeg', 'image/png'])('uses the native crop media type %s and discards an attachment from a previous page', async (mediaType) => {
    const book = makeBook({ id: 'crop', title: 'Native crops', page_count: 3 })
    const other = makeBook({ id: 'other-crop', title: 'Other crops', last_page_idx: 1 })
    const app = mockDesktopApp([book, other])
    app.nativePdf.mockResolvedValue(true)
    const late = deferred<{ ok: boolean; blob: () => Promise<Blob> }>()
    const lateBook = deferred<{ ok: boolean; blob: () => Promise<Blob> }>()
    const decoded = [deferred<void>(), deferred<void>(), deferred<void>()]
    const original = FileReader.prototype.readAsDataURL
    let reads = 0, replies = 0
    vi.spyOn(FileReader.prototype, 'readAsDataURL').mockImplementation(function (this: FileReader, blob) {
      const next = decoded[reads++]
      if (next) this.addEventListener('loadend', () => next.resolve(), { once: true })
      original.call(this, blob)
    })
    const image = { ok: true, blob: async () => new Blob(['image'], { type: mediaType }) }
    vi.stubGlobal('fetch', vi.fn().mockResolvedValueOnce(image).mockReturnValueOnce(late.promise).mockReturnValueOnce(lateBook.promise))
    const ask = vi.spyOn(ipc, 'askCompanion').mockImplementation(async () => ({ conversation_id: 'crop', message_id: 'crop-reply-' + ++replies, content: 'Crop response ' + replies, citations: [], valid_refs: [], invalid_refs: [], model: 'test' }))
    const crop = () => {
      fireEvent.mouseDown(screen.getByTestId('original-pdf-surface'), { button: 0, altKey: true, clientX: 30, clientY: 30 })
      fireEvent.mouseMove(window, { clientX: 200, clientY: 220 })
      fireEvent.mouseUp(window)
    }
    try {
      render(<App />)
      await app.openBook(book)
      crop()
      const composer = await screen.findByLabelText('伴读提问输入')
      expect(screen.getByTestId('companion-attached-context')).toHaveTextContent('已附框选')
      expect(screen.queryByText('已截取框选区域，可输入问题提问')).not.toBeInTheDocument()
      fireEvent.change(composer, { target: { value: 'Question with crop' } })
      fireEvent.click(screen.getByRole('button', { name: '发送问题' }))
      await screen.findByText('Crop response 1')
      expect(ask).toHaveBeenLastCalledWith(expect.objectContaining({ image_media_type: mediaType, image_base64: 'aW1hZ2U=' }))
      crop()
      fireEvent.click(screen.getByRole('button', { name: '下一页' }))
      await act(async () => { late.resolve(image); await decoded[1].promise })
      await waitFor(() => expect(screen.getByLabelText('当前页码')).toHaveValue('2'))
      fireEvent.change(composer, { target: { value: 'Question on the next page' } })
      fireEvent.click(screen.getByRole('button', { name: '发送问题' }))
      expect(ask).toHaveBeenLastCalledWith(expect.objectContaining({ image_base64: null, image_media_type: null }))
      await screen.findByText('Crop response 2')
      crop()
      fireEvent.click(screen.getByRole('button', { name: '资源库' }))
      await app.openBook(other)
      await act(async () => { lateBook.resolve(image); await decoded[2].promise })
      fireEvent.change(await screen.findByLabelText('伴读提问输入'), { target: { value: 'Question in the other book' } })
      fireEvent.click(screen.getByRole('button', { name: '发送问题' }))
      expect(ask).toHaveBeenLastCalledWith(expect.objectContaining({ book_id: other.id, image_base64: null, image_media_type: null }))
      await screen.findByText('Crop response 3')
    } finally { app.cleanup() }
  })

  it('rejects an old translation when a background reparse reuses the block ID', async () => {
    const book = makeBook({ id: 'tr', title: 'Changed translation source' })
    const app = mockDesktopApp([book])
    let block = makeBlock(book.id, 'same', 'Original source')
    app.getBlocks.mockImplementation(async () => [block])
    const old = deferred<TranslateBlockResult[]>(), fresh = deferred<TranslateBlockResult[]>()
    const translate = vi.spyOn(ipc, 'translateBlocks').mockReturnValueOnce(old.promise).mockReturnValueOnce(fresh.promise)
    const result = (source_text: string, translated_text: string) => [{ block_id: 'same', source_text, translated_text, from_cache: false, shield_fallback: false }]
    try {
      render(<App />)
      await app.openBook(book)
      expect(await screen.findByText(block.text)).toBeInTheDocument()
      fireEvent.click(screen.getByRole('button', { name: '切换双语对照' }))
      await waitFor(() => expect(translate).toHaveBeenCalledTimes(1))
      block = { ...block, text: 'Corrected source' }
      act(() => app.runtime.emit('parse-job-updated', { book_id: book.id, page_idx: 0, status: 'completed' }))
      expect(await screen.findByText('Corrected source')).toBeInTheDocument()
      await waitFor(() => expect(translate).toHaveBeenCalledTimes(2))
      await act(async () => fresh.resolve(result('Corrected source', 'Corrected translation')))
      expect(await screen.findByText('Corrected translation')).toBeInTheDocument()
      await act(async () => old.resolve(result('Original source', 'Obsolete translation')))
      expect(screen.getByText('Corrected translation')).toBeInTheDocument()
      expect(screen.queryByText('Obsolete translation')).not.toBeInTheDocument()
    } finally { app.cleanup() }
  })

  it('keeps quick routing when settings subsequently saves the proxy', async () => {
    const app = mockDesktopApp([])
    try {
      render(<App />)
      fireEvent.click(screen.getByRole('button', { name: '设置' }))
      expect(await screen.findByTestId('proxy-settings-card')).toBeInTheDocument()
      fireEvent.click(screen.getByTestId('quick-routing-trigger'))
      fireEvent.click(screen.getByTestId('quick-route-target-chat'))
      const cloud = await screen.findByRole('option', { name: '云端' })
      fireEvent.pointerDown(cloud); fireEvent.mouseDown(cloud); fireEvent.pointerUp(cloud); fireEvent.mouseUp(cloud); fireEvent.click(cloud)
      await waitFor(() => expect(app.readSettings().service_hub.routes.find((r) => r.capability === 'chat')?.target).toBe('cloud'))
      fireEvent.keyDown(screen.getByTestId('quick-route-target-chat'), { key: 'Escape' })
      const proxyWrite = deferred<void>()
      const save = app.saveSettings.getMockImplementation()!
      app.saveSettings.mockImplementationOnce(async (next) => { await proxyWrite.promise; return save(next) })
      const lock = vi.spyOn(ipc, 'setOfflineLock').mockResolvedValue(true)
      const topLock = within(screen.getByRole('banner')).getByRole('switch', { name: STATUS_COPY.offlineLockToggle })
      fireEvent.click(screen.getByTestId('proxy-mode-direct'))
      fireEvent.click(topLock)
      await act(async () => {})
      expect(lock).not.toHaveBeenCalled()
      expect(topLock).toHaveAttribute('aria-checked', 'false')
      await act(async () => proxyWrite.resolve())
      await waitFor(() => expect(app.readSettings().proxy?.mode).toBe('direct'))
      expect(app.readSettings().service_hub.routes.find((r) => r.capability === 'chat')?.target).toBe('cloud')
      expect(lock).toHaveBeenCalledExactlyOnceWith(true)
      expect(topLock).toHaveAttribute('aria-checked', 'true')
    } finally { app.cleanup() }
  })

  it.each([false, true])('signals startup update availability with auto-install %s', async (autoInstall) => {
    const app = mockDesktopApp([])
    vi.mocked(ipc.getSettings).mockResolvedValue({ ...app.readSettings(), updates: { auto_check: true, auto_update: autoInstall } })
    vi.spyOn(ipc, 'checkAppUpdate').mockResolvedValue({ current_version: '0.1.1-alpha.6', latest_version: '0.1.2-alpha.1', latest_tag: 'v0.1.2-alpha.1', release_url: 'https://example.com/release', is_prerelease: true, has_update: true })
    const installed = deferred<string>()
    const install = vi.spyOn(ipc, 'installAppUpdate').mockReturnValue(installed.promise)
    try {
      render(<App />)
      expect(await screen.findByTestId('nav-settings-update-dot')).toHaveAttribute('aria-label', '发现新版本 v0.1.2-alpha.1')
      expect(screen.getByRole('button', { name: '设置' })).toHaveAccessibleDescription('发现新版本 v0.1.2-alpha.1')
      expect(screen.queryByText('发现新版本 v0.1.2-alpha.1')).not.toBeInTheDocument()
      expect(screen.queryByRole('button', { name: '查看更新' })).not.toBeInTheDocument()
      if (autoInstall) {
        expect(install).toHaveBeenCalledWith('v0.1.2-alpha.1')
        expect(await screen.findByText(/正在后台下载并准备更新/)).toBeInTheDocument()
        act(() => app.runtime.emit('app-update-progress', { stage: 'restarting', downloaded_bytes: 200, total_bytes: 200, message: '正在重启至新版本…' }))
        expect(await screen.findByText('正在重启至新版本…')).toBeInTheDocument()
        await act(async () => installed.resolve('已准备重启'))
      } else expect(install).not.toHaveBeenCalled()
    } finally { app.cleanup() }
  })

  it('allows retry after the update command fails without a terminal progress event', async () => {
    const app = mockDesktopApp([])
    vi.spyOn(ipc, 'checkAppUpdate').mockRejectedValueOnce('更新检查不可用').mockResolvedValue({ current_version: '0.1.1-alpha.6', latest_version: '0.1.2-alpha.1', latest_tag: 'v0.1.2-alpha.1', release_url: 'https://example.com/release', is_prerelease: true, has_update: true })
    const download = deferred<string>()
    const install = vi.spyOn(ipc, 'installAppUpdate').mockReturnValue(download.promise)
    try {
      render(<App />)
      fireEvent.click(screen.getByRole('button', { name: '设置' }))
      fireEvent.click(await screen.findByTestId('settings-tab-advanced'))
      fireEvent.click(await screen.findByTestId('check-app-update-btn'))
      const updateCard = screen.getByTestId('app-update-card')
      expect(await within(updateCard).findByText('更新检查不可用')).toBeInTheDocument()
      expect(screen.getByTestId('app-update-status-badge')).toHaveTextContent('检查更新失败')
      expect(screen.getAllByText('更新检查不可用')).toHaveLength(1)
      fireEvent.click(screen.getByTestId('check-app-update-btn'))
      const installButton = await screen.findByTestId('install-app-update-btn')
      expect(screen.getAllByText('发现新版本 v0.1.2-alpha.1')).toHaveLength(1)
      fireEvent.click(installButton)
      act(() => app.runtime.emit('app-update-progress', { stage: 'downloading', downloaded_bytes: 100, total_bytes: 200 }))
      expect(screen.getByTestId('app-update-progress')).toHaveTextContent('50%')
      await act(async () => download.reject('解包出错'))
      expect(await within(updateCard).findByText('解包出错')).toBeInTheDocument()
      expect(screen.getByTestId('app-update-status-badge')).toHaveTextContent('安装更新失败')
      expect(screen.getAllByText('解包出错')).toHaveLength(1)
      expect(screen.queryByTestId('app-update-progress')).not.toBeInTheDocument()
      expect(screen.getByTestId('check-app-update-btn')).toBeEnabled()
      expect(screen.getByTestId('install-app-update-btn')).toBeEnabled()
      fireEvent.click(screen.getByTestId('install-app-update-btn'))
      expect(install).toHaveBeenCalledTimes(2)
    } finally { app.cleanup() }
  })

  it('stores the two TextIn credentials independently through the existing Vault commands', async () => {
    const app = mockDesktopApp([])
    const statuses = vi.mocked(ipc.getSecretStatus)
    const setSecret = vi.spyOn(ipc, 'setSecret').mockImplementation(async (key_id) => ({ key_id, configured: true }))
    try {
      render(<App />)
      fireEvent.click(screen.getByRole('button', { name: '设置' }))
      fireEvent.click(await screen.findByTestId('settings-tab-providers'))
      fireEvent.click(await screen.findByTestId('provider-tab-textin'))
      const appId = screen.getByLabelText('App ID')
      const code = screen.getByLabelText('Secret Code')
      fireEvent.change(appId, { target: { value: 'mock-app-id' } })
      fireEvent.keyDown(appId, { key: 'Enter' })
      fireEvent.change(code, { target: { value: 'mock-secret-code' } })
      fireEvent.keyDown(code, { key: 'Enter' })
      await waitFor(() => expect(setSecret.mock.calls).toEqual([['textin_app_id', 'mock-app-id'], ['textin_secret', 'mock-secret-code']]))
      expect(statuses).toHaveBeenCalledWith(expect.arrayContaining(['textin_app_id', 'textin_secret']))
      expect(app.saveSettings).not.toHaveBeenCalled()
    } finally { app.cleanup() }
  })

  it('finds recovery tasks that appear after the library first queried an empty queue', async () => {
    vi.useFakeTimers()
    const app = mockDesktopApp([])
    vi.mocked(ipc.listParseJobs).mockResolvedValueOnce([]).mockResolvedValue([{
      id: 'recovery', book_id: 'pending', page_idx: 2, priority: 'p3_background_index', kind: 'parse', tier: 'standard',
      engine_id: 'ovis_ocr3', label: '复排第 3 页', status: 'queued', created_at_ms: 1, updated_at_ms: 1, seq: 1,
    }])
    try {
      await act(async () => { render(<App />) })
      expect(screen.queryByTestId('parse-jobs-banner')).not.toBeInTheDocument()
      await act(async () => { await vi.advanceTimersByTimeAsync(8000) })
      expect(screen.getByRole('button', { name: '取消任务 复排第 3 页' })).toBeInTheDocument()
    } finally { app.cleanup(); vi.useRealTimers() }
  })

  it('adds the force key to the translation IPC payload only for an explicit retranslation', async () => {
    const runtime = installMockTauriRuntime()
    const tauri = (window as unknown as { __TAURI_INTERNALS__: { invoke: (cmd: string, args?: Record<string, unknown>) => Promise<unknown> } }).__TAURI_INTERNALS__
    const invoke = vi.spyOn(tauri, 'invoke')
    try {
      await ipc.translateBlocks(null, [], 'auto', 'en')
      await ipc.translateBlocks(null, [], 'auto', 'en', null, true)
      const args = { bookId: null, blocks: [], sourceLang: 'auto', targetLang: 'en', glossaryHash: null }
      expect(invoke.mock.calls.map(([cmd, payload]) => [cmd, payload])).toEqual([
        ['translate_blocks', args], ['translate_blocks', { ...args, force: true }],
      ])
    } finally { invoke.mockRestore(); runtime.cleanup() }
  })
})

function walkFiles(dir: string, filterFn: (fullPath: string) => boolean = () => true): string[] {
  const out: string[] = []
  if (!fs.existsSync(dir)) return out
  for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
    const full = path.join(dir, entry.name)
    if (entry.isDirectory()) {
      out.push(...walkFiles(full, filterFn))
    } else if (filterFn(full)) {
      out.push(full)
    }
  }
  return out
}

// ============================================================================
// Suite 1: SetupDialog 状态机对抗探针回归
// ============================================================================
describe('Challenger Suite 1: SetupDialog state machine adversarial regressions', () => {
  it('persists pack_choice="small_only" and default_parse_tier="basic" BEFORE start_mineru when ONNX is ready without GGUF (F1)', async () => {
    const runtime = installMockTauriRuntime()
    const initialSettings = makeSettings()
    const initialRecommendedStatus = makeSetupStatus({
      packChoice: 'recommended',
      mineruFound: true,
      onnxInstalled: true,
      ggufInstalled: false,
    })
    const smallOnlyReadyStatus = makeSetupStatus({
      packChoice: 'small_only',
      mineruFound: true,
      onnxInstalled: true,
      ggufInstalled: false,
    })
    const smallOnlyRunningStatus = makeSetupStatus({
      packChoice: 'small_only',
      mineruFound: true,
      onnxInstalled: true,
      ggufInstalled: false,
      reachable: true,
    })

    const callOrder: Array<{
      op: 'saveSettings' | 'startMineru'
      packChoice?: MinerUPackChoice
      defaultTier?: string
    }> = []
    let persisted = structuredClone(initialSettings)
    let started = false

    const spySave = vi.spyOn(ipc, 'saveSettings').mockImplementation(async (next) => {
      persisted = structuredClone(next)
      callOrder.push({
        op: 'saveSettings',
        packChoice: next.setup?.pack_choice,
        defaultTier: next.service_hub.default_parse_tier,
      })
      return structuredClone(persisted)
    })
    const spyStart = vi.spyOn(ipc, 'startMineru').mockImplementation(async () => {
      started = true
      callOrder.push({
        op: 'startMineru',
        packChoice: persisted.setup?.pack_choice,
        defaultTier: persisted.service_hub.default_parse_tier,
      })
      return {
        reachable: true,
        status: 'ok',
        version: '4.5.6',
        endpoint: 'http://127.0.0.1:8000/v1',
      }
    })
    const spyStatus = vi.spyOn(ipc, 'getSetupStatus').mockImplementation(async (pack) => {
      const effective = pack ?? persisted.setup?.pack_choice ?? 'recommended'
      if (effective === 'small_only') {
        return started ? smallOnlyRunningStatus : smallOnlyReadyStatus
      }
      return initialRecommendedStatus
    })

    function ControlledSetup() {
      const [open, setOpen] = useState(true)
      const [st, setSt] = useState(initialRecommendedStatus)
      const [cfg, setCfg] = useState(initialSettings)
      return open ? (
        <SetupDialog
          open={open}
          status={st}
          settings={cfg}
          offlineLock={false}
          onOpenChange={setOpen}
          onStatusChange={setSt}
          onSettingsChange={setCfg}
        />
      ) : (
        <div data-testid="setup-closed" />
      )
    }

    try {
      render(<ControlledSetup />)
      // Switch to small_only -> ONNX is already present so button switches to "启动 MinerU"
      fireEvent.click(screen.getByRole('radio', { name: /仅小模型/ }))
      const startBtn = await screen.findByRole('button', { name: SETUP_COPY.start })
      fireEvent.click(startBtn)

      await waitFor(() => {
        expect(screen.getByTestId('setup-closed')).toBeInTheDocument()
      })

      const startIdx = callOrder.findIndex((c) => c.op === 'startMineru')
      expect(startIdx).toBeGreaterThan(-1)
      const saveBeforeStart = callOrder
        .slice(0, startIdx)
        .filter((c) => c.op === 'saveSettings')
      expect(
        saveBeforeStart.length,
        'saveSettings MUST run before startMineru so backend launches with small_only/basic',
      ).toBeGreaterThan(0)
      expect(callOrder[startIdx].packChoice).toBe('small_only')
      expect(callOrder[startIdx].defaultTier).toBe('basic')
      expect(persisted.setup?.pack_choice).toBe('small_only')
      expect(persisted.service_hub.default_parse_tier).toBe('basic')
    } finally {
      cleanup()
      spySave.mockRestore()
      spyStart.mockRestore()
      spyStatus.mockRestore()
      runtime.cleanup()
    }
  })

  it('keeps small_only 15-file ONNX checklist after one-click MinerU install instead of drifting back to recommended (17 files with GGUF) (F2)', async () => {
    const runtime = installMockTauriRuntime()
    let persisted = makeSettings() // persisted pack_choice is still 'recommended'

    const missingRecommended = makeSetupStatus({
      packChoice: 'recommended',
      mineruFound: false,
      onnxInstalled: false,
      ggufInstalled: false,
    })
    const missingSmallOnly = makeSetupStatus({
      packChoice: 'small_only',
      mineruFound: false,
      onnxInstalled: false,
      ggufInstalled: false,
    })
    const installedSmallOnly = makeSetupStatus({
      packChoice: 'small_only',
      mineruFound: true,
      onnxInstalled: false,
      ggufInstalled: false,
    })
    const installedRecommended = makeSetupStatus({
      packChoice: 'recommended',
      mineruFound: true,
      onnxInstalled: false,
      ggufInstalled: false,
    })

    let mineruInstalled = false
    const spySave = vi.spyOn(ipc, 'saveSettings').mockImplementation(async (next) => {
      persisted = structuredClone(next)
      return structuredClone(persisted)
    })
    const spyStatus = vi.spyOn(ipc, 'getSetupStatus').mockImplementation(async (pack) => {
      const effective = pack ?? persisted.setup?.pack_choice ?? 'recommended'
      if (effective === 'small_only') {
        return mineruInstalled ? installedSmallOnly : missingSmallOnly
      }
      return mineruInstalled ? installedRecommended : missingRecommended
    })
    // Mirror real Rust `install_mineru` (`src-tauri/src/commands/mod.rs:1627`), which returns
    // `get_setup_status_inner(&state, None)` using persisted `settings.setup.pack_choice`.
    const spyInstall = vi.spyOn(ipc, 'installMineru').mockImplementation(async () => {
      mineruInstalled = true
      return persisted.setup?.pack_choice === 'small_only'
        ? installedSmallOnly
        : installedRecommended
    })

    function ControlledSetup() {
      const [st, setSt] = useState(missingRecommended)
      const [cfg, setCfg] = useState(persisted)
      return (
        <SetupDialog
          open
          status={st}
          settings={cfg}
          offlineLock={false}
          onOpenChange={vi.fn()}
          onStatusChange={setSt}
          onSettingsChange={setCfg}
        />
      )
    }

    try {
      render(<ControlledSetup />)

      // Step 1: User selects small_only (15 files, no GGUF)
      fireEvent.click(screen.getByRole('radio', { name: /仅小模型/ }))
      await waitFor(() => {
        expect(screen.getByText(/待下载 15 个文件/)).toBeInTheDocument()
      })
      expect(screen.queryByText(/MinerU2\.5-Pro-2605-1\.2B-GGUF/)).not.toBeInTheDocument()

      // Step 2: User clicks one-click install MinerU 4.5.6
      fireEvent.click(screen.getByTestId('setup-install-mineru'))
      await waitFor(() => {
        expect(screen.getByText(/^已找到 MinerU/)).toBeInTheDocument()
      })

      // Checklist MUST remain on small_only (15 files, zero GGUF), NOT drift back to recommended (17 files)
      expect(screen.getByRole('radio', { name: /仅小模型/ })).toBeChecked()
      expect(screen.getByText(/待下载 15 个文件/)).toBeInTheDocument()
      expect(screen.queryByText(/待下载 17 个文件/)).not.toBeInTheDocument()
      expect(screen.queryByText(/MinerU2\.5-Pro-2605-1\.2B-GGUF/)).not.toBeInTheDocument()
    } finally {
      cleanup()
      spySave.mockRestore()
      spyStatus.mockRestore()
      spyInstall.mockRestore()
      runtime.cleanup()
    }
  })

  it('prevents closing/unmounting SetupDialog on Escape while MinerU installation is in flight (F3a)', async () => {
    const runtime = installMockTauriRuntime()
    const installPending = deferred<SetupStatus>()

    const missingMineru = makeSetupStatus({
      packChoice: 'small_only',
      mineruFound: false,
      onnxInstalled: false,
      ggufInstalled: false,
    })

    const spyInstall = vi.spyOn(ipc, 'installMineru').mockReturnValue(installPending.promise)

    function InstallHarness() {
      const [open, setOpen] = useState(true)
      return open ? (
        <SetupDialog
          open={open}
          status={missingMineru}
          settings={makeSettings()}
          offlineLock={false}
          onOpenChange={setOpen}
          onStatusChange={vi.fn()}
          onSettingsChange={vi.fn()}
        />
      ) : (
        <div data-testid="unmounted-install" />
      )
    }

    try {
      render(<InstallHarness />)
      fireEvent.click(screen.getByTestId('setup-install-mineru'))
      expect(await screen.findByTestId('setup-cancel-install')).toBeInTheDocument()

      fireEvent.keyDown(document, { key: 'Escape' })
      expect(screen.queryByTestId('unmounted-install')).not.toBeInTheDocument()
      expect(screen.getByTestId('setup-dialog')).toBeInTheDocument()
      expect(screen.getByTestId('setup-cancel-install')).toBeInTheDocument()
    } finally {
      cleanup()
      await act(async () => {
        installPending.reject(new Error('cleanup'))
        await installPending.promise.catch(() => {})
      })
      spyInstall.mockRestore()
      runtime.cleanup()
    }
  })

  it('prevents closing/unmounting SetupDialog on Escape while model download is in flight (F3b)', async () => {
    const runtime = installMockTauriRuntime()
    const downloadPending = deferred<{ target_path: string; bytes_written: number; sha256: string }>()

    const readyMineruMissingModels = makeSetupStatus({
      packChoice: 'small_only',
      mineruFound: true,
      onnxInstalled: false,
      ggufInstalled: false,
    })

    const spySave = vi.spyOn(ipc, 'saveSettings').mockImplementation(async (next) => next)
    const spyStatus = vi.spyOn(ipc, 'getSetupStatus').mockResolvedValue(readyMineruMissingModels)
    const spyDownload = vi.spyOn(ipc, 'downloadModel').mockReturnValue(downloadPending.promise)

    function DownloadHarness() {
      const [open, setOpen] = useState(true)
      return open ? (
        <SetupDialog
          open={open}
          status={readyMineruMissingModels}
          settings={makeSettings()}
          offlineLock={false}
          onOpenChange={setOpen}
          onStatusChange={vi.fn()}
          onSettingsChange={vi.fn()}
        />
      ) : (
        <div data-testid="unmounted-download" />
      )
    }

    try {
      render(<DownloadHarness />)
      fireEvent.click(screen.getByRole('button', { name: SETUP_COPY.download }))
      expect(await screen.findByTestId('setup-cancel-download')).toBeInTheDocument()

      fireEvent.keyDown(document, { key: 'Escape' })
      expect(screen.queryByTestId('unmounted-download')).not.toBeInTheDocument()
      expect(screen.getByTestId('setup-dialog')).toBeInTheDocument()
      expect(screen.getByTestId('setup-cancel-download')).toBeInTheDocument()
    } finally {
      cleanup()
      await act(async () => {
        downloadPending.reject(new Error('cleanup'))
        await downloadPending.promise.catch(() => {})
      })
      spySave.mockRestore()
      spyStatus.mockRestore()
      spyDownload.mockRestore()
      runtime.cleanup()
    }
  })

  it('upgrades cleanly from small_only to recommended: downloads missing GGUF, restores standard tier before starting MinerU, refreshes status, and closes', async () => {
    const runtime = installMockTauriRuntime()
    let persisted = makeSettings({
      service_hub: { ...structuredClone(FALLBACK_PRESETS.hybrid_fast), default_parse_tier: 'basic' },
      setup: {
        completed: true,
        deferred: false,
        auto_start_mineru: true,
        mineru_choice: 'local',
        pack_choice: 'small_only',
      },
    })

    const smallReady = makeSetupStatus({
      packChoice: 'small_only',
      mineruFound: true,
      onnxInstalled: true,
      ggufInstalled: false,
      reachable: true,
    })
    const recMissingGguf = makeSetupStatus({
      packChoice: 'recommended',
      mineruFound: true,
      onnxInstalled: true,
      ggufInstalled: false,
      reachable: true,
    })
    const recAllReady = makeSetupStatus({
      packChoice: 'recommended',
      mineruFound: true,
      onnxInstalled: true,
      ggufInstalled: true,
      reachable: true,
    })

    let ggufDownloadedCount = 0
    const downloadedFiles: string[] = []
    const timeline: string[] = []

    const spySave = vi.spyOn(ipc, 'saveSettings').mockImplementation(async (next) => {
      persisted = structuredClone(next)
      timeline.push(
        `save:${next.setup?.pack_choice}:${next.service_hub.default_parse_tier}:completed=${String(next.setup?.completed)}`,
      )
      return structuredClone(persisted)
    })
    const spyStatus = vi.spyOn(ipc, 'getSetupStatus').mockImplementation(async (pack) => {
      const effective = pack ?? persisted.setup?.pack_choice ?? 'recommended'
      if (effective === 'small_only') return smallReady
      return ggufDownloadedCount >= 2 ? recAllReady : recMissingGguf
    })
    const spyDownload = vi.spyOn(ipc, 'downloadModel').mockImplementation(async (modelId, filename) => {
      downloadedFiles.push(`${modelId}::${filename}`)
      ggufDownloadedCount += 1
      runtime.emit('model-download-progress', {
        model_id: modelId,
        filename,
        downloaded_bytes: 531_066_496,
        total_bytes: 531_066_496,
      })
      return { target_path: `/tmp/${filename}`, bytes_written: 531_066_496, sha256: 'ok' }
    })
    const spyHealth = vi.spyOn(ipc, 'checkMineruHealth').mockResolvedValue({
      reachable: true,
      status: 'ok',
      version: '4.5.6',
      endpoint: 'http://127.0.0.1:8000/v1',
    })
    const spyStop = vi.spyOn(ipc, 'stopMineru').mockImplementation(async () => {
      timeline.push('stopMineru')
    })
    const spyStart = vi.spyOn(ipc, 'startMineru').mockImplementation(async () => {
      timeline.push(`startMineru:${persisted.service_hub.default_parse_tier}`)
      return {
        reachable: true,
        status: 'ok',
        version: '4.5.6',
        endpoint: 'http://127.0.0.1:8000/v1',
      }
    })

    function UpgradeHarness() {
      const [open, setOpen] = useState(true)
      const [st, setSt] = useState(smallReady)
      const [cfg, setCfg] = useState(persisted)
      return open ? (
        <SetupDialog
          open={open}
          status={st}
          settings={cfg}
          offlineLock={false}
          onOpenChange={setOpen}
          onStatusChange={setSt}
          onSettingsChange={setCfg}
        />
      ) : (
        <div data-testid="upgrade-done" />
      )
    }

    try {
      render(<UpgradeHarness />)
      expect(screen.getByRole('radio', { name: /仅小模型/ })).toBeChecked()

      fireEvent.click(screen.getByRole('radio', { name: /常用模型包/ }))
      const dlBtn = await screen.findByRole('button', { name: SETUP_COPY.download })
      fireEvent.click(dlBtn)

      await waitFor(() => {
        expect(screen.getByTestId('upgrade-done')).toBeInTheDocument()
      })

      expect(downloadedFiles).toEqual([
        'MinerU2.5-Pro-2605-1.2B-GGUF::MinerU2.5-Pro-2605-1.2B-Q8_0.gguf',
        'MinerU2.5-Pro-2605-1.2B-GGUF::mmproj-MinerU2.5-Pro-2605-1.2B-Q8_0.gguf',
      ])
      expect(timeline).toContain('startMineru:standard')
      expect(persisted.setup?.pack_choice).toBe('recommended')
      expect(persisted.setup?.completed).toBe(true)
      expect(persisted.service_hub.default_parse_tier).toBe('standard')
      expect(spyStop).toHaveBeenCalledTimes(1)
      expect(spyStart).toHaveBeenCalledTimes(1)
    } finally {
      cleanup()
      spySave.mockRestore()
      spyStatus.mockRestore()
      spyDownload.mockRestore()
      spyHealth.mockRestore()
      spyStop.mockRestore()
      spyStart.mockRestore()
      runtime.cleanup()
    }
  })
})

// ============================================================================
// Suite 2: ServiceHub / ProviderEditor / App 竞态与状态同步探针回归
// ============================================================================
describe('Challenger Suite 2: ServiceHub, ProviderEditor & App sync and concurrency races', () => {
  it('clears setupNeeded promptly in App after switching to cloud_lite preset (F4)', async () => {
    const runtime = installMockTauriRuntime()
    let persisted = makeSettings()
    persisted.service_hub.routes = persisted.service_hub.routes.map((r) =>
      r.capability === 'ocr' ? { ...r, provider_id: 'mineru_local', model_id: 'MinerU-4.5-standard' } : r,
    )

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
    const spyGetSettings = vi.spyOn(ipc, 'getSettings').mockImplementation(async () =>
      structuredClone(persisted),
    )
    const spySaveSettings = vi.spyOn(ipc, 'saveSettings').mockImplementation(async (next) => {
      persisted = structuredClone(next)
      return structuredClone(persisted)
    })
    const spyPresets = vi.spyOn(ipc, 'getPresets').mockResolvedValue(structuredClone(FALLBACK_PRESETS))
    const spyProviders = vi
      .spyOn(ipc, 'listProviders')
      .mockResolvedValue(structuredClone(FALLBACK_PROVIDERS))
    const spyCatalog = vi
      .spyOn(ipc, 'listModelCatalog')
      .mockResolvedValue(structuredClone(FALLBACK_MODELS))
    const spyBudget = vi.spyOn(ipc, 'getMemoryBudget').mockResolvedValue({
      device_profile: 'M1 Pro 16GB',
      total_unified_memory_mb: 16_384,
      app_safe_limit_mb: 8_704,
      naive_sum_mb: 24,
      peak_active_mb: 24,
      resident_mb: 0,
      active_local_providers: ['mdx_local'],
      mutual_exclusion_groups: [],
      over_safe_limit: false,
      pressure_level: 'normal',
      vlm_idle_unload_secs: 90,
      translator_idle_unload_secs: 180,
      summary: 'ok',
    })
    const spySecrets = vi.spyOn(ipc, 'getSecretStatus').mockResolvedValue([])
    const spyChatReadiness = vi.spyOn(ipc, 'checkChatReadiness').mockResolvedValue({
      configured: true,
      provider_id: 'deepseek',
      model_id: 'deepseek-v4-pro',
      has_cloud_key: true,
    })
    const spySetupStatus = vi.spyOn(ipc, 'getSetupStatus').mockImplementation(async () => {
      const localOcr = persisted.service_hub.routes.some(
        (r) => r.capability === 'ocr' && r.enabled && r.provider_id === 'mineru_local',
      )
      return makeSetupStatus({
        packChoice: 'recommended',
        mineruFound: false,
        onnxInstalled: false,
        ggufInstalled: false,
        localOcr,
        showSetup: false,
      })
    })
    const spyHealth = vi.spyOn(ipc, 'checkMineruHealth').mockResolvedValue({
      reachable: false,
      status: 'stopped',
      endpoint: 'http://127.0.0.1:8000/v1',
    })
    const spyJobs = vi.spyOn(ipc, 'listParseJobs').mockResolvedValue([])

    try {
      render(<App />)
      // Initially hybrid_fast (local_ocr = true, runtime_ready = false) -> setup button visible on Library
      expect(await screen.findByRole('button', { name: '配置 MinerU' })).toBeInTheDocument()

      // Switch to Settings -> click cloud_lite preset
      fireEvent.click(screen.getByRole('button', { name: '设置' }))
      const cloudLiteBtn = await screen.findByTestId('preset-cloud_lite')
      fireEvent.click(cloudLiteBtn)

      await waitFor(() => {
        expect(persisted.service_hub.preset).toBe('cloud_lite')
      })

      // setupNeeded MUST clear now that OCR routes to mineru_cloud
      await waitFor(() => {
        expect(screen.queryByTestId('open-setup')).not.toBeInTheDocument()
      })

      fireEvent.click(screen.getByRole('button', { name: '资源库' }))
      await waitFor(() => {
        expect(screen.queryByRole('button', { name: '配置 MinerU' })).not.toBeInTheDocument()
      })
    } finally {
      cleanup()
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
      spyChatReadiness.mockRestore()
      spySetupStatus.mockRestore()
      spyHealth.mockRestore()
      spyJobs.mockRestore()
      runtime.cleanup()
    }
  })

  it('displays read-only default model download path without editable input and reveals installed models in Finder (F4b / R1.4)', async () => {
    const runtime = installMockTauriRuntime()
    const persisted = makeSettings()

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
    const spyGetSettings = vi.spyOn(ipc, 'getSettings').mockImplementation(async () =>
      structuredClone(persisted),
    )
    const spyPresets = vi.spyOn(ipc, 'getPresets').mockResolvedValue(structuredClone(FALLBACK_PRESETS))
    const spyProviders = vi
      .spyOn(ipc, 'listProviders')
      .mockResolvedValue(structuredClone(FALLBACK_PROVIDERS))
    const spyCatalog = vi.spyOn(ipc, 'listModelCatalog').mockResolvedValue(
      FALLBACK_MODELS.map((m) =>
        m.entry.id === 'MinerU-4.5_models_onnx' ? { ...m, installed: true } : m,
      ),
    )
    const spyBudget = vi.spyOn(ipc, 'getMemoryBudget').mockResolvedValue({
      device_profile: 'M1 Pro 16GB',
      total_unified_memory_mb: 16_384,
      app_safe_limit_mb: 8_704,
      naive_sum_mb: 4_180,
      peak_active_mb: 4_180,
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
    const spyChatReadiness = vi.spyOn(ipc, 'checkChatReadiness').mockResolvedValue({
      configured: true,
      provider_id: 'omlx',
      model_id: null,
      has_cloud_key: false,
    })
    const spySetupStatus = vi.spyOn(ipc, 'getSetupStatus').mockResolvedValue(
      makeSetupStatus({
        packChoice: 'recommended',
        mineruFound: true,
        onnxInstalled: true,
        ggufInstalled: true,
        localOcr: true,
        showSetup: false,
      }),
    )
    const spyHealth = vi.spyOn(ipc, 'checkMineruHealth').mockResolvedValue({
      reachable: false,
      status: 'stopped',
      endpoint: 'http://127.0.0.1:8000/v1',
    })
    const spyJobs = vi.spyOn(ipc, 'listParseJobs').mockResolvedValue([])
    const spyReveal = vi
      .spyOn(ipc, 'revealModelInFinder')
      .mockResolvedValue('/Users/test/Library/Application Support/com.folio-mac.app/models/MinerU-4.5_models_onnx')

    try {
      render(<App />)

      fireEvent.click(screen.getByRole('button', { name: '设置' }))
      fireEvent.click(await screen.findByTestId('settings-tab-providers'))
      fireEvent.click(await screen.findByTestId('provider-tab-mineru_local'))

      // Default download path is read-only (not an editable input)
      const readonlyDir = await screen.findByTestId('readonly-model-dir')
      expect(readonlyDir).toHaveTextContent(
        '~/Library/Application Support/com.folio-mac.app/models',
      )
      expect(screen.queryByLabelText(SERVICE_HUB_COPY.modelDirLabel)).not.toBeInTheDocument()

      // Concrete model filenames are hidden from the model download page
      expect(screen.queryByText(/inference\.onnx/)).not.toBeInTheDocument()
      expect(screen.queryByText(/weights\.data/)).not.toBeInTheDocument()

      // Installed model offers Reveal in Finder button calling ipc.revealModelInFinder
      const revealBtn = await screen.findByTestId('reveal-model-MinerU-4.5_models_onnx')
      fireEvent.click(revealBtn)
      await waitFor(() => {
        expect(spyReveal).toHaveBeenCalledWith('MinerU-4.5_models_onnx')
      })
    } finally {
      cleanup()
      spyListBooks.mockRestore()
      spyListExcerpts.mockRestore()
      spyNativePdf.mockRestore()
      spyAppInfo.mockRestore()
      spyGetSettings.mockRestore()
      spyPresets.mockRestore()
      spyProviders.mockRestore()
      spyCatalog.mockRestore()
      spyBudget.mockRestore()
      spySecrets.mockRestore()
      spyChatReadiness.mockRestore()
      spySetupStatus.mockRestore()
      spyHealth.mockRestore()
      spyJobs.mockRestore()
      spyReveal.mockRestore()
      runtime.cleanup()
    }
  })

  it('orders model sources as Hugging Face -> hf-mirror -> ModelScope with Hugging Face default and refreshes listModelCatalog() on switch (F5 / R1.5)', async () => {
    const runtime = installMockTauriRuntime()
    let persisted = makeSettings()

    const spyGetSettings = vi.spyOn(ipc, 'getSettings').mockImplementation(async () =>
      structuredClone(persisted),
    )
    const spySetSource = vi.spyOn(ipc, 'setModelSource').mockImplementation(async (source) => {
      persisted = {
        ...persisted,
        service_hub: { ...persisted.service_hub, model_source: source },
      }
      return structuredClone(persisted.service_hub)
    })
    const spyPresets = vi.spyOn(ipc, 'getPresets').mockResolvedValue(structuredClone(FALLBACK_PRESETS))
    const spyProviders = vi
      .spyOn(ipc, 'listProviders')
      .mockResolvedValue(structuredClone(FALLBACK_PROVIDERS))
    const spyCatalog = vi
      .spyOn(ipc, 'listModelCatalog')
      .mockImplementation(async () => structuredClone(FALLBACK_MODELS))
    const spyBudget = vi.spyOn(ipc, 'getMemoryBudget').mockResolvedValue({
      device_profile: 'M1 Pro 16GB',
      total_unified_memory_mb: 16_384,
      app_safe_limit_mb: 8_704,
      naive_sum_mb: 4_180,
      peak_active_mb: 4_180,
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
      render(
        <ServiceHub
          offlineLock={false}
          initialTab="providers"
          initialProviderId="mineru_local"
          onOfflineLockChange={vi.fn()}
        />,
      )

      await waitFor(() => {
        expect(spyCatalog).toHaveBeenCalledTimes(1)
      })

      // Default source is huggingface and UI order is Hugging Face -> hf-mirror -> ModelScope
      const sourceGroup = screen.getByRole('group', { name: SERVICE_HUB_COPY.modelSourceTitle })
      const sourceBtns = within(sourceGroup).getAllByRole('button')
      expect(sourceBtns.slice(0, 3).map((b) => b.textContent?.trim())).toEqual([
        'Hugging Face',
        'hf-mirror',
        'ModelScope',
      ])
      expect(screen.getByTestId('model-source-huggingface')).toHaveAttribute('aria-pressed', 'true')

      // Switching source to hf_mirror refreshes listModelCatalog()
      fireEvent.click(screen.getByTestId('model-source-hf_mirror'))
      await waitFor(() => {
        expect(spySetSource).toHaveBeenCalledWith('hf_mirror')
        expect(spyCatalog.mock.calls.length).toBeGreaterThanOrEqual(2)
      })
    } finally {
      cleanup()
      spyGetSettings.mockRestore()
      spySetSource.mockRestore()
      spyPresets.mockRestore()
      spyProviders.mockRestore()
      spyCatalog.mockRestore()
      spyBudget.mockRestore()
      spySecrets.mockRestore()
      spyHealth.mockRestore()
      runtime.cleanup()
    }
  })

  it('drops stale out-of-order getBookBlocks response during rapid book switching (loadBookContext)', async () => {
    const runtime = installMockTauriRuntime()
    const restoreLayout = mockVirtualizerLayout()
    const bookA = makeBook({ id: 'bk_a', title: 'Alpha Paper' })
    const bookB = makeBook({ id: 'bk_b', title: 'Beta Paper' })
    const blocksADef = deferred<ParsedBlockRow[]>()
    const blocksBDef = deferred<ParsedBlockRow[]>()

    const spyListBooks = vi.spyOn(ipc, 'listBooks').mockResolvedValue([bookA, bookB])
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
    const spySettings = vi.spyOn(ipc, 'getSettings').mockResolvedValue(
      makeSettings({
        setup: {
          completed: true,
          deferred: false,
          auto_start_mineru: true,
          mineru_choice: 'local',
          pack_choice: 'recommended',
        },
      }),
    )
    const spyChatReadiness = vi.spyOn(ipc, 'checkChatReadiness').mockResolvedValue({
      configured: true,
      provider_id: 'omlx',
      model_id: null,
      has_cloud_key: false,
    })
    const spySetupStatus = vi.spyOn(ipc, 'getSetupStatus').mockResolvedValue(
      makeSetupStatus({
        packChoice: 'recommended',
        mineruFound: true,
        onnxInstalled: true,
        ggufInstalled: true,
        showSetup: false,
      }),
    )
    const spyJobs = vi.spyOn(ipc, 'listParseJobs').mockResolvedValue([])
    const spyGetBlocks = vi.spyOn(ipc, 'getBookBlocks').mockImplementation((bookId) => {
      if (bookId === 'bk_a') return blocksADef.promise
      return blocksBDef.promise
    })
    const spyToc = vi.spyOn(ipc, 'getBookToc').mockResolvedValue([])
    const spySnaps = vi.spyOn(ipc, 'listPageSnapshots').mockResolvedValue([])
    const spyConvs = vi.spyOn(ipc, 'listConversations').mockResolvedValue([])
    const spyViewport = vi.spyOn(ipc, 'updateViewportPriority').mockResolvedValue()

    try {
      render(<App />)
      const cardA = await screen.findByTestId('book-card-bk_a')
      fireEvent.click(within(cardA).getByRole('button', { name: '打开阅读' }))

      // Immediately switch back to Library and open Book B while Book A blocks are still pending
      fireEvent.click(screen.getByRole('button', { name: '资源库' }))
      const cardB = await screen.findByTestId('book-card-bk_b')
      fireEvent.click(within(cardB).getByRole('button', { name: '打开阅读' }))

      await act(async () => {
        blocksBDef.resolve([makeBlock('bk_b', 'blk_b_0', 'Book B Fresh Paragraph')])
      })
      expect(await screen.findByText('Book B Fresh Paragraph')).toBeInTheDocument()

      // Now stale Book A resolves out of order -> MUST be ignored
      await act(async () => {
        blocksADef.resolve([makeBlock('bk_a', 'blk_a_0', 'Book A Stale Paragraph')])
      })
      expect(screen.getByText('Book B Fresh Paragraph')).toBeInTheDocument()
      expect(screen.queryByText('Book A Stale Paragraph')).not.toBeInTheDocument()
    } finally {
      cleanup()
      restoreLayout()
      spyListBooks.mockRestore()
      spyListExcerpts.mockRestore()
      spyNativePdf.mockRestore()
      spyAppInfo.mockRestore()
      spySettings.mockRestore()
      spyChatReadiness.mockRestore()
      spySetupStatus.mockRestore()
      spyJobs.mockRestore()
      spyGetBlocks.mockRestore()
      spyToc.mockRestore()
      spySnaps.mockRestore()
      spyConvs.mockRestore()
      spyViewport.mockRestore()
      runtime.cleanup()
    }
  })

  it('drops stale out-of-order EPUB chapter & snapshot responses on rapid page flipping (handleChangePage) (F6a)', async () => {
    const runtime = installMockTauriRuntime()
    const epubBook = makeBook({
      id: 'bk_epub_race',
      title: 'Race EPUB',
      file_format: 'epub',
      page_count: 5,
      last_page_idx: 0,
    })

    const ch1Def = deferred<{
      index: number
      title: string
      html: string
      text: string
      page_count: number
    }>()
    const ch2Def = deferred<{
      index: number
      title: string
      html: string
      text: string
      page_count: number
    }>()
    const snap1Def = deferred<
      Array<{
        book_id: string
        page_idx: number
        tier: string
        engine_id: string
        schema_version: string
        updated_at: number
      }>
    >()
    const snap2Def = deferred<
      Array<{
        book_id: string
        page_idx: number
        tier: string
        engine_id: string
        schema_version: string
        updated_at: number
      }>
    >()

    const spyListBooks = vi.spyOn(ipc, 'listBooks').mockResolvedValue([epubBook])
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
    const spySettings = vi.spyOn(ipc, 'getSettings').mockResolvedValue(
      makeSettings({
        setup: {
          completed: true,
          deferred: false,
          auto_start_mineru: true,
          mineru_choice: 'local',
          pack_choice: 'recommended',
        },
      }),
    )
    const spyChatReadiness = vi.spyOn(ipc, 'checkChatReadiness').mockResolvedValue({
      configured: true,
      provider_id: 'omlx',
      model_id: null,
      has_cloud_key: false,
    })
    const spySetupStatus = vi.spyOn(ipc, 'getSetupStatus').mockResolvedValue(
      makeSetupStatus({
        packChoice: 'recommended',
        mineruFound: true,
        onnxInstalled: true,
        ggufInstalled: true,
        showSetup: false,
      }),
    )
    const spyJobs = vi.spyOn(ipc, 'listParseJobs').mockResolvedValue([])
    const spyGetBlocks = vi.spyOn(ipc, 'getBookBlocks').mockResolvedValue([])
    const spyToc = vi.spyOn(ipc, 'getBookToc').mockResolvedValue([])
    const spyConvs = vi.spyOn(ipc, 'listConversations').mockResolvedValue([])
    const spyViewport = vi.spyOn(ipc, 'updateViewportPriority').mockResolvedValue()
    const spyProgress = vi.spyOn(ipc, 'updateBookProgress').mockResolvedValue()
    const spyChapter = vi.spyOn(ipc, 'getEpubChapter').mockImplementation(async (_bookId, page) => {
      if (page === 0) {
        return { index: 0, title: 'Ch1', html: '<p>Chapter 1 Initial</p>', text: 'Ch1', page_count: 5 }
      }
      if (page === 1) return ch1Def.promise
      return ch2Def.promise
    })
    const spySnaps = vi.spyOn(ipc, 'listPageSnapshots').mockImplementation(async (_bookId, page) => {
      if (page === 0) return []
      if (page === 1) return snap1Def.promise
      return snap2Def.promise
    })

    try {
      render(<App />)
      const card = await screen.findByTestId('book-card-bk_epub_race')
      fireEvent.click(within(card).getByRole('button', { name: '打开阅读' }))

      await waitFor(() => {
        const iframe = screen.getByTestId('epub-sandbox-iframe')
        expect(iframe.getAttribute('srcdoc') ?? '').toContain('Chapter 1 Initial')
      })

      // Move ahead two chapters before either request resolves.
      const nextBtn = screen.getByRole('button', { name: '下一章' })
      fireEvent.click(nextBtn)
      fireEvent.click(nextBtn)

      // Page 2 resolves FIRST
      await act(async () => {
        ch2Def.resolve({
          index: 2,
          title: 'Ch3',
          html: '<p>Chapter 3 Fresh Target</p>',
          text: 'Ch3',
          page_count: 5,
        })
        snap2Def.resolve([
          {
            book_id: 'bk_epub_race',
            page_idx: 2,
            tier: 'basic',
            engine_id: 'fresh_engine_p2',
            schema_version: '1',
            updated_at: 2,
          },
        ])
      })

      await waitFor(() => {
        expect(screen.getByTestId('epub-sandbox-iframe').getAttribute('srcdoc') ?? '').toContain(
          'Chapter 3 Fresh Target',
        )
      })
      fireEvent.click(screen.getByTestId('reader-more-trigger'))
      fireEvent.click(await screen.findByText('解析详情'))
      expect(screen.getByRole('button', { name: /fresh_engine_p2/ })).toBeInTheDocument()

      // Stale Page 1 resolves LATE -> MUST NOT overwrite Page 2 chapter or snapshots
      await act(async () => {
        ch1Def.resolve({
          index: 1,
          title: 'Ch2',
          html: '<p>Chapter 2 STALE OVERWRITE</p>',
          text: 'Ch2',
          page_count: 5,
        })
        snap1Def.resolve([
          {
            book_id: 'bk_epub_race',
            page_idx: 1,
            tier: 'flash',
            engine_id: 'stale_engine_p1',
            schema_version: '1',
            updated_at: 1,
          },
        ])
      })

      const srcDoc = screen.getByTestId('epub-sandbox-iframe').getAttribute('srcdoc') ?? ''
      expect(srcDoc).toContain('Chapter 3 Fresh Target')
      expect(srcDoc).not.toContain('Chapter 2 STALE OVERWRITE')
      expect(screen.queryByText(/stale_engine_p1/)).not.toBeInTheDocument()
    } finally {
      cleanup()
      spyListBooks.mockRestore()
      spyListExcerpts.mockRestore()
      spyNativePdf.mockRestore()
      spyAppInfo.mockRestore()
      spySettings.mockRestore()
      spyChatReadiness.mockRestore()
      spySetupStatus.mockRestore()
      spyJobs.mockRestore()
      spyGetBlocks.mockRestore()
      spyToc.mockRestore()
      spyConvs.mockRestore()
      spyViewport.mockRestore()
      spyProgress.mockRestore()
      spyChapter.mockRestore()
      spySnaps.mockRestore()
      runtime.cleanup()
    }
  })

  it('ignores delayed parse-job-updated getBookBlocks response for previous book after switching books (F6b)', async () => {
    const runtime = installMockTauriRuntime()
    const restoreLayout = mockVirtualizerLayout()
    const bookA = makeBook({ id: 'bk_evt_a', title: 'Book Event A' })
    const bookB = makeBook({ id: 'bk_evt_b', title: 'Book Event B' })
    const staleEventBlocksDef = deferred<ParsedBlockRow[]>()
    let hasUpdate = false

    const spyListBooks = vi.spyOn(ipc, 'listBooks').mockResolvedValue([bookA, bookB])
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
    const spySettings = vi.spyOn(ipc, 'getSettings').mockResolvedValue(
      makeSettings({
        setup: {
          completed: true,
          deferred: false,
          auto_start_mineru: true,
          mineru_choice: 'local',
          pack_choice: 'recommended',
        },
      }),
    )
    const spyChatReadiness = vi.spyOn(ipc, 'checkChatReadiness').mockResolvedValue({
      configured: true,
      provider_id: 'omlx',
      model_id: null,
      has_cloud_key: false,
    })
    const spySetupStatus = vi.spyOn(ipc, 'getSetupStatus').mockResolvedValue(
      makeSetupStatus({
        packChoice: 'recommended',
        mineruFound: true,
        onnxInstalled: true,
        ggufInstalled: true,
        showSetup: false,
      }),
    )
    const spyJobs = vi.spyOn(ipc, 'listParseJobs').mockResolvedValue([])
    const spyGetBlocks = vi.spyOn(ipc, 'getBookBlocks').mockImplementation((bookId, pageIdx) => {
      if (bookId === 'bk_evt_a' && pageIdx === 0 && hasUpdate) {
        return staleEventBlocksDef.promise
      }
      if (bookId === 'bk_evt_a') {
        return Promise.resolve([makeBlock('bk_evt_a', 'a_init', 'Book A Initial Content')])
      }
      return Promise.resolve([makeBlock('bk_evt_b', 'b_init', 'Book B Active Content')])
    })
    const spyToc = vi.spyOn(ipc, 'getBookToc').mockResolvedValue([])
    const spySnaps = vi.spyOn(ipc, 'listPageSnapshots').mockResolvedValue([])
    const spyConvs = vi.spyOn(ipc, 'listConversations').mockResolvedValue([])
    const spyViewport = vi.spyOn(ipc, 'updateViewportPriority').mockResolvedValue()

    try {
      render(<App />)
      // Open Book A
      const cardA = await screen.findByTestId('book-card-bk_evt_a')
      fireEvent.click(within(cardA).getByRole('button', { name: '打开阅读' }))
      expect(await screen.findByText('Book A Initial Content')).toBeInTheDocument()

      // Backend emits parse-job-updated for Book A page 0 -> kicks off delayed getBookBlocks('bk_evt_a', 0)
      act(() => {
        hasUpdate = true
        runtime.emit('parse-job-updated', {
          book_id: 'bk_evt_a',
          page_idx: 0,
          status: 'completed',
        })
      })

      // Before that response arrives, user switches to Book B
      fireEvent.click(screen.getByRole('button', { name: '资源库' }))
      const cardB = await screen.findByTestId('book-card-bk_evt_b')
      fireEvent.click(within(cardB).getByRole('button', { name: '打开阅读' }))
      expect(await screen.findByText('Book B Active Content')).toBeInTheDocument()

      // Now delayed parse-job-updated response for Book A arrives -> MUST NOT overwrite Book B!
      await act(async () => {
        staleEventBlocksDef.resolve([
          makeBlock('bk_evt_a', 'a_stale_evt', 'Book A STALE EVENT OVERWRITE'),
        ])
      })

      expect(screen.getByText('Book B Active Content')).toBeInTheDocument()
      expect(screen.queryByText('Book A STALE EVENT OVERWRITE')).not.toBeInTheDocument()
    } finally {
      cleanup()
      restoreLayout()
      spyListBooks.mockRestore()
      spyListExcerpts.mockRestore()
      spyNativePdf.mockRestore()
      spyAppInfo.mockRestore()
      spySettings.mockRestore()
      spyChatReadiness.mockRestore()
      spySetupStatus.mockRestore()
      spyJobs.mockRestore()
      spyGetBlocks.mockRestore()
      spyToc.mockRestore()
      spySnaps.mockRestore()
      spyConvs.mockRestore()
      spyViewport.mockRestore()
      runtime.cleanup()
    }
  })

  it('ignores delayed reparsePage response for previous book after switching books (F6c)', async () => {
    const runtime = installMockTauriRuntime()
    const restoreLayout = mockVirtualizerLayout()
    const bookA = makeBook({ id: 'bk_rep_a', title: 'Reparse Book A' })
    const bookB = makeBook({ id: 'bk_rep_b', title: 'Reparse Book B' })
    const reparseDef = deferred<{
      blocks: ParsedBlockRow[]
      snapshots: Array<{
        book_id: string
        page_idx: number
        tier: string
        engine_id: string
        schema_version: string
        updated_at: number
      }>
      engine_id: string
      tier: 'standard'
    }>()

    const spyListBooks = vi.spyOn(ipc, 'listBooks').mockResolvedValue([bookA, bookB])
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
    const spySettings = vi.spyOn(ipc, 'getSettings').mockResolvedValue(
      makeSettings({
        setup: {
          completed: true,
          deferred: false,
          auto_start_mineru: true,
          mineru_choice: 'local',
          pack_choice: 'recommended',
        },
      }),
    )
    const spyChatReadiness = vi.spyOn(ipc, 'checkChatReadiness').mockResolvedValue({
      configured: true,
      provider_id: 'omlx',
      model_id: null,
      has_cloud_key: false,
    })
    const spySetupStatus = vi.spyOn(ipc, 'getSetupStatus').mockResolvedValue(
      makeSetupStatus({
        packChoice: 'recommended',
        mineruFound: true,
        onnxInstalled: true,
        ggufInstalled: true,
        showSetup: false,
      }),
    )
    const spyJobs = vi.spyOn(ipc, 'listParseJobs').mockResolvedValue([])
    const spyGetBlocks = vi.spyOn(ipc, 'getBookBlocks').mockImplementation(async (bookId) => {
      if (bookId === 'bk_rep_a') return [makeBlock('bk_rep_a', 'ra_0', 'Reparse A Initial')]
      return [makeBlock('bk_rep_b', 'rb_0', 'Reparse B Clean Content')]
    })
    const spyToc = vi.spyOn(ipc, 'getBookToc').mockResolvedValue([])
    const spySnaps = vi.spyOn(ipc, 'listPageSnapshots').mockResolvedValue([])
    const spyConvs = vi.spyOn(ipc, 'listConversations').mockResolvedValue([])
    const spyViewport = vi.spyOn(ipc, 'updateViewportPriority').mockResolvedValue()
    const spyReparse = vi.spyOn(ipc, 'reparsePage').mockReturnValue(reparseDef.promise)

    try {
      render(<App />)
      const cardA = await screen.findByTestId('book-card-bk_rep_a')
      fireEvent.click(within(cardA).getByRole('button', { name: '打开阅读' }))
      expect(await screen.findByText('Reparse A Initial')).toBeInTheDocument()

      // Trigger reparse on Book A
      fireEvent.click(screen.getByTestId('reader-more-trigger'))
      fireEvent.click(await screen.findByRole('button', { name: '重新解析' }))
      await waitFor(() => {
        expect(spyReparse).toHaveBeenCalledTimes(1)
      })

      // Switch to Book B while Book A reparse is still in flight
      fireEvent.click(screen.getByRole('button', { name: '资源库' }))
      const cardB = await screen.findByTestId('book-card-bk_rep_b')
      fireEvent.click(within(cardB).getByRole('button', { name: '打开阅读' }))
      expect(await screen.findByText('Reparse B Clean Content')).toBeInTheDocument()

      // Book A reparse finishes late -> MUST NOT overwrite Book B blocks or snapshots
      await act(async () => {
        reparseDef.resolve({
          blocks: [makeBlock('bk_rep_a', 'ra_new', 'Reparse A STALE OVERWRITE')],
          snapshots: [
            {
              book_id: 'bk_rep_a',
              page_idx: 0,
              tier: 'standard',
              engine_id: 'stale_reparse_engine',
              schema_version: '1',
              updated_at: 99,
            },
          ],
          engine_id: 'stale_reparse_engine',
          tier: 'standard',
        })
      })

      expect(screen.getByText('Reparse B Clean Content')).toBeInTheDocument()
      expect(screen.queryByText('Reparse A STALE OVERWRITE')).not.toBeInTheDocument()
      expect(screen.queryByText(/stale_reparse_engine/)).not.toBeInTheDocument()
    } finally {
      cleanup()
      restoreLayout()
      spyListBooks.mockRestore()
      spyListExcerpts.mockRestore()
      spyNativePdf.mockRestore()
      spyAppInfo.mockRestore()
      spySettings.mockRestore()
      spyChatReadiness.mockRestore()
      spySetupStatus.mockRestore()
      spyJobs.mockRestore()
      spyGetBlocks.mockRestore()
      spyToc.mockRestore()
      spySnaps.mockRestore()
      spyConvs.mockRestore()
      spyViewport.mockRestore()
      spyReparse.mockRestore()
      runtime.cleanup()
    }
  })

  it('prevents bypassing download-all re-entrancy guard when switching providers and switching back (F7)', async () => {
    const runtime = installMockTauriRuntime()
    const pendingDownloads: Array<ReturnType<typeof deferred<{ target_path: string; bytes_written: number; sha256: string }>>> = []

    const spyGetSettings = vi.spyOn(ipc, 'getSettings').mockResolvedValue(makeSettings())
    const spyPresets = vi.spyOn(ipc, 'getPresets').mockResolvedValue(structuredClone(FALLBACK_PRESETS))
    const spyProviders = vi
      .spyOn(ipc, 'listProviders')
      .mockResolvedValue(structuredClone(FALLBACK_PROVIDERS))
    const spyCatalog = vi
      .spyOn(ipc, 'listModelCatalog')
      .mockResolvedValue(structuredClone(FALLBACK_MODELS))
    const spyBudget = vi.spyOn(ipc, 'getMemoryBudget').mockResolvedValue({
      device_profile: 'M1 Pro 16GB',
      total_unified_memory_mb: 16_384,
      app_safe_limit_mb: 8_704,
      naive_sum_mb: 4_180,
      peak_active_mb: 4_180,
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
    const spyDownload = vi.spyOn(ipc, 'downloadModel').mockImplementation(() => {
      const d = deferred<{ target_path: string; bytes_written: number; sha256: string }>()
      pendingDownloads.push(d)
      return d.promise
    })

    try {
      render(
        <ServiceHub
          offlineLock={false}
          initialTab="providers"
          initialProviderId="mineru_local"
          onOfflineLockChange={vi.fn()}
        />,
      )

      await waitFor(() => {
        expect(spyGetSettings).toHaveBeenCalledTimes(1)
      })

      const dlBtn = screen.getByTestId(
        'download-model-MinerU2.5-Pro-2605-1.2B-GGUF',
      ) as HTMLButtonElement
      fireEvent.click(dlBtn)

      await waitFor(() => {
        expect(spyDownload).toHaveBeenCalledTimes(2)
        expect(
          screen.getByTestId('cancel-model-MinerU2.5-Pro-2605-1.2B-GGUF'),
        ).toBeInTheDocument()
      })

      // Switch to another provider and immediately switch back to mineru_local
      fireEvent.click(screen.getByTestId('provider-tab-ollama'))
      fireEvent.click(screen.getByTestId('provider-tab-mineru_local'))

      // Re-entrancy guard MUST stay active: download button remains replaced by cancel control & no extra downloads start
      expect(
        screen.queryByTestId('download-model-MinerU2.5-Pro-2605-1.2B-GGUF'),
      ).not.toBeInTheDocument()
      expect(
        screen.getByTestId('cancel-model-MinerU2.5-Pro-2605-1.2B-GGUF'),
      ).toBeInTheDocument()
      expect(spyDownload).toHaveBeenCalledTimes(2)
    } finally {
      cleanup()
      await act(async () => {
        for (const d of pendingDownloads) {
          d.reject(new Error('cleanup'))
          await d.promise.catch(() => {})
        }
      })
      spyGetSettings.mockRestore()
      spyPresets.mockRestore()
      spyProviders.mockRestore()
      spyCatalog.mockRestore()
      spyBudget.mockRestore()
      spySecrets.mockRestore()
      spyHealth.mockRestore()
      spyDownload.mockRestore()
      runtime.cleanup()
    }
  })

  it('exposes aggregate real-time byte progress and batch cancel control without rendering concrete filenames (F8 / R1.4)', async () => {
    const runtime = installMockTauriRuntime()
    const dlPending = deferred<{ target_path: string; bytes_written: number; sha256: string }>()

    const hfSettings = makeSettings({
      service_hub: {
        ...structuredClone(FALLBACK_PRESETS.hybrid_fast),
        model_source: 'hf_mirror',
      },
    })

    const spyGetSettings = vi.spyOn(ipc, 'getSettings').mockResolvedValue(hfSettings)
    const spyPresets = vi.spyOn(ipc, 'getPresets').mockResolvedValue(structuredClone(FALLBACK_PRESETS))
    const spyProviders = vi
      .spyOn(ipc, 'listProviders')
      .mockResolvedValue(structuredClone(FALLBACK_PROVIDERS))
    const spyCatalog = vi
      .spyOn(ipc, 'listModelCatalog')
      .mockResolvedValue(structuredClone(FALLBACK_MODELS))
    const spyBudget = vi.spyOn(ipc, 'getMemoryBudget').mockResolvedValue({
      device_profile: 'M1 Pro 16GB',
      total_unified_memory_mb: 16_384,
      app_safe_limit_mb: 8_704,
      naive_sum_mb: 4_180,
      peak_active_mb: 4_180,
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
    const spyDownload = vi.spyOn(ipc, 'downloadModel').mockReturnValue(dlPending.promise)
    const spyCancel = vi.spyOn(ipc, 'cancelModelDownload').mockResolvedValue(true)

    try {
      render(
        <ServiceHub
          offlineLock={false}
          initialTab="providers"
          initialProviderId="llama_cpp"
          onOfflineLockChange={vi.fn()}
        />,
      )

      // No AlternateVersionDownload or concrete filename list is exposed in UI
      expect(screen.queryByTestId('hf-repo-tencent/Hy-MT3-1.8B-GGUF')).not.toBeInTheDocument()
      expect(screen.queryByText('Hy-MT3-1.8B-Q8_0.gguf')).not.toBeInTheDocument()

      const dlBtn = await screen.findByTestId('download-model-tencent/Hy-MT3-1.8B-GGUF')
      fireEvent.click(dlBtn)

      await waitFor(() => {
        expect(spyDownload).toHaveBeenCalledWith(
          'tencent/Hy-MT3-1.8B-GGUF',
          'Hy-MT3-1.8B-Q8_0.gguf',
        )
      })

      act(() => {
        runtime.emit('model-download-progress', {
          model_id: 'tencent/Hy-MT3-1.8B-GGUF',
          filename: 'Hy-MT3-1.8B-Q8_0.gguf',
          downloaded_bytes: 300_000_000,
          total_bytes: 1_908_528_448,
        })
      })

      const progressEl = await screen.findByTestId('model-progress-tencent/Hy-MT3-1.8B-GGUF')
      expect(progressEl).toHaveTextContent(/300\.0 MB/)
      expect(progressEl).not.toHaveTextContent('Hy-MT3-1.8B-Q8_0.gguf')

      const cancelBtn = screen.getByTestId('cancel-model-tencent/Hy-MT3-1.8B-GGUF')
      fireEvent.click(cancelBtn)
      await waitFor(() => {
        expect(spyCancel).toHaveBeenCalledWith(
          'tencent/Hy-MT3-1.8B-GGUF',
          'Hy-MT3-1.8B-Q8_0.gguf',
        )
      })
    } finally {
      cleanup()
      await act(async () => {
        dlPending.reject(new Error('cleanup'))
        await dlPending.promise.catch(() => {})
      })
      spyGetSettings.mockRestore()
      spyPresets.mockRestore()
      spyProviders.mockRestore()
      spyCatalog.mockRestore()
      spyBudget.mockRestore()
      spySecrets.mockRestore()
      spyHealth.mockRestore()
      spyDownload.mockRestore()
      spyCancel.mockRestore()
      runtime.cleanup()
    }
  })
})

// ============================================================================
// Suite 3: ExcerptsView & ReaderView + CommandPalette 边界回归
// ============================================================================
describe('Challenger Suite 3: ExcerptsView, ReaderView & CommandPalette boundary contracts', () => {
  it('ExcerptsView enforces bookFilter export bookId and disables export when filtered book has 0 excerpts despite non-empty total', async () => {
    const bookWithExcerpts = makeBook({ id: 'bk_has', title: 'Annotated Paper' })
    const bookEmpty = makeBook({ id: 'bk_zero', title: 'Clean Paper' })
    const excerpts: ExcerptRecord[] = [
      {
        id: 'exc_1',
        book_id: 'bk_has',
        page_idx: 0,
        block_id: 'b0',
        bbox_json: '{"x0":0.1,"y0":0.1,"x1":0.9,"y1":0.2}',
        quote_text: 'Excerpt one',
        note_text: '',
        color: 'amber',
        created_at: 1,
        updated_at: 1,
      },
      {
        id: 'exc_2',
        book_id: 'bk_has',
        page_idx: 2,
        block_id: 'b2',
        bbox_json: '{"x0":0.1,"y0":0.2,"x1":0.9,"y1":0.3}',
        quote_text: 'Excerpt two',
        note_text: 'note',
        color: 'amber',
        created_at: 2,
        updated_at: 2,
      },
    ]
    const onExport = vi.fn()

    render(
      <ExcerptsView
        excerpts={excerpts}
        books={[bookWithExcerpts, bookEmpty]}
        onJumpToExcerpt={vi.fn()}
        onDeleteExcerpt={vi.fn()}
        onExportMarkdown={onExport}
        onOpenReader={vi.fn()}
      />,
    )

    const exportBtn = screen.getByTestId('export-excerpts-btn')
    expect(exportBtn).not.toBeDisabled()
    fireEvent.click(exportBtn)
    expect(onExport).toHaveBeenLastCalledWith(null)

    const pickBook = async (label: string) => {
      fireEvent.click(screen.getByRole('combobox', { name: '按文档筛选摘录' }))
      const option = await screen.findByRole('option', { name: label })
      fireEvent.pointerDown(option)
      fireEvent.mouseDown(option)
      fireEvent.pointerUp(option)
      fireEvent.mouseUp(option)
      fireEvent.click(option)
    }

    await pickBook('Clean Paper')
    await waitFor(() => {
      expect(exportBtn).toBeDisabled()
    })
    fireEvent.click(exportBtn)
    expect(onExport).toHaveBeenCalledTimes(1)

    await pickBook('Annotated Paper')
    await waitFor(() => {
      expect(exportBtn).not.toBeDisabled()
    })
    fireEvent.click(exportBtn)
    expect(onExport).toHaveBeenLastCalledWith('bk_has')

    await pickBook('全部文档')
    await waitFor(() => {
      expect(exportBtn).toHaveTextContent('导出全部 Markdown')
    })
    fireEvent.click(exportBtn)
    expect(onExport).toHaveBeenLastCalledWith(null)
  })

  it('EPUB mode completely prevents bilingual and split/PiP via ReaderView toolbar, CommandPalette, and Cmd+\\ shortcut', async () => {
    const runtime = installMockTauriRuntime()
    const epubBook = makeBook({
      id: 'bk_epub_guard',
      title: 'Guarded EPUB',
      file_format: 'epub',
      page_count: 3,
    })

    const spyListBooks = vi.spyOn(ipc, 'listBooks').mockResolvedValue([epubBook])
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
    const spySettings = vi.spyOn(ipc, 'getSettings').mockResolvedValue(
      makeSettings({
        setup: {
          completed: true,
          deferred: false,
          auto_start_mineru: true,
          mineru_choice: 'local',
          pack_choice: 'recommended',
        },
      }),
    )
    const spySave = vi.spyOn(ipc, 'saveSettings').mockImplementation(async (next) => next)
    const spyChatReadiness = vi.spyOn(ipc, 'checkChatReadiness').mockResolvedValue({
      configured: true,
      provider_id: 'omlx',
      model_id: null,
      has_cloud_key: false,
    })
    const spySetupStatus = vi.spyOn(ipc, 'getSetupStatus').mockResolvedValue(
      makeSetupStatus({
        packChoice: 'recommended',
        mineruFound: true,
        onnxInstalled: true,
        ggufInstalled: true,
        showSetup: false,
      }),
    )
    const spyJobs = vi.spyOn(ipc, 'listParseJobs').mockResolvedValue([])
    const spyGetBlocks = vi.spyOn(ipc, 'getBookBlocks').mockResolvedValue([])
    const spyToc = vi.spyOn(ipc, 'getBookToc').mockResolvedValue([])
    const spySnaps = vi.spyOn(ipc, 'listPageSnapshots').mockResolvedValue([])
    const spyConvs = vi.spyOn(ipc, 'listConversations').mockResolvedValue([])
    const spyViewport = vi.spyOn(ipc, 'updateViewportPriority').mockResolvedValue()
    const spyChapter = vi.spyOn(ipc, 'getEpubChapter').mockResolvedValue({
      index: 0,
      title: 'Intro',
      html: '<p>EPUB body paragraph</p>',
      text: 'EPUB body paragraph',
      page_count: 3,
    })

    try {
      render(<App />)
      const card = await screen.findByTestId('book-card-bk_epub_guard')
      fireEvent.click(within(card).getByRole('button', { name: '打开阅读' }))

      await waitFor(() => {
        expect(screen.getByTestId('epub-sandbox-iframe')).toBeInTheDocument()
      })

      // Toolbar: 4 view-mode buttons and bilingual toggle MUST be absent
      for (const mode of ['original', 'split', 'pip', 'reflow']) {
        expect(screen.queryByTestId(`view-mode-${mode}`)).not.toBeInTheDocument()
      }
      expect(screen.queryByRole('button', { name: '切换双语对照' })).not.toBeInTheDocument()

      // Cmd+\ shortcut MUST NOT toggle split/PiP typography
      const saveCallsBefore = spySave.mock.calls.length
      fireEvent.keyDown(window, { key: '\\', metaKey: true })
      expect(spySave.mock.calls.length).toBe(saveCallsBefore)
      expect(screen.queryByTestId('pip-verify-window')).not.toBeInTheDocument()

      // CommandPalette (Cmd+K): split/PiP, bilingual, and reparse commands MUST be hidden
      fireEvent.keyDown(window, { key: 'k', metaKey: true })
      expect(await screen.findByTestId('command-palette')).toBeInTheDocument()
      expect(screen.queryByText('切换分屏/画中画')).not.toBeInTheDocument()
      expect(screen.queryByText('切换交错双语')).not.toBeInTheDocument()
      expect(screen.queryByText('重新解析文档')).not.toBeInTheDocument()
    } finally {
      cleanup()
      spyListBooks.mockRestore()
      spyListExcerpts.mockRestore()
      spyNativePdf.mockRestore()
      spyAppInfo.mockRestore()
      spySettings.mockRestore()
      spySave.mockRestore()
      spyChatReadiness.mockRestore()
      spySetupStatus.mockRestore()
      spyJobs.mockRestore()
      spyGetBlocks.mockRestore()
      spyToc.mockRestore()
      spySnaps.mockRestore()
      spyConvs.mockRestore()
      spyViewport.mockRestore()
      spyChapter.mockRestore()
      runtime.cleanup()
    }
  })

  it('small_only formula card upgrade never emits advanced or standard across all parse_tier values', () => {
    const restoreLayout = mockVirtualizerLayout()
    const eqBlock = makeBlock('bk_eq', 'eq_0', '', 0, {
      block_type: 'equation',
      latex: null,
      image_path: 'images/eq_0.webp',
    })

    try {
      for (const tier of ['flash', 'basic', 'standard', 'advanced', 'high', 'xhigh']) {
        const onReparse = vi.fn()
        const { unmount } = render(
          <ReaderView
            book={makeBook({ id: 'bk_eq', title: 'Math Paper', parse_tier: tier })}
            pageIdx={0}
            blocks={[eqBlock]}
            toc={[]}
            excerpts={[]}
            snapshots={[]}
            nativePdfAvailable={false}
            fileUrl={null}
            packChoice="small_only"
            translations={{}}
            bilingualEnabled={false}
            typography={{ ...BASE_TYPOGRAPHY, view_mode: 'reflow' }}
            companionOpen={false}
            activeBlockId={null}
            dictState={{ open: false, query: '', loading: false, result: null, error: null }}
            onChangePage={vi.fn()}
            onSelectBlock={vi.fn()}
            onToggleBilingual={vi.fn()}
            onTypographyChange={vi.fn()}
            onToggleCompanion={vi.fn()}
            onReparsePage={onReparse}
            onRequestTranslateVisible={vi.fn()}
            onAskSelection={vi.fn()}
            onSaveExcerptSelection={vi.fn()}
            onLookupWord={vi.fn()}
            onCloseDict={vi.fn()}
            onExplainWordWithCompanion={vi.fn()}
            onJumpToExcerpt={vi.fn()}
            onBackToLibrary={vi.fn()}
          />,
        )

        fireEvent.click(screen.getByRole('button', { name: '升档重排' }))
        expect(onReparse).toHaveBeenCalledTimes(1)
        const requestedTier = onReparse.mock.calls[0][0]
        expect(requestedTier, `small_only with book tier=${tier} must only request basic`).toBe('basic')
        expect(requestedTier).not.toBe('standard')
        expect(requestedTier).not.toBe('advanced')
        unmount()
      }
    } finally {
      restoreLayout()
    }
  })
})

// ============================================================================
// Suite 4: 构建产物、IPC 跨端契约与文案禁词静态完整性回归
// ============================================================================
describe('Challenger Suite 4: Build artifacts, IPC contract & copy hygiene regressions', () => {
  const distDir = path.join(REPO_ROOT, 'dist')
  const hasDist = fs.existsSync(path.join(distDir, 'index.html'))

  it.skipIf(!hasDist)(
    'dist/assets/*.css url(...) references all resolve to existing files or valid woff2 data URIs with zero .ttf/.woff residue',
    () => {
      const distFiles = walkFiles(distDir)
      const totalBytes = distFiles.reduce((sum, f) => sum + fs.statSync(f).size, 0)
      expect(totalBytes, 'dist/ must stay <= 2.0 MiB').toBeLessThanOrEqual(2 * 1024 * 1024)

      const legacyFontFiles = distFiles.filter((f) => /\.(ttf|woff)$/i.test(f))
      expect(legacyFontFiles).toEqual([])

      const cssFiles = distFiles.filter((f) => f.endsWith('.css'))
      expect(cssFiles.length).toBeGreaterThan(0)

      const urlRe = /url\(([^)]+)\)/g
      let totalUrls = 0
      const broken: string[] = []
      const legacyUrls: string[] = []

      for (const cssFile of cssFiles) {
        const content = fs.readFileSync(cssFile, 'utf8')
        let match: RegExpExecArray | null
        while ((match = urlRe.exec(content)) !== null) {
          totalUrls += 1
          const raw = match[1].trim().replace(/^['"]|['"]$/g, '')
          if (raw.startsWith('data:')) {
            if (!/^data:(?:font\/woff2|image\/[^;]+);base64,[A-Za-z0-9+/=]+$/.test(raw)) {
              broken.push(`${path.relative(REPO_ROOT, cssFile)} -> ${raw.slice(0, 64)}`)
            }
            if (/font\/woff;|truetype|\.ttf|\.woff(?!2)/i.test(raw)) {
              legacyUrls.push(raw.slice(0, 64))
            }
          } else {
            const clean = raw.split(/[?#]/)[0]
            if (/\.(ttf|woff)$/i.test(clean)) {
              legacyUrls.push(raw)
            }
            const target = clean.startsWith('/')
              ? path.join(distDir, clean.slice(1))
              : path.resolve(path.dirname(cssFile), clean)
            if (!fs.existsSync(target)) {
              broken.push(`${path.relative(REPO_ROOT, cssFile)} -> ${raw}`)
            }
          }
        }
      }

      expect(totalUrls).toBeGreaterThan(0)
      expect(broken).toEqual([])
      expect(legacyUrls).toEqual([])
    },
  )

  it.skipIf(!hasDist)(
    'dist/index.html script/link references all exist and dist/ has zero pdfjs-dist or katex.worker residue',
    () => {
      const indexHtml = fs.readFileSync(path.join(distDir, 'index.html'), 'utf8')
      const refRe = /(?:src|href)=["']([^"']+)["']/g
      const missing: string[] = []
      let refCount = 0
      let match: RegExpExecArray | null
      while ((match = refRe.exec(indexHtml)) !== null) {
        refCount += 1
        const ref = match[1]
        if (ref.startsWith('data:')) continue
        const target = ref.startsWith('/')
          ? path.join(distDir, ref.slice(1))
          : path.resolve(distDir, ref)
        if (!fs.existsSync(target)) missing.push(ref)
      }
      expect(refCount).toBeGreaterThan(0)
      expect(missing).toEqual([])

      const distFiles = walkFiles(distDir)
      const residue: string[] = []
      for (const file of distFiles) {
        if (/pdfjs|katex\.worker/i.test(path.basename(file))) {
          residue.push(path.relative(REPO_ROOT, file))
        }
        if (!/\.(js|css|html)$/i.test(file)) continue
        const content = fs.readFileSync(file, 'utf8')
        if (/pdfjs-dist|pdf\.worker|katex\.worker/i.test(content)) {
          residue.push(path.relative(REPO_ROOT, file))
        }
      }
      expect(residue).toEqual([])
    },
  )

  it('src/lib/ipc.ts commands, parameter keys, and Tauri events match src-tauri/src/lib.rs 100%', () => {
    const libRs = fs.readFileSync(path.join(REPO_ROOT, 'src-tauri/src/lib.rs'), 'utf8')
    const handlerBlock = libRs.match(/tauri::generate_handler!\[([\s\S]*?)\]/)?.[1] ?? ''
    const rustCommands = new Set(
      handlerBlock
        .split(',')
        .map((s) => s.trim())
        .filter(Boolean)
        .map((s) => s.split('::').pop()!),
    )
    expect(rustCommands.size).toBeGreaterThanOrEqual(60)

    // Split top-level comma-separated Rust parameter lists without breaking inside `<K, V>` generics.
    const splitTopLevelParams = (raw: string): string[] => {
      const out: string[] = []
      let depth = 0
      let start = 0
      for (let i = 0; i < raw.length; i += 1) {
        const ch = raw[i]
        if (ch === '<' || ch === '(' || ch === '[') depth += 1
        else if (ch === '>' || ch === ')' || ch === ']') depth = Math.max(0, depth - 1)
        else if (ch === ',' && depth === 0) {
          out.push(raw.slice(start, i))
          start = i + 1
        }
      }
      out.push(raw.slice(start))
      return out
    }

    // Parse all #[tauri::command] signatures for parameter name validation
    const rustParams = new Map<string, Array<{ camel: string; optional: boolean }>>()
    for (const rsFile of walkFiles(path.join(REPO_ROOT, 'src-tauri/src/commands'), (f) =>
      f.endsWith('.rs'),
    )) {
      const content = fs.readFileSync(rsFile, 'utf8')
      const cmdRe = /#\[tauri::command\]\s*(?:#\[[^\]\n]+\]\s*)*pub\s+(?:async\s+)?fn\s+(\w+)\s*\(([\s\S]*?)\)\s*(?:->|\{)/g
      let m: RegExpExecArray | null
      while ((m = cmdRe.exec(content)) !== null) {
        const params: Array<{ camel: string; optional: boolean }> = []
        for (const part of splitTopLevelParams(m[2])) {
          const p = part.trim()
          const idx = p.indexOf(':')
          if (idx === -1) continue
          const pName = p.slice(0, idx).replace(/^mut\s+/, '').trim()
          const pType = p.slice(idx + 1).trim()
          if (pType.includes('State<') || pType.includes('AppHandle') || pType.includes('Window')) {
            continue
          }
          params.push({
            camel: pName.replace(/_([a-z])/g, (_, ch: string) => ch.toUpperCase()),
            optional: pType.startsWith('Option<'),
          })
        }
        rustParams.set(m[1], params)
      }
    }

    const tsSrcFiles = walkFiles(
      path.join(REPO_ROOT, 'src'),
      (f) => /\.(ts|tsx)$/.test(f) && !f.includes('.test.'),
    )
    const missingInRust: string[] = []
    const argMismatches: string[] = []
    const seenTsCommands = new Set<string>()

    for (const tsFile of tsSrcFiles) {
      const content = fs.readFileSync(tsFile, 'utf8')
      const invokeRe =
        /invoke(?:Tauri)?(?:<[^>]+>)?\(\s*'([^']+)'(?:\s*,\s*(\{[\s\S]*?\}|[^)]+))?\)/g
      let m: RegExpExecArray | null
      while ((m = invokeRe.exec(content)) !== null) {
        const cmd = m[1]
        seenTsCommands.add(cmd)
        if (!rustCommands.has(cmd)) {
          missingInRust.push(`${path.relative(REPO_ROOT, tsFile)}:${cmd}`)
          continue
        }
        const expected = rustParams.get(cmd)
        if (!expected) {
          argMismatches.push(`${cmd}: missing Rust signature`)
          continue
        }
        const rawArgs = (m[2] ?? '').trim()
        const required = expected.filter((p) => !p.optional).map((p) => p.camel)
        const allowed = new Set(expected.map((p) => p.camel))
        if (rawArgs.startsWith('{')) {
          const keys = rawArgs
            .slice(1, -1)
            .split(',')
            .map((s) => s.trim())
            .filter(Boolean)
            .map((s) => s.split(':')[0].trim())
          for (const req of required) {
            if (!keys.includes(req)) argMismatches.push(`${cmd}: missing required arg ${req}`)
          }
          for (const k of keys) {
            if (!allowed.has(k)) argMismatches.push(`${cmd}: unknown arg ${k}`)
          }
        } else if (required.length > 0) {
          argMismatches.push(`${cmd}: missing object args for required [${required.join(', ')}]`)
        }
      }
    }

    expect(seenTsCommands.size).toBeGreaterThanOrEqual(60)
    expect(missingInRust).toEqual([])
    expect(argMismatches).toEqual([])

    // Verify all emitted Tauri event names match listened event names 1:1
    const rustEvents = new Set<string>()
    for (const rsFile of walkFiles(path.join(REPO_ROOT, 'src-tauri/src'), (f) => f.endsWith('.rs'))) {
      const content = fs.readFileSync(rsFile, 'utf8')
      const re = /\.emit\(\s*"([^"]+)"/g
      let m: RegExpExecArray | null
      while ((m = re.exec(content)) !== null) rustEvents.add(m[1])
    }
    const tsEvents = new Set<string>()
    for (const tsFile of tsSrcFiles) {
      const content = fs.readFileSync(tsFile, 'utf8')
      const re = /(?:listen|createTauriListener)(?:<[^>]+>)?\(\s*'([^']+)'/g
      let m: RegExpExecArray | null
      while ((m = re.exec(content)) !== null) tsEvents.add(m[1])
    }
    expect([...tsEvents].sort()).toEqual([...rustEvents].sort())
  })

  it('all Chinese user-visible text across src/, Rust sources, and docs contains zero BANNED_COPY_WORDS or EXCLUDED_SCOPE_TERMS', () => {
    const forbidden = [...BANNED_COPY_WORDS, ...EXCLUDED_SCOPE_TERMS]
    const violations: string[] = []

    const checkText = (relPath: string, text: string) => {
      const lines = text.split('\n')
      for (let i = 0; i < lines.length; i += 1) {
        const line = lines[i]
        for (const word of forbidden) {
          if (line.includes(word)) {
            violations.push(`${relPath}:${i + 1} [${word}] ${line.trim().slice(0, 100)}`)
          }
        }
      }
    }

    // 1. copy.ts
    const copyContent = fs.readFileSync(path.join(REPO_ROOT, 'src/lib/copy.ts'), 'utf8')
    checkText('src/lib/copy.ts', copyContent)

    // 2. All non-test TS/TSX source files
    for (const file of walkFiles(
      path.join(REPO_ROOT, 'src'),
      (f) => /\.(ts|tsx)$/.test(f) && !f.includes('.test.') && !f.includes('/test/') && !f.endsWith('/copy.ts'),
    )) {
      checkText(path.relative(REPO_ROOT, file), fs.readFileSync(file, 'utf8'))
    }

    // 3. Rust non-test source lines (strip trailing #[cfg(test)] mod tests sections)
    for (const relDir of ['src-tauri/src', 'crates/folio-core/src']) {
      for (const file of walkFiles(path.join(REPO_ROOT, relDir), (f) => f.endsWith('.rs'))) {
        const raw = fs.readFileSync(file, 'utf8')
        const testIdx = raw.indexOf('#[cfg(test)]')
        const prodPart = testIdx >= 0 ? raw.slice(0, testIdx) : raw
        checkText(path.relative(REPO_ROOT, file), prodPart)
      }
    }

    // 4. Repository docs (README.md, PROJECT.md, docs/*.md)
    const docFiles = [
      path.join(REPO_ROOT, 'README.md'),
      path.join(REPO_ROOT, 'PROJECT.md'),
      ...walkFiles(
        path.join(REPO_ROOT, 'docs'),
        (f) => f.endsWith('.md') && !f.includes(`${path.sep}0.2.1-optimization${path.sep}`),
      ),
    ].filter((f) => fs.existsSync(f))
    for (const file of docFiles) {
      checkText(path.relative(REPO_ROOT, file), fs.readFileSync(file, 'utf8'))
    }

    expect(violations).toEqual([])
  })
})

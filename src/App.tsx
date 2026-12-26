import { open as openDialog } from '@tauri-apps/plugin-dialog'
import {
  BookOpen,
  Highlighter,
  Library,
  Lock,
  LockOpen,
  Monitor,
  Moon,
  Settings,
  Sun,
} from 'lucide-react'
import { useCallback, useEffect, useState } from 'react'
import { Badge } from '@/components/ui/badge'
import { Button } from '@/components/ui/button'
import { Switch } from '@/components/ui/switch'
import { Tooltip, TooltipProvider } from '@/components/ui/tooltip'
import { CompanionPanel, type CompanionMessage } from '@/features/companion/CompanionPanel'
import { ExcerptsView } from '@/features/excerpts/ExcerptsView'
import { LibraryView } from '@/features/library/LibraryView'
import type { DictLookupResult } from '@/features/reader/DictPopover'
import { ReaderView } from '@/features/reader/ReaderView'
import { CommandPalette } from '@/features/settings/CommandPalette'
import { ServiceHub } from '@/features/settings/ServiceHub'
import {
  APP_TITLE,
  NAV_ITEMS,
  SECTION_EMPTY_STATES,
  STATUS_COPY,
  THEME_LABELS,
  type NavSection,
} from '@/lib/copy'
import {
  ipc,
  isTauriRuntime,
  type BookRecord,
  type CitationCandidate,
  type ExcerptRecord,
  type NormalizedRect,
  type ParsedBlockRow,
  type ParseTier,
  type PdfTocEntry,
  type SnapshotMeta,
  type TranslateBlockResult,
  type ViewMode,
} from '@/lib/ipc'
import {
  applyTheme,
  loadStoredTheme,
  subscribeSystemThemeChange,
  type ThemeMode,
} from '@/lib/theme'
import { cn } from '@/lib/utils'

const NAV_ICONS: Record<NavSection, typeof Library> = {
  library: Library,
  reader: BookOpen,
  excerpts: Highlighter,
  settings: Settings,
}

const THEME_CYCLE: ThemeMode[] = ['dark', 'light', 'system']

const THEME_ICONS: Record<ThemeMode, typeof Moon> = {
  dark: Moon,
  light: Sun,
  system: Monitor,
}

export function App() {
  const [activeNav, setActiveNav] = useState<NavSection>('library')
  const [paletteOpen, setPaletteOpen] = useState(false)
  const [theme, setTheme] = useState<ThemeMode>(() => loadStoredTheme())
  const [offlineLock, setOfflineLock] = useState(false)
  const [activeCloudCount, setActiveCloudCount] = useState(0)
  const [baselineLabel, setBaselineLabel] = useState<string>(STATUS_COPY.baselineBadge)
  const [ipcNotice, setIpcNotice] = useState<string | null>(null)
  const desktopConnected = isTauriRuntime()

  // Phase 2-4 workspace state
  const [nativePdfAvailable, setNativePdfAvailable] = useState(false)
  const [books, setBooks] = useState<BookRecord[]>([])
  const [activeBook, setActiveBook] = useState<BookRecord | null>(null)
  const [pageIdx, setPageIdx] = useState(0)
  const [blocks, setBlocks] = useState<ParsedBlockRow[]>([])
  const [toc, setToc] = useState<PdfTocEntry[]>([])
  const [snapshots, setSnapshots] = useState<SnapshotMeta[]>([])
  const [activeBlockId, setActiveBlockId] = useState<string | null>(null)
  const [viewMode, setViewMode] = useState<ViewMode>('split')
  const [fontFamily, setFontFamily] = useState<'sans' | 'serif'>('sans')
  const [darkInvert, setDarkInvert] = useState(true)
  const [bilingualEnabled, setBilingualEnabled] = useState(false)
  const [translations, setTranslations] = useState<Record<string, TranslateBlockResult>>({})
  const [companionOpen, setCompanionOpen] = useState(false)
  const [companionMessages, setCompanionMessages] = useState<CompanionMessage[]>([])
  const [companionLoading, setCompanionLoading] = useState(false)
  const [companionError, setCompanionError] = useState<string | null>(null)
  const [conversationId, setConversationId] = useState<string | null>(null)
  const [attachedSelection, setAttachedSelection] = useState<string | null>(null)
  const [attachedRegionLabel, setAttachedRegionLabel] = useState<string | null>(null)
  const [attachedRegionImage, setAttachedRegionImage] = useState<string | null>(null)
  const [excerpts, setExcerpts] = useState<ExcerptRecord[]>([])
  const [dictState, setDictState] = useState<{
    open: boolean
    query: string
    loading: boolean
    result: DictLookupResult | null
    error: string | null
  }>({ open: false, query: '', loading: false, result: null, error: null })

  useEffect(() => {
    applyTheme(theme)
    if (theme === 'system') {
      return subscribeSystemThemeChange(() => {
        applyTheme('system')
      })
    }
    return undefined
  }, [theme])

  useEffect(() => {
    if (!desktopConnected) return
    let cancelled = false
    Promise.all([
      ipc.getAppInfo(),
      ipc.getNativePdfAvailable(),
      ipc.listBooks(),
      ipc.listExcerpts(),
    ])
      .then(([info, hasNative, loadedBooks, loadedExcerpts]) => {
        if (cancelled) return
        setOfflineLock(info.offline_lock)
        setActiveCloudCount(info.active_cloud_count)
        setBaselineLabel(info.target_baseline)
        setNativePdfAvailable(hasNative)
        setBooks(loadedBooks)
        setExcerpts(loadedExcerpts)
      })
      .catch((err: unknown) => {
        if (cancelled) return
        setIpcNotice(err instanceof Error ? err.message : '读取应用状态失败。')
      })
    return () => {
      cancelled = true
    }
  }, [desktopConnected])

  // Global macOS shortcuts: Cmd+K palette, Cmd+O import, Cmd+\ split/PiP toggle, Cmd+L companion toggle
  useEffect(() => {
    function onKeyDown(e: KeyboardEvent) {
      if (!(e.metaKey || e.ctrlKey)) return
      const key = e.key.toLowerCase()
      if (key === 'k') {
        e.preventDefault()
        setPaletteOpen((v) => !v)
      } else if (key === 'o') {
        e.preventDefault()
        void handleImportBook()
      } else if (e.key === '\\') {
        e.preventDefault()
        setViewMode((m) => (m === 'split' ? 'pip' : 'split'))
      } else if (key === 'l') {
        e.preventDefault()
        setCompanionOpen((v) => !v)
      }
    }
    window.addEventListener('keydown', onKeyDown)
    return () => window.removeEventListener('keydown', onKeyDown)
  }, [])

  const loadBookContext = useCallback(
    async (book: BookRecord, targetPage: number) => {
      setActiveBook(book)
      setPageIdx(targetPage)
      setActiveBlockId(null)
      setConversationId(null)
      setCompanionMessages([])
      setTranslations({})
      if (!desktopConnected) return
      try {
        const [loadedBlocks, loadedToc, loadedSnaps] = await Promise.all([
          ipc.getBookBlocks(book.id, null),
          book.file_format === 'pdf' ? ipc.getBookToc(book.id) : Promise.resolve([]),
          ipc.listPageSnapshots(book.id, targetPage),
        ])
        setBlocks(loadedBlocks)
        setToc(loadedToc)
        setSnapshots(loadedSnaps)
        void ipc.updateViewportPriority(book.id, [targetPage])
      } catch (err: unknown) {
        setIpcNotice(err instanceof Error ? err.message : '读取文档内容失败。')
      }
    },
    [desktopConnected],
  )

  async function handleToggleOfflineLock(checked: boolean) {
    setOfflineLock(checked)
    setIpcNotice(null)
    if (!desktopConnected) return
    try {
      const persisted = await ipc.setOfflineLock(checked)
      setOfflineLock(persisted)
    } catch (err: unknown) {
      setOfflineLock(!checked)
      setIpcNotice(err instanceof Error ? err.message : '更新离线锁失败。')
    }
  }

  function handleCycleTheme() {
    const idx = THEME_CYCLE.indexOf(theme)
    const next = THEME_CYCLE[(idx + 1) % THEME_CYCLE.length]
    setTheme(next)
  }

  async function handleImportBook() {
    setIpcNotice(null)
    if (!desktopConnected) {
      setIpcNotice('当前在浏览器预览模式运行，导入本地 PDF/EPUB 需在桌面端执行。')
      return
    }
    try {
      const selected = await openDialog({
        multiple: false,
        filters: [{ name: '文档', extensions: ['pdf', 'epub'] }],
      })
      if (!selected || Array.isArray(selected)) return
      const created = await ipc.importBook(selected)
      setBooks((prev) => [created, ...prev.filter((b) => b.id !== created.id)])
      await loadBookContext(created, 0)
      setActiveNav('reader')
    } catch (err: unknown) {
      setIpcNotice(err instanceof Error ? err.message : '导入文档失败。')
    }
  }

  async function handleDeleteBook(bookId: string) {
    if (!desktopConnected) {
      setBooks((prev) => prev.filter((b) => b.id !== bookId))
      return
    }
    try {
      await ipc.deleteBook(bookId)
      setBooks((prev) => prev.filter((b) => b.id !== bookId))
      if (activeBook?.id === bookId) {
        setActiveBook(null)
        setBlocks([])
      }
    } catch (err: unknown) {
      setIpcNotice(err instanceof Error ? err.message : '删除文档失败。')
    }
  }

  async function handleChangePage(nextPage: number) {
    setPageIdx(nextPage)
    if (!desktopConnected || !activeBook) return
    void ipc.updateBookProgress(activeBook.id, nextPage)
    void ipc.updateViewportPriority(activeBook.id, [nextPage])
    try {
      const snaps = await ipc.listPageSnapshots(activeBook.id, nextPage)
      setSnapshots(snaps)
    } catch {
      // non-fatal snapshot refresh
    }
  }

  const handleRequestTranslateVisible = useCallback(
    async (visibleBlocks: ParsedBlockRow[]) => {
      if (!desktopConnected || !activeBook || visibleBlocks.length === 0) return
      try {
        const res = await ipc.translateBlocks(
          activeBook.id,
          visibleBlocks.map((b) => ({ block_id: b.id, page_idx: b.page_idx, text: b.text })),
          'en',
          'zh',
        )
        setTranslations((prev) => {
          const next = { ...prev }
          for (const item of res) next[item.block_id] = item
          return next
        })
      } catch (err: unknown) {
        setIpcNotice(err instanceof Error ? err.message : '翻译请求失败。')
      }
    },
    [desktopConnected, activeBook],
  )

  async function handleSendCompanion(
    question: string,
    thinkingMode: 'default' | 'enabled' | 'disabled',
  ) {
    setCompanionError(null)
    const userMsg: CompanionMessage = {
      id: `u_${Date.now()}`,
      role: 'user',
      content: question,
    }
    setCompanionMessages((prev) => [...prev, userMsg])
    if (!desktopConnected) {
      setCompanionError('当前在浏览器预览模式运行，伴读问答需在桌面端连接模型后使用。')
      return
    }
    setCompanionLoading(true)
    try {
      const reply = await ipc.askCompanion({
        book_id: activeBook?.id ?? null,
        conversation_id: conversationId,
        question,
        selected_text: attachedSelection,
        image_base64: attachedRegionImage,
        image_media_type: attachedRegionImage ? 'image/png' : null,
        thinking_mode: thinkingMode,
      })
      setConversationId(reply.conversation_id)
      setAttachedSelection(null)
      setAttachedRegionLabel(null)
      setAttachedRegionImage(null)
      setCompanionMessages((prev) => [
        ...prev,
        {
          id: reply.message_id,
          role: 'assistant',
          content: reply.content,
          reasoning_content: reply.reasoning_content,
          citations: reply.citations,
          invalid_refs: reply.invalid_refs,
          model: reply.model,
        },
      ])
    } catch (err: unknown) {
      setCompanionError(err instanceof Error ? err.message : '伴读问答失败。')
    } finally {
      setCompanionLoading(false)
    }
  }

  async function handleSaveExcerptSelection(text: string, block: ParsedBlockRow) {
    if (!activeBook) return
    const draft: ExcerptRecord = {
      id: desktopConnected ? '' : `exc_${Date.now()}`,
      book_id: activeBook.id,
      page_idx: block.page_idx,
      block_id: block.id,
      bbox_json: block.bbox_json,
      quote_text: text,
      note_text: '',
      color: 'amber',
      created_at: Date.now(),
      updated_at: Date.now(),
    }
    if (!desktopConnected) {
      setExcerpts((prev) => [draft, ...prev])
      return
    }
    try {
      const saved = await ipc.saveExcerpt(draft)
      setExcerpts((prev) => [saved, ...prev])
    } catch (err: unknown) {
      setIpcNotice(err instanceof Error ? err.message : '保存摘录失败。')
    }
  }

  async function handleDeleteExcerpt(excerptId: string) {
    if (!desktopConnected) {
      setExcerpts((prev) => prev.filter((e) => e.id !== excerptId))
      return
    }
    try {
      await ipc.deleteExcerpt(excerptId)
      setExcerpts((prev) => prev.filter((e) => e.id !== excerptId))
    } catch (err: unknown) {
      setIpcNotice(err instanceof Error ? err.message : '删除摘录失败。')
    }
  }

  async function handleExportExcerpts() {
    if (!desktopConnected) return
    try {
      const md = await ipc.exportExcerptsMarkdown(activeBook?.id ?? null)
      const blob = new Blob([md], { type: 'text/markdown;charset=utf-8' })
      const url = URL.createObjectURL(blob)
      const a = document.createElement('a')
      a.href = url
      a.download = 'folio-excerpts.md'
      a.click()
      URL.revokeObjectURL(url)
    } catch (err: unknown) {
      setIpcNotice(err instanceof Error ? err.message : '导出摘录失败。')
    }
  }

  async function handleLookupWord(word: string) {
    const cleaned = word.trim().replace(/^[^A-Za-z\u4e00-\u9fa5]+|[^A-Za-z\u4e00-\u9fa5]+$/g, '')
    if (!cleaned) return
    setDictState({ open: true, query: cleaned, loading: true, result: null, error: null })
    if (!desktopConnected) {
      setDictState({ open: true, query: cleaned, loading: false, result: null, error: null })
      return
    }
    try {
      const hit = await ipc.lookupWord(cleaned)
      setDictState({ open: true, query: cleaned, loading: false, result: hit, error: null })
    } catch (err: unknown) {
      setDictState({
        open: true,
        query: cleaned,
        loading: false,
        result: null,
        error: err instanceof Error ? err.message : '查词失败。',
      })
    }
  }

  function handleJumpToCitation(cite: CitationCandidate) {
    setPageIdx(cite.page_idx)
    setActiveBlockId(cite.block_id)
  }

  function handleJumpToExcerpt(exc: ExcerptRecord) {
    const book = books.find((b) => b.id === exc.book_id)
    if (book && activeBook?.id !== book.id) {
      void loadBookContext(book, exc.page_idx).then(() => setActiveBlockId(exc.block_id ?? null))
    } else {
      setPageIdx(exc.page_idx)
      setActiveBlockId(exc.block_id ?? null)
    }
    setActiveNav('reader')
  }

  function handleReparsePage(tier: ParseTier) {
    setIpcNotice(`已加入第 ${pageIdx + 1} 页 ${tier} 档重解析队列。请确保 MinerU 4.5.3 服务已启动。`)
  }

  function handleRegionSelect(rect: NormalizedRect, pIdx: number) {
    setAttachedRegionLabel(
      `第 ${pIdx + 1} 页 (${rect.x0.toFixed(2)}, ${rect.y0.toFixed(2)})–(${rect.x1.toFixed(2)}, ${rect.y1.toFixed(2)})`,
    )
    setCompanionOpen(true)
  }

  const section = SECTION_EMPTY_STATES[activeNav]
  const ThemeIcon = THEME_ICONS[theme]
  const bookExcerpts = activeBook ? excerpts.filter((e) => e.book_id === activeBook.id) : []

  return (
    <TooltipProvider>
      <div className="flex h-full w-full flex-col bg-canvas text-ink">
        {/* Top macOS Overlay Titlebar & Status Strip */}
        <header
          data-tauri-drag-region
          className="flex h-11 shrink-0 items-center justify-between border-b border-hairline bg-surface pl-[76px] pr-3"
        >
          <div className="flex items-center gap-2.5" data-tauri-drag-region>
            <span className="text-[13px] font-semibold tracking-tight text-ink">
              {APP_TITLE}
            </span>
            <span className="h-3.5 w-px bg-hairline" aria-hidden="true" />
            <span className="text-xs text-ink-secondary">{section.heading}</span>
            <Badge tone="neutral">{baselineLabel}</Badge>
          </div>

          <div className="flex items-center gap-2">
            <Badge
              tone={activeCloudCount > 0 ? 'amber' : 'neutral'}
              data-testid="cloud-count-badge"
            >
              {STATUS_COPY.activeCloudBadge(activeCloudCount)}
            </Badge>

            <div className="flex items-center gap-2 rounded-full border border-hairline bg-surface-elevated px-2.5 py-0.5">
              {offlineLock ? (
                <Lock className="h-3 w-3 text-status-ok" aria-hidden="true" />
              ) : (
                <LockOpen className="h-3 w-3 text-ink-muted" aria-hidden="true" />
              )}
              <span
                className={cn(
                  'text-[11px] font-medium whitespace-nowrap',
                  offlineLock ? 'text-status-ok' : 'text-ink-secondary',
                )}
                data-testid="offline-lock-status"
              >
                {offlineLock ? STATUS_COPY.offlineLockOn : STATUS_COPY.offlineLockOff}
              </span>
              <Switch
                aria-label={STATUS_COPY.offlineLockToggle}
                checked={offlineLock}
                onCheckedChange={handleToggleOfflineLock}
              />
            </div>

            <Button
              variant="ghost"
              size="sm"
              onClick={handleCycleTheme}
              aria-label={`切换外观（当前：${THEME_LABELS[theme]}）`}
              data-testid="theme-toggle"
            >
              <ThemeIcon className="h-3.5 w-3.5" aria-hidden="true" />
              <span>{THEME_LABELS[theme]}</span>
            </Button>
          </div>
        </header>

        {/* Body: 48px Minimal Left Rail + Main Workspace */}
        <div className="flex min-h-0 flex-1">
          <nav
            aria-label="主导航"
            className="flex w-12 shrink-0 flex-col items-center justify-between border-r border-hairline bg-surface py-2"
          >
            <div className="flex flex-col items-center gap-1">
              {NAV_ITEMS.map((item) => {
                const Icon = NAV_ICONS[item.id]
                const isActive = activeNav === item.id
                return (
                  <Tooltip key={item.id} content={item.label}>
                    <button
                      type="button"
                      onClick={() => setActiveNav(item.id)}
                      aria-label={item.label}
                      aria-current={isActive ? 'page' : undefined}
                      className={cn(
                        'relative flex h-9 w-9 items-center justify-center rounded-md transition-colors focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-accent-blue cursor-pointer',
                        isActive
                          ? 'bg-accent-blue-soft text-accent-blue'
                          : 'text-ink-muted hover:bg-surface-elevated hover:text-ink',
                      )}
                    >
                      <Icon className="h-4 w-4" strokeWidth={1.75} aria-hidden="true" />
                    </button>
                  </Tooltip>
                )
              })}
            </div>
          </nav>

          <main className="folio-scroll flex min-w-0 flex-1 flex-col overflow-y-auto px-8 py-10">
            {ipcNotice && (
              <div
                role="alert"
                className="mb-4 flex items-center justify-between rounded-md border border-amber-highlight/40 bg-amber-soft px-3.5 py-2 text-xs text-ink"
              >
                <span>{ipcNotice}</span>
                <button
                  type="button"
                  onClick={() => setIpcNotice(null)}
                  className="ml-3 text-[11px] text-ink-secondary hover:text-ink cursor-pointer"
                >
                  关闭
                </button>
              </div>
            )}

            {activeNav === 'settings' ? (
              <ServiceHub
                offlineLock={offlineLock}
                onOfflineLockChange={handleToggleOfflineLock}
                onOfflineLockSync={setOfflineLock}
                onActiveCloudCountChange={setActiveCloudCount}
              />
            ) : activeNav === 'library' ? (
              <LibraryView
                books={books}
                activeBookId={activeBook?.id ?? null}
                desktopConnected={desktopConnected}
                onImport={handleImportBook}
                onOpenBook={(book) => {
                  void loadBookContext(book, book.last_page_idx)
                  setActiveNav('reader')
                }}
                onDeleteBook={handleDeleteBook}
                onOpenSettings={() => setActiveNav('settings')}
              />
            ) : activeNav === 'reader' ? (
              <ReaderView
                book={activeBook}
                pageIdx={pageIdx}
                blocks={blocks}
                toc={toc}
                excerpts={bookExcerpts}
                snapshots={snapshots}
                nativePdfAvailable={nativePdfAvailable}
                fileUrl={activeBook ? `folio://localhost/${activeBook.id}/source.${activeBook.file_format}` : null}
                translations={translations}
                bilingualEnabled={bilingualEnabled}
                darkInvert={darkInvert}
                viewMode={viewMode}
                fontFamily={fontFamily}
                companionOpen={companionOpen}
                activeBlockId={activeBlockId}
                dictState={dictState}
                onChangePage={handleChangePage}
                onSelectBlock={(b) => {
                  setActiveBlockId(b.id)
                  setPageIdx(b.page_idx)
                }}
                onToggleBilingual={() => setBilingualEnabled((v) => !v)}
                onToggleDarkInvert={() => setDarkInvert((v) => !v)}
                onChangeViewMode={setViewMode}
                onToggleFontFamily={() => setFontFamily((f) => (f === 'sans' ? 'serif' : 'sans'))}
                onToggleCompanion={() => setCompanionOpen((v) => !v)}
                onReparsePage={handleReparsePage}
                onRequestTranslateVisible={handleRequestTranslateVisible}
                onAskSelection={(text, block) => {
                  setAttachedSelection(text)
                  if (block) setActiveBlockId(block.id)
                  setCompanionOpen(true)
                }}
                onSaveExcerptSelection={handleSaveExcerptSelection}
                onLookupWord={handleLookupWord}
                onCloseDict={() => setDictState((s) => ({ ...s, open: false }))}
                onExplainWordWithCompanion={(word) => {
                  setDictState((s) => ({ ...s, open: false }))
                  setAttachedSelection(word)
                  setCompanionOpen(true)
                  void handleSendCompanion(`解释词语「${word}」在当前学术语境中的含义。`, 'default')
                }}
                onRegionSelect={handleRegionSelect}
                onJumpToExcerpt={handleJumpToExcerpt}
                onBackToLibrary={() => setActiveNav('library')}
                companionSlot={
                  <CompanionPanel
                    bookTitle={activeBook?.title ?? null}
                    messages={companionMessages}
                    loading={companionLoading}
                    error={companionError}
                    attachedSelection={attachedSelection}
                    attachedRegionLabel={attachedRegionLabel}
                    onClearSelection={() => {
                      setAttachedSelection(null)
                      setAttachedRegionLabel(null)
                      setAttachedRegionImage(null)
                    }}
                    onSend={handleSendCompanion}
                    onJumpToCitation={handleJumpToCitation}
                    onClose={() => setCompanionOpen(false)}
                  />
                }
              />
            ) : (
              <ExcerptsView
                excerpts={excerpts}
                books={books}
                onJumpToExcerpt={handleJumpToExcerpt}
                onDeleteExcerpt={handleDeleteExcerpt}
                onExportMarkdown={handleExportExcerpts}
                onOpenReader={() => setActiveNav('reader')}
              />
            )}
          </main>
        </div>

        <CommandPalette
          open={paletteOpen}
          books={books}
          offlineLock={offlineLock}
          onOpenChange={setPaletteOpen}
          onNavigate={setActiveNav}
          onImport={() => void handleImportBook()}
          onOpenBook={(book) => {
            void loadBookContext(book, book.last_page_idx)
            setActiveNav('reader')
          }}
          onToggleOfflineLock={() => void handleToggleOfflineLock(!offlineLock)}
          onToggleSplitPip={() => setViewMode((m) => (m === 'split' ? 'pip' : 'split'))}
          onToggleBilingual={() => setBilingualEnabled((v) => !v)}
          onToggleCompanion={() => setCompanionOpen((v) => !v)}
          onCycleTheme={handleCycleTheme}
        />
      </div>
    </TooltipProvider>
  )
}

export default App

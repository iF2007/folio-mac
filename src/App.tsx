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
import { useCallback, useEffect, useRef, useState } from 'react'
import { Toaster, toast } from 'sonner'
import { Badge } from '@/components/ui/badge'
import { Button } from '@/components/ui/button'
import { Switch } from '@/components/ui/switch'
import { Tooltip, TooltipProvider } from '@/components/ui/tooltip'
import { CompanionPanel, type CompanionMessage } from '@/features/companion/CompanionPanel'
import { ExcerptsView } from '@/features/excerpts/ExcerptsView'
import { LibraryView } from '@/features/library/LibraryView'
import type { DictLookupResult } from '@/features/reader/DictPopover'
import { ReaderView } from '@/features/reader/ReaderView'
import { SetupDialog } from '@/features/setup/SetupDialog'
import { CommandPalette } from '@/features/settings/CommandPalette'
import { computeActiveCloudCount, FALLBACK_PRESETS } from '@/features/settings/defaults'
import { ServiceHub } from '@/features/settings/ServiceHub'
import { formatRegionLabel } from '@/lib/bbox'
import {
  APP_TITLE,
  NAV_ITEMS,
  PREVIEW_MODE_NOTICE,
  SECTION_EMPTY_STATES,
  STATUS_COPY,
  THEME_LABELS,
  type NavSection,
  type ServiceHubTab,
} from '@/lib/copy'
import {
  ipc,
  ipcErrorMessage,
  isTauriRuntime,
  listenCompanionStream,
  listenParseJobUpdated,
  type AppSettings,
  type BookRecord,
  type CitationCandidate,
  type CompanionStreamEvent,
  type ConversationRecord,
  type ExcerptRecord,
  type NormalizedRect,
  type ParsedBlockRow,
  type ParseTier,
  type PdfTocEntry,
  type PresetId,
  type ReaderTypography,
  type SetupStatus,
  type SnapshotMeta,
  type TranslateBlockResult,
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

const DEFAULT_TYPOGRAPHY: ReaderTypography = {
  font_family: 'sans',
  font_size_px: 16,
  line_height: 1.75,
  measure_ch: 68,
  preload_pages: 2,
  original_dark_invert: false,
  view_mode: 'split',
}

export function App() {
  const [activeNav, setActiveNav] = useState<NavSection>('library')
  const [settingsTab, setSettingsTab] = useState<ServiceHubTab>('overview')
  const [paletteOpen, setPaletteOpen] = useState(false)
  const [theme, setTheme] = useState<ThemeMode>(() => loadStoredTheme())
  const [effectiveTheme, setEffectiveTheme] = useState<'dark' | 'light'>(() =>
    applyTheme(loadStoredTheme()),
  )
  const [offlineLock, setOfflineLock] = useState(false)
  const [activeCloudCount, setActiveCloudCount] = useState(0)
  const [activePreset, setActivePreset] = useState<PresetId>('hybrid_fast')
  const [mineruReachable, setMineruReachable] = useState<boolean | null>(null)
  const [setupStatus, setSetupStatus] = useState<SetupStatus | null>(null)
  const [setupOpen, setSetupOpen] = useState(false)
  const [chatModelConfigured, setChatModelConfigured] = useState(true)
  const [chatModelLabel, setChatModelLabel] = useState<string | null>(null)
  const [hasConfiguredCloudKey, setHasConfiguredCloudKey] = useState<boolean | null>(null)
  const [ipcNotice, setIpcNotice] = useState<string | null>(null)
  const desktopConnected = isTauriRuntime()

  // Workspace & reader state
  const [appSettings, setAppSettings] = useState<AppSettings | null>(null)
  const appSettingsRef = useRef<AppSettings | null>(null)
  appSettingsRef.current = appSettings
  const [typography, setTypography] = useState<ReaderTypography>(DEFAULT_TYPOGRAPHY)
  const typographyRef = useRef(typography)
  typographyRef.current = typography

  const [nativePdfAvailable, setNativePdfAvailable] = useState(false)
  const [books, setBooks] = useState<BookRecord[]>([])
  const [activeBook, setActiveBook] = useState<BookRecord | null>(null)
  const [pageIdx, setPageIdx] = useState(0)
  const [blocks, setBlocks] = useState<ParsedBlockRow[]>([])
  const [toc, setToc] = useState<PdfTocEntry[]>([])
  const [epubHtml, setEpubHtml] = useState<string | undefined>(undefined)
  const [snapshots, setSnapshots] = useState<SnapshotMeta[]>([])
  const [activeBlockId, setActiveBlockId] = useState<string | null>(null)
  const [reparsing, setReparsing] = useState(false)
  const [searchTrigger, setSearchTrigger] = useState(0)
  const [bilingualEnabled, setBilingualEnabled] = useState(false)
  const [translations, setTranslations] = useState<Record<string, TranslateBlockResult>>({})
  const [companionOpen, setCompanionOpen] = useState(false)
  const [companionMessages, setCompanionMessages] = useState<CompanionMessage[]>([])
  const [conversations, setConversations] = useState<ConversationRecord[]>([])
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

  const activeStreamMsgIdRef = useRef<string | null>(null)
  const streamBufRef = useRef<{ content: string; reasoning: string; raf: number | null }>({
    content: '',
    reasoning: '',
    raf: null,
  })
  const activeNavRef = useRef(activeNav)
  activeNavRef.current = activeNav
  const activeBookRef = useRef(activeBook)
  activeBookRef.current = activeBook
  const pageIdxRef = useRef(pageIdx)
  pageIdxRef.current = pageIdx
  const loadSeqRef = useRef(0)

  useEffect(() => {
    setEffectiveTheme(applyTheme(theme))
    if (theme === 'system') {
      return subscribeSystemThemeChange(() => {
        setEffectiveTheme(applyTheme('system'))
      })
    }
    return undefined
  }, [theme])

  // Subscribe to backend `"companion-stream"` token deltas (rAF-batched).
  useEffect(() => {
    if (!desktopConnected) return
    let unlisten: (() => void) | null = null
    let cancelled = false

    const flush = () => {
      streamBufRef.current.raf = null
      const msgId = activeStreamMsgIdRef.current
      if (!msgId) return
      const { content, reasoning } = streamBufRef.current
      setCompanionMessages((prev) =>
        prev.map((m) =>
          m.id === msgId
            ? {
                ...m,
                content: content || m.content,
                reasoning_content: reasoning || m.reasoning_content,
                streaming: true,
              }
            : m,
        ),
      )
    }

    listenCompanionStream((evt: CompanionStreamEvent) => {
      if (!activeStreamMsgIdRef.current) return
      if (evt.kind === 'delta' && evt.text) {
        streamBufRef.current.content += evt.text
      } else if (evt.kind === 'reasoning_delta' && evt.text) {
        streamBufRef.current.reasoning += evt.text
      } else if (evt.kind === 'done') {
        if (streamBufRef.current.raf !== null) {
          cancelAnimationFrame(streamBufRef.current.raf)
          flush()
        }
        return
      } else if (evt.kind === 'error' && evt.text) {
        const msgId = activeStreamMsgIdRef.current
        activeStreamMsgIdRef.current = null
        if (msgId) {
          setCompanionMessages((prev) => prev.filter((m) => m.id !== msgId))
        }
        setCompanionError(evt.text)
        return
      }
      if (streamBufRef.current.raf === null) {
        streamBufRef.current.raf = requestAnimationFrame(flush)
      }
    }).then((fn) => {
      if (cancelled) fn()
      else unlisten = fn
    })

    return () => {
      cancelled = true
      if (streamBufRef.current.raf !== null) {
        cancelAnimationFrame(streamBufRef.current.raf)
        streamBufRef.current.raf = null
      }
      unlisten?.()
    }
  }, [desktopConnected])

  const syncSettingsSummary = useCallback((settings: AppSettings) => {
    appSettingsRef.current = settings
    setAppSettings(settings)
    setOfflineLock(settings.service_hub.offline_lock)
    setActivePreset(settings.service_hub.preset)
    setActiveCloudCount(computeActiveCloudCount(settings.service_hub))
    setTypography(settings.typography)
    const chatRoute = settings.service_hub.routes.find((r) => r.capability === 'chat')
    setChatModelLabel(
      chatRoute?.enabled
        ? `${chatRoute.provider_id ?? '未指定'} · ${chatRoute.model_id ?? '默认'}`
        : '未启用',
    )
    const customGatewayNeedsModel =
      chatRoute?.provider_id === 'custom_local' && !chatRoute.model_id
    setChatModelConfigured(
      Boolean(
        chatRoute?.enabled &&
          chatRoute.target !== 'disabled' &&
          chatRoute.provider_id &&
          !customGatewayNeedsModel,
      ),
    )
  }, [])

  const refreshChatModelConfigured = useCallback(async (settings: AppSettings) => {
    const chatRoute = settings.service_hub.routes.find((r) => r.capability === 'chat')
    if (!chatRoute?.enabled || chatRoute.target === 'disabled' || !chatRoute.provider_id) {
      setChatModelConfigured(false)
      return
    }
    try {
      const providers = await ipc.listProviders()
      const profile = providers.find((p) => p.id === chatRoute.provider_id)
      const usableModel =
        chatRoute.model_id ||
        profile?.default_models.find((id) => !/embed/i.test(id)) ||
        null
      if (!usableModel) {
        setChatModelConfigured(false)
        return
      }
      if (chatRoute.target === 'cloud') {
        const keyId = profile?.secret_key_id ?? chatRoute.provider_id
        const statuses = await ipc.getSecretStatus([keyId])
        const configured = Boolean(statuses[0]?.configured)
        setHasConfiguredCloudKey(configured)
        setChatModelConfigured(profile?.requires_api_key === false ? true : configured)
        return
      }
      if (chatRoute.target === 'local') {
        await ipc.testProviderConnection(chatRoute.provider_id)
      }
      setChatModelConfigured(true)
    } catch {
      setChatModelConfigured(false)
    }
  }, [])

  // Hydrate AppSettings (theme, typography, service_hub), workspace data, and readiness probes on mount.
  useEffect(() => {
    if (!desktopConnected) return
    let cancelled = false
    void (async () => {
      try {
        const loadedBooks = await ipc.listBooks()
        if (!cancelled) setBooks(loadedBooks)
      } catch (err: unknown) {
        if (!cancelled) setIpcNotice(ipcErrorMessage(err, '读取书库失败。'))
      }
      try {
        const loadedExcerpts = await ipc.listExcerpts()
        if (!cancelled) setExcerpts(loadedExcerpts)
      } catch {
        // excerpts are non-fatal during startup
      }
      try {
        const hasNative = await ipc.getNativePdfAvailable()
        if (!cancelled) setNativePdfAvailable(hasNative)
      } catch {
        if (!cancelled) setNativePdfAvailable(false)
      }
      try {
        const info = await ipc.getAppInfo()
        if (!cancelled) {
          setOfflineLock(info.offline_lock)
          setActiveCloudCount(info.active_cloud_count)
        }
      } catch (err: unknown) {
        if (!cancelled) setIpcNotice(ipcErrorMessage(err, '读取应用状态失败。'))
      }
      let settings: AppSettings | null = null
      try {
        settings = await ipc.getSettings()
        if (!cancelled) {
          syncSettingsSummary(settings)
          setTheme(settings.theme)
        }
      } catch (err: unknown) {
        if (!cancelled) setIpcNotice(ipcErrorMessage(err, '读取设置失败。'))
      }

      if (settings) {
        const chatRoute = settings.service_hub.routes.find((r) => r.capability === 'chat')
        try {
          const providers = await ipc.listProviders()
          if (!cancelled) await refreshChatModelConfigured(settings)
          if (chatRoute?.target === 'cloud' && chatRoute.provider_id) {
            const profile = providers.find((p) => p.id === chatRoute.provider_id)
            const keyId = profile?.secret_key_id ?? chatRoute.provider_id
            const statuses = await ipc.getSecretStatus([keyId])
            if (!cancelled) {
              const configured = Boolean(statuses[0]?.configured)
              setHasConfiguredCloudKey(configured)
            }
          } else {
            const keyIds = providers
              .filter((p) => p.kind === 'cloud' && p.secret_key_id)
              .map((p) => p.secret_key_id as string)
            if (keyIds.length > 0) {
              const statuses = await ipc.getSecretStatus(keyIds)
              if (!cancelled) setHasConfiguredCloudKey(statuses.some((s) => s.configured))
            }
          }
        } catch {
          // non-fatal key check
        }
      }

      try {
        const status = await ipc.getSetupStatus()
        if (!cancelled) {
          setSetupStatus(status)
          setMineruReachable(status.mineru_reachable)
          if (status.show_setup) setSetupOpen(true)
          if (status.runtime.runtime_ready && status.setup.auto_start_mineru && !status.mineru_reachable) {
            try {
              const health = await ipc.startMineru()
              if (!cancelled) setMineruReachable(health.reachable)
            } catch {
              if (!cancelled) setMineruReachable(false)
            }
          } else if (
            status.runtime.runtime_ready &&
            settings &&
            !settings.setup?.completed
          ) {
            const saved = await ipc.saveSettings({
              ...settings,
              setup: {
                completed: true,
                deferred: false,
                auto_start_mineru: true,
                mineru_choice: 'local',
                pack_choice: settings.setup?.pack_choice ?? 'recommended',
              },
            })
            if (!cancelled) {
              setAppSettings(saved)
              appSettingsRef.current = saved
            }
          }
        }
      } catch {
        if (!cancelled) setMineruReachable(false)
      }
    })()
    return () => {
      cancelled = true
    }
  }, [desktopConnected, syncSettingsSummary, refreshChatModelConfigured])

  useEffect(() => {
    if (!desktopConnected) return
    let cancelled = false
    const refreshMineru = () => {
      void ipc
        .checkMineruHealth()
        .then((health) => {
          if (!cancelled) setMineruReachable(health.reachable)
        })
        .catch(() => {
          if (!cancelled) setMineruReachable(false)
        })
    }
    refreshMineru()
    const timer = window.setInterval(refreshMineru, 4000)
    return () => {
      cancelled = true
      window.clearInterval(timer)
    }
  }, [desktopConnected, activeNav])

  useEffect(() => {
    if (!desktopConnected) return
    let unlisten: (() => void) | null = null
    let cancelled = false
    listenParseJobUpdated((evt) => {
      if (cancelled) return
      void ipc.listBooks().then((loadedBooks) => {
        if (cancelled) return
        setBooks(loadedBooks)
        const current = activeBookRef.current
        const updated = current
          ? loadedBooks.find((book) => book.id === current.id)
          : undefined
        if (updated) setActiveBook(updated)
      }).catch(() => {})
      const current = activeBookRef.current
      if (!current || current.id !== evt.book_id) return
      if (evt.page_idx == null) {
        void ipc.getBookBlocks(current.id, null).then((rows) => {
          if (!cancelled) setBlocks(rows)
        }).catch(() => {})
        return
      }
      void ipc.getBookBlocks(current.id, evt.page_idx).then((rows) => {
        if (cancelled) return
        setBlocks((prev) => {
          const kept = prev.filter((block) => block.page_idx !== evt.page_idx)
          return [...kept, ...rows].sort((a, b) =>
            a.page_idx === b.page_idx ? a.block_index - b.block_index : a.page_idx - b.page_idx,
          )
        })
      }).catch(() => {})
      if (evt.status === 'failed' && evt.error) {
        toast.error(evt.error, { id: `parse-${evt.book_id}` })
      }
    }).then((fn) => {
      if (cancelled) fn()
      else unlisten = fn
    })
    return () => {
      cancelled = true
      unlisten?.()
    }
  }, [desktopConnected])

  const refreshWorkspaceAfterRestore = useCallback(async () => {
    if (!desktopConnected) return
    try {
      const [loadedBooks, loadedExcerpts, settings] = await Promise.all([
        ipc.listBooks(),
        ipc.listExcerpts(),
        ipc.getSettings(),
      ])
      setBooks(loadedBooks)
      setExcerpts(loadedExcerpts)
      syncSettingsSummary(settings)
      setActiveBook(null)
      setBlocks([])
      setToc([])
      setEpubHtml(undefined)
      setActiveNav('library')
    } catch (err: unknown) {
      toast.error(ipcErrorMessage(err, '恢复后刷新书库失败。'))
    }
  }, [desktopConnected, syncSettingsSummary])

  const loadBookContext = useCallback(
    async (book: BookRecord, targetPage: number) => {
      const seq = ++loadSeqRef.current
      setActiveBook(book)
      setPageIdx(targetPage)
      setActiveBlockId(null)
      setConversationId(null)
      setCompanionMessages([])
      setCompanionError(null)
      setTranslations({})
      setEpubHtml(undefined)
      if (!desktopConnected) return
      try {
        const isEpub = book.file_format === 'epub'
        const [loadedBlocks, loadedToc, loadedSnaps, loadedConvs, chapter] = await Promise.all([
          ipc.getBookBlocks(book.id, null),
          book.file_format === 'pdf' || isEpub ? ipc.getBookToc(book.id) : Promise.resolve([]),
          ipc.listPageSnapshots(book.id, targetPage),
          ipc.listConversations(book.id),
          isEpub ? ipc.getEpubChapter(book.id, targetPage) : Promise.resolve(null),
        ])
        if (seq !== loadSeqRef.current) return
        let nextBlocks = loadedBlocks
        if (nextBlocks.length === 0 && book.file_format === 'pdf') {
          try {
            nextBlocks = await ipc.getBookNativeBlocks(book.id)
          } catch {
            nextBlocks = []
          }
        }
        if (seq !== loadSeqRef.current) return
        setBlocks(nextBlocks)
        setToc(loadedToc)
        setSnapshots(loadedSnaps)
        setConversations(loadedConvs)
        if (chapter) {
          setEpubHtml(chapter.html)
          if (chapter.page_count !== book.page_count) {
            setActiveBook((prev) =>
              prev && prev.id === book.id ? { ...prev, page_count: chapter.page_count } : prev,
            )
          }
        }
        void ipc.updateViewportPriority(book.id, [targetPage])
      } catch (err: unknown) {
        if (seq !== loadSeqRef.current) return
        toast.error(ipcErrorMessage(err, '读取文档内容失败。'))
      }
    },
    [desktopConnected],
  )

  const handleTypographyChange = useCallback(
    (patch: Partial<ReaderTypography>) => {
      const next: ReaderTypography = { ...typographyRef.current, ...patch }
      typographyRef.current = next
      setTypography(next)
      if (!desktopConnected || !appSettingsRef.current) return
      const payload: AppSettings = { ...appSettingsRef.current, typography: next }
      appSettingsRef.current = payload
      setAppSettings(payload)
      void ipc.saveSettings(payload).catch((err: unknown) => {
        toast.error(ipcErrorMessage(err, '保存排版设置失败。'))
      })
    },
    [desktopConnected],
  )

  const handleSetTheme = useCallback(
    (next: ThemeMode) => {
      setTheme(next)
      if (!desktopConnected || !appSettingsRef.current) return
      const payload: AppSettings = { ...appSettingsRef.current, theme: next }
      appSettingsRef.current = payload
      setAppSettings(payload)
      void ipc.saveSettings(payload).catch(() => {
        // non-fatal theme persistence
      })
    },
    [desktopConnected],
  )

  const handleCycleTheme = useCallback(() => {
    const idx = THEME_CYCLE.indexOf(theme)
    handleSetTheme(THEME_CYCLE[(idx + 1) % THEME_CYCLE.length])
  }, [theme, handleSetTheme])

  const handleImportPath = useCallback(
    async (filePath: string) => {
      if (!desktopConnected) {
        toast.info(PREVIEW_MODE_NOTICE)
        return
      }
      try {
        const created = await ipc.importBook(filePath)
        setBooks((prev) => [created, ...prev.filter((b) => b.id !== created.id)])
        await loadBookContext(created, 0)
        setActiveNav('reader')
        toast.success(`已导入：${created.title}`)
      } catch (err: unknown) {
        toast.error(ipcErrorMessage(err, '导入文档失败。'))
      }
    },
    [desktopConnected, loadBookContext],
  )

  const handleImportBook = useCallback(async () => {
    if (!desktopConnected) {
      toast.info('浏览器预览模式：导入本地 PDF / EPUB / 图片需在桌面端执行。')
      return
    }
    try {
      const selected = await openDialog({
        multiple: false,
        filters: [{ name: '文档', extensions: ['pdf', 'epub', 'png', 'jpg', 'jpeg', 'webp'] }],
      })
      if (!selected || Array.isArray(selected)) return
      await handleImportPath(selected)
    } catch (err: unknown) {
      toast.error(ipcErrorMessage(err, '导入文档失败。'))
    }
  }, [desktopConnected, handleImportPath])

  // Global macOS shortcuts: Cmd+K palette, Cmd+O import, Cmd+, settings, Cmd+\ split/PiP, Cmd+L companion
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
      } else if (e.key === ',') {
        e.preventDefault()
        setActiveNav('settings')
      } else if (e.key === '\\') {
        if (activeNavRef.current !== 'reader') {
          if (!activeBookRef.current) return
          setActiveNav('reader')
        }
        e.preventDefault()
        handleTypographyChange({
          view_mode: typographyRef.current.view_mode === 'split' ? 'pip' : 'split',
        })
      } else if (key === 'l') {
        if (activeNavRef.current !== 'reader') {
          if (!activeBookRef.current) return
          setActiveNav('reader')
        }
        e.preventDefault()
        setCompanionOpen((v) => !v)
      }
    }
    window.addEventListener('keydown', onKeyDown)
    return () => window.removeEventListener('keydown', onKeyDown)
  }, [handleImportBook, handleTypographyChange])

  async function handleToggleOfflineLock(checked: boolean) {
    setOfflineLock(checked)
    if (!desktopConnected) return
    try {
      const persisted = await ipc.setOfflineLock(checked)
      setOfflineLock(persisted)
      if (appSettingsRef.current) {
        const next = {
          ...appSettingsRef.current,
          service_hub: { ...appSettingsRef.current.service_hub, offline_lock: persisted },
        }
        appSettingsRef.current = next
        setAppSettings(next)
      }
    } catch (err: unknown) {
      setOfflineLock(!checked)
      toast.error(ipcErrorMessage(err, '更新离线锁失败。'))
    }
  }

  async function handleApplyPreset(presetId: PresetId) {
    if (presetId === 'custom') return
    if (!desktopConnected) {
      const tmpl = FALLBACK_PRESETS[presetId]
      setOfflineLock(tmpl.offline_lock)
      setActivePreset(presetId)
      setActiveCloudCount(computeActiveCloudCount(tmpl))
      toast.success('已切换场景预设（预览模式）')
      return
    }
    try {
      const bundle = await ipc.getPresets()
      const current = appSettingsRef.current ?? (await ipc.getSettings())
      const nextHub = {
        ...bundle[presetId],
        model_dir: current.service_hub.model_dir,
        model_source: current.service_hub.model_source,
        provider_overrides: current.service_hub.provider_overrides,
        preset: presetId,
      }
      const saved = await ipc.saveSettings({ ...current, service_hub: nextHub })
      syncSettingsSummary(saved)
      toast.success('已切换场景预设')
    } catch (err: unknown) {
      toast.error(ipcErrorMessage(err, '切换预设失败。'))
    }
  }

  async function handleDeleteBook(bookId: string) {
    if (!desktopConnected) {
      setBooks((prev) => prev.filter((b) => b.id !== bookId))
      toast.success('已移除文档')
      return
    }
    try {
      await ipc.deleteBook(bookId)
      setBooks((prev) => prev.filter((b) => b.id !== bookId))
      if (activeBook?.id === bookId) {
        setActiveBook(null)
        setBlocks([])
        setToc([])
        setSnapshots([])
      }
      toast.success('已移除文档')
    } catch (err: unknown) {
      toast.error(ipcErrorMessage(err, '删除文档失败。'))
    }
  }

  async function handleChangePage(nextPage: number) {
    setPageIdx(nextPage)
    if (!desktopConnected || !activeBook) return
    void ipc.updateBookProgress(activeBook.id, nextPage)
    setBooks((prev) =>
      prev.map((book) =>
        book.id === activeBook.id
          ? { ...book, last_page_idx: nextPage, updated_at: Date.now() }
          : book,
      ),
    )
    setActiveBook((prev) =>
      prev && prev.id === activeBook.id ? { ...prev, last_page_idx: nextPage } : prev,
    )
    void ipc.updateViewportPriority(activeBook.id, [nextPage])
    try {
      const snaps = await ipc.listPageSnapshots(activeBook.id, nextPage)
      setSnapshots(snaps)
    } catch {
      // non-fatal snapshot refresh
    }
    if (activeBook.file_format === 'epub') {
      try {
        const chapter = await ipc.getEpubChapter(activeBook.id, nextPage)
        setEpubHtml(chapter.html)
      } catch (err: unknown) {
        toast.error(ipcErrorMessage(err, '读取 EPUB 章节失败。'))
      }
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
        toast.error(ipcErrorMessage(err, '翻译请求失败。'))
      }
    },
    [desktopConnected, activeBook],
  )

  async function handleSendCompanion(
    question: string,
    thinkingMode: 'default' | 'enabled' | 'disabled',
    opts?: { selectedText?: string | null },
  ) {
    setCompanionError(null)
    const effectiveSelection =
      opts && 'selectedText' in opts ? opts.selectedText ?? null : attachedSelection
    const userMsg: CompanionMessage = {
      id: `u_${Date.now()}`,
      role: 'user',
      content: question,
    }
    if (!desktopConnected) {
      setCompanionMessages((prev) => [...prev, userMsg])
      setCompanionError('浏览器预览模式：伴读问答需在桌面端连接模型后使用。')
      return
    }
    const streamMsgId = `s_${Date.now()}`
    activeStreamMsgIdRef.current = streamMsgId
    streamBufRef.current = { content: '', reasoning: '', raf: null }
    setCompanionMessages((prev) => [
      ...prev,
      userMsg,
      { id: streamMsgId, role: 'assistant', content: '', streaming: true },
    ])
    setCompanionLoading(true)
    try {
      const reply = await ipc.askCompanion({
        book_id: activeBook?.id ?? null,
        conversation_id: conversationId,
        question,
        selected_text: effectiveSelection,
        image_base64: attachedRegionImage,
        image_media_type: attachedRegionImage ? 'image/png' : null,
        thinking_mode: thinkingMode,
      })
      activeStreamMsgIdRef.current = null
      setConversationId(reply.conversation_id)
      setAttachedSelection(null)
      setAttachedRegionLabel(null)
      setAttachedRegionImage(null)
      setCompanionMessages((prev) =>
        prev.map((m) =>
          m.id === streamMsgId
            ? {
                id: reply.message_id,
                role: 'assistant',
                content: reply.content,
                reasoning_content: reply.reasoning_content,
                citations: reply.citations,
                invalid_refs: reply.invalid_refs,
                model: reply.model,
                streaming: false,
              }
            : m,
        ),
      )
      if (activeBook) {
        void ipc.listConversations(activeBook.id).then(setConversations).catch(() => {})
      }
    } catch (err: unknown) {
      activeStreamMsgIdRef.current = null
      setCompanionMessages((prev) => prev.filter((m) => m.id !== streamMsgId))
      setCompanionError(ipcErrorMessage(err, '伴读问答失败。'))
    } finally {
      setCompanionLoading(false)
    }
  }

  async function handleSelectConversation(convId: string) {
    setConversationId(convId)
    setCompanionError(null)
    if (!desktopConnected) return
    try {
      const rows = await ipc.listMessages(convId)
      setCompanionMessages(
        rows.map((r) => {
          let citations: CitationCandidate[] = []
          try {
            citations = JSON.parse(r.citations_json) as CitationCandidate[]
          } catch {
            citations = []
          }
          return {
            id: r.id,
            role: r.role === 'user' ? 'user' : 'assistant',
            content: r.content,
            reasoning_content: r.reasoning_content,
            citations,
          }
        }),
      )
    } catch (err: unknown) {
      toast.error(ipcErrorMessage(err, '读取历史对话失败。'))
    }
  }

  async function handleDeleteConversation(convId: string) {
    if (!desktopConnected) return
    try {
      await ipc.deleteConversation(convId)
      setConversations((prev) => prev.filter((c) => c.id !== convId))
      if (conversationId === convId) {
        setConversationId(null)
        setCompanionMessages([])
      }
      toast.success('已删除对话')
    } catch (err: unknown) {
      toast.error(ipcErrorMessage(err, '删除对话失败。'))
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
      toast.success('已保存摘录')
      return
    }
    try {
      const saved = await ipc.saveExcerpt(draft)
      setExcerpts((prev) => [saved, ...prev])
      toast.success('已保存摘录')
    } catch (err: unknown) {
      toast.error(ipcErrorMessage(err, '保存摘录失败。'))
    }
  }

  async function handleSaveExcerptNote(exc: ExcerptRecord, noteText: string) {
    const updated: ExcerptRecord = { ...exc, note_text: noteText, updated_at: Date.now() }
    if (!desktopConnected) {
      setExcerpts((prev) => prev.map((e) => (e.id === exc.id ? updated : e)))
      toast.success('已保存备注')
      return
    }
    try {
      const saved = await ipc.saveExcerpt(updated)
      setExcerpts((prev) => prev.map((e) => (e.id === exc.id ? saved : e)))
      toast.success('已保存备注')
    } catch (err: unknown) {
      toast.error(ipcErrorMessage(err, '保存备注失败。'))
    }
  }

  async function handleDeleteExcerpt(excerptId: string) {
    if (!desktopConnected) {
      setExcerpts((prev) => prev.filter((e) => e.id !== excerptId))
      toast.success('已删除摘录')
      return
    }
    try {
      await ipc.deleteExcerpt(excerptId)
      setExcerpts((prev) => prev.filter((e) => e.id !== excerptId))
      toast.success('已删除摘录')
    } catch (err: unknown) {
      toast.error(ipcErrorMessage(err, '删除摘录失败。'))
    }
  }

  async function handleExportExcerpts() {
    if (!desktopConnected) {
      toast.info(PREVIEW_MODE_NOTICE)
      return
    }
    try {
      const md = await ipc.exportExcerptsMarkdown(activeBook?.id ?? null)
      const blob = new Blob([md], { type: 'text/markdown;charset=utf-8' })
      const url = URL.createObjectURL(blob)
      const a = document.createElement('a')
      a.href = url
      a.download = 'folio-excerpts.md'
      document.body.appendChild(a)
      a.click()
      a.remove()
      // Defer revoke so WKWebView finishes reading the download stream.
      setTimeout(() => URL.revokeObjectURL(url), 1000)
      toast.success('已导出摘录 Markdown')
    } catch (err: unknown) {
      toast.error(ipcErrorMessage(err, '导出摘录失败。'))
    }
  }

  async function handleLookupWord(word: string) {
    const cleaned = word.trim().replace(/^[^A-Za-z0-9\u4e00-\u9fa5]+|[^A-Za-z0-9\u4e00-\u9fa5]+$/g, '')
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
        error: ipcErrorMessage(err, '查词失败。'),
      })
    }
  }

  function handleJumpToCitation(cite: CitationCandidate) {
    const targetBook = cite.book_id ? books.find((b) => b.id === cite.book_id) : undefined
    if (targetBook && activeBook?.id !== targetBook.id) {
      void loadBookContext(targetBook, cite.page_idx).then(() => {
        setActiveBlockId(cite.block_id)
      })
      setActiveNav('reader')
      return
    }
    void handleChangePage(cite.page_idx)
    setActiveBlockId(cite.block_id)
  }

  function handleJumpToExcerpt(exc: ExcerptRecord) {
    const book = books.find((b) => b.id === exc.book_id)
    if (book && activeBook?.id !== book.id) {
      void loadBookContext(book, exc.page_idx).then(() => setActiveBlockId(exc.block_id ?? null))
    } else {
      void handleChangePage(exc.page_idx)
      setActiveBlockId(exc.block_id ?? null)
    }
    setActiveNav('reader')
  }

  async function handleReparsePage(tier: ParseTier) {
    const book = activeBookRef.current
    const targetPage = pageIdxRef.current
    if (!book) {
      toast.info('请先打开文档')
      return
    }
    if (!desktopConnected) {
      toast.info(`浏览器预览模式：已模拟第 ${targetPage + 1} 页 ${tier} 档重排。`)
      return
    }
    setReparsing(true)
    try {
      const settings = await ipc.getSettings()
      syncSettingsSummary(settings)
      const mode = settings.service_hub.default_parse_mode
      const res = await ipc.reparsePage(book.id, targetPage, tier, mode)
      setBlocks((prev) => [
        ...prev.filter((b) => b.page_idx !== targetPage),
        ...res.blocks,
      ])
      setSnapshots(res.snapshots)
      try {
        const loadedBooks = await ipc.listBooks()
        setBooks(loadedBooks)
        const updated = loadedBooks.find((item) => item.id === book.id)
        if (updated && activeBookRef.current?.id === book.id) {
          setActiveBook(updated)
        }
      } catch {
        setActiveBook((prev) =>
          prev && prev.id === book.id
            ? { ...prev, parse_tier: res.tier, engine_id: res.engine_id }
            : prev,
        )
        setBooks((prev) =>
          prev.map((item) =>
            item.id === book.id
              ? { ...item, parse_tier: res.tier, engine_id: res.engine_id }
              : item,
          ),
        )
      }
      toast.success(`第 ${targetPage + 1} 页已按 ${res.tier} 档重排（${res.blocks.length} 块）`)
    } catch (err: unknown) {
      toast.error(ipcErrorMessage(err, '重排当前页失败。'))
    } finally {
      setReparsing(false)
    }
  }

  function handleRegionSelect(rect: NormalizedRect, pIdx: number, cropBase64?: string) {
    setAttachedRegionLabel(formatRegionLabel(rect, pIdx))
    setAttachedRegionImage(cropBase64 ?? null)
    setCompanionOpen(true)
    if (cropBase64) {
      toast.success('已截取框选区域，可输入问题提问')
    }
  }

  const section = SECTION_EMPTY_STATES[activeNav]
  const ThemeIcon = THEME_ICONS[theme]
  const bookExcerpts = activeBook ? excerpts.filter((e) => e.book_id === activeBook.id) : []

  return (
    <TooltipProvider>
      <div className="flex h-full w-full flex-col bg-canvas text-ink">
        {/* Top macOS Overlay Titlebar (streamlined; device baseline moved into Settings) */}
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
          </div>

          <div className="flex items-center gap-2">
            <Badge
              tone={activeCloudCount > 0 ? 'amber' : 'neutral'}
              data-testid="cloud-count-badge"
            >
              {STATUS_COPY.activeCloudBadge(activeCloudCount)}
            </Badge>

            <div className="flex items-center gap-1.5 rounded-full border border-hairline bg-surface-elevated px-2.5 py-0.5">
              {offlineLock ? (
                <Lock className="h-3 w-3 text-status-ok" aria-hidden="true" />
              ) : (
                <LockOpen className="h-3 w-3 text-ink-muted" aria-hidden="true" />
              )}
              <span
                className={cn(
                  'whitespace-nowrap text-[11px] font-medium',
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
                  <Tooltip key={item.id} content={item.label} side="right">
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

          <main
            className={cn(
              'flex min-w-0 flex-1 flex-col',
              activeNav === 'reader'
                ? 'overflow-hidden p-0'
                : 'folio-scroll overflow-y-auto px-6 py-8 md:px-8',
            )}
          >
            {ipcNotice && (
              <div
                role="alert"
                className={cn(
                  'flex items-center justify-between rounded-md border border-amber-highlight/40 bg-amber-soft px-3.5 py-2 text-xs text-ink',
                  activeNav === 'reader' ? 'm-3 mb-0' : 'mb-4',
                )}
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
                initialTab={settingsTab}
                typography={typography}
                onOfflineLockChange={handleToggleOfflineLock}
                onOfflineLockSync={setOfflineLock}
                onActiveCloudCountChange={setActiveCloudCount}
                onTypographyChange={handleTypographyChange}
                onSettingsLoaded={(settings) => {
                  syncSettingsSummary(settings)
                  void refreshChatModelConfigured(settings)
                }}
                onLibraryRestored={() => void refreshWorkspaceAfterRestore()}
                setupNeeded={Boolean(
                  setupStatus &&
                    setupStatus.local_ocr &&
                    !setupStatus.runtime.runtime_ready,
                )}
                onOpenSetup={() => setSetupOpen(true)}
              />
            ) : activeNav === 'library' ? (
              <LibraryView
                books={books}
                activeBookId={activeBook?.id ?? null}
                desktopConnected={desktopConnected}
                activePreset={activePreset}
                mineruReachable={mineruReachable}
                setupNeeded={Boolean(
                  setupStatus &&
                    setupStatus.local_ocr &&
                    !setupStatus.runtime.runtime_ready,
                )}
                hasConfiguredCloudKey={hasConfiguredCloudKey}
                onImport={() => void handleImportBook()}
                onImportPath={(p) => void handleImportPath(p)}
                onOpenBook={(book) => {
                  void loadBookContext(book, book.last_page_idx)
                  setActiveNav('reader')
                }}
                onDeleteBook={(id) => void handleDeleteBook(id)}
                onOpenSettings={(tab) => {
                  setSettingsTab(tab ?? 'overview')
                  setActiveNav('settings')
                }}
                onOpenSetup={() => setSetupOpen(true)}
                onDragDropNotice={(msg) => toast.info(msg)}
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
                fileUrl={
                  activeBook
                    ? `folio://localhost/${encodeURIComponent(activeBook.id)}/source.${activeBook.file_format}`
                    : null
                }
                epubHtml={epubHtml}
                effectiveTheme={effectiveTheme}
                translations={translations}
                bilingualEnabled={bilingualEnabled}
                typography={typography}
                companionOpen={companionOpen}
                reparsing={reparsing}
                activeBlockId={activeBlockId}
                searchTrigger={searchTrigger}
                dictState={dictState}
                onChangePage={(p) => void handleChangePage(p)}
                onSelectBlock={(b) => {
                  setActiveBlockId(b.id)
                  if (b.page_idx !== pageIdx) void handleChangePage(b.page_idx)
                }}
                onToggleBilingual={() => {
                  if (!bilingualEnabled && blocks.length === 0) {
                    toast.info('当前文档还没有可翻译的文本。扫描件需要先完成解析。')
                    return
                  }
                  setBilingualEnabled((v) => !v)
                }}
                onTypographyChange={handleTypographyChange}
                onToggleCompanion={() => setCompanionOpen((v) => !v)}
                onReparsePage={(tier) => void handleReparsePage(tier)}
                onRequestTranslateVisible={handleRequestTranslateVisible}
                onAskSelection={(text, block) => {
                  setAttachedSelection(text)
                  if (block) setActiveBlockId(block.id)
                  setCompanionOpen(true)
                }}
                onSaveExcerptSelection={(text, block) => void handleSaveExcerptSelection(text, block)}
                onLookupWord={(w) => void handleLookupWord(w)}
                onCloseDict={() => setDictState((s) => ({ ...s, open: false }))}
                onExplainWordWithCompanion={(word) => {
                  setDictState((s) => ({ ...s, open: false }))
                  setAttachedSelection(word)
                  setCompanionOpen(true)
                  void handleSendCompanion(
                    `解释词语「${word}」在当前学术语境中的含义。`,
                    'default',
                    { selectedText: word },
                  )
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
                    conversations={conversations}
                    activeConversationId={conversationId}
                    modelConfigured={chatModelConfigured}
                    activeModelLabel={chatModelLabel}
                    onClearSelection={() => {
                      setAttachedSelection(null)
                      setAttachedRegionLabel(null)
                      setAttachedRegionImage(null)
                    }}
                    onSend={(q, mode) => handleSendCompanion(q, mode)}
                    onJumpToCitation={handleJumpToCitation}
                    onNewConversation={() => {
                      setConversationId(null)
                      setCompanionMessages([])
                      setCompanionError(null)
                    }}
                    onSelectConversation={(id) => void handleSelectConversation(id)}
                    onDeleteConversation={(id) => void handleDeleteConversation(id)}
                    onOpenSettings={() => {
                      setSettingsTab('providers')
                      setActiveNav('settings')
                    }}
                    onClose={() => setCompanionOpen(false)}
                  />
                }
              />
            ) : (
              <ExcerptsView
                excerpts={excerpts}
                books={books}
                onJumpToExcerpt={handleJumpToExcerpt}
                onSaveNote={handleSaveExcerptNote}
                onDeleteExcerpt={(id) => void handleDeleteExcerpt(id)}
                onExportMarkdown={() => void handleExportExcerpts()}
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
          onToggleSplitPip={() => {
            if (activeNav !== 'reader' && activeBook) setActiveNav('reader')
            handleTypographyChange({
              view_mode: typographyRef.current.view_mode === 'split' ? 'pip' : 'split',
            })
          }}
          onToggleBilingual={() => setBilingualEnabled((v) => !v)}
          onToggleCompanion={() => {
            if (activeNav !== 'reader' && activeBook) setActiveNav('reader')
            setCompanionOpen((v) => !v)
          }}
          onCycleTheme={handleCycleTheme}
          onSetTheme={handleSetTheme}
          onApplyPreset={(preset) => void handleApplyPreset(preset)}
          onToggleFont={() =>
            handleTypographyChange({
              font_family: typographyRef.current.font_family === 'sans' ? 'serif' : 'sans',
            })
          }
          onReparseCurrentPage={() => void handleReparsePage(appSettingsRef.current?.service_hub.default_parse_tier ?? 'high')}
          onSearchDocument={() => {
            if (activeBook) {
              setActiveNav('reader')
              setSearchTrigger((n) => n + 1)
            } else {
              toast.info('请先从书库打开文档')
            }
          }}
        />

        {setupStatus && appSettings && (
          <SetupDialog
            open={setupOpen}
            status={setupStatus}
            settings={appSettings}
            offlineLock={offlineLock}
            onOpenChange={setSetupOpen}
            onStatusChange={(next) => {
              setSetupStatus(next)
              setMineruReachable(next.mineru_reachable)
            }}
            onSettingsChange={(next) => {
              setAppSettings(next)
              appSettingsRef.current = next
            }}
          />
        )}

        <Toaster position="bottom-right" theme={effectiveTheme} richColors closeButton />
      </div>
    </TooltipProvider>
  )
}

export default App

import { BookOpen, Highlighter, Library, PanelLeftClose, PanelLeftOpen, Settings } from 'lucide-react'
import { lazy, Suspense, useCallback, useEffect, useMemo, useRef, useState } from 'react'
import { Toaster, toast } from 'sonner'
import { LanguageSwitcher } from '@/components/LanguageSwitcher'
import { QuickRoutingPopover } from '@/components/QuickRoutingPopover'
import { ThemeSwitcher } from '@/components/ThemeSwitcher'
import { Button } from '@/components/ui/button'
import { StatusBadge } from '@/components/ui/badge'
import { Switch } from '@/components/ui/switch'
import { Tooltip, TooltipProvider } from '@/components/ui/tooltip'
import type { CompanionMessage } from '@/features/companion/CompanionPanel'
import { createCompanionStreamStore, type CompanionStreamStore } from '@/features/companion/streamStore'
import { LibraryView, type ActiveOcrEngine } from '@/features/library/LibraryView'
import type { DictLookupResult } from '@/features/reader/DictPopover'
import type { PdfCrop } from '@/features/reader/OriginalPdfPane'
import { createDefaultAppSettings, FALLBACK_PRESETS, FALLBACK_PROVIDERS, mergeRouteUpdate } from '@/features/settings/defaults'
import { checkRouteReadiness, didRouteSelectionChange } from '@/features/settings/routeReadiness'
import { formatRegionLabel } from '@/lib/bbox'
import { type NavSection, type ServiceHubTab } from '@/lib/copy'
import { I18nProvider, loadStoredLocale, normalizeLocale, useI18n, type Locale } from '@/lib/i18n'
import {
  applyPresetToConfig, bindTauriEvent, cleanLookupPhrase, DEFAULT_TYPOGRAPHY,
  hasLocalMineruOcrRoute, hasLocalOvisOcrRoute, ipc, ipcErrorMessage, isCustomCloudGatewayId,
  isTauriRuntime, listenAppUpdateProgress, listenCompanionStream, listenParseJobUpdated,
  OVIS_OCR3_MODEL_HUB_ID, resolveProvidersWithCustomGateways, runWithErrorToast,
  type AppSettings, type BookRecord, type CapabilityId, type CapabilityRoute, type ChatReadinessStatus,
  type CitationCandidate, type CompanionStreamEvent, type ConversationRecord, type ExcerptRecord,
  type NormalizedRect, type OcrEngineDescriptor, type ParsedBlockRow, type ParseTier, type PdfTocEntry,
  type PresetId, type ProviderProfile, type ReaderTypography, type SaveSettings, type SetupStatus, type SnapshotMeta,
  type TranslateBlockResult, type UpdateCheckResult, type UpdateProgressEvent,
} from '@/lib/ipc'
import { FALLBACK_OCR_ENGINE_DESCRIPTORS, getOcrEngineDescriptor, mergeCustomCloudOcrDescriptors, normalizeTierForEngine } from '@/lib/ocrEngines'
import { applyTheme, loadStoredTheme, subscribeSystemThemeChange, type ThemeMode } from '@/lib/theme'
import { cn } from '@/lib/utils'

const ServiceHub = lazy(() => import('@/features/settings/ServiceHub').then((m) => ({ default: m.ServiceHub })))
const ReaderView = lazy(() => import('@/features/reader/ReaderView').then((m) => ({ default: m.ReaderView })))
const CompanionPanel = lazy(() => import('@/features/companion/CompanionPanel').then((m) => ({ default: m.CompanionPanel })))
const ExcerptsView = lazy(() => import('@/features/excerpts/ExcerptsView').then((m) => ({ default: m.ExcerptsView })))
const CommandPalette = lazy(() => import('@/features/settings/CommandPalette').then((m) => ({ default: m.CommandPalette })))
const SetupDialog = lazy(() => import('@/features/setup/SetupDialog').then((m) => ({ default: m.SetupDialog })))

const NAV_ICONS: Record<NavSection, typeof Library> = { library: Library, reader: BookOpen, excerpts: Highlighter, settings: Settings }
const THEME_CYCLE: ThemeMode[] = ['dark', 'light', 'system']
const SIDEBAR_COLLAPSED_KEY = 'folio-sidebar-collapsed'
const loadSidebarCollapsed = (): boolean => {
  try { return window.localStorage.getItem(SIDEBAR_COLLAPSED_KEY) === 'true' } catch { return false }
}
const NAV_ORDER: ReadonlyArray<NavSection> = ['library', 'reader', 'excerpts', 'settings']
const CLOUD_REQUEST_CANCELLED = '已取消本次请求'
const isRequestCancelled = (message: string) => message === 'FOLIO_CANCELLED' || message === CLOUD_REQUEST_CANCELLED
const isEpubBook = (book: Pick<BookRecord, 'file_format'> | null | undefined) => book?.file_format.toLowerCase() === 'epub'
const isPdfBook = (book: Pick<BookRecord, 'file_format'> | null | undefined) => book?.file_format.toLowerCase() === 'pdf'

function newBookBlocks() {
  return {
    pages: new Map<number, { rows: ParsedBlockRow[]; version: number; native: boolean }>(),
    translating: new Map<string, { key: string; token: symbol }>(),
    version: 0, indexVersion: 0, search: null as Promise<void> | null,
  }
}
type BookBlocks = ReturnType<typeof newBookBlocks>

function blocksByPage(rows: ParsedBlockRow[]) {
  const pages = new Map<number, ParsedBlockRow[]>()
  for (const row of rows) {
    const page = pages.get(row.page_idx)
    if (page) page.push(row)
    else pages.set(row.page_idx, [row])
  }
  return pages
}

const DISABLED_OCR_DESCRIPTOR: OcrEngineDescriptor = {
  provider_id: 'disabled', display_name: '已关闭', supports_parse_tier: false, parse_profiles: [], default_tier: 'standard',
  supports_parse_mode: false, supported_parse_modes: [], supports_image_analysis: false, supports_pdf_dpi: false,
  allowed_dpi_values: [], supports_mineru_window_tuning: false, manages_local_process: false, runtime_summary: 'OCR 解析路由已关闭',
}

function computeTranslationRouteKey(settings: AppSettings | null): string {
  if (!settings) return ''
  const hub = settings.service_hub
  const tr = hub.routes.find((r) => r.capability === 'translation')
  const chat = tr?.target === 'follow_chat' ? hub.routes.find((r) => r.capability === 'chat') : undefined
  const pid = chat?.provider_id ?? tr?.provider_id
  const ov = pid ? hub.provider_overrides?.[pid] : undefined
  const gateway = hub.custom_cloud_gateways?.find((g) => g.id === pid)
  return JSON.stringify([tr, chat, ov?.default_model, ov?.api_protocol, ov?.base_url, gateway?.base_url, gateway?.default_models, hub.latex_shield_enabled, hub.fallback_policy])
}

const setupSyncKey = (s: AppSettings) => `${hasLocalMineruOcrRoute(s.service_hub) ? '1' : '0'}::${s.service_hub.model_dir}::${s.setup?.pack_choice ?? ''}`

export function App() {
  const [locale, setLocale] = useState<Locale>(() => loadStoredLocale())
  return (
    <I18nProvider locale={locale} onLocaleChange={setLocale}>
      <AppShell onLocaleStateSync={setLocale} />
    </I18nProvider>
  )
}

function AppShell({ onLocaleStateSync }: { onLocaleStateSync: (next: Locale) => void }) {
  const { locale, t } = useI18n()
  const a = t.app
  const tRef = useRef(t); tRef.current = t
  const localeRef = useRef(locale); localeRef.current = locale
  const userChangedLocaleRef = useRef(false)
  const desktopConnected = isTauriRuntime()
  const [activeNav, setActiveNav] = useState<NavSection>('library')
  const [sidebarCollapsed, setSidebarCollapsed] = useState<boolean>(loadSidebarCollapsed)
  const [settingsTab, setSettingsTab] = useState<ServiceHubTab>('overview')
  const [settingsProviderId, setSettingsProviderId] = useState('ovis_ocr3')
  const [paletteOpen, setPaletteOpen] = useState(false)
  const [theme, setTheme] = useState<ThemeMode>(() => loadStoredTheme())
  const [effectiveTheme, setEffectiveTheme] = useState<'dark' | 'light'>(() => applyTheme(loadStoredTheme()))
  const [offlineLock, setOfflineLock] = useState(false)
  const [appVersion, setAppVersion] = useState('0.0.0')
  const [updateInfo, setUpdateInfo] = useState<UpdateCheckResult | null>(null)
  const [updateProgress, setUpdateProgress] = useState<UpdateProgressEvent | null>(null)
  const [updateChecking, setUpdateChecking] = useState(false)
  const [updateInstalling, setUpdateInstalling] = useState(false)
  const [updateFailure, setUpdateFailure] = useState<{ stage: 'check' | 'install'; message: string } | null>(null)
  const automaticUpdateRef = useRef(false)
  const [mineruReachable, setMineruReachable] = useState<boolean | null>(null)
  const [ovisOcr3Installed, setOvisOcr3Installed] = useState<boolean | null>(null)
  const [setupStatus, setSetupStatus] = useState<SetupStatus | null>(null)
  const [setupOpen, setSetupOpen] = useState(false)
  const [chatModelConfigured, setChatModelConfigured] = useState<boolean | null>(true)
  const [chatModelLabel, setChatModelLabel] = useState<string | null>(null)
  const [ipcNotice, setIpcNotice] = useState<string | null>(null)

  const [appSettings, setAppSettings] = useState<AppSettings | null>(() => (desktopConnected ? null : createDefaultAppSettings('hybrid_fast')))
  const appSettingsRef = useRef(appSettings)
  const routeCheckTokensRef = useRef<Partial<Record<CapabilityId, number>>>({})
  const settingsQueueRef = useRef<Promise<unknown>>(Promise.resolve())
  const activePreset: PresetId = appSettings?.service_hub?.preset ?? 'hybrid_fast'
  const translationTargetLang = appSettings?.service_hub?.translation_target_lang?.trim() || 'auto'
  const typography = appSettings?.typography ?? DEFAULT_TYPOGRAPHY
  const translationTargetLangRef = useRef(translationTargetLang)
  translationTargetLangRef.current = translationTargetLang
  const typographyRef = useRef(typography)
  typographyRef.current = typography

  const [providers, setProviders] = useState<ProviderProfile[]>(FALLBACK_PROVIDERS)
  const [ocrDescriptors, setOcrDescriptors] = useState<ReadonlyArray<OcrEngineDescriptor>>(FALLBACK_OCR_ENGINE_DESCRIPTORS)
  const [quickRoutingSaving, setQuickRoutingSaving] = useState(false)
  const [rerunningCapabilities, setRerunningCapabilities] = useState<Partial<Record<CapabilityId, boolean>>>({})
  const startupUpdateCheckedRef = useRef(false)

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
  const [bookSearchStatus, setBookSearchStatus] = useState<'pending' | 'ready' | 'failed'>('pending')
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
  const [attachedRegionImage, setAttachedRegionImage] = useState<PdfCrop | null>(null)
  const [excerpts, setExcerpts] = useState<ExcerptRecord[]>([])
  const [dictState, setDictState] = useState<{ open: boolean; query: string; loading: boolean; result: DictLookupResult | null; error: string | null }>(
    { open: false, query: '', loading: false, result: null, error: null },
  )

  // Isolated streaming store: live deltas never trigger `<App>` re-renders.
  const companionStreamStoreRef = useRef<CompanionStreamStore | null>(null)
  if (!companionStreamStoreRef.current) companionStreamStoreRef.current = createCompanionStreamStore()
  const streamStore = companionStreamStoreRef.current
  const activeStreamMsgIdRef = useRef<string | null>(null)
  const streamBufRef = useRef<{ content: string; reasoning: string; raf: number | null }>({ content: '', reasoning: '', raf: null })
  const companionSeqRef = useRef(0)

  const activeNavRef = useRef(activeNav); activeNavRef.current = activeNav
  const activeBookRef = useRef(activeBook); activeBookRef.current = activeBook
  const pageIdxRef = useRef(pageIdx); pageIdxRef.current = pageIdx
  const bookBlocksRef = useRef<BookBlocks>(newBookBlocks())
  const pageSeqRef = useRef(0)
  const setupRefreshSeqRef = useRef(0)
  const modelCatalogSeqRef = useRef(0)
  const chatReadinessSeqRef = useRef(0)
  const setupSyncKeyRef = useRef<string | null>(null)
  const lastCompanionRequestRef = useRef<{
    question: string; thinkingMode: 'default' | 'enabled' | 'disabled'
    selectedText: string | null; imageBase64: string | null; imageMediaType: string | null
  } | null>(null)

  const setAppSettingsState = useCallback((next: AppSettings) => { appSettingsRef.current = next; setAppSettings(next) }, [])
  const applySetupStatus = useCallback((next: SetupStatus) => { setSetupStatus(next); setMineruReachable(next.mineru_reachable) }, [])
  const showError = useCallback((msg: string) => { toast.error(msg) }, [])
  const formatChatRouteLabel = useCallback((settings: AppSettings): string => {
    const chatRoute = settings.service_hub.routes.find((r) => r.capability === 'chat')
    if (!chatRoute?.enabled) return tRef.current.app.chatNotEnabled
    const effectiveModel =
      chatRoute.model_id?.trim() ||
      (chatRoute.provider_id ? settings.service_hub.provider_overrides?.[chatRoute.provider_id]?.default_model?.trim() : null)
    return `${chatRoute.provider_id ?? tRef.current.app.chatUnspecified} · ${effectiveModel || tRef.current.app.chatDefaultModel}`
  }, [])
  const runDesktopAction = useCallback(
    (fn: () => Promise<void>, errMsg: string, previewNotice: string | null = tRef.current.common.previewModeNotice) =>
      runWithErrorToast(fn, errMsg, showError, { requireDesktop: true, onPreview: () => { if (previewNotice) toast.info(previewNotice) } }),
    [showError],
  )
  const runSafe = useCallback((fn: () => Promise<void>, errMsg: string) => runWithErrorToast(fn, errMsg, showError), [showError])

  const clearActiveStream = useCallback(() => {
    activeStreamMsgIdRef.current = null
    if (streamBufRef.current.raf !== null) { cancelAnimationFrame(streamBufRef.current.raf); streamBufRef.current.raf = null }
    streamBufRef.current = { content: '', reasoning: '', raf: null }
    streamStore.reset()
  }, [streamStore])

  useEffect(() => {
    setEffectiveTheme(applyTheme(theme))
    return theme === 'system' ? subscribeSystemThemeChange(() => setEffectiveTheme(applyTheme('system'))) : undefined
  }, [theme])

  // Subscribe to backend `"companion-stream"` deltas -> update external store only (0 `<App>` re-renders).
  useEffect(() => {
    if (!desktopConnected) return
    let unlisten: (() => void) | null = null
    let cancelled = false
    const flush = () => {
      streamBufRef.current.raf = null
      const msgId = activeStreamMsgIdRef.current
      if (!msgId) return
      streamStore.set({ msgId, content: streamBufRef.current.content, reasoning: streamBufRef.current.reasoning })
    }
    bindTauriEvent(
      listenCompanionStream,
      (evt: CompanionStreamEvent) => {
        const msgId = activeStreamMsgIdRef.current
        if (!msgId || evt.request_id !== msgId) return
        if (evt.kind === 'delta' && evt.text) streamBufRef.current.content += evt.text
        else if (evt.kind === 'reasoning_delta' && evt.text) streamBufRef.current.reasoning += evt.text
        else if (evt.kind === 'done') {
          if (streamBufRef.current.raf !== null) { cancelAnimationFrame(streamBufRef.current.raf); flush() }
          return
        } else if (evt.kind === 'error' && evt.text) {
          clearActiveStream()
          setCompanionMessages((prev) => prev.filter((m) => m.id !== msgId))
          setCompanionError(evt.text)
          return
        }
        if (streamBufRef.current.raf === null) streamBufRef.current.raf = requestAnimationFrame(flush)
      },
      () => cancelled,
      (fn) => { unlisten = fn },
    )
    return () => {
      cancelled = true
      if (streamBufRef.current.raf !== null) { cancelAnimationFrame(streamBufRef.current.raf); streamBufRef.current.raf = null }
      if (unlisten) void Promise.resolve(unlisten()).catch(() => {})
    }
  }, [desktopConnected, streamStore, clearActiveStream])

  const syncSettingsSummary = useCallback((settings: AppSettings) => {
    if (!settings?.service_hub) return
    const prevSettings = appSettingsRef.current
    setAppSettingsState(settings)
    setOfflineLock(settings.service_hub.offline_lock)
    const nextLang = settings.service_hub.translation_target_lang?.trim() || 'auto'
    if (nextLang !== translationTargetLangRef.current || computeTranslationRouteKey(prevSettings) !== computeTranslationRouteKey(settings)) setTranslations({})
    translationTargetLangRef.current = nextLang
    if (settings.service_hub.custom_cloud_gateways !== undefined) {
      const gws = settings.service_hub.custom_cloud_gateways
      setProviders((prev) => resolveProvidersWithCustomGateways(prev, gws))
      setOcrDescriptors((prev) => mergeCustomCloudOcrDescriptors(prev, gws))
    }
    const chatRoute = settings.service_hub.routes.find((r) => r.capability === 'chat')
    setChatModelLabel(formatChatRouteLabel(settings))
    const chatPid = chatRoute?.provider_id ?? null
    const overrideDefault = chatPid ? settings.service_hub.provider_overrides?.[chatPid]?.default_model?.trim() : null
    const customCloudModels = isCustomCloudGatewayId(chatPid) ? (settings.service_hub.custom_cloud_gateways?.find((gw) => gw.id === chatPid)?.default_models ?? []) : []
    const needsModel = Boolean((chatPid === 'custom_local' || (isCustomCloudGatewayId(chatPid) && customCloudModels.length === 0)) && !chatRoute?.model_id?.trim() && !overrideDefault)
    setChatModelConfigured(Boolean(chatRoute?.enabled && chatRoute.target !== 'disabled' && chatPid && !needsModel))
  }, [setAppSettingsState, formatChatRouteLabel])

  const applyChatReadiness = useCallback((readiness: ChatReadinessStatus, settings?: AppSettings | null) => {
    setChatModelConfigured(readiness.configured)
    if (readiness.configured && readiness.provider_id && readiness.model_id) setChatModelLabel(`${readiness.provider_id} · ${readiness.model_id}`)
    else if (settings) setChatModelLabel(formatChatRouteLabel(settings))
  }, [formatChatRouteLabel])

  const refreshChatModelConfigured = useCallback(async (settings?: AppSettings) => {
    if (!desktopConnected) return
    const seq = ++chatReadinessSeqRef.current
    const readiness = await ipc.checkChatReadiness().catch(() => null)
    if (seq !== chatReadinessSeqRef.current) return
    if (readiness) applyChatReadiness(readiness, settings)
    else setChatModelConfigured(null)
  }, [desktopConnected, applyChatReadiness])

  const refreshOvisOcr3Installed = useCallback(async () => {
    if (!desktopConnected) return
    const seq = ++modelCatalogSeqRef.current
    const installed = await ipc.listModelCatalog()
      .then((catalog) => catalog.find((item) => item.entry.id === OVIS_OCR3_MODEL_HUB_ID)?.installed ?? null)
      .catch(() => null)
    if (seq === modelCatalogSeqRef.current) setOvisOcr3Installed(installed)
  }, [desktopConnected])

  const refreshSetupStatus = useCallback(async () => {
    if (!desktopConnected) return
    const seq = ++setupRefreshSeqRef.current
    try {
      const next = await ipc.getSetupStatus()
      if (seq === setupRefreshSeqRef.current) applySetupStatus(next)
    } catch { /* non-fatal */ }
  }, [desktopConnected, applySetupStatus])

  const syncSettingsAndRefreshSetup = useCallback((settings: AppSettings) => {
    const nextKey = setupSyncKey(settings)
    const changed = setupSyncKeyRef.current !== null && setupSyncKeyRef.current !== nextKey
    setupSyncKeyRef.current = nextKey
    syncSettingsSummary(settings)
    void refreshChatModelConfigured(settings)
    if (changed) void refreshSetupStatus()
    if (hasLocalOvisOcrRoute(settings.service_hub)) void refreshOvisOcr3Installed()
  }, [syncSettingsSummary, refreshChatModelConfigured, refreshSetupStatus, refreshOvisOcr3Installed])

  const saveSettings = useCallback<SaveSettings>((update, write = ipc.saveSettings) => {
    const saved = settingsQueueRef.current.then(async () => {
      const current = appSettingsRef.current ?? await ipc.getSettings()
      const next = update(current)
      const result = desktopConnected ? await write(next) : next
      if (next.service_hub !== current.service_hub || next.setup !== current.setup || write !== ipc.saveSettings) {
        if (desktopConnected) syncSettingsAndRefreshSetup(result)
        else syncSettingsSummary(result)
      } else setAppSettingsState(result)
      return result
    })
    settingsQueueRef.current = saved.catch(() => {})
    return saved
  }, [desktopConnected, setAppSettingsState, syncSettingsAndRefreshSetup, syncSettingsSummary])

  const handleInstallUpdate = useCallback(async (tag?: string, automatic = false) => {
    if (!desktopConnected || updateInstalling) return
    automaticUpdateRef.current = automatic
    setUpdateInstalling(true); setUpdateFailure(null); setUpdateProgress(null)
    if (automatic) toast.info(tRef.current.app.autoUpdateToast(tag ?? ''), { id: 'app-update-progress' })
    try { await ipc.installAppUpdate(tag) }
    catch (err: unknown) {
      const msg = ipcErrorMessage(err, tRef.current.app.installUpdateError)
      setUpdateProgress(null); setUpdateFailure({ stage: 'install', message: msg })
      if (automatic) toast.error(msg, { id: 'app-update-progress' })
    } finally { setUpdateInstalling(false) }
  }, [desktopConnected, updateInstalling])

  const handleCheckUpdate = useCallback(async (automatic = false) => {
    if (!desktopConnected) { if (!automatic) toast.info(tRef.current.common.previewModeNotice); return }
    if (updateChecking) return
    setUpdateChecking(true); setUpdateFailure(null); setUpdateProgress(null)
    try {
      const res = await ipc.checkAppUpdate()
      setUpdateInfo(res)
      if (res.has_update && automatic && appSettingsRef.current?.updates?.auto_update === true) {
        void handleInstallUpdate(res.latest_tag, true)
      }
    } catch (err: unknown) {
      if (!automatic) setUpdateFailure({ stage: 'check', message: ipcErrorMessage(err, tRef.current.app.checkUpdateError) })
    } finally { setUpdateChecking(false) }
  }, [desktopConnected, updateChecking, handleInstallUpdate])
  const handleCheckUpdateRef = useRef(handleCheckUpdate); handleCheckUpdateRef.current = handleCheckUpdate

  const openSettings = useCallback((tab: ServiceHubTab = 'overview', providerId?: string) => {
    setSettingsTab(tab); if (providerId) setSettingsProviderId(providerId); setActiveNav('settings')
  }, [])

  const resetCompanionConversation = useCallback(() => {
    companionSeqRef.current += 1
    clearActiveStream()
    setCompanionLoading(false)
    setConversationId(null)
    setCompanionMessages([])
    setCompanionError(null)
    lastCompanionRequestRef.current = null
  }, [clearActiveStream])

  const clearAttachments = useCallback(() => {
    setAttachedSelection(null); setAttachedRegionLabel(null); setAttachedRegionImage(null)
  }, [])

  const resetBookContext = useCallback((book: BookRecord | null, page = 0) => {
    bookBlocksRef.current = newBookBlocks()
    pageSeqRef.current += 1
    activeBookRef.current = book; pageIdxRef.current = page
    setActiveBook(book); setPageIdx(page); setActiveBlockId(null); setReparsing(false)
    setBlocks([]); setToc([]); setSnapshots([]); setEpubHtml(undefined); setConversations([])
    setTranslations({}); setSearchTrigger(0); setBookSearchStatus('pending')
    setDictState({ open: false, query: '', loading: false, result: null, error: null })
    clearAttachments(); resetCompanionConversation()
  }, [clearAttachments, resetCompanionConversation])

  const handleOpenReleasePage = useCallback((url: string) => runDesktopAction(() => ipc.openReleasePage(url), tRef.current.app.openReleaseError), [runDesktopAction])

  useEffect(() => {
    if (!desktopConnected) return
    let cancelled = false, unlisten: (() => void) | null = null
    bindTauriEvent(
      listenAppUpdateProgress,
      (evt) => {
        setUpdateProgress(evt)
        if (evt.stage === 'failed' || evt.stage === 'completed') setUpdateInstalling(false)
        if (evt.stage === 'failed' && evt.message) {
          setUpdateFailure({ stage: 'install', message: evt.message })
          if (automaticUpdateRef.current) toast.error(evt.message, { id: 'app-update-progress' })
        } else if (automaticUpdateRef.current && evt.message) {
          if (evt.stage === 'restarting') toast.info(evt.message, { id: 'app-update-progress' })
          else if (evt.stage === 'completed') toast.success(evt.message, { id: 'app-update-progress' })
        }
      },
      () => cancelled,
      (fn) => { unlisten = fn },
    )
    return () => { cancelled = true; if (unlisten) void Promise.resolve(unlisten()).catch(() => {}) }
  }, [desktopConnected])

  // Concurrent single-wave startup hydration
  useEffect(() => {
    if (!desktopConnected) return
    let cancelled = false
    const booksP = ipc.listBooks(), excerptsP = ipc.listExcerpts(), nativePdfP = ipc.getNativePdfAvailable()
    const infoP = ipc.getAppInfo(), settingsP = ipc.getSettings()
    const readinessSeq = ++chatReadinessSeqRef.current
    const readinessP = ipc.checkChatReadiness().catch(() => null), setupP = ipc.getSetupStatus()

    void ipc.listOcrEngineDescriptors()
      .then((list) => { if (!cancelled && list.length > 0) setOcrDescriptors(mergeCustomCloudOcrDescriptors(list, appSettingsRef.current?.service_hub.custom_cloud_gateways)) })
      .catch(() => {})

    const settingsResolved = Promise.allSettled([booksP, excerptsP, nativePdfP, infoP, settingsP]).then(([bRes, eRes, pdfRes, iRes, sRes]) => {
      if (cancelled) return null
      let notice: string | null = null
      if (bRes.status === 'fulfilled') setBooks(bRes.value)
      else notice = ipcErrorMessage(bRes.reason, tRef.current.app.readLibraryError)
      if (eRes.status === 'fulfilled') setExcerpts(eRes.value)
      setNativePdfAvailable(pdfRes.status === 'fulfilled' ? pdfRes.value : false)
      if (iRes.status === 'fulfilled') { setOfflineLock(iRes.value.offline_lock); setAppVersion(iRes.value.version) }
      else notice = ipcErrorMessage(iRes.reason, tRef.current.app.readAppInfoError)
      let settings: AppSettings | null = null
      if (sRes.status === 'fulfilled') {
        settings = appSettingsRef.current ?? sRes.value
        setupSyncKeyRef.current = setupSyncKey(settings)
        syncSettingsSummary(settings)
        setTheme(settings.theme)
        if (settings.locale && !userChangedLocaleRef.current) onLocaleStateSync(normalizeLocale(settings.locale))
        if (hasLocalOvisOcrRoute(settings.service_hub)) void refreshOvisOcr3Installed()
        if (!startupUpdateCheckedRef.current && !settings.service_hub.offline_lock && settings.updates?.auto_check !== false) {
          startupUpdateCheckedRef.current = true
          void handleCheckUpdateRef.current(true)
        }
      } else notice = ipcErrorMessage(sRes.reason, tRef.current.app.readSettingsError)
      if (notice) setIpcNotice(notice)
      return settings
    })

    void Promise.all([readinessP, settingsResolved]).then(([readiness, settings]) => {
      if (cancelled || !settings || readinessSeq !== chatReadinessSeqRef.current) return
      if (readiness) applyChatReadiness(readiness, settings)
      else setChatModelConfigured(null)
    })

    void setupP
      .then(async (status) => {
        if (cancelled) return
        applySetupStatus(status)
        const s = await settingsResolved
        if (cancelled) return
        if (status.show_setup && !(s ? hasLocalOvisOcrRoute(s.service_hub) : false)) setSetupOpen(true)
        if (status.runtime.runtime_ready && s && !s.setup?.completed) {
          try {
            await saveSettings((current) => current.setup?.completed ? current : { ...current, setup: { completed: true, deferred: false, auto_start_mineru: true, mineru_choice: 'local', pack_choice: current.setup?.pack_choice ?? 'recommended' } })
          } catch { /* non-fatal */ }
        }
      })
      .catch(() => { if (!cancelled) setMineruReachable(null) })
    return () => { cancelled = true }
  }, [desktopConnected, syncSettingsSummary, applyChatReadiness, applySetupStatus, refreshOvisOcr3Installed, saveSettings, onLocaleStateSync])

  useEffect(() => {
    if (!desktopConnected) return
    let cancelled = false
    let checking = false
    const needsHealth = () => activeNavRef.current === 'library' && !document.hidden && appSettingsRef.current && hasLocalMineruOcrRoute(appSettingsRef.current.service_hub)
    const timer = window.setInterval(async () => {
      if (checking || !needsHealth()) return
      checking = true
      const health = await ipc.checkMineruHealth().catch(() => null)
      checking = false
      if (!cancelled && needsHealth()) setMineruReachable(health?.reachable ?? null)
    }, 15_000)
    return () => { cancelled = true; window.clearInterval(timer) }
  }, [desktopConnected])

  const publishBookBlocks = useCallback((owner: BookBlocks, version: number, updates: Map<number, ParsedBlockRow[]>, native = false, entireIndex = false) => {
    if (owner !== bookBlocksRef.current || (!native && version < owner.indexVersion)) return
    const { pages } = owner
    if (entireIndex) {
      owner.indexVersion = version
      for (const [page, existing] of pages) if (!existing.native && !updates.has(page)) updates.set(page, [])
    }
    let changed = false
    for (const [page, rows] of updates) {
      const previous = pages.get(page)
      if (previous && (previous.version > version || (native && !previous.native))) continue
      pages.set(page, { rows, version, native })
      changed ||= rows.length > 0 || Boolean(previous?.rows.length)
    }
    if (changed) setBlocks([...pages.keys()].sort((a, b) => a - b).flatMap((page) => pages.get(page)!.rows))
  }, [])

  const readBookIndex = useCallback(async (bookId: string, owner: BookBlocks) => {
    const version = ++owner.version
    const rows = await ipc.getBookBlocks(bookId, null)
    publishBookBlocks(owner, version, blocksByPage(rows), false, true)
  }, [publishBookBlocks])

  const readPageBlocks = useCallback(async (book: BookRecord, page: number, owner: BookBlocks) => {
    if (owner.pages.has(page)) return
    const version = ++owner.version
    const indexed = owner.indexVersion ? [] : await ipc.getBookBlocks(book.id, page)
    if (owner !== bookBlocksRef.current) return
    const useNative = indexed.length === 0 && isPdfBook(book)
    const rows = useNative ? await ipc.getBookNativeBlocks(book.id, page) : indexed
    publishBookBlocks(owner, version, new Map([[page, rows]]), useNative)
  }, [publishBookBlocks])

  const prepareBookSearch = useCallback(() => {
    const book = activeBookRef.current, owner = bookBlocksRef.current
    if (!desktopConnected || !book || owner.search) return
    setBookSearchStatus('pending')
    owner.search = (async () => {
      if (!owner.indexVersion) await readBookIndex(book.id, owner)
      if (owner !== bookBlocksRef.current || !isPdfBook(book) || !nativePdfAvailable) return
      const missing = Array.from({ length: book.page_count }, (_, page) => page).filter((page) => !owner.pages.has(page))
      const version = ++owner.version
      if (!book.page_count || (missing.length > 1 && ![...owner.pages.values()].some((p) => !p.native))) {
        publishBookBlocks(owner, version, blocksByPage(await ipc.getBookNativeBlocks(book.id)), true)
        return
      }
      const pages = new Map<number, ParsedBlockRow[]>()
      let failed: PromiseRejectedResult | undefined
      // PDFKit reads are already serial at the native boundary. Keep IPC fan-out bounded.
      for (let start = 0; start < missing.length && owner === bookBlocksRef.current; start += 6) {
        const chunk = missing.slice(start, start + 6)
        const results = await Promise.allSettled(chunk.map((page) => ipc.getBookNativeBlocks(book.id, page)))
        results.forEach((result, i) => {
          if (result.status === 'fulfilled') pages.set(chunk[i], result.value)
          else failed ??= result
        })
      }
      publishBookBlocks(owner, version, pages, true)
      if (failed) throw failed.reason
    })().then(() => {
      if (owner === bookBlocksRef.current) setBookSearchStatus('ready')
    }, (err: unknown) => {
      owner.search = null
      if (owner === bookBlocksRef.current) {
        setBookSearchStatus('failed')
        toast.error(ipcErrorMessage(err, tRef.current.app.readSearchError))
      }
    })
  }, [desktopConnected, nativePdfAvailable, publishBookBlocks, readBookIndex])

  useEffect(() => {
    if (!desktopConnected) return
    let unlisten: (() => void) | null = null, cancelled = false
    let bookRefreshTimer: ReturnType<typeof setTimeout> | null = null
    let offscreenTimer: ReturnType<typeof setTimeout> | null = null
    let offscreenOwner: BookBlocks | null = null
    const pendingOffscreenPages = new Set<number>()

    const fetchAndMergePages = (id: string, owner: BookBlocks, pages: number[]) => {
      const version = ++owner.version
      void Promise.allSettled(pages.map((page) => ipc.getBookBlocks(id, page))).then((results) => {
        if (cancelled) return
        const updates = new Map<number, ParsedBlockRow[]>()
        results.forEach((result, i) => { if (result.status === 'fulfilled') updates.set(pages[i], result.value) })
        publishBookBlocks(owner, version, updates)
      })
    }

    const scheduleBookListRefresh = () => {
      if (bookRefreshTimer) clearTimeout(bookRefreshTimer)
      bookRefreshTimer = setTimeout(() => {
        bookRefreshTimer = null
        if (cancelled) return
        void ipc.listBooks().then((loadedBooks) => {
          if (cancelled) return
          setBooks(loadedBooks)
          const updated = activeBookRef.current ? loadedBooks.find((b) => b.id === activeBookRef.current?.id) : undefined
          if (updated) setActiveBook(updated)
        }).catch(() => {})
      }, 300)
    }

    const scheduleOffscreenSync = (id: string, owner: BookBlocks, page: number) => {
      if (offscreenOwner !== owner) {
        if (offscreenTimer) clearTimeout(offscreenTimer)
        offscreenTimer = null; offscreenOwner = owner; pendingOffscreenPages.clear()
      }
      pendingOffscreenPages.add(page)
      if (offscreenTimer) return
      offscreenTimer = setTimeout(() => {
        offscreenTimer = null
        const pages = [...pendingOffscreenPages]; pendingOffscreenPages.clear()
        if (!cancelled && owner === bookBlocksRef.current) fetchAndMergePages(id, owner, pages)
      }, 300)
    }

    bindTauriEvent(
      listenParseJobUpdated,
      (evt) => {
        const isActiveBook = activeBookRef.current?.id === evt.book_id
        if (evt.status !== 'completed') {
          if (isActiveBook && evt.status === 'failed' && evt.error) toast.error(evt.error, { id: `parse-${evt.book_id}` })
          return
        }
        scheduleBookListRefresh()
        if (!isActiveBook) return
        const owner = bookBlocksRef.current
        if (evt.page_idx == null) {
          void readBookIndex(evt.book_id, owner).catch(() => {})
          return
        }
        if (Math.abs(evt.page_idx - pageIdxRef.current) <= 1) fetchAndMergePages(evt.book_id, owner, [evt.page_idx])
        else scheduleOffscreenSync(evt.book_id, owner, evt.page_idx)
      },
      () => cancelled,
      (fn) => { unlisten = fn },
    )
    return () => {
      cancelled = true
      if (bookRefreshTimer) clearTimeout(bookRefreshTimer)
      if (offscreenTimer) clearTimeout(offscreenTimer)
      pendingOffscreenPages.clear()
      if (unlisten) void Promise.resolve(unlisten()).catch(() => {})
    }
  }, [desktopConnected, publishBookBlocks, readBookIndex])

  const refreshWorkspaceAfterRestore = useCallback(
    () => runDesktopAction(async () => {
      const [loadedBooks, loadedExcerpts, settings] = await Promise.all([ipc.listBooks(), ipc.listExcerpts(), ipc.getSettings()])
      setBooks(loadedBooks); setExcerpts(loadedExcerpts); syncSettingsSummary(settings)
      resetBookContext(null); setActiveNav('library')
    }, tRef.current.app.refreshAfterRestoreError, null),
    [runDesktopAction, syncSettingsSummary, resetBookContext],
  )

  const loadPageContext = useCallback(async (book: BookRecord, page: number) => {
    const owner = bookBlocksRef.current, seq = pageSeqRef.current
    const isCurrentPage = () => owner === bookBlocksRef.current && seq === pageSeqRef.current
    await Promise.allSettled([
      readPageBlocks(book, page, owner).catch((err: unknown) => {
        if (isCurrentPage()) toast.error(ipcErrorMessage(err, tRef.current.app.readBlocksError))
      }),
      ipc.listPageSnapshots(book.id, page).then((rows) => { if (isCurrentPage()) setSnapshots(rows) }),
      ...(isEpubBook(book) ? [ipc.getEpubChapter(book.id, page).then((chapter) => {
        if (!isCurrentPage()) return
        setEpubHtml(chapter.html)
        setActiveBook((prev) => prev && prev.page_count !== chapter.page_count ? { ...prev, page_count: chapter.page_count } : prev)
      }).catch((err: unknown) => { if (isCurrentPage()) toast.error(ipcErrorMessage(err, tRef.current.app.readEpubError)) })] : []),
    ])
  }, [readPageBlocks])

  const loadBookContext = useCallback(async (book: BookRecord, targetPage: number, blockId: string | null = null) => {
    resetBookContext(book, targetPage); setActiveBlockId(blockId)
    const isEpub = isEpubBook(book), isPdf = isPdfBook(book)
    if (isEpub) setBilingualEnabled(false)
    if (!desktopConnected) return
    const owner = bookBlocksRef.current
    void ipc.updateViewportPriority(book.id, [targetPage]).catch(() => {})
    if (isPdf || isEpub) void ipc.getBookToc(book.id).then((rows) => { if (owner === bookBlocksRef.current) setToc(rows) }).catch(() => {})
    void ipc.listConversations(book.id).then((rows) => { if (owner === bookBlocksRef.current) setConversations(rows) }).catch(() => {})
    if (!book.page_count && !isEpub) void readBookIndex(book.id, owner).catch(() => {})
    await loadPageContext(book, targetPage)
  }, [desktopConnected, resetBookContext, loadPageContext, readBookIndex])

  const handleTypographyChange = useCallback((patch: Partial<ReaderTypography>) => {
    void saveSettings((current) => ({ ...current, typography: { ...current.typography, ...patch } }))
      .catch((err: unknown) => toast.error(ipcErrorMessage(err, tRef.current.app.saveTypographyError)))
  }, [saveSettings])

  const handleSetTheme = useCallback((nextTheme: ThemeMode) => {
    setTheme(nextTheme); void saveSettings((current) => ({ ...current, theme: nextTheme })).catch(() => {})
  }, [saveSettings])
  const handleSetLocale = useCallback((nextLocale: Locale) => {
    const normalized = normalizeLocale(nextLocale)
    userChangedLocaleRef.current = true
    onLocaleStateSync(normalized)
    if (!desktopConnected) return
    void saveSettings((current) => ({ ...current, locale: normalized }))
      .catch((err: unknown) => toast.error(ipcErrorMessage(err, tRef.current.app.saveLocaleError)))
  }, [desktopConnected, onLocaleStateSync, saveSettings])
  const handleCycleTheme = useCallback(() => handleSetTheme(THEME_CYCLE[(THEME_CYCLE.indexOf(theme) + 1) % THEME_CYCLE.length]), [theme, handleSetTheme])
  const openBookInReader = useCallback((book: BookRecord) => { void loadBookContext(book, book.last_page_idx); setActiveNav('reader') }, [loadBookContext])

  const handleImportPath = useCallback((filePath: string) => runDesktopAction(async () => {
    const created = await ipc.importBook(filePath)
    setBooks((prev) => [created, ...prev.filter((b) => b.id !== created.id)])
    setActiveNav('reader'); await loadBookContext(created, 0)
  }, tRef.current.app.importError), [runDesktopAction, loadBookContext])

  const handleImportBook = useCallback(() => runDesktopAction(async () => {
    const { open: openDialog } = await import('@tauri-apps/plugin-dialog')
    const selected = await openDialog({ multiple: false, filters: [{ name: tRef.current.systemTools.dialogFilters.docs, extensions: ['pdf', 'epub', 'png', 'jpg', 'jpeg', 'webp'] }] })
    if (selected && !Array.isArray(selected)) await handleImportPath(selected)
  }, tRef.current.app.importError, tRef.current.app.importPreview), [runDesktopAction, handleImportPath])

  const handleToggleSplitPip = useCallback(() => {
    const current = activeBookRef.current
    if (isEpubBook(current)) { toast.info(tRef.current.app.epubNoSplitPip); return }
    if (activeNavRef.current !== 'reader') { if (!current) return; setActiveNav('reader') }
    handleTypographyChange({ view_mode: typographyRef.current.view_mode === 'split' ? 'pip' : 'split' })
  }, [handleTypographyChange])

  const handleToggleBilingual = useCallback(() => {
    if (isEpubBook(activeBookRef.current)) { toast.info(tRef.current.app.epubNoBilingual); return }
    if (!bilingualEnabled && blocks.length === 0) { toast.info(tRef.current.app.noTranslatableText); return }
    setBilingualEnabled((v) => !v)
  }, [bilingualEnabled, blocks.length])

  useEffect(() => {
    const shortcuts: Record<string, () => void> = {
      k: () => setPaletteOpen((v) => !v), o: () => void handleImportBook(), ',': () => setActiveNav('settings'),
      '\\': () => handleToggleSplitPip(), l: () => { if (activeNavRef.current !== 'reader') setActiveNav('reader'); setCompanionOpen((v) => !v) },
    }
    const onKeyDown = (e: KeyboardEvent) => {
      if (!(e.metaKey || e.ctrlKey)) return
      const key = e.key.toLowerCase(), action = shortcuts[key]
      if (!action || ((key === '\\' || key === 'l') && activeNavRef.current !== 'reader' && !activeBookRef.current)) return
      e.preventDefault(); action()
    }
    window.addEventListener('keydown', onKeyDown)
    return () => window.removeEventListener('keydown', onKeyDown)
  }, [handleImportBook, handleToggleSplitPip])

  async function handleToggleOfflineLock(checked: boolean) {
    try {
      await saveSettings((current) => ({ ...current, service_hub: { ...current.service_hub, offline_lock: checked } }),
        async (next) => ({ ...next, service_hub: { ...next.service_hub, offline_lock: await ipc.setOfflineLock(checked) } }))
    } catch (err: unknown) { toast.error(ipcErrorMessage(err, a.updateOfflineLockError)) }
  }

  async function handleApplyPreset(presetId: PresetId) {
    if (presetId === 'custom') return
    if (!desktopConnected) {
      const current = appSettingsRef.current ?? createDefaultAppSettings(activePreset)
      syncSettingsSummary({ ...current, service_hub: applyPresetToConfig(current.service_hub, FALLBACK_PRESETS[presetId], presetId) })
      toast.success(a.presetSwitchedPreview); return
    }
    await runSafe(async () => {
      const bundle = await ipc.getPresets()
      await saveSettings((current) => ({ ...current, service_hub: applyPresetToConfig(current.service_hub, bundle[presetId], presetId) }))
      toast.success(a.presetSwitched)
    }, a.switchPresetError)
  }

  const handleDeleteBook = (bookId: string) => runSafe(async () => {
    if (desktopConnected) await ipc.deleteBook(bookId)
    setBooks((prev) => prev.filter((b) => b.id !== bookId))
    setExcerpts((prev) => prev.filter((e) => e.book_id !== bookId))
    if (activeBookRef.current?.id === bookId) resetBookContext(null)
  }, a.deleteBookError)

  async function handleChangePage(nextPage: number) {
    const targetBook = activeBookRef.current
    if (!targetBook || pageIdxRef.current === nextPage) return
    pageSeqRef.current += 1
    pageIdxRef.current = nextPage; setPageIdx(nextPage)
    setSnapshots([]); setEpubHtml(undefined); setActiveBlockId(null); clearAttachments()
    if (!desktopConnected) return
    const targetBookId = targetBook.id
    void ipc.updateBookProgress(targetBookId, nextPage).catch(() => {})
    setBooks((prev) => prev.map((b) => (b.id === targetBookId ? { ...b, last_page_idx: nextPage, updated_at: Date.now() } : b)))
    setActiveBook((prev) => (prev && prev.id === targetBookId ? { ...prev, last_page_idx: nextPage } : prev))
    void ipc.updateViewportPriority(targetBookId, [nextPage]).catch(() => {})
    await loadPageContext(targetBook, nextPage)
  }

  const handleQuickRoutingOpenChange = useCallback((isOpen: boolean) => {
    if (!isOpen || !desktopConnected) return
    void ipc.listProviders()
      .then((list) => { if (list.length > 0) setProviders(resolveProvidersWithCustomGateways(list, appSettingsRef.current?.service_hub.custom_cloud_gateways)) })
      .catch(() => {})
  }, [desktopConnected])

  const handleQuickRouteUpdate = useCallback(async (capability: CapabilityId, nextRoute: CapabilityRoute): Promise<boolean> => {
    const prevRoute = appSettingsRef.current?.service_hub.routes.find((r) => r.capability === capability)
    if (desktopConnected) setQuickRoutingSaving(true)
    try {
      await saveSettings((current) => ({ ...current, service_hub: mergeRouteUpdate(current.service_hub, capability, nextRoute, ocrDescriptors) }))
      const mergedRoute = appSettingsRef.current?.service_hub.routes.find((r) => r.capability === capability) ?? nextRoute
      if (desktopConnected && didRouteSelectionChange(prevRoute, mergedRoute)) {
        const token = (routeCheckTokensRef.current[capability] ?? 0) + 1
        routeCheckTokensRef.current[capability] = token
        void checkRouteReadiness({
          route: mergedRoute,
          providers,
          providerOverrides: appSettingsRef.current?.service_hub.provider_overrides,
          offlineLock: Boolean(appSettingsRef.current?.service_hub.offline_lock),
          locale,
          isCurrent: () => routeCheckTokensRef.current[capability] === token,
          onConfigureProvider: (pid) => openSettings('providers', pid),
        })
      }
      return true
    } catch (err: unknown) { toast.error(ipcErrorMessage(err, tRef.current.app.updateRouteError)); return false }
    finally { if (desktopConnected) setQuickRoutingSaving(false) }
  }, [desktopConnected, ocrDescriptors, saveSettings, providers, locale, openSettings])

  const handleFetchCompanionModels = useCallback(async (providerId: string): Promise<string[]> => {
    const profile = providers.find((p) => p.id === providerId)
    if (!desktopConnected) return profile?.default_models ?? []
    const ov = appSettingsRef.current?.service_hub.provider_overrides?.[providerId]
    const options = providerId === 'custom_local' || isCustomCloudGatewayId(providerId)
      ? { apiProtocol: ov?.api_protocol ?? 'chat_completions', customHeaders: ov?.custom_headers ?? null, extraBody: ov?.extra_body ?? null }
      : undefined
    return options
      ? ipc.testProviderConnection(providerId, ov?.base_url, options)
      : ipc.testProviderConnection(providerId, ov?.base_url)
  }, [desktopConnected, providers])

  const handleSwitchCompanionModel = useCallback(async (providerId: string, modelId: string): Promise<boolean> => {
    const profile = providers.find((p) => p.id === providerId)
    const target: 'local' | 'cloud' = profile?.kind === 'cloud' ? 'cloud' : 'local'
    return handleQuickRouteUpdate('chat', {
      capability: 'chat',
      enabled: true,
      target,
      provider_id: providerId,
      model_id: modelId.trim() || null,
      fallback_policy: appSettingsRef.current?.service_hub.fallback_policy ?? 'never_escalate_to_cloud',
    })
  }, [providers, handleQuickRouteUpdate])

  const handleTranslationTargetLangChange = useCallback(async (nextLang: string) => {
    const normalized = nextLang.trim() || 'auto'
    await runSafe(async () => { await saveSettings((current) => ({ ...current, service_hub: { ...current.service_hub, translation_target_lang: normalized } })) }, tRef.current.app.saveTargetLangError)
  }, [saveSettings, runSafe])

  const handleRequestTranslateVisible = useCallback(async (visibleBlocks: ParsedBlockRow[], force = false): Promise<boolean> => {
    const targetBook = activeBookRef.current, owner = bookBlocksRef.current
    if (!desktopConnected || !targetBook || visibleBlocks.length === 0) return false
    const targetLang = translationTargetLangRef.current, routeKey = computeTranslationRouteKey(appSettingsRef.current)
    const keyOf = (b: ParsedBlockRow) => JSON.stringify([targetLang, routeKey, b.text])
    const pending = visibleBlocks.filter((b) => b.book_id === targetBook.id && (force || owner.translating.get(b.id)?.key !== keyOf(b)))
    if (!pending.length) return true
    const token = Symbol()
    for (const b of pending) owner.translating.set(b.id, { key: keyOf(b), token })
    try {
      const input = pending.map((b) => ({ block_id: b.id, page_idx: b.page_idx, text: b.text }))
      const res = force ? await ipc.translateBlocks(targetBook.id, input, 'auto', targetLang, null, true)
        : await ipc.translateBlocks(targetBook.id, input, 'auto', targetLang)
      if (owner !== bookBlocksRef.current || translationTargetLangRef.current !== targetLang || computeTranslationRouteKey(appSettingsRef.current) !== routeKey) return false
      const expected = new Map(pending.map((b) => [b.id, b]))
      const current = res.filter((item) => {
        const b = expected.get(item.block_id)
        return b && owner.translating.get(b.id)?.token === token && owner.pages.get(b.page_idx)?.rows.some((row) => row.id === b.id && row.text === item.source_text)
      })
      if (current.length) setTranslations((prev) => { const next = { ...prev }; for (const item of current) next[item.block_id] = item; return next })
      return current.length > 0
    } catch (err: unknown) {
      const message = ipcErrorMessage(err, tRef.current.app.translateError)
      // Keep canceled visible blocks marked as requested to avoid prompting again immediately.
      if (isRequestCancelled(message)) return !force
      if (owner === bookBlocksRef.current) toast.error(message)
      return false
    } finally {
      for (const b of pending) if (owner.translating.get(b.id)?.token === token) owner.translating.delete(b.id)
    }
  }, [desktopConnected])

  async function handleSendCompanion(
    question: string, thinkingMode: 'default' | 'enabled' | 'disabled',
    opts?: { selectedText?: string | null; imageBase64?: string | null; imageMediaType?: string | null },
  ) {
    setCompanionError(null)
    const effectiveSelection = opts && 'selectedText' in opts ? opts.selectedText ?? null : attachedSelection
    const effectiveRegionLabel = opts && 'imageBase64' in opts ? null : attachedRegionLabel
    const effectiveImageBase64 = opts && 'imageBase64' in opts ? opts.imageBase64 ?? null : attachedRegionImage?.base64 ?? null
    const effectiveImageMediaType = opts && 'imageMediaType' in opts ? opts.imageMediaType ?? null : attachedRegionImage?.mediaType ?? null
    lastCompanionRequestRef.current = { question, thinkingMode, selectedText: effectiveSelection, imageBase64: effectiveImageBase64, imageMediaType: effectiveImageMediaType }
    const userMsg: CompanionMessage = {
      id: `u_${Date.now()}`, role: 'user', content: question,
      selected_text: effectiveSelection, region_label: effectiveRegionLabel,
    }
    if (!desktopConnected) {
      setCompanionMessages((prev) => [...prev, userMsg])
      setCompanionError(t.companion.previewError)
      return
    }
    const reqSeq = ++companionSeqRef.current
    const reqBookId = activeBookRef.current?.id ?? null
    const streamMsgId = 's_' + Date.now() + '_' + reqSeq
    const requestPage = pageSeqRef.current
    clearActiveStream()
    activeStreamMsgIdRef.current = streamMsgId
    setCompanionMessages((prev) => [...prev, userMsg, { id: streamMsgId, role: 'assistant', content: '', streaming: true }])
    setCompanionLoading(true)
    try {
      const reply = await ipc.askCompanion({
        book_id: reqBookId, conversation_id: conversationId, request_id: streamMsgId, question,
        selected_text: effectiveSelection, image_base64: effectiveImageBase64,
        image_media_type: effectiveImageMediaType, thinking_mode: thinkingMode,
      })
      if (reqSeq !== companionSeqRef.current) return
      clearActiveStream()
      setConversationId(reply.conversation_id)
      if (requestPage === pageSeqRef.current) clearAttachments()
      setCompanionMessages((prev) =>
        prev.map((m) =>
          m.id === streamMsgId
            ? { id: reply.message_id, role: 'assistant', content: reply.content, reasoning_content: reply.reasoning_content, citations: reply.citations, invalid_refs: reply.invalid_refs, model: reply.model, streaming: false }
            : m,
        ),
      )
      if (reqBookId) {
        void ipc.listConversations(reqBookId).then((list) => { if (reqSeq === companionSeqRef.current) setConversations(list) }).catch(() => {})
      }
    } catch (err: unknown) {
      if (reqSeq !== companionSeqRef.current) return
      clearActiveStream()
      setCompanionMessages((prev) => prev.filter((m) => m.id !== streamMsgId))
      const message = ipcErrorMessage(err, a.companionError)
      if (!isRequestCancelled(message)) setCompanionError(message)
    } finally {
      if (reqSeq === companionSeqRef.current) setCompanionLoading(false)
    }
  }

  const handleSelectConversation = async (convId: string) => {
    const reqSeq = ++companionSeqRef.current
    clearActiveStream(); setCompanionMessages([]); setCompanionLoading(desktopConnected); setConversationId(convId); setCompanionError(null)
    if (!desktopConnected) return
    try {
      const rows = await ipc.listMessages(convId)
      if (reqSeq !== companionSeqRef.current) return
      setCompanionMessages(rows.map((r) => {
        let citations: CitationCandidate[] = []
        try { citations = JSON.parse(r.citations_json) as CitationCandidate[] } catch { citations = [] }
        return { id: r.id, role: r.role === 'user' ? 'user' : 'assistant', content: r.content, selected_text: r.selected_text, reasoning_content: r.reasoning_content, citations }
      }))
    } catch (err: unknown) {
      if (reqSeq === companionSeqRef.current) setCompanionError(ipcErrorMessage(err, a.loadHistoryError))
    } finally { if (reqSeq === companionSeqRef.current) setCompanionLoading(false) }
  }

  const handleDeleteConversation = (convId: string) => runDesktopAction(async () => {
    await ipc.deleteConversation(convId)
    setConversations((prev) => prev.filter((c) => c.id !== convId))
    if (conversationId === convId) resetCompanionConversation()
  }, a.deleteConversationError, null)

  const handleSaveExcerptSelection = (text: string, block: ParsedBlockRow) => {
    if (!activeBook || block.book_id !== activeBookRef.current?.id || block.page_idx !== pageIdxRef.current) return
    const now = Date.now()
    const draft: ExcerptRecord = { id: desktopConnected ? '' : `exc_${now}`, book_id: activeBook.id, page_idx: block.page_idx, block_id: block.id, bbox_json: block.bbox_json, quote_text: text, note_text: '', color: 'amber', created_at: now, updated_at: now }
    return runSafe(async () => {
      const saved = desktopConnected ? await ipc.saveExcerpt(draft) : draft
      setExcerpts((prev) => [saved, ...prev])
    }, a.saveExcerptError)
  }

  const handleSaveExcerptNote = (exc: ExcerptRecord, noteText: string) => runSafe(async () => {
    const updated = { ...exc, note_text: noteText, updated_at: Date.now() }
    const saved = desktopConnected ? await ipc.saveExcerpt(updated) : updated
    setExcerpts((prev) => prev.map((e) => (e.id === exc.id ? saved : e)))
  }, a.saveNoteError)

  const handleDeleteExcerpt = (excerptId: string) => runSafe(async () => {
    if (desktopConnected) await ipc.deleteExcerpt(excerptId)
    setExcerpts((prev) => prev.filter((e) => e.id !== excerptId))
  }, a.deleteExcerptError)

  const handleExportExcerpts = (bookId: string | null) => runDesktopAction(async () => {
    const { save: saveDialog } = await import('@tauri-apps/plugin-dialog')
    const targetBook = bookId ? books.find((b) => b.id === bookId) : undefined
    const safeName = targetBook ? `${targetBook.title.replace(/[/\\:*?"<>|]/g, '_').slice(0, 64)}-excerpts.md` : 'folio-excerpts.md'
    const outputPath = await saveDialog({ defaultPath: safeName, filters: [{ name: 'Markdown', extensions: ['md'] }] })
    if (!outputPath) return
    toast.success(a.exportExcerptsSuccess(await ipc.exportExcerptsToFile(bookId, outputPath)))
  }, a.exportExcerptsError)

  async function handleLookupWord(word: string) {
    const cleaned = cleanLookupPhrase(word)
    if (!cleaned) return
    setDictState({ open: true, query: cleaned, loading: true, result: null, error: null })
    if (!desktopConnected) { setDictState({ open: true, query: cleaned, loading: false, result: null, error: null }); return }
    const owner = bookBlocksRef.current
    try {
      const result = await ipc.lookupWord(cleaned)
      if (owner === bookBlocksRef.current) setDictState({ open: true, query: cleaned, loading: false, result, error: null })
    } catch (err: unknown) {
      if (owner === bookBlocksRef.current) setDictState({ open: true, query: cleaned, loading: false, result: null, error: ipcErrorMessage(err, a.lookupWordError) })
    }
  }

  function jumpToBookLocation(bookId: string | null | undefined, targetPage: number, blockId: string | null, forceReaderNav: boolean) {
    const targetBook = bookId ? books.find((b) => b.id === bookId) : undefined
    if (targetBook && activeBook?.id !== targetBook.id) {
      void loadBookContext(targetBook, targetPage, blockId)
      setActiveNav('reader'); return
    }
    void handleChangePage(targetPage); setActiveBlockId(blockId)
    if (forceReaderNav) setActiveNav('reader')
  }

  async function handleReparsePage(
    tier: ParseTier,
    options?: { providerId?: string | null; pageOnly?: boolean; targetPage?: number },
  ) {
    const book = activeBookRef.current, targetPage = options?.targetPage ?? pageIdxRef.current
    if (!book) { toast.info(a.openDocFirst); return }
    if (isEpubBook(book)) { toast.info(a.epubNoReparse); return }
    if (!desktopConnected) { toast.info(a.reparsePreview(targetPage + 1, tier)); return }
    const targetBookId = book.id, owner = bookBlocksRef.current
    const overrideProviderId = options?.providerId
    const totalPages = Math.max(1, book.page_count)
    const pages = options?.pageOnly || totalPages <= 1
      ? [targetPage]
      : [targetPage, ...Array.from({ length: totalPages }, (_, i) => i).filter((p) => p !== targetPage)]
    const progressToastId = pages.length > 1 ? toast.loading(a.reparseDocProgress(1, pages.length)) : undefined
    setReparsing(true)
    try {
      const mode = appSettingsRef.current?.service_hub.default_parse_mode ?? 'auto'
      let lastPatch: { parse_tier: ParseTier; engine_id: string } | null = null
      for (let i = 0; i < pages.length; i++) {
        if (owner !== bookBlocksRef.current || activeBookRef.current?.id !== targetBookId) {
          if (progressToastId !== undefined) toast.dismiss(progressToastId)
          return
        }
        const page = pages[i]
        if (progressToastId !== undefined && i > 0) {
          toast.loading(a.reparseDocProgress(i + 1, pages.length), { id: progressToastId })
        }
        const res = overrideProviderId
          ? await ipc.reparsePage(targetBookId, page, tier, mode, overrideProviderId)
          : await ipc.reparsePage(targetBookId, page, tier, mode)
        if (owner === bookBlocksRef.current) {
          publishBookBlocks(owner, ++owner.version, new Map([[page, res.blocks]]))
          if (pageIdxRef.current === page) setSnapshots(res.snapshots)
        }
        lastPatch = { parse_tier: res.tier, engine_id: res.engine_id }
      }
      if (progressToastId !== undefined) toast.success(a.reparseDocDone(pages.length), { id: progressToastId })
      if (lastPatch) {
        const patch = lastPatch
        setActiveBook((prev) => (prev && prev.id === targetBookId ? { ...prev, ...patch } : prev))
        setBooks((prev) => prev.map((item) => (item.id === targetBookId ? { ...item, ...patch } : item)))
      }
    } catch (err: unknown) {
      const msg = ipcErrorMessage(err, a.reparseError)
      if (progressToastId !== undefined) toast.error(msg, { id: progressToastId })
      else toast.error(msg)
    } finally { if (owner === bookBlocksRef.current) setReparsing(false) }
  }

  const regionPage = pageSeqRef.current
  function handleRegionSelect(rect: NormalizedRect, pIdx: number, crop?: PdfCrop) {
    if (regionPage !== pageSeqRef.current) return
    setAttachedRegionLabel(formatRegionLabel(rect, pIdx, localeRef.current)); setAttachedRegionImage(crop ?? null); setCompanionOpen(true)
  }

  function canRerunQuickCapability(cap: CapabilityId): boolean {
    if (activeNav !== 'reader' || !activeBook) return false
    const isEpub = isEpubBook(activeBook)
    if (cap === 'ocr') return !isEpub
    if (cap === 'translation') return !isEpub && blocks.some((b) => b.page_idx === pageIdx)
    if (cap === 'dictionary') return Boolean(dictState.open && dictState.query.trim())
    return cap !== 'postprocess' && Boolean(lastCompanionRequestRef.current)
  }

  async function handleRerunQuickCapability(cap: CapabilityId, route: CapabilityRoute) {
    if (rerunningCapabilities[cap]) return
    setRerunningCapabilities((prev) => ({ ...prev, [cap]: true }))
    try {
      if (cap === 'ocr') {
        const providerId = route.provider_id ?? activeOcrProviderId
        const baseTier = appSettingsRef.current?.service_hub.default_parse_tier ?? activeBookRef.current?.parse_tier ?? 'standard'
        await handleReparsePage(normalizeTierForEngine(providerId, baseTier, ocrDescriptors), { providerId })
      } else if (cap === 'translation') {
        const pageBlocks = blocks.filter((b) => b.page_idx === pageIdxRef.current)
        if (!pageBlocks.length) { toast.info(a.noTranslatableOnPage); return }
        const owner = bookBlocksRef.current
        if (await handleRequestTranslateVisible(pageBlocks, true) && owner === bookBlocksRef.current) setBilingualEnabled(true)
      } else if (cap === 'dictionary') {
        if (dictState.query.trim()) await handleLookupWord(dictState.query)
      } else if (cap !== 'postprocess') {
        const lastReq = lastCompanionRequestRef.current
        if (!lastReq) { toast.info(a.noLastCompanionQuestion); return }
        setCompanionOpen(true)
        await handleSendCompanion(lastReq.question, lastReq.thinkingMode, { selectedText: lastReq.selectedText, imageBase64: lastReq.imageBase64, imageMediaType: lastReq.imageMediaType })
      }
    } finally { setRerunningCapabilities((prev) => ({ ...prev, [cap]: false })) }
  }

  const handleToggleSidebar = useCallback(() => {
    setSidebarCollapsed((prev) => {
      const next = !prev
      try { window.localStorage.setItem(SIDEBAR_COLLAPSED_KEY, String(next)) } catch { /* ignore */ }
      return next
    })
  }, [])
  const section = t.emptyStates[activeNav]
  const disabledOcrDescriptor: OcrEngineDescriptor = useMemo(() => ({
    ...DISABLED_OCR_DESCRIPTOR,
    display_name: a.disabledOcrName,
    runtime_summary: a.disabledOcrSummary,
  }), [a.disabledOcrName, a.disabledOcrSummary])
  const ocrRoute = appSettings?.service_hub?.routes?.find((r) => r.capability === 'ocr')
  const isOcrDisabled = ocrRoute ? !ocrRoute.enabled || ocrRoute.target === 'disabled' : false
  const activeOcrProviderId = useMemo(
    () => (isOcrDisabled ? null : ocrRoute?.enabled && ocrRoute.provider_id ? ocrRoute.provider_id : setupStatus?.local_ocr === false ? 'paddleocr_vl' : 'ovis_ocr3'),
    [isOcrDisabled, ocrRoute, setupStatus],
  )
  const activeOcrDescriptor = useMemo(() => (isOcrDisabled ? disabledOcrDescriptor : getOcrEngineDescriptor(activeOcrProviderId, ocrDescriptors)), [isOcrDisabled, disabledOcrDescriptor, activeOcrProviderId, ocrDescriptors])
  const activeOcrEngine: ActiveOcrEngine = isOcrDisabled ? 'other'
    : appSettings?.service_hub ? (hasLocalMineruOcrRoute(appSettings.service_hub) ? 'mineru_local' : hasLocalOvisOcrRoute(appSettings.service_hub) ? 'ovis_ocr3' : 'other')
      : setupStatus?.local_ocr === false ? 'other' : 'ovis_ocr3'
  const setupNeeded = Boolean(setupStatus && activeOcrEngine === 'mineru_local' && !setupStatus.runtime.runtime_ready)
  const bookExcerpts = useMemo(() => (activeBook ? excerpts.filter((e) => e.book_id === activeBook.id) : []), [activeBook, excerpts])
  const activeBookFileUrl = useMemo(() => (activeBook ? `folio://localhost/${encodeURIComponent(activeBook.id)}/source.${activeBook.file_format}` : null), [activeBook])
  const effectiveServiceHubConfig = useMemo(() => appSettings?.service_hub ?? { ...createDefaultAppSettings(activePreset).service_hub, offline_lock: offlineLock }, [appSettings, activePreset, offlineLock])
  const translationRouteKey = computeTranslationRouteKey(appSettings)

  return (
    <TooltipProvider>
      <div className="flex h-full w-full flex-col bg-canvas text-ink">
        <header data-tauri-drag-region className="flex h-11 shrink-0 items-center justify-between border-b border-hairline bg-surface pl-[88px] pr-3">
          <div className="flex items-center gap-2.5" data-tauri-drag-region>
            <span className="text-[13px] font-semibold tracking-tight text-ink">{t.common.appTitle}</span>
            <span className="h-3.5 w-px bg-hairline" aria-hidden="true" />
            <span className="text-xs text-ink-secondary">{section.heading}</span>
          </div>
          <div className="flex items-center gap-2">
            <QuickRoutingPopover
              config={effectiveServiceHubConfig} providers={providers} ocrDescriptors={ocrDescriptors}
              offlineLock={offlineLock} saving={quickRoutingSaving} onOpenChange={handleQuickRoutingOpenChange}
              onUpdateRoute={handleQuickRouteUpdate} onRerunCapability={handleRerunQuickCapability} canRerunCapability={canRerunQuickCapability}
              rerunningCapabilities={{
                ...rerunningCapabilities, ocr: Boolean(rerunningCapabilities.ocr || reparsing),
                chat: Boolean(rerunningCapabilities.chat || companionLoading), vision_qa: Boolean(rerunningCapabilities.vision_qa || companionLoading),
                embedding: Boolean(rerunningCapabilities.embedding || companionLoading), reranker: Boolean(rerunningCapabilities.reranker || companionLoading),
                dictionary: Boolean(rerunningCapabilities.dictionary || dictState.loading),
              }}
              onOpenDetailedSettings={() => openSettings('routing')}
            />
            <div className="flex items-center gap-1.5">
              <StatusBadge state={offlineLock ? 'offline' : 'online'} label={offlineLock ? t.status.offlineLockOn : t.status.offlineLockOff} data-testid="offline-lock-status" />
              <Switch aria-label={t.status.offlineLockToggle} checked={offlineLock} onCheckedChange={handleToggleOfflineLock} />
            </div>
            <LanguageSwitcher onSelectLocale={handleSetLocale} />
            <ThemeSwitcher theme={theme} onSelectTheme={handleSetTheme} />
          </div>
        </header>

        <div className="flex min-h-0 flex-1">
          <nav
            aria-label={t.common.mainNavLabel}
            data-testid="main-sidebar"
            data-collapsed={sidebarCollapsed ? 'true' : 'false'}
            className={cn(
              'flex shrink-0 flex-col justify-between border-r border-hairline bg-surface py-2 motion-safe:transition-[width] motion-safe:duration-150',
              sidebarCollapsed ? 'w-12 items-center' : 'w-[108px] px-1.5',
            )}
          >
            <div className={cn('flex flex-col gap-1', sidebarCollapsed ? 'items-center' : 'w-full')}>
              {NAV_ORDER.map((id) => {
                const Icon = NAV_ICONS[id], isActive = activeNav === id
                const label = t.nav[id]
                const updateLabel = id === 'settings' && updateInfo?.has_update ? t.nav.settingsUpdateAvailable(updateInfo.latest_tag) : undefined
                const navButton = (
                  <Button
                    key={sidebarCollapsed ? undefined : id}
                    variant={isActive ? 'selected' : 'ghost'}
                    size={sidebarCollapsed ? 'icon' : 'sm'}
                    aria-describedby={updateLabel ? 'nav-settings-update' : undefined}
                    type="button"
                    onClick={() => setActiveNav(id)}
                    aria-label={label}
                    aria-current={isActive ? 'page' : undefined}
                    className={cn(
                      'relative',
                      sidebarCollapsed ? 'size-9 justify-center' : 'h-9 w-full justify-start gap-2 px-2 text-xs',
                      !isActive && 'border border-transparent text-ink-muted hover:text-ink',
                    )}
                  >
                    {isActive && (
                      <span
                        aria-hidden="true"
                        className="absolute -left-1.5 bottom-1.5 top-1.5 w-0.5 rounded-full bg-accent-blue"
                      />
                    )}
                    <Icon className="h-4 w-4 shrink-0" strokeWidth={isActive ? 2.1 : 1.75} aria-hidden="true" />
                    {!sidebarCollapsed && <span className="min-w-0 flex-1 truncate text-left whitespace-nowrap">{label}</span>}
                    {updateLabel && (
                      <StatusBadge
                        state="update"
                        iconOnly
                        id="nav-settings-update"
                        data-testid="nav-settings-update-dot"
                        label={updateLabel}
                        className={cn('p-0', sidebarCollapsed ? 'absolute -right-0.5 -top-0.5' : 'shrink-0')}
                      />
                    )}
                  </Button>
                )
                return sidebarCollapsed ? (
                  <Tooltip key={id} content={label} side="right">{navButton}</Tooltip>
                ) : navButton
              })}
            </div>
            <div className={cn('border-t border-hairline/70 pt-2', sidebarCollapsed ? 'flex justify-center' : 'w-full')}>
              {(() => {
                const toggleLabel = sidebarCollapsed ? t.nav.expandSidebarAria : t.nav.collapseSidebarAria
                const toggleBtn = (
                  <Button
                    type="button"
                    variant="ghost"
                    size={sidebarCollapsed ? 'icon' : 'sm'}
                    onClick={handleToggleSidebar}
                    aria-label={toggleLabel}
                    aria-expanded={!sidebarCollapsed}
                    data-testid="sidebar-toggle"
                    className={cn(
                      sidebarCollapsed ? 'size-8 justify-center text-ink-muted hover:text-ink' : 'h-8 w-full justify-start gap-2 px-2 text-xs text-ink-muted hover:text-ink',
                    )}
                  >
                    {sidebarCollapsed ? (
                      <PanelLeftOpen className="h-4 w-4 shrink-0" aria-hidden="true" />
                    ) : (
                      <>
                        <PanelLeftClose className="h-4 w-4 shrink-0" aria-hidden="true" />
                        <span className="truncate whitespace-nowrap">{t.nav.collapseSidebar}</span>
                      </>
                    )}
                  </Button>
                )
                return sidebarCollapsed ? <Tooltip content={t.nav.expandSidebar} side="right">{toggleBtn}</Tooltip> : toggleBtn
              })()}
            </div>
          </nav>

          <main className={cn('flex min-w-0 flex-1 flex-col', activeNav === 'reader' ? 'overflow-hidden p-0' : activeNav === 'settings' ? 'overflow-hidden px-5 pt-4 md:px-6' : 'folio-scroll overflow-y-auto px-5 py-4 md:px-6')}>
            {ipcNotice && (
              <div role="alert" className={cn('flex items-center justify-between rounded-md border border-amber-highlight/40 bg-amber-soft px-3.5 py-2 text-xs text-ink', activeNav === 'reader' ? 'm-3 mb-0' : 'mb-4')}>
                <span>{ipcNotice}</span>
                <Button type="button" size="sm" variant="ghost" onClick={() => setIpcNotice(null)} className="ml-3">{t.common.close}</Button>
              </div>
            )}

            {activeNav === 'library' ? (
              <LibraryView
                books={books} activeBookId={activeBook?.id ?? null} desktopConnected={desktopConnected} activeOcrEngine={activeOcrEngine}
                mineruReachable={mineruReachable} ovisOcr3Installed={ovisOcr3Installed} setupNeeded={setupNeeded}
                onImport={() => void handleImportBook()} onImportPath={handleImportPath}
                onOpenBook={openBookInReader} onDeleteBook={(id) => void handleDeleteBook(id)} onOpenSettings={openSettings}
                onOpenSetup={() => setSetupOpen(true)} onDragDropNotice={(msg) => toast.info(msg)}
              />
            ) : (
              <Suspense fallback={null}>
                {activeNav === 'settings' ? (
                  <ServiceHub
                    offlineLock={offlineLock} initialTab={settingsTab} initialProviderId={settingsProviderId} typography={typography} settings={appSettings} onSaveSettings={saveSettings}
                    ocrDescriptors={ocrDescriptors} appVersion={appVersion} updateInfo={updateInfo} updateProgress={updateProgress}
                    updateChecking={updateChecking} updateInstalling={updateInstalling}
                    updateError={updateFailure?.message} updateErrorStage={updateFailure?.stage ?? null}
                    onCheckUpdate={() => handleCheckUpdate()} onInstallUpdate={(tag) => handleInstallUpdate(tag)}
                    onOpenReleasePage={handleOpenReleasePage} onOfflineLockChange={handleToggleOfflineLock}
                    onProvidersChanged={(nextProviders, nextDescriptors) => { setProviders(nextProviders); if (nextDescriptors?.length) setOcrDescriptors(nextDescriptors) }}
                    onSecretsChanged={() => void refreshChatModelConfigured(appSettingsRef.current ?? undefined)}
                    onLibraryRestored={() => void refreshWorkspaceAfterRestore()}
                    onMineruHealthChange={(health) => setMineruReachable(health?.reachable ?? null)}
                    onModelsChanged={() => { void refreshSetupStatus(); void refreshOvisOcr3Installed() }}
                    setupNeeded={setupNeeded} onOpenSetup={() => setSetupOpen(true)}
                  />
                ) : activeNav === 'reader' ? (
                  <ReaderView
                    key={activeBook?.id} book={activeBook} pageIdx={pageIdx} blocks={blocks} toc={toc} excerpts={bookExcerpts} snapshots={snapshots}
                    nativePdfAvailable={nativePdfAvailable} fileUrl={activeBookFileUrl} epubHtml={epubHtml} effectiveTheme={effectiveTheme}
                    ocrDescriptor={activeOcrDescriptor} ocrTarget={ocrRoute?.target} defaultParseTier={appSettings?.service_hub?.default_parse_tier}
                    packChoice={activeOcrEngine === 'mineru_local' ? (appSettings?.setup?.pack_choice ?? setupStatus?.setup.pack_choice ?? 'recommended') : undefined}
                    translations={translations} bilingualEnabled={bilingualEnabled} translationTargetLang={translationTargetLang}
                    translationRouteKey={translationRouteKey} typography={typography} companionOpen={companionOpen} reparsing={reparsing}
                    activeBlockId={activeBlockId} searchTrigger={searchTrigger} dictState={dictState}
                    onChangePage={(p) => void handleChangePage(p)}
                    onSelectBlock={(b) => { if (b.page_idx !== pageIdxRef.current) void handleChangePage(b.page_idx); setActiveBlockId(b.id) }}
                    searchStatus={desktopConnected ? bookSearchStatus : 'ready'} onPrepareSearch={prepareBookSearch}
                    onToggleBilingual={handleToggleBilingual} onTranslationTargetLangChange={(lang) => void handleTranslationTargetLangChange(lang)}
                    onTypographyChange={handleTypographyChange} onToggleCompanion={() => setCompanionOpen((v) => !v)}
                    onReparsePage={(tier, opts) => void handleReparsePage(tier, opts)} onRequestTranslateVisible={handleRequestTranslateVisible}
                    onAskSelection={(text, block) => { setAttachedSelection(text); if (block) setActiveBlockId(block.id); setCompanionOpen(true) }}
                    onSaveExcerptSelection={(text, block) => void handleSaveExcerptSelection(text, block)}
                    onLookupWord={(w) => void handleLookupWord(w)} onCloseDict={() => setDictState((s) => ({ ...s, open: false }))}
                    onExplainWordWithCompanion={(word) => {
                      setDictState((s) => ({ ...s, open: false })); setAttachedSelection(word); setCompanionOpen(true)
                      void handleSendCompanion(t.companion.explainWordPrompt(word), 'default', { selectedText: word })
                    }}
                    onRegionSelect={handleRegionSelect}
                    onJumpToExcerpt={(exc) => jumpToBookLocation(exc.book_id, exc.page_idx, exc.block_id ?? null, true)}
                    onBackToLibrary={() => setActiveNav('library')}
                    companionSlot={companionOpen ? (
                      <Suspense fallback={null}>
                        <CompanionPanel
                          bookTitle={activeBook?.title ?? null} messages={companionMessages} loading={companionLoading}
                          error={companionError} attachedSelection={attachedSelection} attachedRegionLabel={attachedRegionLabel}
                          streamStore={streamStore} conversations={conversations} activeConversationId={conversationId}
                          modelConfigured={chatModelConfigured} activeModelLabel={chatModelLabel}
                          chatRoute={effectiveServiceHubConfig.routes.find((r) => r.capability === 'chat') ?? null}
                          providers={providers} offlineLock={offlineLock} modelSwitching={quickRoutingSaving}
                          onFetchProviderModels={handleFetchCompanionModels}
                          onSwitchChatModel={handleSwitchCompanionModel}
                          onClearSelection={clearAttachments}
                          onSend={(q, mode) => handleSendCompanion(q, mode)}
                          onJumpToCitation={(cite) => jumpToBookLocation(cite.book_id, cite.page_idx, cite.block_id, false)}
                          onNewConversation={resetCompanionConversation} onSelectConversation={(id) => void handleSelectConversation(id)}
                          onDeleteConversation={(id) => void handleDeleteConversation(id)}
                          onOpenSettings={() => openSettings('providers')} onClose={() => setCompanionOpen(false)}
                        />
                      </Suspense>
                    ) : undefined}
                  />
                ) : (
                  <ExcerptsView
                    excerpts={excerpts} books={books}
                    onJumpToExcerpt={(exc) => jumpToBookLocation(exc.book_id, exc.page_idx, exc.block_id ?? null, true)}
                    onSaveNote={handleSaveExcerptNote} onDeleteExcerpt={(id) => void handleDeleteExcerpt(id)}
                    onExportMarkdown={(bookId) => void handleExportExcerpts(bookId)} onOpenReader={() => setActiveNav('reader')}
                  />
                )}
              </Suspense>
            )}
          </main>
        </div>

        {paletteOpen && (
          <Suspense fallback={null}>
            <CommandPalette
              open={paletteOpen} books={books} offlineLock={offlineLock} activeBookFormat={activeBook?.file_format ?? null}
              onOpenChange={setPaletteOpen} onNavigate={setActiveNav} onImport={() => void handleImportBook()}
              onOpenBook={openBookInReader} onToggleOfflineLock={() => void handleToggleOfflineLock(!offlineLock)}
              onToggleSplitPip={handleToggleSplitPip} onToggleBilingual={handleToggleBilingual}
              onToggleCompanion={() => { if (activeNav !== 'reader' && activeBook) setActiveNav('reader'); setCompanionOpen((v) => !v) }}
              onCycleTheme={handleCycleTheme} onSetTheme={handleSetTheme} onSetLocale={handleSetLocale} onApplyPreset={(preset) => void handleApplyPreset(preset)}
              onToggleFont={() => handleTypographyChange({ font_family: typographyRef.current.font_family === 'sans' ? 'serif' : 'sans' })}
              onReparseCurrentPage={() => void handleReparsePage(isOcrDisabled ? disabledOcrDescriptor.default_tier : normalizeTierForEngine(activeOcrProviderId, appSettingsRef.current?.service_hub.default_parse_tier ?? 'standard', ocrDescriptors))}
              onSearchDocument={() => { if (activeBook) { setActiveNav('reader'); setSearchTrigger((n) => n + 1) } else toast.info(a.openDocFromLibrary) }}
            />
          </Suspense>
        )}

        {setupOpen && setupStatus && appSettings && (
          <Suspense fallback={null}>
            <SetupDialog open={setupOpen} status={setupStatus} settings={appSettings} offlineLock={offlineLock} onOpenChange={setSetupOpen} onStatusChange={applySetupStatus} onSaveSettings={saveSettings} />
          </Suspense>
        )}

        <Toaster position="bottom-right" theme={effectiveTheme} richColors closeButton />
      </div>
    </TooltipProvider>
  )
}

export default App

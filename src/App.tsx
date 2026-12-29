import { BookOpen, Highlighter, Library, Lock, LockOpen, Monitor, Moon, Settings, Sun } from 'lucide-react'
import { lazy, Suspense, useCallback, useEffect, useMemo, useRef, useState } from 'react'
import { Toaster, toast } from 'sonner'
import { QuickRoutingPopover } from '@/components/QuickRoutingPopover'
import { Badge } from '@/components/ui/badge'
import { Button } from '@/components/ui/button'
import { Switch } from '@/components/ui/switch'
import { Tooltip, TooltipProvider } from '@/components/ui/tooltip'
import type { CompanionMessage } from '@/features/companion/CompanionPanel'
import { LibraryView, type ActiveOcrEngine } from '@/features/library/LibraryView'
import type { DictLookupResult } from '@/features/reader/DictPopover'
import { createDefaultAppSettings, FALLBACK_PRESETS, FALLBACK_PROVIDERS } from '@/features/settings/defaults'
import { formatRegionLabel } from '@/lib/bbox'
import {
  APP_TITLE, NAV_ITEMS, PREVIEW_MODE_NOTICE, SECTION_EMPTY_STATES, STATUS_COPY, THEME_LABELS,
  type NavSection, type ServiceHubTab,
} from '@/lib/copy'
import {
  applyPresetToConfig, cleanLookupPhrase, computeActiveCloudCount, DEFAULT_TYPOGRAPHY,
  hasLocalMineruOcrRoute, hasLocalOvisOcrRoute, ipc, ipcErrorMessage, isCustomCloudGatewayId,
  isTauriRuntime, listenAppUpdateProgress, listenCompanionStream, listenParseJobUpdated,
  OVIS_OCR3_MODEL_HUB_ID, resolveProvidersWithCustomGateways,
  type AppSettings, type BookRecord, type CapabilityId, type CapabilityRoute, type ChatReadinessStatus,
  type CitationCandidate, type CompanionStreamEvent, type ConversationRecord, type ExcerptRecord,
  type NormalizedRect, type OcrEngineDescriptor, type ParsedBlockRow, type ParseTier, type PdfTocEntry,
  type PresetId, type ProviderProfile, type ReaderTypography, type SetupStatus, type SnapshotMeta,
  type TranslateBlockResult, type UpdateCheckResult, type UpdateProgressEvent,
} from '@/lib/ipc'
import {
  FALLBACK_OCR_ENGINE_DESCRIPTORS, getOcrEngineDescriptor, mergeCustomCloudOcrDescriptors,
  normalizeTierForEngine, withSyncedOcrRoute,
} from '@/lib/ocrEngines'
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
const THEME_ICONS: Record<ThemeMode, typeof Moon> = { dark: Moon, light: Sun, system: Monitor }

const DISABLED_OCR_DESCRIPTOR: OcrEngineDescriptor = {
  provider_id: 'disabled',
  display_name: '已关闭',
  supports_parse_tier: false,
  parse_profiles: [],
  default_tier: 'standard',
  supports_parse_mode: false,
  supported_parse_modes: [],
  supports_image_analysis: false,
  supports_pdf_dpi: false,
  allowed_dpi_values: [],
  supports_mineru_window_tuning: false,
  manages_local_process: false,
  runtime_summary: 'OCR 解析路由已关闭',
}

function formatChatRouteLabel(settings: AppSettings): string {
  const chatRoute = settings.service_hub.routes.find((r) => r.capability === 'chat')
  if (!chatRoute?.enabled) return '未启用'
  const effectiveModel =
    chatRoute.model_id?.trim() ||
    (chatRoute.provider_id
      ? settings.service_hub.provider_overrides?.[chatRoute.provider_id]?.default_model?.trim()
      : null)
  return `${chatRoute.provider_id ?? '未指定'} · ${effectiveModel || '默认'}`
}

function computeTranslationRouteKey(settings: AppSettings | null): string {
  if (!settings) return ''
  const trRoute = settings.service_hub.routes.find((r) => r.capability === 'translation')
  const chatRoute = settings.service_hub.routes.find((r) => r.capability === 'chat')
  const trPart = trRoute
    ? `${trRoute.enabled ? '1' : '0'}:${trRoute.target}:${trRoute.provider_id ?? ''}:${trRoute.model_id ?? ''}`
    : ''
  const chatPart =
    trRoute?.target === 'follow_chat' && chatRoute
      ? `::${chatRoute.target}:${chatRoute.provider_id ?? ''}:${chatRoute.model_id ?? ''}`
      : ''
  const effectiveProviderId =
    trRoute?.target === 'follow_chat'
      ? chatRoute?.provider_id ?? null
      : trRoute?.provider_id ?? null
  const ov = effectiveProviderId
    ? settings.service_hub.provider_overrides?.[effectiveProviderId]
    : undefined
  const ovPart = ov
    ? `::ov:${ov.default_model ?? ''}:${ov.api_protocol ?? ''}:${ov.base_url ?? ''}`
    : ''
  return `${trPart}${chatPart}${ovPart}`
}

function setupSyncKey(settings: AppSettings): string {
  return `${hasLocalMineruOcrRoute(settings.service_hub) ? '1' : '0'}::${settings.service_hub.model_dir}::${settings.setup?.pack_choice ?? ''}`
}

function bindTauriListener<T>(
  subscribe: (cb: (evt: T) => void) => Promise<() => void>,
  handler: (evt: T) => void,
  isCancelled: () => boolean,
  onReady: (fn: () => void) => void,
) {
  subscribe(handler)
    .then((fn) => {
      if (isCancelled()) void Promise.resolve(fn()).catch(() => {})
      else onReady(fn)
    })
    .catch(() => {})
}

export function App() {
  const [activeNav, setActiveNav] = useState<NavSection>('library')
  const [settingsTab, setSettingsTab] = useState<ServiceHubTab>('overview')
  const [settingsProviderId, setSettingsProviderId] = useState<string>('mineru_local')
  const [paletteOpen, setPaletteOpen] = useState(false)
  const [theme, setTheme] = useState<ThemeMode>(() => loadStoredTheme())
  const [effectiveTheme, setEffectiveTheme] = useState<'dark' | 'light'>(() =>
    applyTheme(loadStoredTheme()),
  )
  const [offlineLock, setOfflineLock] = useState(false)
  const [infoCloudCount, setInfoCloudCount] = useState(0)
  const [appVersion, setAppVersion] = useState('0.0.0')
  const [updateInfo, setUpdateInfo] = useState<UpdateCheckResult | null>(null)
  const [updateProgress, setUpdateProgress] = useState<UpdateProgressEvent | null>(null)
  const [updateChecking, setUpdateChecking] = useState(false)
  const [updateInstalling, setUpdateInstalling] = useState(false)
  const [updateError, setUpdateError] = useState<string | null>(null)
  const [mineruReachable, setMineruReachable] = useState<boolean | null>(null)
  const [ovisOcr3Installed, setOvisOcr3Installed] = useState<boolean | null>(null)
  const [setupStatus, setSetupStatus] = useState<SetupStatus | null>(null)
  const [setupOpen, setSetupOpen] = useState(false)
  const [chatModelConfigured, setChatModelConfigured] = useState(true)
  const [chatModelLabel, setChatModelLabel] = useState<string | null>(null)
  const [hasConfiguredCloudKey, setHasConfiguredCloudKey] = useState<boolean | null>(null)
  const [ipcNotice, setIpcNotice] = useState<string | null>(null)
  const desktopConnected = isTauriRuntime()

  // Workspace & reader state
  const [appSettings, setAppSettings] = useState<AppSettings | null>(() =>
    isTauriRuntime() ? null : createDefaultAppSettings('hybrid_fast'),
  )
  const appSettingsRef = useRef<AppSettings | null>(appSettings)
  appSettingsRef.current = appSettings
  const activePreset: PresetId = appSettings?.service_hub?.preset ?? 'hybrid_fast'
  const activeCloudCount = appSettings?.service_hub
    ? computeActiveCloudCount(appSettings.service_hub)
    : infoCloudCount
  const translationTargetLang = appSettings?.service_hub?.translation_target_lang?.trim() || 'auto'
  const typography = appSettings?.typography ?? DEFAULT_TYPOGRAPHY
  const translationTargetLangRef = useRef(translationTargetLang)
  translationTargetLangRef.current = translationTargetLang
  const typographyRef = useRef(typography)
  typographyRef.current = typography

  const [providers, setProviders] = useState<ProviderProfile[]>(FALLBACK_PROVIDERS)
  const [ocrDescriptors, setOcrDescriptors] = useState<ReadonlyArray<OcrEngineDescriptor>>(
    FALLBACK_OCR_ENGINE_DESCRIPTORS,
  )
  const [quickRoutingSaving, setQuickRoutingSaving] = useState(false)
  const [rerunningCapabilities, setRerunningCapabilities] = useState<
    Partial<Record<CapabilityId, boolean>>
  >({})
  const [translationRouteVersion, setTranslationRouteVersion] = useState(0)
  const lastTranslationRouteKeyRef = useRef<string>('')
  const inFlightTranslationKeysRef = useRef<Set<string>>(new Set())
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
  const pageSeqRef = useRef(0)
  const setupRefreshSeqRef = useRef(0)
  const setupSyncKeyRef = useRef<string | null>(null)
  const lastCompanionRequestRef = useRef<{
    question: string
    thinkingMode: 'default' | 'enabled' | 'disabled'
    selectedText: string | null
    imageBase64: string | null
    imageMediaType: string | null
    pageIndex: number
  } | null>(null)

  const setAppSettingsState = useCallback((next: AppSettings) => {
    appSettingsRef.current = next
    setAppSettings(next)
  }, [])

  const applySetupStatus = useCallback((next: SetupStatus) => {
    setSetupStatus(next)
    setMineruReachable(next.mineru_reachable)
  }, [])

  useEffect(() => {
    setEffectiveTheme(applyTheme(theme))
    return theme === 'system' ? subscribeSystemThemeChange(() => setEffectiveTheme(applyTheme('system'))) : undefined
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
          m.id === msgId ? { ...m, content: content || m.content, reasoning_content: reasoning || m.reasoning_content, streaming: true } : m,
        ),
      )
    }

    bindTauriListener(
      listenCompanionStream,
      (evt: CompanionStreamEvent) => {
        if (!activeStreamMsgIdRef.current) return
        if (evt.kind === 'delta' && evt.text) streamBufRef.current.content += evt.text
        else if (evt.kind === 'reasoning_delta' && evt.text) streamBufRef.current.reasoning += evt.text
        else if (evt.kind === 'done') {
          if (streamBufRef.current.raf !== null) { cancelAnimationFrame(streamBufRef.current.raf); flush() }
          return
        } else if (evt.kind === 'error' && evt.text) {
          const msgId = activeStreamMsgIdRef.current
          activeStreamMsgIdRef.current = null
          if (msgId) setCompanionMessages((prev) => prev.filter((m) => m.id !== msgId))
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
  }, [desktopConnected])

  const syncSettingsSummary = useCallback((settings: AppSettings) => {
    if (!settings?.service_hub) return
    const prevLang = appSettingsRef.current?.service_hub?.translation_target_lang?.trim() || 'auto'
    setAppSettingsState(settings)
    setOfflineLock(settings.service_hub.offline_lock)
    const nextLang = settings.service_hub.translation_target_lang?.trim() || 'auto'
    if (nextLang !== prevLang) {
      translationTargetLangRef.current = nextLang
      setTranslations({})
    }
    if (settings.service_hub.custom_cloud_gateways !== undefined) {
      const customGateways = settings.service_hub.custom_cloud_gateways
      setProviders((prev) => resolveProvidersWithCustomGateways(prev, customGateways))
      setOcrDescriptors((prev) => mergeCustomCloudOcrDescriptors(prev, customGateways))
    }
    const nextTrKey = computeTranslationRouteKey(settings)
    if (lastTranslationRouteKeyRef.current && lastTranslationRouteKeyRef.current !== nextTrKey) {
      setTranslations({})
      setTranslationRouteVersion((v) => v + 1)
    }
    lastTranslationRouteKeyRef.current = nextTrKey

    const chatRoute = settings.service_hub.routes.find((r) => r.capability === 'chat')
    setChatModelLabel(formatChatRouteLabel(settings))
    const chatProviderId = chatRoute?.provider_id ?? null
    const overrideDefaultModel = chatProviderId ? settings.service_hub.provider_overrides?.[chatProviderId]?.default_model?.trim() : null
    const isCustomCloudChat = isCustomCloudGatewayId(chatProviderId)
    const customCloudDefaultModels = isCustomCloudChat
      ? (settings.service_hub.custom_cloud_gateways?.find((gw) => gw.id === chatProviderId)?.default_models ?? [])
      : []
    const customGatewayNeedsModel = Boolean(
      (chatProviderId === 'custom_local' || (isCustomCloudChat && customCloudDefaultModels.length === 0)) &&
        !chatRoute?.model_id?.trim() && !overrideDefaultModel,
    )
    setChatModelConfigured(Boolean(chatRoute?.enabled && chatRoute.target !== 'disabled' && chatProviderId && !customGatewayNeedsModel))
  }, [setAppSettingsState])

  const applyChatReadiness = useCallback((readiness: ChatReadinessStatus, settings?: AppSettings | null) => {
    setChatModelConfigured(readiness.configured)
    setHasConfiguredCloudKey(readiness.has_cloud_key)
    if (readiness.configured && readiness.provider_id && readiness.model_id) setChatModelLabel(`${readiness.provider_id} · ${readiness.model_id}`)
    else if (settings) setChatModelLabel(formatChatRouteLabel(settings))
  }, [])

  const refreshChatModelConfigured = useCallback(async (settings?: AppSettings) => {
    try { applyChatReadiness(await ipc.checkChatReadiness(), settings) }
    catch { setChatModelConfigured(false) }
  }, [applyChatReadiness])

  const refreshOvisOcr3Installed = useCallback(async () => {
    if (!desktopConnected) return
    try {
      const catalog = await ipc.listModelCatalog()
      setOvisOcr3Installed(Boolean(catalog.find((item) => item.entry.id === OVIS_OCR3_MODEL_HUB_ID)?.installed))
    } catch { /* non-fatal catalog probe */ }
  }, [desktopConnected])

  const refreshSetupStatus = useCallback(async () => {
    if (!desktopConnected) return
    const seq = ++setupRefreshSeqRef.current
    try {
      const next = await ipc.getSetupStatus()
      if (seq === setupRefreshSeqRef.current) applySetupStatus(next)
    } catch { /* non-fatal setup status refresh */ }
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

  const handleInstallUpdate = useCallback(
    async (tag?: string, opts?: { silent?: boolean }) => {
      if (!desktopConnected || updateInstalling) return
      setUpdateInstalling(true)
      setUpdateError(null)
      if (opts?.silent) {
        toast.info(`发现新版本 ${tag ?? ''}，正在后台下载并准备更新…`, { id: 'app-update-progress' })
      }
      try {
        await ipc.installAppUpdate(tag)
      } catch (err: unknown) {
        const msg = ipcErrorMessage(err, '下载或安装更新失败。')
        setUpdateError(msg)
        toast.error(msg, { id: 'app-update-progress' })
      } finally {
        setUpdateInstalling(false)
      }
    },
    [desktopConnected, updateInstalling],
  )

  const handleCheckUpdate = useCallback(
    async (opts?: { silent?: boolean; allowAutoInstall?: boolean }) => {
      if (!desktopConnected) {
        if (!opts?.silent) toast.info(PREVIEW_MODE_NOTICE)
        return
      }
      if (updateChecking) return
      setUpdateChecking(true)
      setUpdateError(null)
      try {
        const res = await ipc.checkAppUpdate()
        setUpdateInfo(res)
        if (res.has_update) {
          if (opts?.allowAutoInstall && appSettingsRef.current?.updates?.auto_update === true) {
            void handleInstallUpdate(res.latest_tag, { silent: true })
          } else {
            toast.info(`发现新版本 ${res.latest_tag}`, {
              id: 'app-update-available',
              action: {
                label: '查看更新',
                onClick: () => {
                  setSettingsTab('advanced')
                  setActiveNav('settings')
                },
              },
            })
          }
        } else if (!opts?.silent) {
          toast.success(`当前已是最新版本（v${res.current_version.replace(/^v/, '')}）。`)
        }
      } catch (err: unknown) {
        if (!opts?.silent) {
          const msg = ipcErrorMessage(err, '检查更新失败。')
          setUpdateError(msg)
          toast.error(msg)
        }
      } finally {
        setUpdateChecking(false)
      }
    },
    [desktopConnected, updateChecking, handleInstallUpdate],
  )
  const handleCheckUpdateRef = useRef(handleCheckUpdate)
  handleCheckUpdateRef.current = handleCheckUpdate

  const runDesktopAction = useCallback(
    async (fn: () => Promise<void>, errMsg: string, previewNotice: string | null = PREVIEW_MODE_NOTICE) => {
      if (!desktopConnected) {
        if (previewNotice) toast.info(previewNotice)
        return
      }
      try {
        await fn()
      } catch (err: unknown) {
        toast.error(ipcErrorMessage(err, errMsg))
      }
    },
    [desktopConnected],
  )

  const openSettings = useCallback((tab: ServiceHubTab = 'overview', providerId?: string) => {
    setSettingsTab(tab)
    if (providerId) setSettingsProviderId(providerId)
    setActiveNav('settings')
  }, [])

  const resetCompanionConversation = useCallback(() => {
    setConversationId(null)
    setCompanionMessages([])
    setCompanionError(null)
    lastCompanionRequestRef.current = null
  }, [])

  const handleOpenReleasePage = useCallback(
    (url: string) => runDesktopAction(() => ipc.openReleasePage(url), '打开说明页失败。'),
    [runDesktopAction],
  )

  useEffect(() => {
    if (!desktopConnected) return
    let cancelled = false
    let unlisten: (() => void) | null = null
    bindTauriListener(
      listenAppUpdateProgress,
      (evt) => {
        if (cancelled) return
        setUpdateProgress(evt)
        if (evt.stage === 'failed' || evt.stage === 'completed') setUpdateInstalling(false)
        if (evt.stage === 'failed' && evt.message) {
          setUpdateError(evt.message)
          toast.error(evt.message, { id: 'app-update-progress' })
        } else if (evt.stage === 'completed' && evt.message) {
          toast.success(evt.message, { id: 'app-update-progress' })
        }
      },
      () => cancelled,
      (fn) => { unlisten = fn },
    )
    return () => {
      cancelled = true
      if (unlisten) void Promise.resolve(unlisten()).catch(() => {})
    }
  }, [desktopConnected])

  // Hydrate AppSettings, workspace data, and readiness probes concurrently on mount (single IPC wave).
  // Fast local queries update UI immediately without being blocked by slower readiness/health probes.
  useEffect(() => {
    if (!desktopConnected) return
    let cancelled = false

    const booksP = ipc.listBooks()
    const excerptsP = ipc.listExcerpts()
    const nativePdfP = ipc.getNativePdfAvailable()
    const infoP = ipc.getAppInfo()
    const settingsP = ipc.getSettings()
    const readinessP = ipc.checkChatReadiness()
    const setupP = ipc.getSetupStatus()
    const ocrDescriptorsP = ipc.listOcrEngineDescriptors()

    void ocrDescriptorsP
      .then((list) => {
        if (!cancelled && Array.isArray(list) && list.length > 0) {
          const customGateways = appSettingsRef.current?.service_hub.custom_cloud_gateways
          setOcrDescriptors(mergeCustomCloudOcrDescriptors(list, customGateways))
        }
      })
      .catch(() => {
        // fallback descriptors already loaded
      })

    const settingsResolved = Promise.allSettled([booksP, excerptsP, nativePdfP, infoP, settingsP]).then(
      ([booksRes, excerptsRes, nativePdfRes, infoRes, settingsRes]) => {
        if (cancelled) return null
        let notice: string | null = null
        if (booksRes.status === 'fulfilled') setBooks(booksRes.value)
        else notice = ipcErrorMessage(booksRes.reason, '读取资源库失败。')
        if (excerptsRes.status === 'fulfilled') setExcerpts(excerptsRes.value)
        setNativePdfAvailable(nativePdfRes.status === 'fulfilled' ? nativePdfRes.value : false)
        if (infoRes.status === 'fulfilled') {
          setOfflineLock(infoRes.value.offline_lock)
          setInfoCloudCount(infoRes.value.active_cloud_count)
          setAppVersion(infoRes.value.version)
        } else {
          notice = ipcErrorMessage(infoRes.reason, '读取应用状态失败。')
        }
        let settings: AppSettings | null = null
        if (settingsRes.status === 'fulfilled') {
          settings = settingsRes.value
          setupSyncKeyRef.current = setupSyncKey(settings)
          syncSettingsSummary(settings)
          setTheme(settings.theme)
          if (hasLocalOvisOcrRoute(settings.service_hub)) void refreshOvisOcr3Installed()
          if (!startupUpdateCheckedRef.current && !settings.service_hub.offline_lock && settings.updates?.auto_check !== false) {
            startupUpdateCheckedRef.current = true
            void handleCheckUpdateRef.current({ silent: true, allowAutoInstall: true })
          }
        } else {
          notice = ipcErrorMessage(settingsRes.reason, '读取设置失败。')
        }
        if (notice) setIpcNotice(notice)
        return settings
      },
    )

    void readinessP
      .then(async (readiness) => {
        const settings = await settingsResolved
        if (!cancelled && settings) applyChatReadiness(readiness, settings)
      })
      .catch(async () => {
        const settings = await settingsResolved
        if (!cancelled && settings) setChatModelConfigured(false)
      })

    void setupP
      .then(async (status) => {
        if (cancelled) return
        applySetupStatus(status)
        const settings = await settingsResolved
        if (cancelled) return
        if (status.show_setup && !(settings ? hasLocalOvisOcrRoute(settings.service_hub) : false)) setSetupOpen(true)
        if (status.runtime.runtime_ready && settings && !settings.setup?.completed) {
          try {
            const saved = await ipc.saveSettings({
              ...settings,
              setup: {
                completed: true, deferred: false, auto_start_mineru: true,
                mineru_choice: 'local', pack_choice: settings.setup?.pack_choice ?? 'recommended',
              },
            })
            if (!cancelled) syncSettingsSummary(saved)
          } catch { /* non-fatal setup auto-completion persistence */ }
        }
      })
      .catch(() => { if (!cancelled) setMineruReachable(false) })

    return () => { cancelled = true }
  }, [desktopConnected, syncSettingsSummary, applyChatReadiness, applySetupStatus, refreshOvisOcr3Installed])

  useEffect(() => {
    if (!desktopConnected) return
    let cancelled = false
    const timer = window.setInterval(() => {
      const nav = activeNavRef.current
      if (nav !== 'library' && nav !== 'settings') return
      if (appSettingsRef.current?.service_hub && !hasLocalMineruOcrRoute(appSettingsRef.current.service_hub)) return
      void ipc.checkMineruHealth()
        .then((health) => { if (!cancelled) setMineruReachable(health.reachable) })
        .catch(() => { if (!cancelled) setMineruReachable(false) })
    }, 15_000)
    return () => { cancelled = true; window.clearInterval(timer) }
  }, [desktopConnected])

  useEffect(() => {
    if (!desktopConnected) return
    let unlisten: (() => void) | null = null
    let cancelled = false
    let bookRefreshTimer: ReturnType<typeof setTimeout> | null = null
    let offscreenTimer: ReturnType<typeof setTimeout> | null = null
    const pendingOffscreenPages = new Map<string, Set<number>>()

    const mergePageBlocks = (targetBookId: string, targetPageIdx: number, rows: ParsedBlockRow[]) => {
      if (cancelled || activeBookRef.current?.id !== targetBookId) return
      setBlocks((prev) =>
        [...prev.filter((b) => b.page_idx !== targetPageIdx), ...rows].sort((a, b) =>
          a.page_idx === b.page_idx ? a.block_index - b.block_index : a.page_idx - b.page_idx,
        ),
      )
    }

    const fetchAndMergePage = (bId: string, pIdx: number) =>
      void ipc.getBookBlocks(bId, pIdx).then((rows) => mergePageBlocks(bId, pIdx, rows)).catch(() => {})

    const scheduleBookListRefresh = () => {
      if (bookRefreshTimer) clearTimeout(bookRefreshTimer)
      bookRefreshTimer = setTimeout(() => {
        bookRefreshTimer = null
        if (cancelled) return
        void ipc.listBooks().then((loadedBooks) => {
          if (cancelled) return
          setBooks(loadedBooks)
          const updated = activeBookRef.current ? loadedBooks.find((book) => book.id === activeBookRef.current?.id) : undefined
          if (updated) setActiveBook(updated)
        }).catch(() => {})
      }, 300)
    }

    const scheduleOffscreenSync = (targetBookId: string, targetPageIdx: number) => {
      const set = pendingOffscreenPages.get(targetBookId) ?? new Set<number>()
      set.add(targetPageIdx)
      pendingOffscreenPages.set(targetBookId, set)
      if (offscreenTimer) clearTimeout(offscreenTimer)
      offscreenTimer = setTimeout(() => {
        offscreenTimer = null
        if (cancelled) return
        const entries = Array.from(pendingOffscreenPages.entries())
        pendingOffscreenPages.clear()
        for (const [bId, pages] of entries) {
          if (bId === activeBookRef.current?.id) for (const pIdx of pages) fetchAndMergePage(bId, pIdx)
        }
      }, 300)
    }

    bindTauriListener(
      listenParseJobUpdated,
      (evt) => {
        if (cancelled) return
        scheduleBookListRefresh()
        if (activeBookRef.current?.id !== evt.book_id) return
        if (evt.page_idx == null) {
          void ipc.getBookBlocks(evt.book_id, null).then((rows) => {
            if (!cancelled && activeBookRef.current?.id === evt.book_id) setBlocks(rows)
          }).catch(() => {})
          return
        }
        if (Math.abs(evt.page_idx - pageIdxRef.current) <= 1) fetchAndMergePage(evt.book_id, evt.page_idx)
        else scheduleOffscreenSync(evt.book_id, evt.page_idx)
        if (evt.status === 'failed' && evt.error) toast.error(evt.error, { id: `parse-${evt.book_id}` })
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
  }, [desktopConnected])

  const refreshWorkspaceAfterRestore = useCallback(
    () =>
      runDesktopAction(
        async () => {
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
        },
        '恢复后刷新资源库失败。',
        null,
      ),
    [runDesktopAction, syncSettingsSummary],
  )

  const loadBookContext = useCallback(
    async (book: BookRecord, targetPage: number) => {
      const seq = ++loadSeqRef.current
      pageSeqRef.current += 1
      activeBookRef.current = book
      pageIdxRef.current = targetPage
      setActiveBook(book)
      setPageIdx(targetPage)
      setActiveBlockId(null)
      resetCompanionConversation()
      setTranslations({})
      setEpubHtml(undefined)
      if (book.file_format.toLowerCase() === 'epub') setBilingualEnabled(false)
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
            nextBlocks = await ipc.getBookNativeBlocks(book.id, targetPage)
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

  const persistSettingsPatch = useCallback((patch: Partial<AppSettings>, errorFallback?: string) => {
    if (!appSettingsRef.current) return
    const payload: AppSettings = { ...appSettingsRef.current, ...patch }
    setAppSettingsState(payload)
    if (!desktopConnected) return
    void ipc.saveSettings(payload).catch((err: unknown) => {
      if (errorFallback) toast.error(ipcErrorMessage(err, errorFallback))
    })
  }, [desktopConnected, setAppSettingsState])

  const handleTypographyChange = useCallback((patch: Partial<ReaderTypography>) => {
    const next: ReaderTypography = { ...typographyRef.current, ...patch }
    typographyRef.current = next
    persistSettingsPatch({ typography: next }, '保存排版设置失败。')
  }, [persistSettingsPatch])

  const handleSetTheme = useCallback((next: ThemeMode) => { setTheme(next); persistSettingsPatch({ theme: next }) }, [persistSettingsPatch])
  const handleCycleTheme = useCallback(() => handleSetTheme(THEME_CYCLE[(THEME_CYCLE.indexOf(theme) + 1) % THEME_CYCLE.length]), [theme, handleSetTheme])
  const openBookInReader = useCallback((book: BookRecord) => { void loadBookContext(book, book.last_page_idx); setActiveNav('reader') }, [loadBookContext])

  const handleImportPath = useCallback(
    (filePath: string) =>
      runDesktopAction(async () => {
        const created = await ipc.importBook(filePath)
        setBooks((prev) => [created, ...prev.filter((b) => b.id !== created.id)])
        await loadBookContext(created, 0)
        setActiveNav('reader')
        toast.success(`已导入：${created.title}`)
      }, '导入文档失败。'),
    [runDesktopAction, loadBookContext],
  )

  const handleImportBook = useCallback(
    () =>
      runDesktopAction(
        async () => {
          const { open: openDialog } = await import('@tauri-apps/plugin-dialog')
          const selected = await openDialog({
            multiple: false,
            filters: [{ name: '文档', extensions: ['pdf', 'epub', 'png', 'jpg', 'jpeg', 'webp'] }],
          })
          if (!selected || Array.isArray(selected)) return
          await handleImportPath(selected)
        },
        '导入文档失败。',
        '浏览器预览模式：导入本地 PDF / EPUB / 图片需在桌面端执行。',
      ),
    [runDesktopAction, handleImportPath],
  )

  const handleToggleSplitPip = useCallback(() => {
    const current = activeBookRef.current
    if (current?.file_format.toLowerCase() === 'epub') {
      toast.info('EPUB 文档使用单栏阅读，无需分屏或画中画。')
      return
    }
    if (activeNavRef.current !== 'reader') {
      if (!current) return
      setActiveNav('reader')
    }
    handleTypographyChange({
      view_mode: typographyRef.current.view_mode === 'split' ? 'pip' : 'split',
    })
  }, [handleTypographyChange])

  const handleToggleBilingual = useCallback(() => {
    const current = activeBookRef.current
    if (current?.file_format.toLowerCase() === 'epub') {
      toast.info('EPUB 章节暂不支持交错双语模式。')
      return
    }
    if (!bilingualEnabled && blocks.length === 0) {
      toast.info('当前文档还没有可翻译的文本。扫描件需要先完成解析。')
      return
    }
    setBilingualEnabled((v) => !v)
  }, [bilingualEnabled, blocks.length])

  // Global macOS shortcuts: Cmd+K palette, Cmd+O import, Cmd+, settings, Cmd+\ split/PiP, Cmd+L companion
  useEffect(() => {
    const shortcuts: Record<string, () => void> = {
      k: () => setPaletteOpen((v) => !v),
      o: () => void handleImportBook(),
      ',': () => setActiveNav('settings'),
      '\\': () => handleToggleSplitPip(),
      l: () => { if (activeNavRef.current !== 'reader') setActiveNav('reader'); setCompanionOpen((v) => !v) },
    }
    function onKeyDown(e: KeyboardEvent) {
      if (!(e.metaKey || e.ctrlKey)) return
      const key = e.key.toLowerCase()
      const action = shortcuts[key]
      if (!action) return
      if ((key === '\\' || key === 'l') && activeNavRef.current !== 'reader' && !activeBookRef.current) return
      e.preventDefault()
      action()
    }
    window.addEventListener('keydown', onKeyDown)
    return () => window.removeEventListener('keydown', onKeyDown)
  }, [handleImportBook, handleToggleSplitPip])

  async function handleToggleOfflineLock(checked: boolean) {
    setOfflineLock(checked)
    if (!desktopConnected) return
    try {
      const persisted = await ipc.setOfflineLock(checked)
      setOfflineLock(persisted)
      if (appSettingsRef.current) {
        setAppSettingsState({
          ...appSettingsRef.current,
          service_hub: { ...appSettingsRef.current.service_hub, offline_lock: persisted },
        })
      }
    } catch (err: unknown) {
      setOfflineLock(!checked)
      toast.error(ipcErrorMessage(err, '更新离线锁失败。'))
    }
  }

  async function handleApplyPreset(presetId: PresetId) {
    if (presetId === 'custom') return
    if (!desktopConnected) {
      const current = appSettingsRef.current ?? createDefaultAppSettings(activePreset)
      syncSettingsSummary({ ...current, service_hub: applyPresetToConfig(current.service_hub, FALLBACK_PRESETS[presetId], presetId) })
      toast.success('已切换场景预设（预览模式）')
      return
    }
    await runSafe(async () => {
      const bundle = await ipc.getPresets()
      const current = appSettingsRef.current ?? (await ipc.getSettings())
      syncSettingsAndRefreshSetup(await ipc.saveSettings({ ...current, service_hub: applyPresetToConfig(current.service_hub, bundle[presetId], presetId) }))
      toast.success('已切换场景预设')
    }, '切换预设失败。')
  }

  const runSafe = async (fn: () => Promise<void>, errMsg: string) => {
    try {
      await fn()
    } catch (err: unknown) {
      toast.error(ipcErrorMessage(err, errMsg))
    }
  }

  const handleDeleteBook = (bookId: string) =>
    runSafe(async () => {
      if (desktopConnected) await ipc.deleteBook(bookId)
      setBooks((prev) => prev.filter((b) => b.id !== bookId))
      if (desktopConnected && activeBook?.id === bookId) {
        setActiveBook(null)
        setBlocks([])
        setToc([])
        setSnapshots([])
      }
      toast.success('已移除文档')
    }, '删除文档失败。')

  async function handleChangePage(nextPage: number) {
    const targetBook = activeBookRef.current
    const pageSeq = ++pageSeqRef.current
    pageIdxRef.current = nextPage
    setPageIdx(nextPage)
    if (!desktopConnected || !targetBook) return
    const targetBookId = targetBook.id
    void ipc.updateBookProgress(targetBookId, nextPage)
    setBooks((prev) =>
      prev.map((book) =>
        book.id === targetBookId
          ? { ...book, last_page_idx: nextPage, updated_at: Date.now() }
          : book,
      ),
    )
    setActiveBook((prev) =>
      prev && prev.id === targetBookId ? { ...prev, last_page_idx: nextPage } : prev,
    )
    void ipc.updateViewportPriority(targetBookId, [nextPage])
    const isEpub = targetBook.file_format === 'epub'
    const [snapsRes, chapterRes] = await Promise.allSettled([
      ipc.listPageSnapshots(targetBookId, nextPage),
      isEpub ? ipc.getEpubChapter(targetBookId, nextPage) : Promise.resolve(null),
    ])
    if (
      pageSeq !== pageSeqRef.current ||
      activeBookRef.current?.id !== targetBookId ||
      pageIdxRef.current !== nextPage
    ) {
      return
    }
    if (snapsRes.status === 'fulfilled') setSnapshots(snapsRes.value)
    if (isEpub) {
      if (chapterRes.status === 'fulfilled' && chapterRes.value) {
        setEpubHtml(chapterRes.value.html)
      } else if (chapterRes.status === 'rejected') {
        toast.error(ipcErrorMessage(chapterRes.reason, '读取 EPUB 章节失败。'))
      }
    }
  }

  const handleQuickRoutingOpenChange = useCallback(
    (isOpen: boolean) => {
      if (!isOpen || !desktopConnected) return
      void ipc
        .listProviders()
        .then((list) => {
          if (list.length > 0) {
            const customGateways = appSettingsRef.current?.service_hub.custom_cloud_gateways
            setProviders(resolveProvidersWithCustomGateways(list, customGateways))
          }
        })
        .catch(() => {})
    },
    [desktopConnected],
  )

  const resolveLatestSettingsForWrite = useCallback(async (): Promise<AppSettings | null> => {
    if (appSettingsRef.current) return appSettingsRef.current
    if (!desktopConnected) return createDefaultAppSettings(activePreset)
    try {
      const loaded = await ipc.getSettings()
      setAppSettingsState(loaded)
      return loaded
    } catch { return null }
  }, [activePreset, desktopConnected, setAppSettingsState])

  const handleQuickRouteUpdate = useCallback(async (capability: CapabilityId, nextRoute: CapabilityRoute) => {
    if (desktopConnected) setQuickRoutingSaving(true)
    try {
      const current = await resolveLatestSettingsForWrite()
      if (!current) { toast.error('当前配置尚未加载完成，请稍后重试。'); return }
      const nextHub =
        capability === 'ocr'
          ? { ...withSyncedOcrRoute(current.service_hub, nextRoute, ocrDescriptors), preset: 'custom' as const }
          : {
              ...current.service_hub, preset: 'custom' as const,
              routes: current.service_hub.routes.some((r) => r.capability === capability)
                ? current.service_hub.routes.map((r) => (r.capability === capability ? nextRoute : r))
                : [...current.service_hub.routes, nextRoute],
            }
      const nextSettings: AppSettings = { ...current, service_hub: nextHub }
      if (!desktopConnected) { syncSettingsSummary(nextSettings); return }
      syncSettingsAndRefreshSetup(await ipc.saveSettings(nextSettings))
    } catch (err: unknown) {
      toast.error(ipcErrorMessage(err, '更新能力路由失败。'))
    } finally {
      if (desktopConnected) setQuickRoutingSaving(false)
    }
  }, [desktopConnected, ocrDescriptors, resolveLatestSettingsForWrite, syncSettingsAndRefreshSetup, syncSettingsSummary])

  const handleTranslationTargetLangChange = useCallback(async (nextLang: string) => {
    const normalized = nextLang.trim() || 'auto'
    translationTargetLangRef.current = normalized
    setTranslations({})
    const current = await resolveLatestSettingsForWrite()
    if (!current) { toast.error('当前配置尚未加载完成，请稍后重试。'); return }
    const nextSettings: AppSettings = { ...current, service_hub: { ...current.service_hub, translation_target_lang: normalized } }
    setAppSettingsState(nextSettings)
    if (!desktopConnected) return
    await runSafe(async () => syncSettingsSummary(await ipc.saveSettings(nextSettings)), '保存翻译目标语言失败。')
  }, [desktopConnected, resolveLatestSettingsForWrite, setAppSettingsState, syncSettingsSummary])

  const handleRequestTranslateVisible = useCallback(
    async (visibleBlocks: ParsedBlockRow[]): Promise<boolean> => {
      const targetBook = activeBookRef.current
      if (!desktopConnected || !targetBook || visibleBlocks.length === 0) return false
      const targetBookId = targetBook.id
      const requestedTargetLang = translationTargetLangRef.current || 'auto'
      const requestedRouteKey = lastTranslationRouteKeyRef.current
      const pendingKeyFor = (blockId: string) =>
        `${targetBookId}::${requestedTargetLang}::${requestedRouteKey}::${blockId}`
      const blocksToTranslate = visibleBlocks.filter(
        (b) => !inFlightTranslationKeysRef.current.has(pendingKeyFor(b.id)),
      )
      if (blocksToTranslate.length === 0) return true
      const claimedKeys = blocksToTranslate.map((b) => pendingKeyFor(b.id))
      for (const k of claimedKeys) inFlightTranslationKeysRef.current.add(k)
      try {
        const res = await ipc.translateBlocks(
          targetBookId,
          blocksToTranslate.map((b) => ({ block_id: b.id, page_idx: b.page_idx, text: b.text })),
          'auto',
          requestedTargetLang,
        )
        if (
          activeBookRef.current?.id !== targetBookId ||
          translationTargetLangRef.current !== requestedTargetLang ||
          lastTranslationRouteKeyRef.current !== requestedRouteKey
        ) {
          return false
        }
        setTranslations((prev) => {
          const next = { ...prev }
          for (const item of res) next[item.block_id] = item
          return next
        })
        return true
      } catch (err: unknown) {
        toast.error(ipcErrorMessage(err, '翻译请求失败。'))
        return false
      } finally {
        for (const k of claimedKeys) inFlightTranslationKeysRef.current.delete(k)
      }
    },
    [desktopConnected],
  )

  async function handleSendCompanion(
    question: string, thinkingMode: 'default' | 'enabled' | 'disabled',
    opts?: { selectedText?: string | null; imageBase64?: string | null; imageMediaType?: string | null },
  ) {
    setCompanionError(null)
    const effectiveSelection = opts && 'selectedText' in opts ? opts.selectedText ?? null : attachedSelection
    const effectiveImageBase64 = opts && 'imageBase64' in opts ? opts.imageBase64 ?? null : attachedRegionImage
    const effectiveImageMediaType = opts && 'imageMediaType' in opts ? opts.imageMediaType ?? null : effectiveImageBase64 ? 'image/png' : null
    lastCompanionRequestRef.current = {
      question, thinkingMode, selectedText: effectiveSelection,
      imageBase64: effectiveImageBase64, imageMediaType: effectiveImageMediaType, pageIndex: pageIdxRef.current,
    }
    const userMsg: CompanionMessage = { id: `u_${Date.now()}`, role: 'user', content: question }
    if (!desktopConnected) {
      setCompanionMessages((prev) => [...prev, userMsg])
      setCompanionError('浏览器预览模式：伴读问答需在桌面端连接模型后使用。')
      return
    }
    const streamMsgId = `s_${Date.now()}`
    activeStreamMsgIdRef.current = streamMsgId
    streamBufRef.current = { content: '', reasoning: '', raf: null }
    setCompanionMessages((prev) => [...prev, userMsg, { id: streamMsgId, role: 'assistant', content: '', streaming: true }])
    setCompanionLoading(true)
    try {
      const reply = await ipc.askCompanion({
        book_id: activeBook?.id ?? null, conversation_id: conversationId, question,
        selected_text: effectiveSelection, image_base64: effectiveImageBase64,
        image_media_type: effectiveImageMediaType, thinking_mode: thinkingMode,
      })
      activeStreamMsgIdRef.current = null
      setConversationId(reply.conversation_id)
      setAttachedSelection(null)
      setAttachedRegionLabel(null)
      setAttachedRegionImage(null)
      setCompanionMessages((prev) =>
        prev.map((m) =>
          m.id === streamMsgId
            ? { id: reply.message_id, role: 'assistant', content: reply.content, reasoning_content: reply.reasoning_content, citations: reply.citations, invalid_refs: reply.invalid_refs, model: reply.model, streaming: false }
            : m,
        ),
      )
      if (activeBook) void ipc.listConversations(activeBook.id).then(setConversations).catch(() => {})
    } catch (err: unknown) {
      activeStreamMsgIdRef.current = null
      setCompanionMessages((prev) => prev.filter((m) => m.id !== streamMsgId))
      setCompanionError(ipcErrorMessage(err, '伴读问答失败。'))
    } finally {
      setCompanionLoading(false)
    }
  }

  const handleSelectConversation = (convId: string) => {
    setConversationId(convId)
    setCompanionError(null)
    if (!desktopConnected) return
    return runSafe(async () => {
      const rows = await ipc.listMessages(convId)
      setCompanionMessages(
        rows.map((r) => {
          let citations: CitationCandidate[] = []
          try { citations = JSON.parse(r.citations_json) as CitationCandidate[] } catch { citations = [] }
          return { id: r.id, role: r.role === 'user' ? 'user' : 'assistant', content: r.content, reasoning_content: r.reasoning_content, citations }
        }),
      )
    }, '读取历史对话失败。')
  }

  const handleDeleteConversation = (convId: string) =>
    runDesktopAction(
      async () => {
        await ipc.deleteConversation(convId)
        setConversations((prev) => prev.filter((c) => c.id !== convId))
        if (conversationId === convId) {
          setConversationId(null)
          setCompanionMessages([])
        }
        toast.success('已删除对话')
      },
      '删除对话失败。',
      null,
    )

  const handleSaveExcerptSelection = (text: string, block: ParsedBlockRow) => {
    if (!activeBook) return
    const now = Date.now()
    const draft: ExcerptRecord = {
      id: desktopConnected ? '' : `exc_${now}`,
      book_id: activeBook.id,
      page_idx: block.page_idx,
      block_id: block.id,
      bbox_json: block.bbox_json,
      quote_text: text,
      note_text: '',
      color: 'amber',
      created_at: now,
      updated_at: now,
    }
    return runSafe(async () => {
      const saved = desktopConnected ? await ipc.saveExcerpt(draft) : draft
      setExcerpts((prev) => [saved, ...prev])
      toast.success('已保存摘录')
    }, '保存摘录失败。')
  }

  const handleSaveExcerptNote = (exc: ExcerptRecord, noteText: string) =>
    runSafe(async () => {
      const updated: ExcerptRecord = { ...exc, note_text: noteText, updated_at: Date.now() }
      const saved = desktopConnected ? await ipc.saveExcerpt(updated) : updated
      setExcerpts((prev) => prev.map((e) => (e.id === exc.id ? saved : e)))
      toast.success('已保存备注')
    }, '保存备注失败。')

  const handleDeleteExcerpt = (excerptId: string) =>
    runSafe(async () => {
      if (desktopConnected) await ipc.deleteExcerpt(excerptId)
      setExcerpts((prev) => prev.filter((e) => e.id !== excerptId))
      toast.success('已删除摘录')
    }, '删除摘录失败。')

  const handleExportExcerpts = (bookId: string | null) =>
    runDesktopAction(async () => {
      const { save: saveDialog } = await import('@tauri-apps/plugin-dialog')
      const targetBook = bookId ? books.find((b) => b.id === bookId) : undefined
      const safeName = targetBook
        ? `${targetBook.title.replace(/[/\\:*?"<>|]/g, '_').slice(0, 64)}-excerpts.md`
        : 'folio-excerpts.md'
      const outputPath = await saveDialog({ defaultPath: safeName, filters: [{ name: 'Markdown', extensions: ['md'] }] })
      if (!outputPath) return
      const count = await ipc.exportExcerptsToFile(bookId, outputPath)
      toast.success(`已导出 ${count} 条摘录至本地文件`)
    }, '导出摘录失败。')

  async function handleLookupWord(word: string) {
    const cleaned = cleanLookupPhrase(word)
    if (!cleaned) return
    setDictState({ open: true, query: cleaned, loading: true, result: null, error: null })
    if (!desktopConnected) {
      setDictState({ open: true, query: cleaned, loading: false, result: null, error: null })
      return
    }
    try {
      setDictState({ open: true, query: cleaned, loading: false, result: await ipc.lookupWord(cleaned), error: null })
    } catch (err: unknown) {
      setDictState({ open: true, query: cleaned, loading: false, result: null, error: ipcErrorMessage(err, '查词失败。') })
    }
  }

  function jumpToBookLocation(bookId: string | null | undefined, targetPage: number, blockId: string | null, forceReaderNav: boolean) {
    const targetBook = bookId ? books.find((b) => b.id === bookId) : undefined
    if (targetBook && activeBook?.id !== targetBook.id) {
      void loadBookContext(targetBook, targetPage).then(() => setActiveBlockId(blockId))
      setActiveNav('reader')
      return
    }
    void handleChangePage(targetPage)
    setActiveBlockId(blockId)
    if (forceReaderNav) setActiveNav('reader')
  }

  const handleJumpToCitation = (cite: CitationCandidate) =>
    jumpToBookLocation(cite.book_id, cite.page_idx, cite.block_id, false)

  const handleJumpToExcerpt = (exc: ExcerptRecord) =>
    jumpToBookLocation(exc.book_id, exc.page_idx, exc.block_id ?? null, true)

  async function handleReparsePage(tier: ParseTier, overrideProviderId?: string | null) {
    const book = activeBookRef.current
    const targetPage = pageIdxRef.current
    if (!book) {
      toast.info('请先打开文档')
      return
    }
    const targetBookId = book.id
    if (book.file_format.toLowerCase() === 'epub') {
      toast.info('EPUB 文档已直接索引，无需重排。')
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
      const res = overrideProviderId
        ? await ipc.reparsePage(targetBookId, targetPage, tier, mode, overrideProviderId)
        : await ipc.reparsePage(targetBookId, targetPage, tier, mode)
      if (activeBookRef.current?.id === targetBookId) {
        setBlocks((prev) => {
          const staleIds = new Set(prev.filter((b) => b.page_idx === targetPage).map((b) => b.id))
          if (staleIds.size > 0) {
            setTranslations((prevTr) => {
              let changed = false
              const nextTr = { ...prevTr }
              for (const id of staleIds) if (id in nextTr) { delete nextTr[id]; changed = true }
              return changed ? nextTr : prevTr
            })
          }
          return [...prev.filter((b) => b.page_idx !== targetPage), ...res.blocks]
        })
        if (pageIdxRef.current === targetPage) setSnapshots(res.snapshots)
      }
      try {
        const loadedBooks = await ipc.listBooks()
        setBooks(loadedBooks)
        const updated = loadedBooks.find((item) => item.id === targetBookId)
        if (updated && activeBookRef.current?.id === targetBookId) setActiveBook(updated)
      } catch {
        const patch = { parse_tier: res.tier, engine_id: res.engine_id }
        setActiveBook((prev) => (prev && prev.id === targetBookId ? { ...prev, ...patch } : prev))
        setBooks((prev) => prev.map((item) => (item.id === targetBookId ? { ...item, ...patch } : item)))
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
    if (cropBase64) toast.success('已截取框选区域，可输入问题提问')
  }

  function canRerunQuickCapability(cap: CapabilityId): boolean {
    if (activeNav !== 'reader' || !activeBook) return false
    const isEpub = activeBook.file_format.toLowerCase() === 'epub'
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
        await handleReparsePage(normalizeTierForEngine(providerId, baseTier, ocrDescriptors), providerId)
      } else if (cap === 'translation') {
        const currentPageBlocks = blocks.filter((b) => b.page_idx === pageIdxRef.current)
        if (currentPageBlocks.length === 0) { toast.info('当前页暂无可翻译文本块。'); return }
        const pageBlockIds = new Set(currentPageBlocks.map((b) => b.id))
        setTranslations((prev) => { const next = { ...prev }; for (const id of pageBlockIds) delete next[id]; return next })
        if (!bilingualEnabled) setBilingualEnabled(true)
        await handleRequestTranslateVisible(currentPageBlocks)
      } else if (cap === 'dictionary') {
        if (dictState.query.trim()) await handleLookupWord(dictState.query)
      } else if (cap !== 'postprocess') {
        const lastReq = lastCompanionRequestRef.current
        if (!lastReq) { toast.info('暂无可重新执行的伴读提问。'); return }
        setCompanionOpen(true)
        await handleSendCompanion(lastReq.question, lastReq.thinkingMode, {
          selectedText: lastReq.selectedText, imageBase64: lastReq.imageBase64, imageMediaType: lastReq.imageMediaType,
        })
      }
    } finally {
      setRerunningCapabilities((prev) => ({ ...prev, [cap]: false }))
    }
  }

  const autoRerunCapabilities: CapabilityId[] = activeNav === 'reader' && activeBook && bilingualEnabled ? ['translation'] : []
  const section = SECTION_EMPTY_STATES[activeNav]
  const ThemeIcon = THEME_ICONS[theme]
  const ocrRoute = appSettings?.service_hub?.routes?.find((r) => r.capability === 'ocr')
  const isOcrDisabled = ocrRoute ? !ocrRoute.enabled || ocrRoute.target === 'disabled' : false
  const activeOcrProviderId = useMemo(
    () => (isOcrDisabled ? null : ocrRoute?.enabled && ocrRoute.provider_id ? ocrRoute.provider_id : setupStatus?.local_ocr === false ? 'paddleocr_vl' : 'mineru_local'),
    [isOcrDisabled, ocrRoute, setupStatus],
  )
  const activeOcrDescriptor = useMemo(
    () => (isOcrDisabled ? DISABLED_OCR_DESCRIPTOR : getOcrEngineDescriptor(activeOcrProviderId, ocrDescriptors)),
    [isOcrDisabled, activeOcrProviderId, ocrDescriptors],
  )
  const activeOcrEngine: ActiveOcrEngine = isOcrDisabled ? 'other'
    : appSettings?.service_hub
      ? hasLocalMineruOcrRoute(appSettings.service_hub) ? 'mineru_local' : hasLocalOvisOcrRoute(appSettings.service_hub) ? 'ovis_ocr3' : 'other'
      : setupStatus?.local_ocr === false ? 'other' : 'mineru_local'
  const setupNeeded = Boolean(setupStatus && activeOcrEngine === 'mineru_local' && !setupStatus.runtime.runtime_ready)
  const bookExcerpts = useMemo(() => (activeBook ? excerpts.filter((e) => e.book_id === activeBook.id) : []), [activeBook, excerpts])
  const activeBookFileUrl = useMemo(
    () => (activeBook ? `folio://localhost/${encodeURIComponent(activeBook.id)}/source.${activeBook.file_format}` : null),
    [activeBook],
  )
  const effectiveServiceHubConfig = useMemo(
    () => appSettings?.service_hub ?? { ...createDefaultAppSettings(activePreset).service_hub, offline_lock: offlineLock },
    [appSettings, activePreset, offlineLock],
  )
  const translationRouteKey = `${computeTranslationRouteKey(appSettings)}::v${translationRouteVersion}`

  return (
    <TooltipProvider>
      <div className="flex h-full w-full flex-col bg-canvas text-ink">
        {/* Top macOS Overlay Titlebar (streamlined; device baseline moved into Settings) */}
        <header data-tauri-drag-region className="flex h-11 shrink-0 items-center justify-between border-b border-hairline bg-surface pl-[76px] pr-3">
          <div className="flex items-center gap-2.5" data-tauri-drag-region>
            <span className="text-[13px] font-semibold tracking-tight text-ink">{APP_TITLE}</span>
            <span className="h-3.5 w-px bg-hairline" aria-hidden="true" />
            <span className="text-xs text-ink-secondary">{section.heading}</span>
          </div>

          <div className="flex items-center gap-2">
            <QuickRoutingPopover
              config={effectiveServiceHubConfig} providers={providers} ocrDescriptors={ocrDescriptors}
              offlineLock={offlineLock} saving={quickRoutingSaving}
              onOpenChange={handleQuickRoutingOpenChange} onUpdateRoute={handleQuickRouteUpdate}
              onRerunCapability={handleRerunQuickCapability} canRerunCapability={canRerunQuickCapability}
              rerunningCapabilities={{
                ...rerunningCapabilities,
                ocr: Boolean(rerunningCapabilities.ocr || reparsing),
                chat: Boolean(rerunningCapabilities.chat || companionLoading),
                vision_qa: Boolean(rerunningCapabilities.vision_qa || companionLoading),
                embedding: Boolean(rerunningCapabilities.embedding || companionLoading),
                reranker: Boolean(rerunningCapabilities.reranker || companionLoading),
                dictionary: Boolean(rerunningCapabilities.dictionary || dictState.loading),
              }}
              autoRerunCapabilities={autoRerunCapabilities}
              onOpenDetailedSettings={() => openSettings('routing')}
            />

            <Badge tone={activeCloudCount > 0 ? 'amber' : 'neutral'} data-testid="cloud-count-badge">
              {STATUS_COPY.activeCloudBadge(activeCloudCount)}
            </Badge>

            <div className="flex items-center gap-1.5 rounded-full border border-hairline bg-surface-elevated px-2.5 py-0.5">
              {offlineLock ? <Lock className="h-3 w-3 text-status-ok" aria-hidden="true" /> : <LockOpen className="h-3 w-3 text-ink-muted" aria-hidden="true" />}
              <span className={cn('whitespace-nowrap text-[11px] font-medium', offlineLock ? 'text-status-ok' : 'text-ink-secondary')} data-testid="offline-lock-status">
                {offlineLock ? STATUS_COPY.offlineLockOn : STATUS_COPY.offlineLockOff}
              </span>
              <Switch aria-label={STATUS_COPY.offlineLockToggle} checked={offlineLock} onCheckedChange={handleToggleOfflineLock} />
            </div>

            <Tooltip content={`切换外观（当前：${THEME_LABELS[theme]}）`} side="bottom">
              <Button variant="ghost" size="sm" onClick={handleCycleTheme} aria-label={`切换外观（当前：${THEME_LABELS[theme]}）`} data-testid="theme-toggle">
                <ThemeIcon className="h-3.5 w-3.5" aria-hidden="true" /><span>{THEME_LABELS[theme]}</span>
              </Button>
            </Tooltip>
          </div>
        </header>

        {/* Body: 48px Minimal Left Rail + Main Workspace */}
        <div className="flex min-h-0 flex-1">
          <nav aria-label="主导航" className="flex w-12 shrink-0 flex-col items-center justify-between border-r border-hairline bg-surface py-2">
            <div className="flex flex-col items-center gap-1">
              {NAV_ITEMS.map((item) => {
                const Icon = NAV_ICONS[item.id]
                const isActive = activeNav === item.id
                return (
                  <Tooltip key={item.id} content={item.label} side="right">
                    <button
                      type="button" onClick={() => setActiveNav(item.id)} aria-label={item.label} aria-current={isActive ? 'page' : undefined}
                      className={cn(
                        'relative flex h-9 w-9 cursor-pointer items-center justify-center rounded-md border transition-colors focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-accent-blue',
                        isActive ? 'border-accent-blue-border bg-accent-blue-soft font-semibold text-accent-blue' : 'border-transparent text-ink-muted hover:bg-surface-elevated hover:text-ink',
                      )}
                    >
                      {isActive && <span aria-hidden="true" className="absolute -left-1.5 bottom-1.5 top-1.5 w-0.5 rounded-full bg-accent-blue" />}
                      <Icon className="h-4 w-4" strokeWidth={isActive ? 2.1 : 1.75} aria-hidden="true" />
                      {item.id === 'settings' && updateInfo?.has_update && (
                        <span data-testid="nav-settings-update-dot" aria-label={`发现新版本 ${updateInfo.latest_tag}`} className="absolute right-1.5 top-1.5 h-2 w-2 rounded-full bg-amber-highlight" />
                      )}
                    </button>
                  </Tooltip>
                )
              })}
            </div>
          </nav>

          <main
            className={cn(
              'flex min-w-0 flex-1 flex-col',
              activeNav === 'reader' ? 'overflow-hidden p-0' : activeNav === 'settings' ? 'overflow-hidden px-5 pt-4 md:px-6' : 'folio-scroll overflow-y-auto px-5 py-4 md:px-6',
            )}
          >
            {ipcNotice && (
              <div role="alert" className={cn('flex items-center justify-between rounded-md border border-amber-highlight/40 bg-amber-soft px-3.5 py-2 text-xs text-ink', activeNav === 'reader' ? 'm-3 mb-0' : 'mb-4')}>
                <span>{ipcNotice}</span>
                <button type="button" onClick={() => setIpcNotice(null)} className="ml-3 cursor-pointer text-[11px] text-ink-secondary hover:text-ink">关闭</button>
              </div>
            )}

            {activeNav === 'library' ? (
              <LibraryView
                books={books} activeBookId={activeBook?.id ?? null} desktopConnected={desktopConnected}
                activePreset={activePreset} activeOcrEngine={activeOcrEngine} activeOcrProviderId={activeOcrProviderId ?? undefined}
                ocrDescriptors={ocrDescriptors} mineruReachable={mineruReachable} ovisOcr3Installed={ovisOcr3Installed}
                setupNeeded={setupNeeded} hasConfiguredCloudKey={hasConfiguredCloudKey}
                onImport={() => void handleImportBook()} onImportPath={handleImportPath}
                onOpenBook={openBookInReader} onDeleteBook={(id) => void handleDeleteBook(id)}
                onOpenSettings={openSettings} onOpenSetup={() => setSetupOpen(true)}
                onDragDropNotice={(msg) => toast.info(msg)}
              />
            ) : (
              <Suspense fallback={null}>
                {activeNav === 'settings' ? (
                  <ServiceHub
                    offlineLock={offlineLock} initialTab={settingsTab} initialProviderId={settingsProviderId}
                    typography={typography} ocrDescriptors={ocrDescriptors} appVersion={appVersion}
                    updateInfo={updateInfo} updateProgress={updateProgress} updateChecking={updateChecking}
                    updateInstalling={updateInstalling} updateError={updateError}
                    onCheckUpdate={() => handleCheckUpdate({ silent: false })}
                    onInstallUpdate={(tag) => handleInstallUpdate(tag)} onOpenReleasePage={handleOpenReleasePage}
                    onOfflineLockChange={handleToggleOfflineLock} onOfflineLockSync={setOfflineLock}
                    onActiveCloudCountChange={setInfoCloudCount} onTypographyChange={handleTypographyChange}
                    onSettingsLoaded={syncSettingsAndRefreshSetup} onSettingsChange={syncSettingsAndRefreshSetup}
                    onProvidersChanged={(nextProviders, nextDescriptors) => {
                      setProviders(nextProviders)
                      if (nextDescriptors && nextDescriptors.length > 0) setOcrDescriptors(nextDescriptors)
                    }}
                    onSecretsChanged={() => void refreshChatModelConfigured(appSettingsRef.current ?? undefined)}
                    onLibraryRestored={() => void refreshWorkspaceAfterRestore()}
                    onMineruHealthChange={(health) => setMineruReachable(health.reachable)}
                    onModelsChanged={() => { void refreshSetupStatus(); void refreshOvisOcr3Installed() }}
                    setupNeeded={setupNeeded} onOpenSetup={() => setSetupOpen(true)}
                  />
                ) : activeNav === 'reader' ? (
                  <ReaderView
                    book={activeBook} pageIdx={pageIdx} blocks={blocks} toc={toc} excerpts={bookExcerpts}
                    snapshots={snapshots} nativePdfAvailable={nativePdfAvailable} fileUrl={activeBookFileUrl}
                    epubHtml={epubHtml} effectiveTheme={effectiveTheme} ocrDescriptor={activeOcrDescriptor}
                    defaultParseTier={appSettings?.service_hub?.default_parse_tier}
                    packChoice={activeOcrEngine === 'mineru_local' ? (appSettings?.setup?.pack_choice ?? setupStatus?.setup.pack_choice ?? 'recommended') : undefined}
                    translations={translations} bilingualEnabled={bilingualEnabled}
                    translationTargetLang={translationTargetLang} translationRouteKey={translationRouteKey}
                    typography={typography} companionOpen={companionOpen} reparsing={reparsing}
                    activeBlockId={activeBlockId} searchTrigger={searchTrigger} dictState={dictState}
                    onChangePage={(p) => void handleChangePage(p)}
                    onSelectBlock={(b) => { setActiveBlockId(b.id); if (b.page_idx !== pageIdx) void handleChangePage(b.page_idx) }}
                    onToggleBilingual={handleToggleBilingual}
                    onTranslationTargetLangChange={(lang) => void handleTranslationTargetLangChange(lang)}
                    onTypographyChange={handleTypographyChange} onToggleCompanion={() => setCompanionOpen((v) => !v)}
                    onReparsePage={(tier) => void handleReparsePage(tier)}
                    onRequestTranslateVisible={handleRequestTranslateVisible}
                    onAskSelection={(text, block) => { setAttachedSelection(text); if (block) setActiveBlockId(block.id); setCompanionOpen(true) }}
                    onSaveExcerptSelection={(text, block) => void handleSaveExcerptSelection(text, block)}
                    onLookupWord={(w) => void handleLookupWord(w)}
                    onCloseDict={() => setDictState((s) => ({ ...s, open: false }))}
                    onExplainWordWithCompanion={(word) => {
                      setDictState((s) => ({ ...s, open: false }))
                      setAttachedSelection(word)
                      setCompanionOpen(true)
                      void handleSendCompanion(`解释词语「${word}」在当前学术语境中的含义。`, 'default', { selectedText: word })
                    }}
                    onRegionSelect={handleRegionSelect} onJumpToExcerpt={handleJumpToExcerpt}
                    onBackToLibrary={() => setActiveNav('library')}
                    companionSlot={
                      companionOpen ? (
                        <Suspense fallback={null}>
                          <CompanionPanel
                            bookTitle={activeBook?.title ?? null} messages={companionMessages} loading={companionLoading}
                            error={companionError} attachedSelection={attachedSelection} attachedRegionLabel={attachedRegionLabel}
                            conversations={conversations} activeConversationId={conversationId}
                            modelConfigured={chatModelConfigured} activeModelLabel={chatModelLabel}
                            onClearSelection={() => { setAttachedSelection(null); setAttachedRegionLabel(null); setAttachedRegionImage(null) }}
                            onSend={(q, mode) => handleSendCompanion(q, mode)} onJumpToCitation={handleJumpToCitation}
                            onNewConversation={resetCompanionConversation}
                            onSelectConversation={(id) => void handleSelectConversation(id)}
                            onDeleteConversation={(id) => void handleDeleteConversation(id)}
                            onOpenSettings={() => openSettings('providers')} onClose={() => setCompanionOpen(false)}
                          />
                        </Suspense>
                      ) : undefined
                    }
                  />
                ) : (
                  <ExcerptsView
                    excerpts={excerpts} books={books} onJumpToExcerpt={handleJumpToExcerpt}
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
              onCycleTheme={handleCycleTheme} onSetTheme={handleSetTheme}
              onApplyPreset={(preset) => void handleApplyPreset(preset)}
              onToggleFont={() => handleTypographyChange({ font_family: typographyRef.current.font_family === 'sans' ? 'serif' : 'sans' })}
              onReparseCurrentPage={() =>
                void handleReparsePage(
                  isOcrDisabled
                    ? DISABLED_OCR_DESCRIPTOR.default_tier
                    : normalizeTierForEngine(activeOcrProviderId, appSettingsRef.current?.service_hub.default_parse_tier ?? 'standard', ocrDescriptors),
                )
              }
              onSearchDocument={() => {
                if (activeBook) { setActiveNav('reader'); setSearchTrigger((n) => n + 1) }
                else toast.info('请先从资源库打开文档')
              }}
            />
          </Suspense>
        )}

        {setupOpen && setupStatus && appSettings && (
          <Suspense fallback={null}>
            <SetupDialog
              open={setupOpen} status={setupStatus} settings={appSettings} offlineLock={offlineLock}
              onOpenChange={setSetupOpen} onStatusChange={applySetupStatus} onSettingsChange={syncSettingsSummary}
            />
          </Suspense>
        )}

        <Toaster position="bottom-right" theme={effectiveTheme} richColors closeButton />
      </div>
    </TooltipProvider>
  )
}

export default App

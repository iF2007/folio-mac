import {
  BookOpen, ChevronDown, ChevronLeft, ChevronRight, ChevronUp, Copy, Crop,
  Highlighter, Languages, ListTree, Loader2, Maximize2, MessageSquareText,
  Minimize2, MoreHorizontal, RefreshCw,
} from 'lucide-react'
import { useCallback, useEffect, useMemo, useRef, useState } from 'react'
import { Group, Panel, Separator } from 'react-resizable-panels'
import { toast } from 'sonner'
import { Badge } from '@/components/ui/badge'
import { Button } from '@/components/ui/button'
import { Dialog, DialogContent, DialogDescription, DialogTitle } from '@/components/ui/dialog'
import { EmptyState } from '@/components/ui/empty-state'
import { Popover, PopoverContent, PopoverTrigger } from '@/components/ui/popover'
import { SegmentedControl } from '@/components/ui/segmented-control'
import { Select } from '@/components/ui/select'
import { Switch } from '@/components/ui/switch'
import { Tabs, TabsList, TabsPanel, TabsTab } from '@/components/ui/tabs'
import { Tooltip } from '@/components/ui/tooltip'
import { extractBlockLatex, formatBlockCopy, formatPageBlocks, type PageCopyFormat } from '@/lib/blockCopy'
import { FONT_LABELS, getTierMeta, SECTION_EMPTY_STATES, TRANSLATION_TARGET_LANGS, VIEW_MODE_LABELS } from '@/lib/copy'
import {
  cleanLookupPhrase, ipc, ipcErrorMessage, isTauriRuntime, normalizeParseTier, OVIS_OCR3_PROVIDER_ID,
  type BookRecord, type ExcerptRecord, type MinerUPackChoice, type NormalizedRect, type OcrEngineDescriptor,
  type ParsedBlockRow, type ParseTier, type PdfTocEntry, type ReaderTypography, type SnapshotMeta,
  type TranslateBlockResult, type ViewMode,
} from '@/lib/ipc'
import { getOcrEngineDescriptor, getParseProfileOption, normalizeTierForEngine } from '@/lib/ocrEngines'
import { cn } from '@/lib/utils'
import { DictPopover, type DictLookupResult } from './DictPopover'
import { EpubSandbox } from './EpubSandbox'
import { OriginalPdfPane } from './OriginalPdfPane'
import { ReflowPane } from './ReflowPane'

interface ReaderViewProps {
  book: BookRecord | null
  pageIdx: number
  blocks: ParsedBlockRow[]
  toc: PdfTocEntry[]
  excerpts: ExcerptRecord[]
  snapshots: SnapshotMeta[]
  nativePdfAvailable: boolean
  fileUrl: string | null
  epubHtml?: string
  effectiveTheme?: 'dark' | 'light'
  packChoice?: MinerUPackChoice
  ocrDescriptor?: OcrEngineDescriptor
  defaultParseTier?: ParseTier
  translations: Record<string, TranslateBlockResult>
  bilingualEnabled: boolean
  translationTargetLang?: string
  translationRouteKey?: string
  typography: ReaderTypography
  companionOpen: boolean
  reparsing?: boolean
  activeBlockId: string | null
  searchTrigger?: number
  dictState: {
    open: boolean
    query: string
    loading: boolean
    result: DictLookupResult | null
    error: string | null
  }
  onChangePage: (pageIdx: number) => void
  onSelectBlock: (block: ParsedBlockRow) => void
  onToggleBilingual: () => void
  onTranslationTargetLangChange?: (lang: string) => void
  onTypographyChange: (patch: Partial<ReaderTypography>) => void
  onToggleCompanion: () => void
  onReparsePage: (tier: ParseTier) => void
  onRequestTranslateVisible: (blocks: ParsedBlockRow[]) => void | Promise<boolean | void>
  onAskSelection: (text: string, block?: ParsedBlockRow) => void
  onSaveExcerptSelection: (text: string, block: ParsedBlockRow) => void
  onLookupWord: (word: string) => void
  onCloseDict: () => void
  onExplainWordWithCompanion: (word: string) => void
  onRegionSelect?: (rect: NormalizedRect, pageIdx: number, cropBase64?: string) => void
  onJumpToExcerpt: (exc: ExcerptRecord) => void
  onBackToLibrary: () => void
  companionSlot?: React.ReactNode
}

function TocTree({ items, depth = 0, onNavigate }: { items: ReadonlyArray<PdfTocEntry>; depth?: number; onNavigate: (pageIdx: number) => void }) {
  if (depth > 12 || items.length === 0) return null
  return (
    <ul className="space-y-0.5">
      {items.map((item, i) => (
        <li key={`${depth}-${i}-${item.title}`}>
          <button
            type="button"
            disabled={typeof item.page_idx !== 'number'}
            onClick={() => typeof item.page_idx === 'number' && onNavigate(item.page_idx)}
            style={{ paddingLeft: `${8 + Math.min(depth, 6) * 12}px` }}
            className="flex w-full cursor-pointer items-center justify-between rounded py-1.5 pr-2 text-left text-ink-secondary hover:bg-surface-elevated hover:text-ink disabled:cursor-default disabled:opacity-60"
          >
            <span className="truncate">{item.title}</span>
            {typeof item.page_idx === 'number' && (
              <span className="ml-2 shrink-0 text-[10px] text-ink-muted tabular-nums">{item.page_idx + 1}</span>
            )}
          </button>
          {item.children?.length ? <TocTree items={item.children} depth={depth + 1} onNavigate={onNavigate} /> : null}
        </li>
      ))}
    </ul>
  )
}

const activeToggleClass = (active: boolean, extra?: string) =>
  cn(
    'border',
    extra,
    active
      ? 'border-accent-blue-border bg-accent-blue-soft font-semibold text-accent-blue hover:bg-accent-blue-soft hover:text-accent-blue'
      : 'border-transparent',
  )

const TYPOGRAPHY_SLIDERS = [
  { key: 'font_size_px', label: '字号', min: 13, max: 22, step: 1, format: (v: number) => `${v} px` },
  { key: 'line_height', label: '行高', min: 1.4, max: 2.1, step: 0.05, format: (v: number) => v.toFixed(2) },
  { key: 'measure_ch', label: '栏宽', min: 52, max: 88, step: 2, format: (v: number) => `${v} ch` },
] as const

const VIEW_MODES: ReadonlyArray<ViewMode> = ['original', 'split', 'pip', 'reflow']
const FONT_FAMILIES = ['sans', 'serif'] as const

function ToolbarTooltipButton({
  tooltip, ariaLabel, pressed, disabled, active, onClick, children,
}: {
  tooltip: string; ariaLabel: string; pressed?: boolean; disabled?: boolean; active?: boolean
  onClick: () => void; children: React.ReactNode
}) {
  return (
    <Tooltip content={tooltip} side="bottom">
      <Button
        size="sm" variant="ghost" aria-label={ariaLabel} aria-pressed={pressed} disabled={disabled}
        onClick={onClick} className={active !== undefined ? activeToggleClass(active) : undefined}
      >
        {children}
      </Button>
    </Tooltip>
  )
}

const PAGE_COPY_ITEMS: ReadonlyArray<{ format: PageCopyFormat; label: string; copyLabel: string }> = [
  { format: 'plain', label: '复制本页纯文本', copyLabel: '本页纯文本' },
  { format: 'markdown', label: '复制本页 Markdown', copyLabel: '本页 Markdown' },
  { format: 'bilingual', label: '复制本页双语', copyLabel: '本页双语' },
  { format: 'latex', label: '复制本页公式 LaTeX', copyLabel: '本页公式 LaTeX' },
]

export const MIN_COMPANION_WIDTH = 260
export const DEFAULT_COMPANION_WIDTH = 340
export const MAX_COMPANION_WIDTH = 720
export const MIN_READER_MAIN_WIDTH = 320
export const DRAWER_WIDTH = 256
export const COMPANION_WIDTH_STORAGE_KEY = 'folio:companion-width'

export function computeMaxCompanionWidth(containerWidthPx: number, drawerOpen = false): number {
  if (!Number.isFinite(containerWidthPx) || containerWidthPx <= 0) return MAX_COMPANION_WIDTH
  const available = containerWidthPx - (drawerOpen ? DRAWER_WIDTH : 0) - MIN_READER_MAIN_WIDTH
  return Math.max(MIN_COMPANION_WIDTH, Math.min(MAX_COMPANION_WIDTH, Math.floor(containerWidthPx * 0.6), available))
}

/** Clamp companion pane width inside safe bounds so the main reader pane keeps >= 320px. */
export const clampCompanionWidth = (widthPx: number, containerWidthPx: number, drawerOpen = false): number =>
  Math.round(
    Math.max(
      MIN_COMPANION_WIDTH,
      Math.min(computeMaxCompanionWidth(containerWidthPx, drawerOpen), Number.isFinite(widthPx) ? widthPx : DEFAULT_COMPANION_WIDTH),
    ),
  )

function loadStoredCompanionWidth(): number {
  try {
    const parsed = Number.parseInt(window.localStorage.getItem(COMPANION_WIDTH_STORAGE_KEY) ?? '', 10)
    if (Number.isFinite(parsed) && parsed >= MIN_COMPANION_WIDTH && parsed <= MAX_COMPANION_WIDTH) return parsed
  } catch { /* ignore storage failures */ }
  return DEFAULT_COMPANION_WIDTH
}

function saveStoredCompanionWidth(widthPx: number) {
  try { window.localStorage.setItem(COMPANION_WIDTH_STORAGE_KEY, String(Math.round(widthPx))) } catch { /* ignore storage failures */ }
}

/** Compute the next parse tier when upgrading a formula card from its original image. */
export function resolveFormulaUpgradeTier(
  currentTier: ParseTier, packChoice: MinerUPackChoice = 'recommended', engineId = 'mineru_local',
): ParseTier | null {
  const desc = getOcrEngineDescriptor(engineId)
  if (!desc.supports_parse_tier) return null
  if (desc.provider_id === OVIS_OCR3_PROVIDER_ID) return currentTier === 'flash' || currentTier === 'basic' ? 'standard' : null
  if (desc.provider_id === 'mineru_local') {
    return packChoice === 'small_only' ? 'basic' : currentTier === 'flash' || currentTier === 'basic' ? 'standard' : 'advanced'
  }
  const idx = desc.parse_profiles.findIndex((p) => p.tier === currentTier)
  return idx >= 0 && idx + 1 < desc.parse_profiles.length ? desc.parse_profiles[idx + 1].tier : null
}

export function ReaderView({
  book,
  pageIdx,
  blocks,
  toc,
  excerpts,
  snapshots,
  nativePdfAvailable,
  fileUrl,
  epubHtml,
  effectiveTheme = 'dark',
  packChoice = 'recommended',
  ocrDescriptor,
  defaultParseTier,
  translations,
  bilingualEnabled,
  translationTargetLang = 'auto',
  translationRouteKey = '',
  typography,
  companionOpen,
  reparsing = false,
  activeBlockId,
  searchTrigger = 0,
  dictState,
  onChangePage,
  onSelectBlock,
  onToggleBilingual,
  onTranslationTargetLangChange,
  onTypographyChange,
  onToggleCompanion,
  onReparsePage,
  onRequestTranslateVisible,
  onAskSelection,
  onSaveExcerptSelection,
  onLookupWord,
  onCloseDict,
  onExplainWordWithCompanion,
  onRegionSelect,
  onJumpToExcerpt,
  onBackToLibrary,
  companionSlot,
}: ReaderViewProps) {
  const activeOcrDescriptor = useMemo(
    () => ocrDescriptor ?? getOcrEngineDescriptor('mineru_local'),
    [ocrDescriptor],
  )
  const [drawerOpen, setDrawerOpen] = useState(false)
  const [drawerTab, setDrawerTab] = useState<'toc' | 'excerpts'>('toc')
  const [scale, setScale] = useState(1.4)
  const [selectedTier, setSelectedTier] = useState<ParseTier>(() =>
    normalizeTierForEngine(
      activeOcrDescriptor.provider_id,
      book ? book.parse_tier : (defaultParseTier ?? activeOcrDescriptor.default_tier),
      [activeOcrDescriptor],
    ),
  )
  const [pageInput, setPageInput] = useState(String(pageIdx + 1))
  const [regionSelectMode, setRegionSelectMode] = useState(false)
  const [pipExpanded, setPipExpanded] = useState(false)
  const [searchOpen, setSearchOpen] = useState(false)
  const [searchQuery, setSearchQuery] = useState('')
  const [searchHitIdx, setSearchHitIdx] = useState(0)
  const [selectionBar, setSelectionBar] = useState<{
    text: string
    block: ParsedBlockRow
  } | null>(null)
  const [snapshotPreview, setSnapshotPreview] = useState<{
    meta: SnapshotMeta
    payload: string
  } | null>(null)
  const [pageCopyOpen, setPageCopyOpen] = useState(false)
  const [companionWidth, setCompanionWidth] = useState<number>(() => loadStoredCompanionWidth())
  const [containerWidth, setContainerWidth] = useState<number>(1280)
  const [resizingCompanion, setResizingCompanion] = useState(false)

  const selectionBarRef = useRef<HTMLDivElement | null>(null)
  const workspaceContainerRef = useRef<HTMLDivElement | null>(null)
  const companionWidthRef = useRef(companionWidth)
  companionWidthRef.current = companionWidth
  const drawerOpenRef = useRef(drawerOpen)
  drawerOpenRef.current = drawerOpen
  const dragCleanupRef = useRef<(() => void) | null>(null)

  const { view_mode: viewMode, font_family: fontFamily, original_dark_invert: darkInvert } = typography

  const measureWorkspaceWidth = useCallback((): number => {
    const rectWidth = workspaceContainerRef.current?.getBoundingClientRect().width ?? 0
    if (rectWidth > 0) return rectWidth
    if (typeof window !== 'undefined' && window.innerWidth > 0) {
      return window.innerWidth
    }
    return 1280
  }, [])

  // Track workspace width via ResizeObserver + window resize and re-clamp companion width dynamically.
  useEffect(() => {
    const updateWidth = () => {
      const measured = measureWorkspaceWidth()
      setContainerWidth(measured)
      setCompanionWidth((prev) => clampCompanionWidth(prev, measured, drawerOpenRef.current))
    }
    updateWidth()

    let observer: ResizeObserver | null = null
    if (typeof ResizeObserver !== 'undefined' && workspaceContainerRef.current) {
      observer = new ResizeObserver(() => {
        updateWidth()
      })
      observer.observe(workspaceContainerRef.current)
    }
    window.addEventListener('resize', updateWidth)
    return () => {
      observer?.disconnect()
      window.removeEventListener('resize', updateWidth)
    }
  }, [measureWorkspaceWidth, book?.id, companionOpen])

  // Re-clamp companion width whenever TOC drawer opens/closes.
  useEffect(() => {
    const measured = measureWorkspaceWidth()
    setContainerWidth(measured)
    setCompanionWidth((prev) => clampCompanionWidth(prev, measured, drawerOpen))
  }, [drawerOpen, measureWorkspaceWidth])

  // Ensure any in-flight drag listeners are always cleaned up on unmount.
  useEffect(() => {
    return () => {
      dragCleanupRef.current?.()
      dragCleanupRef.current = null
    }
  }, [])

  const applyCompanionWidth = useCallback(
    (nextRaw: number) => {
      const measured = measureWorkspaceWidth()
      setContainerWidth(measured)
      const clamped = clampCompanionWidth(nextRaw, measured, drawerOpenRef.current)
      companionWidthRef.current = clamped
      setCompanionWidth(clamped)
      saveStoredCompanionWidth(clamped)
    },
    [measureWorkspaceWidth],
  )

  const handleCompanionResizeStart = useCallback(
    (e: React.PointerEvent<HTMLDivElement>) => {
      if (e.button !== 0) return
      e.preventDefault()
      dragCleanupRef.current?.()

      const startX = e.clientX
      const startWidth = companionWidthRef.current
      const prevUserSelect = document.body.style.userSelect
      document.body.style.userSelect = 'none'
      setResizingCompanion(true)

      const onPointerMove = (moveEvt: PointerEvent) => {
        const deltaX = startX - moveEvt.clientX
        const measured = measureWorkspaceWidth()
        const clamped = clampCompanionWidth(startWidth + deltaX, measured, drawerOpenRef.current)
        companionWidthRef.current = clamped
        setContainerWidth(measured)
        setCompanionWidth(clamped)
      }

      const finish = () => {
        window.removeEventListener('pointermove', onPointerMove)
        window.removeEventListener('pointerup', finish)
        window.removeEventListener('pointercancel', finish)
        document.body.style.userSelect = prevUserSelect
        setResizingCompanion(false)
        saveStoredCompanionWidth(companionWidthRef.current)
        dragCleanupRef.current = null
      }

      dragCleanupRef.current = finish
      window.addEventListener('pointermove', onPointerMove)
      window.addEventListener('pointerup', finish)
      window.addEventListener('pointercancel', finish)
    },
    [measureWorkspaceWidth],
  )

  const handleCompanionResizeKeyDown = useCallback(
    (e: React.KeyboardEvent<HTMLDivElement>) => {
      const targets: Record<string, () => number> = {
        ArrowLeft: () => companionWidthRef.current + 24,
        ArrowRight: () => companionWidthRef.current - 24,
        Home: () => MIN_COMPANION_WIDTH,
        End: () => computeMaxCompanionWidth(measureWorkspaceWidth(), drawerOpenRef.current),
      }
      if (!targets[e.key]) return
      e.preventDefault()
      applyCompanionWidth(targets[e.key]())
    },
    [applyCompanionWidth, measureWorkspaceWidth],
  )

  useEffect(() => { setPageInput(String(pageIdx + 1)) }, [pageIdx])

  useEffect(() => {
    const sourceTier = book ? book.parse_tier : (defaultParseTier ?? activeOcrDescriptor.default_tier)
    setSelectedTier(normalizeTierForEngine(activeOcrDescriptor.provider_id, sourceTier, [activeOcrDescriptor]))
  }, [book?.id, book?.parse_tier, defaultParseTier, activeOcrDescriptor.provider_id, activeOcrDescriptor.default_tier, activeOcrDescriptor])

  useEffect(() => { if (searchTrigger > 0 && book) setSearchOpen(true) }, [searchTrigger, book])

  // Cmd+F opens search only when a document is open.
  useEffect(() => {
    if (!book) return
    const onKeyDown = (e: KeyboardEvent) => {
      if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === 'f') { e.preventDefault(); setSearchOpen(true) }
    }
    window.addEventListener('keydown', onKeyDown)
    return () => window.removeEventListener('keydown', onKeyDown)
  }, [book])

  // Dismiss selectionBar on Escape, outside click, or cleared text selection.
  useEffect(() => {
    if (!selectionBar) return
    const onKeyDown = (e: KeyboardEvent) => { if (e.key === 'Escape') setSelectionBar(null) }
    const onPointerDown = (e: PointerEvent) => {
      if (selectionBarRef.current && !selectionBarRef.current.contains(e.target as Node)) setSelectionBar(null)
    }
    const onSelectionChange = () => { if (!String(window.getSelection() ?? '').trim()) setSelectionBar(null) }
    document.addEventListener('keydown', onKeyDown)
    document.addEventListener('pointerdown', onPointerDown)
    document.addEventListener('selectionchange', onSelectionChange)
    return () => {
      document.removeEventListener('keydown', onKeyDown)
      document.removeEventListener('pointerdown', onPointerDown)
      document.removeEventListener('selectionchange', onSelectionChange)
    }
  }, [selectionBar])

  const inferredPages = useMemo(() => blocks.reduce((m, b) => Math.max(m, b.page_idx + 1), 0), [blocks])
  // Strict per-page filter: never dump all pages when the current page has 0 parsed blocks.
  const pageBlocks = useMemo(() => blocks.filter((b) => b.page_idx === pageIdx), [blocks, pageIdx])
  const pageHasTranslations = useMemo(() => pageBlocks.some((b) => Boolean(translations[b.id]?.translated_text?.trim())), [pageBlocks, translations])
  const pageHasLatex = useMemo(() => pageBlocks.some((b) => Boolean(extractBlockLatex(b))), [pageBlocks])
  const searchHits = useMemo(() => {
    const q = searchQuery.trim().toLowerCase()
    return q ? blocks.filter((b) => b.text.toLowerCase().includes(q) || (b.latex?.toLowerCase().includes(q) ?? false) || (b.content_html?.toLowerCase().includes(q) ?? false)) : []
  }, [blocks, searchQuery])

  useEffect(() => { setSearchHitIdx(0) }, [searchQuery])

  if (!book) {
    const emptyMeta = SECTION_EMPTY_STATES.reader
    return (
      <section className="mx-auto flex w-full max-w-xl flex-1 flex-col justify-center px-6 py-10">
        <EmptyState
          icon={<BookOpen className="h-5 w-5" aria-hidden="true" />}
          heading="当前无打开文档"
          description={emptyMeta.description}
          details={emptyMeta.details}
          actions={
            <Button variant="default" onClick={onBackToLibrary}>
              {emptyMeta.actionLabel}
            </Button>
          }
        />
      </section>
    )
  }

  const totalPages = Math.max(1, book.page_count, inferredPages)
  const format = book.file_format.toLowerCase()
  const isEpub = format === 'epub'
  const isImage = ['png', 'jpg', 'jpeg', 'webp'].includes(format)
  const normalizedTier = normalizeParseTier(book.parse_tier)
  const bookEngineId = book.engine_id || activeOcrDescriptor.provider_id
  const bookTierProfile = getParseProfileOption(bookEngineId, normalizedTier, [activeOcrDescriptor])
  const toolbarTierBadge = isEpub
    ? '已索引'
    : bookEngineId === 'mineru_local' ||
        bookEngineId.toLowerCase().startsWith('mineru-4.5') ||
        bookEngineId.toLowerCase() === 'mineru'
      ? normalizedTier
      : bookTierProfile.short_label
  const formulaUpgradeTier = resolveFormulaUpgradeTier(
    normalizedTier,
    packChoice,
    activeOcrDescriptor.provider_id,
  )

  function jumpToSearchHit(delta: number) {
    if (searchHits.length === 0) return
    const next = (searchHitIdx + delta + searchHits.length) % searchHits.length
    setSearchHitIdx(next)
    const hit = searchHits[next]
    onChangePage(hit.page_idx)
    onSelectBlock(hit)
  }

  function commitPageInput() {
    const parsed = Number.parseInt(pageInput, 10)
    if (!Number.isFinite(parsed)) {
      setPageInput(String(pageIdx + 1))
      return
    }
    const clamped = Math.max(1, Math.min(totalPages, parsed))
    setPageInput(String(clamped))
    if (clamped - 1 !== pageIdx) onChangePage(clamped - 1)
  }

  async function handleInspectSnapshot(meta: SnapshotMeta) {
    if (!isTauriRuntime()) {
      setSnapshotPreview({
        meta,
        payload: JSON.stringify(meta, null, 2),
      })
      return
    }
    try {
      const payload = await ipc.getSnapshotPayload(meta.book_id, meta.page_idx, meta.tier, meta.engine_id)
      let formatted = payload ?? '该快照暂无载荷数据。'
      if (payload) {
        try {
          formatted = JSON.stringify(JSON.parse(payload), null, 2)
        } catch {
          // keep raw string
        }
      }
      setSnapshotPreview({ meta, payload: formatted })
    } catch (err: unknown) {
      toast.error(ipcErrorMessage(err, '读取快照失败'))
    }
  }

  const copyTextToClipboard = async (text: string, label: string, emptyHint = true) => {
    if (emptyHint && !text.trim()) {
      toast.info('当前无可复制内容。')
      return
    }
    try {
      await navigator.clipboard.writeText(text)
      toast.success(`已复制：${label}`)
    } catch {
      toast.error('无法访问剪贴板。')
    }
  }

  const handleCopyPage = async (format: PageCopyFormat, label: string) => {
    await copyTextToClipboard(formatPageBlocks(pageBlocks, translations, format), label)
    setPageCopyOpen(false)
  }

  const renderReparseButton = (tier: ParseTier, label: string, className?: string) => (
    <Button size="sm" variant="default" className={className} disabled={reparsing} onClick={() => onReparsePage(tier)}>
      {reparsing ? <Loader2 className="h-3 w-3 animate-spin" aria-hidden="true" /> : <RefreshCw className="h-3 w-3" aria-hidden="true" />}
      {label}
    </Button>
  )

  const renderReflow = () => (
    <ReflowPane
      bookId={book.id}
      blocks={pageBlocks}
      activeBlockId={activeBlockId}
      bilingualEnabled={bilingualEnabled}
      translations={translations}
      translationTargetLang={translationTargetLang}
      translationRouteKey={translationRouteKey}
      activeOcrEngineName={activeOcrDescriptor.display_name}
      activeOcrProviderId={activeOcrDescriptor.provider_id}
      canUpgradeFormula={formulaUpgradeTier !== null}
      fontFamily={fontFamily}
      fontSizePx={typography.font_size_px}
      lineHeight={typography.line_height}
      measureCh={typography.measure_ch}
      onSelectBlock={onSelectBlock}
      onUpgradeAdvanced={(p) => {
        if (!formulaUpgradeTier) return
        onChangePage(p)
        onReparsePage(formulaUpgradeTier)
      }}
      onTextSelection={(text, block) => setSelectionBar({ text, block })}
      onRequestTranslateVisible={onRequestTranslateVisible}
    />
  )

  const renderOriginal = () =>
    isEpub ? (
      <EpubSandbox
        title={book.title}
        chapterHtml={epubHtml ?? '<p>正在载入 EPUB 章节…</p>'}
        theme={effectiveTheme}
        fontFamily={fontFamily}
        fontSizePx={typography.font_size_px}
        lineHeight={typography.line_height}
        measureCh={typography.measure_ch}
        onSelectText={(text) => onAskSelection(text)}
      />
    ) : isImage ? (
      <div className="folio-scroll flex h-full w-full items-start justify-center overflow-auto bg-canvas p-5">
        {fileUrl ? (
          <img
            src={fileUrl}
            alt={book.title}
            className="max-h-full max-w-full rounded border border-hairline bg-surface shadow-lg"
          />
        ) : (
          <p className="text-xs text-ink-muted">无法载入图片原文。</p>
        )}
      </div>
    ) : (
      <OriginalPdfPane
        bookId={book.id}
        pageIdx={pageIdx}
        scale={scale}
        darkInvert={darkInvert}
        nativePdfAvailable={nativePdfAvailable}
        fileUrl={fileUrl}
        blocks={pageBlocks}
        activeBlockId={activeBlockId}
        regionSelectMode={regionSelectMode}
        onExitRegionSelect={() => setRegionSelectMode(false)}
        onSelectBlock={onSelectBlock}
        onRegionSelect={onRegionSelect}
      />
    )

  return (
    <div className="relative flex min-h-0 flex-1 flex-col">
      {/* Streamlined Reader Toolbar (fits 960px cleanly without overflow) */}
      <div className="flex h-10 shrink-0 items-center justify-between gap-2 border-b border-hairline bg-surface px-3">
        {/* Left: Drawer + Book Title + Tier */}
        <div className="flex min-w-0 items-center gap-2">
          <ToolbarTooltipButton tooltip="切换目录与摘录侧栏" ariaLabel="切换目录与摘录抽屉" pressed={drawerOpen} active={drawerOpen} onClick={() => setDrawerOpen((v) => !v)}>
            <ListTree className="h-3.5 w-3.5" aria-hidden="true" />
            目录
          </ToolbarTooltipButton>
          <Tooltip content={book.title} side="bottom">
            <span className="max-w-[120px] truncate text-xs font-medium text-ink lg:max-w-[200px]">{book.title}</span>
          </Tooltip>
          <Badge tone={!isEpub && normalizedTier === 'flash' ? 'amber' : 'neutral'} className="hidden sm:inline-flex">
            {toolbarTierBadge}
          </Badge>
        </div>

        {/* Center: Page Jump */}
        <div className="flex shrink-0 items-center gap-1 tabular-nums">
          <ToolbarTooltipButton tooltip="上一页" ariaLabel="上一页" disabled={pageIdx <= 0} onClick={() => onChangePage(Math.max(0, pageIdx - 1))}>
            <ChevronLeft className="h-3.5 w-3.5" aria-hidden="true" />
          </ToolbarTooltipButton>
          <input
            type="text" inputMode="numeric" aria-label="当前页码" value={pageInput}
            onChange={(e) => setPageInput(e.target.value)} onBlur={commitPageInput}
            onKeyDown={(e) => { if (e.key === 'Enter') { e.preventDefault(); commitPageInput() } }}
            className="h-6 w-10 rounded border border-hairline bg-canvas text-center text-xs text-ink focus:border-accent-blue focus:outline-none"
          />
          <span className="text-xs text-ink-muted">/ {totalPages}</span>
          <ToolbarTooltipButton tooltip="下一页" ariaLabel="下一页" disabled={pageIdx >= totalPages - 1} onClick={() => onChangePage(Math.min(totalPages - 1, pageIdx + 1))}>
            <ChevronRight className="h-3.5 w-3.5" aria-hidden="true" />
          </ToolbarTooltipButton>
        </div>

        {/* Right: Segmented View Modes + Bilingual + Target Lang + Page Copy + Companion + Overflow Popover */}
        <div className="flex shrink-0 items-center gap-1">
          {!isEpub && (
            <>
              <SegmentedControl
                ariaLabel="阅读视图模式" size="sm" value={viewMode} testIdPrefix="view-mode"
                options={VIEW_MODES.map((mode) => ({ value: mode, label: VIEW_MODE_LABELS[mode] }))}
                onValueChange={(mode) => onTypographyChange({ view_mode: mode })}
              />
              <ToolbarTooltipButton tooltip="切换交错双语翻译" ariaLabel="切换双语对照" pressed={bilingualEnabled} active={bilingualEnabled} onClick={onToggleBilingual}>
                <Languages className="h-3.5 w-3.5" aria-hidden="true" />双语
              </ToolbarTooltipButton>
              {bilingualEnabled && onTranslationTargetLangChange && (
                <Select
                  ariaLabel="翻译目标语言" testId="reader-translation-target-lang" size="sm"
                  value={translationTargetLang} className="w-[106px] shrink-0"
                  options={TRANSLATION_TARGET_LANGS.map((lang) => ({ value: lang.code, label: lang.label }))}
                  onValueChange={onTranslationTargetLangChange}
                />
              )}

              <Popover open={pageCopyOpen} onOpenChange={setPageCopyOpen}>
                <Tooltip content={pageBlocks.length === 0 ? '当前页尚未生成重排文本块，暂不可复制' : '复制本页识别内容'} side="bottom">
                  <PopoverTrigger
                    render={
                      <Button
                        type="button" size="sm" variant="ghost" disabled={pageBlocks.length === 0}
                        aria-label="复制本页" data-testid="page-copy-trigger"
                        className={activeToggleClass(pageCopyOpen, 'px-2')}
                      >
                        <Copy className="h-3.5 w-3.5" aria-hidden="true" />
                        <span className="hidden xl:inline">复制本页</span>
                      </Button>
                    }
                  />
                </Tooltip>
                <PopoverContent align="end" sideOffset={6} data-testid="page-copy-popover" className="w-48 space-y-0.5 p-1.5">
                  <p className="px-2 py-1 text-[10px] font-semibold text-ink-muted">第 {pageIdx + 1} 页批量复制</p>
                  {PAGE_COPY_ITEMS.filter(
                    (item) => (item.format !== 'bilingual' || pageHasTranslations) && (item.format !== 'latex' || pageHasLatex),
                  ).map((item) => (
                    <button
                      key={item.format} type="button" data-testid={`page-copy-${item.format}`}
                      onClick={() => void handleCopyPage(item.format, item.copyLabel)}
                      className="flex w-full cursor-pointer items-center rounded-md px-2 py-1.5 text-left text-xs text-ink hover:bg-accent-blue-soft hover:text-accent-blue"
                    >
                      {item.label}
                    </button>
                  ))}
                </PopoverContent>
              </Popover>
            </>
          )}

          <ToolbarTooltipButton tooltip="打开或关闭伴读面板" ariaLabel="开关伴读面板" pressed={companionOpen} active={companionOpen} onClick={onToggleCompanion}>
            <MessageSquareText className="h-3.5 w-3.5" aria-hidden="true" />伴读
          </ToolbarTooltipButton>

          {/* Overflow Popover (⋯): Zoom, Parse/Reparse, Dark Invert, Typography, Region Crop */}
          <Popover>
            <Tooltip content="更多阅读与排版选项" side="bottom">
              <PopoverTrigger render={<Button size="sm" variant="ghost" aria-label="更多阅读选项" data-testid="reader-more-trigger"><MoreHorizontal className="h-4 w-4" aria-hidden="true" /></Button>} />
            </Tooltip>
            <PopoverContent className="w-72 space-y-3 p-3.5">
              {!isEpub && (
                <div className="space-y-2 border-b border-hairline pb-3">
                  <div className="flex items-center justify-between gap-2">
                    <p className="text-[11px] font-semibold text-ink">解析与重排</p>
                    <Badge tone="neutral" data-testid="reader-active-ocr-badge" className="max-w-[164px] truncate" title={activeOcrDescriptor.display_name}>
                      <span className="truncate">{activeOcrDescriptor.display_name}</span>
                    </Badge>
                  </div>
                  {activeOcrDescriptor.supports_parse_tier && activeOcrDescriptor.parse_profiles.length > 0 ? (
                    <div className="flex items-center gap-1.5">
                      <Select
                        ariaLabel="选择重解析档位" testId="reader-reparse-tier-select" size="sm" value={selectedTier} className="flex-1"
                        options={activeOcrDescriptor.parse_profiles.map((p) => ({ value: p.tier, label: p.label }))}
                        onValueChange={setSelectedTier}
                      />
                      {renderReparseButton(selectedTier, '重排当前页')}
                    </div>
                  ) : renderReparseButton(activeOcrDescriptor.default_tier, '使用当前引擎重排当前页', 'w-full')}
                </div>
              )}

              {!isEpub && !isImage && (
                <div className="space-y-2 border-b border-hairline pb-3">
                  <div className="flex items-center justify-between text-[11px]">
                    <span className="text-ink-secondary">原版缩放</span>
                    <div className="flex items-center gap-1 tabular-nums">
                      <Button size="sm" variant="ghost" aria-label="缩小原版" onClick={() => setScale((s) => Math.max(0.8, +(s - 0.2).toFixed(1)))}>−</Button>
                      <span className="w-10 text-center text-ink">{Math.round(scale * 100)}%</span>
                      <Button size="sm" variant="ghost" aria-label="放大原版" onClick={() => setScale((s) => Math.min(2.4, +(s + 0.2).toFixed(1)))}>+</Button>
                    </div>
                  </div>
                  <div className="flex items-center justify-between text-[11px]">
                    <span className="text-ink-secondary">原版暗色反相</span>
                    <div className="flex items-center gap-2">
                      <span className="text-[10px] text-ink-muted">{darkInvert ? '已开启' : '已关闭'}</span>
                      <Switch aria-label="原版暗色反相" checked={darkInvert} onCheckedChange={(checked) => onTypographyChange({ original_dark_invert: checked })} />
                    </div>
                  </div>
                  <Button size="sm" variant={regionSelectMode ? 'default' : 'secondary'} className="w-full" onClick={() => setRegionSelectMode((v) => !v)}>
                    <Crop className="h-3.5 w-3.5" aria-hidden="true" />
                    {regionSelectMode ? '退出框选' : '框选截图'}
                  </Button>
                </div>
              )}

              <div className="space-y-2.5 text-[11px]">
                <div className="flex items-center justify-between">
                  <span className="text-ink-secondary">重排字体</span>
                  <SegmentedControl
                    ariaLabel="重排字体" size="sm" value={fontFamily}
                    options={FONT_FAMILIES.map((f) => ({ value: f, label: FONT_LABELS[f] }))}
                    onValueChange={(f) => onTypographyChange({ font_family: f })}
                  />
                </div>
                {TYPOGRAPHY_SLIDERS.map((s) => (
                  <label key={s.key} className="block space-y-1">
                    <span className="flex justify-between text-ink-secondary tabular-nums">
                      <span>{s.label}</span><span>{s.format(typography[s.key])}</span>
                    </span>
                    <input type="range" min={s.min} max={s.max} step={s.step} value={typography[s.key]} onChange={(e) => onTypographyChange({ [s.key]: Number(e.target.value) })} className="w-full" />
                  </label>
                ))}
              </div>
            </PopoverContent>
          </Popover>
        </div>
      </div>

      {/* Clickable Multi-tier / Multi-engine Snapshot Compare Strip */}
      {snapshots.length > 0 && (
        <div className="flex shrink-0 flex-wrap items-center gap-1.5 border-b border-hairline bg-surface-elevated/60 px-3 py-0.5 text-[11px] text-ink-secondary">
          <span>本页快照（{snapshots.length}）：</span>
          {snapshots.map((s) => (
            <button key={`${s.tier}-${s.engine_id}`} type="button" onClick={() => void handleInspectSnapshot(s)} className="cursor-pointer rounded-full border border-hairline bg-surface px-2 py-0.5 text-[11px] text-ink-secondary hover:border-accent-blue hover:text-accent-blue">
              {getTierMeta(s.tier).short} · {s.engine_id}
            </button>
          ))}
        </div>
      )}

      {/* In-page search bar (Cmd+F) with prev/next & counter */}
      {searchOpen && (
        <div className="flex shrink-0 items-center gap-2 border-b border-hairline bg-surface px-3 py-1.5 text-xs">
          <input
            autoFocus type="search" value={searchQuery} onChange={(e) => setSearchQuery(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === 'Escape') { setSearchOpen(false); setSearchQuery('') }
              else if (e.key === 'Enter' && !e.nativeEvent.isComposing && e.keyCode !== 229) { e.preventDefault(); jumpToSearchHit(e.shiftKey ? -1 : 1) }
            }}
            placeholder="在已解析块中搜索（Enter 下一处 / Shift+Enter 上一处）…" aria-label="文档内搜索"
            className="h-7 flex-1 rounded border border-hairline bg-canvas px-2.5 text-xs text-ink placeholder:text-ink-muted focus:border-accent-blue focus:outline-none"
          />
          {searchQuery.trim() && (
            <div className="flex items-center gap-1 text-[11px] text-ink-muted tabular-nums">
              <span>{searchHits.length > 0 ? `${searchHitIdx + 1} / ${searchHits.length}` : '0 处匹配'}</span>
              {([['上一处匹配', -1, ChevronUp], ['下一处匹配', 1, ChevronDown]] as const).map(([label, delta, Icon]) => (
                <Button key={label} size="sm" variant="ghost" aria-label={label} disabled={searchHits.length === 0} onClick={() => jumpToSearchHit(delta)}>
                  <Icon className="h-3.5 w-3.5" aria-hidden="true" />
                </Button>
              ))}
            </div>
          )}
          <button type="button" onClick={() => { setSearchOpen(false); setSearchQuery('') }} className="cursor-pointer text-[11px] text-ink-muted hover:text-ink">关闭</button>
        </div>
      )}

      {/* Workspace Area */}
      <div ref={workspaceContainerRef} className="relative flex min-h-0 flex-1">
        {drawerOpen && (
          <aside className="flex w-64 shrink-0 flex-col border-r border-hairline bg-surface">
            <Tabs value={drawerTab} onValueChange={(v) => setDrawerTab(v as 'toc' | 'excerpts')} className="flex min-h-0 flex-1 flex-col">
              <TabsList aria-label="侧栏内容">
                <TabsTab value="toc" className="flex-1 text-center">目录</TabsTab>
                <TabsTab value="excerpts" className="flex-1 text-center">摘录 ({excerpts.length})</TabsTab>
              </TabsList>
              <TabsPanel value="toc" className="folio-scroll flex-1 overflow-y-auto p-2 text-xs">
                {toc.length === 0 ? <p className="p-2 text-ink-muted">未提取到文档目录。</p> : <TocTree items={toc} onNavigate={onChangePage} />}
              </TabsPanel>
              <TabsPanel value="excerpts" className="folio-scroll flex-1 overflow-y-auto p-2 text-xs">
                {excerpts.length === 0 ? (
                  <p className="p-2 text-ink-muted">本书暂无摘录。划词后点击「摘录」保存。</p>
                ) : (
                  <ul className="space-y-2">
                    {excerpts.map((exc) => (
                      <li key={exc.id}>
                        <button type="button" onClick={() => onJumpToExcerpt(exc)} className="w-full cursor-pointer rounded border border-hairline bg-surface-elevated p-2 text-left hover:border-amber-highlight/60">
                          <p className="line-clamp-3 text-ink">{exc.quote_text}</p>
                          <p className="mt-1 text-[10px] text-ink-muted tabular-nums">第 {exc.page_idx + 1} 页</p>
                        </button>
                      </li>
                    ))}
                  </ul>
                )}
              </TabsPanel>
            </Tabs>
          </aside>
        )}

        {/* Main Split / Single / PiP Area */}
        <div className="relative min-w-0 flex-1">
          {isEpub ? renderOriginal() : viewMode === 'split' ? (
            <Group orientation="horizontal" className="h-full w-full">
              <Panel defaultSize={50} minSize={25}>{renderOriginal()}</Panel>
              <Separator className="w-px bg-hairline transition-colors hover:bg-accent-blue" />
              <Panel defaultSize={50} minSize={25}>{renderReflow()}</Panel>
            </Group>
          ) : viewMode === 'original' ? renderOriginal() : (
            <div className="relative h-full w-full">
              {renderReflow()}
              {viewMode === 'pip' && (
                <div
                  data-testid="pip-verify-window"
                  className={cn(
                    'absolute bottom-4 right-4 z-20 max-w-[calc(100%-2rem)] overflow-hidden rounded-lg border border-hairline bg-surface shadow-2xl transition-all',
                    pipExpanded ? 'h-[420px] w-[360px]' : 'h-72 w-64',
                  )}
                >
                  <div className="flex items-center justify-between border-b border-hairline px-2.5 py-1 text-[10px] text-ink-secondary">
                    <span>原版核对 · P{pageIdx + 1}</span>
                    <div className="flex items-center gap-1.5">
                      <button type="button" aria-label={pipExpanded ? '缩小画中画' : '放大画中画'} onClick={() => setPipExpanded((v) => !v)} className="cursor-pointer text-ink-muted hover:text-ink">
                        {pipExpanded ? <Minimize2 className="h-3 w-3" aria-hidden="true" /> : <Maximize2 className="h-3 w-3" aria-hidden="true" />}
                      </button>
                      <button type="button" onClick={() => onTypographyChange({ view_mode: 'split' })} className="cursor-pointer font-medium text-accent-blue">展开分屏</button>
                    </div>
                  </div>
                  <div className="h-[calc(100%-24px)] overflow-auto">{renderOriginal()}</div>
                </div>
              )}
            </div>
          )}

          {/* Ask-on-Select floating bar */}
          {selectionBar && (() => {
            const tr = translations[selectionBar.block.id]
            const isHeading = ['doc_title', 'paragraph_title', 'heading'].includes(selectionBar.block.block_type)
            const actions: ReadonlyArray<{ key: string; label: string; testId?: string; icon?: React.ReactNode; onClick: () => void }> = [
              { key: 'ask', label: '问伴读', icon: <MessageSquareText className="h-3.5 w-3.5 text-accent-blue" aria-hidden="true" />, onClick: () => onAskSelection(selectionBar.text, selectionBar.block) },
              { key: 'excerpt', label: '摘录', icon: <Highlighter className="h-3.5 w-3.5 text-amber-highlight" aria-hidden="true" />, onClick: () => onSaveExcerptSelection(selectionBar.text, selectionBar.block) },
              { key: 'dict', label: '查词', onClick: () => onLookupWord(cleanLookupPhrase(selectionBar.text, 3)) },
              { key: 'plain', label: '复制', testId: 'selection-copy-plain', icon: <Copy className="h-3.5 w-3.5" aria-hidden="true" />, onClick: () => void copyTextToClipboard(selectionBar.text, '选区纯文本') },
              {
                key: 'md', label: '复制 Markdown', testId: 'selection-copy-markdown',
                onClick: () => {
                  const md = formatBlockCopy({ ...selectionBar.block, block_type: isHeading ? selectionBar.block.block_type : 'text', text: selectionBar.text, content_html: null, latex: null }, 'markdown', tr)
                  void copyTextToClipboard(md || selectionBar.text, '选区 Markdown')
                },
              },
              ...(tr?.translated_text?.trim()
                ? [{ key: 'bi', label: '复制双语', testId: 'selection-copy-bilingual', onClick: () => void copyTextToClipboard(`${selectionBar.text}\n\n${tr.translated_text.trim()}`, '选区双语') }]
                : []),
            ]
            return (
              <div
                ref={selectionBarRef} role="toolbar" aria-label="划词操作" data-testid="ask-on-select-bar"
                className="absolute bottom-5 left-1/2 z-30 flex -translate-x-1/2 flex-wrap items-center gap-1 rounded-full border border-hairline bg-surface-elevated px-2.5 py-1 shadow-xl"
              >
                {actions.map((action, idx) => (
                  <span key={action.key} className="inline-flex items-center gap-1">
                    {idx === 3 && <span className="h-3.5 w-px bg-hairline" aria-hidden="true" />}
                    <Button size="sm" variant="ghost" data-testid={action.testId} onClick={() => { action.onClick(); setSelectionBar(null) }}>
                      {action.icon}{action.label}
                    </Button>
                  </span>
                ))}
              </div>
            )
          })()}

          {dictState.open && (
            <div className="absolute right-4 top-4 z-30">
              <DictPopover query={dictState.query} result={dictState.result} loading={dictState.loading} error={dictState.error} onClose={onCloseDict} onExplainWithCompanion={onExplainWordWithCompanion} />
            </div>
          )}
        </div>

        {/* Draggable Companion Resize Handle & Right Companion Sidebar */}
        {companionOpen && companionSlot && (
          <>
            <div
              role="separator" aria-orientation="vertical" aria-label="调整伴读区域宽度"
              aria-valuemin={MIN_COMPANION_WIDTH} aria-valuemax={computeMaxCompanionWidth(containerWidth, drawerOpen)} aria-valuenow={companionWidth}
              tabIndex={0} data-testid="companion-resize-handle"
              onPointerDown={handleCompanionResizeStart} onKeyDown={handleCompanionResizeKeyDown}
              onDoubleClick={() => applyCompanionWidth(DEFAULT_COMPANION_WIDTH)}
              className={cn(
                'group/resize relative z-10 w-1.5 shrink-0 cursor-col-resize select-none border-l border-hairline bg-surface transition-colors focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-accent-blue',
                resizingCompanion ? 'bg-accent-blue/35' : 'hover:bg-accent-blue/25',
              )}
            >
              <span aria-hidden="true" className={cn('pointer-events-none absolute left-1/2 top-1/2 h-8 w-0.5 -translate-x-1/2 -translate-y-1/2 rounded-full transition-colors', resizingCompanion ? 'bg-accent-blue' : 'bg-ink-muted/40 group-hover/resize:bg-accent-blue')} />
            </div>
            <aside data-testid="companion-sidebar" style={{ width: `${companionWidth}px` }} className="flex shrink-0 flex-col bg-surface">
              {companionSlot}
            </aside>
          </>
        )}
      </div>

      {/* Snapshot Payload Preview Dialog */}
      <Dialog open={Boolean(snapshotPreview)} onOpenChange={(open) => { if (!open) setSnapshotPreview(null) }}>
        <DialogContent showClose className="max-w-2xl">
          <DialogTitle>解析快照 · 第 {(snapshotPreview?.meta.page_idx ?? 0) + 1} 页</DialogTitle>
          <DialogDescription>
            {snapshotPreview ? `${snapshotPreview.meta.tier} · ${snapshotPreview.meta.engine_id} · schema ${snapshotPreview.meta.schema_version}` : ''}
          </DialogDescription>
          <pre className="folio-scroll mt-3 max-h-[60vh] overflow-auto rounded-lg border border-hairline bg-canvas p-3 font-mono text-[11px] text-ink-secondary">
            {snapshotPreview?.payload}
          </pre>
          <div className="mt-3 flex justify-end">
            <Button size="sm" variant="secondary" onClick={() => snapshotPreview && void copyTextToClipboard(snapshotPreview.payload, '快照 JSON', false)}>复制 JSON</Button>
          </div>
        </DialogContent>
      </Dialog>
    </div>
  )
}

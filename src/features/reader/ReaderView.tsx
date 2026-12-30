import {
  BookOpen, ChevronDown, ChevronLeft, ChevronRight, ChevronUp, Copy, Crop,
  Highlighter, Languages, ListTree, Loader2, Maximize2, MessageSquareText,
  Minimize2, MoreHorizontal, RefreshCw,
} from 'lucide-react'
import { useCallback, useEffect, useMemo, useRef, useState } from 'react'
import { Group, Panel, Separator } from 'react-resizable-panels'
import { toast } from 'sonner'
import { RouteTargetBadge } from '@/components/RouteTargetSelect'
import { Badge, StatusBadge } from '@/components/ui/badge'
import { Button } from '@/components/ui/button'
import { Dialog, DialogContent, DialogDescription, DialogTitle } from '@/components/ui/dialog'
import { EmptyState } from '@/components/ui/empty-state'
import { Input } from '@/components/ui/input'
import { Popover, PopoverContent, PopoverTrigger } from '@/components/ui/popover'
import { SegmentedControl } from '@/components/ui/segmented-control'
import { Select } from '@/components/ui/select'
import { Switch } from '@/components/ui/switch'
import { Tabs, TabsList, TabsPanel, TabsTab } from '@/components/ui/tabs'
import { Tooltip } from '@/components/ui/tooltip'
import { FontFamilySelect, TypographySliders } from '@/components/ui/typography-controls'
import { extractBlockLatex, formatBlockCopy, formatPageBlocks, getBlockTranslation, type PageCopyFormat } from '@/lib/blockCopy'
import { TRANSLATION_TARGET_LANGS } from '@/lib/copy'
import { writeClipboardText } from '@/lib/format'
import { useI18n } from '@/lib/i18n'
import { localizeOcrDescriptor } from '@/lib/i18n/catalog'
import {
  cleanLookupPhrase, ipc, ipcErrorMessage, isTauriRuntime, normalizeParseTier, OVIS_OCR3_PROVIDER_ID,
  type BookRecord, type ExcerptRecord, type MinerUPackChoice, type NormalizedRect, type OcrEngineDescriptor,
  type ParsedBlockRow, type ParseTier, type PdfTocEntry, type ReaderTypography, type RouteTargetKind, type SnapshotMeta,
  type TranslateBlockResult, type ViewMode,
} from '@/lib/ipc'
import { getOcrEngineDescriptor, getParseProfileOption, normalizeTierForEngine } from '@/lib/ocrEngines'
import { cn } from '@/lib/utils'
import { DictPopover, type DictLookupResult } from './DictPopover'
import { EpubSandbox } from './EpubSandbox'
import { OriginalPdfPane, type PdfCrop } from './OriginalPdfPane'
import { ReflowPane, type SelectionAnchor } from './ReflowPane'

interface ReaderViewProps {
  book: BookRecord | null; pageIdx: number; blocks: ParsedBlockRow[]; toc: PdfTocEntry[]; excerpts: ExcerptRecord[]
  snapshots: SnapshotMeta[]; nativePdfAvailable: boolean; fileUrl: string | null; epubHtml?: string
  effectiveTheme?: 'dark' | 'light'; packChoice?: MinerUPackChoice; ocrDescriptor?: OcrEngineDescriptor
  ocrTarget?: RouteTargetKind
  defaultParseTier?: ParseTier; translations: Record<string, TranslateBlockResult>; bilingualEnabled: boolean
  translationTargetLang?: string; translationRouteKey?: string; typography: ReaderTypography; companionOpen: boolean
  reparsing?: boolean; activeBlockId: string | null; searchTrigger?: number
  searchStatus?: 'pending' | 'ready' | 'failed'
  dictState: { open: boolean; query: string; loading: boolean; result: DictLookupResult | null; error: string | null }
  onChangePage: (pageIdx: number) => void; onSelectBlock: (block: ParsedBlockRow) => void
  onPrepareSearch?: () => void
  onToggleBilingual: () => void; onTranslationTargetLangChange?: (lang: string) => void
  onTypographyChange: (patch: Partial<ReaderTypography>) => void; onToggleCompanion: () => void
  onReparsePage: (tier: ParseTier, options?: { pageOnly?: boolean; targetPage?: number }) => void
  onRequestTranslateVisible: (blocks: ParsedBlockRow[]) => void | Promise<boolean | void>
  onAskSelection: (text: string, block?: ParsedBlockRow) => void
  onSaveExcerptSelection: (text: string, block: ParsedBlockRow) => void
  onLookupWord: (word: string) => void; onCloseDict: () => void; onExplainWordWithCompanion: (word: string) => void
  onRegionSelect?: (rect: NormalizedRect, pageIdx: number, crop?: PdfCrop) => void
  onJumpToExcerpt: (exc: ExcerptRecord) => void; onBackToLibrary: () => void; companionSlot?: React.ReactNode
}

function TocTree({ items, depth = 0, onNavigate }: { items: ReadonlyArray<PdfTocEntry>; depth?: number; onNavigate: (pageIdx: number) => void }) {
  if (depth > 12 || items.length === 0) return null
  return (
    <ul className="space-y-0.5">
      {items.map((item, i) => (
        <li key={`${depth}-${i}-${item.title}`}>
          <Button
            type="button" size="sm" variant="ghost" disabled={typeof item.page_idx !== 'number'}
            onClick={() => typeof item.page_idx === 'number' && onNavigate(item.page_idx)}
            style={{ paddingLeft: `${8 + Math.min(depth, 6) * 12}px` }}
            className="w-full justify-between text-left"
          >
            <span className="truncate">{item.title}</span>
            {typeof item.page_idx === 'number' && <Badge className="shrink-0 px-1.5">{item.page_idx + 1}</Badge>}
          </Button>
          {item.children?.length ? <TocTree items={item.children} depth={depth + 1} onNavigate={onNavigate} /> : null}
        </li>
      ))}
    </ul>
  )
}

const VIEW_MODES: ReadonlyArray<ViewMode> = ['original', 'split', 'pip', 'reflow']
const PAGE_COPY_FORMATS: ReadonlyArray<PageCopyFormat> = ['plain', 'markdown', 'bilingual', 'latex']

function ToolbarTooltipButton({ tooltip, ariaLabel, pressed, disabled, active, onClick, children }: {
  tooltip: string; ariaLabel: string; pressed?: boolean; disabled?: boolean; active?: boolean; onClick: () => void; children: React.ReactNode
}) {
  return (
    <Tooltip content={tooltip} side="bottom">
      <Button size="sm" variant={active ? 'selected' : 'ghost'} aria-label={ariaLabel} aria-pressed={pressed} disabled={disabled} onClick={onClick} className={active === false ? 'border border-transparent' : undefined}>
        {children}
      </Button>
    </Tooltip>
  )
}

export const MIN_COMPANION_WIDTH = 260
export const DEFAULT_COMPANION_WIDTH = 340
export const MAX_COMPANION_WIDTH = 720
export const MIN_READER_MAIN_WIDTH = 320
export const DRAWER_WIDTH = 256
export const COMPANION_WIDTH_STORAGE_KEY = 'folio:companion-width'

export function computeMaxCompanionWidth(containerWidthPx: number, drawerOpen = false): number {
  if (!Number.isFinite(containerWidthPx) || containerWidthPx <= 0) return MAX_COMPANION_WIDTH
  return Math.max(MIN_COMPANION_WIDTH, Math.min(MAX_COMPANION_WIDTH, Math.floor(containerWidthPx * 0.6), containerWidthPx - (drawerOpen ? DRAWER_WIDTH : 0) - MIN_READER_MAIN_WIDTH))
}
export const clampCompanionWidth = (widthPx: number, containerWidthPx: number, drawerOpen = false): number =>
  Math.round(Math.max(MIN_COMPANION_WIDTH, Math.min(computeMaxCompanionWidth(containerWidthPx, drawerOpen), Number.isFinite(widthPx) ? widthPx : DEFAULT_COMPANION_WIDTH)))

function loadStoredCompanionWidth(): number {
  try {
    const parsed = Number.parseInt(window.localStorage.getItem(COMPANION_WIDTH_STORAGE_KEY) ?? '', 10)
    if (Number.isFinite(parsed) && parsed >= MIN_COMPANION_WIDTH && parsed <= MAX_COMPANION_WIDTH) return parsed
  } catch { /* ignore */ }
  return DEFAULT_COMPANION_WIDTH
}
const saveStoredCompanionWidth = (widthPx: number) => {
  try { window.localStorage.setItem(COMPANION_WIDTH_STORAGE_KEY, String(Math.round(widthPx))) } catch { /* ignore */ }
}

interface SelectionMenuState {
  text: string
  block?: ParsedBlockRow
  anchor?: SelectionAnchor
}

export function computeSelectionPopoverStyle(
  anchor: SelectionAnchor | undefined,
  containerRect: Pick<DOMRect, 'left' | 'top' | 'width' | 'height'> | null,
  barWidth = 340,
  barHeight = 38,
): { left: number; top: number } {
  const pad = 10
  const cw = containerRect && containerRect.width > 0 ? containerRect.width : 800
  const ch = containerRect && containerRect.height > 0 ? containerRect.height : 600
  const cl = containerRect?.left ?? 0
  const ct = containerRect?.top ?? 0
  if (!anchor) {
    return { left: Math.max(pad, Math.round((cw - barWidth) / 2)), top: Math.max(pad, Math.round(ch - barHeight - 20)) }
  }
  const relCenterX = (anchor.clientX || (anchor.left + anchor.right) / 2) - cl
  const relTop = anchor.top - ct
  const relBottom = anchor.bottom - ct
  const preferAbove = relTop >= barHeight + pad + 8
  const rawTop = preferAbove ? relTop - barHeight - 8 : relBottom + 8
  const maxLeft = Math.max(pad, cw - barWidth - pad)
  const maxTop = Math.max(pad, ch - barHeight - pad)
  return {
    left: Math.round(Math.max(pad, Math.min(maxLeft, relCenterX - barWidth / 2))),
    top: Math.round(Math.max(pad, Math.min(maxTop, rawTop))),
  }
}
export function resolveFormulaUpgradeTier(currentTier: ParseTier, packChoice: MinerUPackChoice = 'recommended', engineId = 'mineru_local'): ParseTier | null {
  const desc = getOcrEngineDescriptor(engineId)
  if (!desc.supports_parse_tier) return null
  if (desc.provider_id === OVIS_OCR3_PROVIDER_ID) return currentTier === 'flash' || currentTier === 'basic' ? 'standard' : null
  if (desc.provider_id === 'mineru_local') return packChoice === 'small_only' ? 'basic' : currentTier === 'flash' || currentTier === 'basic' ? 'standard' : 'advanced'
  const idx = desc.parse_profiles.findIndex((p) => p.tier === currentTier)
  return idx >= 0 && idx + 1 < desc.parse_profiles.length ? desc.parse_profiles[idx + 1].tier : null
}

export function ReaderView({
  book, pageIdx, blocks, toc, excerpts, snapshots, nativePdfAvailable, fileUrl, epubHtml,
  effectiveTheme = 'dark', packChoice = 'recommended', ocrDescriptor, ocrTarget, defaultParseTier,
  translations, bilingualEnabled, translationTargetLang = 'auto', translationRouteKey = '',
  typography, companionOpen, reparsing = false, activeBlockId, searchTrigger = 0, searchStatus = 'ready', dictState,
  onChangePage, onSelectBlock, onPrepareSearch, onToggleBilingual, onTranslationTargetLangChange, onTypographyChange,
  onToggleCompanion, onReparsePage, onRequestTranslateVisible, onAskSelection, onSaveExcerptSelection,
  onLookupWord, onCloseDict, onExplainWordWithCompanion, onRegionSelect, onJumpToExcerpt,
  onBackToLibrary, companionSlot,
}: ReaderViewProps) {
  const { locale, t } = useI18n()
  const rd = t.reader
  const activeOcrDescriptor = useMemo(
    () => localizeOcrDescriptor(ocrDescriptor ?? getOcrEngineDescriptor('mineru_local'), locale),
    [ocrDescriptor, locale],
  )
  const [drawerOpen, setDrawerOpen] = useState(false)
  const [drawerTab, setDrawerTab] = useState<'toc' | 'excerpts'>('toc')
  const [scale, setScale] = useState(1.4)
  const [selectedTier, setSelectedTier] = useState<ParseTier>(() =>
    normalizeTierForEngine(activeOcrDescriptor.provider_id, book ? book.parse_tier : (defaultParseTier ?? activeOcrDescriptor.default_tier), [activeOcrDescriptor]),
  )
  const [pageInput, setPageInput] = useState(String(pageIdx + 1))
  const [regionSelectMode, setRegionSelectMode] = useState(false)
  const [pipExpanded, setPipExpanded] = useState(false)
  const [searchOpen, setSearchOpen] = useState(false)
  const [searchQuery, setSearchQuery] = useState('')
  const [searchHitIdx, setSearchHitIdx] = useState(0)
  const [selectionBar, setSelectionBar] = useState<SelectionMenuState | null>(null)
  const [selectionBarSize, setSelectionBarSize] = useState<{ w: number; h: number }>({ w: 340, h: 38 })
  const [snapshotPreview, setSnapshotPreview] = useState<{ meta: SnapshotMeta; payload: string } | null>(null)
  const [pageCopyOpen, setPageCopyOpen] = useState(false)
  const [companionWidth, setCompanionWidth] = useState<number>(loadStoredCompanionWidth)
  const [containerWidth, setContainerWidth] = useState(1280)
  const [resizingCompanion, setResizingCompanion] = useState(false)

  const selectionBarRef = useRef<HTMLDivElement | null>(null)
  const readerPaneRef = useRef<HTMLDivElement | null>(null)
  const workspaceContainerRef = useRef<HTMLDivElement | null>(null)
  const companionWidthRef = useRef(companionWidth)
  companionWidthRef.current = companionWidth
  const drawerOpenRef = useRef(drawerOpen)
  drawerOpenRef.current = drawerOpen
  const dragCleanupRef = useRef<(() => void) | null>(null)
  const snapshotReadRef = useRef(0)
  const { view_mode: viewMode, font_family: fontFamily, original_dark_invert: darkInvert } = typography

  const measureWorkspaceWidth = useCallback((): number => {
    const w = workspaceContainerRef.current?.getBoundingClientRect().width ?? 0
    return w > 0 ? w : typeof window !== 'undefined' && window.innerWidth > 0 ? window.innerWidth : 1280
  }, [])

  useEffect(() => {
    const updateWidth = () => {
      const measured = measureWorkspaceWidth()
      setContainerWidth(measured)
      setCompanionWidth((prev) => clampCompanionWidth(prev, measured, drawerOpenRef.current))
    }
    updateWidth()
    const observer = typeof ResizeObserver !== 'undefined' && workspaceContainerRef.current ? new ResizeObserver(updateWidth) : null
    if (observer && workspaceContainerRef.current) observer.observe(workspaceContainerRef.current)
    window.addEventListener('resize', updateWidth)
    return () => { observer?.disconnect(); window.removeEventListener('resize', updateWidth) }
  }, [measureWorkspaceWidth, book?.id, companionOpen])

  useEffect(() => {
    const measured = measureWorkspaceWidth()
    setContainerWidth(measured)
    setCompanionWidth((prev) => clampCompanionWidth(prev, measured, drawerOpen))
  }, [drawerOpen, measureWorkspaceWidth])

  useEffect(() => () => { dragCleanupRef.current?.(); dragCleanupRef.current = null }, [])

  const applyCompanionWidth = useCallback((nextRaw: number) => {
    const measured = measureWorkspaceWidth()
    const clamped = clampCompanionWidth(nextRaw, measured, drawerOpenRef.current)
    setContainerWidth(measured)
    companionWidthRef.current = clamped
    setCompanionWidth(clamped)
    saveStoredCompanionWidth(clamped)
  }, [measureWorkspaceWidth])

  const handleCompanionResizeStart = useCallback((e: React.PointerEvent<HTMLDivElement>) => {
    if (e.button !== 0) return
    e.preventDefault()
    dragCleanupRef.current?.()
    const startX = e.clientX, startWidth = companionWidthRef.current, prevSelect = document.body.style.userSelect
    document.body.style.userSelect = 'none'
    setResizingCompanion(true)
    const onPointerMove = (moveEvt: PointerEvent) => {
      const measured = measureWorkspaceWidth()
      const clamped = clampCompanionWidth(startWidth + startX - moveEvt.clientX, measured, drawerOpenRef.current)
      companionWidthRef.current = clamped; setContainerWidth(measured); setCompanionWidth(clamped)
    }
    const finish = () => {
      window.removeEventListener('pointermove', onPointerMove)
      window.removeEventListener('pointerup', finish)
      window.removeEventListener('pointercancel', finish)
      document.body.style.userSelect = prevSelect
      setResizingCompanion(false)
      saveStoredCompanionWidth(companionWidthRef.current)
      dragCleanupRef.current = null
    }
    dragCleanupRef.current = finish
    window.addEventListener('pointermove', onPointerMove)
    window.addEventListener('pointerup', finish)
    window.addEventListener('pointercancel', finish)
  }, [measureWorkspaceWidth])

  const handleCompanionResizeKeyDown = useCallback((e: React.KeyboardEvent<HTMLDivElement>) => {
    const targets: Record<string, () => number> = {
      ArrowLeft: () => companionWidthRef.current + 24,
      ArrowRight: () => companionWidthRef.current - 24,
      Home: () => MIN_COMPANION_WIDTH,
      End: () => computeMaxCompanionWidth(measureWorkspaceWidth(), drawerOpenRef.current),
    }
    if (!targets[e.key]) return
    e.preventDefault(); applyCompanionWidth(targets[e.key]())
  }, [applyCompanionWidth, measureWorkspaceWidth])

  useEffect(() => {
    setPageInput(String(pageIdx + 1)); setSelectionBar(null); setSnapshotPreview(null); setRegionSelectMode(false); setPageCopyOpen(false)
    return () => { snapshotReadRef.current += 1 }
  }, [book?.id, pageIdx])
  useEffect(() => {
    setSelectedTier(normalizeTierForEngine(activeOcrDescriptor.provider_id, book ? book.parse_tier : (defaultParseTier ?? activeOcrDescriptor.default_tier), [activeOcrDescriptor]))
  }, [book?.id, book?.parse_tier, defaultParseTier, activeOcrDescriptor])
  useEffect(() => { if (searchTrigger > 0 && book?.id) setSearchOpen(true) }, [searchTrigger, book?.id])
  useEffect(() => { if (searchOpen && searchQuery.trim()) onPrepareSearch?.() }, [searchOpen, searchQuery, onPrepareSearch])

  useEffect(() => {
    if (!book) return
    const onKeyDown = (e: KeyboardEvent) => { if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === 'f') { e.preventDefault(); setSearchOpen(true) } }
    window.addEventListener('keydown', onKeyDown)
    return () => window.removeEventListener('keydown', onKeyDown)
  }, [book])

  useEffect(() => {
    if (!selectionBar) return
    const measureBar = () => {
      const rect = selectionBarRef.current?.getBoundingClientRect()
      if (rect && rect.width > 0 && rect.height > 0) {
        setSelectionBarSize((prev) =>
          Math.abs(prev.w - rect.width) > 2 || Math.abs(prev.h - rect.height) > 2
            ? { w: Math.round(rect.width), h: Math.round(rect.height) }
            : prev,
        )
      }
    }
    measureBar()
    const onKeyDown = (e: KeyboardEvent) => { if (e.key === 'Escape') setSelectionBar(null) }
    const onPointerDown = (e: PointerEvent) => { if (selectionBarRef.current && !selectionBarRef.current.contains(e.target as Node)) setSelectionBar(null) }
    const onSelectionChange = () => { if (!String(window.getSelection() ?? '').trim()) setSelectionBar(null) }
    const onScroll = () => setSelectionBar(null)
    document.addEventListener('keydown', onKeyDown)
    document.addEventListener('pointerdown', onPointerDown)
    document.addEventListener('selectionchange', onSelectionChange)
    window.addEventListener('scroll', onScroll, true)
    return () => {
      document.removeEventListener('keydown', onKeyDown)
      document.removeEventListener('pointerdown', onPointerDown)
      document.removeEventListener('selectionchange', onSelectionChange)
      window.removeEventListener('scroll', onScroll, true)
    }
  }, [selectionBar])

  const inferredPages = useMemo(() => blocks.reduce((m, b) => Math.max(m, b.page_idx + 1), 0), [blocks])
  const pageBlocks = useMemo(() => blocks.filter((b) => b.page_idx === pageIdx), [blocks, pageIdx])
  const pageHasTranslations = useMemo(() => pageBlocks.some((b) => Boolean(getBlockTranslation(b, translations)?.translated_text.trim())), [pageBlocks, translations])
  const pageHasLatex = useMemo(() => pageBlocks.some((b) => Boolean(extractBlockLatex(b))), [pageBlocks])
  const searchHits = useMemo(() => {
    const q = searchQuery.trim().toLowerCase()
    return q ? blocks.filter((b) => b.text.toLowerCase().includes(q) || (b.latex?.toLowerCase().includes(q) ?? false) || (b.content_html?.toLowerCase().includes(q) ?? false)) : []
  }, [blocks, searchQuery])
  useEffect(() => { setSearchHitIdx((idx) => idx < searchHits.length ? idx : 0) }, [searchHits.length])
  useEffect(() => { setSearchHitIdx(0) }, [searchQuery])

  if (!book) {
    const emptyMeta = t.emptyStates.reader
    return (
      <section className="mx-auto flex w-full max-w-xl flex-1 flex-col justify-center px-6 py-10">
        <EmptyState icon={<BookOpen className="h-5 w-5" aria-hidden="true" />} heading={rd.noBookHeading} description={emptyMeta.description} actions={<Button variant="default" onClick={onBackToLibrary}>{emptyMeta.actionLabel}</Button>} />
      </section>
    )
  }

  const totalPages = Math.max(1, book.page_count, inferredPages)
  const format = book.file_format.toLowerCase()
  const isEpub = format === 'epub'
  const locationUnit = isEpub ? t.common.unitChapter : t.common.unitPage
  const prevLabel = isEpub ? rd.prevChapter : rd.prevPage, nextLabel = isEpub ? rd.nextChapter : rd.nextPage
  const isImage = ['png', 'jpg', 'jpeg', 'webp'].includes(format)
  const normalizedTier = normalizeParseTier(book.parse_tier)
  const bookEngineId = book.engine_id || activeOcrDescriptor.provider_id
  const bookTierProfile = getParseProfileOption(bookEngineId, normalizedTier, [activeOcrDescriptor])
  const toolbarTierLabel = bookEngineId === 'mineru_local' || bookEngineId.toLowerCase().startsWith('mineru-4.5') || bookEngineId.toLowerCase() === 'mineru'
    ? normalizedTier
    : bookTierProfile.short_label
  const formulaUpgradeTier = resolveFormulaUpgradeTier(normalizedTier, packChoice, activeOcrDescriptor.provider_id)

  function jumpToSearchHit(delta: number) {
    if (!searchHits.length) return
    const next = (searchHitIdx + delta + searchHits.length) % searchHits.length
    setSearchHitIdx(next)
    onSelectBlock(searchHits[next])
  }

  function commitPageInput() {
    const parsed = Number.parseInt(pageInput, 10)
    if (!Number.isFinite(parsed)) { setPageInput(String(pageIdx + 1)); return }
    const clamped = Math.max(1, Math.min(totalPages, parsed))
    setPageInput(String(clamped))
    if (clamped - 1 !== pageIdx) onChangePage(clamped - 1)
  }

  async function handleInspectSnapshot(meta: SnapshotMeta) {
    if (!isTauriRuntime()) { setSnapshotPreview({ meta, payload: JSON.stringify(meta, null, 2) }); return }
    const read = ++snapshotReadRef.current
    try {
      const payload = await ipc.getSnapshotPayload(meta.book_id, meta.page_idx, meta.tier, meta.engine_id)
      if (read !== snapshotReadRef.current) return
      let formatted = payload ?? rd.snapshotEmpty
      if (payload) { try { formatted = JSON.stringify(JSON.parse(payload), null, 2) } catch { /* raw */ } }
      setSnapshotPreview({ meta, payload: formatted })
    } catch (err: unknown) { toast.error(ipcErrorMessage(err, rd.snapshotReadError)) }
  }

  const copyTextToClipboard = async (text: string, label: string, emptyHint = true) => {
    if (emptyHint && !text.trim()) { toast.info(rd.nothingToCopy); return }
    if (await writeClipboardText(text)) toast.success(rd.copiedToast(label))
    else toast.error(t.common.clipboardError)
  }

  const renderReparseButton = (tier: ParseTier, label: string, className?: string) => (
    <Button size="sm" variant="default" className={className} disabled={reparsing} onClick={() => onReparsePage(tier)}>
      {reparsing ? <Loader2 className="h-3 w-3 animate-spin" aria-hidden="true" /> : <RefreshCw className="h-3 w-3" aria-hidden="true" />}
      {label}
    </Button>
  )

  const renderReflow = () => (
    <ReflowPane
      bookId={book.id} blocks={pageBlocks} activeBlockId={activeBlockId} bilingualEnabled={bilingualEnabled}
      translations={translations} translationTargetLang={translationTargetLang} translationRouteKey={translationRouteKey}
      activeOcrEngineName={activeOcrDescriptor.display_name} activeOcrProviderId={activeOcrDescriptor.provider_id}
      canUpgradeFormula={formulaUpgradeTier !== null} fontFamily={fontFamily} fontSizePx={typography.font_size_px}
      lineHeight={typography.line_height} measureCh={typography.measure_ch} onSelectBlock={onSelectBlock}
      onUpgradeAdvanced={(p) => { if (formulaUpgradeTier) { onChangePage(p); onReparsePage(formulaUpgradeTier, { pageOnly: true, targetPage: p }) } }}
      onTextSelection={(text, block, anchor) => setSelectionBar({ text, block, anchor })} onRequestTranslateVisible={onRequestTranslateVisible}
    />
  )

  const renderOriginal = () =>
    isEpub ? (
      <EpubSandbox
        title={book.title} chapterHtml={epubHtml ?? `<p>${rd.loadingEpub}</p>`}
        theme={effectiveTheme} fontFamily={fontFamily} fontSizePx={typography.font_size_px}
        lineHeight={typography.line_height} measureCh={typography.measure_ch}
        onSelectText={(text, anchor) => setSelectionBar({ text, block: pageBlocks[0], anchor })}
      />
    ) : isImage ? (
      <div className="folio-scroll flex h-full w-full items-start justify-center overflow-auto bg-canvas p-5">
        {fileUrl ? <img src={fileUrl} alt={book.title} className="max-h-full max-w-full rounded border border-hairline bg-surface shadow-lg" /> : <StatusBadge state="warning" label={rd.imageLoadError} />}
      </div>
    ) : (
      <OriginalPdfPane
        bookId={book.id} pageIdx={pageIdx} totalPages={totalPages} scale={scale} darkInvert={darkInvert}
        nativePdfAvailable={nativePdfAvailable} blocks={pageBlocks} activeBlockId={activeBlockId}
        regionSelectMode={regionSelectMode} onExitRegionSelect={() => setRegionSelectMode(false)}
        onSelectBlock={onSelectBlock} onRegionSelect={onRegionSelect}
      />
    )

  return (
    <div className="relative flex min-h-0 flex-1 flex-col">
      <div className="flex h-10 shrink-0 items-center justify-between gap-2 border-b border-hairline bg-surface px-3">
        <div className="flex min-w-0 items-center gap-2">
          <ToolbarTooltipButton tooltip={rd.toggleDrawerTooltip} ariaLabel={rd.toggleDrawerAria} pressed={drawerOpen} active={drawerOpen} onClick={() => setDrawerOpen((v) => !v)}>
            <ListTree className="h-3.5 w-3.5" aria-hidden="true" />{rd.drawerLabel}
          </ToolbarTooltipButton>
          <Tooltip content={book.title} side="bottom">
            <span className="max-w-[120px] truncate text-xs font-medium text-ink lg:max-w-[200px]">{book.title}</span>
          </Tooltip>
          {isEpub
            ? <StatusBadge state="success" label={rd.indexed} className="hidden sm:inline-flex" />
            : <Badge tone={normalizedTier === 'flash' ? 'amber' : 'neutral'} className="hidden sm:inline-flex">{toolbarTierLabel}</Badge>}
        </div>

        <div className="flex shrink-0 items-center gap-1 tabular-nums">
          <ToolbarTooltipButton tooltip={prevLabel} ariaLabel={prevLabel} disabled={pageIdx <= 0} onClick={() => onChangePage(Math.max(0, pageIdx - 1))}><ChevronLeft className="h-3.5 w-3.5" aria-hidden="true" /></ToolbarTooltipButton>
          <Input
            type="text" inputMode="numeric" aria-label={isEpub ? rd.currentChapterAria : rd.currentPageAria} value={pageInput} onChange={(e) => setPageInput(e.target.value)} onBlur={commitPageInput}
            onKeyDown={(e) => { if (e.key === 'Enter') { e.preventDefault(); commitPageInput() } }}
            className="h-7 w-10 px-1 text-center"
          />
          <span className="text-xs text-ink-muted">/ {totalPages}{isEpub && rd.chapterSuffix}</span>
          <ToolbarTooltipButton tooltip={nextLabel} ariaLabel={nextLabel} disabled={pageIdx >= totalPages - 1} onClick={() => onChangePage(Math.min(totalPages - 1, pageIdx + 1))}><ChevronRight className="h-3.5 w-3.5" aria-hidden="true" /></ToolbarTooltipButton>
        </div>

        <div className="flex shrink-0 items-center gap-1">
          {!isEpub && (
            <>
              <SegmentedControl ariaLabel={rd.viewModeAria} size="sm" value={viewMode} testIdPrefix="view-mode" options={VIEW_MODES.map((m) => ({ value: m, label: t.viewMode[m] }))} onValueChange={(mode) => onTypographyChange({ view_mode: mode })} />
              <ToolbarTooltipButton tooltip={rd.bilingualTooltip} ariaLabel={rd.bilingualAria} pressed={bilingualEnabled} active={bilingualEnabled} onClick={onToggleBilingual}><Languages className="h-3.5 w-3.5" aria-hidden="true" />{rd.bilingualLabel}</ToolbarTooltipButton>
              {bilingualEnabled && onTranslationTargetLangChange && (
                <Select ariaLabel={rd.targetLangAria} testId="reader-translation-target-lang" size="sm" value={translationTargetLang} className="w-[106px] shrink-0" options={TRANSLATION_TARGET_LANGS.map((l) => ({ value: l.code, label: l.code === 'auto' ? t.translationTargetAuto : l.label }))} onValueChange={onTranslationTargetLangChange} />
              )}
              <Popover open={pageCopyOpen} onOpenChange={setPageCopyOpen}>
                <Tooltip content={pageBlocks.length === 0 ? rd.pageCopyEmptyTooltip : rd.pageCopyTooltip} side="bottom">
                  <PopoverTrigger render={
                    <Button type="button" size="sm" variant={pageCopyOpen ? 'selected' : 'ghost'} disabled={pageBlocks.length === 0} aria-label={rd.pageCopyAria} data-testid="page-copy-trigger" className={cn('px-2', !pageCopyOpen && 'border border-transparent')}>
                      <Copy className="h-3.5 w-3.5" aria-hidden="true" /><span className="hidden xl:inline">{rd.pageCopyLabel}</span>
                    </Button>
                  } />
                </Tooltip>
                <PopoverContent align="end" sideOffset={6} data-testid="page-copy-popover" className="w-48 space-y-0.5 p-1.5">
                  <p className="px-2 py-1 text-[10px] font-semibold text-ink-muted">{rd.pageCopyHeading(pageIdx + 1)}</p>
                  {PAGE_COPY_FORMATS.filter((fmt) => (fmt !== 'bilingual' || pageHasTranslations) && (fmt !== 'latex' || pageHasLatex)).map((fmt) => {
                    const item = rd.pageCopyItems[fmt]
                    return (
                      <Button key={fmt} type="button" size="sm" variant="ghost" data-testid={`page-copy-${fmt}`} onClick={() => { void copyTextToClipboard(formatPageBlocks(pageBlocks, translations, fmt), item.copyLabel); setPageCopyOpen(false) }} className="w-full justify-start">
                        {item.label}
                      </Button>
                    )
                  })}
                </PopoverContent>
              </Popover>
            </>
          )}
          <ToolbarTooltipButton tooltip={rd.companionTooltip} ariaLabel={rd.companionAria} pressed={companionOpen} active={companionOpen} onClick={onToggleCompanion}><MessageSquareText className="h-3.5 w-3.5" aria-hidden="true" />{rd.companionLabel}</ToolbarTooltipButton>

          <Popover>
            <Tooltip content={rd.moreOptionsTooltip} side="bottom">
              <PopoverTrigger render={<Button size="sm" variant="ghost" aria-label={rd.moreOptionsAria} data-testid="reader-more-trigger"><MoreHorizontal className="h-4 w-4" aria-hidden="true" /></Button>} />
            </Tooltip>
            <PopoverContent className="w-72 space-y-3 p-3.5">
              {!isEpub && (
                <div className="space-y-2 border-b border-hairline pb-3">
                  <div className="flex items-center justify-between gap-2">
                    <p className="text-[11px] font-semibold text-ink">{rd.parseSection}</p>
                    <RouteTargetBadge
                      target={activeOcrDescriptor.provider_id === 'disabled' ? 'disabled' : ocrTarget} label={activeOcrDescriptor.display_name}
                      data-testid="reader-active-ocr-badge" className="max-w-[164px] truncate" title={activeOcrDescriptor.display_name}
                    />
                  </div>
                  {activeOcrDescriptor.supports_parse_tier && activeOcrDescriptor.parse_profiles.length > 0 ? (
                    <div className="flex items-center gap-1.5">
                      <Select ariaLabel={rd.reparseTierAria} testId="reader-reparse-tier-select" size="sm" value={selectedTier} className="flex-1" options={activeOcrDescriptor.parse_profiles.map((p) => ({ value: p.tier, label: p.label }))} onValueChange={setSelectedTier} />
                      {renderReparseButton(selectedTier, rd.reparsePage)}
                    </div>
                  ) : renderReparseButton(activeOcrDescriptor.default_tier, rd.reparseWithCurrent, 'w-full')}
                </div>
              )}
              {snapshots.length > 0 && (
                <details className="border-b border-hairline pb-3 text-[11px]">
                  <summary className="cursor-pointer select-none font-semibold text-ink">{rd.parseDetails}</summary>
                  <div className="folio-scroll mt-2 flex max-h-40 flex-wrap items-center gap-1.5 overflow-y-auto">
                    {snapshots.map((s) => (
                      <Button key={`${s.tier}-${s.engine_id}`} type="button" size="sm" variant="secondary" onClick={() => void handleInspectSnapshot(s)} className="h-auto max-w-full py-1 whitespace-normal wrap-anywhere">
                        {t.tiers[normalizeParseTier(s.tier)].short} · {s.engine_id}
                      </Button>
                    ))}
                  </div>
                </details>
              )}
              {!isEpub && !isImage && (
                <div className="space-y-2 border-b border-hairline pb-3">
                  <div className="flex items-center justify-between text-[11px]">
                    <span className="text-ink-secondary">{rd.originalZoom}</span>
                    <div className="flex items-center gap-1 tabular-nums">
                      <Button size="sm" variant="ghost" aria-label={rd.zoomOutAria} onClick={() => setScale((s) => Math.max(0.8, +(s - 0.2).toFixed(1)))}>−</Button>
                      <span className="w-10 text-center text-ink">{Math.round(scale * 100)}%</span>
                      <Button size="sm" variant="ghost" aria-label={rd.zoomInAria} onClick={() => setScale((s) => Math.min(2.4, +(s + 0.2).toFixed(1)))}>+</Button>
                    </div>
                  </div>
                  <div className="flex items-center justify-between text-[11px]">
                    <span className="text-ink-secondary">{rd.originalDarkInvert}</span>
                    <div className="flex items-center gap-2">
                      <StatusBadge state={darkInvert ? 'enabled' : 'disabled'} />
                      <Switch aria-label={rd.originalDarkInvert} checked={darkInvert} onCheckedChange={(checked) => onTypographyChange({ original_dark_invert: checked })} />
                    </div>
                  </div>
                  <Button size="sm" variant={regionSelectMode ? 'default' : 'secondary'} className="w-full" onClick={() => setRegionSelectMode((v) => !v)}>
                    <Crop className="h-3.5 w-3.5" aria-hidden="true" />{regionSelectMode ? rd.exitRegionSelect : rd.regionSelect}
                  </Button>
                </div>
              )}
              <div className="space-y-2.5 text-[11px]">
                <div className="flex items-center justify-between">
                  <span className="text-ink-secondary">{rd.reflowFont}</span>
                  <FontFamilySelect ariaLabel={rd.reflowFont} value={fontFamily} onChange={(font_family) => onTypographyChange({ font_family })} />
                </div>
                <TypographySliders typography={typography} onChange={onTypographyChange} />
              </div>
            </PopoverContent>
          </Popover>
        </div>
      </div>

      {searchOpen && (
        <div className="flex shrink-0 items-center gap-2 border-b border-hairline bg-surface px-3 py-1.5 text-xs">
          <Input
            autoFocus type="search" value={searchQuery} onChange={(e) => setSearchQuery(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === 'Escape') { setSearchOpen(false); setSearchQuery('') }
              else if (e.key === 'Enter' && !e.nativeEvent.isComposing && e.keyCode !== 229) { e.preventDefault(); jumpToSearchHit(e.shiftKey ? -1 : 1) }
            }}
            placeholder={rd.searchPlaceholder} aria-label={rd.searchAria}
            className="h-7 min-w-0 flex-1"
          />
          {searchQuery.trim() && (
            <div className="flex items-center gap-1 text-[11px] text-ink-muted tabular-nums">
              {(searchHits.length > 0 || searchStatus !== 'failed') && (
                <span role="status">
                  {searchHits.length === 0 && searchStatus === 'pending'
                    ? <StatusBadge state="working" label={rd.searchLoading} />
                    : <Badge>{searchHits.length > 0 ? `${searchHitIdx + 1} / ${searchHits.length}` : rd.searchNoHits}</Badge>}
                </span>
              )}
              {searchStatus === 'failed' && onPrepareSearch && (
                <Button size="sm" variant="ghost" aria-label={rd.searchRetryAria} onClick={onPrepareSearch}>{t.common.retry}</Button>
              )}
              {([[rd.searchPrevAria, -1, ChevronUp], [rd.searchNextAria, 1, ChevronDown]] as const).map(([label, delta, Icon]) => (
                <Button key={label} size="sm" variant="ghost" aria-label={label} disabled={!searchHits.length} onClick={() => jumpToSearchHit(delta)}><Icon className="h-3.5 w-3.5" aria-hidden="true" /></Button>
              ))}
            </div>
          )}
          <Button type="button" size="sm" variant="ghost" onClick={() => { setSearchOpen(false); setSearchQuery('') }}>{t.common.close}</Button>
        </div>
      )}

      <div ref={workspaceContainerRef} className="relative flex min-h-0 flex-1">
        {drawerOpen && (
          <aside className="flex w-64 shrink-0 flex-col border-r border-hairline bg-surface">
            <Tabs value={drawerTab} onValueChange={(v) => setDrawerTab(v as 'toc' | 'excerpts')} className="flex min-h-0 flex-1 flex-col">
              <TabsList aria-label={rd.drawerTabsAria}>
                <TabsTab value="toc" className="flex-1 text-center">{rd.drawerLabel}</TabsTab>
                <TabsTab value="excerpts" className="flex-1 text-center">{rd.excerptsTab(excerpts.length)}</TabsTab>
              </TabsList>
              <TabsPanel value="toc" className="folio-scroll flex-1 overflow-y-auto p-2 text-xs">
                {toc.length === 0 ? <p className="p-2 text-ink-muted">{rd.emptyToc}</p> : <TocTree items={toc} onNavigate={onChangePage} />}
              </TabsPanel>
              <TabsPanel value="excerpts" className="folio-scroll flex-1 overflow-y-auto p-2 text-xs">
                {excerpts.length === 0 ? <p className="p-2 text-ink-muted">{rd.emptyExcerpts}</p> : (
                  <ul className="space-y-2">
                    {excerpts.map((exc) => (
                      <li key={exc.id}>
                        <Button type="button" variant="secondary" size="sm" onClick={() => onJumpToExcerpt(exc)} className="h-auto w-full flex-col items-start gap-1 p-2 text-left whitespace-normal">
                          <span className="line-clamp-3">{exc.quote_text}</span>
                          <Badge>{locale === 'en' ? `${locationUnit} ${exc.page_idx + 1}` : `第 ${exc.page_idx + 1} ${locationUnit}`}</Badge>
                        </Button>
                      </li>
                    ))}
                  </ul>
                )}
              </TabsPanel>
            </Tabs>
          </aside>
        )}

        <div ref={readerPaneRef} className="relative min-w-0 flex-1">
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
                <div data-testid="pip-verify-window" className={cn('absolute bottom-4 right-4 z-20 flex max-w-[calc(100%-2rem)] flex-col overflow-hidden rounded-lg border border-hairline bg-surface shadow-2xl transition-all', pipExpanded ? 'h-[420px] w-[360px]' : 'h-72 w-64')}>
                  <div className="flex shrink-0 items-center justify-between border-b border-hairline px-2.5 py-1 text-[11px] text-ink-secondary">
                    <span>{rd.pipTitle}<Badge>P{pageIdx + 1}</Badge></span>
                    <div className="flex items-center gap-1.5">
                      <Button type="button" size="icon" variant="ghost" aria-label={pipExpanded ? rd.pipShrinkAria : rd.pipExpandAria} onClick={() => setPipExpanded((v) => !v)} className="size-6">
                        {pipExpanded ? <Minimize2 className="h-3 w-3" aria-hidden="true" /> : <Maximize2 className="h-3 w-3" aria-hidden="true" />}
                      </Button>
                      <Button type="button" size="sm" variant="ghost" onClick={() => onTypographyChange({ view_mode: 'split' })}>{rd.expandSplit}</Button>
                    </div>
                  </div>
                  <div className="min-h-0 flex-1 overflow-auto">{renderOriginal()}</div>
                </div>
              )}
            </div>
          )}

          {selectionBar && (() => {
            const blk = selectionBar.block
            const tr = blk ? getBlockTranslation(blk, translations) : undefined
            const isHeading = blk ? ['doc_title', 'paragraph_title', 'heading'].includes(blk.block_type) : false
            const primaryActions: Array<{ key: string; label: string; testId?: string; icon?: React.ReactNode; onClick: () => void }> = [
              { key: 'ask', label: rd.askCompanion, icon: <MessageSquareText className="h-3.5 w-3.5 text-accent-blue" aria-hidden="true" />, onClick: () => onAskSelection(selectionBar.text, blk) },
              ...(blk ? [{ key: 'excerpt', label: rd.excerptAction, icon: <Highlighter className="h-3.5 w-3.5 text-amber-highlight" aria-hidden="true" />, onClick: () => onSaveExcerptSelection(selectionBar.text, blk) }] : []),
              { key: 'dict', label: rd.dictAction, onClick: () => onLookupWord(cleanLookupPhrase(selectionBar.text, 3)) },
            ]
            const copyActions: Array<{ key: string; label: string; testId?: string; icon?: React.ReactNode; onClick: () => void }> = [
              { key: 'plain', label: rd.copyPlain, testId: 'selection-copy-plain', icon: <Copy className="h-3.5 w-3.5" aria-hidden="true" />, onClick: () => void copyTextToClipboard(selectionBar.text, rd.copyPlainToast) },
              ...(blk ? [{
                key: 'md', label: rd.copyMarkdown, testId: 'selection-copy-markdown',
                onClick: () => void copyTextToClipboard(formatBlockCopy({ ...blk, block_type: isHeading ? blk.block_type : 'text', text: selectionBar.text, content_html: null, latex: null }, 'markdown', tr) || selectionBar.text, rd.copyMarkdownToast),
              }] : []),
              ...(tr?.translated_text?.trim() ? [{ key: 'bi', label: rd.copyBilingual, testId: 'selection-copy-bilingual', onClick: () => void copyTextToClipboard(`${selectionBar.text}\n\n${tr.translated_text.trim()}`, rd.copyBilingualToast) }] : []),
            ]
            const actions = [...primaryActions, ...copyActions]
            const dividerIdx = primaryActions.length
            const containerRect = readerPaneRef.current?.getBoundingClientRect() ?? null
            const pos = computeSelectionPopoverStyle(selectionBar.anchor, containerRect, selectionBarSize.w, selectionBarSize.h)
            return (
              <div
                ref={selectionBarRef} role="toolbar" aria-label={rd.selectionToolbarAria} data-testid="ask-on-select-bar"
                style={{ left: `${pos.left}px`, top: `${pos.top}px` }}
                className="absolute z-30 flex max-w-[calc(100%-20px)] flex-wrap items-center gap-0.5 rounded-lg border border-hairline bg-surface-elevated/95 px-1.5 py-1 shadow-xl backdrop-blur-xs"
              >
                {actions.map((a, idx) => (
                  <span key={a.key} className="inline-flex items-center gap-0.5">
                    {idx === dividerIdx && <span className="mx-0.5 h-3.5 w-px bg-hairline" aria-hidden="true" />}
                    <Button size="sm" variant="ghost" data-testid={a.testId} onClick={() => { a.onClick(); setSelectionBar(null) }}>{a.icon}{a.label}</Button>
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

        {companionOpen && companionSlot && (
          <>
            <div
              role="separator" aria-orientation="vertical" aria-label={rd.resizeCompanionAria}
              aria-valuemin={MIN_COMPANION_WIDTH} aria-valuemax={computeMaxCompanionWidth(containerWidth, drawerOpen)} aria-valuenow={companionWidth}
              tabIndex={0} data-testid="companion-resize-handle"
              onPointerDown={handleCompanionResizeStart} onKeyDown={handleCompanionResizeKeyDown}
              onDoubleClick={() => applyCompanionWidth(DEFAULT_COMPANION_WIDTH)}
              className={cn('group/resize relative z-10 w-1.5 shrink-0 cursor-col-resize select-none border-l border-hairline bg-surface transition-colors focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-accent-blue', resizingCompanion ? 'bg-accent-blue/35' : 'hover:bg-accent-blue/25')}
            >
              <span aria-hidden="true" className={cn('pointer-events-none absolute left-1/2 top-1/2 h-8 w-0.5 -translate-x-1/2 -translate-y-1/2 rounded-full transition-colors', resizingCompanion ? 'bg-accent-blue' : 'bg-ink-muted/40 group-hover/resize:bg-accent-blue')} />
            </div>
            <aside data-testid="companion-sidebar" style={{ width: `${companionWidth}px` }} className="flex shrink-0 flex-col bg-surface">{companionSlot}</aside>
          </>
        )}
      </div>

      <Dialog open={Boolean(snapshotPreview)} onOpenChange={(open) => { if (!open) setSnapshotPreview(null) }}>
        <DialogContent showClose className="max-w-2xl">
          <DialogTitle>{rd.snapshotTitle((snapshotPreview?.meta.page_idx ?? 0) + 1, isEpub)}</DialogTitle>
          <DialogDescription className="flex flex-wrap gap-1.5">
            {snapshotPreview && <>
              <Badge>{snapshotPreview.meta.tier}</Badge>
              <Badge className="max-w-full whitespace-normal wrap-anywhere">{snapshotPreview.meta.engine_id}</Badge>
              <Badge>schema {snapshotPreview.meta.schema_version}</Badge>
            </>}
          </DialogDescription>
          <pre className="folio-scroll mt-3 max-h-[60vh] overflow-auto rounded-lg border border-hairline bg-canvas p-3 font-mono text-[11px] text-ink-secondary">{snapshotPreview?.payload}</pre>
          <div className="mt-3 flex justify-end">
            <Button size="sm" variant="secondary" onClick={() => snapshotPreview && void copyTextToClipboard(snapshotPreview.payload, rd.copyJsonToast, false)}>{rd.copyJson}</Button>
          </div>
        </DialogContent>
      </Dialog>
    </div>
  )
}

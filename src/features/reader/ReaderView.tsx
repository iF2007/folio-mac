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
import { extractBlockLatex, formatBlockCopy, formatPageBlocks, getBlockTranslation, type PageCopyFormat } from '@/lib/blockCopy'
import { FONT_LABELS, getTierMeta, SECTION_EMPTY_STATES, TRANSLATION_TARGET_LANGS, VIEW_MODE_LABELS } from '@/lib/copy'
import { writeClipboardText } from '@/lib/format'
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
import { OriginalPdfPane, type PdfCrop } from './OriginalPdfPane'
import { ReflowPane, type SelectionAnchor } from './ReflowPane'

interface ReaderViewProps {
  book: BookRecord | null; pageIdx: number; blocks: ParsedBlockRow[]; toc: PdfTocEntry[]; excerpts: ExcerptRecord[]
  snapshots: SnapshotMeta[]; nativePdfAvailable: boolean; fileUrl: string | null; epubHtml?: string
  effectiveTheme?: 'dark' | 'light'; packChoice?: MinerUPackChoice; ocrDescriptor?: OcrEngineDescriptor
  defaultParseTier?: ParseTier; translations: Record<string, TranslateBlockResult>; bilingualEnabled: boolean
  translationTargetLang?: string; translationRouteKey?: string; typography: ReaderTypography; companionOpen: boolean
  reparsing?: boolean; activeBlockId: string | null; searchTrigger?: number
  searchStatus?: 'pending' | 'ready' | 'failed'
  dictState: { open: boolean; query: string; loading: boolean; result: DictLookupResult | null; error: string | null }
  onChangePage: (pageIdx: number) => void; onSelectBlock: (block: ParsedBlockRow) => void
  onPrepareSearch?: () => void
  onToggleBilingual: () => void; onTranslationTargetLangChange?: (lang: string) => void
  onTypographyChange: (patch: Partial<ReaderTypography>) => void; onToggleCompanion: () => void
  onReparsePage: (tier: ParseTier) => void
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
          <button
            type="button" disabled={typeof item.page_idx !== 'number'}
            onClick={() => typeof item.page_idx === 'number' && onNavigate(item.page_idx)}
            style={{ paddingLeft: `${8 + Math.min(depth, 6) * 12}px` }}
            className="flex w-full cursor-pointer items-center justify-between rounded py-1.5 pr-2 text-left text-ink-secondary hover:bg-surface-elevated hover:text-ink disabled:cursor-default disabled:opacity-60"
          >
            <span className="truncate">{item.title}</span>
            {typeof item.page_idx === 'number' && <span className="ml-2 shrink-0 text-[10px] text-ink-muted tabular-nums">{item.page_idx + 1}</span>}
          </button>
          {item.children?.length ? <TocTree items={item.children} depth={depth + 1} onNavigate={onNavigate} /> : null}
        </li>
      ))}
    </ul>
  )
}

const activeToggleClass = (active: boolean, extra?: string) =>
  cn('border', extra, active ? 'border-accent-blue-border bg-accent-blue-soft font-semibold text-accent-blue hover:bg-accent-blue-soft hover:text-accent-blue' : 'border-transparent')

const TYPOGRAPHY_SLIDERS = [
  { key: 'font_size_px', label: '字号', min: 13, max: 22, step: 1, format: (v: number) => `${v} px` },
  { key: 'line_height', label: '行高', min: 1.4, max: 2.1, step: 0.05, format: (v: number) => v.toFixed(2) },
  { key: 'measure_ch', label: '栏宽', min: 52, max: 88, step: 2, format: (v: number) => `${v} ch` },
] as const
const VIEW_MODES: ReadonlyArray<ViewMode> = ['original', 'split', 'pip', 'reflow']
const PAGE_COPY_ITEMS: ReadonlyArray<{ format: PageCopyFormat; label: string; copyLabel: string }> = [
  { format: 'plain', label: '复制本页纯文本', copyLabel: '本页纯文本' },
  { format: 'markdown', label: '复制本页 Markdown', copyLabel: '本页 Markdown' },
  { format: 'bilingual', label: '复制本页双语', copyLabel: '本页双语' },
  { format: 'latex', label: '复制本页公式 LaTeX', copyLabel: '本页公式 LaTeX' },
]

function ToolbarTooltipButton({ tooltip, ariaLabel, pressed, disabled, active, onClick, children }: {
  tooltip: string; ariaLabel: string; pressed?: boolean; disabled?: boolean; active?: boolean; onClick: () => void; children: React.ReactNode
}) {
  return (
    <Tooltip content={tooltip} side="bottom">
      <Button size="sm" variant="ghost" aria-label={ariaLabel} aria-pressed={pressed} disabled={disabled} onClick={onClick} className={active !== undefined ? activeToggleClass(active) : undefined}>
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
  effectiveTheme = 'dark', packChoice = 'recommended', ocrDescriptor, defaultParseTier,
  translations, bilingualEnabled, translationTargetLang = 'auto', translationRouteKey = '',
  typography, companionOpen, reparsing = false, activeBlockId, searchTrigger = 0, searchStatus = 'ready', dictState,
  onChangePage, onSelectBlock, onPrepareSearch, onToggleBilingual, onTranslationTargetLangChange, onTypographyChange,
  onToggleCompanion, onReparsePage, onRequestTranslateVisible, onAskSelection, onSaveExcerptSelection,
  onLookupWord, onCloseDict, onExplainWordWithCompanion, onRegionSelect, onJumpToExcerpt,
  onBackToLibrary, companionSlot,
}: ReaderViewProps) {
  const activeOcrDescriptor = useMemo(() => ocrDescriptor ?? getOcrEngineDescriptor('mineru_local'), [ocrDescriptor])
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
    const emptyMeta = SECTION_EMPTY_STATES.reader
    return (
      <section className="mx-auto flex w-full max-w-xl flex-1 flex-col justify-center px-6 py-10">
        <EmptyState icon={<BookOpen className="h-5 w-5" aria-hidden="true" />} heading="当前无打开文档" description={emptyMeta.description} actions={<Button variant="default" onClick={onBackToLibrary}>{emptyMeta.actionLabel}</Button>} />
      </section>
    )
  }

  const totalPages = Math.max(1, book.page_count, inferredPages)
  const format = book.file_format.toLowerCase()
  const isEpub = format === 'epub'
  const locationUnit = isEpub ? '章' : '页'
  const prevLabel = isEpub ? '上一章' : '上一页', nextLabel = isEpub ? '下一章' : '下一页'
  const isImage = ['png', 'jpg', 'jpeg', 'webp'].includes(format)
  const normalizedTier = normalizeParseTier(book.parse_tier)
  const bookEngineId = book.engine_id || activeOcrDescriptor.provider_id
  const bookTierProfile = getParseProfileOption(bookEngineId, normalizedTier, [activeOcrDescriptor])
  const toolbarTierBadge = isEpub
    ? '已索引'
    : bookEngineId === 'mineru_local' || bookEngineId.toLowerCase().startsWith('mineru-4.5') || bookEngineId.toLowerCase() === 'mineru'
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
      let formatted = payload ?? '该快照暂无载荷数据。'
      if (payload) { try { formatted = JSON.stringify(JSON.parse(payload), null, 2) } catch { /* raw */ } }
      setSnapshotPreview({ meta, payload: formatted })
    } catch (err: unknown) { toast.error(ipcErrorMessage(err, '读取快照失败')) }
  }

  const copyTextToClipboard = async (text: string, label: string, emptyHint = true) => {
    if (emptyHint && !text.trim()) { toast.info('当前无可复制内容。'); return }
    if (await writeClipboardText(text)) toast.success(`已复制：${label}`)
    else toast.error('无法访问剪贴板。')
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
      onUpgradeAdvanced={(p) => { if (formulaUpgradeTier) { onChangePage(p); onReparsePage(formulaUpgradeTier) } }}
      onTextSelection={(text, block, anchor) => setSelectionBar({ text, block, anchor })} onRequestTranslateVisible={onRequestTranslateVisible}
    />
  )

  const renderOriginal = () =>
    isEpub ? (
      <EpubSandbox
        title={book.title} chapterHtml={epubHtml ?? '<p>正在载入 EPUB 章节…</p>'}
        theme={effectiveTheme} fontFamily={fontFamily} fontSizePx={typography.font_size_px}
        lineHeight={typography.line_height} measureCh={typography.measure_ch}
        onSelectText={(text, anchor) => setSelectionBar({ text, block: pageBlocks[0], anchor })}
      />
    ) : isImage ? (
      <div className="folio-scroll flex h-full w-full items-start justify-center overflow-auto bg-canvas p-5">
        {fileUrl ? <img src={fileUrl} alt={book.title} className="max-h-full max-w-full rounded border border-hairline bg-surface shadow-lg" /> : <p className="text-xs text-ink-muted">无法载入图片原文。</p>}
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
          <ToolbarTooltipButton tooltip="切换目录与摘录侧栏" ariaLabel="切换目录与摘录抽屉" pressed={drawerOpen} active={drawerOpen} onClick={() => setDrawerOpen((v) => !v)}>
            <ListTree className="h-3.5 w-3.5" aria-hidden="true" />目录
          </ToolbarTooltipButton>
          <Tooltip content={book.title} side="bottom">
            <span className="max-w-[120px] truncate text-xs font-medium text-ink lg:max-w-[200px]">{book.title}</span>
          </Tooltip>
          <Badge tone={!isEpub && normalizedTier === 'flash' ? 'amber' : 'neutral'} className="hidden sm:inline-flex">{toolbarTierBadge}</Badge>
        </div>

        <div className="flex shrink-0 items-center gap-1 tabular-nums">
          <ToolbarTooltipButton tooltip={prevLabel} ariaLabel={prevLabel} disabled={pageIdx <= 0} onClick={() => onChangePage(Math.max(0, pageIdx - 1))}><ChevronLeft className="h-3.5 w-3.5" aria-hidden="true" /></ToolbarTooltipButton>
          <input
            type="text" inputMode="numeric" aria-label={isEpub ? '当前章节' : '当前页码'} value={pageInput} onChange={(e) => setPageInput(e.target.value)} onBlur={commitPageInput}
            onKeyDown={(e) => { if (e.key === 'Enter') { e.preventDefault(); commitPageInput() } }}
            className="h-6 w-10 rounded border border-hairline bg-canvas text-center text-xs text-ink focus:border-accent-blue focus:outline-none"
          />
          <span className="text-xs text-ink-muted">/ {totalPages}{isEpub && ' 章'}</span>
          <ToolbarTooltipButton tooltip={nextLabel} ariaLabel={nextLabel} disabled={pageIdx >= totalPages - 1} onClick={() => onChangePage(Math.min(totalPages - 1, pageIdx + 1))}><ChevronRight className="h-3.5 w-3.5" aria-hidden="true" /></ToolbarTooltipButton>
        </div>

        <div className="flex shrink-0 items-center gap-1">
          {!isEpub && (
            <>
              <SegmentedControl ariaLabel="阅读视图模式" size="sm" value={viewMode} testIdPrefix="view-mode" options={VIEW_MODES.map((m) => ({ value: m, label: VIEW_MODE_LABELS[m] }))} onValueChange={(mode) => onTypographyChange({ view_mode: mode })} />
              <ToolbarTooltipButton tooltip="切换交错双语翻译" ariaLabel="切换双语对照" pressed={bilingualEnabled} active={bilingualEnabled} onClick={onToggleBilingual}><Languages className="h-3.5 w-3.5" aria-hidden="true" />双语</ToolbarTooltipButton>
              {bilingualEnabled && onTranslationTargetLangChange && (
                <Select ariaLabel="翻译目标语言" testId="reader-translation-target-lang" size="sm" value={translationTargetLang} className="w-[106px] shrink-0" options={TRANSLATION_TARGET_LANGS.map((l) => ({ value: l.code, label: l.label }))} onValueChange={onTranslationTargetLangChange} />
              )}
              <Popover open={pageCopyOpen} onOpenChange={setPageCopyOpen}>
                <Tooltip content={pageBlocks.length === 0 ? '当前页尚未生成重排文本块，暂不可复制' : '复制本页识别内容'} side="bottom">
                  <PopoverTrigger render={
                    <Button type="button" size="sm" variant="ghost" disabled={pageBlocks.length === 0} aria-label="复制本页" data-testid="page-copy-trigger" className={activeToggleClass(pageCopyOpen, 'px-2')}>
                      <Copy className="h-3.5 w-3.5" aria-hidden="true" /><span className="hidden xl:inline">复制本页</span>
                    </Button>
                  } />
                </Tooltip>
                <PopoverContent align="end" sideOffset={6} data-testid="page-copy-popover" className="w-48 space-y-0.5 p-1.5">
                  <p className="px-2 py-1 text-[10px] font-semibold text-ink-muted">第 {pageIdx + 1} 页批量复制</p>
                  {PAGE_COPY_ITEMS.filter((it) => (it.format !== 'bilingual' || pageHasTranslations) && (it.format !== 'latex' || pageHasLatex)).map((it) => (
                    <button key={it.format} type="button" data-testid={`page-copy-${it.format}`} onClick={() => { void copyTextToClipboard(formatPageBlocks(pageBlocks, translations, it.format), it.copyLabel); setPageCopyOpen(false) }} className="flex w-full cursor-pointer items-center rounded-md px-2 py-1.5 text-left text-xs text-ink hover:bg-accent-blue-soft hover:text-accent-blue">
                      {it.label}
                    </button>
                  ))}
                </PopoverContent>
              </Popover>
            </>
          )}
          <ToolbarTooltipButton tooltip="打开或关闭伴读面板" ariaLabel="开关伴读面板" pressed={companionOpen} active={companionOpen} onClick={onToggleCompanion}><MessageSquareText className="h-3.5 w-3.5" aria-hidden="true" />伴读</ToolbarTooltipButton>

          <Popover>
            <Tooltip content="更多阅读与排版选项" side="bottom">
              <PopoverTrigger render={<Button size="sm" variant="ghost" aria-label="更多阅读选项" data-testid="reader-more-trigger"><MoreHorizontal className="h-4 w-4" aria-hidden="true" /></Button>} />
            </Tooltip>
            <PopoverContent className="w-72 space-y-3 p-3.5">
              {!isEpub && (
                <div className="space-y-2 border-b border-hairline pb-3">
                  <div className="flex items-center justify-between gap-2">
                    <p className="text-[11px] font-semibold text-ink">解析与重排</p>
                    <Badge tone="neutral" data-testid="reader-active-ocr-badge" className="max-w-[164px] truncate" title={activeOcrDescriptor.display_name}><span className="truncate">{activeOcrDescriptor.display_name}</span></Badge>
                  </div>
                  {activeOcrDescriptor.supports_parse_tier && activeOcrDescriptor.parse_profiles.length > 0 ? (
                    <div className="flex items-center gap-1.5">
                      <Select ariaLabel="选择重解析档位" testId="reader-reparse-tier-select" size="sm" value={selectedTier} className="flex-1" options={activeOcrDescriptor.parse_profiles.map((p) => ({ value: p.tier, label: p.label }))} onValueChange={setSelectedTier} />
                      {renderReparseButton(selectedTier, '重排当前页')}
                    </div>
                  ) : renderReparseButton(activeOcrDescriptor.default_tier, '使用当前引擎重排当前页', 'w-full')}
                </div>
              )}
              {snapshots.length > 0 && (
                <details className="border-b border-hairline pb-3 text-[11px]">
                  <summary className="cursor-pointer select-none font-semibold text-ink">解析详情</summary>
                  <div className="folio-scroll mt-2 flex max-h-40 flex-wrap items-center gap-1.5 overflow-y-auto">
                    {snapshots.map((s) => (
                      <button key={`${s.tier}-${s.engine_id}`} type="button" onClick={() => void handleInspectSnapshot(s)} className="cursor-pointer rounded-full border border-hairline bg-surface px-2 py-0.5 text-ink-secondary hover:border-accent-blue hover:text-accent-blue">
                        {getTierMeta(s.tier).short} · {s.engine_id}
                      </button>
                    ))}
                  </div>
                </details>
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
                    <Crop className="h-3.5 w-3.5" aria-hidden="true" />{regionSelectMode ? '退出框选' : '框选截图'}
                  </Button>
                </div>
              )}
              <div className="space-y-2.5 text-[11px]">
                <div className="flex items-center justify-between">
                  <span className="text-ink-secondary">重排字体</span>
                  <SegmentedControl ariaLabel="重排字体" size="sm" value={fontFamily} options={(['sans', 'serif'] as const).map((f) => ({ value: f, label: FONT_LABELS[f] }))} onValueChange={(f) => onTypographyChange({ font_family: f })} />
                </div>
                {TYPOGRAPHY_SLIDERS.map((s) => (
                  <label key={s.key} className="block space-y-1">
                    <span className="flex justify-between text-ink-secondary tabular-nums"><span>{s.label}</span><span>{s.format(typography[s.key])}</span></span>
                    <input type="range" min={s.min} max={s.max} step={s.step} value={typography[s.key]} onChange={(e) => onTypographyChange({ [s.key]: Number(e.target.value) })} className="w-full" />
                  </label>
                ))}
              </div>
            </PopoverContent>
          </Popover>
        </div>
      </div>

      {searchOpen && (
        <div className="flex shrink-0 items-center gap-2 border-b border-hairline bg-surface px-3 py-1.5 text-xs">
          <input
            autoFocus type="search" value={searchQuery} onChange={(e) => setSearchQuery(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === 'Escape') { setSearchOpen(false); setSearchQuery('') }
              else if (e.key === 'Enter' && !e.nativeEvent.isComposing && e.keyCode !== 229) { e.preventDefault(); jumpToSearchHit(e.shiftKey ? -1 : 1) }
            }}
            placeholder="搜索文档（Enter 下一处 / Shift+Enter 上一处）…" aria-label="文档内搜索"
            className="h-7 flex-1 rounded border border-hairline bg-canvas px-2.5 text-xs text-ink placeholder:text-ink-muted focus:border-accent-blue focus:outline-none"
          />
          {searchQuery.trim() && (
            <div className="flex items-center gap-1 text-[11px] text-ink-muted tabular-nums">
              {(searchHits.length > 0 || searchStatus !== 'failed') && (
                <span role="status">{searchHits.length > 0 ? `${searchHitIdx + 1} / ${searchHits.length}` : searchStatus === 'pending' ? '正在读取全文…' : '0 处匹配'}</span>
              )}
              {searchStatus === 'failed' && onPrepareSearch && (
                <Button size="sm" variant="ghost" aria-label="重试全文搜索" onClick={onPrepareSearch}>重试</Button>
              )}
              {([['上一处匹配', -1, ChevronUp], ['下一处匹配', 1, ChevronDown]] as const).map(([label, delta, Icon]) => (
                <Button key={label} size="sm" variant="ghost" aria-label={label} disabled={!searchHits.length} onClick={() => jumpToSearchHit(delta)}><Icon className="h-3.5 w-3.5" aria-hidden="true" /></Button>
              ))}
            </div>
          )}
          <button type="button" onClick={() => { setSearchOpen(false); setSearchQuery('') }} className="cursor-pointer text-[11px] text-ink-muted hover:text-ink">关闭</button>
        </div>
      )}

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
                {excerpts.length === 0 ? <p className="p-2 text-ink-muted">本书暂无摘录。划词后点击「摘录」保存。</p> : (
                  <ul className="space-y-2">
                    {excerpts.map((exc) => (
                      <li key={exc.id}>
                        <button type="button" onClick={() => onJumpToExcerpt(exc)} className="w-full cursor-pointer rounded border border-hairline bg-surface-elevated p-2 text-left hover:border-amber-highlight/60">
                          <p className="line-clamp-3 text-ink">{exc.quote_text}</p>
                          <p className="mt-1 text-[10px] text-ink-muted tabular-nums">第 {exc.page_idx + 1} {locationUnit}</p>
                        </button>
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
                <div data-testid="pip-verify-window" className={cn('absolute bottom-4 right-4 z-20 max-w-[calc(100%-2rem)] overflow-hidden rounded-lg border border-hairline bg-surface shadow-2xl transition-all', pipExpanded ? 'h-[420px] w-[360px]' : 'h-72 w-64')}>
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

          {selectionBar && (() => {
            const blk = selectionBar.block
            const tr = blk ? getBlockTranslation(blk, translations) : undefined
            const isHeading = blk ? ['doc_title', 'paragraph_title', 'heading'].includes(blk.block_type) : false
            const primaryActions: Array<{ key: string; label: string; testId?: string; icon?: React.ReactNode; onClick: () => void }> = [
              { key: 'ask', label: '问伴读', icon: <MessageSquareText className="h-3.5 w-3.5 text-accent-blue" aria-hidden="true" />, onClick: () => onAskSelection(selectionBar.text, blk) },
              ...(blk ? [{ key: 'excerpt', label: '摘录', icon: <Highlighter className="h-3.5 w-3.5 text-amber-highlight" aria-hidden="true" />, onClick: () => onSaveExcerptSelection(selectionBar.text, blk) }] : []),
              { key: 'dict', label: '查词', onClick: () => onLookupWord(cleanLookupPhrase(selectionBar.text, 3)) },
            ]
            const copyActions: Array<{ key: string; label: string; testId?: string; icon?: React.ReactNode; onClick: () => void }> = [
              { key: 'plain', label: '复制', testId: 'selection-copy-plain', icon: <Copy className="h-3.5 w-3.5" aria-hidden="true" />, onClick: () => void copyTextToClipboard(selectionBar.text, '选区纯文本') },
              ...(blk ? [{
                key: 'md', label: '复制 Markdown', testId: 'selection-copy-markdown',
                onClick: () => void copyTextToClipboard(formatBlockCopy({ ...blk, block_type: isHeading ? blk.block_type : 'text', text: selectionBar.text, content_html: null, latex: null }, 'markdown', tr) || selectionBar.text, '选区 Markdown'),
              }] : []),
              ...(tr?.translated_text?.trim() ? [{ key: 'bi', label: '复制双语', testId: 'selection-copy-bilingual', onClick: () => void copyTextToClipboard(`${selectionBar.text}\n\n${tr.translated_text.trim()}`, '选区双语') }] : []),
            ]
            const actions = [...primaryActions, ...copyActions]
            const dividerIdx = primaryActions.length
            const containerRect = readerPaneRef.current?.getBoundingClientRect() ?? null
            const pos = computeSelectionPopoverStyle(selectionBar.anchor, containerRect, selectionBarSize.w, selectionBarSize.h)
            return (
              <div
                ref={selectionBarRef} role="toolbar" aria-label="划词操作" data-testid="ask-on-select-bar"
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
              role="separator" aria-orientation="vertical" aria-label="调整伴读区域宽度"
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
          <DialogTitle>解析快照 · 第 {(snapshotPreview?.meta.page_idx ?? 0) + 1} {locationUnit}</DialogTitle>
          <DialogDescription>{snapshotPreview ? `${snapshotPreview.meta.tier} · ${snapshotPreview.meta.engine_id} · schema ${snapshotPreview.meta.schema_version}` : ''}</DialogDescription>
          <pre className="folio-scroll mt-3 max-h-[60vh] overflow-auto rounded-lg border border-hairline bg-canvas p-3 font-mono text-[11px] text-ink-secondary">{snapshotPreview?.payload}</pre>
          <div className="mt-3 flex justify-end">
            <Button size="sm" variant="secondary" onClick={() => snapshotPreview && void copyTextToClipboard(snapshotPreview.payload, '快照 JSON', false)}>复制 JSON</Button>
          </div>
        </DialogContent>
      </Dialog>
    </div>
  )
}

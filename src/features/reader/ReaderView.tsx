import {
  BookOpen,
  ChevronDown,
  ChevronLeft,
  ChevronRight,
  ChevronUp,
  Crop,
  Highlighter,
  Languages,
  ListTree,
  Loader2,
  Maximize2,
  MessageSquareText,
  Minimize2,
  MoreHorizontal,
  RefreshCw,
} from 'lucide-react'
import { useEffect, useMemo, useRef, useState } from 'react'
import { Group, Panel, Separator } from 'react-resizable-panels'
import { toast } from 'sonner'
import { Badge } from '@/components/ui/badge'
import { Button } from '@/components/ui/button'
import { Dialog, DialogContent, DialogDescription, DialogTitle } from '@/components/ui/dialog'
import { EmptyState } from '@/components/ui/empty-state'
import { Popover, PopoverContent, PopoverTrigger } from '@/components/ui/popover'
import { Select } from '@/components/ui/select'
import { Switch } from '@/components/ui/switch'
import { Tabs, TabsList, TabsPanel, TabsTab } from '@/components/ui/tabs'
import {
  FONT_LABELS,
  SECTION_EMPTY_STATES,
  TIER_META,
  VIEW_MODE_LABELS,
} from '@/lib/copy'
import {
  ipc,
  ipcErrorMessage,
  isTauriRuntime,
  type BookRecord,
  type ExcerptRecord,
  type NormalizedRect,
  type ParsedBlockRow,
  type ParseTier,
  type PdfTocEntry,
  type ReaderTypography,
  type SnapshotMeta,
  type TranslateBlockResult,
  type ViewMode,
} from '@/lib/ipc'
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
  translations: Record<string, TranslateBlockResult>
  bilingualEnabled: boolean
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
  onTypographyChange: (patch: Partial<ReaderTypography>) => void
  onToggleCompanion: () => void
  onReparsePage: (tier: ParseTier) => void
  onRequestTranslateVisible: (blocks: ParsedBlockRow[]) => void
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

function cleanLookupPhrase(raw: string): string {
  const trimmed = raw
    .trim()
    .replace(/^[^A-Za-z0-9\u4e00-\u9fa5]+|[^A-Za-z0-9\u4e00-\u9fa5]+$/g, '')
  const words = trimmed.split(/\s+/).filter(Boolean)
  if (words.length <= 3) return trimmed
  return words.slice(0, 3).join(' ')
}

function TocTree({
  items,
  depth = 0,
  onNavigate,
}: {
  items: ReadonlyArray<PdfTocEntry>
  depth?: number
  onNavigate: (pageIdx: number) => void
}) {
  if (depth > 12 || items.length === 0) return null
  return (
    <ul className="space-y-0.5">
      {items.map((item, i) => (
        <li key={`${depth}-${i}-${item.title}`}>
          <button
            type="button"
            disabled={typeof item.page_idx !== 'number'}
            onClick={() => {
              if (typeof item.page_idx === 'number') onNavigate(item.page_idx)
            }}
            style={{ paddingLeft: `${8 + Math.min(depth, 6) * 12}px` }}
            className="flex w-full items-center justify-between rounded py-1.5 pr-2 text-left text-ink-secondary hover:bg-surface-elevated hover:text-ink disabled:cursor-default disabled:opacity-60 cursor-pointer"
          >
            <span className="truncate">{item.title}</span>
            {typeof item.page_idx === 'number' && (
              <span className="ml-2 shrink-0 text-[10px] text-ink-muted tabular-nums">
                {item.page_idx + 1}
              </span>
            )}
          </button>
          {item.children && item.children.length > 0 && (
            <TocTree items={item.children} depth={depth + 1} onNavigate={onNavigate} />
          )}
        </li>
      ))}
    </ul>
  )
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
  translations,
  bilingualEnabled,
  typography,
  companionOpen,
  reparsing = false,
  activeBlockId,
  searchTrigger = 0,
  dictState,
  onChangePage,
  onSelectBlock,
  onToggleBilingual,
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
  const [drawerOpen, setDrawerOpen] = useState(false)
  const [drawerTab, setDrawerTab] = useState<'toc' | 'excerpts'>('toc')
  const [scale, setScale] = useState(1.4)
  const [selectedTier, setSelectedTier] = useState<ParseTier>('high')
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
  const selectionBarRef = useRef<HTMLDivElement | null>(null)

  const { view_mode: viewMode, font_family: fontFamily, original_dark_invert: darkInvert } = typography

  useEffect(() => {
    setPageInput(String(pageIdx + 1))
  }, [pageIdx])

  useEffect(() => {
    if (searchTrigger > 0 && book) {
      setSearchOpen(true)
    }
  }, [searchTrigger, book])

  // Cmd+F opens search only when a document is open.
  useEffect(() => {
    if (!book) return
    function onKeyDown(e: KeyboardEvent) {
      if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === 'f') {
        e.preventDefault()
        setSearchOpen(true)
      }
    }
    window.addEventListener('keydown', onKeyDown)
    return () => window.removeEventListener('keydown', onKeyDown)
  }, [book])

  // Dismiss selectionBar on Escape, outside click, or cleared text selection.
  useEffect(() => {
    if (!selectionBar) return
    function onKeyDown(e: KeyboardEvent) {
      if (e.key === 'Escape') setSelectionBar(null)
    }
    function onPointerDown(e: PointerEvent) {
      if (selectionBarRef.current && !selectionBarRef.current.contains(e.target as Node)) {
        setSelectionBar(null)
      }
    }
    function onSelectionChange() {
      const sel = String(window.getSelection() ?? '').trim()
      if (!sel) setSelectionBar(null)
    }
    document.addEventListener('keydown', onKeyDown)
    document.addEventListener('pointerdown', onPointerDown)
    document.addEventListener('selectionchange', onSelectionChange)
    return () => {
      document.removeEventListener('keydown', onKeyDown)
      document.removeEventListener('pointerdown', onPointerDown)
      document.removeEventListener('selectionchange', onSelectionChange)
    }
  }, [selectionBar])

  const searchHits = useMemo(() => {
    const q = searchQuery.trim().toLowerCase()
    if (!q) return []
    return blocks.filter((b) =>
      [b.text, b.latex ?? '', b.content_html ?? ''].join(' ').toLowerCase().includes(q),
    )
  }, [blocks, searchQuery])

  useEffect(() => {
    setSearchHitIdx(0)
  }, [searchQuery])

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

  const inferredPages = blocks.reduce((m, b) => Math.max(m, b.page_idx + 1), 0)
  const totalPages = Math.max(1, book.page_count, inferredPages)
  // Strict per-page filter: never dump all pages when the current page has 0 parsed blocks.
  const pageBlocks = blocks.filter((b) => b.page_idx === pageIdx)
  const format = book.file_format.toLowerCase()
  const isEpub = format === 'epub'
  const isImage = ['png', 'jpg', 'jpeg', 'webp'].includes(format)
  const tierInfo = TIER_META[book.parse_tier as ParseTier]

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

  const renderReflow = () =>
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
    ) : (
      <ReflowPane
        bookId={book.id}
        blocks={pageBlocks}
        activeBlockId={activeBlockId}
        bilingualEnabled={bilingualEnabled}
        translations={translations}
        fontFamily={fontFamily}
        fontSizePx={typography.font_size_px}
        lineHeight={typography.line_height}
        measureCh={typography.measure_ch}
        onSelectBlock={onSelectBlock}
        onUpgradeAdvanced={(p) => {
          onChangePage(p)
          onReparsePage('xhigh')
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
        blocks={blocks}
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
      <div className="flex h-11 shrink-0 items-center justify-between gap-2 border-b border-hairline bg-surface px-3">
        {/* Left: Drawer + Book Title + Tier */}
        <div className="flex min-w-0 items-center gap-2">
          <Button
            size="sm"
            variant={drawerOpen ? 'secondary' : 'ghost'}
            onClick={() => setDrawerOpen((v) => !v)}
            aria-label="切换目录与摘录抽屉"
          >
            <ListTree className="h-3.5 w-3.5" aria-hidden="true" />
            目录
          </Button>
          <span className="max-w-[140px] truncate text-xs font-medium text-ink lg:max-w-[220px]" title={book.title}>
            {book.title}
          </span>
          <Badge tone={!isEpub && book.parse_tier === 'flash' ? 'amber' : 'neutral'} className="hidden sm:inline-flex">
            {isEpub ? '已索引' : (tierInfo?.short ?? book.parse_tier)}
          </Badge>
        </div>

        {/* Center: Page Jump */}
        <div className="flex shrink-0 items-center gap-1 tabular-nums">
          <Button
            size="sm"
            variant="ghost"
            disabled={pageIdx <= 0}
            onClick={() => onChangePage(Math.max(0, pageIdx - 1))}
            aria-label="上一页"
          >
            <ChevronLeft className="h-3.5 w-3.5" aria-hidden="true" />
          </Button>
          <input
            type="text"
            inputMode="numeric"
            aria-label="当前页码"
            value={pageInput}
            onChange={(e) => setPageInput(e.target.value)}
            onBlur={commitPageInput}
            onKeyDown={(e) => {
              if (e.key === 'Enter') {
                e.preventDefault()
                commitPageInput()
              }
            }}
            className="h-6 w-10 rounded border border-hairline bg-canvas text-center text-xs text-ink focus:border-accent-blue focus:outline-none"
          />
          <span className="text-xs text-ink-muted">/ {totalPages}</span>
          <Button
            size="sm"
            variant="ghost"
            disabled={pageIdx >= totalPages - 1}
            onClick={() => onChangePage(Math.min(totalPages - 1, pageIdx + 1))}
            aria-label="下一页"
          >
            <ChevronRight className="h-3.5 w-3.5" aria-hidden="true" />
          </Button>
        </div>

        {/* Right: Segmented View Modes + Bilingual + Companion + Overflow Popover */}
        <div className="flex shrink-0 items-center gap-1">
          <div
            className="inline-flex items-center rounded-md border border-hairline bg-canvas p-0.5"
            role="group"
            aria-label="阅读视图模式"
          >
            {(['original', 'split', 'pip', 'reflow'] as ViewMode[]).map((mode) => {
              const active = viewMode === mode
              return (
                <button
                  key={mode}
                  type="button"
                  aria-pressed={active}
                  onClick={() => onTypographyChange({ view_mode: mode })}
                  data-testid={`view-mode-${mode}`}
                  className={cn(
                    'rounded px-2 py-0.5 text-[11px] font-medium transition-colors whitespace-nowrap cursor-pointer',
                    active
                      ? 'bg-surface-elevated text-ink shadow-xs'
                      : 'text-ink-muted hover:text-ink',
                  )}
                >
                  {VIEW_MODE_LABELS[mode]}
                </button>
              )
            })}
          </div>

          <Button
            size="sm"
            variant={bilingualEnabled ? 'secondary' : 'ghost'}
            onClick={onToggleBilingual}
            aria-label="切换双语对照"
          >
            <Languages className="h-3.5 w-3.5" aria-hidden="true" />
            双语
          </Button>

          <Button
            size="sm"
            variant={companionOpen ? 'secondary' : 'ghost'}
            onClick={onToggleCompanion}
            aria-label="开关伴读面板"
          >
            <MessageSquareText className="h-3.5 w-3.5" aria-hidden="true" />
            伴读
          </Button>

          {/* Overflow Popover (⋯): Zoom, Parse/Reparse, Dark Invert, Typography, Region Crop */}
          <Popover>
            <PopoverTrigger
              render={
                <Button size="sm" variant="ghost" aria-label="更多阅读选项" data-testid="reader-more-trigger">
                  <MoreHorizontal className="h-4 w-4" aria-hidden="true" />
                </Button>
              }
            />
            <PopoverContent className="w-72 space-y-3 p-3.5">
              {/* Parse Tier & Reparse */}
              {!isEpub && (
              <div className="space-y-2 border-b border-hairline pb-3">
                <p className="text-[11px] font-semibold text-ink">解析与重排</p>
                <div className="flex items-center gap-1.5">
                  <Select
                    ariaLabel="选择重解析档位"
                    size="sm"
                    value={selectedTier}
                    className="flex-1"
                    options={(['flash', 'medium', 'high', 'xhigh'] as ParseTier[]).map((t) => ({
                      value: t,
                      label: TIER_META[t].label,
                    }))}
                    onValueChange={setSelectedTier}
                  />
                  <Button
                    size="sm"
                    variant="default"
                    disabled={reparsing}
                    onClick={() => onReparsePage(selectedTier)}
                  >
                    {reparsing ? (
                      <Loader2 className="h-3 w-3 animate-spin" aria-hidden="true" />
                    ) : (
                      <RefreshCw className="h-3 w-3" aria-hidden="true" />
                    )}
                    重排当前页
                  </Button>
                </div>
              </div>
              )}

              {/* Original PDF Tools */}
              {!isEpub && (
                <div className="space-y-2 border-b border-hairline pb-3">
                  <div className="flex items-center justify-between text-[11px]">
                    <span className="text-ink-secondary">原版缩放</span>
                    <div className="flex items-center gap-1 tabular-nums">
                      <Button
                        size="sm"
                        variant="ghost"
                        aria-label="缩小原版"
                        onClick={() => setScale((s) => Math.max(0.8, +(s - 0.2).toFixed(1)))}
                      >
                        −
                      </Button>
                      <span className="w-10 text-center text-ink">{Math.round(scale * 100)}%</span>
                      <Button
                        size="sm"
                        variant="ghost"
                        aria-label="放大原版"
                        onClick={() => setScale((s) => Math.min(2.4, +(s + 0.2).toFixed(1)))}
                      >
                        +
                      </Button>
                    </div>
                  </div>

                  <div className="flex items-center justify-between text-[11px]">
                    <span className="text-ink-secondary">原版暗色反相</span>
                    <div className="flex items-center gap-2">
                      <span className="text-[10px] text-ink-muted">
                        {darkInvert ? '已开启' : '已关闭'}
                      </span>
                      <Switch
                        aria-label="原版暗色反相"
                        checked={darkInvert}
                        onCheckedChange={(checked) =>
                          onTypographyChange({ original_dark_invert: checked })
                        }
                      />
                    </div>
                  </div>

                  <Button
                    size="sm"
                    variant={regionSelectMode ? 'default' : 'secondary'}
                    className="w-full"
                    onClick={() => setRegionSelectMode((v) => !v)}
                  >
                    <Crop className="h-3.5 w-3.5" aria-hidden="true" />
                    {regionSelectMode ? '退出框选' : '框选截图'}
                  </Button>
                </div>
              )}

              {/* Typography Sliders */}
              <div className="space-y-2.5 text-[11px]">
                <div className="flex items-center justify-between">
                  <span className="text-ink-secondary">重排字体</span>
                  <div className="flex gap-1">
                    {(['sans', 'serif'] as const).map((f) => (
                      <Button
                        key={f}
                        size="sm"
                        variant={fontFamily === f ? 'default' : 'secondary'}
                        onClick={() => onTypographyChange({ font_family: f })}
                      >
                        {FONT_LABELS[f]}
                      </Button>
                    ))}
                  </div>
                </div>

                <label className="block space-y-1">
                  <span className="flex justify-between text-ink-secondary tabular-nums">
                    <span>字号</span>
                    <span>{typography.font_size_px} px</span>
                  </span>
                  <input
                    type="range"
                    min={13}
                    max={22}
                    step={1}
                    value={typography.font_size_px}
                    onChange={(e) => onTypographyChange({ font_size_px: Number(e.target.value) })}
                    className="w-full"
                  />
                </label>

                <label className="block space-y-1">
                  <span className="flex justify-between text-ink-secondary tabular-nums">
                    <span>行高</span>
                    <span>{typography.line_height.toFixed(2)}</span>
                  </span>
                  <input
                    type="range"
                    min={1.4}
                    max={2.1}
                    step={0.05}
                    value={typography.line_height}
                    onChange={(e) => onTypographyChange({ line_height: Number(e.target.value) })}
                    className="w-full"
                  />
                </label>

                <label className="block space-y-1">
                  <span className="flex justify-between text-ink-secondary tabular-nums">
                    <span>栏宽</span>
                    <span>{typography.measure_ch} ch</span>
                  </span>
                  <input
                    type="range"
                    min={52}
                    max={88}
                    step={2}
                    value={typography.measure_ch}
                    onChange={(e) => onTypographyChange({ measure_ch: Number(e.target.value) })}
                    className="w-full"
                  />
                </label>
              </div>
            </PopoverContent>
          </Popover>
        </div>
      </div>

      {/* Clickable Multi-tier / Multi-engine Snapshot Compare Strip */}
      {snapshots.length > 0 && (
        <div className="flex shrink-0 flex-wrap items-center gap-1.5 border-b border-hairline bg-surface-elevated/60 px-3 py-1 text-[11px] text-ink-secondary">
          <span>本页快照（{snapshots.length}）：</span>
          {snapshots.map((s) => (
            <button
              key={`${s.tier}-${s.engine_id}`}
              type="button"
              onClick={() => void handleInspectSnapshot(s)}
              className="rounded-full border border-hairline bg-surface px-2 py-0.5 text-[11px] text-ink-secondary hover:border-accent-blue hover:text-accent-blue cursor-pointer"
            >
              {TIER_META[s.tier as ParseTier]?.short ?? s.tier} · {s.engine_id}
            </button>
          ))}
        </div>
      )}

      {/* In-page search bar (Cmd+F) with prev/next & counter */}
      {searchOpen && (
        <div className="flex shrink-0 items-center gap-2 border-b border-hairline bg-surface px-3 py-1.5 text-xs">
          <input
            autoFocus
            type="search"
            value={searchQuery}
            onChange={(e) => setSearchQuery(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === 'Escape') {
                setSearchOpen(false)
                setSearchQuery('')
              } else if (e.key === 'Enter') {
                e.preventDefault()
                if (e.nativeEvent.isComposing || e.keyCode === 229) return
                jumpToSearchHit(e.shiftKey ? -1 : 1)
              }
            }}
            placeholder="在已解析块中搜索（Enter 下一处 / Shift+Enter 上一处）…"
            aria-label="文档内搜索"
            className="h-7 flex-1 rounded border border-hairline bg-canvas px-2.5 text-xs text-ink placeholder:text-ink-muted focus:border-accent-blue focus:outline-none"
          />
          {searchQuery.trim() && (
            <div className="flex items-center gap-1 text-[11px] text-ink-muted tabular-nums">
              <span>{searchHits.length > 0 ? `${searchHitIdx + 1} / ${searchHits.length}` : '0 处匹配'}</span>
              <Button
                size="sm"
                variant="ghost"
                aria-label="上一处匹配"
                disabled={searchHits.length === 0}
                onClick={() => jumpToSearchHit(-1)}
              >
                <ChevronUp className="h-3.5 w-3.5" aria-hidden="true" />
              </Button>
              <Button
                size="sm"
                variant="ghost"
                aria-label="下一处匹配"
                disabled={searchHits.length === 0}
                onClick={() => jumpToSearchHit(1)}
              >
                <ChevronDown className="h-3.5 w-3.5" aria-hidden="true" />
              </Button>
            </div>
          )}
          <button
            type="button"
            onClick={() => {
              setSearchOpen(false)
              setSearchQuery('')
            }}
            className="text-[11px] text-ink-muted hover:text-ink cursor-pointer"
          >
            关闭
          </button>
        </div>
      )}

      {/* Workspace Area */}
      <div className="relative flex min-h-0 flex-1">
        {/* Left TOC / Excerpts Drawer with proper WAI-ARIA Tabs */}
        {drawerOpen && (
          <aside className="flex w-64 shrink-0 flex-col border-r border-hairline bg-surface">
            <Tabs
              value={drawerTab}
              onValueChange={(v) => setDrawerTab(v as 'toc' | 'excerpts')}
              className="flex min-h-0 flex-1 flex-col"
            >
              <TabsList aria-label="侧栏内容">
                <TabsTab value="toc" className="flex-1 text-center">
                  目录
                </TabsTab>
                <TabsTab value="excerpts" className="flex-1 text-center">
                  摘录 ({excerpts.length})
                </TabsTab>
              </TabsList>
              <TabsPanel value="toc" className="folio-scroll flex-1 overflow-y-auto p-2 text-xs">
                {toc.length === 0 ? (
                  <p className="p-2 text-ink-muted">未提取到文档目录。</p>
                ) : (
                  <TocTree items={toc} onNavigate={onChangePage} />
                )}
              </TabsPanel>
              <TabsPanel value="excerpts" className="folio-scroll flex-1 overflow-y-auto p-2 text-xs">
                {excerpts.length === 0 ? (
                  <p className="p-2 text-ink-muted">本书暂无摘录。划词后点击「摘录」保存。</p>
                ) : (
                  <ul className="space-y-2">
                    {excerpts.map((exc) => (
                      <li key={exc.id}>
                        <button
                          type="button"
                          onClick={() => onJumpToExcerpt(exc)}
                          className="w-full rounded border border-hairline bg-surface-elevated p-2 text-left hover:border-amber-highlight/60 cursor-pointer"
                        >
                          <p className="line-clamp-3 text-ink">{exc.quote_text}</p>
                          <p className="mt-1 text-[10px] text-ink-muted tabular-nums">
                            第 {exc.page_idx + 1} 页
                          </p>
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
          {viewMode === 'split' && !isEpub ? (
            <Group orientation="horizontal" className="h-full w-full">
              <Panel defaultSize={50} minSize={25}>
                {renderOriginal()}
              </Panel>
              <Separator className="w-px bg-hairline transition-colors hover:bg-accent-blue" />
              <Panel defaultSize={50} minSize={25}>
                {renderReflow()}
              </Panel>
            </Group>
          ) : viewMode === 'original' || (viewMode === 'split' && isEpub) ? (
            renderOriginal()
          ) : (
            <div className="relative h-full w-full">
              {renderReflow()}
              {viewMode === 'pip' && (
                <div
                  data-testid="pip-verify-window"
                  className={cn(
                    'absolute bottom-4 right-4 z-20 overflow-hidden rounded-lg border border-hairline bg-surface shadow-2xl transition-all',
                    pipExpanded ? 'h-[420px] w-[360px]' : 'h-72 w-64',
                  )}
                >
                  <div className="flex items-center justify-between border-b border-hairline px-2.5 py-1 text-[10px] text-ink-secondary">
                    <span>原版核对 · P{pageIdx + 1}</span>
                    <div className="flex items-center gap-1.5">
                      <button
                        type="button"
                        aria-label={pipExpanded ? '缩小画中画' : '放大画中画'}
                        onClick={() => setPipExpanded((v) => !v)}
                        className="text-ink-muted hover:text-ink cursor-pointer"
                      >
                        {pipExpanded ? (
                          <Minimize2 className="h-3 w-3" aria-hidden="true" />
                        ) : (
                          <Maximize2 className="h-3 w-3" aria-hidden="true" />
                        )}
                      </button>
                      <button
                        type="button"
                        onClick={() => onTypographyChange({ view_mode: 'split' })}
                        className="font-medium text-accent-blue cursor-pointer"
                      >
                        展开分屏
                      </button>
                    </div>
                  </div>
                  <div className="h-[calc(100%-24px)] overflow-auto">{renderOriginal()}</div>
                </div>
              )}
            </div>
          )}

          {/* Ask-on-Select floating bar */}
          {selectionBar && (
            <div
              ref={selectionBarRef}
              role="toolbar"
              aria-label="划词操作"
              data-testid="ask-on-select-bar"
              className="absolute bottom-5 left-1/2 z-30 flex -translate-x-1/2 items-center gap-1 rounded-full border border-hairline bg-surface-elevated px-2.5 py-1 shadow-xl"
            >
              <Button
                size="sm"
                variant="ghost"
                onClick={() => {
                  onAskSelection(selectionBar.text, selectionBar.block)
                  setSelectionBar(null)
                }}
              >
                <MessageSquareText className="h-3.5 w-3.5 text-accent-blue" aria-hidden="true" />
                问伴读
              </Button>
              <Button
                size="sm"
                variant="ghost"
                onClick={() => {
                  onSaveExcerptSelection(selectionBar.text, selectionBar.block)
                  setSelectionBar(null)
                }}
              >
                <Highlighter className="h-3.5 w-3.5 text-amber-highlight" aria-hidden="true" />
                摘录
              </Button>
              <Button
                size="sm"
                variant="ghost"
                onClick={() => {
                  onLookupWord(cleanLookupPhrase(selectionBar.text))
                  setSelectionBar(null)
                }}
              >
                查词
              </Button>
            </div>
          )}

          {/* Quick `.mdx` dictionary popover */}
          {dictState.open && (
            <div className="absolute right-4 top-4 z-30">
              <DictPopover
                query={dictState.query}
                result={dictState.result}
                loading={dictState.loading}
                error={dictState.error}
                onClose={onCloseDict}
                onExplainWithCompanion={onExplainWordWithCompanion}
              />
            </div>
          )}
        </div>

        {/* Right Companion Sidebar */}
        {companionOpen && companionSlot && (
          <aside className="flex w-80 shrink-0 flex-col border-l border-hairline bg-surface">
            {companionSlot}
          </aside>
        )}
      </div>

      {/* Snapshot Payload Preview Dialog */}
      <Dialog
        open={Boolean(snapshotPreview)}
        onOpenChange={(open) => {
          if (!open) setSnapshotPreview(null)
        }}
      >
        <DialogContent showClose className="max-w-2xl">
          <DialogTitle>
            解析快照 · 第 {(snapshotPreview?.meta.page_idx ?? 0) + 1} 页
          </DialogTitle>
          <DialogDescription>
            {snapshotPreview
              ? `${snapshotPreview.meta.tier} · ${snapshotPreview.meta.engine_id} · schema ${snapshotPreview.meta.schema_version}`
              : ''}
          </DialogDescription>
          <pre className="folio-scroll mt-3 max-h-[60vh] overflow-auto rounded-lg border border-hairline bg-canvas p-3 font-mono text-[11px] text-ink-secondary">
            {snapshotPreview?.payload}
          </pre>
          <div className="mt-3 flex justify-end">
            <Button
              size="sm"
              variant="secondary"
              onClick={async () => {
                if (!snapshotPreview) return
                try {
                  await navigator.clipboard.writeText(snapshotPreview.payload)
                  toast.success('已复制快照 JSON')
                } catch {
                  toast.error('无法访问剪贴板')
                }
              }}
            >
              复制 JSON
            </Button>
          </div>
        </DialogContent>
      </Dialog>
    </div>
  )
}

import {
  ChevronLeft,
  ChevronRight,
  Columns2,
  Highlighter,
  Languages,
  ListTree,
  MessageSquareText,
  Moon,
  PictureInPicture2,
  RefreshCw,
  Sun,
} from 'lucide-react'
import { useEffect, useState } from 'react'
import { Group, Panel, Separator } from 'react-resizable-panels'
import { Badge } from '@/components/ui/badge'
import { Button } from '@/components/ui/button'
import type {
  BookRecord,
  ExcerptRecord,
  NormalizedRect,
  ParsedBlockRow,
  ParseTier,
  PdfTocEntry,
  SnapshotMeta,
  TranslateBlockResult,
  ViewMode,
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
  translations: Record<string, TranslateBlockResult>
  bilingualEnabled: boolean
  darkInvert: boolean
  viewMode: ViewMode
  fontFamily: 'sans' | 'serif'
  companionOpen: boolean
  activeBlockId: string | null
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
  onToggleDarkInvert: () => void
  onChangeViewMode: (mode: ViewMode) => void
  onToggleFontFamily: () => void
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
  translations,
  bilingualEnabled,
  darkInvert,
  viewMode,
  fontFamily,
  companionOpen,
  activeBlockId,
  dictState,
  onChangePage,
  onSelectBlock,
  onToggleBilingual,
  onToggleDarkInvert,
  onChangeViewMode,
  onToggleFontFamily,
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
  const [selectedTier, setSelectedTier] = useState<ParseTier>('standard')
  const [searchOpen, setSearchOpen] = useState(false)
  const [searchQuery, setSearchQuery] = useState('')
  const [selectionBar, setSelectionBar] = useState<{
    text: string
    block: ParsedBlockRow
  } | null>(null)

  useEffect(() => {
    function onKeyDown(e: KeyboardEvent) {
      if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === 'f') {
        e.preventDefault()
        setSearchOpen(true)
      }
    }
    window.addEventListener('keydown', onKeyDown)
    return () => window.removeEventListener('keydown', onKeyDown)
  }, [])

  if (!book) {
    return (
      <section className="mx-auto flex w-full max-w-xl flex-1 flex-col justify-center">
        <div className="rounded-lg border border-hairline bg-surface p-6 text-center">
          <h1 className="text-base font-semibold text-ink">当前无打开文档</h1>
          <p className="mt-1.5 text-xs text-ink-secondary">
            从书库选择文档后启用原版与重排分屏、双向高亮及画中画核对。
          </p>
          <Button className="mt-4" onClick={onBackToLibrary}>
            打开书库
          </Button>
        </div>
      </section>
    )
  }

  const totalPages = Math.max(1, book.page_count || blocks.reduce((m, b) => Math.max(m, b.page_idx + 1), 1))
  const pageBlocks = blocks.filter((b) => b.page_idx === pageIdx)
  const isEpub = book.file_format.toLowerCase() === 'epub'

  const renderReflow = () => (
    <ReflowPane
      bookId={book.id}
      blocks={pageBlocks.length > 0 ? pageBlocks : blocks}
      activeBlockId={activeBlockId}
      bilingualEnabled={bilingualEnabled}
      translations={translations}
      fontFamily={fontFamily}
      fontSizePx={16}
      lineHeight={1.75}
      measureCh={68}
      onSelectBlock={onSelectBlock}
      onUpgradeAdvanced={(p) => {
        onChangePage(p)
        onReparsePage('advanced')
      }}
      onTextSelection={(text, block) => setSelectionBar({ text, block })}
      onRequestTranslateVisible={onRequestTranslateVisible}
    />
  )

  const renderOriginal = () =>
    isEpub ? (
      <EpubSandbox
        title={book.title}
        chapterHtml={epubHtml ?? '<p>EPUB 沙箱预览已就绪。</p>'}
        onSelectText={(text) => onAskSelection(text)}
      />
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
        onSelectBlock={onSelectBlock}
        onRegionSelect={onRegionSelect}
      />
    )

  return (
    <div className="relative flex min-h-0 flex-1 flex-col -mx-8 -my-10">
      {/* Reader Toolbar */}
      <div className="flex h-11 shrink-0 items-center justify-between gap-2 border-b border-hairline bg-surface px-3">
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
          <span className="truncate text-xs font-medium text-ink max-w-[200px]">{book.title}</span>
          <Badge tone={book.parse_tier === 'flash' ? 'amber' : 'neutral'}>
            {book.parse_tier === 'flash' ? '预览·待精排' : book.parse_tier}
          </Badge>
        </div>

        {/* Page Nav */}
        <div className="flex items-center gap-1 tabular-nums">
          <Button
            size="sm"
            variant="ghost"
            disabled={pageIdx <= 0}
            onClick={() => onChangePage(Math.max(0, pageIdx - 1))}
            aria-label="上一页"
          >
            <ChevronLeft className="h-3.5 w-3.5" aria-hidden="true" />
          </Button>
          <span className="px-1.5 text-xs text-ink-secondary">
            {pageIdx + 1} / {totalPages}
          </span>
          <Button
            size="sm"
            variant="ghost"
            disabled={pageIdx >= totalPages - 1}
            onClick={() => onChangePage(Math.min(totalPages - 1, pageIdx + 1))}
            aria-label="下一页"
          >
            <ChevronRight className="h-3.5 w-3.5" aria-hidden="true" />
          </Button>
          {!isEpub && (
            <button
              type="button"
              onClick={() => setScale((s) => (s >= 2.0 ? 1.2 : +(s + 0.2).toFixed(1)))}
              className="ml-1 rounded px-1.5 py-0.5 text-[11px] text-ink-muted hover:bg-surface-elevated hover:text-ink cursor-pointer"
              aria-label="调整原版缩放倍率"
            >
              {Math.round(scale * 100)}%
            </button>
          )}
        </div>

        {/* Mode & Compare Controls */}
        <div className="flex items-center gap-1">
          <select
            aria-label="选择重解析档位"
            value={selectedTier}
            onChange={(e) => setSelectedTier(e.target.value as ParseTier)}
            className="h-7 rounded border border-hairline bg-surface-elevated px-1.5 text-[11px] text-ink"
          >
            <option value="flash">flash</option>
            <option value="basic">basic</option>
            <option value="standard">standard</option>
            <option value="advanced">advanced</option>
          </select>
          <Button size="sm" variant="ghost" onClick={() => onReparsePage(selectedTier)}>
            <RefreshCw className="h-3 w-3" aria-hidden="true" />
            重解析
          </Button>

          <Button
            size="sm"
            variant={viewMode === 'split' ? 'secondary' : 'ghost'}
            onClick={() => onChangeViewMode(viewMode === 'split' ? 'reflow' : 'split')}
            aria-label="切换分屏"
          >
            <Columns2 className="h-3.5 w-3.5" aria-hidden="true" />
            分屏
          </Button>
          <Button
            size="sm"
            variant={viewMode === 'pip' ? 'secondary' : 'ghost'}
            onClick={() => onChangeViewMode(viewMode === 'pip' ? 'split' : 'pip')}
            aria-label="切换画中画"
          >
            <PictureInPicture2 className="h-3.5 w-3.5" aria-hidden="true" />
          </Button>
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
            variant="ghost"
            onClick={onToggleFontFamily}
            aria-label="切换字体"
          >
            {fontFamily === 'serif' ? '衬线' : '无衬线'}
          </Button>
          <Button
            size="sm"
            variant="ghost"
            onClick={onToggleDarkInvert}
            aria-label="切换原版暗色反相关"
          >
            {darkInvert ? <Moon className="h-3.5 w-3.5" /> : <Sun className="h-3.5 w-3.5" />}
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
        </div>
      </div>

      {/* Multi-tier / Multi-engine compare strip (shown when snapshots exist) */}
      {snapshots.length > 0 && (
        <div className="flex shrink-0 items-center gap-2 border-b border-hairline bg-surface-elevated/60 px-3 py-1 text-[11px] text-ink-secondary">
          <span>本页已有 {snapshots.length} 份快照：</span>
          {snapshots.map((s) => (
            <Badge key={`${s.tier}-${s.engine_id}`} tone="neutral">
              {s.tier} · {s.engine_id}
            </Badge>
          ))}
        </div>
      )}

      {/* In-page search bar (Cmd+F) */}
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
              }
            }}
            placeholder="在当前文档已解析块中搜索…"
            aria-label="文档内搜索"
            className="h-7 flex-1 rounded border border-hairline bg-canvas px-2.5 text-xs text-ink focus:border-accent-blue focus:outline-none"
          />
          {searchQuery.trim() && (() => {
            const q = searchQuery.trim().toLowerCase()
            const hits = blocks.filter((b) => b.text.toLowerCase().includes(q))
            return (
              <span className="text-[11px] text-ink-muted tabular-nums">
                {hits.length} 处匹配
                {hits[0] && (
                  <button
                    type="button"
                    onClick={() => {
                      onChangePage(hits[0].page_idx)
                      onSelectBlock(hits[0])
                    }}
                    className="ml-2 text-accent-blue hover:underline cursor-pointer"
                  >
                    跳转首处
                  </button>
                )}
              </span>
            )
          })()}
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
        {/* Left TOC / Excerpts Drawer */}
        {drawerOpen && (
          <aside className="flex w-64 shrink-0 flex-col border-r border-hairline bg-surface">
            <div className="flex border-b border-hairline">
              <button
                type="button"
                onClick={() => setDrawerTab('toc')}
                className={cn(
                  'flex-1 py-2 text-xs font-medium cursor-pointer',
                  drawerTab === 'toc' ? 'border-b-2 border-accent-blue text-ink' : 'text-ink-muted',
                )}
              >
                目录
              </button>
              <button
                type="button"
                onClick={() => setDrawerTab('excerpts')}
                className={cn(
                  'flex-1 py-2 text-xs font-medium cursor-pointer',
                  drawerTab === 'excerpts' ? 'border-b-2 border-accent-blue text-ink' : 'text-ink-muted',
                )}
              >
                摘录 ({excerpts.length})
              </button>
            </div>
            <div className="folio-scroll flex-1 overflow-y-auto p-2 text-xs">
              {drawerTab === 'toc' ? (
                toc.length === 0 ? (
                  <p className="p-2 text-ink-muted">未提取到文档目录。</p>
                ) : (
                  <ul className="space-y-1">
                    {toc.map((item, i) => (
                      <li key={`${item.title}-${i}`}>
                        <button
                          type="button"
                          onClick={() => {
                            if (typeof item.page_idx === 'number') onChangePage(item.page_idx)
                          }}
                          style={{ paddingLeft: `${8 + item.level * 12}px` }}
                          className="flex w-full items-center justify-between rounded py-1.5 pr-2 text-left text-ink-secondary hover:bg-surface-elevated hover:text-ink cursor-pointer"
                        >
                          <span className="truncate">{item.title}</span>
                          {typeof item.page_idx === 'number' && (
                            <span className="ml-2 shrink-0 text-[10px] text-ink-muted tabular-nums">
                              {item.page_idx + 1}
                            </span>
                          )}
                        </button>
                      </li>
                    ))}
                  </ul>
                )
              ) : excerpts.length === 0 ? (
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
            </div>
          </aside>
        )}

        {/* Main Split / Single / PiP Area */}
        <div className="relative min-w-0 flex-1">
          {viewMode === 'split' ? (
            <Group orientation="horizontal" className="h-full w-full">
              <Panel defaultSize={50} minSize={25}>
                {renderOriginal()}
              </Panel>
              <Separator className="w-px bg-hairline hover:bg-accent-blue transition-colors" />
              <Panel defaultSize={50} minSize={25}>
                {renderReflow()}
              </Panel>
            </Group>
          ) : viewMode === 'original' ? (
            renderOriginal()
          ) : (
            <div className="relative h-full w-full">
              {renderReflow()}
              {viewMode === 'pip' && (
                <div
                  data-testid="pip-verify-window"
                  className="absolute bottom-4 right-4 z-20 h-64 w-56 overflow-hidden rounded-lg border border-hairline bg-surface shadow-2xl"
                >
                  <div className="flex items-center justify-between border-b border-hairline px-2 py-1 text-[10px] text-ink-secondary">
                    <span>原版核对 · 第 {pageIdx + 1} 页</span>
                    <button
                      type="button"
                      onClick={() => onChangeViewMode('split')}
                      className="text-accent-blue cursor-pointer"
                    >
                      展开
                    </button>
                  </div>
                  <div className="h-[calc(100%-24px)] overflow-auto">{renderOriginal()}</div>
                </div>
              )}
            </div>
          )}

          {/* Ask-on-Select floating bar */}
          {selectionBar && (
            <div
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
                  onLookupWord(selectionBar.text.split(/\s+/)[0] ?? selectionBar.text)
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
    </div>
  )
}

import { useVirtualizer } from '@tanstack/react-virtual'
import { Image as ImageIcon, Languages, Sparkles } from 'lucide-react'
import { useEffect, useRef, useState } from 'react'
import { Badge } from '@/components/ui/badge'
import { Button } from '@/components/ui/button'
import type { NormalizedRect, ParsedBlockRow, TranslateBlockResult } from '@/lib/ipc'
import { estimateBlockHeightPx, renderLatexAsync, renderLatexCached, sanitizeHtml } from '@/lib/markdown'
import { cn } from '@/lib/utils'

interface ReflowPaneProps {
  bookId: string
  blocks: ParsedBlockRow[]
  activeBlockId: string | null
  bilingualEnabled: boolean
  translations: Record<string, TranslateBlockResult>
  fontFamily: 'sans' | 'serif'
  fontSizePx: number
  lineHeight: number
  measureCh: number
  onSelectBlock: (block: ParsedBlockRow) => void
  onUpgradeAdvanced: (pageIdx: number) => void
  onTextSelection?: (text: string, block: ParsedBlockRow) => void
  onRequestTranslateVisible?: (blocks: ParsedBlockRow[]) => void
}

function parseBbox(raw: string): NormalizedRect {
  try {
    const v = JSON.parse(raw) as Partial<NormalizedRect>
    if (
      typeof v.x0 === 'number' &&
      typeof v.y0 === 'number' &&
      typeof v.x1 === 'number' &&
      typeof v.y1 === 'number'
    ) {
      return { x0: v.x0, y0: v.y0, x1: v.x1, y1: v.y1 }
    }
  } catch {
    // ignore malformed bbox json
  }
  return { x0: 0.06, y0: 0.06, x1: 0.94, y1: 0.14 }
}

function FormulaBlock({
  latex,
  pageIdx,
  imagePath,
  onUpgradeAdvanced,
}: {
  latex: string
  pageIdx: number
  imagePath?: string | null
  onUpgradeAdvanced: (pageIdx: number) => void
}) {
  const [rendered, setRendered] = useState(() => renderLatexCached(latex, true))
  const [showOriginalImage, setShowOriginalImage] = useState(false)

  useEffect(() => {
    let alive = true
    renderLatexAsync(latex, true).then((res) => {
      if (alive) setRendered(res)
    })
    return () => {
      alive = false
    }
  }, [latex])

  if (!rendered.ok || showOriginalImage) {
    return (
      <div className="space-y-2 rounded-md border border-amber-highlight/40 bg-amber-soft px-3 py-2.5 text-xs">
        <p className="text-ink">
          {rendered.ok
            ? `第 ${pageIdx + 1} 页公式原图预览。`
            : `第 ${pageIdx + 1} 页公式解析失败，已显示原图。可点击「用 Advanced 重排」。`}
        </p>
        {imagePath ? (
          <img
            src={`folio://localhost/${imagePath.replace(/^\/+/, '')}`}
            alt={`第 ${pageIdx + 1} 页公式原图`}
            className="max-h-40 rounded border border-hairline bg-white object-contain p-1"
          />
        ) : (
          <pre className="overflow-x-auto rounded bg-canvas/80 p-2 font-mono text-[11px] text-ink-secondary">
            {latex}
          </pre>
        )}
        <div className="flex items-center gap-2">
          <Button size="sm" variant="secondary" onClick={() => onUpgradeAdvanced(pageIdx)}>
            <Sparkles className="h-3 w-3" aria-hidden="true" />
            用 Advanced 重排
          </Button>
          {rendered.ok && (
            <Button size="sm" variant="ghost" onClick={() => setShowOriginalImage(false)}>
              返回公式渲染
            </Button>
          )}
        </div>
      </div>
    )
  }

  return (
    <div className="group/eq relative overflow-x-auto py-2">
      <div dangerouslySetInnerHTML={{ __html: rendered.html }} />
      {imagePath && (
        <button
          type="button"
          onClick={() => setShowOriginalImage(true)}
          className="absolute right-1 top-1 hidden items-center gap-1 rounded border border-hairline bg-surface-elevated px-1.5 py-0.5 text-[10px] text-ink-secondary hover:text-ink group-hover/eq:flex cursor-pointer"
        >
          <ImageIcon className="h-3 w-3" aria-hidden="true" />
          用原图查看
        </button>
      )}
    </div>
  )
}

export function ReflowPane({
  bookId,
  blocks,
  activeBlockId,
  bilingualEnabled,
  translations,
  fontFamily,
  fontSizePx,
  lineHeight,
  measureCh,
  onSelectBlock,
  onUpgradeAdvanced,
  onTextSelection,
  onRequestTranslateVisible,
}: ReflowPaneProps) {
  const scrollRef = useRef<HTMLDivElement | null>(null)
  const requestedTranslateRef = useRef<Set<string>>(new Set())

  const virtualizer = useVirtualizer({
    count: blocks.length,
    getScrollElement: () => scrollRef.current,
    estimateSize: (idx) => {
      const b = blocks[idx]
      if (!b) return 72
      const base = estimateBlockHeightPx(parseBbox(b.bbox_json), b.block_type)
      return bilingualEnabled && translations[b.id] ? Math.round(base * 1.75) : base
    },
    overscan: 6,
  })

  useEffect(() => {
    if (!bilingualEnabled) {
      requestedTranslateRef.current.clear()
      return
    }
    if (!onRequestTranslateVisible) return
    const items = virtualizer.getVirtualItems()
    const visible = items
      .map((it) => blocks[it.index])
      .filter(
        (b): b is ParsedBlockRow =>
          Boolean(b) &&
          !translations[b.id] &&
          !requestedTranslateRef.current.has(b.id) &&
          b.text.trim().length > 0,
      )
      .slice(0, 6)
    if (visible.length > 0) {
      for (const b of visible) requestedTranslateRef.current.add(b.id)
      onRequestTranslateVisible(visible)
    }
  }, [bilingualEnabled, blocks, onRequestTranslateVisible, translations, virtualizer])

  // Auto-scroll to active block when jumping from citation or original highlight
  useEffect(() => {
    if (!activeBlockId) return
    const idx = blocks.findIndex((b) => b.id === activeBlockId)
    if (idx >= 0) {
      virtualizer.scrollToIndex(idx, { align: 'center' })
    }
  }, [activeBlockId, blocks, virtualizer])

  if (blocks.length === 0) {
    return (
      <div className="flex h-full items-center justify-center p-8 text-center">
        <div className="max-w-sm space-y-2">
          <p className="text-sm font-medium text-ink">当前页尚未生成重排内容</p>
          <p className="text-xs text-ink-secondary">
            可在上方点击「重解析当前页」，或前往「设置 → 服务与模型」确认 MinerU 4.5.3 状态。
          </p>
        </div>
      </div>
    )
  }

  return (
    <div
      ref={scrollRef}
      data-book-id={bookId}
      data-testid="reflow-scroll-pane"
      className="folio-scroll h-full overflow-y-auto bg-canvas px-6 py-6"
    >
      <div
        className={cn(
          'relative mx-auto',
          fontFamily === 'serif' ? 'font-serif' : 'font-sans',
        )}
        style={{
          height: `${virtualizer.getTotalSize()}px`,
          maxWidth: `${measureCh}ch`,
          fontSize: `${fontSizePx}px`,
          lineHeight,
        }}
      >
        {virtualizer.getVirtualItems().map((vRow) => {
          const block = blocks[vRow.index]
          const isActive = block.id === activeBlockId
          const tr = bilingualEnabled ? translations[block.id] : undefined

          return (
            <div
              key={block.id}
              data-index={vRow.index}
              ref={virtualizer.measureElement}
              style={{
                position: 'absolute',
                top: 0,
                left: 0,
                width: '100%',
                transform: `translateY(${vRow.start}px)`,
                contentVisibility: 'auto',
              }}
              className="pb-3"
            >
              <article
                data-testid={`reflow-block-${block.id}`}
                onClick={() => onSelectBlock(block)}
                onMouseUp={() => {
                  const sel = String(window.getSelection() ?? '').trim()
                  if (sel.length > 0 && onTextSelection) {
                    onTextSelection(sel, block)
                  }
                }}
                className={cn(
                  'rounded-md border px-3 py-2 transition-colors cursor-pointer',
                  isActive
                    ? 'border-amber-highlight/70 bg-amber-soft'
                    : 'border-transparent hover:border-hairline hover:bg-surface/60',
                )}
              >
                {block.block_type === 'doc_title' ? (
                  <h1 className="text-[1.45em] font-semibold tracking-tight text-ink">
                    {block.text}
                  </h1>
                ) : block.block_type === 'paragraph_title' ? (
                  <h2 className="text-[1.18em] font-semibold text-ink">{block.text}</h2>
                ) : block.block_type === 'equation' && block.latex ? (
                  <FormulaBlock
                    latex={block.latex}
                    pageIdx={block.page_idx}
                    imagePath={block.image_path}
                    onUpgradeAdvanced={onUpgradeAdvanced}
                  />
                ) : block.block_type === 'table' && block.content_html ? (
                  <div
                    className="overflow-x-auto text-[0.88em] [&_table]:w-full [&_table]:border-collapse [&_td]:border [&_td]:border-hairline [&_td]:px-2 [&_td]:py-1 [&_th]:border [&_th]:border-hairline [&_th]:bg-surface [&_th]:px-2 [&_th]:py-1"
                    dangerouslySetInnerHTML={{ __html: sanitizeHtml(block.content_html) }}
                  />
                ) : block.block_type === 'image' && block.image_path ? (
                  <figure className="space-y-1.5">
                    <img
                      src={`folio://localhost/${block.image_path.replace(/^\/+/, '')}`}
                      alt={block.text || `第 ${block.page_idx + 1} 页插图`}
                      className="max-h-96 rounded border border-hairline object-contain"
                    />
                    {block.text && (
                      <figcaption className="text-xs text-ink-muted">{block.text}</figcaption>
                    )}
                  </figure>
                ) : (
                  <p className="text-ink whitespace-pre-wrap">{block.text}</p>
                )}

                {bilingualEnabled && tr && (
                  <div
                    data-testid={`translation-block-${block.id}`}
                    className={cn(
                      'mt-2 rounded border-l-2 pl-3 py-1 text-[0.94em] transition-colors',
                      isActive
                        ? 'border-amber-highlight bg-amber-soft/70 text-ink'
                        : 'border-accent-blue/60 bg-surface/60 text-ink-secondary',
                    )}
                  >
                    <div className="mb-0.5 flex items-center gap-1.5 text-[10px] text-ink-muted">
                      <Languages className="h-3 w-3" aria-hidden="true" />
                      <span>{tr.from_cache ? '缓存译文' : '实时译文'}</span>
                      {tr.shield_fallback && (
                        <Badge tone="amber">公式保护已回退原文</Badge>
                      )}
                    </div>
                    <p className="whitespace-pre-wrap">{tr.translated_text}</p>
                  </div>
                )}
              </article>
            </div>
          )
        })}
      </div>
    </div>
  )
}

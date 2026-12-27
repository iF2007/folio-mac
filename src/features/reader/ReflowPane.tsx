import { useVirtualizer } from '@tanstack/react-virtual'
import { Image as ImageIcon, Languages, Sparkles } from 'lucide-react'
import { useEffect, useMemo, useRef, useState } from 'react'
import { Badge } from '@/components/ui/badge'
import { Button } from '@/components/ui/button'
import { parseBboxOrDefault } from '@/lib/bbox'
import type { ParsedBlockRow, TranslateBlockResult } from '@/lib/ipc'
import {
  estimateBlockHeightPx,
  renderLatexAsync,
  renderLatexCached,
  sanitizeHtml,
  tokenizeInlineMath,
} from '@/lib/markdown'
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

export function resolveBlockImageUrl(bookId: string, imagePath: string): string {
  const rel = imagePath.replace(/^\/+/, '')
  return `folio://localhost/${encodeURIComponent(bookId)}/${rel}`
}

function RichText({ text }: { text: string }) {
  const parts = useMemo(() => tokenizeInlineMath(text), [text])
  if (parts.length === 1 && parts[0].type === 'text') {
    return <>{text}</>
  }
  return (
    <>
      {parts.map((part, idx) => {
        if (part.type === 'text') return <span key={idx}>{part.value}</span>
        const rendered = renderLatexCached(part.latex, part.display)
        if (!rendered.ok) {
          return (
            <code key={idx} className="font-mono text-[0.9em] text-amber-text">
              {part.display ? `$$${part.latex}$$` : `$${part.latex}$`}
            </code>
          )
        }
        return (
          <span
            key={idx}
            dangerouslySetInnerHTML={{ __html: rendered.html }}
            className={part.display ? 'my-2 block overflow-x-auto' : 'inline'}
          />
        )
      })}
    </>
  )
}

function FormulaBlock({
  bookId,
  latex,
  pageIdx,
  imagePath,
  onUpgradeAdvanced,
}: {
  bookId: string
  latex: string
  pageIdx: number
  imagePath?: string | null
  onUpgradeAdvanced: (pageIdx: number) => void
}) {
  const [rendered, setRendered] = useState(() => renderLatexCached(latex, true))
  const [showOriginalImage, setShowOriginalImage] = useState(false)

  useEffect(() => {
    let alive = true
    renderLatexAsync(latex, true)
      .then((res) => {
        if (alive) setRendered(res)
      })
      .catch(() => {
        if (alive) setRendered(renderLatexCached(latex, true))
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
            : `第 ${pageIdx + 1} 页公式解析失败，已显示原图。可点击「升档重排」。`}
        </p>
        {imagePath ? (
          <img
            src={resolveBlockImageUrl(bookId, imagePath)}
            alt={`第 ${pageIdx + 1} 页公式原图`}
            className="max-h-40 max-w-full rounded border border-hairline bg-white object-contain p-1"
          />
        ) : (
          <pre className="overflow-x-auto rounded bg-canvas/80 p-2 font-mono text-[11px] text-ink-secondary">
            {latex}
          </pre>
        )}
        <div className="flex items-center gap-2">
          <Button size="sm" variant="secondary" onClick={() => onUpgradeAdvanced(pageIdx)}>
            <Sparkles className="h-3 w-3" aria-hidden="true" />
            升档重排
          </Button>
          {rendered.ok && (
            <Button size="sm" variant="ghost" onClick={() => setShowOriginalImage(false)}>
              返回公式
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
      const base = estimateBlockHeightPx(parseBboxOrDefault(b.bbox_json), b.block_type)
      return bilingualEnabled && translations[b.id] ? Math.round(base * 1.75) : base
    },
    overscan: 6,
  })

  const virtualItems = virtualizer.getVirtualItems()
  const visibleRangeKey = virtualItems.map((it) => it.index).join(',')

  // Trigger bilingual translate whenever the visible virtualized range changes.
  useEffect(() => {
    if (!bilingualEnabled) {
      requestedTranslateRef.current.clear()
      return
    }
    if (!onRequestTranslateVisible || !visibleRangeKey) return
    const timer = setTimeout(() => {
      const indices = visibleRangeKey.split(',').map((s) => Number.parseInt(s, 10))
      const visible = indices
        .map((i) => blocks[i])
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
    }, 120)
    return () => clearTimeout(timer)
  }, [bilingualEnabled, blocks, onRequestTranslateVisible, translations, visibleRangeKey])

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
      <div
        className="flex h-full items-center justify-center p-8 text-center"
        data-testid="reflow-empty-page"
      >
        <div className="max-w-sm space-y-2">
          <p className="text-sm font-medium text-ink">当前页尚未生成重排内容</p>
          <p className="text-xs text-ink-secondary">
            可在工具栏「⋯」中点击「重排当前页」，或前往「设置 → 预设与概览」确认 MinerU 4.5.5 状态。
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
        className={cn('relative mx-auto', fontFamily === 'serif' ? 'font-serif' : 'font-sans')}
        style={{
          height: `${virtualizer.getTotalSize()}px`,
          maxWidth: `${measureCh}ch`,
          fontSize: `${fontSizePx}px`,
          lineHeight,
        }}
      >
        {virtualItems.map((vRow) => {
          const block = blocks[vRow.index]
          if (!block) return null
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
                    ? 'folio-active-pulse border-amber-highlight/70 bg-amber-soft'
                    : 'border-transparent hover:border-hairline hover:bg-surface/60',
                )}
              >
                {block.block_type === 'doc_title' ? (
                  <h1 className="text-[1.45em] font-semibold tracking-tight text-ink">
                    <RichText text={block.text} />
                  </h1>
                ) : block.block_type === 'paragraph_title' ? (
                  <h2 className="text-[1.18em] font-semibold text-ink">
                    <RichText text={block.text} />
                  </h2>
                ) : block.block_type === 'equation' && block.latex ? (
                  <FormulaBlock
                    bookId={bookId}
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
                      src={resolveBlockImageUrl(bookId, block.image_path)}
                      alt={block.text || `第 ${block.page_idx + 1} 页插图`}
                      className="max-h-96 max-w-full rounded border border-hairline object-contain"
                    />
                    {block.text && (
                      <figcaption className="text-xs text-ink-muted">{block.text}</figcaption>
                    )}
                  </figure>
                ) : (
                  <p className="whitespace-pre-wrap text-ink">
                    <RichText text={block.text} />
                  </p>
                )}

                {bilingualEnabled && tr && (
                  <div
                    data-testid={`translation-block-${block.id}`}
                    className={cn(
                      'mt-2 rounded border-l-2 py-1 pl-3 text-[0.94em] transition-colors',
                      isActive
                        ? 'border-amber-highlight bg-amber-soft/70 text-ink'
                        : 'border-accent-blue/60 bg-surface/60 text-ink-secondary',
                    )}
                  >
                    <div className="mb-0.5 flex items-center gap-1.5 text-[10px] text-ink-muted">
                      <Languages className="h-3 w-3" aria-hidden="true" />
                      <span>{tr.from_cache ? '缓存译文' : '实时译文'}</span>
                      {tr.shield_fallback && <Badge tone="amber">公式保护已回退原文</Badge>}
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

import { useVirtualizer } from '@tanstack/react-virtual'
import { Check, ChevronDown, Copy, Image as ImageIcon, Languages, Sparkles } from 'lucide-react'
import { useCallback, useEffect, useMemo, useRef, useState, type SyntheticEvent } from 'react'
import { toast } from 'sonner'
import { Badge } from '@/components/ui/badge'
import { Button } from '@/components/ui/button'
import { Popover, PopoverContent, PopoverTrigger } from '@/components/ui/popover'
import { Tooltip } from '@/components/ui/tooltip'
import { parseBboxOrDefault } from '@/lib/bbox'
import {
  copyTextToClipboard,
  formatBlockForCopy,
  getAvailableCopyFormats,
  getDefaultCopyFormat,
  type CopyFormat,
} from '@/lib/blockCopy'
import type { ParsedBlockRow, TranslateBlockResult } from '@/lib/ipc'
import {
  estimateBlockHeightPx,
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
  translationResetKey?: string
  fontFamily: 'sans' | 'serif'
  fontSizePx: number
  lineHeight: number
  measureCh: number
  onSelectBlock: (block: ParsedBlockRow) => void
  onUpgradeAdvanced: (pageIdx: number) => void
  onTextSelection?: (text: string, block: ParsedBlockRow) => void
  onRequestTranslateVisible?: (blocks: ParsedBlockRow[]) => void | Promise<boolean | void>
}

function stopBlockEvent(e: SyntheticEvent) {
  e.stopPropagation()
}

function BlockCopyControls({
  block,
  translation,
  isActive,
}: {
  block: ParsedBlockRow
  translation?: TranslateBlockResult
  isActive: boolean
}) {
  const availableFormats = useMemo(
    () => getAvailableCopyFormats(block, translation),
    [block, translation],
  )
  const [menuOpen, setMenuOpen] = useState(false)
  const [copied, setCopied] = useState(false)
  const copiedTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null)

  useEffect(() => {
    return () => {
      if (copiedTimerRef.current) clearTimeout(copiedTimerRef.current)
    }
  }, [])

  if (availableFormats.length === 0) return null

  const preferredDefault = getDefaultCopyFormat(block)
  const defaultOption =
    availableFormats.find((opt) => opt.format === preferredDefault) ?? availableFormats[0]

  async function handleCopy(format: CopyFormat, label: string) {
    const text = formatBlockForCopy(block, format, translation)
    if (!text.trim()) return
    const ok = await copyTextToClipboard(text)
    if (ok) {
      setCopied(true)
      if (copiedTimerRef.current) clearTimeout(copiedTimerRef.current)
      copiedTimerRef.current = setTimeout(() => setCopied(false), 1500)
      toast.success(`已复制${label}`)
    } else {
      toast.error('无法访问剪贴板')
    }
    setMenuOpen(false)
  }

  return (
    <div
      onClick={stopBlockEvent}
      onMouseDown={stopBlockEvent}
      onMouseUp={stopBlockEvent}
      className={cn(
        'absolute right-2 top-1.5 z-10 inline-flex items-center rounded-md border border-hairline bg-surface-elevated/95 shadow-xs transition-opacity',
        isActive || menuOpen
          ? 'opacity-100'
          : 'opacity-0 group-hover/block:opacity-100 group-focus-within/block:opacity-100',
      )}
    >
      <Tooltip content={`一键复制${defaultOption.label}`} side="top">
        <button
          type="button"
          data-testid={`block-copy-quick-${block.id}`}
          aria-label={`一键复制${defaultOption.label}`}
          onMouseDown={stopBlockEvent}
          onMouseUp={stopBlockEvent}
          onClick={(e) => {
            e.stopPropagation()
            void handleCopy(defaultOption.format, defaultOption.label)
          }}
          className="inline-flex h-6 items-center gap-1 rounded-l-md px-1.5 text-[11px] text-ink-secondary transition-colors hover:bg-surface hover:text-ink focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-accent-blue cursor-pointer"
        >
          {copied ? (
            <Check className="h-3 w-3 text-status-ok" aria-hidden="true" />
          ) : (
            <Copy className="h-3 w-3" aria-hidden="true" />
          )}
        </button>
      </Tooltip>

      <span className="h-3.5 w-px bg-hairline" aria-hidden="true" />

      <Popover open={menuOpen} onOpenChange={setMenuOpen}>
        <Tooltip content="选择复制格式" side="top">
          <PopoverTrigger
            render={
              <button
                type="button"
                data-testid={`block-copy-menu-${block.id}`}
                aria-label="选择复制格式"
                onMouseDown={stopBlockEvent}
                onMouseUp={stopBlockEvent}
                onClick={stopBlockEvent}
                className={cn(
                  'inline-flex h-6 items-center rounded-r-md px-1 text-ink-muted transition-colors hover:bg-surface hover:text-ink focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-accent-blue cursor-pointer',
                  menuOpen && 'bg-selected-bg text-selected-ink',
                )}
              >
                <ChevronDown className="h-3 w-3" aria-hidden="true" />
              </button>
            }
          />
        </Tooltip>
        <PopoverContent
          className="w-52 p-1"
          align="end"
          side="bottom"
          onClick={stopBlockEvent}
          onMouseDown={stopBlockEvent}
          onMouseUp={stopBlockEvent}
        >
          <div className="space-y-0.5" role="menu" aria-label="块复制格式">
            {availableFormats.map((opt) => (
              <button
                key={opt.format}
                type="button"
                role="menuitem"
                data-testid={`block-copy-opt-${block.id}-${opt.format}`}
                onMouseDown={stopBlockEvent}
                onMouseUp={stopBlockEvent}
                onClick={(e) => {
                  e.stopPropagation()
                  void handleCopy(opt.format, opt.label)
                }}
                className="flex w-full flex-col items-start rounded-md px-2 py-1.5 text-left transition-colors hover:bg-surface focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-accent-blue cursor-pointer"
              >
                <span className="flex w-full items-center justify-between gap-2 text-[11px] font-medium text-ink">
                  <span>{opt.label}</span>
                  {opt.format === defaultOption.format && (
                    <span className="rounded bg-selected-bg px-1 py-0.2 text-[9px] font-semibold text-selected-ink">
                      默认
                    </span>
                  )}
                </span>
                <span className="text-[10px] text-ink-muted">{opt.description}</span>
              </button>
            ))}
          </div>
        </PopoverContent>
      </Popover>
    </div>
  )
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

function SanitizedTableBlock({ html }: { html: string }) {
  const safeHtml = useMemo(() => sanitizeHtml(html), [html])
  return (
    <div
      className="overflow-x-auto text-[0.88em] [&_table]:w-full [&_table]:border-collapse [&_td]:border [&_td]:border-hairline [&_td]:px-2 [&_td]:py-1 [&_th]:border [&_th]:border-hairline [&_th]:bg-surface [&_th]:px-2 [&_th]:py-1"
      dangerouslySetInnerHTML={{ __html: safeHtml }}
    />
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
  latex?: string | null
  pageIdx: number
  imagePath?: string | null
  onUpgradeAdvanced: (pageIdx: number) => void
}) {
  const normalizedLatex = latex?.trim() ?? ''
  const rendered = useMemo(
    () => (normalizedLatex ? renderLatexCached(normalizedLatex, true) : null),
    [normalizedLatex],
  )
  const [showOriginalImage, setShowOriginalImage] = useState(false)

  if (!normalizedLatex || !rendered?.ok || showOriginalImage) {
    const notice = !normalizedLatex
      ? '预览档仅保留公式原图，点击升档重排识别 LaTeX'
      : rendered?.ok
        ? `第 ${pageIdx + 1} 页公式原图预览。`
        : `第 ${pageIdx + 1} 页公式解析失败，已显示原图。可点击「升档重排」。`
    return (
      <div
        data-testid={!normalizedLatex ? 'formula-image-only' : undefined}
        className="space-y-2 rounded-md border border-amber-highlight/40 bg-amber-soft px-3 py-2.5 text-xs"
      >
        <p className="text-ink">{notice}</p>
        {imagePath ? (
          <img
            src={resolveBlockImageUrl(bookId, imagePath)}
            alt={`第 ${pageIdx + 1} 页公式原图`}
            className="max-h-40 max-w-full rounded border border-hairline bg-white object-contain p-1"
          />
        ) : normalizedLatex ? (
          <pre className="overflow-x-auto rounded bg-canvas/80 p-2 font-mono text-[11px] text-ink-secondary">
            {normalizedLatex}
          </pre>
        ) : null}
        <div className="flex items-center gap-2">
          <Button size="sm" variant="secondary" onClick={() => onUpgradeAdvanced(pageIdx)}>
            <Sparkles className="h-3 w-3" aria-hidden="true" />
            升档重排
          </Button>
          {normalizedLatex && rendered?.ok && (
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
          onMouseDown={stopBlockEvent}
          onMouseUp={stopBlockEvent}
          onClick={(e) => {
            e.stopPropagation()
            setShowOriginalImage(true)
          }}
          className="absolute bottom-1 right-1 hidden items-center gap-1 rounded border border-hairline bg-surface-elevated px-1.5 py-0.5 text-[10px] text-ink-secondary hover:text-ink group-hover/eq:flex cursor-pointer"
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
  translationResetKey,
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
  const activeResetKeyRef = useRef<string | undefined>(translationResetKey)
  activeResetKeyRef.current = translationResetKey

  useEffect(() => {
    requestedTranslateRef.current.clear()
  }, [bookId, translationResetKey])

  const baseHeights = useMemo(
    () =>
      blocks.map((b) =>
        estimateBlockHeightPx(parseBboxOrDefault(b.bbox_json), b.block_type),
      ),
    [blocks],
  )

  const blockIndexById = useMemo(() => {
    const map = new Map<string, number>()
    for (let i = 0; i < blocks.length; i += 1) map.set(blocks[i].id, i)
    return map
  }, [blocks])

  const estimateSize = useCallback(
    (idx: number) => {
      const b = blocks[idx]
      if (!b) return 72
      const base = baseHeights[idx] ?? 72
      return bilingualEnabled && translations[b.id] ? Math.round(base * 1.75) : base
    },
    [blocks, baseHeights, bilingualEnabled, translations],
  )

  const virtualizer = useVirtualizer({
    count: blocks.length,
    getScrollElement: () => scrollRef.current,
    estimateSize,
    overscan: 6,
  })

  const virtualItems = virtualizer.getVirtualItems()
  const visibleRangeKey = virtualItems.map((it) => it.index).join(',')

  // Trigger bilingual translate whenever the visible virtualized range or translation reset key changes.
  useEffect(() => {
    if (!bilingualEnabled) {
      requestedTranslateRef.current.clear()
      return
    }
    if (!onRequestTranslateVisible || !visibleRangeKey) return
    const capturedResetKey = translationResetKey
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
        const pendingResult = onRequestTranslateVisible(visible)
        if (pendingResult && typeof (pendingResult as Promise<unknown>).then === 'function') {
          void (pendingResult as Promise<boolean | void>)
            .then((ok) => {
              if (ok === false && activeResetKeyRef.current === capturedResetKey) {
                for (const b of visible) requestedTranslateRef.current.delete(b.id)
              }
            })
            .catch(() => {
              if (activeResetKeyRef.current === capturedResetKey) {
                for (const b of visible) requestedTranslateRef.current.delete(b.id)
              }
            })
        }
      }
    }, 120)
    return () => clearTimeout(timer)
  }, [bilingualEnabled, blocks, onRequestTranslateVisible, translations, translationResetKey, visibleRangeKey])

  // Auto-scroll to active block when jumping from citation or original highlight
  useEffect(() => {
    if (!activeBlockId) return
    const idx = blockIndexById.get(activeBlockId)
    if (idx !== undefined) {
      virtualizer.scrollToIndex(idx, { align: 'center' })
    }
  }, [activeBlockId, blockIndexById, virtualizer])

  if (blocks.length === 0) {
    return (
      <div
        className="flex h-full items-center justify-center p-8 text-center"
        data-testid="reflow-empty-page"
      >
        <div className="max-w-sm space-y-2">
          <p className="text-sm font-medium text-ink">当前页尚未生成重排内容</p>
          <p className="text-xs text-ink-secondary">
            可在工具栏「⋯」中点击「重排当前页」，或前往「设置 → 预设与概览」确认 MinerU 4.5.6 状态。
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
              }}
              className="pb-3"
            >
              <article
                data-testid={`reflow-block-${block.id}`}
                onClick={() => {
                  const sel = String(window.getSelection() ?? '').trim()
                  if (sel.length > 0) return
                  onSelectBlock(block)
                }}
                onMouseUp={() => {
                  const sel = String(window.getSelection() ?? '').trim()
                  if (sel.length > 0 && onTextSelection) {
                    onTextSelection(sel, block)
                  }
                }}
                className={cn(
                  'group/block relative rounded-md border px-3 py-2 transition-colors cursor-pointer',
                  isActive
                    ? 'folio-active-pulse border-amber-highlight/70 bg-amber-soft'
                    : 'border-transparent hover:border-hairline hover:bg-surface/60',
                )}
              >
                <BlockCopyControls block={block} translation={tr} isActive={isActive} />
                {block.block_type === 'doc_title' ? (
                  <h1 className="text-[1.45em] font-semibold tracking-tight text-ink">
                    <RichText text={block.text} />
                  </h1>
                ) : block.block_type === 'paragraph_title' ? (
                  <h2 className="text-[1.18em] font-semibold text-ink">
                    <RichText text={block.text} />
                  </h2>
                ) : block.block_type === 'equation' && (block.latex || block.image_path) ? (
                  <FormulaBlock
                    bookId={bookId}
                    latex={block.latex}
                    pageIdx={block.page_idx}
                    imagePath={block.image_path}
                    onUpgradeAdvanced={onUpgradeAdvanced}
                  />
                ) : block.block_type === 'table' && block.content_html ? (
                  <SanitizedTableBlock html={block.content_html} />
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
                    <div className="mb-0.5 flex flex-wrap items-center gap-1.5 text-[10px] text-ink-muted">
                      <Languages className="h-3 w-3" aria-hidden="true" />
                      <span>{tr.from_cache ? '缓存译文' : '实时译文'}</span>
                      {tr.detected_source_lang && tr.resolved_target_lang && (
                        <span
                          data-testid={`translation-lang-dir-${block.id}`}
                          className="rounded border border-hairline bg-surface px-1.5 py-0.2 font-mono text-[10px] text-ink-secondary"
                        >
                          {tr.detected_source_lang} → {tr.resolved_target_lang}
                        </span>
                      )}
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

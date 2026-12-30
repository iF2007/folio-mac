import { useVirtualizer } from '@tanstack/react-virtual'
import { ChevronDown, Copy, Image as ImageIcon, Languages, Sparkles } from 'lucide-react'
import { memo, useCallback, useEffect, useMemo, useRef, useState } from 'react'
import { toast } from 'sonner'
import { Badge, StatusBadge } from '@/components/ui/badge'
import { Button } from '@/components/ui/button'
import { Popover, PopoverContent, PopoverTrigger } from '@/components/ui/popover'
import { Tooltip } from '@/components/ui/tooltip'
import { parseBboxOrDefault } from '@/lib/bbox'
import { formatBlockCopy, getBlockCopyOptions, getBlockTranslation, getPrimaryBlockCopyOption, type BlockCopyFormat } from '@/lib/blockCopy'
import { writeClipboardText } from '@/lib/format'
import { useI18n } from '@/lib/i18n'
import type { ParsedBlockRow, TranslateBlockResult } from '@/lib/ipc'
import { estimateBlockHeightPx, renderLatexCached, sanitizeHtml, tokenizeInlineMath } from '@/lib/markdown'
import { cn } from '@/lib/utils'

export interface SelectionAnchor {
  clientX: number
  clientY: number
  top: number
  bottom: number
  left: number
  right: number
}

interface ReflowPaneProps {
  bookId: string; blocks: ParsedBlockRow[]; activeBlockId: string | null; bilingualEnabled: boolean
  translations: Record<string, TranslateBlockResult>; translationTargetLang?: string; translationRouteKey?: string
  activeOcrEngineName?: string; activeOcrProviderId?: string; canUpgradeFormula?: boolean
  fontFamily: 'sans' | 'serif'; fontSizePx: number; lineHeight: number; measureCh: number
  onSelectBlock: (block: ParsedBlockRow) => void
  onUpgradeAdvanced: (pageIdx: number) => void
  onTextSelection?: (text: string, block: ParsedBlockRow, anchor?: SelectionAnchor) => void
  onRequestTranslateVisible?: (blocks: ParsedBlockRow[]) => void | Promise<boolean | void>
}

export const resolveBlockImageUrl = (bookId: string, imagePath: string): string =>
  `folio://localhost/${encodeURIComponent(bookId)}/${imagePath.replace(/^\/+/, '')}`

function RichText({ text }: { text: string }) {
  const parts = useMemo(() => tokenizeInlineMath(text), [text])
  if (parts.length === 1 && parts[0].type === 'text') return <>{text}</>
  return (
    <>
      {parts.map((part, idx) => {
        if (part.type === 'text') return <span key={idx}>{part.value}</span>
        const rendered = renderLatexCached(part.latex, part.display)
        if (!rendered.ok) {
          return <code key={idx} className="font-mono text-[0.9em] text-amber-text">{part.display ? `$$${part.latex}$$` : `$${part.latex}$`}</code>
        }
        return <span key={idx} dangerouslySetInnerHTML={{ __html: rendered.html }} className={part.display ? 'my-2 block overflow-x-auto' : 'inline'} />
      })}
    </>
  )
}

const SanitizedTableBlock = memo(function SanitizedTableBlock({ html }: { html: string }) {
  const safeHtml = useMemo(() => sanitizeHtml(html), [html])
  return (
    <div
      className="overflow-x-auto text-[0.88em] [&_table]:w-full [&_table]:border-collapse [&_td]:border [&_td]:border-hairline [&_td]:px-2 [&_td]:py-1 [&_th]:border [&_th]:border-hairline [&_th]:bg-surface [&_th]:px-2 [&_th]:py-1"
      dangerouslySetInnerHTML={{ __html: safeHtml }}
    />
  )
})

function FormulaBlock({
  bookId, latex, pageIdx, imagePath, canUpgrade = true, onUpgradeAdvanced,
}: {
  bookId: string; latex?: string | null; pageIdx: number; imagePath?: string | null
  canUpgrade?: boolean; onUpgradeAdvanced: (pageIdx: number) => void
}) {
  const { t } = useI18n()
  const rf = t.reflow
  const normalizedLatex = latex?.trim() ?? ''
  const rendered = useMemo(() => (normalizedLatex ? renderLatexCached(normalizedLatex, true) : null), [normalizedLatex])
  const [showOriginalImage, setShowOriginalImage] = useState(false)

  if (!normalizedLatex || !rendered?.ok || showOriginalImage) {
    return (
      <div data-testid={!normalizedLatex ? 'formula-image-only' : undefined} className="space-y-2 rounded-md border border-amber-highlight/40 bg-amber-soft px-3 py-2.5 text-xs">
        {normalizedLatex && !rendered?.ok ? <StatusBadge state="warning" label={rf.formulaError} /> : <Badge>{rf.formulaImageBadge}</Badge>}
        {imagePath ? (
          <img src={resolveBlockImageUrl(bookId, imagePath)} alt={rf.formulaImageAlt(pageIdx + 1)} className="max-h-40 max-w-full rounded border border-hairline bg-white object-contain p-1" />
        ) : normalizedLatex ? (
          <pre className="overflow-x-auto rounded bg-canvas/80 p-2 font-mono text-[11px] text-ink-secondary">{normalizedLatex}</pre>
        ) : null}
        <div className="flex items-center gap-2">
          {canUpgrade && <Button size="sm" variant="secondary" onClick={() => onUpgradeAdvanced(pageIdx)}><Sparkles className="h-3 w-3" aria-hidden="true" />{rf.upgradeReparse}</Button>}
          {normalizedLatex && rendered?.ok && <Button size="sm" variant="ghost" onClick={() => setShowOriginalImage(false)}>{rf.backToFormula}</Button>}
        </div>
      </div>
    )
  }

  return (
    <div className="group/eq relative overflow-x-auto py-2">
      <div dangerouslySetInnerHTML={{ __html: rendered.html }} />
      {imagePath && (
        <Button type="button" size="sm" variant="secondary" onClick={() => setShowOriginalImage(true)} className="absolute bottom-1 right-1 h-6 px-1.5 opacity-0 group-hover/eq:opacity-100 focus-visible:opacity-100">
          <ImageIcon className="h-3 w-3" aria-hidden="true" />{rf.viewOriginalImage}
        </Button>
      )}
    </div>
  )
}

const stopBlockEvent = (e: React.SyntheticEvent) => e.stopPropagation()

function BlockCopyToolbar({ block, bilingualEnabled, translation, isActive }: {
  block: ParsedBlockRow; bilingualEnabled: boolean; translation?: TranslateBlockResult; isActive: boolean
}) {
  const { locale, t } = useI18n()
  const rf = t.reflow
  const [menuOpen, setMenuOpen] = useState(false)
  const [copiedKey, setCopiedKey] = useState<string | null>(null)
  const resetTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null)
  useEffect(() => () => { if (resetTimerRef.current) clearTimeout(resetTimerRef.current) }, [])

  const primary = useMemo(() => getPrimaryBlockCopyOption(block, { bilingualEnabled, translation }, locale), [block, bilingualEnabled, translation, locale])
  const options = useMemo(() => getBlockCopyOptions(block, translation, locale), [block, translation, locale])
  const primaryShort = locale === 'en' ? primary.label.replace(/^Copy\s+/i, '') : primary.label.replace(/^复制\s*/, '')

  const handleCopy = async (format: BlockCopyFormat, label: string) => {
    const payload = formatBlockCopy(block, format, translation)
    if (!payload) { toast.info(rf.emptyCopyToast); return }
    if (await writeClipboardText(payload)) {
      setCopiedKey(format)
      if (resetTimerRef.current) clearTimeout(resetTimerRef.current)
      resetTimerRef.current = setTimeout(() => setCopiedKey(null), 1500)
      toast.success(t.reader.copiedToast(label))
      setMenuOpen(false)
    } else toast.error(t.common.clipboardError)
  }

  return (
    <div
      data-testid={`block-copy-bar-${block.id}`} onClick={stopBlockEvent} onMouseUp={stopBlockEvent} onPointerDown={stopBlockEvent}
      className={cn(
        'absolute right-2 top-1.5 z-10 inline-flex items-center overflow-hidden rounded-md border border-hairline bg-surface-elevated/95 shadow-sm transition-opacity',
        isActive || menuOpen ? 'opacity-100' : 'opacity-0 group-hover/block:opacity-100 group-focus-within/block:opacity-100',
      )}
    >
      <Tooltip content={primary.label} side="top">
        <Button
          type="button" size="sm" variant="ghost" data-testid={`quick-copy-${block.id}`} aria-label={primary.label}
          onClick={(e) => { e.stopPropagation(); void handleCopy(primary.format, primaryShort) }}
          onMouseUp={stopBlockEvent} onPointerDown={stopBlockEvent}
          className="h-6 rounded-none px-2 text-[11px] focus-visible:ring-inset"
        >
          {copiedKey === primary.format ? <StatusBadge state="success" label={t.common.copied} iconOnly aria-hidden="true" /> : <Copy className="h-3 w-3" aria-hidden="true" />}
          <span className="hidden sm:inline">{primaryShort}</span>
        </Button>
      </Tooltip>

      <Popover open={menuOpen} onOpenChange={setMenuOpen}>
        <Tooltip content={rf.moreCopyFormats} side="top">
          <PopoverTrigger render={
            <Button
              type="button" size="sm" variant="ghost" data-testid={`copy-menu-${block.id}`} aria-label={rf.selectCopyFormatAria}
              onClick={stopBlockEvent} onMouseUp={stopBlockEvent} onPointerDown={stopBlockEvent}
              className="h-6 rounded-none border-l border-hairline px-1.5 focus-visible:ring-inset aria-expanded:bg-accent-blue-soft aria-expanded:text-accent-blue"
            >
              <ChevronDown className="h-3 w-3" aria-hidden="true" />
            </Button>
          } />
        </Tooltip>
        <PopoverContent align="end" side="bottom" sideOffset={4} onClick={stopBlockEvent} onMouseUp={stopBlockEvent} onPointerDown={stopBlockEvent} data-testid={`copy-menu-popover-${block.id}`} className="w-44 space-y-0.5 p-1.5">
          <p className="px-2 py-1 text-[10px] font-semibold text-ink-muted">{rf.copyBlockMenuTitle}</p>
          {options.map((opt) => (
            <Button
              key={opt.format} type="button" size="sm" variant="ghost" data-testid={`copy-option-${block.id}-${opt.format}`}
              onClick={(e) => { e.stopPropagation(); void handleCopy(opt.format, opt.label) }}
              onMouseUp={stopBlockEvent} onPointerDown={stopBlockEvent}
              className="w-full justify-between"
            >
              <span>{opt.label}</span>
              {copiedKey === opt.format && <StatusBadge state="success" label={t.common.copied} iconOnly aria-hidden="true" />}
            </Button>
          ))}
        </PopoverContent>
      </Popover>
    </div>
  )
}

export function ReflowPane({
  bookId, blocks, activeBlockId, bilingualEnabled, translations, translationTargetLang = 'auto',
  translationRouteKey = '', activeOcrEngineName, activeOcrProviderId, canUpgradeFormula = true,
  fontFamily, fontSizePx, lineHeight, measureCh, onSelectBlock, onUpgradeAdvanced,
  onTextSelection, onRequestTranslateVisible,
}: ReflowPaneProps) {
  const { t } = useI18n()
  const rf = t.reflow
  const scrollRef = useRef<HTMLDivElement | null>(null)
  const requestedTranslateRef = useRef(new Map<string, string>())
  const pageIdx = blocks[0]?.page_idx

  useEffect(() => { requestedTranslateRef.current = new Map() }, [bookId, pageIdx, translationTargetLang, translationRouteKey])

  const baseHeights = useMemo(() => blocks.map((b) => estimateBlockHeightPx(parseBboxOrDefault(b.bbox_json), b.block_type)), [blocks])
  const blockIndexById = useMemo(() => new Map(blocks.map((b, i) => [b.id, i])), [blocks])
  const estimateSize = useCallback(
    (idx: number) => {
      const b = blocks[idx]
      const base = baseHeights[idx] ?? 72
      return b && bilingualEnabled && getBlockTranslation(b, translations) ? Math.round(base * 1.75) : base
    },
    [blocks, baseHeights, bilingualEnabled, translations],
  )

  const virtualizer = useVirtualizer({ count: blocks.length, getScrollElement: () => scrollRef.current, estimateSize, overscan: 6 })
  const virtualItems = virtualizer.getVirtualItems()
  const visibleRangeKey = virtualItems.map((it) => it.index).join(',')

  useEffect(() => {
    if (!bilingualEnabled) { requestedTranslateRef.current.clear(); return }
    if (!onRequestTranslateVisible || !visibleRangeKey) return
    const timer = setTimeout(() => {
      const visible = visibleRangeKey.split(',').map((s) => blocks[Number.parseInt(s, 10)])
        .filter((b): b is ParsedBlockRow => Boolean(b) && !getBlockTranslation(b, translations) && requestedTranslateRef.current.get(b.id) !== b.text && b.text.trim().length > 0)
        .slice(0, 6)
      if (!visible.length) return
      const requested = requestedTranslateRef.current
      for (const b of visible) requested.set(b.id, b.text)
      const retry = () => { for (const b of visible) if (requested.get(b.id) === b.text) requested.delete(b.id) }
      void Promise.resolve(onRequestTranslateVisible(visible)).then((ok) => { if (ok === false) retry() }, retry)
    }, 120)
    return () => clearTimeout(timer)
  }, [bilingualEnabled, blocks, onRequestTranslateVisible, translations, visibleRangeKey, translationTargetLang, translationRouteKey])

  useEffect(() => {
    const idx = activeBlockId ? blockIndexById.get(activeBlockId) : undefined
    if (idx !== undefined) virtualizer.scrollToIndex(idx, { align: 'center' })
  }, [activeBlockId, blockIndexById, virtualizer])

  if (blocks.length === 0) {
    return (
      <div className="flex h-full items-center justify-center p-8 text-center" data-testid="reflow-empty-page" data-ocr-provider={activeOcrProviderId ?? undefined}>
        <div className="max-w-sm space-y-2">
          <p className="text-sm font-medium text-ink">{rf.emptyTitle}</p>
          <p className="text-xs text-ink-secondary">{rf.emptyHint(activeOcrEngineName?.trim() || undefined)}</p>
        </div>
      </div>
    )
  }

  return (
    <div ref={scrollRef} data-book-id={bookId} data-testid="reflow-scroll-pane" className="folio-scroll h-full overflow-y-auto bg-canvas px-6 py-6">
      <div className={cn('relative mx-auto', fontFamily === 'serif' ? 'font-serif' : 'font-sans')} style={{ height: `${virtualizer.getTotalSize()}px`, maxWidth: `${measureCh}ch`, fontSize: `${fontSizePx}px`, lineHeight }}>
        {virtualItems.map((vRow) => {
          const block = blocks[vRow.index]
          if (!block) return null
          const isActive = block.id === activeBlockId
          const translation = getBlockTranslation(block, translations)
          const tr = bilingualEnabled ? translation : undefined
          return (
            <div key={block.id} data-index={vRow.index} ref={virtualizer.measureElement} style={{ position: 'absolute', top: 0, left: 0, width: '100%', transform: `translateY(${vRow.start}px)` }} className="pb-3">
              <article
                data-testid={`reflow-block-${block.id}`}
                onClick={() => { if (!String(window.getSelection() ?? '').trim()) onSelectBlock(block) }}
                onMouseUp={(e) => {
                  const selection = window.getSelection()
                  const sel = String(selection ?? '').trim()
                  if (!sel || !onTextSelection) return
                  let anchor: SelectionAnchor | undefined
                  try {
                    if (selection && selection.rangeCount > 0) {
                      const rect = selection.getRangeAt(0).getBoundingClientRect()
                      if (rect.width > 0 || rect.height > 0) {
                        anchor = {
                          clientX: e.clientX || (rect.left + rect.right) / 2,
                          clientY: e.clientY || rect.top,
                          top: rect.top, bottom: rect.bottom, left: rect.left, right: rect.right,
                        }
                      }
                    }
                  } catch { /* fallback to pointer */ }
                  if (!anchor && (e.clientX || e.clientY)) {
                    anchor = { clientX: e.clientX, clientY: e.clientY, top: e.clientY, bottom: e.clientY, left: e.clientX, right: e.clientX }
                  }
                  onTextSelection(sel, block, anchor)
                }}
                className={cn('group/block relative rounded-md border px-3 py-2 transition-colors cursor-pointer', isActive ? 'folio-active-pulse border-amber-highlight/70 bg-amber-soft' : 'border-transparent hover:border-hairline hover:bg-surface/60')}
              >
                <BlockCopyToolbar block={block} bilingualEnabled={bilingualEnabled} translation={translation} isActive={isActive} />
                {block.block_type === 'doc_title' ? (
                  <h1 className="text-[1.45em] font-semibold tracking-tight text-ink"><RichText text={block.text} /></h1>
                ) : block.block_type === 'paragraph_title' ? (
                  <h2 className="text-[1.18em] font-semibold text-ink"><RichText text={block.text} /></h2>
                ) : block.block_type === 'equation' && (block.latex || block.image_path) ? (
                  <FormulaBlock bookId={bookId} latex={block.latex} pageIdx={block.page_idx} imagePath={block.image_path} canUpgrade={canUpgradeFormula} onUpgradeAdvanced={onUpgradeAdvanced} />
                ) : block.block_type === 'table' && block.content_html ? (
                  <SanitizedTableBlock html={block.content_html} />
                ) : block.block_type === 'image' && block.image_path ? (
                  <figure className="space-y-1.5">
                    <img src={resolveBlockImageUrl(bookId, block.image_path)} alt={block.text || rf.imageAlt(block.page_idx + 1)} className="max-h-96 max-w-full rounded border border-hairline object-contain" />
                    {block.text && <figcaption className="text-xs text-ink-muted">{block.text}</figcaption>}
                  </figure>
                ) : (
                  <p className="whitespace-pre-wrap text-ink"><RichText text={block.text} /></p>
                )}

                {tr && (
                  <div data-testid={`translation-block-${block.id}`} className={cn('mt-2 rounded border-l-2 py-1 pl-3 text-[0.94em] transition-colors', isActive ? 'border-amber-highlight bg-amber-soft/70 text-ink' : 'border-accent-blue/60 bg-surface/60 text-ink-secondary')}>
                    <div className="mb-0.5 flex flex-wrap items-center gap-1.5">
                      <Badge tone="blue"><Languages className="h-3 w-3" aria-hidden="true" />{rf.translationBadge}</Badge>
                      {tr.shield_fallback && <StatusBadge state="warning" label={rf.shieldFallback} />}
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

import { useEffect, useRef, useState } from 'react'
import type { NormalizedRect, ParsedBlockRow } from '@/lib/ipc'
import { cn } from '@/lib/utils'

interface OriginalPdfPaneProps {
  bookId: string
  pageIdx: number
  scale: number
  darkInvert: boolean
  nativePdfAvailable: boolean
  fileUrl: string | null
  blocks: ParsedBlockRow[]
  activeBlockId: string | null
  onSelectBlock: (block: ParsedBlockRow) => void
  onRegionSelect?: (rect: NormalizedRect, pageIdx: number, cropBase64?: string) => void
}

function parseBbox(raw: string): NormalizedRect | null {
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
    return null
  }
  return null
}

/**
 * Dual-backend original PDF pane:
 * - macOS: zero-copy `folio://tile/<doc_id>/<page_idx>?scale=...&dark=...` (Swift CoreGraphics/PDFKit)
 * - Linux / browser preview: `pdfjs-dist` canvas fallback + normalized amber bbox overlay
 */
export function OriginalPdfPane({
  bookId,
  pageIdx,
  scale,
  darkInvert,
  nativePdfAvailable,
  fileUrl,
  blocks,
  activeBlockId,
  onSelectBlock,
  onRegionSelect,
}: OriginalPdfPaneProps) {
  const containerRef = useRef<HTMLDivElement | null>(null)
  const canvasRef = useRef<HTMLCanvasElement | null>(null)
  const [pdfError, setPdfError] = useState<string | null>(null)
  const [dragStart, setDragStart] = useState<{ x: number; y: number } | null>(null)
  const [dragRect, setDragRect] = useState<NormalizedRect | null>(null)

  const pageBlocks = blocks.filter((b) => b.page_idx === pageIdx)

  // Linux / non-macOS `pdfjs-dist` fallback renderer with proper cancellation/cleanup
  useEffect(() => {
    if (nativePdfAvailable || !fileUrl) return
    let cancelled = false
    let loadingTask: { promise: Promise<any>; destroy: () => Promise<void> } | null = null
    let renderTask: { promise: Promise<void>; cancel: () => void } | null = null
    setPdfError(null)
    ;(async () => {
      try {
        const pdfjs = await import('pdfjs-dist')
        loadingTask = pdfjs.getDocument({ url: fileUrl })
        const doc = await loadingTask.promise
        if (cancelled) return
        const page = await doc.getPage(pageIdx + 1)
        const viewport = page.getViewport({ scale })
        const canvas = canvasRef.current
        if (!canvas || cancelled) return
        const ctx = canvas.getContext('2d')
        if (!ctx) return
        canvas.width = Math.ceil(viewport.width)
        canvas.height = Math.ceil(viewport.height)
        renderTask = page.render({ canvas, canvasContext: ctx, viewport })
        await renderTask?.promise
      } catch (err: unknown) {
        if (!cancelled) {
          const msg = err instanceof Error ? err.message : 'PDF 预览渲染失败。'
          if (!msg.toLowerCase().includes('cancel')) {
            setPdfError(msg)
          }
        }
      }
    })()
    return () => {
      cancelled = true
      try {
        renderTask?.cancel()
      } catch {
        // ignore cancellation errors
      }
      if (loadingTask) {
        void loadingTask.destroy()
      }
    }
  }, [nativePdfAvailable, fileUrl, pageIdx, scale])

  function toNorm(clientX: number, clientY: number): { x: number; y: number } | null {
    const el = containerRef.current
    if (!el) return null
    const rect = el.getBoundingClientRect()
    if (rect.width <= 0 || rect.height <= 0) return null
    return {
      x: Math.max(0, Math.min(1, (clientX - rect.left) / rect.width)),
      y: Math.max(0, Math.min(1, (clientY - rect.top) / rect.height)),
    }
  }

  function cropCanvasRegionBase64(r: NormalizedRect): string | undefined {
    const canvas = canvasRef.current
    if (!canvas || canvas.width <= 0 || canvas.height <= 0) return undefined
    try {
      const sx = Math.floor(r.x0 * canvas.width)
      const sy = Math.floor(r.y0 * canvas.height)
      const sw = Math.max(1, Math.ceil((r.x1 - r.x0) * canvas.width))
      const sh = Math.max(1, Math.ceil((r.y1 - r.y0) * canvas.height))
      const off = document.createElement('canvas')
      off.width = sw
      off.height = sh
      const ctx = off.getContext('2d')
      if (!ctx) return undefined
      ctx.drawImage(canvas, sx, sy, sw, sh, 0, 0, sw, sh)
      const dataUrl = off.toDataURL('image/png')
      return dataUrl.split(',')[1]
    } catch {
      return undefined
    }
  }

  return (
    <div className="folio-scroll flex h-full w-full items-start justify-center overflow-auto bg-canvas p-5">
      <div
        ref={containerRef}
        data-testid="original-pdf-surface"
        onMouseDown={(e) => {
          if (!onRegionSelect || e.button !== 0 || !e.altKey) return
          const pt = toNorm(e.clientX, e.clientY)
          if (pt) {
            setDragStart(pt)
            setDragRect(null)
          }
        }}
        onMouseMove={(e) => {
          if (!dragStart) return
          const pt = toNorm(e.clientX, e.clientY)
          if (!pt) return
          setDragRect({
            x0: Math.min(dragStart.x, pt.x),
            y0: Math.min(dragStart.y, pt.y),
            x1: Math.max(dragStart.x, pt.x),
            y1: Math.max(dragStart.y, pt.y),
          })
        }}
        onMouseUp={() => {
          if (dragRect && dragRect.x1 - dragRect.x0 > 0.02 && dragRect.y1 - dragRect.y0 > 0.02) {
            const crop = !nativePdfAvailable ? cropCanvasRegionBase64(dragRect) : undefined
            onRegionSelect?.(dragRect, pageIdx, crop)
          }
          setDragStart(null)
          setDragRect(null)
        }}
        className="relative inline-block overflow-hidden rounded border border-hairline bg-surface shadow-lg select-none"
      >
        {nativePdfAvailable ? (
          <img
            src={`folio://tile/${encodeURIComponent(bookId)}/${pageIdx}?scale=${scale}&dark=${darkInvert ? '1' : '0'}`}
            alt={`第 ${pageIdx + 1} 页原版`}
            draggable={false}
            className="block max-w-full"
          />
        ) : fileUrl ? (
          pdfError ? (
            <div className="flex h-96 w-72 items-center justify-center p-4 text-center text-xs text-amber-highlight">
              {pdfError}
            </div>
          ) : (
            <canvas
              ref={canvasRef}
              className={cn(
                'block max-w-full',
                darkInvert && 'invert-[0.9] hue-rotate-180',
              )}
            />
          )
        ) : (
          <div
            className="flex h-[560px] w-[420px] flex-col justify-between p-6 text-xs text-ink-muted"
            aria-label={`第 ${pageIdx + 1} 页占位`}
          >
            <span>原版页面 #{pageIdx + 1}（按住 Option 拖曳可框选截图提问）</span>
            <span className="tabular-nums">渲染倍率 {scale.toFixed(1)}×</span>
          </div>
        )}

        {/* Normalized amber bbox bidirectional overlay */}
        {pageBlocks.map((block) => {
          const rect = parseBbox(block.bbox_json)
          if (!rect) return null
          const isActive = block.id === activeBlockId
          return (
            <button
              key={block.id}
              type="button"
              aria-label={`定位块 ${block.block_index + 1}`}
              onClick={() => onSelectBlock(block)}
              style={{
                left: `${rect.x0 * 100}%`,
                top: `${rect.y0 * 100}%`,
                width: `${(rect.x1 - rect.x0) * 100}%`,
                height: `${(rect.y1 - rect.y0) * 100}%`,
              }}
              className={cn(
                'absolute rounded-sm border transition-colors cursor-pointer',
                isActive
                  ? 'border-amber-highlight bg-amber-highlight/20'
                  : 'border-transparent hover:border-amber-highlight/50 hover:bg-amber-highlight/10',
              )}
            />
          )
        })}

        {/* Active drag region box for visual Q&A */}
        {dragRect && (
          <div
            style={{
              left: `${dragRect.x0 * 100}%`,
              top: `${dragRect.y0 * 100}%`,
              width: `${(dragRect.x1 - dragRect.x0) * 100}%`,
              height: `${(dragRect.y1 - dragRect.y0) * 100}%`,
            }}
            className="pointer-events-none absolute border-2 border-accent-blue bg-accent-blue/15"
          />
        )}
      </div>
    </div>
  )
}

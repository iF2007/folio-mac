import { useCallback, useEffect, useMemo, useRef, useState } from 'react'
import { parseBbox } from '@/lib/bbox'
import { ipcErrorMessage, type NormalizedRect, type ParsedBlockRow } from '@/lib/ipc'
import { cn } from '@/lib/utils'

function clientToNormalized(
  el: HTMLElement | null,
  clientX: number,
  clientY: number,
): { x: number; y: number } | null {
  if (!el) return null
  const rect = el.getBoundingClientRect()
  if (rect.width <= 0 || rect.height <= 0) return null
  return {
    x: Math.max(0, Math.min(1, (clientX - rect.left) / rect.width)),
    y: Math.max(0, Math.min(1, (clientY - rect.top) / rect.height)),
  }
}

interface OriginalPdfPaneProps {
  bookId: string
  pageIdx: number
  scale: number
  darkInvert: boolean
  nativePdfAvailable: boolean
  fileUrl: string | null
  blocks: ParsedBlockRow[]
  activeBlockId: string | null
  regionSelectMode?: boolean
  onExitRegionSelect?: () => void
  onSelectBlock: (block: ParsedBlockRow) => void
  onRegionSelect?: (rect: NormalizedRect, pageIdx: number, cropBase64?: string) => void
}

async function fetchNativeCropBase64(
  bookId: string,
  pageIdx: number,
  rect: NormalizedRect,
): Promise<string | undefined> {
  try {
    const w = Math.max(0.01, rect.x1 - rect.x0)
    const h = Math.max(0.01, rect.y1 - rect.y0)
    const url =
      `folio://tile/${encodeURIComponent(bookId)}/${pageIdx}` +
      `?x=${rect.x0.toFixed(4)}&y=${rect.y0.toFixed(4)}&w=${w.toFixed(4)}&h=${h.toFixed(4)}&scale=2`
    const resp = await fetch(url)
    if (!resp.ok) return undefined
    const blob = await resp.blob()
    return await new Promise<string | undefined>((resolve) => {
      const reader = new FileReader()
      reader.onloadend = () => {
        if (typeof reader.result !== 'string') {
          resolve(undefined)
          return
        }
        const commaIdx = reader.result.indexOf(',')
        resolve(commaIdx >= 0 ? reader.result.slice(commaIdx + 1) : undefined)
      }
      reader.onerror = () => resolve(undefined)
      reader.readAsDataURL(blob)
    })
  } catch {
    return undefined
  }
}

/**
 * Dual-backend original PDF pane:
 * - macOS: zero-copy `folio://tile/<doc_id>/<page_idx>?scale=...&dark=...`
 * - Linux / browser preview: `pdfjs-dist` canvas fallback with bundled worker + amber bbox overlay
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
  regionSelectMode = false,
  onExitRegionSelect,
  onSelectBlock,
  onRegionSelect,
}: OriginalPdfPaneProps) {
  const containerRef = useRef<HTMLDivElement | null>(null)
  const canvasRef = useRef<HTMLCanvasElement | null>(null)
  const [pdfError, setPdfError] = useState<string | null>(null)
  const [pdfLoading, setPdfLoading] = useState(false)
  const [tileNonce, setTileNonce] = useState(0)
  const [tileError, setTileError] = useState<string | null>(null)
  const tileRetriesRef = useRef(0)
  const [altHeld, setAltHeld] = useState(false)
  const [dragStart, setDragStart] = useState<{ x: number; y: number } | null>(null)
  const [dragRect, setDragRect] = useState<NormalizedRect | null>(null)
  const dragRectRef = useRef<NormalizedRect | null>(null)
  dragRectRef.current = dragRect

  const pageBlockOverlays = useMemo(() => {
    const out: Array<{ block: ParsedBlockRow; rect: NormalizedRect }> = []
    for (const block of blocks) {
      if (block.page_idx !== pageIdx) continue
      const rect = parseBbox(block.bbox_json)
      if (rect) out.push({ block, rect })
    }
    return out
  }, [blocks, pageIdx])

  const cropCanvasRegionBase64 = useCallback((r: NormalizedRect): string | undefined => {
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
      return off.toDataURL('image/png').split(',')[1]
    } catch {
      return undefined
    }
  }, [])

  useEffect(() => {
    tileRetriesRef.current = 0
    setTileNonce(0)
    setTileError(null)
  }, [bookId, pageIdx, scale, darkInvert])
  const crosshairActive = regionSelectMode || altHeld

  // Track Alt/Option modifier for subtle cursor hint & Escape to cancel selection mode
  useEffect(() => {
    function onKeyDown(e: KeyboardEvent) {
      if (e.key === 'Alt') setAltHeld(true)
      if (e.key === 'Escape') {
        if (dragStart) {
          setDragStart(null)
          setDragRect(null)
        } else if (regionSelectMode) {
          onExitRegionSelect?.()
        }
      }
    }
    function onKeyUp(e: KeyboardEvent) {
      if (e.key === 'Alt') setAltHeld(false)
    }
    function onBlur() {
      setAltHeld(false)
    }
    window.addEventListener('keydown', onKeyDown)
    window.addEventListener('keyup', onKeyUp)
    window.addEventListener('blur', onBlur)
    return () => {
      window.removeEventListener('keydown', onKeyDown)
      window.removeEventListener('keyup', onKeyUp)
      window.removeEventListener('blur', onBlur)
    }
  }, [dragStart, regionSelectMode, onExitRegionSelect])

  // Global mouse tracking while dragging so releasing outside the page never leaves dragStart stuck
  useEffect(() => {
    if (!dragStart) return

    function onMove(e: MouseEvent) {
      if (!dragStart) return
      const pt = clientToNormalized(containerRef.current, e.clientX, e.clientY)
      if (!pt) return
      setDragRect({
        x0: Math.min(dragStart.x, pt.x),
        y0: Math.min(dragStart.y, pt.y),
        x1: Math.max(dragStart.x, pt.x),
        y1: Math.max(dragStart.y, pt.y),
      })
    }

    function onUp() {
      const finalRect = dragRectRef.current
      setDragStart(null)
      setDragRect(null)
      if (
        finalRect &&
        finalRect.x1 - finalRect.x0 > 0.02 &&
        finalRect.y1 - finalRect.y0 > 0.02 &&
        onRegionSelect
      ) {
        if (nativePdfAvailable) {
          void fetchNativeCropBase64(bookId, pageIdx, finalRect).then((crop) => {
            onRegionSelect(finalRect, pageIdx, crop)
            onExitRegionSelect?.()
          })
        } else {
          const crop = cropCanvasRegionBase64(finalRect)
          onRegionSelect(finalRect, pageIdx, crop)
          onExitRegionSelect?.()
        }
      }
    }

    window.addEventListener('mousemove', onMove)
    window.addEventListener('mouseup', onUp)
    return () => {
      window.removeEventListener('mousemove', onMove)
      window.removeEventListener('mouseup', onUp)
    }
  }, [
    dragStart,
    nativePdfAvailable,
    bookId,
    pageIdx,
    onRegionSelect,
    onExitRegionSelect,
    cropCanvasRegionBase64,
  ])

  // Linux / non-macOS `pdfjs-dist` fallback renderer: lazy-loads both pdfjs-dist and its worker URL
  // so macOS native PDFKit/CoreGraphics never loads pdfjs-dist on the hot path.
  useEffect(() => {
    if (nativePdfAvailable || !fileUrl) return
    let cancelled = false
    let loadingTask: { promise: Promise<any>; destroy: () => Promise<void> } | null = null
    let renderTask: { promise: Promise<void>; cancel: () => void } | null = null
    setPdfError(null)
    setPdfLoading(true)
    ;(async () => {
      try {
        const [pdfjs, workerMod] = await Promise.all([
          import('pdfjs-dist'),
          import('pdfjs-dist/build/pdf.worker.min.mjs?url'),
        ])
        if (cancelled) return
        pdfjs.GlobalWorkerOptions.workerSrc = workerMod.default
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
        if (!cancelled) setPdfLoading(false)
      } catch (err: unknown) {
        if (!cancelled) {
          setPdfLoading(false)
          const msg = ipcErrorMessage(err, 'PDF 预览渲染失败。')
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

  return (
    <div className="folio-scroll relative flex h-full w-full items-start justify-center overflow-auto bg-canvas p-5">
      {crosshairActive && (
        <div
          role="status"
          className="pointer-events-none fixed bottom-6 left-1/2 z-30 -translate-x-1/2 rounded-full border border-accent-blue/40 bg-surface-elevated px-3 py-1 text-[11px] font-medium text-accent-blue shadow-lg"
        >
          拖曳框选区域提问，Esc 取消
        </div>
      )}

      <div
        ref={containerRef}
        data-testid="original-pdf-surface"
        onMouseDown={(e) => {
          if (!onRegionSelect || e.button !== 0 || !(regionSelectMode || e.altKey)) return
          const pt = clientToNormalized(e.currentTarget, e.clientX, e.clientY)
          if (!pt) return
          e.preventDefault()
          setDragStart(pt)
          setDragRect(null)
        }}
        className={cn(
          'relative inline-block overflow-hidden rounded border border-hairline bg-surface shadow-lg select-none',
          crosshairActive && 'cursor-crosshair',
        )}
      >
        {nativePdfAvailable ? (
          tileError ? (
            <div className="flex h-96 w-72 items-center justify-center p-4 text-center text-xs text-amber-text">
              {tileError}
            </div>
          ) : (
            <img
              key={`${bookId}-${pageIdx}-${scale}-${tileNonce}`}
              src={`folio://tile/${encodeURIComponent(bookId)}/${pageIdx}?scale=${scale}&dark=${darkInvert ? '1' : '0'}&r=${tileNonce}`}
              alt={`第 ${pageIdx + 1} 页原版`}
              draggable={false}
              className="block max-w-full"
              onError={() => {
                if (tileRetriesRef.current < 8) {
                  tileRetriesRef.current += 1
                  window.setTimeout(() => setTileNonce((n) => n + 1), 120 * tileRetriesRef.current)
                } else {
                  setTileError('原版页面加载失败，请稍后重试。')
                }
              }}
            />
          )
        ) : fileUrl ? (
          pdfError ? (
            <div className="flex h-96 w-72 items-center justify-center p-4 text-center text-xs text-amber-text">
              {pdfError}
            </div>
          ) : (
            <div className="relative">
              {pdfLoading && (
                <div className="absolute inset-0 flex items-center justify-center bg-surface/80 text-xs text-ink-muted">
                  正在渲染第 {pageIdx + 1} 页…
                </div>
              )}
              <canvas
                ref={canvasRef}
                className={cn(
                  'block max-w-full',
                  darkInvert && 'invert-[0.9] hue-rotate-180',
                )}
              />
            </div>
          )
        ) : (
          <div
            className="flex h-[520px] w-[390px] flex-col justify-between p-6 text-xs text-ink-muted"
            aria-label={`第 ${pageIdx + 1} 页占位`}
          >
            <div className="space-y-1">
              <p className="font-medium text-ink-secondary">原版页面 · 第 {pageIdx + 1} 页</p>
              <p className="text-[11px]">按住 Option 拖曳或从「⋯ → 框选截图」提问</p>
            </div>
            <span className="tabular-nums">渲染倍率 {Math.round(scale * 100)}%</span>
          </div>
        )}

        {/* Normalized amber bbox bidirectional overlay (pre-parsed via useMemo) */}
        {!crosshairActive &&
          pageBlockOverlays.map(({ block, rect }) => {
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

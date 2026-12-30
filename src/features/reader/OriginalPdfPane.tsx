import { useEffect, useMemo, useRef, useState } from 'react'
import { parseBbox } from '@/lib/bbox'
import type { NormalizedRect, ParsedBlockRow } from '@/lib/ipc'
import { cn } from '@/lib/utils'

const PREFETCH_DEBOUNCE_MS = 120
const PREFETCH_CACHE_LIMIT = 64

const buildTileUrl = (bookId: string, pageIdx: number, scale: number, darkInvert: boolean, nonce: number) =>
  `folio://tile/${encodeURIComponent(bookId)}/${pageIdx}?scale=${scale}&dark=${darkInvert ? '1' : '0'}&r=${nonce}`

function clientToNormalized(el: HTMLElement | null, clientX: number, clientY: number): { x: number; y: number } | null {
  if (!el) return null
  const rect = el.getBoundingClientRect()
  if (rect.width <= 0 || rect.height <= 0) return null
  return { x: Math.max(0, Math.min(1, (clientX - rect.left) / rect.width)), y: Math.max(0, Math.min(1, (clientY - rect.top) / rect.height)) }
}

interface OriginalPdfPaneProps {
  bookId: string; pageIdx: number; totalPages?: number; scale: number; darkInvert: boolean
  nativePdfAvailable: boolean; blocks: ParsedBlockRow[]; activeBlockId: string | null
  regionSelectMode?: boolean; onExitRegionSelect?: () => void
  onSelectBlock: (block: ParsedBlockRow) => void
  onRegionSelect?: (rect: NormalizedRect, pageIdx: number, crop?: PdfCrop) => void
}

export interface PdfCrop { base64: string; mediaType: string }

async function fetchNativeCrop(bookId: string, pageIdx: number, rect: NormalizedRect): Promise<PdfCrop | undefined> {
  try {
    const w = Math.max(0.01, rect.x1 - rect.x0), h = Math.max(0.01, rect.y1 - rect.y0)
    const resp = await fetch(`folio://tile/${encodeURIComponent(bookId)}/${pageIdx}?x=${rect.x0.toFixed(4)}&y=${rect.y0.toFixed(4)}&w=${w.toFixed(4)}&h=${h.toFixed(4)}&scale=2`)
    if (!resp.ok) return undefined
    const blob = await resp.blob()
    return await new Promise<PdfCrop | undefined>((resolve) => {
      const reader = new FileReader()
      reader.onloadend = () => {
        if (typeof reader.result !== 'string') return resolve(undefined)
        const commaIdx = reader.result.indexOf(',')
        resolve(commaIdx >= 0 && blob.type ? { base64: reader.result.slice(commaIdx + 1), mediaType: blob.type } : undefined)
      }
      reader.onerror = () => resolve(undefined)
      reader.readAsDataURL(blob)
    })
  } catch { return undefined }
}

/** macOS native PDF pane (`folio://tile/...`) with debounced adjacent-page prefetch and bbox overlay. */
export function OriginalPdfPane({
  bookId, pageIdx, totalPages, scale, darkInvert, nativePdfAvailable, blocks,
  activeBlockId, regionSelectMode = false, onExitRegionSelect, onSelectBlock, onRegionSelect,
}: OriginalPdfPaneProps) {
  const containerRef = useRef<HTMLDivElement | null>(null)
  const tileRetriesRef = useRef(0)
  const prefetchedRef = useRef<Set<string>>(new Set())
  const [tileNonce, setTileNonce] = useState(0)
  const [tileError, setTileError] = useState<string | null>(null)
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

  useEffect(() => {
    tileRetriesRef.current = 0
    setTileNonce(0)
    setTileError(null)
    setDragStart(null); setDragRect(null)
  }, [bookId, pageIdx, scale, darkInvert])

  // Debounced prefetch of adjacent PDF tiles so page flips hit WebView cache immediately.
  useEffect(() => {
    if (!nativePdfAvailable) return
    const timer = window.setTimeout(() => {
      const neighbors: number[] = []
      if (totalPages === undefined || pageIdx + 1 < totalPages) neighbors.push(pageIdx + 1)
      if (pageIdx > 0) neighbors.push(pageIdx - 1)
      for (const idx of neighbors) {
        const url = buildTileUrl(bookId, idx, scale, darkInvert, 0)
        if (prefetchedRef.current.has(url)) continue
        if (prefetchedRef.current.size >= PREFETCH_CACHE_LIMIT) prefetchedRef.current.clear()
        prefetchedRef.current.add(url)
        const img = new Image()
        img.src = url
      }
    }, PREFETCH_DEBOUNCE_MS)
    return () => window.clearTimeout(timer)
  }, [nativePdfAvailable, bookId, pageIdx, totalPages, scale, darkInvert])

  const crosshairActive = regionSelectMode || altHeld

  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === 'Alt') setAltHeld(true)
      if (e.key === 'Escape') {
        if (dragStart) { setDragStart(null); setDragRect(null) }
        else if (regionSelectMode) onExitRegionSelect?.()
      }
    }
    const onKeyUp = (e: KeyboardEvent) => { if (e.key === 'Alt') setAltHeld(false) }
    const onBlur = () => setAltHeld(false)
    window.addEventListener('keydown', onKeyDown)
    window.addEventListener('keyup', onKeyUp)
    window.addEventListener('blur', onBlur)
    return () => { window.removeEventListener('keydown', onKeyDown); window.removeEventListener('keyup', onKeyUp); window.removeEventListener('blur', onBlur) }
  }, [dragStart, regionSelectMode, onExitRegionSelect])

  useEffect(() => {
    if (!dragStart) return
    const onMove = (e: MouseEvent) => {
      const pt = clientToNormalized(containerRef.current, e.clientX, e.clientY)
      if (pt) setDragRect({ x0: Math.min(dragStart.x, pt.x), y0: Math.min(dragStart.y, pt.y), x1: Math.max(dragStart.x, pt.x), y1: Math.max(dragStart.y, pt.y) })
    }
    const onUp = () => {
      const finalRect = dragRectRef.current
      setDragStart(null); setDragRect(null)
      if (!finalRect || finalRect.x1 - finalRect.x0 <= 0.02 || finalRect.y1 - finalRect.y0 <= 0.02 || !onRegionSelect) return
      onExitRegionSelect?.()
      if (nativePdfAvailable) void fetchNativeCrop(bookId, pageIdx, finalRect).then((crop) => onRegionSelect(finalRect, pageIdx, crop))
      else onRegionSelect(finalRect, pageIdx)
    }
    window.addEventListener('mousemove', onMove)
    window.addEventListener('mouseup', onUp)
    return () => { window.removeEventListener('mousemove', onMove); window.removeEventListener('mouseup', onUp) }
  }, [dragStart, nativePdfAvailable, bookId, pageIdx, onRegionSelect, onExitRegionSelect])

  return (
    <div className="folio-scroll relative flex h-full w-full items-start justify-center overflow-auto bg-canvas p-5">
      {crosshairActive && (
        <div role="status" className="pointer-events-none fixed bottom-6 left-1/2 z-30 -translate-x-1/2 rounded-full border border-accent-blue/40 bg-surface-elevated px-3 py-1 text-[11px] font-medium text-accent-blue shadow-lg">
          拖曳框选区域提问，Esc 取消
        </div>
      )}
      <div
        ref={containerRef} data-testid="original-pdf-surface"
        onMouseDown={(e) => {
          if (!onRegionSelect || e.button !== 0 || !(regionSelectMode || e.altKey)) return
          const pt = clientToNormalized(e.currentTarget, e.clientX, e.clientY)
          if (!pt) return
          e.preventDefault(); setDragStart(pt); setDragRect(null)
        }}
        className={cn('relative inline-block overflow-hidden rounded border border-hairline bg-surface shadow-lg select-none', crosshairActive && 'cursor-crosshair')}
      >
        {nativePdfAvailable ? (
          tileError ? (
            <div className="flex h-96 w-72 items-center justify-center p-4 text-center text-xs text-amber-text">{tileError}</div>
          ) : (
            <img
              key={`${bookId}-${pageIdx}-${scale}-${tileNonce}`}
              src={buildTileUrl(bookId, pageIdx, scale, darkInvert, tileNonce)}
              alt={`第 ${pageIdx + 1} 页原版`} draggable={false} className="block max-w-full"
              onError={() => {
                if (tileRetriesRef.current < 8) {
                  tileRetriesRef.current += 1
                  window.setTimeout(() => setTileNonce((n) => n + 1), 120 * tileRetriesRef.current)
                } else setTileError('原版页面加载失败，请稍后重试。')
              }}
            />
          )
        ) : (
          <div className="flex h-[520px] w-[390px] flex-col justify-between p-6 text-xs text-ink-muted" aria-label={`第 ${pageIdx + 1} 页占位`}>
            <div className="space-y-1">
              <p className="font-medium text-ink-secondary">原版页面 · 第 {pageIdx + 1} 页</p>
              <p className="text-[11px]">macOS 桌面端使用原生 PDFKit 渲染；按住 Option 拖曳或从「⋯ → 框选截图」提问</p>
            </div>
            <span className="tabular-nums">渲染倍率 {Math.round(scale * 100)}%</span>
          </div>
        )}

        {!crosshairActive && pageBlockOverlays.map(({ block, rect }) => (
          <button
            key={block.id} type="button" aria-label={`定位块 ${block.block_index + 1}`} onClick={() => onSelectBlock(block)}
            style={{ left: `${rect.x0 * 100}%`, top: `${rect.y0 * 100}%`, width: `${(rect.x1 - rect.x0) * 100}%`, height: `${(rect.y1 - rect.y0) * 100}%` }}
            className={cn(
              'absolute rounded-sm border transition-colors cursor-pointer',
              block.id === activeBlockId ? 'border-amber-highlight bg-amber-highlight/20' : 'border-transparent hover:border-amber-highlight/50 hover:bg-amber-highlight/10',
            )}
          />
        ))}
        {dragRect && (
          <div
            style={{ left: `${dragRect.x0 * 100}%`, top: `${dragRect.y0 * 100}%`, width: `${(dragRect.x1 - dragRect.x0) * 100}%`, height: `${(dragRect.y1 - dragRect.y0) * 100}%` }}
            className="pointer-events-none absolute border-2 border-accent-blue bg-accent-blue/15"
          />
        )}
      </div>
    </div>
  )
}

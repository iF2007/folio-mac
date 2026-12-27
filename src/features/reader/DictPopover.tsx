import { BookText, Sparkles, X } from 'lucide-react'
import { useEffect, useRef } from 'react'
import { Button } from '@/components/ui/button'
import { sanitizeHtml } from '@/lib/markdown'

export interface DictLookupResult {
  word: string
  resolved_word: string
  dict_name: string
  html: string
}

interface DictPopoverProps {
  query: string
  result: DictLookupResult | null
  loading: boolean
  error?: string | null
  onClose: () => void
  onExplainWithCompanion: (word: string) => void
}

/**
 * Local-first `.mdx` dictionary popover.
 * Never sends automatic cloud requests on miss; exposes manual `用伴读解释`.
 */
export function DictPopover({
  query,
  result,
  loading,
  error,
  onClose,
  onExplainWithCompanion,
}: DictPopoverProps) {
  const rootRef = useRef<HTMLDivElement | null>(null)
  const onCloseRef = useRef(onClose)
  onCloseRef.current = onClose

  useEffect(() => {
    function onKeyDown(e: KeyboardEvent) {
      if (e.key === 'Escape') {
        e.stopPropagation()
        onCloseRef.current()
      }
    }
    function onPointerDown(e: PointerEvent) {
      if (rootRef.current && !rootRef.current.contains(e.target as Node)) {
        onCloseRef.current()
      }
    }
    document.addEventListener('keydown', onKeyDown)
    document.addEventListener('pointerdown', onPointerDown)
    return () => {
      document.removeEventListener('keydown', onKeyDown)
      document.removeEventListener('pointerdown', onPointerDown)
    }
  }, [])

  return (
    <div
      ref={rootRef}
      role="dialog"
      aria-label="快速查词"
      data-testid="dict-popover"
      className="w-80 max-w-[calc(100vw-2rem)] rounded-lg border border-hairline bg-surface-elevated p-3 shadow-xl"
    >
      <div className="flex items-center justify-between gap-2 border-b border-hairline pb-2">
        <div className="flex min-w-0 items-center gap-1.5">
          <BookText className="h-3.5 w-3.5 shrink-0 text-accent-blue" aria-hidden="true" />
          <span className="truncate text-xs font-semibold text-ink">{query}</span>
          {result && (
            <span className="shrink-0 text-[10px] text-ink-muted">{result.dict_name}</span>
          )}
        </div>
        <button
          type="button"
          onClick={onClose}
          aria-label="关闭词典"
          className="rounded p-0.5 text-ink-muted hover:text-ink cursor-pointer"
        >
          <X className="h-3.5 w-3.5" aria-hidden="true" />
        </button>
      </div>

      <div className="folio-scroll mt-2.5 max-h-56 overflow-y-auto text-xs leading-relaxed text-ink-secondary">
        {loading ? (
          <p className="text-ink-muted">正在检索本地 .mdx 词典…</p>
        ) : error ? (
          <p role="alert" className="text-amber-text">{error}</p>
        ) : result ? (
          <div
            className="folio-prose max-w-none text-xs"
            dangerouslySetInnerHTML={{ __html: sanitizeHtml(result.html) }}
          />
        ) : (
          <div className="space-y-2.5">
            <p className="text-ink-muted">本地 .mdx 词典未命中「{query}」。默认不自动发起云端请求。</p>
            <Button
              size="sm"
              variant="secondary"
              onClick={() => onExplainWithCompanion(query)}
              className="w-full"
            >
              <Sparkles className="h-3.5 w-3.5" aria-hidden="true" />
              用伴读解释
            </Button>
          </div>
        )}
      </div>
    </div>
  )
}

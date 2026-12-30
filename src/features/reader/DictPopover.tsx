import { BookText, Sparkles, X } from 'lucide-react'
import { useEffect, useRef } from 'react'
import { Badge, StatusBadge } from '@/components/ui/badge'
import { Button } from '@/components/ui/button'
import { useI18n } from '@/lib/i18n'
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
  const { t } = useI18n()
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
      aria-label={t.dict.ariaLabel}
      data-testid="dict-popover"
      className="w-80 max-w-[calc(100vw-2rem)] rounded-lg border border-hairline bg-surface-elevated p-3 shadow-xl"
    >
      <div className="flex items-center justify-between gap-2 border-b border-hairline pb-2">
        <div className="flex min-w-0 items-center gap-1.5">
          <BookText className="h-3.5 w-3.5 shrink-0 text-accent-blue" aria-hidden="true" />
          <span className="truncate text-xs font-semibold text-ink">{query}</span>
          {result && (
            <Badge className="max-w-32" title={result.dict_name}><span className="truncate">{result.dict_name}</span></Badge>
          )}
        </div>
        <Button
          type="button" size="icon" variant="ghost"
          onClick={onClose}
          aria-label={t.dict.closeAria}
          className="size-7 shrink-0"
        >
          <X className="h-3.5 w-3.5" aria-hidden="true" />
        </Button>
      </div>

      <div className="folio-scroll mt-2.5 max-h-56 overflow-y-auto text-xs leading-relaxed text-ink-secondary">
        {loading ? (
          <StatusBadge state="working" label={t.dict.loading} role="status" />
        ) : error ? (
          <p role="alert" className="text-danger wrap-anywhere">
            <StatusBadge state="error" iconOnly aria-hidden="true" className="mr-1.5 align-text-bottom" />{error}
          </p>
        ) : result ? (
          <div
            className="folio-prose max-w-none text-xs"
            dangerouslySetInnerHTML={{ __html: sanitizeHtml(result.html) }}
          />
        ) : (
          <div className="space-y-2.5">
            <p className="text-ink-muted">{t.dict.notFound}</p>
            <Button
              size="sm"
              variant="secondary"
              onClick={() => onExplainWithCompanion(query)}
              className="w-full"
            >
              <Sparkles className="h-3.5 w-3.5" aria-hidden="true" />
              {t.dict.explainWithCompanion}
            </Button>
          </div>
        )}
      </div>
    </div>
  )
}

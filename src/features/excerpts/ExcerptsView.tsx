import { ArrowUpRight, Copy, Download, Highlighter, Pencil, Search, Trash2 } from 'lucide-react'
import { useMemo, useState } from 'react'
import { toast } from 'sonner'
import { Badge } from '@/components/ui/badge'
import { Button } from '@/components/ui/button'
import { ConfirmDialog } from '@/components/ui/dialog'
import { EmptyState } from '@/components/ui/empty-state'
import { Input, Textarea } from '@/components/ui/input'
import { Select } from '@/components/ui/select'
import { Tooltip } from '@/components/ui/tooltip'
import { useI18n } from '@/lib/i18n'
import type { BookRecord, ExcerptRecord } from '@/lib/ipc'

interface ExcerptsViewProps {
  excerpts: ExcerptRecord[]; books: BookRecord[]
  onJumpToExcerpt: (exc: ExcerptRecord) => void
  onSaveNote?: (excerpt: ExcerptRecord, noteText: string) => void | Promise<void>
  onDeleteExcerpt: (excerptId: string) => void
  onExportMarkdown: (bookId: string | null) => void
  onOpenReader: () => void
}

export function ExcerptsView({ excerpts, books, onJumpToExcerpt, onSaveNote, onDeleteExcerpt, onExportMarkdown, onOpenReader }: ExcerptsViewProps) {
  const { t } = useI18n()
  const ex = t.excerpts
  const [bookFilter, setBookFilter] = useState('all')
  const [query, setQuery] = useState('')
  const [editingId, setEditingId] = useState<string | null>(null)
  const [noteDraft, setNoteDraft] = useState('')
  const [pendingDelete, setPendingDelete] = useState<ExcerptRecord | null>(null)

  const booksById = useMemo(() => new Map(books.map((b) => [b.id, b])), [books])
  const location = (exc: ExcerptRecord) => ex.location(exc.page_idx + 1, booksById.get(exc.book_id)?.file_format.toLowerCase() === 'epub')
  const targetBookId = bookFilter === 'all' ? null : bookFilter
  const bookScopedCount = useMemo(
    () => (targetBookId ? excerpts.filter((e) => e.book_id === targetBookId).length : excerpts.length),
    [excerpts, targetBookId],
  )
  const selectedBookTitle = targetBookId ? booksById.get(targetBookId)?.title ?? ex.selectedDoc : null
  const filtered = useMemo(() => {
    const q = query.trim().toLowerCase()
    return excerpts.filter((e) => (bookFilter === 'all' || e.book_id === bookFilter) && (!q
      || e.quote_text.toLowerCase().includes(q)
      || e.note_text.toLowerCase().includes(q)
      || (booksById.get(e.book_id)?.title ?? '').toLowerCase().includes(q)))
  }, [excerpts, bookFilter, query, booksById])

  const handleCopyQuote = async (text: string) => {
    try { await navigator.clipboard.writeText(text); toast.success(ex.copiedQuote) } catch { toast.error(ex.copyFailed) }
  }
  const emptyMeta = t.emptyStates.excerpts
  const exportTip = bookScopedCount === 0
    ? ex.exportEmptyTip
    : selectedBookTitle ? ex.exportBookTip(selectedBookTitle, bookScopedCount) : ex.exportAllTip(bookScopedCount)

  return (
    <section className="mx-auto flex w-full max-w-4xl flex-1 flex-col gap-3.5 pb-6">
      <div className="flex flex-wrap items-center justify-between gap-3">
        <div className="space-y-1">
          <h1 className="text-lg font-semibold tracking-tight text-ink">{ex.heading}</h1>
          {excerpts.length > 0 && <p className="text-xs text-ink-secondary tabular-nums">{ex.count(excerpts.length)}</p>}
        </div>
        <div className="flex flex-wrap items-center gap-2">
          <div className="relative">
            <Search className="pointer-events-none absolute left-2.5 top-1/2 h-3.5 w-3.5 -translate-y-1/2 text-ink-muted" aria-hidden="true" />
            <Input type="search" value={query} onChange={(e) => setQuery(e.target.value)} placeholder={ex.searchPlaceholder} aria-label={ex.searchAria}
              className="w-44 bg-surface pl-8" />
          </div>
          <Select ariaLabel={ex.filterAria} className="max-w-[200px]" value={bookFilter}
            options={[{ value: 'all', label: ex.allBooks }, ...books.map((b) => ({ value: b.id, label: b.title }))]} onValueChange={setBookFilter} />
          <Tooltip content={exportTip} side="bottom">
            <Button variant="secondary" data-testid="export-excerpts-btn" onClick={() => onExportMarkdown(targetBookId)} disabled={bookScopedCount === 0}>
              <Download className="h-3.5 w-3.5" aria-hidden="true" />{targetBookId ? ex.exportCurrent : ex.exportAll}
            </Button>
          </Tooltip>
        </div>
      </div>

      {filtered.length === 0 ? (
        <EmptyState icon={<Highlighter className="h-5 w-5" aria-hidden="true" />}
          heading={excerpts.length === 0 ? ex.emptyHeading : ex.noMatchHeading}
          description={excerpts.length === 0 ? emptyMeta.description : query.trim() ? ex.noMatchSearch : ex.noMatchBook}
          actions={excerpts.length === 0 ? <Button variant="secondary" onClick={onOpenReader}>{emptyMeta.actionLabel}</Button> : undefined} />
      ) : (
        <div className="space-y-2.5">
          {filtered.map((exc) => (
            <article key={exc.id} data-testid={`excerpt-item-${exc.id}`} className="rounded-lg border border-hairline bg-surface p-3">
              <div className="flex flex-wrap items-center justify-between gap-2 pb-1.5">
                <div className="flex min-w-0 items-center gap-2">
                  <Badge tone="amber">{location(exc)}</Badge>
                  <span className="truncate text-xs font-medium text-ink-secondary">{booksById.get(exc.book_id)?.title ?? ex.docFallback}</span>
                </div>
                <div className="flex items-center gap-1">
                  <Button size="sm" variant="ghost" onClick={() => onJumpToExcerpt(exc)}><ArrowUpRight className="h-3.5 w-3.5" aria-hidden="true" />{ex.jumpToSource}</Button>
                  <Button size="sm" variant="ghost" aria-label={ex.copyQuoteAria} onClick={() => void handleCopyQuote(exc.quote_text)}><Copy className="h-3.5 w-3.5 text-ink-muted" aria-hidden="true" /></Button>
                  {onSaveNote && (
                    <Button size="sm" variant="ghost" aria-label={ex.editNoteAria} onClick={() => { setEditingId(exc.id); setNoteDraft(exc.note_text) }}>
                      <Pencil className="h-3.5 w-3.5 text-ink-muted" aria-hidden="true" />
                    </Button>
                  )}
                  <Button size="sm" variant="ghost" aria-label={ex.deleteAria} onClick={() => setPendingDelete(exc)}><Trash2 className="h-3.5 w-3.5 text-ink-muted" aria-hidden="true" /></Button>
                </div>
              </div>
              <blockquote className="break-words border-l-2 border-amber-highlight pl-3 text-sm leading-relaxed text-ink">{exc.quote_text}</blockquote>
              {editingId === exc.id ? (
                <div className="mt-3 space-y-2">
                  <Textarea rows={2} autoFocus value={noteDraft} onChange={(e) => setNoteDraft(e.target.value)} placeholder={ex.notePlaceholder} aria-label={ex.noteAria}
                    className="bg-canvas" />
                  <div className="flex justify-end gap-1.5">
                    <Button size="sm" variant="ghost" onClick={() => setEditingId(null)}>{t.common.cancel}</Button>
                    <Button size="sm" variant="default" onClick={() => { void onSaveNote?.(exc, noteDraft.trim()); setEditingId(null) }}>{ex.saveNote}</Button>
                  </div>
                </div>
              ) : exc.note_text.trim() ? (
                <p className="mt-2 whitespace-pre-wrap break-words text-xs text-ink-secondary">{exc.note_text}</p>
              ) : null}
            </article>
          ))}
        </div>
      )}

      <ConfirmDialog open={Boolean(pendingDelete)} onOpenChange={(open) => { if (!open) setPendingDelete(null) }}
        title={ex.deleteTitle} description={pendingDelete ? ex.deleteDesc(location(pendingDelete)) : ''}
        confirmLabel={ex.deleteConfirm} cancelLabel={t.common.keep} onConfirm={() => { if (pendingDelete) onDeleteExcerpt(pendingDelete.id) }} />
    </section>
  )
}

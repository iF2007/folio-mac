import { BookOpen, FileUp, Search, Trash2, X } from 'lucide-react'
import { useEffect, useMemo, useRef, useState } from 'react'
import { Badge, StatusBadge, type StatusKind } from '@/components/ui/badge'
import { Button } from '@/components/ui/button'
import { ConfirmDialog } from '@/components/ui/dialog'
import { EmptyState } from '@/components/ui/empty-state'
import { Input } from '@/components/ui/input'
import { ProgressBar } from '@/components/ui/progress-bar'
import { SegmentedControl } from '@/components/ui/segmented-control'
import { Select } from '@/components/ui/select'
import { type ServiceHubTab } from '@/lib/copy'
import { useI18n } from '@/lib/i18n'
import { ipc, normalizeParseTier, OVIS_OCR3_PROVIDER_ID, type BookRecord, type JobSnapshot } from '@/lib/ipc'
import { cn } from '@/lib/utils'

type FormatFilter = 'all' | 'pdf' | 'epub' | 'image' | 'flash'
type SortOrder = 'updated' | 'title'
export type ActiveOcrEngine = 'mineru_local' | 'ovis_ocr3' | 'other'

const IMPORTABLE_EXT = /\.(pdf|epub|png|jpe?g|webp)$/i

interface LibraryViewProps {
  books: BookRecord[]; activeBookId: string | null; desktopConnected: boolean
  activeOcrEngine?: ActiveOcrEngine; mineruReachable?: boolean | null
  ovisOcr3Installed?: boolean | null; setupNeeded?: boolean
  onImport: () => void; onOpenSetup?: () => void; onImportPath?: (filePath: string) => void
  onOpenBook: (book: BookRecord) => void; onDeleteBook: (bookId: string) => void
  onOpenSettings: (tab?: ServiceHubTab, providerId?: string) => void; onDragDropNotice?: (msg: string) => void
}

export function LibraryView({
  books, activeBookId, desktopConnected, activeOcrEngine = 'ovis_ocr3',
  mineruReachable = null, ovisOcr3Installed = null, setupNeeded = false,
  onImport, onImportPath, onOpenBook, onDeleteBook, onOpenSettings, onOpenSetup, onDragDropNotice,
}: LibraryViewProps) {
  const { locale, t } = useI18n()
  const lib = t.library
  const formatFilterOptions: ReadonlyArray<{ value: FormatFilter; label: string }> = [
    { value: 'all', label: lib.filters.all }, { value: 'pdf', label: lib.filters.pdf }, { value: 'epub', label: lib.filters.epub },
    { value: 'image', label: lib.filters.image }, { value: 'flash', label: lib.filters.flash },
  ]
  const [query, setQuery] = useState('')
  const [formatFilter, setFormatFilter] = useState<FormatFilter>('all')
  const [sortOrder, setSortOrder] = useState<SortOrder>('updated')
  const [draggingOver, setDraggingOver] = useState(false)
  const [pendingDeleteBook, setPendingDeleteBook] = useState<BookRecord | null>(null)
  const [jobs, setJobs] = useState<JobSnapshot[]>([])
  const onImportPathRef = useRef(onImportPath); onImportPathRef.current = onImportPath
  const onDragDropNoticeRef = useRef(onDragDropNotice); onDragDropNoticeRef.current = onDragDropNotice
  const hasImportPath = Boolean(onImportPath)

  useEffect(() => {
    if (!desktopConnected) return
    let cancelled = false
    let timer: ReturnType<typeof setTimeout> | null = null
    const poll = async () => {
      try {
        const active = (await ipc.listParseJobs()).filter((j) => j.status === 'queued' || j.status === 'running')
        if (cancelled) return
        setJobs(active)
        timer = setTimeout(() => void poll(), active.length ? 2000 : 8000)
      } catch { if (!cancelled) timer = setTimeout(() => void poll(), 8000) }
    }
    void poll()
    return () => { cancelled = true; if (timer) clearTimeout(timer) }
  }, [desktopConnected, books.length])

  useEffect(() => {
    if (!desktopConnected || !hasImportPath) return
    let unlisten: (() => void) | null = null
    let cancelled = false
    import('@tauri-apps/api/webviewWindow')
      .then(({ getCurrentWebviewWindow }) =>
        getCurrentWebviewWindow().onDragDropEvent((event) => {
          if (cancelled) return
          const t = event.payload.type
          if (t === 'over' || t === 'enter') setDraggingOver(true)
          else if (t === 'leave') setDraggingOver(false)
          else if (t === 'drop') {
            setDraggingOver(false)
            for (const p of event.payload.paths) {
              if (IMPORTABLE_EXT.test(p)) onImportPathRef.current?.(p)
              else onDragDropNoticeRef.current?.(lib.dragDropInvalid)
            }
          }
        }),
      )
      .then((fn) => { if (cancelled) fn(); else unlisten = fn })
      .catch(() => {})
    return () => { cancelled = true; unlisten?.() }
  }, [desktopConnected, hasImportPath])

  const filtered = useMemo(() => {
    const q = query.trim().toLowerCase()
    const list = books.filter((b) => {
      const fmt = b.file_format.toLowerCase()
      const tier = normalizeParseTier(b.parse_tier)
      if (formatFilter === 'pdf' && fmt !== 'pdf') return false
      if (formatFilter === 'epub' && fmt !== 'epub') return false
      if (formatFilter === 'image' && !['png', 'jpg', 'jpeg', 'webp'].includes(fmt)) return false
      if (formatFilter === 'flash' && (tier !== 'flash' || fmt === 'epub')) return false
      return !q || b.title.toLowerCase().includes(q) || fmt.includes(q) || tier.includes(q)
    })
    return list.sort((a, b) => sortOrder === 'title' ? a.title.localeCompare(b.title, locale) : b.updated_at - a.updated_at)
  }, [books, query, formatFilter, sortOrder, locale])

  const handleCancelJob = async (jobId: string) => {
    if (!desktopConnected) return
    try { await ipc.cancelParseJob(jobId); setJobs((prev) => prev.filter((j) => j.id !== jobId)) } catch { /* ignore */ }
  }

  const emptyMeta = t.emptyStates.library
  const ocrAction: { state: StatusKind; label: string; open: () => void } | null = activeOcrEngine === 'ovis_ocr3' && ovisOcr3Installed === false
    ? { state: 'missing', label: lib.missingOcrModel, open: () => onOpenSettings('providers', OVIS_OCR3_PROVIDER_ID) }
    : activeOcrEngine === 'mineru_local' && setupNeeded && onOpenSetup
      ? { state: 'unconfigured', label: lib.setupMineru, open: onOpenSetup }
      : activeOcrEngine === 'mineru_local' && mineruReachable === false
        ? { state: 'warning', label: lib.mineruUnreachable, open: () => onOpenSettings('providers', 'mineru_local') }
        : null

  return (
    <section
      className={cn('mx-auto flex w-full max-w-5xl flex-1 flex-col gap-3.5 rounded-xl pb-6 transition-colors', draggingOver && 'ring-2 ring-accent-blue ring-offset-4 ring-offset-canvas')}
      onDragOver={(e) => { e.preventDefault(); setDraggingOver(true) }}
      onDragLeave={(e) => { if (e.currentTarget === e.target) setDraggingOver(false) }}
      onDrop={(e) => {
        e.preventDefault(); setDraggingOver(false)
        if (!desktopConnected) onDragDropNotice?.(lib.dragDropPreview)
      }}
    >
      <div className="flex flex-wrap items-center justify-between gap-3">
        <div className="space-y-1">
          <h1 className="text-lg font-semibold tracking-tight text-ink">{lib.heading}</h1>
          {books.length > 0 && <p className="text-xs text-ink-secondary tabular-nums">{lib.count(books.length)}</p>}
        </div>
        {books.length > 0 && <div className="flex flex-wrap items-center gap-2">
          <div className="relative">
            <Search className="pointer-events-none absolute left-2.5 top-1/2 h-3.5 w-3.5 -translate-y-1/2 text-ink-muted" aria-hidden="true" />
            <Input type="search" value={query} onChange={(e) => setQuery(e.target.value)} placeholder={lib.searchPlaceholder} aria-label={lib.searchAria}
              className="w-48 bg-surface pl-8" />
          </div>
          <Button variant="default" onClick={onImport}><FileUp className="h-3.5 w-3.5" aria-hidden="true" />{lib.importDoc}</Button>
        </div>}
      </div>

      {ocrAction && <div className="flex" data-testid="readiness-strip">
        <Button size="sm" variant="secondary" data-testid="ocr-readiness-pill" onClick={ocrAction.open}>
          <StatusBadge state={ocrAction.state} label={ocrAction.label} className="border-0 bg-transparent p-0 text-xs" />
        </Button>
      </div>}

      {jobs.length > 0 && (
        <div className="rounded-lg border border-accent-blue/30 bg-accent-blue-soft px-3.5 py-2.5 text-xs" data-testid="parse-jobs-banner">
          <div className="flex flex-wrap items-center justify-between gap-2">
            <StatusBadge state="working" label={lib.parseJobs(jobs.length)} role="status" />
            <div className="flex flex-wrap items-center gap-2">
              {jobs.slice(0, 3).map((job) => (
                <Badge key={job.id}>
                  <span className="max-w-[160px] truncate">{job.label}</span>
                  <Button type="button" size="icon" variant="ghost" aria-label={lib.cancelJobAria(job.label)} onClick={() => void handleCancelJob(job.id)} className="size-5">
                    <X className="h-3 w-3" aria-hidden="true" />
                  </Button>
                </Badge>
              ))}
            </div>
          </div>
        </div>
      )}

      {books.length > 0 && (
        <div className="flex flex-wrap items-center justify-between gap-2">
          <SegmentedControl ariaLabel={lib.filterAria} size="md" value={formatFilter} onValueChange={setFormatFilter}
            options={formatFilterOptions} testIdPrefix="library-filter" />
          <Select ariaLabel={lib.sortAria} size="sm" value={sortOrder} options={[{ value: 'updated', label: lib.sortUpdated }, { value: 'title', label: lib.sortTitle }]} onValueChange={setSortOrder} />
        </div>
      )}

      {filtered.length === 0 ? (
        <EmptyState
          className={cn('border-dashed', draggingOver ? 'border-accent-blue bg-accent-blue-soft' : 'border-hairline')}
          icon={<FileUp className="h-5 w-5" aria-hidden="true" />}
          heading={books.length === 0 ? lib.emptyHeading : lib.noMatchHeading}
          description={books.length === 0 ? emptyMeta.description : lib.noMatchDesc}
          actions={books.length === 0 ? <Button variant="default" onClick={onImport}>{emptyMeta.actionLabel}</Button> : undefined}
          footer={!desktopConnected ? t.common.previewModeNotice : undefined}
        />
      ) : (
        <div className="grid grid-cols-1 gap-2.5 md:grid-cols-2 lg:grid-cols-3">
          {filtered.map((book) => {
            const hasPages = book.page_count > 0
            const progress = hasPages ? Math.min(100, Math.round(((book.last_page_idx + 1) / book.page_count) * 100)) : 0
            const isEpub = book.file_format.toLowerCase() === 'epub'
            return (
              <article key={book.id} data-testid={`book-card-${book.id}`}
                className={cn('group flex flex-col justify-between rounded-lg border p-3.5 transition-colors',
                  book.id === activeBookId ? 'border-accent-blue-border bg-accent-blue-soft/35 ring-1 ring-accent-blue/30' : 'border-hairline bg-surface hover:border-ink-muted/70')}>
                <div className="flex items-start justify-between gap-2">
                  <h2 className="min-w-0 line-clamp-2 break-words text-sm font-medium text-ink">{book.title}</h2>
                  <Badge tone="neutral" className="shrink-0">{book.file_format.toUpperCase()}</Badge>
                </div>
                <div className="mt-2.5 space-y-1.5">
                  <div className="flex items-center justify-between text-[11px] text-ink-muted tabular-nums">
                    <span>{hasPages ? lib.progressLabel(book.last_page_idx + 1, book.page_count, isEpub) : '—'}</span>
                    <span>{hasPages ? `${progress}%` : '—'}</span>
                  </div>
                  {hasPages && <ProgressBar value={progress} size="sm" label={lib.progressAria(book.title)} />}
                  <div className="flex items-center justify-between gap-2 pt-1">
                    <Button size="sm" onClick={() => onOpenBook(book)} className="flex-1"><BookOpen className="h-3.5 w-3.5" aria-hidden="true" />{lib.openReader}</Button>
                    <Button size="sm" variant="ghost" aria-label={lib.removeAria(book.title)} onClick={() => setPendingDeleteBook(book)}><Trash2 className="h-3.5 w-3.5 text-ink-muted" aria-hidden="true" /></Button>
                  </div>
                </div>
              </article>
            )
          })}
        </div>
      )}

      <ConfirmDialog open={Boolean(pendingDeleteBook)} onOpenChange={(open) => { if (!open) setPendingDeleteBook(null) }}
        title={lib.removeTitle}
        description={pendingDeleteBook ? lib.removeDesc(pendingDeleteBook.title) : ''}
        confirmLabel={lib.removeConfirm} cancelLabel={t.common.keep}
        onConfirm={() => { if (pendingDeleteBook) onDeleteBook(pendingDeleteBook.id) }} />
    </section>
  )
}

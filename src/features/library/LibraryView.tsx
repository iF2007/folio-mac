import { BookOpen, FileUp, Loader2, Search, Trash2, X } from 'lucide-react'
import { useEffect, useMemo, useRef, useState } from 'react'
import { Badge } from '@/components/ui/badge'
import { Button } from '@/components/ui/button'
import { ConfirmDialog } from '@/components/ui/dialog'
import { EmptyState } from '@/components/ui/empty-state'
import { Select } from '@/components/ui/select'
import { PREVIEW_MODE_NOTICE, SECTION_EMPTY_STATES, type ServiceHubTab } from '@/lib/copy'
import { ipc, normalizeParseTier, OVIS_OCR3_PROVIDER_ID, type BookRecord, type JobSnapshot } from '@/lib/ipc'
import { cn } from '@/lib/utils'

type FormatFilter = 'all' | 'pdf' | 'epub' | 'image' | 'flash'
type SortOrder = 'updated' | 'title'
export type ActiveOcrEngine = 'mineru_local' | 'ovis_ocr3' | 'other'

const FORMAT_FILTER_OPTIONS: ReadonlyArray<{ id: FormatFilter; label: string }> = [
  { id: 'all', label: '全部' }, { id: 'pdf', label: 'PDF' }, { id: 'epub', label: 'EPUB' },
  { id: 'image', label: '图片' }, { id: 'flash', label: '预览档' },
]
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
              else onDragDropNoticeRef.current?.('仅支持导入 PDF、EPUB、PNG、JPG 或 WEBP。')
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
    return list.sort((a, b) => sortOrder === 'title' ? a.title.localeCompare(b.title, 'zh-CN') : b.updated_at - a.updated_at)
  }, [books, query, formatFilter, sortOrder])

  const handleCancelJob = async (jobId: string) => {
    if (!desktopConnected) return
    try { await ipc.cancelParseJob(jobId); setJobs((prev) => prev.filter((j) => j.id !== jobId)) } catch { /* ignore */ }
  }

  const emptyMeta = SECTION_EMPTY_STATES.library
  const ocrAction = activeOcrEngine === 'ovis_ocr3' && ovisOcr3Installed === false
    ? { label: '缺少 OCR 模型', open: () => onOpenSettings('providers', OVIS_OCR3_PROVIDER_ID) }
    : activeOcrEngine === 'mineru_local' && setupNeeded && onOpenSetup
      ? { label: '配置 MinerU', open: onOpenSetup }
      : activeOcrEngine === 'mineru_local' && mineruReachable === false
        ? { label: 'MinerU 未运行，去配置', open: () => onOpenSettings('providers', 'mineru_local') }
        : null

  return (
    <section
      className={cn('mx-auto flex w-full max-w-5xl flex-1 flex-col gap-3.5 rounded-xl pb-6 transition-colors', draggingOver && 'ring-2 ring-accent-blue ring-offset-4 ring-offset-canvas')}
      onDragOver={(e) => { e.preventDefault(); setDraggingOver(true) }}
      onDragLeave={(e) => { if (e.currentTarget === e.target) setDraggingOver(false) }}
      onDrop={(e) => {
        e.preventDefault(); setDraggingOver(false)
        if (!desktopConnected) onDragDropNotice?.('请在桌面版导入文档。')
      }}
    >
      <div className="flex flex-wrap items-center justify-between gap-3">
        <div className="space-y-1">
          <h1 className="text-lg font-semibold tracking-tight text-ink">资源库</h1>
          {books.length > 0 && <p className="text-xs text-ink-secondary tabular-nums">共 {books.length} 项</p>}
        </div>
        {books.length > 0 && <div className="flex flex-wrap items-center gap-2">
          <div className="relative">
            <Search className="pointer-events-none absolute left-2.5 top-1/2 h-3.5 w-3.5 -translate-y-1/2 text-ink-muted" aria-hidden="true" />
            <input type="search" value={query} onChange={(e) => setQuery(e.target.value)} placeholder="搜索名称或格式" aria-label="搜索资源库"
              className="h-8 w-48 rounded-md border border-hairline bg-surface pl-8 pr-2.5 text-xs text-ink placeholder:text-ink-muted focus:border-accent-blue focus:outline-none" />
          </div>
          <Button variant="default" onClick={onImport}><FileUp className="h-3.5 w-3.5" aria-hidden="true" />导入文档</Button>
        </div>}
      </div>

      {ocrAction && <div className="flex" data-testid="readiness-strip">
        <Button size="sm" variant="secondary" data-testid="ocr-readiness-pill" onClick={ocrAction.open}>{ocrAction.label}</Button>
      </div>}

      {jobs.length > 0 && (
        <div className="rounded-lg border border-accent-blue/30 bg-accent-blue-soft px-3.5 py-2.5 text-xs" data-testid="parse-jobs-banner">
          <div className="flex flex-wrap items-center justify-between gap-2">
            <div className="flex items-center gap-2 font-medium text-accent-blue">
              <Loader2 className="h-3.5 w-3.5 animate-spin" aria-hidden="true" /><span>解析任务（{jobs.length} 项）</span>
            </div>
            <div className="flex flex-wrap items-center gap-2">
              {jobs.slice(0, 3).map((job) => (
                <span key={job.id} className="inline-flex items-center gap-1.5 rounded bg-surface-elevated px-2 py-0.5 text-[11px] text-ink">
                  <span className="max-w-[160px] truncate">{job.label}</span>
                  <button type="button" aria-label={`取消任务 ${job.label}`} onClick={() => void handleCancelJob(job.id)} className="text-ink-muted hover:text-ink cursor-pointer">
                    <X className="h-3 w-3" aria-hidden="true" />
                  </button>
                </span>
              ))}
            </div>
          </div>
        </div>
      )}

      {books.length > 0 && (
        <div className="flex flex-wrap items-center justify-between gap-2">
          <div className="flex flex-wrap items-center gap-1" role="group" aria-label="文档筛选">
            {FORMAT_FILTER_OPTIONS.map((chip) => {
              const active = formatFilter === chip.id
              return (
                <button key={chip.id} type="button" aria-pressed={active} data-testid={`library-filter-${chip.id}`} onClick={() => setFormatFilter(chip.id)}
                  className={cn('inline-flex h-7 items-center rounded-md border px-2.5 text-xs transition-colors focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-accent-blue cursor-pointer',
                    active ? 'border-accent-blue-border bg-accent-blue-soft font-semibold text-accent-blue shadow-xs' : 'border-transparent text-ink-secondary hover:bg-surface-elevated hover:text-ink')}>
                  {chip.label}
                </button>
              )
            })}
          </div>
          <Select ariaLabel="文档排序" size="sm" value={sortOrder} options={[{ value: 'updated', label: '最近更新' }, { value: 'title', label: '按名称' }]} onValueChange={setSortOrder} />
        </div>
      )}

      {filtered.length === 0 ? (
        <EmptyState
          className={cn('border-dashed', draggingOver ? 'border-accent-blue bg-accent-blue-soft' : 'border-hairline')}
          icon={<FileUp className="h-5 w-5" aria-hidden="true" />}
          heading={books.length === 0 ? '尚未导入文档' : '无匹配文档'}
          description={books.length === 0 ? emptyMeta.description : '清除搜索或更换筛选。'}
          actions={books.length === 0 ? <Button variant="default" onClick={onImport}>{emptyMeta.actionLabel}</Button> : undefined}
          footer={!desktopConnected ? PREVIEW_MODE_NOTICE : undefined}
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
                    <span>{hasPages ? `第 ${book.last_page_idx + 1} / ${book.page_count} ${isEpub ? '章' : '页'}` : '—'}</span>
                    <span>{hasPages ? `${progress}%` : '—'}</span>
                  </div>
                  <div className="h-1 w-full overflow-hidden rounded-full bg-surface-elevated"><div className="h-full bg-accent-blue transition-all" style={{ width: `${progress}%` }} /></div>
                  <div className="flex items-center justify-between gap-2 pt-1">
                    <Button size="sm" onClick={() => onOpenBook(book)} className="flex-1"><BookOpen className="h-3.5 w-3.5" aria-hidden="true" />打开阅读</Button>
                    <Button size="sm" variant="ghost" aria-label={`移除 ${book.title}`} onClick={() => setPendingDeleteBook(book)}><Trash2 className="h-3.5 w-3.5 text-ink-muted" aria-hidden="true" /></Button>
                  </div>
                </div>
              </article>
            )
          })}
        </div>
      )}

      <ConfirmDialog open={Boolean(pendingDeleteBook)} onOpenChange={(open) => { if (!open) setPendingDeleteBook(null) }}
        title="确认移除文档？"
        description={pendingDeleteBook ? `移除《${pendingDeleteBook.title}》，并删除保存在 Folio 中的文档副本及其摘录。` : ''}
        confirmLabel="移除文档" cancelLabel="保留"
        onConfirm={() => { if (pendingDeleteBook) onDeleteBook(pendingDeleteBook.id) }} />
    </section>
  )
}

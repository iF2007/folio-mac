import { ArrowUpRight, Download, Trash2 } from 'lucide-react'
import { useMemo, useState } from 'react'
import { Badge } from '@/components/ui/badge'
import { Button } from '@/components/ui/button'
import type { BookRecord, ExcerptRecord } from '@/lib/ipc'

interface ExcerptsViewProps {
  excerpts: ExcerptRecord[]
  books: BookRecord[]
  onJumpToExcerpt: (exc: ExcerptRecord) => void
  onDeleteExcerpt: (excerptId: string) => void
  onExportMarkdown: () => void
  onOpenReader: () => void
}

export function ExcerptsView({
  excerpts,
  books,
  onJumpToExcerpt,
  onDeleteExcerpt,
  onExportMarkdown,
  onOpenReader,
}: ExcerptsViewProps) {
  const [bookFilter, setBookFilter] = useState<string>('all')

  const bookTitles = useMemo(() => {
    const map = new Map<string, string>()
    for (const b of books) map.set(b.id, b.title)
    return map
  }, [books])

  const filtered = useMemo(() => {
    if (bookFilter === 'all') return excerpts
    return excerpts.filter((e) => e.book_id === bookFilter)
  }, [excerpts, bookFilter])

  return (
    <section className="mx-auto flex w-full max-w-4xl flex-1 flex-col gap-5">
      <div className="flex flex-wrap items-center justify-between gap-3">
        <div className="space-y-1">
          <h1 className="text-lg font-semibold tracking-tight text-ink">摘录</h1>
          <p className="text-xs text-ink-secondary tabular-nums">
            共 {excerpts.length} 条 · 每条绑定页码与归一化坐标，导出为 Markdown。
          </p>
        </div>

        <div className="flex items-center gap-2">
          <select
            aria-label="按文档筛选摘录"
            value={bookFilter}
            onChange={(e) => setBookFilter(e.target.value)}
            className="h-8 rounded-md border border-hairline bg-surface px-2.5 text-xs text-ink"
          >
            <option value="all">全部文档</option>
            {books.map((b) => (
              <option key={b.id} value={b.id}>
                {b.title}
              </option>
            ))}
          </select>
          <Button variant="secondary" onClick={onExportMarkdown} disabled={filtered.length === 0}>
            <Download className="h-3.5 w-3.5" aria-hidden="true" />
            导出 Markdown
          </Button>
        </div>
      </div>

      {filtered.length === 0 ? (
        <div className="rounded-lg border border-hairline bg-surface p-8 text-center">
          <p className="text-sm font-medium text-ink">尚无摘录记录</p>
          <p className="mt-1.5 text-xs text-ink-secondary">
            在阅读视图中划词并点击「摘录」，内容将保存至此并绑定原文坐标。
          </p>
          <Button className="mt-4" variant="secondary" onClick={onOpenReader}>
            前往阅读
          </Button>
        </div>
      ) : (
        <div className="space-y-3">
          {filtered.map((exc) => (
            <article
              key={exc.id}
              data-testid={`excerpt-item-${exc.id}`}
              className="rounded-lg border border-hairline bg-surface p-4"
            >
              <div className="flex items-center justify-between gap-2 pb-2">
                <div className="flex items-center gap-2">
                  <Badge tone="amber">第 {exc.page_idx + 1} 页</Badge>
                  <span className="text-xs font-medium text-ink-secondary">
                    {bookTitles.get(exc.book_id) ?? exc.book_id}
                  </span>
                </div>
                <div className="flex items-center gap-1">
                  <Button size="sm" variant="ghost" onClick={() => onJumpToExcerpt(exc)}>
                    <ArrowUpRight className="h-3.5 w-3.5" aria-hidden="true" />
                    定位原文
                  </Button>
                  <Button
                    size="sm"
                    variant="ghost"
                    aria-label="删除摘录"
                    onClick={() => onDeleteExcerpt(exc.id)}
                  >
                    <Trash2 className="h-3.5 w-3.5 text-ink-muted" aria-hidden="true" />
                  </Button>
                </div>
              </div>
              <blockquote className="border-l-2 border-amber-highlight pl-3 text-sm leading-relaxed text-ink">
                {exc.quote_text}
              </blockquote>
              {exc.note_text.trim() && (
                <p className="mt-2 text-xs text-ink-secondary">{exc.note_text}</p>
              )}
            </article>
          ))}
        </div>
      )}
    </section>
  )
}

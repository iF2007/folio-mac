import { BookOpen, FileUp, Search, Trash2 } from 'lucide-react'
import { useMemo, useState } from 'react'
import { Badge } from '@/components/ui/badge'
import { Button } from '@/components/ui/button'
import type { BookRecord } from '@/lib/ipc'

interface LibraryViewProps {
  books: BookRecord[]
  activeBookId: string | null
  desktopConnected: boolean
  onImport: () => void
  onOpenBook: (book: BookRecord) => void
  onDeleteBook: (bookId: string) => void
  onOpenSettings: () => void
}

const TIER_LABELS: Record<string, string> = {
  flash: 'flash 预览·待精排',
  basic: 'basic',
  standard: 'standard',
  advanced: 'advanced',
}

export function LibraryView({
  books,
  activeBookId,
  desktopConnected,
  onImport,
  onOpenBook,
  onDeleteBook,
  onOpenSettings,
}: LibraryViewProps) {
  const [query, setQuery] = useState('')

  const filtered = useMemo(() => {
    const q = query.trim().toLowerCase()
    if (!q) return books
    return books.filter(
      (b) =>
        b.title.toLowerCase().includes(q) ||
        b.file_format.toLowerCase().includes(q) ||
        b.parse_tier.toLowerCase().includes(q),
    )
  }, [books, query])

  return (
    <section className="mx-auto flex w-full max-w-5xl flex-1 flex-col gap-5">
      <div className="flex flex-wrap items-center justify-between gap-3">
        <div className="space-y-1">
          <h1 className="text-lg font-semibold tracking-tight text-ink">书库</h1>
          <p className="text-xs text-ink-secondary tabular-nums">
            共 {books.length} 本 · 支持 PDF / EPUB，导入后先用 flash 建索引，再优先精排当前页。
          </p>
        </div>

        <div className="flex items-center gap-2">
          <div className="relative">
            <Search
              className="pointer-events-none absolute left-2.5 top-1/2 h-3.5 w-3.5 -translate-y-1/2 text-ink-muted"
              aria-hidden="true"
            />
            <input
              type="search"
              value={query}
              onChange={(e) => setQuery(e.target.value)}
              placeholder="搜索书名或格式"
              aria-label="搜索书库"
              className="h-8 w-52 rounded-md border border-hairline bg-surface pl-8 pr-2.5 text-xs text-ink placeholder:text-ink-muted focus:border-accent-blue focus:outline-none"
            />
          </div>
          <Button onClick={onImport}>
            <FileUp className="h-3.5 w-3.5" aria-hidden="true" />
            导入文档
          </Button>
        </div>
      </div>

      {filtered.length === 0 ? (
        <div className="rounded-lg border border-hairline bg-surface p-8 text-center">
          <p className="text-sm font-medium text-ink">
            {books.length === 0 ? '尚未导入文档' : '无匹配文档'}
          </p>
          <p className="mt-1.5 text-xs text-ink-secondary">
            {books.length === 0
              ? '点击「导入文档」添加 PDF 或 EPUB；解析引擎可在「设置 → 服务与模型」切换。'
              : `未找到包含「${query}」的条目。`}
          </p>
          <div className="mt-4 flex items-center justify-center gap-2">
            <Button onClick={onImport}>导入文档</Button>
            <Button variant="secondary" onClick={onOpenSettings}>
              打开设置
            </Button>
          </div>
          {!desktopConnected && (
            <p className="mt-4 text-[11px] text-ink-muted">
              当前在浏览器预览模式运行，书库示例数据仅保存在内存。
            </p>
          )}
        </div>
      ) : (
        <div className="grid grid-cols-1 gap-3 md:grid-cols-2 lg:grid-cols-3">
          {filtered.map((book) => {
            const isActive = book.id === activeBookId
            const progress =
              book.page_count > 0
                ? Math.min(100, Math.round(((book.last_page_idx + 1) / book.page_count) * 100))
                : 0
            return (
              <article
                key={book.id}
                data-testid={`book-card-${book.id}`}
                className={`group flex flex-col justify-between rounded-lg border p-4 transition-colors ${
                  isActive
                    ? 'border-accent-blue bg-surface-elevated'
                    : 'border-hairline bg-surface hover:border-ink-muted/60'
                }`}
              >
                <div className="space-y-2.5">
                  <div className="flex items-start justify-between gap-2">
                    <h2 className="line-clamp-2 text-sm font-medium text-ink">{book.title}</h2>
                    <Badge tone="neutral">{book.file_format.toUpperCase()}</Badge>
                  </div>
                  <div className="flex flex-wrap items-center gap-1.5">
                    <Badge tone={book.parse_tier === 'flash' ? 'amber' : 'neutral'}>
                      {TIER_LABELS[book.parse_tier] ?? book.parse_tier}
                    </Badge>
                    <Badge tone="neutral">{book.parse_mode}</Badge>
                    {book.engine_id && <Badge tone="neutral">{book.engine_id}</Badge>}
                  </div>
                </div>

                <div className="mt-4 space-y-2">
                  <div className="flex items-center justify-between text-[11px] text-ink-muted tabular-nums">
                    <span>
                      第 {book.last_page_idx + 1} / {Math.max(1, book.page_count)} 页
                    </span>
                    <span>{progress}%</span>
                  </div>
                  <div className="h-1 w-full overflow-hidden rounded-full bg-surface-elevated">
                    <div
                      className="h-full bg-accent-blue transition-all"
                      style={{ width: `${progress}%` }}
                    />
                  </div>
                  <div className="flex items-center justify-between gap-2 pt-1">
                    <Button size="sm" onClick={() => onOpenBook(book)} className="flex-1">
                      <BookOpen className="h-3.5 w-3.5" aria-hidden="true" />
                      打开阅读
                    </Button>
                    <Button
                      size="sm"
                      variant="ghost"
                      aria-label={`移除 ${book.title}`}
                      onClick={() => onDeleteBook(book.id)}
                    >
                      <Trash2 className="h-3.5 w-3.5 text-ink-muted" aria-hidden="true" />
                    </Button>
                  </div>
                </div>
              </article>
            )
          })}
        </div>
      )}
    </section>
  )
}

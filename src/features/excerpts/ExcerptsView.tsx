import { ArrowUpRight, Copy, Download, Highlighter, Pencil, Search, Trash2 } from 'lucide-react'
import { useMemo, useState } from 'react'
import { toast } from 'sonner'
import { Badge } from '@/components/ui/badge'
import { Button } from '@/components/ui/button'
import { ConfirmDialog } from '@/components/ui/dialog'
import { EmptyState } from '@/components/ui/empty-state'
import { Select } from '@/components/ui/select'
import { Tooltip } from '@/components/ui/tooltip'
import { copyTextToClipboard } from '@/lib/blockCopy'
import { SECTION_EMPTY_STATES } from '@/lib/copy'
import type { BookRecord, ExcerptRecord } from '@/lib/ipc'

interface ExcerptsViewProps {
  excerpts: ExcerptRecord[]
  books: BookRecord[]
  onJumpToExcerpt: (exc: ExcerptRecord) => void
  onSaveNote?: (excerpt: ExcerptRecord, noteText: string) => void | Promise<void>
  onDeleteExcerpt: (excerptId: string) => void
  onExportMarkdown: (bookId: string | null) => void
  onOpenReader: () => void
}

export function ExcerptsView({
  excerpts,
  books,
  onJumpToExcerpt,
  onSaveNote,
  onDeleteExcerpt,
  onExportMarkdown,
  onOpenReader,
}: ExcerptsViewProps) {
  const [bookFilter, setBookFilter] = useState<string>('all')
  const [query, setQuery] = useState('')
  const [editingId, setEditingId] = useState<string | null>(null)
  const [noteDraft, setNoteDraft] = useState('')
  const [pendingDelete, setPendingDelete] = useState<ExcerptRecord | null>(null)

  const bookTitles = useMemo(() => {
    const map = new Map<string, string>()
    for (const b of books) map.set(b.id, b.title)
    return map
  }, [books])

  const targetBookId = bookFilter === 'all' ? null : bookFilter
  const bookScopedCount = useMemo(
    () => (targetBookId ? excerpts.filter((e) => e.book_id === targetBookId).length : excerpts.length),
    [excerpts, targetBookId],
  )
  const selectedBookTitle = targetBookId ? bookTitles.get(targetBookId) ?? targetBookId : null
  const exportLabel = targetBookId ? '导出当前文档 Markdown' : '导出全部 Markdown'
  const exportTooltip = selectedBookTitle
    ? `导出《${selectedBookTitle}》的 ${bookScopedCount} 条摘录`
    : `导出全部文档的 ${bookScopedCount} 条摘录`

  const filtered = useMemo(() => {
    const q = query.trim().toLowerCase()
    return excerpts.filter((e) => {
      if (bookFilter !== 'all' && e.book_id !== bookFilter) return false
      if (!q) return true
      return (
        e.quote_text.toLowerCase().includes(q) ||
        e.note_text.toLowerCase().includes(q) ||
        (bookTitles.get(e.book_id) ?? '').toLowerCase().includes(q)
      )
    })
  }, [excerpts, bookFilter, query, bookTitles])

  async function handleCopyQuote(text: string) {
    const ok = await copyTextToClipboard(text)
    if (ok) {
      toast.success('已复制摘录')
    } else {
      toast.error('无法访问剪贴板')
    }
  }

  const emptyMeta = SECTION_EMPTY_STATES.excerpts

  return (
    <section className="mx-auto flex w-full max-w-4xl flex-1 flex-col gap-5">
      <div className="flex flex-wrap items-center justify-between gap-3">
        <div className="space-y-1">
          <h1 className="text-lg font-semibold tracking-tight text-ink">摘录</h1>
          <p className="text-xs text-ink-secondary tabular-nums">
            共 {excerpts.length} 条 · 每条绑定页码与归一化坐标，导出为 Markdown。
          </p>
        </div>

        <div className="flex flex-wrap items-center gap-2">
          <div className="relative">
            <Search
              className="pointer-events-none absolute left-2.5 top-1/2 h-3.5 w-3.5 -translate-y-1/2 text-ink-muted"
              aria-hidden="true"
            />
            <input
              type="search"
              value={query}
              onChange={(e) => setQuery(e.target.value)}
              placeholder="搜索摘录或备注"
              aria-label="搜索摘录"
              className="h-8 w-44 rounded-md border border-hairline bg-surface pl-8 pr-2.5 text-xs text-ink placeholder:text-ink-muted focus:border-accent-blue focus:outline-none"
            />
          </div>

          <Select
            ariaLabel="按文档筛选摘录"
            className="max-w-[200px]"
            value={bookFilter}
            options={[
              { value: 'all', label: '全部文档' },
              ...books.map((b) => ({ value: b.id, label: b.title })),
            ]}
            onValueChange={setBookFilter}
          />

          <Tooltip content={exportTooltip} side="bottom">
            <Button
              variant="secondary"
              data-testid="export-excerpts-btn"
              onClick={() => onExportMarkdown(targetBookId)}
              disabled={bookScopedCount === 0}
            >
              <Download className="h-3.5 w-3.5" aria-hidden="true" />
              {exportLabel}
            </Button>
          </Tooltip>
        </div>
      </div>

      {filtered.length === 0 ? (
        <EmptyState
          icon={<Highlighter className="h-5 w-5" aria-hidden="true" />}
          heading={excerpts.length === 0 ? '尚无摘录记录' : '无匹配摘录'}
          description={
            excerpts.length === 0
              ? emptyMeta.description
              : query.trim()
                ? `未找到包含「${query.trim()}」的摘录或备注。`
                : '当前所选文档暂无摘录记录。'
          }
          details={excerpts.length === 0 ? emptyMeta.details : undefined}
          actions={
            <Button variant="secondary" onClick={onOpenReader}>
              {emptyMeta.actionLabel}
            </Button>
          }
        />
      ) : (
        <div className="space-y-3">
          {filtered.map((exc) => {
            const isEditing = editingId === exc.id
            return (
              <article
                key={exc.id}
                data-testid={`excerpt-item-${exc.id}`}
                className="rounded-lg border border-hairline bg-surface p-4"
              >
                <div className="flex flex-wrap items-center justify-between gap-2 pb-2">
                  <div className="flex items-center gap-2 min-w-0">
                    <Badge tone="amber">第 {exc.page_idx + 1} 页</Badge>
                    <span className="truncate text-xs font-medium text-ink-secondary">
                      {bookTitles.get(exc.book_id) ?? exc.book_id}
                    </span>
                  </div>
                  <div className="flex items-center gap-1">
                    <Button size="sm" variant="ghost" onClick={() => onJumpToExcerpt(exc)}>
                      <ArrowUpRight className="h-3.5 w-3.5" aria-hidden="true" />
                      定位原文
                    </Button>
                    <Tooltip content="复制摘录" side="top">
                      <Button
                        size="sm"
                        variant="ghost"
                        aria-label="复制摘录"
                        onClick={() => void handleCopyQuote(exc.quote_text)}
                      >
                        <Copy className="h-3.5 w-3.5 text-ink-muted" aria-hidden="true" />
                      </Button>
                    </Tooltip>
                    {onSaveNote && (
                      <Tooltip content="编辑备注" side="top">
                        <Button
                          size="sm"
                          variant="ghost"
                          aria-label="编辑备注"
                          onClick={() => {
                            setEditingId(exc.id)
                            setNoteDraft(exc.note_text)
                          }}
                        >
                          <Pencil className="h-3.5 w-3.5 text-ink-muted" aria-hidden="true" />
                        </Button>
                      </Tooltip>
                    )}
                    <Tooltip content="删除摘录" side="top">
                      <Button
                        size="sm"
                        variant="ghost"
                        aria-label="删除摘录"
                        onClick={() => setPendingDelete(exc)}
                      >
                        <Trash2 className="h-3.5 w-3.5 text-ink-muted" aria-hidden="true" />
                      </Button>
                    </Tooltip>
                  </div>
                </div>

                <blockquote className="break-words border-l-2 border-amber-highlight pl-3 text-sm leading-relaxed text-ink">
                  {exc.quote_text}
                </blockquote>

                {isEditing ? (
                  <div className="mt-3 space-y-2">
                    <textarea
                      rows={2}
                      autoFocus
                      value={noteDraft}
                      onChange={(e) => setNoteDraft(e.target.value)}
                      placeholder="填写阅读备注…"
                      aria-label="摘录备注输入"
                      className="w-full rounded-md border border-hairline bg-canvas p-2 text-xs text-ink placeholder:text-ink-muted focus:border-accent-blue focus:outline-none"
                    />
                    <div className="flex justify-end gap-1.5">
                      <Button
                        size="sm"
                        variant="ghost"
                        onClick={() => setEditingId(null)}
                      >
                        取消
                      </Button>
                      <Button
                        size="sm"
                        variant="default"
                        onClick={() => {
                          void onSaveNote?.(exc, noteDraft.trim())
                          setEditingId(null)
                        }}
                      >
                        保存备注
                      </Button>
                    </div>
                  </div>
                ) : (
                  exc.note_text.trim() && (
                    <p className="mt-2 break-words text-xs text-ink-secondary whitespace-pre-wrap">
                      {exc.note_text}
                    </p>
                  )
                )}
              </article>
            )
          })}
        </div>
      )}

      <ConfirmDialog
        open={Boolean(pendingDelete)}
        onOpenChange={(open) => {
          if (!open) setPendingDelete(null)
        }}
        title="确认删除摘录？"
        description={
          pendingDelete
            ? `将永久删除第 ${pendingDelete.page_idx + 1} 页的这条摘录及备注。`
            : ''
        }
        confirmLabel="删除摘录"
        cancelLabel="保留"
        onConfirm={() => {
          if (pendingDelete) onDeleteExcerpt(pendingDelete.id)
        }}
      />
    </section>
  )
}

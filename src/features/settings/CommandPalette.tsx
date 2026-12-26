import { Command } from 'cmdk'
import {
  BookOpen,
  FileUp,
  Highlighter,
  Languages,
  Library,
  Lock,
  MessageSquareText,
  Moon,
  PictureInPicture2,
  Settings,
} from 'lucide-react'
import type { BookRecord } from '@/lib/ipc'

interface CommandPaletteProps {
  open: boolean
  books: BookRecord[]
  offlineLock: boolean
  onOpenChange: (open: boolean) => void
  onNavigate: (nav: 'library' | 'reader' | 'excerpts' | 'settings') => void
  onImport: () => void
  onOpenBook: (book: BookRecord) => void
  onToggleOfflineLock: () => void
  onToggleSplitPip: () => void
  onToggleBilingual: () => void
  onToggleCompanion: () => void
  onCycleTheme: () => void
}

export function CommandPalette({
  open,
  books,
  offlineLock,
  onOpenChange,
  onNavigate,
  onImport,
  onOpenBook,
  onToggleOfflineLock,
  onToggleSplitPip,
  onToggleBilingual,
  onToggleCompanion,
  onCycleTheme,
}: CommandPaletteProps) {
  if (!open) return null

  const run = (fn: () => void) => {
    fn()
    onOpenChange(false)
  }

  return (
    <div
      className="fixed inset-0 z-50 flex items-start justify-center bg-black/55 pt-[16vh]"
      onClick={() => onOpenChange(false)}
      role="dialog"
      aria-modal="true"
      aria-label="命令面板"
      data-testid="command-palette"
    >
      <div
        className="w-full max-w-lg overflow-hidden rounded-xl border border-hairline bg-surface-elevated shadow-2xl"
        onClick={(e) => e.stopPropagation()}
      >
        <Command label="全局命令">
          <div className="border-b border-hairline px-3 py-2.5">
            <Command.Input
              autoFocus
              placeholder="输入命令或书名…"
              className="w-full bg-transparent text-sm text-ink placeholder:text-ink-muted focus:outline-none"
            />
          </div>
          <Command.List className="folio-scroll max-h-80 overflow-y-auto p-2 text-xs">
            <Command.Empty className="py-6 text-center text-ink-muted">
              无匹配命令。
            </Command.Empty>

            <Command.Group heading="导航" className="text-[10px] text-ink-muted px-2 py-1">
              <Command.Item
                onSelect={() => run(() => onNavigate('library'))}
                className="flex items-center gap-2 rounded-md px-2.5 py-2 text-xs text-ink aria-selected:bg-accent-blue-soft aria-selected:text-accent-blue cursor-pointer"
              >
                <Library className="h-3.5 w-3.5" aria-hidden="true" />
                打开书库
              </Command.Item>
              <Command.Item
                onSelect={() => run(() => onNavigate('reader'))}
                className="flex items-center gap-2 rounded-md px-2.5 py-2 text-xs text-ink aria-selected:bg-accent-blue-soft aria-selected:text-accent-blue cursor-pointer"
              >
                <BookOpen className="h-3.5 w-3.5" aria-hidden="true" />
                打开阅读
              </Command.Item>
              <Command.Item
                onSelect={() => run(() => onNavigate('excerpts'))}
                className="flex items-center gap-2 rounded-md px-2.5 py-2 text-xs text-ink aria-selected:bg-accent-blue-soft aria-selected:text-accent-blue cursor-pointer"
              >
                <Highlighter className="h-3.5 w-3.5" aria-hidden="true" />
                打开摘录
              </Command.Item>
              <Command.Item
                onSelect={() => run(() => onNavigate('settings'))}
                className="flex items-center gap-2 rounded-md px-2.5 py-2 text-xs text-ink aria-selected:bg-accent-blue-soft aria-selected:text-accent-blue cursor-pointer"
              >
                <Settings className="h-3.5 w-3.5" aria-hidden="true" />
                打开服务与模型设置
              </Command.Item>
            </Command.Group>

            <Command.Group heading="操作" className="mt-1 text-[10px] text-ink-muted px-2 py-1">
              <Command.Item
                onSelect={() => run(onImport)}
                className="flex items-center gap-2 rounded-md px-2.5 py-2 text-xs text-ink aria-selected:bg-accent-blue-soft aria-selected:text-accent-blue cursor-pointer"
              >
                <FileUp className="h-3.5 w-3.5" aria-hidden="true" />
                导入文档
                <span className="ml-auto text-[10px] text-ink-muted">Cmd+O</span>
              </Command.Item>
              <Command.Item
                onSelect={() => run(onToggleSplitPip)}
                className="flex items-center gap-2 rounded-md px-2.5 py-2 text-xs text-ink aria-selected:bg-accent-blue-soft aria-selected:text-accent-blue cursor-pointer"
              >
                <PictureInPicture2 className="h-3.5 w-3.5" aria-hidden="true" />
                切换分屏/画中画
                <span className="ml-auto text-[10px] text-ink-muted">Cmd+\</span>
              </Command.Item>
              <Command.Item
                onSelect={() => run(onToggleCompanion)}
                className="flex items-center gap-2 rounded-md px-2.5 py-2 text-xs text-ink aria-selected:bg-accent-blue-soft aria-selected:text-accent-blue cursor-pointer"
              >
                <MessageSquareText className="h-3.5 w-3.5" aria-hidden="true" />
                开关伴读面板
                <span className="ml-auto text-[10px] text-ink-muted">Cmd+L</span>
              </Command.Item>
              <Command.Item
                onSelect={() => run(onToggleBilingual)}
                className="flex items-center gap-2 rounded-md px-2.5 py-2 text-xs text-ink aria-selected:bg-accent-blue-soft aria-selected:text-accent-blue cursor-pointer"
              >
                <Languages className="h-3.5 w-3.5" aria-hidden="true" />
                切换交错双语
              </Command.Item>
              <Command.Item
                onSelect={() => run(onToggleOfflineLock)}
                className="flex items-center gap-2 rounded-md px-2.5 py-2 text-xs text-ink aria-selected:bg-accent-blue-soft aria-selected:text-accent-blue cursor-pointer"
              >
                <Lock className="h-3.5 w-3.5" aria-hidden="true" />
                {offlineLock ? '关闭严格离线锁' : '开启严格离线锁'}
              </Command.Item>
              <Command.Item
                onSelect={() => run(onCycleTheme)}
                className="flex items-center gap-2 rounded-md px-2.5 py-2 text-xs text-ink aria-selected:bg-accent-blue-soft aria-selected:text-accent-blue cursor-pointer"
              >
                <Moon className="h-3.5 w-3.5" aria-hidden="true" />
                切换深浅外观
              </Command.Item>
            </Command.Group>

            {books.length > 0 && (
              <Command.Group heading="书库" className="mt-1 text-[10px] text-ink-muted px-2 py-1">
                {books.slice(0, 8).map((book) => (
                  <Command.Item
                    key={book.id}
                    onSelect={() => run(() => onOpenBook(book))}
                    className="flex items-center justify-between gap-2 rounded-md px-2.5 py-2 text-xs text-ink aria-selected:bg-accent-blue-soft aria-selected:text-accent-blue cursor-pointer"
                  >
                    <span className="truncate">{book.title}</span>
                    <span className="shrink-0 text-[10px] text-ink-muted uppercase">
                      {book.file_format}
                    </span>
                  </Command.Item>
                ))}
              </Command.Group>
            )}
          </Command.List>
        </Command>
      </div>
    </div>
  )
}

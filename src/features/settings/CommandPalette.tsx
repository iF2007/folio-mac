import { Command } from 'cmdk'
import {
  BookOpen,
  Cpu,
  FileUp,
  Highlighter,
  Languages,
  Library,
  Lock,
  MessageSquareText,
  Monitor,
  Moon,
  PictureInPicture2,
  RefreshCw,
  Search,
  Settings,
  Sun,
  Type,
} from 'lucide-react'
import { Dialog, DialogContent, DialogTitle } from '@/components/ui/dialog'
import { PRESET_META, THEME_LABELS } from '@/lib/copy'
import type { BookRecord, PresetId } from '@/lib/ipc'
import type { ThemeMode } from '@/lib/theme'

export interface CommandPaletteProps {
  open: boolean
  books: BookRecord[]
  offlineLock: boolean
  activeBookFormat?: string | null
  onOpenChange: (open: boolean) => void
  onNavigate: (nav: 'library' | 'reader' | 'excerpts' | 'settings') => void
  onImport: () => void
  onOpenBook: (book: BookRecord) => void
  onToggleOfflineLock: () => void
  onToggleSplitPip: () => void
  onToggleBilingual: () => void
  onToggleCompanion: () => void
  onCycleTheme: () => void
  onSetTheme?: (theme: ThemeMode) => void
  onApplyPreset?: (preset: PresetId) => void
  onToggleFont?: () => void
  onReparseCurrentPage?: () => void
  onSearchDocument?: () => void
}

const ITEM_CLASS =
  'flex items-center gap-2 rounded-md px-2.5 py-2 text-xs text-ink aria-selected:bg-selected-bg aria-selected:font-semibold aria-selected:text-selected-ink cursor-pointer'

export function CommandPalette({
  open,
  books,
  offlineLock,
  activeBookFormat = null,
  onOpenChange,
  onNavigate,
  onImport,
  onOpenBook,
  onToggleOfflineLock,
  onToggleSplitPip,
  onToggleBilingual,
  onToggleCompanion,
  onCycleTheme,
  onSetTheme,
  onApplyPreset,
  onToggleFont,
  onReparseCurrentPage,
  onSearchDocument,
}: CommandPaletteProps) {
  const run = (fn: () => void) => {
    fn()
    onOpenChange(false)
  }
  const isEpub = activeBookFormat?.toLowerCase() === 'epub'

  return (
    <Dialog open={open} onOpenChange={(next) => onOpenChange(next)}>
      <DialogContent
        className="top-[16vh] max-w-lg translate-y-0 overflow-hidden p-0"
        data-testid="command-palette"
      >
        <DialogTitle className="sr-only">命令面板</DialogTitle>
        <Command label="全局命令">
          <div className="border-b border-hairline px-3 py-2.5">
            <Command.Input
              autoFocus
              placeholder="输入命令或书名…"
              className="w-full bg-transparent text-sm text-ink placeholder:text-ink-muted focus:outline-none"
            />
          </div>
          <Command.List className="folio-scroll max-h-[min(380px,62vh)] overflow-y-auto p-2 text-xs">
            <Command.Empty className="py-6 text-center text-ink-muted">
              无匹配命令。
            </Command.Empty>

            <Command.Group heading="导航" className="px-2 py-1 text-[10px] text-ink-muted">
              {(
                [
                  { id: 'library', label: '打开书库', Icon: Library },
                  { id: 'reader', label: '打开阅读', Icon: BookOpen },
                  { id: 'excerpts', label: '打开摘录', Icon: Highlighter },
                  { id: 'settings', label: '打开服务与模型设置', Icon: Settings, shortcut: 'Cmd+,' },
                ] as const
              ).map(({ id, label, Icon, ...rest }) => (
                <Command.Item key={id} onSelect={() => run(() => onNavigate(id))} className={ITEM_CLASS}>
                  <Icon className="h-3.5 w-3.5" aria-hidden="true" />
                  {label}
                  {'shortcut' in rest && (
                    <span className="ml-auto text-[10px] text-ink-muted">{rest.shortcut}</span>
                  )}
                </Command.Item>
              ))}
            </Command.Group>

            <Command.Group heading="阅读与操作" className="mt-1 px-2 py-1 text-[10px] text-ink-muted">
              <Command.Item onSelect={() => run(onImport)} className={ITEM_CLASS}>
                <FileUp className="h-3.5 w-3.5" aria-hidden="true" />
                导入文档
                <span className="ml-auto text-[10px] text-ink-muted">Cmd+O</span>
              </Command.Item>
              {onSearchDocument && (
                <Command.Item onSelect={() => run(onSearchDocument)} className={ITEM_CLASS}>
                  <Search className="h-3.5 w-3.5" aria-hidden="true" />
                  文档内搜索
                  <span className="ml-auto text-[10px] text-ink-muted">Cmd+F</span>
                </Command.Item>
              )}
              {!isEpub && (
                <Command.Item onSelect={() => run(onToggleSplitPip)} className={ITEM_CLASS}>
                  <PictureInPicture2 className="h-3.5 w-3.5" aria-hidden="true" />
                  切换分屏/画中画
                  <span className="ml-auto text-[10px] text-ink-muted">Cmd+\</span>
                </Command.Item>
              )}
              <Command.Item onSelect={() => run(onToggleCompanion)} className={ITEM_CLASS}>
                <MessageSquareText className="h-3.5 w-3.5" aria-hidden="true" />
                开关伴读面板
                <span className="ml-auto text-[10px] text-ink-muted">Cmd+L</span>
              </Command.Item>
              {!isEpub && (
                <Command.Item onSelect={() => run(onToggleBilingual)} className={ITEM_CLASS}>
                  <Languages className="h-3.5 w-3.5" aria-hidden="true" />
                  切换交错双语
                </Command.Item>
              )}
              {onToggleFont && (
                <Command.Item onSelect={() => run(onToggleFont)} className={ITEM_CLASS}>
                  <Type className="h-3.5 w-3.5" aria-hidden="true" />
                  切换字体
                </Command.Item>
              )}
              {onReparseCurrentPage && !isEpub && (
                <Command.Item onSelect={() => run(onReparseCurrentPage)} className={ITEM_CLASS}>
                  <RefreshCw className="h-3.5 w-3.5" aria-hidden="true" />
                  重排当前页
                </Command.Item>
              )}
              <Command.Item onSelect={() => run(onToggleOfflineLock)} className={ITEM_CLASS}>
                <Lock className="h-3.5 w-3.5" aria-hidden="true" />
                {offlineLock ? '关闭离线锁' : '开启离线锁'}
              </Command.Item>
            </Command.Group>

            {onApplyPreset && (
              <Command.Group heading="场景预设" className="mt-1 px-2 py-1 text-[10px] text-ink-muted">
                {PRESET_META.filter((p) => p.id !== 'custom').map((preset) => (
                  <Command.Item
                    key={preset.id}
                    onSelect={() => run(() => onApplyPreset(preset.id))}
                    className={ITEM_CLASS}
                  >
                    <Cpu className="h-3.5 w-3.5" aria-hidden="true" />
                    预设：{preset.label}
                  </Command.Item>
                ))}
              </Command.Group>
            )}

            <Command.Group heading="外观" className="mt-1 px-2 py-1 text-[10px] text-ink-muted">
              {onSetTheme ? (
                (
                  [
                    ['dark', Moon],
                    ['light', Sun],
                    ['system', Monitor],
                  ] as const
                ).map(([mode, Icon]) => (
                  <Command.Item key={mode} onSelect={() => run(() => onSetTheme(mode))} className={ITEM_CLASS}>
                    <Icon className="h-3.5 w-3.5" aria-hidden="true" />
                    外观：{THEME_LABELS[mode]}
                  </Command.Item>
                ))
              ) : (
                <Command.Item onSelect={() => run(onCycleTheme)} className={ITEM_CLASS}>
                  <Moon className="h-3.5 w-3.5" aria-hidden="true" />
                  切换深浅外观
                </Command.Item>
              )}
            </Command.Group>

            {books.length > 0 && (
              <Command.Group heading="书库" className="mt-1 px-2 py-1 text-[10px] text-ink-muted">
                {books.slice(0, 8).map((book) => (
                  <Command.Item
                    key={book.id}
                    onSelect={() => run(() => onOpenBook(book))}
                    className={ITEM_CLASS}
                  >
                    <span className="truncate">{book.title}</span>
                    <span className="ml-auto shrink-0 text-[10px] uppercase text-ink-muted">
                      {book.file_format}
                    </span>
                  </Command.Item>
                ))}
              </Command.Group>
            )}
          </Command.List>
        </Command>
      </DialogContent>
    </Dialog>
  )
}

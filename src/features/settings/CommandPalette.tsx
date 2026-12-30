import { Command } from 'cmdk'
import {
  BookOpen, Cpu, FileUp, Highlighter, Languages, Library, Lock,
  MessageSquareText, Monitor, Moon, PictureInPicture2, RefreshCw, Search, Settings, Sun, Type,
} from 'lucide-react'
import { Dialog, DialogContent, DialogTitle } from '@/components/ui/dialog'
import { PRESET_META, THEME_LABELS } from '@/lib/copy'
import type { BookRecord, PresetId } from '@/lib/ipc'
import type { ThemeMode } from '@/lib/theme'

export interface CommandPaletteProps {
  open: boolean; books: BookRecord[]; offlineLock: boolean; activeBookFormat?: string | null
  onOpenChange: (open: boolean) => void; onNavigate: (nav: 'library' | 'reader' | 'excerpts' | 'settings') => void
  onImport: () => void; onOpenBook: (book: BookRecord) => void; onToggleOfflineLock: () => void
  onToggleSplitPip: () => void; onToggleBilingual: () => void; onToggleCompanion: () => void
  onCycleTheme: () => void; onSetTheme?: (theme: ThemeMode) => void; onApplyPreset?: (preset: PresetId) => void
  onToggleFont?: () => void; onReparseCurrentPage?: () => void; onSearchDocument?: () => void
}

const GROUP_CLASS = 'mt-1 px-2 py-1 text-[10px] text-ink-muted'
const ITEM_CLASS = 'flex items-center gap-2 rounded-md px-2.5 py-2 text-xs text-ink aria-selected:bg-accent-blue-soft aria-selected:text-accent-blue cursor-pointer'
const NAV_ITEMS = [
  { id: 'library', label: '打开资源库', Icon: Library },
  { id: 'reader', label: '打开阅读', Icon: BookOpen },
  { id: 'excerpts', label: '打开摘录', Icon: Highlighter },
  { id: 'settings', label: '打开服务与模型设置', Icon: Settings, shortcut: 'Cmd+,' },
] as const
const THEME_ITEMS = [['dark', Moon], ['light', Sun], ['system', Monitor]] as const

export function CommandPalette({
  open, books, offlineLock, activeBookFormat = null, onOpenChange, onNavigate, onImport, onOpenBook,
  onToggleOfflineLock, onToggleSplitPip, onToggleBilingual, onToggleCompanion, onCycleTheme,
  onSetTheme, onApplyPreset, onToggleFont, onReparseCurrentPage, onSearchDocument,
}: CommandPaletteProps) {
  const run = (fn: () => void) => { fn(); onOpenChange(false) }
  const isEpub = activeBookFormat?.toLowerCase() === 'epub'
  const actions: Array<{ label: string; Icon: typeof FileUp; shortcut?: string; show?: boolean; onSelect: () => void }> = [
    { label: '导入文档', Icon: FileUp, shortcut: 'Cmd+O', onSelect: onImport },
    { label: '文档内搜索', Icon: Search, shortcut: 'Cmd+F', show: Boolean(onSearchDocument), onSelect: () => onSearchDocument?.() },
    { label: '切换分屏/画中画', Icon: PictureInPicture2, shortcut: 'Cmd+\\', show: !isEpub, onSelect: onToggleSplitPip },
    { label: '开关伴读面板', Icon: MessageSquareText, shortcut: 'Cmd+L', onSelect: onToggleCompanion },
    { label: '切换交错双语', Icon: Languages, show: !isEpub, onSelect: onToggleBilingual },
    { label: '切换字体', Icon: Type, show: Boolean(onToggleFont), onSelect: () => onToggleFont?.() },
    { label: '重排当前页', Icon: RefreshCw, show: Boolean(onReparseCurrentPage) && !isEpub, onSelect: () => onReparseCurrentPage?.() },
    { label: offlineLock ? '关闭离线锁' : '开启离线锁', Icon: Lock, onSelect: onToggleOfflineLock },
  ]

  return (
    <Dialog open={open} onOpenChange={(next) => onOpenChange(next)}>
      <DialogContent className="top-[16vh] max-w-lg translate-y-0 overflow-hidden p-0" data-testid="command-palette">
        <DialogTitle className="sr-only">命令面板</DialogTitle>
        <Command label="全局命令">
          <div className="border-b border-hairline px-3 py-2.5">
            <Command.Input autoFocus placeholder="输入命令或文档名称…" className="w-full bg-transparent text-sm text-ink placeholder:text-ink-muted focus:outline-none" />
          </div>
          <Command.List className="folio-scroll max-h-[min(380px,62vh)] overflow-y-auto p-2 text-xs">
            <Command.Empty className="py-6 text-center text-ink-muted">无匹配命令。</Command.Empty>
            <Command.Group heading="导航" className="px-2 py-1 text-[10px] text-ink-muted">
              {NAV_ITEMS.map(({ id, label, Icon, ...rest }) => (
                <Command.Item key={id} onSelect={() => run(() => onNavigate(id))} className={ITEM_CLASS}>
                  <Icon className="h-3.5 w-3.5" aria-hidden="true" />{label}
                  {'shortcut' in rest && <span className="ml-auto text-[10px] text-ink-muted">{rest.shortcut}</span>}
                </Command.Item>
              ))}
            </Command.Group>
            <Command.Group heading="阅读与操作" className={GROUP_CLASS}>
              {actions.filter((a) => a.show !== false).map(({ label, Icon, shortcut, onSelect }) => (
                <Command.Item key={label} onSelect={() => run(onSelect)} className={ITEM_CLASS}>
                  <Icon className="h-3.5 w-3.5" aria-hidden="true" />{label}
                  {shortcut && <span className="ml-auto text-[10px] text-ink-muted">{shortcut}</span>}
                </Command.Item>
              ))}
            </Command.Group>
            {onApplyPreset && (
              <Command.Group heading="场景预设" className={GROUP_CLASS}>
                {PRESET_META.filter((p) => p.id !== 'custom').map((preset) => (
                  <Command.Item key={preset.id} onSelect={() => run(() => onApplyPreset(preset.id))} className={ITEM_CLASS}>
                    <Cpu className="h-3.5 w-3.5" aria-hidden="true" />预设：{preset.label}
                  </Command.Item>
                ))}
              </Command.Group>
            )}
            <Command.Group heading="外观" className={GROUP_CLASS}>
              {onSetTheme ? THEME_ITEMS.map(([mode, Icon]) => (
                <Command.Item key={mode} onSelect={() => run(() => onSetTheme(mode))} className={ITEM_CLASS}>
                  <Icon className="h-3.5 w-3.5" aria-hidden="true" />外观：{THEME_LABELS[mode]}
                </Command.Item>
              )) : (
                <Command.Item onSelect={() => run(onCycleTheme)} className={ITEM_CLASS}>
                  <Moon className="h-3.5 w-3.5" aria-hidden="true" />切换深浅外观
                </Command.Item>
              )}
            </Command.Group>
            {books.length > 0 && (
              <Command.Group heading="资源库" className={GROUP_CLASS}>
                {books.slice(0, 8).map((book) => (
                  <Command.Item key={book.id} onSelect={() => run(() => onOpenBook(book))} className={ITEM_CLASS}>
                    <span className="truncate">{book.title}</span>
                    <span className="ml-auto shrink-0 text-[10px] uppercase text-ink-muted">{book.file_format}</span>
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

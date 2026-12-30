import { Command } from 'cmdk'
import {
  BookOpen, Cpu, FileUp, Globe, Highlighter, Languages, Library, Lock,
  MessageSquareText, Monitor, Moon, PictureInPicture2, RefreshCw, Search, Settings, Sun, Type,
} from 'lucide-react'
import { Dialog, DialogContent, DialogTitle } from '@/components/ui/dialog'
import { SUPPORTED_LANGUAGES, useI18n, type Locale } from '@/lib/i18n'
import type { BookRecord, PresetId } from '@/lib/ipc'
import type { ThemeMode } from '@/lib/theme'

export interface CommandPaletteProps {
  open: boolean; books: BookRecord[]; offlineLock: boolean; activeBookFormat?: string | null
  onOpenChange: (open: boolean) => void; onNavigate: (nav: 'library' | 'reader' | 'excerpts' | 'settings') => void
  onImport: () => void; onOpenBook: (book: BookRecord) => void; onToggleOfflineLock: () => void
  onToggleSplitPip: () => void; onToggleBilingual: () => void; onToggleCompanion: () => void
  onCycleTheme: () => void; onSetTheme?: (theme: ThemeMode) => void; onSetLocale?: (locale: Locale) => void; onApplyPreset?: (preset: PresetId) => void
  onToggleFont?: () => void; onReparseCurrentPage?: () => void; onSearchDocument?: () => void
}

const GROUP_CLASS = 'mt-1 px-2 py-1 text-[10px] text-ink-muted'
const ITEM_CLASS = 'flex items-center gap-2 rounded-md px-2.5 py-2 text-xs text-ink aria-selected:bg-accent-blue-soft aria-selected:text-accent-blue cursor-pointer'
const THEME_ITEMS = [['dark', Moon], ['light', Sun], ['system', Monitor]] as const
const PRESET_IDS: ReadonlyArray<PresetId> = ['local_offline', 'hybrid_fast', 'cloud_lite']

export function CommandPalette({
  open, books, offlineLock, activeBookFormat = null, onOpenChange, onNavigate, onImport, onOpenBook,
  onToggleOfflineLock, onToggleSplitPip, onToggleBilingual, onToggleCompanion, onCycleTheme,
  onSetTheme, onSetLocale, onApplyPreset, onToggleFont, onReparseCurrentPage, onSearchDocument,
}: CommandPaletteProps) {
  const { locale, setLocale, t } = useI18n()
  const cp = t.commandPalette
  const run = (fn: () => void) => { fn(); onOpenChange(false) }
  const isEpub = activeBookFormat?.toLowerCase() === 'epub'
  const navItems = [
    { id: 'library', label: cp.navLibrary, Icon: Library },
    { id: 'reader', label: cp.navReader, Icon: BookOpen },
    { id: 'excerpts', label: cp.navExcerpts, Icon: Highlighter },
    { id: 'settings', label: cp.navSettings, Icon: Settings, shortcut: 'Cmd+,' },
  ] as const
  const actions: Array<{ label: string; Icon: typeof FileUp; shortcut?: string; show?: boolean; onSelect: () => void }> = [
    { label: cp.importDoc, Icon: FileUp, shortcut: 'Cmd+O', onSelect: onImport },
    { label: cp.searchDoc, Icon: Search, shortcut: 'Cmd+F', show: Boolean(onSearchDocument), onSelect: () => onSearchDocument?.() },
    { label: cp.toggleSplitPip, Icon: PictureInPicture2, shortcut: 'Cmd+\\', show: !isEpub, onSelect: onToggleSplitPip },
    { label: cp.toggleCompanion, Icon: MessageSquareText, shortcut: 'Cmd+L', onSelect: onToggleCompanion },
    { label: cp.toggleBilingual, Icon: Languages, show: !isEpub, onSelect: onToggleBilingual },
    { label: cp.toggleFont, Icon: Type, show: Boolean(onToggleFont), onSelect: () => onToggleFont?.() },
    { label: cp.reparsePage, Icon: RefreshCw, show: Boolean(onReparseCurrentPage) && !isEpub, onSelect: () => onReparseCurrentPage?.() },
    { label: offlineLock ? cp.turnOffOffline : cp.turnOnOffline, Icon: Lock, onSelect: onToggleOfflineLock },
  ]

  return (
    <Dialog open={open} onOpenChange={(next) => onOpenChange(next)}>
      <DialogContent className="top-[16vh] max-w-lg translate-y-0 overflow-hidden p-0" data-testid="command-palette">
        <DialogTitle className="sr-only">{cp.dialogTitle}</DialogTitle>
        <Command label={cp.commandLabel}>
          <div className="border-b border-hairline px-3 py-2.5">
            <Command.Input autoFocus placeholder={cp.placeholder} className="w-full bg-transparent text-sm text-ink placeholder:text-ink-muted focus:outline-none" />
          </div>
          <Command.List className="folio-scroll max-h-[min(380px,62vh)] overflow-y-auto p-2 text-xs">
            <Command.Empty className="py-6 text-center text-ink-muted">{cp.empty}</Command.Empty>
            <Command.Group heading={cp.groupNav} className="px-2 py-1 text-[10px] text-ink-muted">
              {navItems.map(({ id, label, Icon, ...rest }) => (
                <Command.Item key={id} onSelect={() => run(() => onNavigate(id))} className={ITEM_CLASS}>
                  <Icon className="h-3.5 w-3.5" aria-hidden="true" />{label}
                  {'shortcut' in rest && <span className="ml-auto text-[10px] text-ink-muted">{rest.shortcut}</span>}
                </Command.Item>
              ))}
            </Command.Group>
            <Command.Group heading={cp.groupActions} className={GROUP_CLASS}>
              {actions.filter((a) => a.show !== false).map(({ label, Icon, shortcut, onSelect }) => (
                <Command.Item key={label} onSelect={() => run(onSelect)} className={ITEM_CLASS}>
                  <Icon className="h-3.5 w-3.5" aria-hidden="true" />{label}
                  {shortcut && <span className="ml-auto text-[10px] text-ink-muted">{shortcut}</span>}
                </Command.Item>
              ))}
            </Command.Group>
            {onApplyPreset && (
              <Command.Group heading={cp.groupPresets} className={GROUP_CLASS}>
                {PRESET_IDS.map((id) => (
                  <Command.Item key={id} onSelect={() => run(() => onApplyPreset(id))} className={ITEM_CLASS}>
                    <Cpu className="h-3.5 w-3.5" aria-hidden="true" />{cp.presetPrefix(t.presets[id].label)}
                  </Command.Item>
                ))}
              </Command.Group>
            )}
            <Command.Group heading={cp.groupTheme} className={GROUP_CLASS}>
              {onSetTheme ? THEME_ITEMS.map(([mode, Icon]) => (
                <Command.Item key={mode} onSelect={() => run(() => onSetTheme(mode))} className={ITEM_CLASS}>
                  <Icon className="h-3.5 w-3.5" aria-hidden="true" />{cp.themePrefix(t.theme[mode])}
                </Command.Item>
              )) : (
                <Command.Item onSelect={() => run(onCycleTheme)} className={ITEM_CLASS}>
                  <Moon className="h-3.5 w-3.5" aria-hidden="true" />{cp.cycleTheme}
                </Command.Item>
              )}
            </Command.Group>
            <Command.Group heading={cp.groupLanguage} className={GROUP_CLASS}>
              {SUPPORTED_LANGUAGES.map((lang) => (
                <Command.Item key={lang.code} onSelect={() => run(() => (onSetLocale ? onSetLocale(lang.code) : setLocale(lang.code)))} className={ITEM_CLASS}>
                  <Globe className="h-3.5 w-3.5" aria-hidden="true" />
                  <span>{lang.nativeLabel}</span>
                  {locale === lang.code && <span className="ml-auto text-[10px] text-accent-blue">✓</span>}
                </Command.Item>
              ))}
            </Command.Group>
            {books.length > 0 && (
              <Command.Group heading={cp.groupBooks} className={GROUP_CLASS}>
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

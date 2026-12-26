import {
  BookOpen,
  Highlighter,
  Library,
  Lock,
  LockOpen,
  Monitor,
  Moon,
  Settings,
  Sun,
} from 'lucide-react'
import { useEffect, useState } from 'react'
import { Badge } from '@/components/ui/badge'
import { Button } from '@/components/ui/button'
import { Switch } from '@/components/ui/switch'
import { Tooltip, TooltipProvider } from '@/components/ui/tooltip'
import { ServiceHub } from '@/features/settings/ServiceHub'
import {
  APP_TITLE,
  NAV_ITEMS,
  SECTION_EMPTY_STATES,
  STATUS_COPY,
  THEME_LABELS,
  type NavSection,
} from '@/lib/copy'
import { ipc, isTauriRuntime } from '@/lib/ipc'
import {
  applyTheme,
  loadStoredTheme,
  subscribeSystemThemeChange,
  type ThemeMode,
} from '@/lib/theme'
import { cn } from '@/lib/utils'

const NAV_ICONS: Record<NavSection, typeof Library> = {
  library: Library,
  reader: BookOpen,
  excerpts: Highlighter,
  settings: Settings,
}

const THEME_CYCLE: ThemeMode[] = ['dark', 'light', 'system']

const THEME_ICONS: Record<ThemeMode, typeof Moon> = {
  dark: Moon,
  light: Sun,
  system: Monitor,
}

export function App() {
  const [activeNav, setActiveNav] = useState<NavSection>('library')
  const [theme, setTheme] = useState<ThemeMode>(() => loadStoredTheme())
  const [offlineLock, setOfflineLock] = useState(false)
  const [activeCloudCount, setActiveCloudCount] = useState(0)
  const [baselineLabel, setBaselineLabel] = useState<string>(STATUS_COPY.baselineBadge)
  const [ipcNotice, setIpcNotice] = useState<string | null>(null)
  const desktopConnected = isTauriRuntime()

  useEffect(() => {
    applyTheme(theme)
    if (theme === 'system') {
      return subscribeSystemThemeChange(() => {
        applyTheme('system')
      })
    }
    return undefined
  }, [theme])

  useEffect(() => {
    if (!desktopConnected) {
      return
    }
    let cancelled = false
    ipc
      .getAppInfo()
      .then((info) => {
        if (cancelled) return
        setOfflineLock(info.offline_lock)
        setActiveCloudCount(info.active_cloud_count)
        setBaselineLabel(info.target_baseline)
      })
      .catch((err: unknown) => {
        if (cancelled) return
        setIpcNotice(err instanceof Error ? err.message : '读取应用状态失败。')
      })
    return () => {
      cancelled = true
    }
  }, [desktopConnected])

  async function handleToggleOfflineLock(checked: boolean) {
    setOfflineLock(checked)
    setIpcNotice(null)
    if (!desktopConnected) {
      return
    }
    try {
      const persisted = await ipc.setOfflineLock(checked)
      setOfflineLock(persisted)
    } catch (err: unknown) {
      setOfflineLock(!checked)
      setIpcNotice(err instanceof Error ? err.message : '更新离线锁失败。')
    }
  }

  function handleCycleTheme() {
    const idx = THEME_CYCLE.indexOf(theme)
    const next = THEME_CYCLE[(idx + 1) % THEME_CYCLE.length]
    setTheme(next)
  }

  const section = SECTION_EMPTY_STATES[activeNav]
  const ThemeIcon = THEME_ICONS[theme]

  return (
    <TooltipProvider>
      <div className="flex h-full w-full flex-col bg-canvas text-ink">
        {/* Top macOS Overlay Titlebar & Status Strip */}
        <header
          data-tauri-drag-region
          className="flex h-11 shrink-0 items-center justify-between border-b border-hairline bg-surface pl-[76px] pr-3"
        >
          <div className="flex items-center gap-2.5" data-tauri-drag-region>
            <span className="text-[13px] font-semibold tracking-tight text-ink">
              {APP_TITLE}
            </span>
            <span className="h-3.5 w-px bg-hairline" aria-hidden="true" />
            <span className="text-xs text-ink-secondary">{section.heading}</span>
            <Badge tone="neutral">{baselineLabel}</Badge>
          </div>

          <div className="flex items-center gap-2">
            <Badge
              tone={activeCloudCount > 0 ? 'amber' : 'neutral'}
              data-testid="cloud-count-badge"
            >
              {STATUS_COPY.activeCloudBadge(activeCloudCount)}
            </Badge>

            <div className="flex items-center gap-2 rounded-full border border-hairline bg-surface-elevated px-2.5 py-0.5">
              {offlineLock ? (
                <Lock className="h-3 w-3 text-status-ok" aria-hidden="true" />
              ) : (
                <LockOpen className="h-3 w-3 text-ink-muted" aria-hidden="true" />
              )}
              <span
                className={cn(
                  'text-[11px] font-medium whitespace-nowrap',
                  offlineLock ? 'text-status-ok' : 'text-ink-secondary',
                )}
                data-testid="offline-lock-status"
              >
                {offlineLock ? STATUS_COPY.offlineLockOn : STATUS_COPY.offlineLockOff}
              </span>
              <Switch
                aria-label={STATUS_COPY.offlineLockToggle}
                checked={offlineLock}
                onCheckedChange={handleToggleOfflineLock}
              />
            </div>

            <Button
              variant="ghost"
              size="sm"
              onClick={handleCycleTheme}
              aria-label={`切换外观（当前：${THEME_LABELS[theme]}）`}
              data-testid="theme-toggle"
            >
              <ThemeIcon className="h-3.5 w-3.5" aria-hidden="true" />
              <span>{THEME_LABELS[theme]}</span>
            </Button>
          </div>
        </header>

        {/* Body: 48px Minimal Left Rail + Main Workspace */}
        <div className="flex min-h-0 flex-1">
          <nav
            aria-label="主导航"
            className="flex w-12 shrink-0 flex-col items-center justify-between border-r border-hairline bg-surface py-2"
          >
            <div className="flex flex-col items-center gap-1">
              {NAV_ITEMS.map((item) => {
                const Icon = NAV_ICONS[item.id]
                const isActive = activeNav === item.id
                return (
                  <Tooltip key={item.id} content={item.label}>
                    <button
                      type="button"
                      onClick={() => setActiveNav(item.id)}
                      aria-label={item.label}
                      aria-current={isActive ? 'page' : undefined}
                      className={cn(
                        'relative flex h-9 w-9 items-center justify-center rounded-md transition-colors focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-accent-blue cursor-pointer',
                        isActive
                          ? 'bg-accent-blue-soft text-accent-blue'
                          : 'text-ink-muted hover:bg-surface-elevated hover:text-ink',
                      )}
                    >
                      <Icon className="h-4 w-4" strokeWidth={1.75} aria-hidden="true" />
                    </button>
                  </Tooltip>
                )
              })}
            </div>
          </nav>

          <main className="folio-scroll flex min-w-0 flex-1 flex-col overflow-y-auto px-8 py-10">
            {ipcNotice && (
              <div
                role="alert"
                className="mb-6 rounded-md border border-amber-highlight/40 bg-amber-soft px-3.5 py-2 text-xs text-ink"
              >
                {ipcNotice}
              </div>
            )}

            {activeNav === 'settings' ? (
              <ServiceHub
                offlineLock={offlineLock}
                onOfflineLockChange={handleToggleOfflineLock}
                onOfflineLockSync={setOfflineLock}
                onActiveCloudCountChange={setActiveCloudCount}
              />
            ) : (
              <section className="mx-auto flex w-full max-w-2xl flex-1 flex-col justify-center">
                <div className="rounded-lg border border-hairline bg-surface p-6">
                  <div className="flex items-start justify-between gap-4">
                    <div className="space-y-1.5">
                      <h1 className="text-lg font-semibold tracking-tight text-ink">
                        {section.heading}
                      </h1>
                      <p className="text-[13px] leading-relaxed text-ink-secondary">
                        {section.description}
                      </p>
                    </div>
                    <Button
                      variant={activeNav === 'library' ? 'default' : 'secondary'}
                      onClick={() => {
                        if (activeNav === 'library') setActiveNav('settings')
                        else if (activeNav === 'reader') setActiveNav('library')
                        else if (activeNav === 'excerpts') setActiveNav('reader')
                      }}
                    >
                      {section.actionLabel}
                    </Button>
                  </div>

                  <div className="my-5 h-px bg-hairline" />

                  <ul className="space-y-2 text-xs text-ink-secondary tabular-nums">
                    {section.details.map((line) => (
                      <li key={line} className="flex items-center gap-2">
                        <span
                          className="h-1 w-1 shrink-0 rounded-full bg-ink-muted"
                          aria-hidden="true"
                        />
                        <span>{line}</span>
                      </li>
                    ))}
                  </ul>

                  {!desktopConnected && (
                    <p className="mt-5 border-t border-hairline pt-3 text-[11px] text-ink-muted">
                      {STATUS_COPY.desktopDisconnected}
                    </p>
                  )}
                </div>
              </section>
            )}
          </main>
        </div>
      </div>
    </TooltipProvider>
  )
}

export default App

import { Monitor, Moon, Sun } from 'lucide-react'
import { HeaderOptionMenu, renderMenuIcon } from '@/components/HeaderOptionMenu'
import { useI18n } from '@/lib/i18n'
import type { ThemeMode } from '@/lib/theme'

const THEME_MODES: ReadonlyArray<ThemeMode> = ['dark', 'light', 'system']
const THEME_ICONS: Record<ThemeMode, typeof Moon> = {
  dark: Moon,
  light: Sun,
  system: Monitor,
}

export function ThemeSwitcher({
  theme,
  onSelectTheme,
  className,
}: {
  theme: ThemeMode
  onSelectTheme: (next: ThemeMode) => void
  className?: string
}) {
  const { t } = useI18n()

  return (
    <HeaderOptionMenu
      value={theme}
      triggerLabel={t.theme[theme]}
      triggerLeading={renderMenuIcon(THEME_ICONS[theme])}
      triggerAriaLabel={t.theme.toggleTooltip(t.theme[theme])}
      triggerTooltip={t.theme.toggleTooltip(t.theme[theme])}
      triggerTestId="theme-toggle"
      menuTitle={t.theme.menuTitle}
      menuTestId="theme-menu"
      menuClassName="w-40"
      className={className}
      options={THEME_MODES.map((mode) => ({
        value: mode,
        label: t.theme[mode],
        leading: renderMenuIcon(THEME_ICONS[mode]),
        testId: `theme-option-${mode}`,
      }))}
      onSelect={onSelectTheme}
    />
  )
}

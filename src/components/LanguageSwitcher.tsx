import { Check, Globe } from 'lucide-react'
import { useState } from 'react'
import { Button } from '@/components/ui/button'
import { Popover, PopoverContent, PopoverTrigger } from '@/components/ui/popover'
import { Tooltip } from '@/components/ui/tooltip'
import { SUPPORTED_LANGUAGES, useI18n, type Locale } from '@/lib/i18n'
import { cn } from '@/lib/utils'

export function LanguageSwitcher({
  onSelectLocale,
  className,
}: {
  onSelectLocale?: (next: Locale) => void
  className?: string
}) {
  const { locale, setLocale, t } = useI18n()
  const [open, setOpen] = useState(false)
  const current = SUPPORTED_LANGUAGES.find((lang) => lang.code === locale) ?? SUPPORTED_LANGUAGES[0]

  const choose = (next: Locale) => {
    setLocale(next)
    onSelectLocale?.(next)
    setOpen(false)
  }

  return (
    <Popover open={open} onOpenChange={setOpen}>
      <Tooltip content={t.language.switcherTooltip} side="bottom">
        <PopoverTrigger render={
          <Button
            type="button"
            variant="ghost"
            size="sm"
            aria-label={t.language.switcherAria}
            data-testid="language-switcher"
            className={cn('gap-1.5 px-2', className)}
          >
            <Globe className="h-3.5 w-3.5 shrink-0" aria-hidden="true" />
            <span className="whitespace-nowrap">{current.nativeLabel}</span>
          </Button>
        } />
      </Tooltip>
      <PopoverContent align="end" sideOffset={6} data-testid="language-menu" className="w-48 space-y-0.5 p-1.5">
        <p className="px-2 py-1 text-[10px] font-semibold text-ink-muted">{t.language.menuTitle}</p>
        {SUPPORTED_LANGUAGES.map((lang) => {
          const active = lang.code === locale
          return (
            <button
              key={lang.code}
              type="button"
              role="menuitemradio"
              aria-checked={active}
              data-testid={`language-option-${lang.code}`}
              onClick={() => choose(lang.code)}
              className={cn(
                'flex w-full cursor-pointer items-center justify-between gap-2 rounded-md px-2.5 py-1.5 text-left text-xs transition-colors',
                active
                  ? 'bg-accent-blue-soft font-semibold text-accent-blue'
                  : 'text-ink hover:bg-surface',
              )}
            >
              <span className="flex flex-col leading-tight">
                <span>{lang.nativeLabel}</span>
                <span className="text-[10px] font-normal text-ink-muted">{lang.secondaryLabel}</span>
              </span>
              {active && <Check className="h-3.5 w-3.5 shrink-0 text-accent-blue" aria-hidden="true" />}
            </button>
          )
        })}
      </PopoverContent>
    </Popover>
  )
}

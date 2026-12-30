import { Globe } from 'lucide-react'
import { HeaderOptionMenu, renderMenuIcon } from '@/components/HeaderOptionMenu'
import { SUPPORTED_LANGUAGES, useI18n, type Locale } from '@/lib/i18n'

export function LanguageFlag({ locale }: { locale: Locale }) {
  if (locale === 'zh-CN') {
    return (
      <svg
        viewBox="0 0 18 12"
        width="18"
        height="12"
        aria-hidden="true"
        data-flag="zh-CN"
        className="shrink-0 rounded-[2px] ring-1 ring-black/15"
      >
        <rect width="18" height="12" fill="#DE2910" />
        <polygon fill="#FFDE00" points="3.6,1.8 4.1,3.3 5.7,3.3 4.4,4.2 4.9,5.7 3.6,4.8 2.3,5.7 2.8,4.2 1.5,3.3 3.1,3.3" />
        <circle cx="7.0" cy="1.8" r="0.45" fill="#FFDE00" />
        <circle cx="8.1" cy="3.0" r="0.45" fill="#FFDE00" />
        <circle cx="8.1" cy="4.7" r="0.45" fill="#FFDE00" />
        <circle cx="7.0" cy="5.9" r="0.45" fill="#FFDE00" />
      </svg>
    )
  }
  return (
    <svg
      viewBox="0 0 18 12"
      width="18"
      height="12"
      aria-hidden="true"
      data-flag="en"
      className="shrink-0 rounded-[2px] ring-1 ring-black/15"
    >
      <rect width="18" height="12" fill="#FFFFFF" />
      <rect y="0" width="18" height="1.7" fill="#B22234" />
      <rect y="3.4" width="18" height="1.7" fill="#B22234" />
      <rect y="6.8" width="18" height="1.7" fill="#B22234" />
      <rect y="10.2" width="18" height="1.8" fill="#B22234" />
      <rect width="8" height="6.8" fill="#3C3B6E" />
      <circle cx="1.8" cy="1.6" r="0.45" fill="#FFFFFF" />
      <circle cx="4.0" cy="1.6" r="0.45" fill="#FFFFFF" />
      <circle cx="6.2" cy="1.6" r="0.45" fill="#FFFFFF" />
      <circle cx="2.9" cy="3.4" r="0.45" fill="#FFFFFF" />
      <circle cx="5.1" cy="3.4" r="0.45" fill="#FFFFFF" />
      <circle cx="1.8" cy="5.2" r="0.45" fill="#FFFFFF" />
      <circle cx="4.0" cy="5.2" r="0.45" fill="#FFFFFF" />
      <circle cx="6.2" cy="5.2" r="0.45" fill="#FFFFFF" />
    </svg>
  )
}

export function LanguageSwitcher({
  onSelectLocale,
  className,
}: {
  onSelectLocale?: (next: Locale) => void
  className?: string
}) {
  const { locale, setLocale, t } = useI18n()
  const current = SUPPORTED_LANGUAGES.find((lang) => lang.code === locale) ?? SUPPORTED_LANGUAGES[0]

  return (
    <HeaderOptionMenu
      value={locale}
      triggerLabel={current.nativeLabel}
      triggerLeading={renderMenuIcon(Globe)}
      triggerAriaLabel={t.language.switcherAria}
      triggerTooltip={t.language.switcherTooltip}
      triggerTestId="language-switcher"
      menuTitle={t.language.menuTitle}
      menuTestId="language-menu"
      menuClassName="w-48"
      className={className}
      options={SUPPORTED_LANGUAGES.map((lang) => ({
        value: lang.code,
        label: lang.nativeLabel,
        secondaryLabel: lang.secondaryLabel,
        leading: <LanguageFlag locale={lang.code} />,
        testId: `language-option-${lang.code}`,
      }))}
      onSelect={(next) => {
        setLocale(next)
        onSelectLocale?.(next)
      }}
    />
  )
}

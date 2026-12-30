import { createContext, useCallback, useContext, useEffect, useMemo, useState, type ReactNode } from 'react'
import { en } from './en'
import { zhCN, type Messages } from './zh-CN'

export type Locale = 'zh-CN' | 'en'
export const DEFAULT_LOCALE: Locale = 'zh-CN'
const STORAGE_KEY = 'folio-locale'

export interface LanguageOption {
  code: Locale
  nativeLabel: string
  shortLabel: string
  secondaryLabel: string
}

export const SUPPORTED_LANGUAGES: ReadonlyArray<LanguageOption> = [
  { code: 'zh-CN', nativeLabel: '简体中文', shortLabel: '中文', secondaryLabel: 'Simplified Chinese' },
  { code: 'en', nativeLabel: 'English', shortLabel: 'EN', secondaryLabel: '英文' },
]

export const MESSAGES: Record<Locale, Messages> = {
  'zh-CN': zhCN,
  en,
}

export function normalizeLocale(raw: string | null | undefined): Locale {
  const lower = (raw ?? '').trim().toLowerCase()
  if (lower === 'en' || lower.startsWith('en-')) return 'en'
  return 'zh-CN'
}

export function loadStoredLocale(): Locale {
  try {
    const raw = window.localStorage.getItem(STORAGE_KEY)
    if (raw) return normalizeLocale(raw)
  } catch {
    // Ignore storage access errors in restricted webviews.
  }
  return DEFAULT_LOCALE
}

export function applyLocale(locale: Locale): Locale {
  const normalized = normalizeLocale(locale)
  if (typeof document !== 'undefined') {
    document.documentElement.lang = normalized
  }
  try {
    window.localStorage.setItem(STORAGE_KEY, normalized)
  } catch {
    // Ignore storage access errors.
  }
  return normalized
}

export function getMessages(locale: Locale): Messages {
  return MESSAGES[locale] ?? zhCN
}

export interface I18nContextValue {
  locale: Locale
  setLocale: (next: Locale) => void
  t: Messages
}

const DEFAULT_CONTEXT: I18nContextValue = {
  locale: DEFAULT_LOCALE,
  setLocale: () => {},
  t: zhCN,
}

const I18nContext = createContext<I18nContextValue>(DEFAULT_CONTEXT)

export function I18nProvider({
  initialLocale,
  locale: controlledLocale,
  onLocaleChange,
  children,
}: {
  initialLocale?: Locale
  locale?: Locale
  onLocaleChange?: (next: Locale) => void
  children: ReactNode
}) {
  const [uncontrolledLocale, setUncontrolledLocale] = useState<Locale>(() => initialLocale ?? loadStoredLocale())
  const locale = controlledLocale ?? uncontrolledLocale

  useEffect(() => {
    applyLocale(locale)
  }, [locale])

  const setLocale = useCallback((next: Locale) => {
    const normalized = normalizeLocale(next)
    if (controlledLocale === undefined) {
      setUncontrolledLocale(normalized)
    }
    applyLocale(normalized)
    onLocaleChange?.(normalized)
  }, [controlledLocale, onLocaleChange])

  const value = useMemo<I18nContextValue>(
    () => ({ locale, setLocale, t: MESSAGES[locale] ?? zhCN }),
    [locale, setLocale],
  )

  return <I18nContext.Provider value={value}>{children}</I18nContext.Provider>
}

export function useI18n(): I18nContextValue {
  return useContext(I18nContext)
}

export { zhCN, en, type Messages }

export type ThemeMode = 'dark' | 'light' | 'system'

const STORAGE_KEY = 'folio-theme'

export function resolveEffectiveTheme(mode: ThemeMode): 'dark' | 'light' {
  if (mode === 'dark' || mode === 'light') {
    return mode
  }
  if (typeof window !== 'undefined' && typeof window.matchMedia === 'function') {
    return window.matchMedia('(prefers-color-scheme: light)').matches ? 'light' : 'dark'
  }
  return 'dark'
}

export function loadStoredTheme(): ThemeMode {
  try {
    const raw = window.localStorage.getItem(STORAGE_KEY)
    if (raw === 'dark' || raw === 'light' || raw === 'system') {
      return raw
    }
  } catch {
    // Ignore storage access errors in restricted webviews.
  }
  return 'dark'
}

export function applyTheme(mode: ThemeMode): 'dark' | 'light' {
  const effective = resolveEffectiveTheme(mode)
  const metaContent = mode === 'system' ? 'light dark' : mode

  if (typeof document !== 'undefined') {
    document.documentElement.dataset.theme = effective
    document.documentElement.classList.toggle('dark', effective === 'dark')
    document.documentElement.classList.toggle('light', effective === 'light')

    let meta = document.querySelector<HTMLMetaElement>('meta[name="color-scheme"]')
    if (!meta) {
      meta = document.createElement('meta')
      meta.setAttribute('name', 'color-scheme')
      document.head.appendChild(meta)
    }
    meta.setAttribute('content', metaContent)
  }

  try {
    window.localStorage.setItem(STORAGE_KEY, mode)
  } catch {
    // Ignore storage access errors.
  }

  return effective
}

export function subscribeSystemThemeChange(onChange: () => void): () => void {
  if (typeof window === 'undefined' || typeof window.matchMedia !== 'function') {
    return () => {}
  }
  const mq = window.matchMedia('(prefers-color-scheme: light)')
  const handler = () => onChange()
  mq.addEventListener('change', handler)
  return () => mq.removeEventListener('change', handler)
}

import { fireEvent, render, screen, within } from '@testing-library/react'
import { beforeEach, describe, expect, it, vi } from 'vitest'
import { LanguageSwitcher } from '@/components/LanguageSwitcher'
import { StatusBadge } from '@/components/ui/badge'
import { TooltipProvider } from '@/components/ui/tooltip'
import { resolveProviderDotState, type ProviderStatus } from '@/features/settings/defaults'
import { ServiceHub } from '@/features/settings/ServiceHub'
import { en, I18nProvider, zhCN } from '@/lib/i18n'
import { BANNED_COPY_WORDS, EXCLUDED_SCOPE_TERMS } from '@/test/copyPolicies'

function collectStrings(obj: unknown, out: string[] = []): string[] {
  if (typeof obj === 'string') out.push(obj)
  else if (Array.isArray(obj)) obj.forEach((v) => collectStrings(v, out))
  else if (typeof obj === 'object' && obj !== null) Object.values(obj).forEach((v) => collectStrings(v, out))
  return out
}

describe('i18n & LanguageSwitcher', () => {
  beforeEach(() => {
    window.localStorage.clear()
    document.documentElement.lang = 'zh-CN'
  })

  it('defaults to Simplified Chinese and switches cleanly to English with endonyms', async () => {
    const onSelectLocale = vi.fn()
    render(
      <I18nProvider>
        <TooltipProvider>
          <LanguageSwitcher onSelectLocale={onSelectLocale} />
          <StatusBadge state="enabled" />
          <StatusBadge state="available" />
          <StatusBadge state="running" />
        </TooltipProvider>
      </I18nProvider>,
    )

    expect(document.documentElement.lang).toBe('zh-CN')
    const trigger = screen.getByTestId('language-switcher')
    expect(trigger).toHaveTextContent('简体中文')
    expect(trigger).toHaveAttribute('aria-label', 'Language / 语言')
    expect(screen.getByText('已启用')).toBeInTheDocument()
    expect(screen.getByText('本地已有')).toBeInTheDocument()
    expect(screen.getByText('运行中')).toBeInTheDocument()

    fireEvent.click(trigger)
    const menu = await screen.findByTestId('language-menu')
    expect(within(menu).getByTestId('language-option-zh-CN')).toHaveTextContent('简体中文')
    expect(within(menu).getByTestId('language-option-en')).toHaveTextContent('English')
    expect(menu.querySelector('[data-flag="zh-CN"]')).toBeInTheDocument()
    expect(menu.querySelector('[data-flag="en"]')).toBeInTheDocument()

    fireEvent.click(within(menu).getByTestId('language-option-en'))
    expect(onSelectLocale).toHaveBeenCalledWith('en')
    expect(window.localStorage.getItem('folio-locale')).toBe('en')
    expect(document.documentElement.lang).toBe('en')
    expect(screen.getByTestId('language-switcher')).toHaveTextContent('English')
    expect(screen.getByText('Enabled')).toBeInTheDocument()
    expect(screen.getByText('Downloaded')).toBeInTheDocument()
    expect(screen.getByText('Running')).toBeInTheDocument()
  })

  it('keeps zh-CN copy policy clean and English copy free of stray CJK characters', () => {
    const zhStrings = collectStrings(zhCN)
    for (const banned of BANNED_COPY_WORDS) {
      expect(zhStrings.some((s) => s.includes(banned)), `zhCN contains banned word: ${banned}`).toBe(false)
    }
    for (const excluded of EXCLUDED_SCOPE_TERMS) {
      expect(zhStrings.some((s) => s.includes(excluded)), `zhCN contains excluded term: ${excluded}`).toBe(false)
    }

    const allowedCjkInEn = new Set([
      en.language.switcherAria,
      en.language.switcherTooltip,
      en.language.menuTitle,
      en.language.zhCN,
      en.commandPalette.groupLanguage,
    ])
    const enStrings = collectStrings(en).filter((s) => !allowedCjkInEn.has(s))
    const stray = enStrings.filter((s) => /[\u4e00-\u9fff]/.test(s))
    expect(stray).toEqual([])
  })

  it('translates ServiceHub sidebar groups, status legend, and provider names into English', () => {
    render(
      <I18nProvider initialLocale="en">
        <TooltipProvider>
          <ServiceHub offlineLock={false} initialTab="providers" onOfflineLockChange={vi.fn()} />
        </TooltipProvider>
      </I18nProvider>,
    )

    expect(screen.getByTestId('provider-status-legend')).toHaveTextContent('Running')
    expect(screen.getByTestId('provider-status-legend')).toHaveTextContent('Enabled')
    expect(screen.getByTestId('provider-status-legend')).toHaveTextContent('Ready')
    expect(screen.getByTestId('provider-group-local_ocr')).toHaveTextContent('Local · OCR Engines')
    expect(screen.getByTestId('provider-tab-ovis_ocr3')).toHaveTextContent('OvisOCR 3.0 (Local Metal)')
    fireEvent.click(screen.getByTestId('provider-tab-ovis_ocr3'))
    expect(screen.getByTestId('model-note-OvisOCR3-GGUF')).toHaveTextContent('Local vision OCR weights (main + projector)')
  })
})

describe('Provider status dots & unified badge tones', () => {
  const base: ProviderStatus = {
    route: { state: 'disabled', label: '路由未选用' },
  }

  it('maps provider status combinations to intuitive priority dots', () => {
    expect(resolveProviderDotState({ ...base, download: { state: 'working', label: '下载中' } })).toBe('working')
    expect(resolveProviderDotState({ ...base, restriction: { state: 'blocked', label: '离线锁限制' } })).toBe('blocked')
    expect(resolveProviderDotState({ ...base, runtime: { state: 'error', label: '服务不可用' } })).toBe('error')
    expect(resolveProviderDotState({ ...base, runtime: { state: 'running', label: '运行中' } })).toBe('running')
    expect(resolveProviderDotState({
      route: { state: 'enabled', label: '路由已选用' },
      preparation: { state: 'missing', label: '未下载' },
    })).toBe('warning')
    expect(resolveProviderDotState({
      route: { state: 'enabled', label: '路由已选用' },
      preparation: { state: 'available', label: '本地已有' },
    })).toBe('enabled')
    expect(resolveProviderDotState({
      ...base,
      preparation: { state: 'configured', label: '已配置' },
    })).toBe('ready')
    expect(resolveProviderDotState({
      ...base,
      preparation: { state: 'partial', label: '部分已有' },
    })).toBe('partial')
    expect(resolveProviderDotState({
      ...base,
      preparation: { state: 'missing', label: '未下载' },
    })).toBe('missing')
    expect(resolveProviderDotState({
      ...base,
      preparation: { state: 'unconfigured', label: '未配置' },
      runtime: { state: 'stopped', label: '已停止' },
    })).toBe('inactive')
  })

  it('renders distinct semantic classes for running, enabled, ready, missing, warning, and error badges', () => {
    const { container } = render(
      <>
        <StatusBadge state="running" />
        <StatusBadge state="enabled" />
        <StatusBadge state="available" />
        <StatusBadge state="missing" />
        <StatusBadge state="partial" />
        <StatusBadge state="error" />
      </>,
    )
    expect(container.querySelector('[data-state="running"]')?.className).toContain('text-status-ok')
    expect(container.querySelector('[data-state="enabled"]')?.className).toContain('text-accent-blue')
    expect(container.querySelector('[data-state="available"]')?.className).toContain('text-status-ready')
    expect(container.querySelector('[data-state="missing"]')?.className).toContain('border-dashed')
    expect(container.querySelector('[data-state="partial"]')?.className).toContain('text-amber-text')
    expect(container.querySelector('[data-state="error"]')?.className).toContain('text-danger')
  })

  it('renders status dots and legend inside the ServiceHub provider sidebar', () => {
    render(
      <TooltipProvider>
        <ServiceHub offlineLock={false} initialTab="providers" onOfflineLockChange={vi.fn()} />
      </TooltipProvider>,
    )
    const legend = screen.getByTestId('provider-status-legend')
    expect(legend.querySelectorAll('[data-status-dot]')).toHaveLength(6)
    expect(legend).toHaveTextContent('已就绪未启用')
    expect(legend).toHaveTextContent('有缺项')
    expect(legend).toHaveTextContent('未下载')
    const mineruDot = screen.getByTestId('provider-tab-mineru_local').querySelector('[data-status-dot]')
    // In preview mode catalog files are unchecked (`unknown`), so routed MinerU shows `enabled` rather than a false warning.
    expect(mineruDot).toHaveAttribute('data-status-dot', 'enabled')
  })
})

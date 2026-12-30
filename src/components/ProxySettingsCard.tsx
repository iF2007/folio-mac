import { Check, Globe, Trash2 } from 'lucide-react'
import { useEffect, useState } from 'react'
import { StatusBadge } from '@/components/ui/badge'
import { Button } from '@/components/ui/button'
import { Input } from '@/components/ui/input'
import { LabeledInput, SectionCard } from '@/components/ui/section'
import { SegmentedControl } from '@/components/ui/segmented-control'
import { getMessages, useI18n, type Locale } from '@/lib/i18n'
import { PROXY_PASSWORD_SECRET_ID, type CustomProxyProtocol, type ProxyConfig, type ProxyMode } from '@/lib/ipc'

export interface ProxySettingsCardProps {
  proxy: ProxyConfig; passwordConfigured: boolean | undefined; saving?: boolean
  onSaveProxy: (next: ProxyConfig) => void | Promise<void>
  onSaveProxyPassword: (password: string) => void | boolean | Promise<void | boolean>
  onDeleteProxyPassword: () => void | Promise<void>
}

const PROXY_PROTOCOL_OPTIONS: ReadonlyArray<{ value: CustomProxyProtocol; label: string }> = [
  { value: 'http', label: 'HTTP' }, { value: 'socks5', label: 'SOCKS5' },
]
const STRICT_DIGITS_RE = /^\d+$/

function parseStrictPort(portRaw: string): number | null {
  const trimmed = portRaw.trim()
  if (!STRICT_DIGITS_RE.test(trimmed)) return null
  const parsed = Number.parseInt(trimmed, 10)
  return Number.isInteger(parsed) && parsed >= 1 && parsed <= 65535 ? parsed : null
}

/** Client-side mirror of backend proxy host/port validation for crisp inline feedback. */
export function validateProxyDraft(mode: ProxyMode, host: string, portRaw: string, locale: Locale = 'zh-CN'): { error: string | null; parsedPort: number } {
  const errs = getMessages(locale).proxy.errors
  const strictPort = parseStrictPort(portRaw)
  if (mode !== 'custom') return { error: null, parsedPort: strictPort ?? 7890 }
  const h = host.trim()
  if (!h) return { error: errs.hostRequired, parsedPort: 7890 }
  if (h.includes('://') || /[\s/?#@]/.test(h) || /[\u0000-\u001f\u007f]/.test(h)) {
    return { error: errs.hostInvalidChars, parsedPort: 7890 }
  }
  if (h.includes(':') || h.includes('[') || h.includes(']')) {
    const colonCount = (h.match(/:/g) ?? []).length
    const bracketedIpv6 = h.startsWith('[') && h.endsWith(']') && h.length > 2 && h.slice(1, -1).includes(':') && /^[0-9A-Fa-f:]+$/.test(h.slice(1, -1))
    const bareIpv6 = !h.includes('[') && !h.includes(']') && colonCount >= 2 && /^[0-9A-Fa-f:]+$/.test(h)
    if (!bracketedIpv6 && !bareIpv6) {
      return {
        error: colonCount === 1 || /\]:\d+$/.test(h)
          ? errs.hostHasPort
          : errs.hostInvalidFormat,
        parsedPort: 7890,
      }
    }
  }
  return strictPort === null ? { error: errs.portInvalid, parsedPort: 7890 } : { error: null, parsedPort: strictPort }
}

export function ProxySettingsCard({ proxy, passwordConfigured, saving = false, onSaveProxy, onSaveProxyPassword, onDeleteProxyPassword }: ProxySettingsCardProps) {
  const { locale, t } = useI18n()
  const p = t.proxy
  const proxyModeOptions: ReadonlyArray<{ value: ProxyMode; label: string }> = [
    { value: 'direct', label: p.modes.direct },
    { value: 'system', label: p.modes.system },
    { value: 'custom', label: p.modes.custom },
  ]
  const [mode, setMode] = useState<ProxyMode>(proxy.mode)
  const [protocol, setProtocol] = useState<CustomProxyProtocol>(proxy.protocol)
  const [host, setHost] = useState(proxy.host)
  const [portText, setPortText] = useState(String(proxy.port || 7890))
  const [username, setUsername] = useState(proxy.username ?? '')
  const [passwordDraft, setPasswordDraft] = useState('')
  const [passwordSave, setPasswordSave] = useState<'idle' | 'working' | 'error'>('idle')
  const [validationError, setValidationError] = useState<string | null>(null)

  useEffect(() => {
    setMode(proxy.mode); setProtocol(proxy.protocol); setHost(proxy.host)
    setPortText(String(proxy.port || 7890)); setUsername(proxy.username ?? ''); setValidationError(null)
  }, [proxy.mode, proxy.protocol, proxy.host, proxy.port, proxy.username])

  const normalizedUsername = username.trim() || null
  const passwordState = passwordSave !== 'idle' ? passwordSave
    : passwordConfigured === undefined ? 'unknown' : passwordConfigured ? 'saved' : 'unconfigured'
  const isDirty = mode !== proxy.mode || protocol !== proxy.protocol || host.trim() !== proxy.host.trim()
    || (parseStrictPort(portText) ?? -1) !== proxy.port || normalizedUsername !== (proxy.username?.trim() || null)

  const handleSelectMode = (nextMode: ProxyMode) => {
    setMode(nextMode); setValidationError(null)
    if (nextMode !== 'custom') {
      void onSaveProxy({ mode: nextMode, protocol, host: host.trim(), port: validateProxyDraft(nextMode, host, portText, locale).parsedPort, username: normalizedUsername })
    }
  }
  const handleApplyProxy = () => {
    const { error, parsedPort } = validateProxyDraft(mode, host, portText, locale)
    if (error) { setValidationError(error); return }
    setValidationError(null)
    void onSaveProxy({ mode, protocol, host: host.trim(), port: parsedPort, username: normalizedUsername })
  }
  const handleSavePassword = async () => {
    const trimmed = passwordDraft.trim()
    if (!trimmed || saving || passwordSave === 'working') return
    setPasswordSave('working')
    try {
      if ((await onSaveProxyPassword(trimmed)) === false) { setPasswordSave('error'); return }
      setPasswordDraft((draft) => draft.trim() === trimmed ? '' : draft)
      setPasswordSave('idle')
    } catch { setPasswordSave('error') }
  }

  return (
    <SectionCard variant="lg" testId="proxy-settings-card" className="space-y-3 p-4">
      <div className="flex flex-wrap items-center justify-between gap-3">
        <div className="flex flex-wrap items-center gap-2">
          <Globe className="h-3.5 w-3.5 text-accent-blue" aria-hidden="true" />
          <h2 className="text-xs font-semibold text-ink">{p.title}</h2>
        </div>
        <SegmentedControl value={mode} onValueChange={handleSelectMode} options={proxyModeOptions}
          ariaLabel={p.modeAria} size="sm" disabled={saving} testIdPrefix="proxy-mode" />
      </div>

      {mode === 'custom' && (
        <div className="space-y-3 rounded-md border border-hairline bg-surface-elevated p-3">
          <div className="flex flex-wrap items-center justify-between gap-2">
            <span className="text-xs font-medium text-ink">{p.protocolLabel}</span>
            <SegmentedControl value={protocol} onValueChange={(next) => { setProtocol(next); setValidationError(null) }}
              options={PROXY_PROTOCOL_OPTIONS} ariaLabel={p.protocolAria} size="sm" disabled={saving} testIdPrefix="proxy-protocol" />
          </div>

          <div className="grid items-start gap-3 sm:grid-cols-[minmax(0,1fr)_120px]">
            <LabeledInput id="proxy-host-input" label={p.hostLabel} value={host} testId="proxy-host-input"
              placeholder={p.hostPlaceholder} inputClassName="bg-surface"
              onChange={(v) => { setHost(v); if (validationError) setValidationError(null) }} />
            <div className="space-y-1.5 text-xs">
              <label htmlFor="proxy-port-input" className="flex h-5 items-center text-ink-secondary">{p.portLabel}</label>
              <Input id="proxy-port-input" type="text" inputMode="numeric" value={portText}
                onChange={(e) => { setPortText(e.target.value); if (validationError) setValidationError(null) }}
                placeholder="7890" data-testid="proxy-port-input"
                className="bg-surface font-mono tabular-nums" />
            </div>
          </div>

          <div className="grid items-start gap-3 md:grid-cols-2">
            <LabeledInput id="proxy-username-input" label={p.usernameLabel} value={username} testId="proxy-username-input"
              inputClassName="bg-surface" onChange={setUsername} />
            <div className="space-y-1.5 text-xs">
              <div className="flex h-5 items-center justify-between gap-2">
                <label htmlFor={`secret-${PROXY_PASSWORD_SECRET_ID}`} className="text-ink-secondary">{p.passwordLabel}</label>
                <StatusBadge state={passwordState} label={p.passwordStatus[passwordState]} role="status" data-testid="proxy-password-status" />
              </div>
              <div className="flex items-center gap-1.5">
                <Input id={`secret-${PROXY_PASSWORD_SECRET_ID}`} type="password" value={passwordDraft}
                  onChange={(e) => { setPasswordDraft(e.target.value); if (passwordSave === 'error') setPasswordSave('idle') }}
                  onKeyDown={(e) => { if (e.key === 'Enter') { e.preventDefault(); if (!e.nativeEvent.isComposing && e.keyCode !== 229) void handleSavePassword() } }}
                  data-testid="proxy-password-input"
                  className="min-w-0 flex-1 bg-surface font-mono" />
                <Button type="button" size="md" variant="secondary" disabled={!passwordDraft.trim() || saving || passwordSave === 'working'} data-testid="proxy-password-save" onClick={() => void handleSavePassword()}>
                  <Check className="h-3.5 w-3.5" aria-hidden="true" /><span>{p.savePassword}</span>
                </Button>
                {passwordConfigured && (
                  <Button type="button" size="icon" variant="ghost" disabled={saving || passwordSave === 'working'} data-testid="proxy-password-delete" aria-label={p.deletePasswordAria}
                    onClick={() => { setPasswordSave('idle'); void onDeleteProxyPassword() }}>
                    <Trash2 className="h-3.5 w-3.5" aria-hidden="true" />
                  </Button>
                )}
              </div>
            </div>
          </div>

          {validationError && <p role="alert" data-testid="proxy-validation-error" className="text-[11px] text-danger">{validationError}</p>}

          <div className="flex flex-wrap items-center justify-between gap-2 border-t border-hairline pt-2.5">
            <span className="text-[11px] text-ink-muted">
              {saving ? <StatusBadge state="working" label={p.savingProxy} />
                : isDirty ? <StatusBadge state="warning" label={t.common.unsavedChanges} /> : p.loopbackHint}
            </span>
            <Button type="button" size="sm" variant={isDirty ? 'default' : 'secondary'} disabled={saving} data-testid="proxy-save-btn" onClick={handleApplyProxy}>{p.saveProxy}</Button>
          </div>
        </div>
      )}
    </SectionCard>
  )
}

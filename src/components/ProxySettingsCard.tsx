import { Check, Globe, KeyRound, Trash2 } from 'lucide-react'
import { useEffect, useState } from 'react'
import { Badge } from '@/components/ui/badge'
import { Button } from '@/components/ui/button'
import { LabeledInput, SectionCard } from '@/components/ui/section'
import { SegmentedControl } from '@/components/ui/segmented-control'
import { PROXY_PASSWORD_SECRET_ID, type CustomProxyProtocol, type ProxyConfig, type ProxyMode } from '@/lib/ipc'

export interface ProxySettingsCardProps {
  proxy: ProxyConfig; passwordConfigured: boolean; saving?: boolean
  onSaveProxy: (next: ProxyConfig) => void | Promise<void>
  onSaveProxyPassword: (password: string) => void | boolean | Promise<void | boolean>
  onDeleteProxyPassword: () => void | Promise<void>
}

const PROXY_MODE_OPTIONS: ReadonlyArray<{ id: ProxyMode; label: string; hint: string }> = [
  { id: 'direct', label: '直连', hint: '不经过任何代理，忽略系统环境变量。' },
  { id: 'system', label: '系统代理', hint: '自动跟随 macOS 系统代理与环境变量设置。' },
  { id: 'custom', label: '自定义代理', hint: '统一路由在线模型 API、模型下载与 Google 翻译流量。' },
]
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
export function validateProxyDraft(mode: ProxyMode, host: string, portRaw: string): { error: string | null; parsedPort: number } {
  const strictPort = parseStrictPort(portRaw)
  if (mode !== 'custom') return { error: null, parsedPort: strictPort ?? 7890 }
  const h = host.trim()
  if (!h) return { error: '请输入代理主机地址（例如 127.0.0.1 或 proxy.example.com）。', parsedPort: 7890 }
  if (h.includes('://') || /[\s/?#@]/.test(h) || /[\u0000-\u001f\u007f]/.test(h)) {
    return { error: '主机地址格式无效，请勿包含协议前缀、路径、空格或 @ 符号。', parsedPort: 7890 }
  }
  if (h.includes(':') || h.includes('[') || h.includes(']')) {
    const colonCount = (h.match(/:/g) ?? []).length
    const bracketedIpv6 = h.startsWith('[') && h.endsWith(']') && h.length > 2 && h.slice(1, -1).includes(':') && /^[0-9A-Fa-f:]+$/.test(h.slice(1, -1))
    const bareIpv6 = !h.includes('[') && !h.includes(']') && colonCount >= 2 && /^[0-9A-Fa-f:]+$/.test(h)
    if (!bracketedIpv6 && !bareIpv6) {
      return {
        error: colonCount === 1 || /\]:\d+$/.test(h)
          ? '主机地址中请勿附带端口，请将端口号单独填写到右侧端口输入框。'
          : '代理主机地址格式无效（支持域名、IPv4 或 IPv6 字面量）。',
        parsedPort: 7890,
      }
    }
  }
  return strictPort === null ? { error: '端口必须是 1 到 65535 之间的纯整数。', parsedPort: 7890 } : { error: null, parsedPort: strictPort }
}

export function ProxySettingsCard({ proxy, passwordConfigured, saving = false, onSaveProxy, onSaveProxyPassword, onDeleteProxyPassword }: ProxySettingsCardProps) {
  const [mode, setMode] = useState<ProxyMode>(proxy.mode)
  const [protocol, setProtocol] = useState<CustomProxyProtocol>(proxy.protocol)
  const [host, setHost] = useState(proxy.host)
  const [portText, setPortText] = useState(String(proxy.port || 7890))
  const [username, setUsername] = useState(proxy.username ?? '')
  const [passwordDraft, setPasswordDraft] = useState('')
  const [savingPassword, setSavingPassword] = useState(false)
  const [validationError, setValidationError] = useState<string | null>(null)

  useEffect(() => {
    setMode(proxy.mode); setProtocol(proxy.protocol); setHost(proxy.host)
    setPortText(String(proxy.port || 7890)); setUsername(proxy.username ?? ''); setValidationError(null)
  }, [proxy.mode, proxy.protocol, proxy.host, proxy.port, proxy.username])

  const normalizedUsername = username.trim() || null
  const isDirty = mode !== proxy.mode || protocol !== proxy.protocol || host.trim() !== proxy.host.trim()
    || (parseStrictPort(portText) ?? -1) !== proxy.port || normalizedUsername !== (proxy.username?.trim() || null)
  const activeModeMeta = PROXY_MODE_OPTIONS.find((item) => item.id === mode)

  const handleSelectMode = (nextMode: ProxyMode) => {
    setMode(nextMode); setValidationError(null)
    if (nextMode !== 'custom') {
      void onSaveProxy({ mode: nextMode, protocol, host: host.trim(), port: validateProxyDraft(nextMode, host, portText).parsedPort, username: normalizedUsername })
    }
  }
  const handleApplyProxy = () => {
    const { error, parsedPort } = validateProxyDraft(mode, host, portText)
    if (error) { setValidationError(error); return }
    setValidationError(null)
    void onSaveProxy({ mode, protocol, host: host.trim(), port: parsedPort, username: normalizedUsername })
  }
  const handleSavePassword = async () => {
    const trimmed = passwordDraft.trim()
    if (!trimmed || savingPassword) return
    setSavingPassword(true)
    try { if ((await onSaveProxyPassword(trimmed)) !== false) setPasswordDraft('') } finally { setSavingPassword(false) }
  }

  return (
    <SectionCard variant="lg" testId="proxy-settings-card" className="space-y-3 p-4">
      <div className="flex flex-wrap items-start justify-between gap-3">
        <div className="space-y-1">
          <div className="flex flex-wrap items-center gap-2">
            <Globe className="h-3.5 w-3.5 text-accent-blue" aria-hidden="true" />
            <h2 className="text-xs font-semibold text-ink">应用全局代理</h2>
            <Badge tone={mode === 'custom' ? 'blue' : 'neutral'} data-testid="proxy-mode-badge">{activeModeMeta?.label}</Badge>
          </div>
          <p className="text-[11px] text-ink-muted">{activeModeMeta?.hint ?? ''}</p>
        </div>
        <SegmentedControl value={mode} onValueChange={handleSelectMode} options={PROXY_MODE_OPTIONS.map((o) => ({ value: o.id, label: o.label }))}
          ariaLabel="代理模式" size="sm" disabled={saving} testIdPrefix="proxy-mode" />
      </div>

      {mode === 'custom' && (
        <div className="space-y-3 rounded-md border border-hairline bg-surface-elevated p-3">
          <div className="flex flex-wrap items-center justify-between gap-2">
            <span className="text-xs font-medium text-ink">代理协议与地址</span>
            <SegmentedControl value={protocol} onValueChange={(next) => { setProtocol(next); setValidationError(null) }}
              options={PROXY_PROTOCOL_OPTIONS} ariaLabel="自定义代理协议" size="sm" disabled={saving} testIdPrefix="proxy-protocol" />
          </div>

          <div className="grid items-start gap-3 sm:grid-cols-[minmax(0,1fr)_120px]">
            <LabeledInput id="proxy-host-input" label="代理主机" value={host} testId="proxy-host-input"
              placeholder="127.0.0.1 或 proxy.example.com" inputClassName="bg-surface"
              onChange={(v) => { setHost(v); if (validationError) setValidationError(null) }} />
            <div className="space-y-1.5 text-xs">
              <label htmlFor="proxy-port-input" className="flex h-5 items-center text-ink-secondary">端口</label>
              <input id="proxy-port-input" type="text" inputMode="numeric" value={portText}
                onChange={(e) => { setPortText(e.target.value); if (validationError) setValidationError(null) }}
                placeholder="7890" data-testid="proxy-port-input"
                className="h-8 w-full rounded-md border border-hairline bg-surface px-2.5 font-mono text-xs text-ink tabular-nums placeholder:text-ink-muted focus:border-accent-blue focus:outline-none" />
            </div>
          </div>

          <div className="grid items-start gap-3 md:grid-cols-2">
            <LabeledInput id="proxy-username-input" label="用户名（可选）" value={username} testId="proxy-username-input"
              placeholder="无鉴权可留空" inputClassName="bg-surface" onChange={setUsername} />
            <div className="space-y-1.5 text-xs">
              <div className="flex h-5 items-center justify-between gap-2">
                <label htmlFor={`secret-${PROXY_PASSWORD_SECRET_ID}`} className="text-ink-secondary">密码（可选，加密存储）</label>
                <Badge tone={passwordConfigured ? 'ok' : 'neutral'} data-testid="proxy-password-status">
                  <KeyRound className="h-3 w-3" aria-hidden="true" /><span>{passwordConfigured ? '已存密码' : '未存密码'}</span>
                </Badge>
              </div>
              <div className="flex items-center gap-1.5">
                <input id={`secret-${PROXY_PASSWORD_SECRET_ID}`} type="password" value={passwordDraft} onChange={(e) => setPasswordDraft(e.target.value)}
                  onKeyDown={(e) => { if (e.key === 'Enter') { e.preventDefault(); if (!e.nativeEvent.isComposing && e.keyCode !== 229) void handleSavePassword() } }}
                  placeholder="写入本地安全库，不以明文保存在设置文件" data-testid="proxy-password-input"
                  className="h-8 min-w-0 flex-1 rounded-md border border-hairline bg-surface px-2.5 font-mono text-xs text-ink placeholder:text-ink-muted focus:border-accent-blue focus:outline-none" />
                <Button type="button" size="md" variant="secondary" disabled={!passwordDraft.trim() || saving || savingPassword} data-testid="proxy-password-save" onClick={() => void handleSavePassword()}>
                  <Check className="h-3.5 w-3.5" aria-hidden="true" /><span>保存密码</span>
                </Button>
                {passwordConfigured && (
                  <Button type="button" size="icon" variant="ghost" disabled={saving} data-testid="proxy-password-delete" aria-label="删除代理密码" onClick={() => void onDeleteProxyPassword()}>
                    <Trash2 className="h-3.5 w-3.5" aria-hidden="true" />
                  </Button>
                )}
              </div>
            </div>
          </div>

          {validationError && <p role="alert" data-testid="proxy-validation-error" className="text-[11px] text-danger">{validationError}</p>}

          <div className="flex flex-wrap items-center justify-between gap-2 border-t border-hairline pt-2.5">
            <span className="text-[11px] text-ink-muted">
              {isDirty ? <span className="font-medium text-amber-text">有未保存代理修改</span> : '自定义代理地址与端口立即作用于所有外部 HTTP/HTTPS 请求。'}
            </span>
            <Button type="button" size="sm" variant={isDirty ? 'default' : 'secondary'} disabled={saving} data-testid="proxy-save-btn" onClick={handleApplyProxy}>应用代理</Button>
          </div>
        </div>
      )}

      <p className="text-[11px] text-ink-muted">
        本地回环地址（<code className="font-mono text-ink-secondary">127.0.0.1</code>、<code className="font-mono text-ink-secondary">localhost</code>、<code className="font-mono text-ink-secondary">::1</code>）始终直连，不经过代理。
      </p>
    </SectionCard>
  )
}

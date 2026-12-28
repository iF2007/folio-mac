import { Check, Globe, KeyRound, Trash2 } from 'lucide-react'
import { useEffect, useState } from 'react'
import { Badge } from '@/components/ui/badge'
import { Button } from '@/components/ui/button'
import {
  PROXY_PASSWORD_SECRET_ID,
  type CustomProxyProtocol,
  type ProxyConfig,
  type ProxyMode,
} from '@/lib/ipc'

export interface ProxySettingsCardProps {
  proxy: ProxyConfig
  passwordConfigured: boolean
  saving?: boolean
  onSaveProxy: (next: ProxyConfig) => void | Promise<void>
  onSaveProxyPassword: (password: string) => void | boolean | Promise<void | boolean>
  onDeleteProxyPassword: () => void | Promise<void>
}

const PROXY_MODE_OPTIONS: ReadonlyArray<{ id: ProxyMode; label: string; hint: string }> = [
  { id: 'direct', label: '直连', hint: '不经过任何代理，忽略系统环境变量。' },
  { id: 'system', label: '系统代理', hint: '自动跟随 macOS 系统代理与环境变量设置。' },
  { id: 'custom', label: '自定义代理', hint: '统一路由在线模型 API、模型下载与 Google 翻译流量。' },
]

const PROXY_PROTOCOL_OPTIONS: ReadonlyArray<{ id: CustomProxyProtocol; label: string }> = [
  { id: 'http', label: 'HTTP' },
  { id: 'socks5', label: 'SOCKS5' },
]

const STRICT_DIGITS_RE = /^\d+$/

function parseStrictPort(portRaw: string): number | null {
  const trimmed = portRaw.trim()
  if (!STRICT_DIGITS_RE.test(trimmed)) return null
  const parsed = Number.parseInt(trimmed, 10)
  if (!Number.isInteger(parsed) || parsed < 1 || parsed > 65535) return null
  return parsed
}

function isBracketedIpv6Host(trimmedHost: string): boolean {
  if (!trimmedHost.startsWith('[') || !trimmedHost.endsWith(']')) return false
  const inner = trimmedHost.slice(1, -1)
  return inner.length > 0 && inner.includes(':') && /^[0-9A-Fa-f:]+$/.test(inner)
}

function isUnbracketedIpv6Host(trimmedHost: string): boolean {
  return (
    !trimmedHost.includes('[') &&
    !trimmedHost.includes(']') &&
    (trimmedHost.match(/:/g)?.length ?? 0) >= 2 &&
    /^[0-9A-Fa-f:]+$/.test(trimmedHost)
  )
}

/** Client-side mirror of backend proxy host/port validation for crisp inline feedback. */
export function validateProxyDraft(
  mode: ProxyMode,
  host: string,
  portRaw: string,
): { error: string | null; parsedPort: number } {
  const strictPort = parseStrictPort(portRaw)
  if (mode !== 'custom') {
    return { error: null, parsedPort: strictPort ?? 7890 }
  }

  const trimmedHost = host.trim()
  if (!trimmedHost) {
    return { error: '请输入代理主机地址（例如 127.0.0.1 或 proxy.example.com）。', parsedPort: 7890 }
  }
  if (
    trimmedHost.includes('://') ||
    /[\s/?#@]/.test(trimmedHost) ||
    /[\u0000-\u001f\u007f]/.test(trimmedHost)
  ) {
    return { error: '主机地址格式无效，请勿包含协议前缀、路径、空格或 @ 符号。', parsedPort: 7890 }
  }
  if (trimmedHost.includes(':') || trimmedHost.includes('[') || trimmedHost.includes(']')) {
    const colonCount = (trimmedHost.match(/:/g) ?? []).length
    const isValidIpv6 = isBracketedIpv6Host(trimmedHost) || isUnbracketedIpv6Host(trimmedHost)
    if (!isValidIpv6) {
      if (colonCount === 1 || /\]:\d+$/.test(trimmedHost)) {
        return {
          error: '主机地址中请勿附带端口，请将端口号单独填写到右侧端口输入框。',
          parsedPort: 7890,
        }
      }
      return {
        error: '代理主机地址格式无效（支持域名、IPv4 或 IPv6 字面量）。',
        parsedPort: 7890,
      }
    }
  }
  if (strictPort === null) {
    return { error: '端口必须是 1 到 65535 之间的纯整数。', parsedPort: 7890 }
  }
  return { error: null, parsedPort: strictPort }
}

export function ProxySettingsCard({
  proxy,
  passwordConfigured,
  saving = false,
  onSaveProxy,
  onSaveProxyPassword,
  onDeleteProxyPassword,
}: ProxySettingsCardProps) {
  const [mode, setMode] = useState<ProxyMode>(proxy.mode)
  const [protocol, setProtocol] = useState<CustomProxyProtocol>(proxy.protocol)
  const [host, setHost] = useState(proxy.host)
  const [portText, setPortText] = useState(String(proxy.port || 7890))
  const [username, setUsername] = useState(proxy.username ?? '')
  const [passwordDraft, setPasswordDraft] = useState('')
  const [savingPassword, setSavingPassword] = useState(false)
  const [validationError, setValidationError] = useState<string | null>(null)

  useEffect(() => {
    setMode(proxy.mode)
    setProtocol(proxy.protocol)
    setHost(proxy.host)
    setPortText(String(proxy.port || 7890))
    setUsername(proxy.username ?? '')
    setValidationError(null)
  }, [proxy.mode, proxy.protocol, proxy.host, proxy.port, proxy.username])

  const normalizedUsername = username.trim() || null
  const currentPort = parseStrictPort(portText)
  const isDirty =
    mode !== proxy.mode ||
    protocol !== proxy.protocol ||
    host.trim() !== proxy.host.trim() ||
    (currentPort ?? -1) !== proxy.port ||
    normalizedUsername !== (proxy.username?.trim() || null)

  function handleSelectMode(nextMode: ProxyMode) {
    setMode(nextMode)
    setValidationError(null)
    if (nextMode !== 'custom') {
      const { parsedPort } = validateProxyDraft(nextMode, host, portText)
      void onSaveProxy({
        mode: nextMode,
        protocol,
        host: host.trim(),
        port: parsedPort,
        username: normalizedUsername,
      })
    }
  }

  function handleApplyProxy() {
    const { error, parsedPort } = validateProxyDraft(mode, host, portText)
    if (error) {
      setValidationError(error)
      return
    }
    setValidationError(null)
    void onSaveProxy({
      mode,
      protocol,
      host: host.trim(),
      port: parsedPort,
      username: normalizedUsername,
    })
  }

  async function handleSavePassword() {
    const trimmed = passwordDraft.trim()
    if (!trimmed || savingPassword) return
    setSavingPassword(true)
    try {
      const ok = await onSaveProxyPassword(trimmed)
      if (ok !== false) {
        setPasswordDraft('')
      }
    } finally {
      setSavingPassword(false)
    }
  }

  const activeHint = PROXY_MODE_OPTIONS.find((item) => item.id === mode)?.hint ?? ''

  return (
    <section
      className="rounded-lg border border-hairline bg-surface p-4 space-y-3"
      data-testid="proxy-settings-card"
    >
      <div className="flex flex-wrap items-start justify-between gap-3">
        <div className="space-y-1">
          <div className="flex flex-wrap items-center gap-2">
            <Globe className="h-3.5 w-3.5 text-accent-blue" aria-hidden="true" />
            <h2 className="text-xs font-semibold text-ink">应用全局代理</h2>
            <Badge tone={mode === 'custom' ? 'blue' : 'neutral'} data-testid="proxy-mode-badge">
              {PROXY_MODE_OPTIONS.find((m) => m.id === mode)?.label}
            </Badge>
          </div>
          <p className="text-[11px] text-ink-muted">{activeHint}</p>
        </div>

        <div
          className="inline-flex flex-wrap items-center gap-1 rounded-md border border-hairline bg-canvas/70 p-0.5"
          role="group"
          aria-label="代理模式"
        >
          {PROXY_MODE_OPTIONS.map((option) => {
            const active = mode === option.id
            return (
              <Button
                key={option.id}
                type="button"
                size="sm"
                variant={active ? 'default' : 'ghost'}
                aria-pressed={active}
                disabled={saving}
                data-testid={`proxy-mode-${option.id}`}
                onClick={() => handleSelectMode(option.id)}
              >
                {option.label}
              </Button>
            )
          })}
        </div>
      </div>

      {mode === 'custom' && (
        <div className="space-y-3 rounded-md border border-hairline bg-surface-elevated p-3">
          <div className="flex flex-wrap items-center justify-between gap-2">
            <span className="text-xs font-medium text-ink">代理协议与地址</span>
            <div
              className="inline-flex items-center gap-1 rounded-md border border-hairline bg-canvas/70 p-0.5"
              role="group"
              aria-label="自定义代理协议"
            >
              {PROXY_PROTOCOL_OPTIONS.map((opt) => {
                const active = protocol === opt.id
                return (
                  <Button
                    key={opt.id}
                    type="button"
                    size="sm"
                    variant={active ? 'default' : 'ghost'}
                    aria-pressed={active}
                    disabled={saving}
                    data-testid={`proxy-protocol-${opt.id}`}
                    onClick={() => {
                      setProtocol(opt.id)
                      setValidationError(null)
                    }}
                  >
                    {opt.label}
                  </Button>
                )
              })}
            </div>
          </div>

          <div className="grid gap-3 sm:grid-cols-[minmax(0,1fr)_120px]">
            <label className="space-y-1 text-xs">
              <span className="text-ink-secondary">代理主机</span>
              <input
                type="text"
                value={host}
                onChange={(e) => {
                  setHost(e.target.value)
                  if (validationError) setValidationError(null)
                }}
                placeholder="127.0.0.1 或 proxy.example.com"
                data-testid="proxy-host-input"
                className="w-full rounded-md border border-hairline bg-surface px-2.5 py-1.5 font-mono text-xs text-ink placeholder:text-ink-muted focus:border-accent-blue focus:outline-none"
              />
            </label>

            <label className="space-y-1 text-xs">
              <span className="text-ink-secondary">端口</span>
              <input
                type="text"
                inputMode="numeric"
                value={portText}
                onChange={(e) => {
                  setPortText(e.target.value)
                  if (validationError) setValidationError(null)
                }}
                placeholder="7890"
                data-testid="proxy-port-input"
                className="w-full rounded-md border border-hairline bg-surface px-2.5 py-1.5 font-mono text-xs text-ink tabular-nums placeholder:text-ink-muted focus:border-accent-blue focus:outline-none"
              />
            </label>
          </div>

          <div className="grid gap-3 md:grid-cols-2">
            <label className="space-y-1 text-xs">
              <span className="text-ink-secondary">用户名（可选）</span>
              <input
                type="text"
                value={username}
                onChange={(e) => setUsername(e.target.value)}
                placeholder="无鉴权可留空"
                data-testid="proxy-username-input"
                className="w-full rounded-md border border-hairline bg-surface px-2.5 py-1.5 font-mono text-xs text-ink placeholder:text-ink-muted focus:border-accent-blue focus:outline-none"
              />
            </label>

            <div className="space-y-1 text-xs">
              <div className="flex items-center justify-between gap-2">
                <label htmlFor={`secret-${PROXY_PASSWORD_SECRET_ID}`} className="text-ink-secondary">
                  密码（可选，加密存储）
                </label>
                <Badge
                  tone={passwordConfigured ? 'ok' : 'neutral'}
                  data-testid="proxy-password-status"
                >
                  <KeyRound className="h-3 w-3" aria-hidden="true" />
                  <span>{passwordConfigured ? '已存密码' : '未存密码'}</span>
                </Badge>
              </div>
              <div className="flex items-center gap-1.5">
                <input
                  id={`secret-${PROXY_PASSWORD_SECRET_ID}`}
                  type="password"
                  value={passwordDraft}
                  onChange={(e) => setPasswordDraft(e.target.value)}
                  onKeyDown={(e) => {
                    if (e.key === 'Enter') {
                      e.preventDefault()
                      if (e.nativeEvent.isComposing || e.keyCode === 229) return
                      void handleSavePassword()
                    }
                  }}
                  placeholder="写入本地安全库，不以明文保存在设置文件"
                  data-testid="proxy-password-input"
                  className="min-w-0 flex-1 rounded-md border border-hairline bg-surface px-2.5 py-1.5 font-mono text-xs text-ink placeholder:text-ink-muted focus:border-accent-blue focus:outline-none"
                />
                <Button
                  type="button"
                  size="sm"
                  variant="secondary"
                  disabled={!passwordDraft.trim() || saving || savingPassword}
                  data-testid="proxy-password-save"
                  onClick={() => void handleSavePassword()}
                >
                  <Check className="h-3.5 w-3.5" aria-hidden="true" />
                  <span>保存密码</span>
                </Button>
                {passwordConfigured && (
                  <Button
                    type="button"
                    size="sm"
                    variant="ghost"
                    disabled={saving}
                    data-testid="proxy-password-delete"
                    aria-label="删除代理密码"
                    onClick={() => void onDeleteProxyPassword()}
                  >
                    <Trash2 className="h-3.5 w-3.5" aria-hidden="true" />
                  </Button>
                )}
              </div>
            </div>
          </div>

          {validationError && (
            <p role="alert" data-testid="proxy-validation-error" className="text-[11px] text-danger">
              {validationError}
            </p>
          )}

          <div className="flex flex-wrap items-center justify-between gap-2 border-t border-hairline pt-2.5">
            <span className="text-[11px] text-ink-muted">
              {isDirty ? (
                <span className="font-medium text-amber-text">有未保存代理修改</span>
              ) : (
                '自定义代理地址与端口立即作用于所有外部 HTTP/HTTPS 请求。'
              )}
            </span>
            <Button
              type="button"
              size="sm"
              variant={isDirty ? 'default' : 'secondary'}
              disabled={saving}
              data-testid="proxy-save-btn"
              onClick={handleApplyProxy}
            >
              应用代理
            </Button>
          </div>
        </div>
      )}

      <p className="text-[11px] text-ink-muted">
        本地回环地址（<code className="font-mono text-ink-secondary">127.0.0.1</code>、
        <code className="font-mono text-ink-secondary">localhost</code>、
        <code className="font-mono text-ink-secondary">::1</code>）始终直连，不经过代理。
      </p>
    </section>
  )
}

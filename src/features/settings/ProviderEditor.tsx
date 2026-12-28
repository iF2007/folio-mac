import { useEffect, useMemo, useState } from 'react'
import {
  Check,
  CheckCircle2,
  Download,
  FolderOpen,
  FolderSearch,
  KeyRound,
  Loader2,
  PlugZap,
  Plus,
  RefreshCw,
  Search,
  Trash2,
  X,
} from 'lucide-react'
import { ModelSourceSelector } from '@/components/NetworkSourceControls'
import { Badge } from '@/components/ui/badge'
import { Button } from '@/components/ui/button'
import { Switch } from '@/components/ui/switch'
import { Tooltip } from '@/components/ui/tooltip'
import { CAPABILITY_META, SERVICE_HUB_COPY } from '@/lib/copy'
import { mapPool, SETUP_DOWNLOAD_CONCURRENCY } from '@/lib/downloadPool'
import { formatModelBytes } from '@/lib/format'
import {
  ipcErrorMessage,
  isMineruModelId,
  restartMineruIfRunning,
  type CustomGatewayProtocol,
  type ModelCatalogStatus,
  type ModelSource,
  type ProviderOverride,
  type ProviderProbeDraft,
  type ProviderProfile,
} from '@/lib/ipc'
import { cn } from '@/lib/utils'

export interface ConnectionTestResult {
  ok: boolean
  text: string
  latencyMs?: number
}

export interface FileDownloadProgress {
  downloaded: number
  total?: number | null
}

export interface ModelPackDownloadProgress {
  completedFiles: number
  totalFiles: number
  downloadedBytes: number
  totalBytes: number
}

interface HeaderRow {
  key: string
  value: string
}

const FORBIDDEN_HEADER_NAMES = new Set([
  'host',
  'content-length',
  'transfer-encoding',
  'connection',
])

const VALID_HEADER_NAME_RE = /^[!#$%&'*+\-.^_`|~0-9A-Za-z]+$/

function headerMapToRows(map?: Record<string, string>): HeaderRow[] {
  if (!map) return []
  return Object.entries(map).map(([key, value]) => ({ key, value }))
}

function validateHeaderRows(rows: HeaderRow[]): {
  error: string | null
  headers: Record<string, string>
} {
  const headers: Record<string, string> = {}
  const seenLower = new Set<string>()
  for (const row of rows) {
    const key = row.key.trim()
    const val = row.value
    if (!key && !val.trim()) continue
    if (!key && val.trim()) {
      return { error: '存在已填写值但未填写名称的请求头。', headers: {} }
    }
    if (!VALID_HEADER_NAME_RE.test(key)) {
      return { error: `请求头名称「${key}」包含非法字符。`, headers: {} }
    }
    const lower = key.toLowerCase()
    if (FORBIDDEN_HEADER_NAMES.has(lower)) {
      return { error: `不允许覆盖受保护的 HTTP 请求头：${key}。`, headers: {} }
    }
    if (seenLower.has(lower)) {
      return { error: `存在重复的请求头名称（不区分大小写）：${key}。`, headers: {} }
    }
    if (/[\r\n\0]/.test(val)) {
      return { error: `请求头「${key}」的值不能包含换行符或控制字符。`, headers: {} }
    }
    seenLower.add(lower)
    headers[key] = val
  }
  return { error: null, headers }
}

function formatExtraBodyJson(extraBody?: Record<string, unknown>): string {
  if (!extraBody || Object.keys(extraBody).length === 0) return ''
  try {
    return JSON.stringify(extraBody, null, 2)
  } catch {
    return ''
  }
}

function parseExtraBodyJson(raw: string): {
  error: string | null
  value?: Record<string, unknown>
} {
  const trimmed = raw.trim()
  if (!trimmed) return { error: null, value: undefined }
  try {
    const parsed: unknown = JSON.parse(trimmed)
    if (typeof parsed !== 'object' || parsed === null || Array.isArray(parsed)) {
      return { error: '额外请求体必须是 JSON 对象（例如 {"reasoning":{"effort":"low"}}）。' }
    }
    return { error: null, value: parsed as Record<string, unknown> }
  } catch {
    return { error: '额外请求体 JSON 格式无效，请检查括号、引号与逗号。' }
  }
}

function shallowEqualStringMap(a: Record<string, string>, b: Record<string, string>): boolean {
  const aKeys = Object.keys(a)
  const bKeys = Object.keys(b)
  if (aKeys.length !== bKeys.length) return false
  for (const k of aKeys) {
    if (a[k] !== b[k]) return false
  }
  return true
}

export interface ProviderSaveFlags {
  clearThinking: boolean
  providerPin: string
  defaultModel?: string
  gatewayProtocol?: CustomGatewayProtocol
  customHeaders?: Record<string, string>
  extraBody?: Record<string, unknown>
}

export interface ProviderEditorProps {
  provider: ProviderProfile
  override?: ProviderOverride
  keyConfigured: boolean
  modelDir: string
  modelSource: ModelSource
  models: ModelCatalogStatus[]
  offlineLock: boolean
  cachedModels?: string[]
  downloadingModels?: Record<string, boolean>
  modelPackProgress?: Record<string, ModelPackDownloadProgress>
  connectionTestResult?: ConnectionTestResult | null
  testingConnection?: boolean
  onOpenModelDir?: () => void | Promise<void>
  onRevealModel?: (modelId: string) => void | Promise<void>
  onModelSourceChange: (source: ModelSource) => void
  onSaveKey: (keyId: string, value: string) => void | Promise<void>
  onDeleteKey: (keyId: string) => void | Promise<void>
  onSaveConfig: (
    providerId: string,
    baseUrl: string,
    flags: ProviderSaveFlags,
  ) => void | Promise<void>
  onFetchModels?: (
    providerId: string,
    baseUrl: string,
    apiKeyDraft?: string,
    customHeaders?: Record<string, string>,
  ) => Promise<string[]>
  onDownloadModelPack?: (
    modelId: string,
    files: ModelCatalogStatus['entry']['default_files'],
  ) => void | Promise<void>
  onCancelModelPack?: (modelId: string) => void | Promise<void>
  /** Optional fallback for standalone callers that only provide single-file download handler. */
  onDownloadModel?: (
    modelId: string,
    filename: string,
    options?: { skipRestart?: boolean },
  ) => void | boolean | Promise<void | boolean>
  onAfterModelBatchDownload?: (modelId: string) => void | Promise<void>
  onTestConnection: (
    providerId: string,
    draftBaseUrl?: string,
    draft?: ProviderProbeDraft,
  ) => void | Promise<void>
}

export function ProviderEditor({
  provider,
  override,
  keyConfigured,
  modelDir,
  modelSource,
  models,
  offlineLock,
  cachedModels,
  downloadingModels,
  modelPackProgress = {},
  connectionTestResult,
  testingConnection = false,
  onOpenModelDir,
  onRevealModel,
  onModelSourceChange,
  onSaveKey,
  onDeleteKey,
  onSaveConfig,
  onFetchModels,
  onDownloadModelPack,
  onCancelModelPack,
  onDownloadModel,
  onAfterModelBatchDownload,
  onTestConnection,
}: ProviderEditorProps) {
  const defaultBaseUrl = override?.base_url ?? provider.base_url
  const defaultClearThinking = override?.clear_thinking_enabled ?? provider.supports_clear_thinking
  const defaultProviderPin = override?.provider_pin ?? ''
  const savedDefaultModel = override?.default_model?.trim() ?? ''
  const savedGatewayProtocol: CustomGatewayProtocol =
    override?.gateway_protocol ?? 'chat_completions'
  const savedCustomHeaders = useMemo(
    () => override?.custom_headers ?? {},
    [override?.custom_headers],
  )
  const savedExtraBodyText = useMemo(
    () => formatExtraBodyJson(override?.extra_body),
    [override?.extra_body],
  )

  const [baseUrl, setBaseUrl] = useState(defaultBaseUrl)
  const [apiKeyDraft, setApiKeyDraft] = useState('')
  const [clearThinking, setClearThinking] = useState(defaultClearThinking)
  const [providerPin, setProviderPin] = useState(defaultProviderPin)
  const [defaultModel, setDefaultModel] = useState(savedDefaultModel)
  const [gatewayProtocol, setGatewayProtocol] =
    useState<CustomGatewayProtocol>(savedGatewayProtocol)
  const [headerRows, setHeaderRows] = useState<HeaderRow[]>(() =>
    headerMapToRows(override?.custom_headers),
  )
  const [extraBodyText, setExtraBodyText] = useState(savedExtraBodyText)
  const [fetchedModels, setFetchedModels] = useState<string[]>(cachedModels ?? [])
  const [modelFilter, setModelFilter] = useState('')
  const [fetchingModels, setFetchingModels] = useState(false)
  const [fetchModelsError, setFetchModelsError] = useState<string | null>(null)
  const [localDownloading, setLocalDownloading] = useState<Record<string, boolean>>({})

  useEffect(() => {
    setBaseUrl(defaultBaseUrl)
    setClearThinking(defaultClearThinking)
    setProviderPin(defaultProviderPin)
    setDefaultModel(savedDefaultModel)
    setGatewayProtocol(savedGatewayProtocol)
    setHeaderRows(headerMapToRows(savedCustomHeaders))
    setExtraBodyText(savedExtraBodyText)
  }, [
    provider.id,
    defaultBaseUrl,
    defaultClearThinking,
    defaultProviderPin,
    savedDefaultModel,
    savedGatewayProtocol,
    savedCustomHeaders,
    savedExtraBodyText,
  ])

  useEffect(() => {
    setFetchedModels(cachedModels ?? [])
    setModelFilter('')
    setFetchModelsError(null)
  }, [provider.id, cachedModels])

  const isLocal = provider.kind === 'local'
  const isCustomGateway = provider.id === 'custom_local'
  const showLocalModels = isLocal && !isCustomGateway
  const isNoKeyCloud = !isLocal && !provider.requires_api_key && !provider.secret_key_id
  const showApiKey =
    (provider.requires_api_key || Boolean(provider.secret_key_id)) &&
    provider.protocol !== 'local_mdx'
  const showAdvancedFlags =
    !isLocal && (provider.supports_clear_thinking || provider.supports_provider_pin)
  const keyId = provider.secret_key_id ?? provider.id

  const headerValidation = useMemo(
    () => (isCustomGateway ? validateHeaderRows(headerRows) : { error: null, headers: {} }),
    [isCustomGateway, headerRows],
  )
  const extraBodyValidation = useMemo(
    () => (isCustomGateway ? parseExtraBodyJson(extraBodyText) : { error: null, value: undefined }),
    [isCustomGateway, extraBodyText],
  )
  const hasValidationError = Boolean(headerValidation.error || extraBodyValidation.error)

  const isDirty =
    baseUrl.trim() !== defaultBaseUrl.trim() ||
    clearThinking !== defaultClearThinking ||
    providerPin.trim() !== defaultProviderPin.trim() ||
    (isCustomGateway &&
      (defaultModel.trim() !== savedDefaultModel.trim() ||
        gatewayProtocol !== savedGatewayProtocol ||
        !shallowEqualStringMap(headerValidation.headers, savedCustomHeaders) ||
        extraBodyText.trim() !== savedExtraBodyText.trim()))

  const filteredFetchedModels = useMemo(() => {
    const q = modelFilter.trim().toLowerCase()
    if (!q) return fetchedModels
    return fetchedModels.filter((m) => m.toLowerCase().includes(q))
  }, [fetchedModels, modelFilter])

  function submitApiKey() {
    const val = apiKeyDraft.trim()
    if (!val) return
    void onSaveKey(keyId, val)
    setApiKeyDraft('')
  }

  async function handleFetchGatewayModels() {
    if (!onFetchModels || fetchingModels) return
    if (headerValidation.error) {
      setFetchModelsError(headerValidation.error)
      return
    }
    setFetchingModels(true)
    setFetchModelsError(null)
    try {
      const customHeaders =
        Object.keys(headerValidation.headers).length > 0 ? headerValidation.headers : undefined
      const list = await onFetchModels(
        provider.id,
        baseUrl.trim(),
        apiKeyDraft.trim() || undefined,
        customHeaders,
      )
      const unique = Array.from(new Set(list.map((m) => m.trim()).filter(Boolean)))
      setFetchedModels(unique)
      if (unique.length === 0) {
        setFetchModelsError('接口连接正常，但未返回模型列表，可直接手动输入模型 ID。')
      }
    } catch (err: unknown) {
      setFetchModelsError(
        `${ipcErrorMessage(err, '拉取模型列表失败。')} 仍可直接在下方手动输入模型 ID。`,
      )
    } finally {
      setFetchingModels(false)
    }
  }

  function buildProbeDraft(): ProviderProbeDraft | undefined {
    if (!isCustomGateway) {
      return apiKeyDraft.trim() ? { api_key: apiKeyDraft.trim() } : undefined
    }
    const draft: ProviderProbeDraft = {
      gateway_protocol: gatewayProtocol,
    }
    if (apiKeyDraft.trim()) draft.api_key = apiKeyDraft.trim()
    if (defaultModel.trim()) draft.default_model = defaultModel.trim()
    if (!headerValidation.error && Object.keys(headerValidation.headers).length > 0) {
      draft.custom_headers = headerValidation.headers
    }
    if (!extraBodyValidation.error && extraBodyValidation.value) {
      draft.extra_body = extraBodyValidation.value
    }
    return draft
  }

  function startModelPackDownload(
    modelId: string,
    files: ModelCatalogStatus['entry']['default_files'],
  ) {
    if (files.length === 0) return
    if (downloadingModels?.[modelId] || localDownloading[modelId]) return
    if (onDownloadModelPack) {
      void onDownloadModelPack(modelId, files)
      return
    }
    if (!onDownloadModel) return
    setLocalDownloading((prev) => ({ ...prev, [modelId]: true }))
    void (async () => {
      let anySucceeded = false
      try {
        await mapPool(files, SETUP_DOWNLOAD_CONCURRENCY, async (file) => {
          const ok = await onDownloadModel(modelId, file.filename, { skipRestart: true })
          if (ok === false) {
            throw new Error(`下载失败：${file.filename}`)
          }
          anySucceeded = true
        })
      } catch {
        // Individual errors are surfaced by onDownloadModel.
      } finally {
        if (anySucceeded && isMineruModelId(modelId)) {
          try {
            if (onAfterModelBatchDownload) {
              await onAfterModelBatchDownload(modelId)
            } else {
              await restartMineruIfRunning()
            }
          } catch {
            // Non-fatal: model files are already saved locally.
          }
        }
        setLocalDownloading((prev) => {
          const next = { ...prev }
          delete next[modelId]
          return next
        })
      }
    })()
  }

  return (
    <div className="space-y-4" data-testid={`provider-editor-${provider.id}`}>
      {/* Section 1: Provider Overview */}
      <section
        className="rounded-lg border border-hairline bg-surface-elevated p-4 space-y-3"
        data-testid="provider-section-overview"
      >
        <div className="flex flex-wrap items-start justify-between gap-3">
          <div className="min-w-0 flex-1 space-y-1.5">
            <div className="flex flex-wrap items-center gap-2">
              <h3 className="text-sm font-semibold text-ink">{provider.name}</h3>
              <Badge tone={isLocal ? 'ok' : 'amber'}>
                {isLocal ? SERVICE_HUB_COPY.localRuntime : SERVICE_HUB_COPY.cloudProvider}
              </Badge>
              <Badge tone="neutral">{provider.protocol}</Badge>
            </div>
            <p className="text-xs leading-relaxed text-ink-secondary">{provider.notes}</p>
          </div>

          <div className="flex shrink-0 flex-wrap items-center gap-2">
            {showApiKey && (
              <Badge tone={keyConfigured ? 'ok' : 'neutral'}>
                <KeyRound className="h-3 w-3" aria-hidden="true" />
                <span>
                  {keyConfigured ? SERVICE_HUB_COPY.keyConfigured : SERVICE_HUB_COPY.keyMissing}
                </span>
              </Badge>
            )}
            {isNoKeyCloud && (
              <Badge tone="ok" data-testid="provider-no-key-badge">
                <CheckCircle2 className="h-3 w-3" aria-hidden="true" />
                <span>免 Key · 已就绪</span>
              </Badge>
            )}
            <Button
              size="sm"
              variant="secondary"
              disabled={testingConnection || (isCustomGateway && hasValidationError)}
              onClick={() => void onTestConnection(provider.id, baseUrl, buildProbeDraft())}
            >
              {testingConnection ? (
                <Loader2 className="h-3.5 w-3.5 animate-spin" aria-hidden="true" />
              ) : (
                <PlugZap className="h-3.5 w-3.5" aria-hidden="true" />
              )}
              <span>{SERVICE_HUB_COPY.testConnection}</span>
            </Button>
          </div>
        </div>

        {provider.capabilities.length > 0 && (
          <div className="flex flex-wrap items-center gap-1.5 border-t border-hairline/70 pt-2.5">
            <span className="text-[11px] font-medium text-ink-muted">支持能力</span>
            {provider.capabilities.map((cap) => (
              <span
                key={cap}
                className="rounded-md border border-hairline bg-surface px-2 py-0.5 text-[11px] text-ink-secondary"
              >
                {CAPABILITY_META[cap]?.label ?? cap}
              </span>
            ))}
          </div>
        )}

        {connectionTestResult && (
          <div
            role="status"
            data-testid="connection-test-result"
            className={cn(
              'flex flex-wrap items-center justify-between gap-2 rounded-md border px-3 py-1.5 text-[11px]',
              connectionTestResult.ok
                ? 'border-status-ok/35 bg-status-ok/10 text-status-ok'
                : 'border-amber-highlight/40 bg-amber-soft text-amber-text',
            )}
          >
            <span>{connectionTestResult.text}</span>
            {typeof connectionTestResult.latencyMs === 'number' && (
              <span className="font-mono tabular-nums">{connectionTestResult.latencyMs} ms</span>
            )}
          </div>
        )}
      </section>

      {/* Section 2: Connection & Credentials */}
      <section
        className="rounded-lg border border-hairline bg-surface-elevated p-4 space-y-3"
        data-testid="provider-section-connection"
      >
        <div className="flex flex-wrap items-baseline justify-between gap-2">
          <h4 className="text-xs font-semibold text-ink">连接与凭据</h4>
          <span className="text-[11px] text-ink-muted">
            {isNoKeyCloud
              ? SERVICE_HUB_COPY.noKeyRequired
              : showApiKey
                ? 'API Key 仅加密保存在本机安全库'
                : '按默认接口地址连接本地服务'}
          </span>
        </div>

        <div className="grid gap-3 xl:grid-cols-2">
          <label className="space-y-1 text-xs">
            <span className="block text-ink-secondary">{SERVICE_HUB_COPY.baseUrlLabel}</span>
            <input
              type="text"
              value={baseUrl}
              onChange={(e) => setBaseUrl(e.target.value)}
              className="w-full rounded-md border border-hairline bg-surface px-2.5 py-1.5 font-mono text-xs text-ink focus:border-accent-blue focus:outline-none"
            />
          </label>

          {showApiKey && (
            <div className="space-y-1 text-xs">
              <label htmlFor={`api-key-${provider.id}`} className="block text-ink-secondary">
                API Key
              </label>
              <div className="flex items-center gap-2">
                <input
                  id={`api-key-${provider.id}`}
                  type="password"
                  value={apiKeyDraft}
                  onChange={(e) => setApiKeyDraft(e.target.value)}
                  onKeyDown={(e) => {
                    if (e.key === 'Enter') {
                      e.preventDefault()
                      if (e.nativeEvent.isComposing || e.keyCode === 229) return
                      submitApiKey()
                    }
                  }}
                  placeholder={SERVICE_HUB_COPY.apiKeyPlaceholder}
                  className="min-w-0 flex-1 rounded-md border border-hairline bg-surface px-2.5 py-1.5 font-mono text-xs text-ink placeholder:text-ink-muted focus:border-accent-blue focus:outline-none"
                />
                <Button
                  size="sm"
                  variant="default"
                  disabled={!apiKeyDraft.trim()}
                  onClick={submitApiKey}
                >
                  <Check className="h-3.5 w-3.5" aria-hidden="true" />
                  <span>{SERVICE_HUB_COPY.saveKey}</span>
                </Button>
                {keyConfigured && (
                  <Button size="sm" variant="ghost" onClick={() => void onDeleteKey(keyId)}>
                    <Trash2 className="h-3.5 w-3.5" aria-hidden="true" />
                    <span>{SERVICE_HUB_COPY.deleteKey}</span>
                  </Button>
                )}
              </div>
            </div>
          )}

          {isNoKeyCloud && (
            <div
              className="flex items-center gap-2 rounded-md border border-status-ok/30 bg-status-ok/10 px-3 py-2 text-xs text-status-ok xl:self-end"
              data-testid="provider-no-key-notice"
            >
              <CheckCircle2 className="h-4 w-4 shrink-0" aria-hidden="true" />
              <span>{SERVICE_HUB_COPY.noKeyRequired}</span>
            </div>
          )}
        </div>
      </section>

      {/* Section 3: Custom Gateway Protocol, Model, Headers & Extra Body (custom_local only) */}
      {isCustomGateway && (
        <>
          <section
            className="rounded-lg border border-hairline bg-surface-elevated p-4 space-y-3"
            data-testid="provider-section-custom-protocol"
          >
            <div className="space-y-0.5">
              <h4 className="text-xs font-semibold text-ink">
                {SERVICE_HUB_COPY.customGatewayProtocolLabel}
              </h4>
              <p className="text-[11px] text-ink-muted">
                {SERVICE_HUB_COPY.customGatewayProtocolHint}
              </p>
            </div>
            <div className="grid gap-2 sm:grid-cols-2" role="radiogroup" aria-label={SERVICE_HUB_COPY.customGatewayProtocolLabel}>
              {(
                [
                  {
                    id: 'chat_completions' as const,
                    label: 'Chat Completions',
                    endpoint: '/chat/completions',
                  },
                  {
                    id: 'responses' as const,
                    label: 'Responses',
                    endpoint: '/responses',
                  },
                ] as const
              ).map((opt) => {
                const active = gatewayProtocol === opt.id
                return (
                  <button
                    key={opt.id}
                    type="button"
                    role="radio"
                    aria-checked={active}
                    data-testid={`custom-gateway-protocol-${opt.id}`}
                    onClick={() => setGatewayProtocol(opt.id)}
                    className={cn(
                      'flex cursor-pointer items-center justify-between gap-2 rounded-md border px-3 py-2 text-left transition-colors focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-accent-blue',
                      active
                        ? 'border-selected-border bg-selected-bg ring-1 ring-selected-ring'
                        : 'border-hairline bg-surface hover:border-ink-muted',
                    )}
                  >
                    <span className="min-w-0 space-y-0.5">
                      <span
                        className={cn(
                          'block text-xs',
                          active ? 'font-semibold text-selected-ink' : 'font-medium text-ink',
                        )}
                      >
                        {opt.label}
                      </span>
                      <span className="block font-mono text-[11px] text-ink-muted">
                        {opt.endpoint}
                      </span>
                    </span>
                    {active && (
                      <Check
                        className="h-3.5 w-3.5 shrink-0 text-selected-ink"
                        aria-hidden="true"
                      />
                    )}
                  </button>
                )
              })}
            </div>
          </section>

          <section
            className="rounded-lg border border-hairline bg-surface-elevated p-4 space-y-3"
            data-testid="provider-section-custom-model"
          >
          <div className="flex flex-wrap items-center justify-between gap-2">
            <div className="space-y-0.5">
              <div className="flex flex-wrap items-center gap-2">
                <h4 className="text-xs font-semibold text-ink">
                  {SERVICE_HUB_COPY.customGatewayModelTitle}
                </h4>
                {fetchedModels.length > 0 && (
                  <Badge tone="blue" data-testid="custom-gateway-model-count">
                    已拉取 {fetchedModels.length} 个模型
                  </Badge>
                )}
              </div>
              <p className="text-[11px] text-ink-muted">
                从网关拉取模型列表后点选，或直接手动填写任意模型 ID；保存后自动同步给使用该网关的路由。
              </p>
            </div>

            <Button
              size="sm"
              variant="secondary"
              disabled={fetchingModels || !onFetchModels}
              data-testid="custom-gateway-fetch-models"
              onClick={() => void handleFetchGatewayModels()}
            >
              {fetchingModels ? (
                <Loader2 className="h-3.5 w-3.5 animate-spin" aria-hidden="true" />
              ) : (
                <RefreshCw className="h-3.5 w-3.5" aria-hidden="true" />
              )}
              <span>{SERVICE_HUB_COPY.fetchModelList}</span>
            </Button>
          </div>

          {fetchModelsError && (
            <div
              role="alert"
              data-testid="custom-gateway-fetch-error"
              className="rounded-md border border-amber-highlight/40 bg-amber-soft px-3 py-2 text-[11px] text-amber-text"
            >
              {fetchModelsError}
            </div>
          )}

          <label className="block space-y-1 text-xs">
            <span className="block text-ink-secondary">{SERVICE_HUB_COPY.customModelIdLabel}</span>
            <input
              type="text"
              value={defaultModel}
              onChange={(e) => setDefaultModel(e.target.value)}
              placeholder={SERVICE_HUB_COPY.customModelIdPlaceholder}
              aria-label="自定义网关模型 ID"
              data-testid="custom-gateway-model-input"
              className="w-full rounded-md border border-hairline bg-surface px-2.5 py-1.5 font-mono text-xs text-ink placeholder:text-ink-muted focus:border-accent-blue focus:outline-none"
            />
          </label>

          {fetchedModels.length > 0 && (
            <div className="space-y-2 rounded-md border border-hairline bg-surface p-2.5">
              <div className="relative">
                <Search
                  className="pointer-events-none absolute left-2.5 top-1/2 h-3.5 w-3.5 -translate-y-1/2 text-ink-muted"
                  aria-hidden="true"
                />
                <input
                  type="search"
                  value={modelFilter}
                  onChange={(e) => setModelFilter(e.target.value)}
                  placeholder="筛选已拉取的模型…"
                  aria-label="筛选已拉取模型"
                  data-testid="custom-gateway-model-filter"
                  className="h-7 w-full rounded-md border border-hairline bg-canvas pl-8 pr-2 text-xs text-ink placeholder:text-ink-muted focus:border-accent-blue focus:outline-none"
                />
              </div>

              <div
                role="listbox"
                aria-label="已拉取模型列表"
                data-testid="custom-gateway-model-list"
                className="folio-scroll max-h-44 space-y-1 overflow-y-auto pr-0.5"
              >
                {filteredFetchedModels.length > 0 ? (
                  filteredFetchedModels.map((modelId) => {
                    const selected = defaultModel.trim() === modelId
                    return (
                      <button
                        key={modelId}
                        type="button"
                        role="option"
                        aria-selected={selected}
                        data-testid={`custom-gateway-model-option-${modelId}`}
                        onClick={() => setDefaultModel(modelId)}
                        className={cn(
                          'flex w-full cursor-pointer items-center justify-between gap-2 rounded-md border px-2.5 py-1.5 text-left font-mono text-xs transition-colors focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-accent-blue',
                          selected
                            ? 'border-selected-border bg-selected-bg font-semibold text-selected-ink'
                            : 'border-transparent text-ink-secondary hover:bg-surface-elevated hover:text-ink',
                        )}
                      >
                        <span className="min-w-0 truncate">{modelId}</span>
                        {selected && (
                          <Check
                            className="h-3.5 w-3.5 shrink-0 text-selected-ink"
                            aria-hidden="true"
                          />
                        )}
                      </button>
                    )
                  })
                ) : (
                  <p className="px-2 py-3 text-center text-[11px] text-ink-muted">
                    无匹配模型，可在上方输入框直接手动输入。
                  </p>
                )}
              </div>
            </div>
          )}
        </section>

          <section
            className="rounded-lg border border-hairline bg-surface-elevated p-4 space-y-3"
            data-testid="custom-gateway-headers-section"
          >
            <div className="flex flex-wrap items-center justify-between gap-2">
              <div className="space-y-0.5">
                <h4 className="text-xs font-semibold text-ink">
                  {SERVICE_HUB_COPY.customGatewayHeadersTitle}
                </h4>
                <p className="text-[11px] text-ink-muted">
                  {SERVICE_HUB_COPY.customGatewayHeadersHint}
                </p>
              </div>
              <Button
                size="sm"
                variant="secondary"
                data-testid="custom-gateway-add-header"
                onClick={() => setHeaderRows((prev) => [...prev, { key: '', value: '' }])}
              >
                <Plus className="h-3.5 w-3.5" aria-hidden="true" />
                <span>{SERVICE_HUB_COPY.customGatewayAddHeader}</span>
              </Button>
            </div>

            {headerRows.length > 0 && (
              <div className="space-y-2">
                {headerRows.map((row, idx) => (
                  <div key={idx} className="grid grid-cols-[minmax(0,1fr)_minmax(0,1.2fr)_auto] items-center gap-2">
                    <input
                      type="text"
                      value={row.key}
                      onChange={(e) =>
                        setHeaderRows((prev) =>
                          prev.map((r, i) => (i === idx ? { ...r, key: e.target.value } : r)),
                        )
                      }
                      placeholder="例如：X-Custom-Auth"
                      aria-label={`请求头名称 ${idx + 1}`}
                      data-testid={`custom-gateway-header-key-${idx}`}
                      className="w-full rounded-md border border-hairline bg-surface px-2.5 py-1.5 font-mono text-xs text-ink placeholder:text-ink-muted focus:border-accent-blue focus:outline-none"
                    />
                    <input
                      type="text"
                      value={row.value}
                      onChange={(e) =>
                        setHeaderRows((prev) =>
                          prev.map((r, i) => (i === idx ? { ...r, value: e.target.value } : r)),
                        )
                      }
                      placeholder="输入请求头值"
                      aria-label={`请求头值 ${idx + 1}`}
                      data-testid={`custom-gateway-header-val-${idx}`}
                      className="w-full rounded-md border border-hairline bg-surface px-2.5 py-1.5 font-mono text-xs text-ink placeholder:text-ink-muted focus:border-accent-blue focus:outline-none"
                    />
                    <Button
                      size="sm"
                      variant="ghost"
                      aria-label={`删除请求头 ${idx + 1}`}
                      data-testid={`custom-gateway-header-remove-${idx}`}
                      onClick={() =>
                        setHeaderRows((prev) => prev.filter((_, i) => i !== idx))
                      }
                    >
                      <Trash2 className="h-3.5 w-3.5" aria-hidden="true" />
                    </Button>
                  </div>
                ))}
              </div>
            )}

            {headerValidation.error && (
              <p
                role="alert"
                data-testid="custom-gateway-headers-error"
                className="text-[11px] text-status-warn"
              >
                {headerValidation.error}
              </p>
            )}
          </section>

          <section
            className="rounded-lg border border-hairline bg-surface-elevated p-4 space-y-2.5"
            data-testid="custom-gateway-extra-body-section"
          >
            <div className="space-y-0.5">
              <h4 className="text-xs font-semibold text-ink">
                {SERVICE_HUB_COPY.customGatewayExtraBodyTitle}
              </h4>
              <p className="text-[11px] text-ink-muted">
                {SERVICE_HUB_COPY.customGatewayExtraBodyHint}
              </p>
            </div>
            <textarea
              rows={4}
              value={extraBodyText}
              onChange={(e) => setExtraBodyText(e.target.value)}
              placeholder='{"reasoning": {"effort": "low"}}'
              aria-label={SERVICE_HUB_COPY.customGatewayExtraBodyTitle}
              data-testid="custom-gateway-extra-body-input"
              className="w-full rounded-md border border-hairline bg-surface px-2.5 py-2 font-mono text-xs text-ink placeholder:text-ink-muted focus:border-accent-blue focus:outline-none"
            />
            {extraBodyValidation.error && (
              <p
                role="alert"
                data-testid="custom-gateway-extra-body-error"
                className="text-[11px] text-status-warn"
              >
                {extraBodyValidation.error}
              </p>
            )}
          </section>
        </>
      )}

      {/* Section 4: Local Models & Downloads (local runtimes except custom_local) */}
      {showLocalModels && (
        <section
          className="rounded-lg border border-hairline bg-surface-elevated p-4 space-y-3.5"
          data-testid="provider-section-models"
        >
          <div className="flex flex-wrap items-baseline justify-between gap-2">
            <h4 className="text-xs font-semibold text-ink">本地模型与下载</h4>
            <span className="text-[11px] text-ink-muted">
              按模型包统一管理，所选源下载失败时不自动跨源回退
            </span>
          </div>

          {/* Read-only Default Download Path */}
          <div className="space-y-1 text-xs">
            <span className="block text-ink-secondary">
              {SERVICE_HUB_COPY.modelDirReadonlyLabel}
            </span>
            <div className="flex flex-wrap items-center gap-2">
              <Tooltip content={modelDir} side="top" className="min-w-0 flex-1">
                <div
                  data-testid="model-dir-readonly"
                  className="w-full min-w-0 truncate rounded-md border border-hairline bg-surface/80 px-2.5 py-1.5 font-mono text-xs text-ink-secondary select-all"
                >
                  {modelDir}
                </div>
              </Tooltip>
              {onOpenModelDir && (
                <Tooltip content="在 Finder 中打开默认模型目录" side="top">
                  <Button
                    size="sm"
                    variant="secondary"
                    aria-label="打开模型目录"
                    onClick={() => void onOpenModelDir()}
                  >
                    <FolderOpen className="h-3.5 w-3.5" aria-hidden="true" />
                    <span>打开目录</span>
                  </Button>
                </Tooltip>
              )}
            </div>
          </div>

          {/* Download Source Selector (Hugging Face -> hf-mirror -> ModelScope) */}
          <div className="border-t border-hairline/70 pt-3">
            <ModelSourceSelector
              value={modelSource}
              onChange={onModelSourceChange}
              layout="between"
              testIdPrefix="model-source"
              showHint
            />
          </div>

          {/* Package-Level Model Cards (zero individual filenames) */}
          {models.length > 0 ? (
            <div className="space-y-2.5">
              {models.map((item) => {
                const sizeLabel = item.entry.total_size_bytes
                  ? formatModelBytes(item.entry.total_size_bytes)
                  : null
                const files = item.entry.default_files
                const missingModelscopeRepo =
                  modelSource === 'modelscope' && !item.entry.modelscope_repo
                const isDownloading =
                  Boolean(downloadingModels?.[item.entry.id]) ||
                  Boolean(localDownloading[item.entry.id])
                const packProgress = modelPackProgress[item.entry.id]
                const progressPct =
                  packProgress && packProgress.totalBytes > 0
                    ? Math.min(
                        100,
                        Math.round((packProgress.downloadedBytes / packProgress.totalBytes) * 100),
                      )
                    : null
                const sourceRepo =
                  modelSource === 'modelscope'
                    ? (item.entry.modelscope_repo ?? 'ModelScope 暂无对应仓库')
                    : item.entry.hf_repo

                return (
                  <div
                    key={item.entry.id}
                    data-testid={`model-pack-card-${item.entry.id}`}
                    className="rounded-md border border-hairline bg-surface px-3.5 py-3 text-xs space-y-2"
                  >
                    <div className="flex flex-wrap items-start justify-between gap-2.5">
                      <div className="min-w-0 flex-1 space-y-1">
                        <div className="flex flex-wrap items-center gap-2">
                          <span className="font-medium text-ink">{item.entry.display_name}</span>
                          <Badge tone={item.installed ? 'ok' : 'neutral'}>
                            {item.installed
                              ? SERVICE_HUB_COPY.installed
                              : SERVICE_HUB_COPY.notInstalled}
                          </Badge>
                          {sizeLabel && (
                            <span className="text-[11px] text-ink-muted tabular-nums">
                              {sizeLabel}
                            </span>
                          )}
                        </div>
                        <p className="truncate font-mono text-[11px] text-ink-muted">
                          {sourceRepo}
                          {files.length === 0 ? ' · 暂无预置下载包' : ''}
                        </p>
                        {item.entry.notes && (
                          <p className="text-[11px] leading-relaxed text-ink-secondary">
                            {item.entry.notes}
                          </p>
                        )}
                      </div>

                      <div className="flex shrink-0 flex-wrap items-center gap-1.5">
                        {item.installed && (
                          <Tooltip content="在 Finder 中高亮定位该模型目录" side="top">
                            <Button
                              size="sm"
                              variant="secondary"
                              aria-label={`${SERVICE_HUB_COPY.revealInFinder} ${item.entry.display_name}`}
                              data-testid={`reveal-model-${item.entry.id}`}
                              onClick={() => void onRevealModel?.(item.entry.id)}
                            >
                              <FolderSearch className="h-3.5 w-3.5" aria-hidden="true" />
                              <span>{SERVICE_HUB_COPY.revealInFinder}</span>
                            </Button>
                          </Tooltip>
                        )}

                        {files.length === 0 ? (
                          !item.installed && (
                            <Tooltip content="暂无预置下载包" side="top">
                              <span className="inline-flex">
                                <Button
                                  size="sm"
                                  variant="secondary"
                                  disabled
                                  aria-label={`下载模型 ${item.entry.display_name}`}
                                >
                                  <Download className="h-3.5 w-3.5" aria-hidden="true" />
                                  <span>{SERVICE_HUB_COPY.downloadModel}</span>
                                </Button>
                              </span>
                            </Tooltip>
                          )
                        ) : (
                          <>
                            {isDownloading && onCancelModelPack && (
                              <Button
                                size="sm"
                                variant="ghost"
                                aria-label={`取消下载 ${item.entry.display_name}`}
                                data-testid={`cancel-download-${item.entry.id}`}
                                onClick={() => void onCancelModelPack(item.entry.id)}
                              >
                                <X className="h-3.5 w-3.5" aria-hidden="true" />
                                <span>{SERVICE_HUB_COPY.cancelDownload}</span>
                              </Button>
                            )}
                            <Button
                              size="sm"
                              variant={item.installed && !isDownloading ? 'ghost' : 'secondary'}
                              disabled={
                                modelSource === 'local' ||
                                offlineLock ||
                                missingModelscopeRepo ||
                                isDownloading
                              }
                              aria-label={`下载模型 ${item.entry.display_name}`}
                              data-testid={`download-model-pack-${item.entry.id}`}
                              onClick={() => startModelPackDownload(item.entry.id, files)}
                            >
                              {isDownloading ? (
                                <Loader2 className="h-3.5 w-3.5 animate-spin" aria-hidden="true" />
                              ) : (
                                <Download className="h-3.5 w-3.5" aria-hidden="true" />
                              )}
                              <span>
                                {isDownloading
                                  ? '下载中…'
                                  : item.installed
                                    ? '重新校验'
                                    : SERVICE_HUB_COPY.downloadModel}
                              </span>
                            </Button>
                          </>
                        )}
                      </div>
                    </div>

                    {isDownloading && (
                      <div
                        data-testid={`model-pack-progress-${item.entry.id}`}
                        className="space-y-1.5 rounded-md border border-accent-blue/30 bg-accent-blue-soft px-2.5 py-2 text-[11px]"
                      >
                        <div className="flex flex-wrap items-center justify-between gap-2 text-accent-blue">
                          <span className="inline-flex items-center gap-1.5 font-medium tabular-nums">
                            <Loader2 className="h-3 w-3 animate-spin" aria-hidden="true" />
                            <span>
                              {packProgress && packProgress.totalFiles > 1
                                ? `正在下载模型包（${packProgress.completedFiles} / ${packProgress.totalFiles}）`
                                : '正在下载模型包'}
                            </span>
                          </span>
                          <span className="font-mono tabular-nums">
                            {packProgress
                              ? `${formatModelBytes(packProgress.downloadedBytes)}${
                                  packProgress.totalBytes > 0
                                    ? ` / ${formatModelBytes(packProgress.totalBytes)}`
                                    : ''
                                }${progressPct !== null ? ` (${progressPct}%)` : ''}`
                              : '准备中…'}
                          </span>
                        </div>
                        {progressPct !== null && (
                          <div className="h-1.5 w-full overflow-hidden rounded-full bg-surface">
                            <div
                              className="h-full bg-accent-blue transition-all"
                              style={{ width: `${progressPct}%` }}
                            />
                          </div>
                        )}
                      </div>
                    )}

                    {missingModelscopeRepo && (
                      <div
                        role="alert"
                        data-testid={`modelscope-missing-${item.entry.id}`}
                        className="rounded border border-amber-highlight/35 bg-amber-soft px-2.5 py-1.5 text-[11px] text-amber-text"
                      >
                        {SERVICE_HUB_COPY.modelscopeMissingRepo}
                      </div>
                    )}
                  </div>
                )
              })}
            </div>
          ) : (
            <p className="text-[11px] text-ink-muted">
              当前运行时无绑定预置下载包，请按服务地址连接本机已有实例或导入本地资源。
            </p>
          )}
        </section>
      )}

      {/* Section 5: Provider-Specific Advanced Protocol Parameters */}
      {showAdvancedFlags && (
        <section
          className="rounded-lg border border-hairline bg-surface-elevated p-4 space-y-3"
          data-testid="provider-section-advanced"
        >
          <h4 className="text-xs font-semibold text-ink">高级协议参数</h4>

          {provider.supports_clear_thinking && (
            <div className="flex items-center justify-between gap-3">
              <div className="space-y-0.5">
                <p className="text-xs font-medium text-ink">
                  {SERVICE_HUB_COPY.clearThinkingLabel}
                </p>
                <p className="text-[11px] text-ink-secondary">
                  {SERVICE_HUB_COPY.clearThinkingHint}
                </p>
              </div>
              <Switch
                aria-label={SERVICE_HUB_COPY.clearThinkingLabel}
                checked={clearThinking}
                onCheckedChange={setClearThinking}
              />
            </div>
          )}

          {provider.supports_provider_pin && (
            <label className="block space-y-1 text-xs">
              <span className="block text-ink-secondary">{SERVICE_HUB_COPY.providerPinLabel}</span>
              <input
                type="text"
                value={providerPin}
                onChange={(e) => setProviderPin(e.target.value)}
                placeholder={SERVICE_HUB_COPY.providerPinPlaceholder}
                className="w-full rounded-md border border-hairline bg-surface px-2.5 py-1.5 text-xs text-ink placeholder:text-ink-muted focus:border-accent-blue focus:outline-none"
              />
            </label>
          )}
        </section>
      )}

      {/* Section 6: Unified Save Action Bar */}
      <footer
        className="flex flex-wrap items-center justify-between gap-2 rounded-lg border border-hairline bg-surface px-4 py-3"
        data-testid="provider-section-footer"
      >
        <span className="text-[11px] text-ink-muted tabular-nums">
          {isDirty ? (
            <span className="font-medium text-amber-text">有未保存修改 · 点击右侧保存生效</span>
          ) : isCustomGateway ? (
            'API Key 可选；保存接口地址与默认模型 ID 后即可生效。'
          ) : isNoKeyCloud ? (
            '免 API Key 云端翻译，保存接口地址后即可测试连接。'
          ) : isLocal ? (
            `预计统一内存：${(provider.estimated_memory_mb / 1024).toFixed(2)} GB`
          ) : (
            `协议：${provider.protocol}`
          )}
        </span>
        <Button
          size="sm"
          variant={isDirty ? 'default' : 'secondary'}
          disabled={isCustomGateway && hasValidationError}
          onClick={() =>
            onSaveConfig(provider.id, baseUrl.trim(), {
              clearThinking,
              providerPin: providerPin.trim(),
              ...(isCustomGateway
                ? {
                    defaultModel: defaultModel.trim(),
                    gatewayProtocol,
                    customHeaders: headerValidation.headers,
                    extraBody: extraBodyValidation.value,
                  }
                : {}),
            })
          }
        >
          {SERVICE_HUB_COPY.saveConfig}
        </Button>
      </footer>
    </div>
  )
}

import { useEffect, useMemo, useRef, useState, type ReactNode } from 'react'
import { Check, Download, FolderOpen, KeyRound, Loader2, Play, PlugZap, Plus, RefreshCw, Square, Trash2, X } from 'lucide-react'
import { ModelSourceSelector } from '@/components/NetworkSourceControls'
import { Badge } from '@/components/ui/badge'
import { Button } from '@/components/ui/button'
import { ConfirmDialog } from '@/components/ui/dialog'
import { InfoHint } from '@/components/ui/info-hint'
import { SegmentedControl } from '@/components/ui/segmented-control'
import { Select } from '@/components/ui/select'
import { Switch } from '@/components/ui/switch'
import { Tooltip } from '@/components/ui/tooltip'
import { CAPABILITY_SHORT_LABELS, LOCAL_MODEL_PREP_HINTS, MODEL_VARIANT_HINTS, REASONING_LEVEL_META, SERVICE_HUB_COPY } from '@/lib/copy'
import { formatModelBytes } from '@/lib/format'
import {
  isCustomCloudGatewayId, isMineruModelId, OVIS_OCR3_MODEL_HUB_ID, REASONING_LEVELS, restartMineruIfRunning,
  type CapabilityId, type CustomCloudGateway, type CustomGatewayProtocol, type MinerUHealthStatus,
  type ModelCatalogStatus, type ModelSource, type ProviderOverride, type ProviderProfile,
  type ProviderProtocol, type ReasoningLevel,
} from '@/lib/ipc'
import { CustomCloudGatewayFields, type CustomCloudWireProtocol } from './CustomCloudGatewayFields'
import { DEFAULT_MODEL_DIR } from './defaults'
import { useModelBatchDownload, type FileDownloadProgress, type ModelBatchProgress } from './useModelBatchDownload'

export type { FileDownloadProgress, ModelBatchProgress }

export interface ConnectionTestResult { ok: boolean; text: string; latencyMs?: number; models?: string[] }

export interface SaveProviderConfigPayload {
  clearThinking: boolean
  providerPin: string
  apiProtocol?: CustomGatewayProtocol
  defaultModel?: string
  customHeaders?: Record<string, string>
  extraBody?: Record<string, unknown> | null
  reasoningLevel?: ReasoningLevel | null
  customCloudGateway?: CustomCloudGateway
}

export interface TestConnectionDraftOptions {
  apiProtocol?: CustomGatewayProtocol | null
  customHeaders?: Record<string, string> | null
  extraBody?: Record<string, unknown> | null
}

export interface ProviderEditorProps {
  provider: ProviderProfile
  override?: ProviderOverride
  customCloudGateway?: CustomCloudGateway
  keyConfigured: boolean
  modelDir: string
  modelSource: ModelSource
  models: ModelCatalogStatus[]
  offlineLock: boolean
  activeDownloads?: Record<string, boolean>
  downloadProgress?: Record<string, FileDownloadProgress>
  downloadingAllModels?: Record<string, boolean>
  batchDownloadProgress?: Record<string, ModelBatchProgress>
  connectionTestResult?: ConnectionTestResult | null
  testingConnection?: boolean
  mineruHealth?: MinerUHealthStatus | null
  mineruBusy?: boolean
  onMineruAction?: (action: 'check' | 'start' | 'stop') => void | Promise<void>
  onDeleteCustomCloudGateway?: (gatewayId: string) => void | Promise<void>
  onOpenModelDir?: () => void | Promise<void>
  onRevealModelInFinder?: (modelId: string) => void | Promise<void>
  onModelSourceChange: (source: ModelSource) => void
  onSaveKey: (keyId: string, value: string) => void | boolean | Promise<void | boolean>
  onDeleteKey: (keyId: string) => void | Promise<void>
  onSaveConfig: (providerId: string, baseUrl: string, flags: SaveProviderConfigPayload) => void | Promise<void>
  onDownloadModel: (modelId: string, filename: string, options?: { skipRestart?: boolean; force?: boolean }) => void | boolean | Promise<void | boolean>
  onDownloadAllModels?: (modelId: string, files: ModelCatalogStatus['entry']['default_files'], options?: { force?: boolean }) => void | Promise<void>
  onRedownloadModel?: (model: ModelCatalogStatus) => void | Promise<void>
  onDeleteModel?: (model: ModelCatalogStatus) => void | Promise<void>
  deletingModels?: Record<string, boolean>
  onAfterModelBatchDownload?: (modelId: string) => void | Promise<void>
  onCancelDownload?: (modelId: string, filename: string) => void | Promise<void>
  onCancelModelBatchDownload?: (modelId: string) => void | Promise<void>
  onTestConnection: (providerId: string, draftBaseUrl?: string, options?: TestConnectionDraftOptions) => void | Promise<void>
}

interface HeaderRow { id: string; name: string; value: string }

interface ProviderDraft {
  baseUrl: string
  clearThinking: boolean
  providerPin: string
  apiProtocol: CustomGatewayProtocol
  defaultModel: string
  reasoningLevel: ReasoningLevel | ''
  headerRows: HeaderRow[]
  extraBodyText: string
  gatewayName: string
  gatewayProtocol: CustomCloudWireProtocol
  gatewayCapabilities: CapabilityId[]
  gatewayModelsText: string
  gatewayNotes: string
}

const FORBIDDEN_HEADER_NAMES = new Set([
  'host', 'content-length', 'transfer-encoding', 'connection', 'te', 'upgrade', 'keep-alive', 'proxy-connection',
])
const VALID_HEADER_NAME_RE = /^[!#$%&'*+\-.^_`|~0-9A-Za-z]+$/

const headersRecordToRows = (headers?: Record<string, string>): HeaderRow[] =>
  headers ? Object.entries(headers).map(([name, value], idx) => ({ id: `hdr-${idx}-${name}`, name, value })) : []

export function validateCustomHeaderRows(rows: ReadonlyArray<HeaderRow>): {
  headers: Record<string, string>
  error: string | null
} {
  const headers: Record<string, string> = {}
  const seenLower = new Set<string>()
  for (const row of rows) {
    const name = row.name.trim()
    if (!name && !row.value.trim()) continue
    if (!name) return { headers: {}, error: '自定义请求头名称不能为空。' }
    if (!VALID_HEADER_NAME_RE.test(name)) return { headers: {}, error: `请求头名称无效：${name}` }
    const lower = name.toLowerCase()
    if (FORBIDDEN_HEADER_NAMES.has(lower)) return { headers: {}, error: `不允许覆写受限请求头：${name}` }
    if (seenLower.has(lower)) return { headers: {}, error: `存在重复请求头（忽略大小写）：${name}` }
    if (/[\r\n\u0000-\u0008\u000b\u000c\u000e-\u001f\u007f]/.test(row.value)) {
      return { headers: {}, error: `请求头「${name}」的值包含非法换行或控制字符。` }
    }
    seenLower.add(lower)
    headers[name] = row.value
  }
  return { headers, error: null }
}

export function parseExtraBodyText(raw: string): {
  value: Record<string, unknown> | null
  error: string | null
} {
  const trimmed = raw.trim()
  if (!trimmed) return { value: null, error: null }
  try {
    const parsed: unknown = JSON.parse(trimmed)
    if (typeof parsed !== 'object' || parsed === null || Array.isArray(parsed)) {
      return { value: null, error: '额外请求体必须是 JSON 对象（例如 {"top_p": 0.9}）。' }
    }
    return { value: parsed as Record<string, unknown>, error: null }
  } catch {
    return { value: null, error: '额外请求体 JSON 语法无效，请检查引号与逗号。' }
  }
}

export function validateHttpBaseUrl(raw: string): string | null {
  const trimmed = raw.trim()
  if (!trimmed) return '请填写有效的接口地址（http:// 或 https://）。'
  try {
    const parsed = new URL(trimmed)
    if (parsed.protocol !== 'http:' && parsed.protocol !== 'https:') {
      return '接口地址必须以 http:// 或 https:// 开头。'
    }
    return null
  } catch {
    return '接口地址格式无效，请填写完整的 http:// 或 https:// URL。'
  }
}

function stableJson(value: unknown): string {
  if (value === null || value === undefined) return ''
  if (Array.isArray(value)) return `[${value.map(stableJson).join(',')}]`
  if (typeof value === 'object') {
    const entries = Object.entries(value as Record<string, unknown>).sort(([a], [b]) => a.localeCompare(b))
    return `{${entries.map(([k, v]) => `${JSON.stringify(k)}:${stableJson(v)}`).join(',')}}`
  }
  return JSON.stringify(value)
}

function buildDraft(
  provider: ProviderProfile,
  override?: ProviderOverride,
  customCloudGateway?: CustomCloudGateway,
): ProviderDraft {
  return {
    baseUrl: override?.base_url ?? customCloudGateway?.base_url ?? provider.base_url,
    clearThinking: override?.clear_thinking_enabled ?? provider.supports_clear_thinking,
    providerPin: override?.provider_pin ?? '',
    apiProtocol: override?.api_protocol ?? 'chat_completions',
    defaultModel: override?.default_model ?? '',
    reasoningLevel: override?.reasoning_level ?? '',
    headerRows: headersRecordToRows(override?.custom_headers),
    extraBodyText:
      override?.extra_body && Object.keys(override.extra_body).length > 0
        ? JSON.stringify(override.extra_body, null, 2)
        : '',
    gatewayName: customCloudGateway?.name ?? provider.name,
    gatewayProtocol:
      (customCloudGateway?.protocol ?? provider.protocol) === 'anthropic_messages'
        ? 'anthropic_messages'
        : 'openai_compat',
    gatewayCapabilities: [...(customCloudGateway?.capabilities ?? provider.capabilities)],
    gatewayModelsText: (customCloudGateway?.default_models ?? provider.default_models).join(', '),
    gatewayNotes: customCloudGateway?.notes ?? provider.notes,
  }
}

function draftSignature(
  d: ProviderDraft,
  headers: Record<string, string>,
  extraBody: { value: Record<string, unknown> | null; error: string | null },
  isCustomGateway: boolean,
  isCustomLocal: boolean,
  isCustomCloud: boolean,
): string {
  return JSON.stringify({
    u: d.baseUrl.trim(),
    c: d.clearThinking,
    p: d.providerPin.trim(),
    gw: isCustomGateway
      ? {
          ap: d.apiProtocol,
          dm: d.defaultModel.trim(),
          rl: isCustomLocal ? d.reasoningLevel : '',
          hd: stableJson(headers),
          eb: extraBody.error === null ? stableJson(extraBody.value) : '__ERR__',
        }
      : null,
    cc: isCustomCloud
      ? {
          n: d.gatewayName.trim(),
          gp: d.gatewayProtocol,
          caps: [...d.gatewayCapabilities].sort(),
          ms: d.gatewayModelsText.trim(),
          nt: d.gatewayNotes.trim(),
        }
      : null,
  })
}

const CUSTOM_GATEWAY_PROTOCOLS: ReadonlyArray<{
  id: CustomGatewayProtocol
  label: string
  path: string
  hint: string
}> = [
  {
    id: 'chat_completions',
    label: 'Chat Completions',
    path: '/chat/completions',
    hint: '标准 OpenAI 兼容对话接口（POST /chat/completions），适用于 LM Studio、vLLM、One API 等。',
  },
  {
    id: 'responses',
    label: 'Responses',
    path: '/responses',
    hint: 'OpenAI Responses 协议（POST /responses），支持 instructions、多模态 input 与增量事件流。',
  },
]

const LOCAL_CAPABILITY_MODEL_MAPPING: Record<
  string,
  ReadonlyArray<{ capability: string; format: string; models: string }>
> = {
  omlx: [
    { capability: '问答 / 视觉 / 翻译', format: 'MLX 连续批处理', models: '由 oMLX 服务加载的 MLX Chat / VLM 模型（支持 SSD KV 前缀缓存）' },
    { capability: '语义向量', format: 'MLX', models: 'embeddinggemma-2 · Qwen3-Embedding-0.6B（无原生 /rerank）' },
  ],
  llama_cpp: [
    { capability: '双语翻译 / 问答', format: 'GGUF Metal', models: 'Hy-MT3-1.8B-Q8_0 等 GGUF 模型' },
    { capability: '语义向量', format: 'GGUF Metal', models: 'Qwen3-Embedding-0.6B-Q8_0' },
    { capability: '语义重排', format: 'GGUF Metal', models: 'Qwen3-Reranker-0.6B-Q8_0（/rerank）' },
  ],
  mlx_lm: [{ capability: '纯文本问答 / 翻译', format: 'MLX 8-bit', models: 'Hy-MT3-1.8B-8bit 等纯文本 MLX 模型' }],
  mlx_vlm: [{ capability: '视觉 OCR / 框选问答', format: 'MLX 8-bit', models: 'MinerU2.5-Pro-2605-1.2B-8bit 等多模态 MLX 模型' }],
  ollama: [{ capability: '问答 / 视觉 / 翻译 / 向量', format: 'Ollama GGUF', models: '复用本机 ollama pull 已拉取模型（如 nomic-embed-text、bge-m3；无原生 /rerank）' }],
}

const MODEL_VARIANT_HINT_BY_ID: Record<string, string> = {
  'MinerU-4.5_models_onnx': MODEL_VARIANT_HINTS.mineruSmall,
  'MinerU-4.5_models_torch': MODEL_VARIANT_HINTS.mineruSmall,
  'MinerU2.5-Pro-2605-1.2B-GGUF': MODEL_VARIANT_HINTS.mineruPack,
  [OVIS_OCR3_MODEL_HUB_ID]: MODEL_VARIANT_HINTS.ovisQuant,
  'tencent/Hy-MT3-1.8B-GGUF': MODEL_VARIANT_HINTS.hyMt3,
}

function MaybeTooltip({ content, children }: { content?: string | null; children: ReactNode }) {
  return content ? <Tooltip content={content} side="top">{children}</Tooltip> : <>{children}</>
}

function SectionCard({ testId, className = 'space-y-3', children }: { testId?: string; className?: string; children: ReactNode }) {
  return <section data-testid={testId} className={`rounded-md border border-hairline bg-surface p-3.5 ${className}`}>{children}</section>
}

function ActionWithHint({
  hint, hintAriaLabel, hintTestId, children,
}: {
  hint?: string | null; hintAriaLabel: string; hintTestId: string; children: ReactNode
}) {
  return (
    <span className="inline-flex items-center gap-1">
      {children}
      {hint && <InfoHint content={hint} ariaLabel={hintAriaLabel} testId={hintTestId} />}
    </span>
  )
}

function BadgeWithHint({
  tone, label, hint, hintAriaLabel, hintTestId,
}: {
  tone: 'neutral' | 'amber' | 'ok'; label: string; hint: string; hintAriaLabel: string; hintTestId: string
}) {
  return (
    <ActionWithHint hint={hint} hintAriaLabel={hintAriaLabel} hintTestId={hintTestId}>
      <Badge tone={tone}>{label}</Badge>
    </ActionWithHint>
  )
}

const INPUT_CLASS =
  'h-8 w-full rounded-md border border-hairline bg-surface-elevated px-2.5 text-xs text-ink placeholder:text-ink-muted focus:border-accent-blue focus:outline-none'

function LabeledTextInput({
  id, label, value, onChange, placeholder, testId, className, mono = true,
}: {
  id: string; label: string; value: string; onChange: (v: string) => void
  placeholder?: string; testId?: string; className?: string; mono?: boolean
}) {
  return (
    <div className={className ? `space-y-1.5 text-xs ${className}` : 'space-y-1.5 text-xs'}>
      <label htmlFor={id} className="flex h-5 items-center text-ink-secondary">{label}</label>
      <input
        id={id} type="text" value={value} onChange={(e) => onChange(e.target.value)}
        placeholder={placeholder} data-testid={testId}
        className={`${INPUT_CLASS} ${mono ? 'font-mono' : ''}`}
      />
    </div>
  )
}

export function ProviderEditor({
  provider,
  override,
  customCloudGateway,
  keyConfigured,
  modelDir,
  modelSource,
  models,
  offlineLock,
  activeDownloads = {},
  downloadProgress = {},
  downloadingAllModels,
  batchDownloadProgress,
  connectionTestResult,
  testingConnection = false,
  mineruHealth = null,
  mineruBusy = false,
  onMineruAction,
  onDeleteCustomCloudGateway,
  onOpenModelDir,
  onRevealModelInFinder,
  onModelSourceChange,
  onSaveKey,
  onDeleteKey,
  onSaveConfig,
  onDownloadModel,
  onDownloadAllModels,
  onRedownloadModel,
  onDeleteModel,
  deletingModels = {},
  onAfterModelBatchDownload,
  onCancelDownload,
  onCancelModelBatchDownload,
  onTestConnection,
}: ProviderEditorProps) {
  const isCustomCloud = isCustomCloudGatewayId(provider.id)
  const isCustomLocal = provider.id === 'custom_local'
  const isCustomGateway = isCustomLocal || isCustomCloud

  const initialDraft = useMemo(() => buildDraft(provider, override, customCloudGateway), [provider, override, customCloudGateway])
  const initialSignature = useMemo(
    () => draftSignature(initialDraft, validateCustomHeaderRows(initialDraft.headerRows).headers, parseExtraBodyText(initialDraft.extraBodyText), isCustomGateway, isCustomLocal, isCustomCloud),
    [initialDraft, isCustomGateway, isCustomLocal, isCustomCloud],
  )

  const [draft, setDraft] = useState<ProviderDraft>(initialDraft)
  const [apiKeyDraft, setApiKeyDraft] = useState('')
  const [savingApiKey, setSavingApiKey] = useState(false)
  const [pendingDeleteGateway, setPendingDeleteGateway] = useState(false)
  const [pendingDeleteModel, setPendingDeleteModel] = useState<ModelCatalogStatus | null>(null)
  const nextHeaderSeqRef = useRef(1)
  const prevResetKeyRef = useRef(`${provider.id}::${initialSignature}`)

  useEffect(() => {
    const nextKey = `${provider.id}::${initialSignature}`
    if (prevResetKeyRef.current !== nextKey) { prevResetKeyRef.current = nextKey; setDraft(initialDraft) }
  }, [provider.id, initialSignature, initialDraft])

  const localBatch = useModelBatchDownload({
    downloadFile: async (modelId, filename, force) => ({
      ok: (await onDownloadModel(modelId, filename, { skipRestart: true, ...(force ? { force: true } : {}) })) !== false,
      bytesWritten: 0,
    }),
    cancelFile: (modelId, filename) => onCancelDownload?.(modelId, filename),
    onBatchFinished: async ({ modelId }) => {
      if (!isMineruModelId(modelId)) return
      try {
        if (onAfterModelBatchDownload) await onAfterModelBatchDownload(modelId)
        else await restartMineruIfRunning()
      } catch {
        // Non-fatal: models are already saved on disk.
      }
    },
  })

  const patchDraft = <K extends keyof ProviderDraft>(key: K, value: ProviderDraft[K]) =>
    setDraft((prev) => ({ ...prev, [key]: value }))

  const updateHeaderRow = (id: string, patch: Partial<HeaderRow>) =>
    patchDraft('headerRows', draft.headerRows.map((r) => (r.id === id ? { ...r, ...patch } : r)))

  const renderMineruBadgeLabel = () => {
    if (mineruHealth?.reachable) return `运行中${mineruHealth.version ? ` · ${mineruHealth.version}` : ''}`
    if (!mineruHealth) return '未检测'
    return mineruHealth.status === 'stopped' ? '已停止' : '未启动'
  }

  const isLocal = provider.kind === 'local'
  const isLocalVlmOcr = provider.protocol === 'local_vlm_ocr'
  const isGoogleTranslate = provider.protocol === 'google_translate_free'
  const showModelStorage =
    isLocal && !isCustomLocal && provider.id !== 'mdx_local' && provider.id !== 'ollama'
  const showApiKey =
    (provider.requires_api_key || Boolean(provider.secret_key_id)) &&
    provider.protocol !== 'local_mdx' &&
    !isLocalVlmOcr &&
    !isGoogleTranslate
  const keyId = provider.secret_key_id ?? provider.id
  const effectiveReadOnlyModelDir = modelDir.trim() || DEFAULT_MODEL_DIR
  const localMappingRows = LOCAL_CAPABILITY_MODEL_MAPPING[provider.id] ?? null
  const prepHint = LOCAL_MODEL_PREP_HINTS[provider.id]

  const headerValidation = useMemo(() => validateCustomHeaderRows(draft.headerRows), [draft.headerRows])
  const extraBodyValidation = useMemo(() => parseExtraBodyText(draft.extraBodyText), [draft.extraBodyText])
  const customCloudMetaError = useMemo(() => {
    if (!isCustomCloud) return null
    if (!draft.gatewayName.trim()) return '自定义云端网关名称不能为空。'
    const urlErr = validateHttpBaseUrl(draft.baseUrl)
    if (urlErr) return urlErr
    return draft.gatewayCapabilities.length === 0 ? '请至少勾选一项能力标签。' : null
  }, [isCustomCloud, draft.gatewayName, draft.baseUrl, draft.gatewayCapabilities])

  const customGatewayErrorMessage = isCustomGateway
    ? customCloudMetaError || headerValidation.error || extraBodyValidation.error
    : null
  const hasCustomGatewayErrors = Boolean(customGatewayErrorMessage)
  const fetchedModels = connectionTestResult?.models ?? []

  const isDirty = useMemo(
    () => draftSignature(draft, headerValidation.headers, extraBodyValidation, isCustomGateway, isCustomLocal, isCustomCloud) !== initialSignature,
    [draft, headerValidation.headers, extraBodyValidation, isCustomGateway, isCustomLocal, isCustomCloud, initialSignature],
  )

  async function submitApiKey() {
    const val = apiKeyDraft.trim()
    if (!val || savingApiKey) return
    setSavingApiKey(true)
    try {
      if ((await onSaveKey(keyId, val)) !== false) setApiKeyDraft('')
    } finally {
      setSavingApiKey(false)
    }
  }

  const buildDraftTestOptions = (): TestConnectionDraftOptions | undefined =>
    isCustomGateway
      ? {
          apiProtocol: draft.apiProtocol,
          customHeaders: headerValidation.error ? null : headerValidation.headers,
          extraBody: extraBodyValidation.error ? null : extraBodyValidation.value,
        }
      : undefined

  function handleSave() {
    if (hasCustomGatewayErrors) return
    const parsedModels = draft.gatewayModelsText.split(/[\n,，]/).map((s) => s.trim()).filter(Boolean)
    const defaultModel = draft.defaultModel.trim()
    const payload: SaveProviderConfigPayload = {
      clearThinking: draft.clearThinking,
      providerPin: draft.providerPin.trim(),
      ...(isCustomGateway
        ? {
            apiProtocol: isCustomCloud && draft.gatewayProtocol === 'anthropic_messages' ? 'chat_completions' : draft.apiProtocol,
            defaultModel,
            customHeaders: headerValidation.headers,
            extraBody: extraBodyValidation.value,
          }
        : {}),
      ...(isCustomLocal ? { reasoningLevel: draft.reasoningLevel || null } : {}),
      ...(isCustomCloud
        ? {
            customCloudGateway: {
              id: provider.id,
              name: draft.gatewayName.trim(),
              protocol: draft.gatewayProtocol as ProviderProtocol,
              base_url: draft.baseUrl.trim(),
              capabilities: draft.gatewayCapabilities,
              default_models: Array.from(new Set([...parsedModels, ...(defaultModel ? [defaultModel] : [])])),
              notes: draft.gatewayNotes.trim(),
              ...(customCloudGateway?.secret_key_id ? { secret_key_id: customCloudGateway.secret_key_id } : {}),
            },
          }
        : {}),
    }
    void onSaveConfig(provider.id, draft.baseUrl.trim(), payload)
  }

  const startModelBatch = (item: ModelCatalogStatus, force = false) => {
    const files = item.entry.default_files
    if (force && onRedownloadModel) void onRedownloadModel(item)
    else if (onDownloadAllModels) void onDownloadAllModels(item.entry.id, files, force ? { force: true } : undefined)
    else void localBatch.startBatch(item.entry.id, files, force ? { force: true } : undefined)
  }

  function resolveModelAggregateProgress(item: ModelCatalogStatus): ModelBatchProgress | null {
    const modelId = item.entry.id
    if (batchDownloadProgress?.[modelId]) return batchDownloadProgress[modelId]
    if (localBatch.batchProgress[modelId]) return localBatch.batchProgress[modelId]
    const files = item.entry.default_files
    if (!files.some((f) => Boolean(activeDownloads[`${modelId}::${f.filename}`]))) return null
    let downloadedBytes = 0, totalBytes = 0
    for (const f of files) {
      const prog = downloadProgress[`${modelId}::${f.filename}`]
      downloadedBytes += prog?.downloaded ?? 0
      totalBytes += prog?.total ?? f.size_bytes ?? 0
    }
    return { doneFiles: 0, totalFiles: files.length, downloadedBytes, totalBytes }
  }

  const activeProtocolMeta =
    CUSTOM_GATEWAY_PROTOCOLS.find((p) => p.id === draft.apiProtocol) ?? CUSTOM_GATEWAY_PROTOCOLS[0]
  const testButtonLabel = isLocalVlmOcr ? SERVICE_HUB_COPY.checkLocalVlmReady : SERVICE_HUB_COPY.testConnection

  return (
    <div
      className="space-y-3 rounded-lg border border-hairline bg-surface-elevated p-3.5"
      data-testid={`provider-editor-${provider.id}`}
    >
      {/* Section 1: Header & Connection Status */}
      <section className="space-y-2">
        <div className="flex flex-wrap items-start justify-between gap-2">
          <div className="min-w-0 space-y-1">
            <div className="flex flex-wrap items-center gap-1.5">
              <h3 className="text-sm font-semibold text-ink">{provider.name}</h3>
              <span
                className={`inline-flex items-center rounded-full border px-2 py-0.5 text-[11px] font-medium ${
                  isLocal
                    ? 'border-local-border bg-local-bg text-local-text'
                    : 'border-cloud-border bg-cloud-bg text-cloud-text'
                }`}
              >
                {isLocal ? SERVICE_HUB_COPY.localRuntime : SERVICE_HUB_COPY.cloudProvider}
              </span>
              <Badge tone="neutral">{provider.protocol}</Badge>
              {(isGoogleTranslate || isLocalVlmOcr) && (
                <Badge tone="ok" data-testid="no-api-key-badge">
                  {SERVICE_HUB_COPY.noApiKeyRequired}
                </Badge>
              )}
            </div>
            {provider.capabilities.length > 0 && (
              <div className="flex flex-wrap items-center gap-1" data-testid="provider-capability-tags">
                {provider.capabilities.map((cap) => (
                  <span
                    key={cap}
                    className="rounded border border-hairline bg-surface px-1.5 py-0.5 text-[10px] font-medium text-ink-secondary"
                  >
                    {CAPABILITY_SHORT_LABELS[cap]}
                  </span>
                ))}
              </div>
            )}
            <p className="text-xs text-ink-secondary">{provider.notes}</p>
          </div>

          <div className="flex flex-wrap items-center gap-1.5">
            {showApiKey && (
              <Badge tone={keyConfigured ? 'ok' : 'neutral'}>
                <KeyRound className="h-3 w-3" aria-hidden="true" />
                <span>{keyConfigured ? SERVICE_HUB_COPY.keyConfigured : SERVICE_HUB_COPY.keyMissing}</span>
              </Badge>
            )}
            {isCustomCloud && onDeleteCustomCloudGateway && (
              <Button type="button" size="sm" variant="ghost" data-testid="delete-custom-cloud-gateway-btn" onClick={() => setPendingDeleteGateway(true)} className="text-danger hover:text-danger">
                <Trash2 className="h-3.5 w-3.5" aria-hidden="true" />
                <span>{SERVICE_HUB_COPY.deleteCustomCloudGateway}</span>
              </Button>
            )}
            <MaybeTooltip content={customGatewayErrorMessage}>
              <Button size="sm" variant="secondary" disabled={testingConnection || hasCustomGatewayErrors} data-testid="test-connection-btn" onClick={() => void onTestConnection(provider.id, draft.baseUrl, buildDraftTestOptions())}>
                {testingConnection ? <Loader2 className="h-3.5 w-3.5 animate-spin" aria-hidden="true" /> : <PlugZap className="h-3.5 w-3.5" aria-hidden="true" />}
                <span>{testButtonLabel}</span>
              </Button>
            </MaybeTooltip>
          </div>
        </div>

        {connectionTestResult && (
          <div
            role="status"
            data-testid="connection-test-result"
            className={`flex flex-wrap items-center justify-between gap-2 rounded-md border px-3 py-1.5 text-[11px] ${
              connectionTestResult.ok
                ? 'border-status-ok/35 bg-status-ok/10 text-status-ok'
                : 'border-amber-highlight/40 bg-amber-soft text-amber-text'
            }`}
          >
            <span>{connectionTestResult.text}</span>
            {typeof connectionTestResult.latencyMs === 'number' && <span className="font-mono tabular-nums">{connectionTestResult.latencyMs} ms</span>}
          </div>
        )}

        {provider.id === 'mineru_local' && onMineruAction && (
          <div data-testid="mineru-service-controls" className="flex flex-wrap items-center justify-between gap-2.5 rounded-md border border-hairline bg-surface px-3 py-2">
            <div className="min-w-0 flex-1 space-y-0.5">
              <div className="flex flex-wrap items-center gap-2 text-xs font-medium text-ink">
                <span>MinerU 本地服务进程</span>
                <Badge tone={mineruHealth?.reachable ? 'ok' : 'neutral'} data-testid="mineru-status-badge">{renderMineruBadgeLabel()}</Badge>
              </div>
              {mineruHealth && !mineruHealth.reachable && mineruHealth.status && mineruHealth.status !== 'stopped' && (
                <p data-testid="mineru-status-detail" className="break-words text-[11px] text-ink-secondary">{mineruHealth.status}</p>
              )}
            </div>
            <div className="flex shrink-0 items-center gap-1.5">
              {([
                ['check', 'secondary', RefreshCw, '检查状态'],
                ['start', 'default', Play, '启动'],
                ['stop', 'ghost', Square, '停止'],
              ] as const).map(([action, variant, Icon, label]) => (
                <Button key={action} type="button" size="sm" variant={variant} disabled={mineruBusy} onClick={() => void onMineruAction(action)}>
                  <Icon className="h-3.5 w-3.5" aria-hidden="true" />
                  <span>{label}</span>
                </Button>
              ))}
            </div>
          </div>
        )}

        {localMappingRows && (
          <div data-testid={`engine-capability-map-${provider.id}`} className="space-y-1.5 rounded-md border border-hairline bg-surface px-3 py-2">
            <div className="text-[11px] font-semibold text-ink">能力与模型格式对应</div>
            <div className="space-y-1">
              {localMappingRows.map((row) => (
                <div key={row.capability} className="grid gap-1 text-[11px] sm:grid-cols-[118px_96px_minmax(0,1fr)]">
                  <span className="font-medium text-ink">{row.capability}</span>
                  <span className="font-mono text-local-text">{row.format}</span>
                  <span className="text-ink-secondary">{row.models}</span>
                </div>
              ))}
            </div>
          </div>
        )}
      </section>

      {/* Section 2: Connection & Protocol Configuration */}
      {isLocalVlmOcr ? (
        <SectionCard testId="local-vlm-ocr-summary" className="space-y-2.5">
          <div className="space-y-1">
            <h4 className="text-xs font-semibold text-ink">{SERVICE_HUB_COPY.localVlmOcrSummaryTitle}</h4>
            <p className="text-[11px] leading-relaxed text-ink-secondary">{SERVICE_HUB_COPY.localVlmOcrSummaryBody}</p>
          </div>
          <details className="rounded-md border border-hairline/70 bg-surface-elevated px-3 py-2 text-xs">
            <summary className="cursor-pointer select-none text-[11px] font-medium text-ink-secondary hover:text-ink">
              {SERVICE_HUB_COPY.localVlmOcrAdvancedEndpoint}
            </summary>
            <LabeledTextInput id={`local-vlm-base-url-${provider.id}`} label={SERVICE_HUB_COPY.baseUrlLabel} value={draft.baseUrl} onChange={(v) => patchDraft('baseUrl', v)} className="mt-2.5" />
          </details>
        </SectionCard>
      ) : (
        <SectionCard>
          <div className="flex items-center justify-between gap-2">
            <h4 className="text-xs font-semibold text-ink">连接与协议配置</h4>
            {isGoogleTranslate && <span className="text-[11px] text-ink-muted">无需配置密钥；默认自动探测源语言并执行中英互译</span>}
          </div>

          <div className="grid items-start gap-3 xl:grid-cols-2">
            <LabeledTextInput id={`base-url-${provider.id}`} label={SERVICE_HUB_COPY.baseUrlLabel} value={draft.baseUrl} onChange={(v) => patchDraft('baseUrl', v)} />
            {showApiKey && (
              <div className="space-y-1.5 text-xs">
                <label htmlFor={`api-key-${provider.id}`} className="flex h-5 items-center gap-1.5 text-ink-secondary">API Key</label>
                <div className="flex items-center gap-2">
                  <input
                    id={`api-key-${provider.id}`} type="password" value={apiKeyDraft}
                    onChange={(e) => setApiKeyDraft(e.target.value)}
                    onKeyDown={(e) => {
                      if (e.key === 'Enter' && !e.nativeEvent.isComposing && e.keyCode !== 229) { e.preventDefault(); void submitApiKey() }
                    }}
                    placeholder={SERVICE_HUB_COPY.apiKeyPlaceholder}
                    className="h-8 min-w-0 flex-1 rounded-md border border-hairline bg-surface-elevated px-2.5 font-mono text-xs text-ink placeholder:text-ink-muted focus:border-accent-blue focus:outline-none"
                  />
                  <Button size="md" variant="default" disabled={!apiKeyDraft.trim() || savingApiKey} onClick={() => void submitApiKey()}>
                    <Check className="h-3.5 w-3.5" aria-hidden="true" /><span>{SERVICE_HUB_COPY.saveKey}</span>
                  </Button>
                  {keyConfigured && (
                    <Button size="md" variant="ghost" onClick={() => void onDeleteKey(keyId)}>
                      <Trash2 className="h-3.5 w-3.5" aria-hidden="true" /><span>{SERVICE_HUB_COPY.deleteKey}</span>
                    </Button>
                  )}
                </div>
              </div>
            )}
          </div>

          {isCustomGateway && (
            <div className="space-y-3 border-t border-hairline pt-3" data-testid="custom-gateway-config">
              {isCustomCloud && (
                <div className="border-b border-hairline/70 pb-3" data-testid="custom-cloud-meta">
                  <CustomCloudGatewayFields
                    idPrefix={`custom-cloud-${provider.id}`} testIdPrefix="custom-cloud"
                    name={draft.gatewayName} protocol={draft.gatewayProtocol} capabilities={draft.gatewayCapabilities}
                    modelsText={draft.gatewayModelsText} notes={draft.gatewayNotes} error={customCloudMetaError}
                    onNameChange={(v) => patchDraft('gatewayName', v)} onProtocolChange={(v) => patchDraft('gatewayProtocol', v)}
                    onToggleCapability={(cap) =>
                      patchDraft('gatewayCapabilities', draft.gatewayCapabilities.includes(cap) ? draft.gatewayCapabilities.filter((c) => c !== cap) : [...draft.gatewayCapabilities, cap])
                    }
                    onModelsTextChange={(v) => patchDraft('gatewayModelsText', v)} onNotesChange={(v) => patchDraft('gatewayNotes', v)}
                  />
                </div>
              )}

              {(!isCustomCloud || draft.gatewayProtocol === 'openai_compat') && (
                <div className="space-y-1.5">
                  <div className="flex flex-wrap items-center justify-between gap-2">
                    <span className="text-xs font-medium text-ink">接口协议</span>
                    <SegmentedControl
                      value={draft.apiProtocol} onValueChange={(v) => patchDraft('apiProtocol', v)}
                      ariaLabel="自定义网关协议" size="sm"
                      options={CUSTOM_GATEWAY_PROTOCOLS.map((proto) => ({
                        value: proto.id, testId: `custom-protocol-${proto.id}`,
                        label: <><span>{proto.label}</span><span className="font-mono text-[10px] opacity-80">{proto.path}</span></>,
                      }))}
                    />
                  </div>
                  <p className="text-[11px] text-ink-muted">{activeProtocolMeta.hint}</p>
                </div>
              )}

              {isCustomLocal && (
                <div className="grid items-start gap-2.5 border-t border-hairline/70 pt-3 sm:grid-cols-[minmax(0,1fr)_220px]">
                  <div className="space-y-0.5">
                    <span className="text-xs font-medium text-ink">{SERVICE_HUB_COPY.reasoningLevelLabel}</span>
                    <p className="text-[11px] text-ink-muted">
                      {draft.reasoningLevel ? REASONING_LEVEL_META[draft.reasoningLevel].note : SERVICE_HUB_COPY.reasoningLevelHint}
                    </p>
                  </div>
                  <Select
                    ariaLabel={SERVICE_HUB_COPY.reasoningLevelLabel} testId="custom-local-reasoning-level-select" size="sm"
                    value={draft.reasoningLevel} className="w-full"
                    options={[{ value: '', label: SERVICE_HUB_COPY.reasoningLevelDefault }, ...REASONING_LEVELS.map((lvl) => ({ value: lvl, label: REASONING_LEVEL_META[lvl].label }))]}
                    onValueChange={(next) => patchDraft('reasoningLevel', next as ReasoningLevel | '')}
                  />
                </div>
              )}

              <div className="space-y-2">
                <div className="flex flex-wrap items-center justify-between gap-2">
                  <span className="text-xs font-medium text-ink">默认模型选择</span>
                  <MaybeTooltip content={customGatewayErrorMessage}>
                    <Button type="button" size="sm" variant="secondary" disabled={testingConnection || hasCustomGatewayErrors} data-testid="custom-gateway-fetch-models" onClick={() => void onTestConnection(provider.id, draft.baseUrl, buildDraftTestOptions())}>
                      {testingConnection ? <Loader2 className="h-3.5 w-3.5 animate-spin" aria-hidden="true" /> : <RefreshCw className="h-3.5 w-3.5" aria-hidden="true" />}
                      <span>{SERVICE_HUB_COPY.fetchModels}</span>
                    </Button>
                  </MaybeTooltip>
                </div>

                <div className="grid items-start gap-2.5 md:grid-cols-2">
                  {fetchedModels.length > 0 && (
                    <div className="space-y-1.5 text-xs">
                      <span className="flex h-5 items-center text-ink-secondary">已拉取模型（点选自动填入）</span>
                      <Select
                        ariaLabel="从拉取列表选择模型" testId="custom-gateway-model-select"
                        value={fetchedModels.includes(draft.defaultModel) ? draft.defaultModel : ''}
                        placeholder={`共 ${fetchedModels.length} 个模型，点击选择`} className="w-full"
                        options={fetchedModels.map((modelId) => ({ value: modelId, label: modelId }))}
                        onValueChange={(v) => patchDraft('defaultModel', v)}
                      />
                    </div>
                  )}
                  <LabeledTextInput
                    id="custom-gateway-model-id" label="模型 ID（支持手动输入）" value={draft.defaultModel}
                    onChange={(v) => patchDraft('defaultModel', v)} placeholder="例如：qwen3-8b、gpt-4.1-mini 或网关部署名"
                    testId="custom-gateway-model-input" className={fetchedModels.length > 0 ? undefined : 'md:col-span-2'}
                  />
                </div>

                {fetchedModels.length > 0 && (
                  <div className="flex flex-wrap gap-1.5" data-testid="custom-gateway-model-pills">
                    {fetchedModels.slice(0, 8).map((modelId) => {
                      const active = draft.defaultModel.trim() === modelId
                      return (
                        <button
                          key={modelId} type="button" aria-pressed={active} onClick={() => patchDraft('defaultModel', modelId)}
                          className={`cursor-pointer rounded-md border px-2 py-0.5 font-mono text-[11px] transition-colors ${
                            active ? 'border-accent-blue-border bg-accent-blue-soft font-semibold text-accent-blue' : 'border-hairline bg-surface-elevated text-ink-secondary hover:border-ink-muted hover:text-ink'
                          }`}
                        >
                          {modelId}
                        </button>
                      )
                    })}
                  </div>
                )}
              </div>

              <div className="space-y-2 border-t border-hairline/70 pt-3">
                <div className="flex items-center justify-between gap-2">
                  <div className="space-y-0.5">
                    <span className="text-xs font-medium text-ink">自定义 HTTP 请求头</span>
                    <p className="text-[11px] text-ink-muted">随每次网关请求发送（包括拉取模型、问答、翻译与向量接口）。</p>
                  </div>
                  <Button
                    type="button" size="sm" variant="secondary" data-testid="custom-header-add"
                    onClick={() => patchDraft('headerRows', [...draft.headerRows, { id: `hdr-new-${nextHeaderSeqRef.current++}`, name: '', value: '' }])}
                  >
                    <Plus className="h-3.5 w-3.5" aria-hidden="true" /><span>添加请求头</span>
                  </Button>
                </div>

                {draft.headerRows.length === 0 ? (
                  <p className="text-[11px] text-ink-muted">暂未配置自定义请求头。</p>
                ) : (
                  <div className="space-y-1.5">
                    {draft.headerRows.map((row, idx) => (
                      <div key={row.id} className="grid grid-cols-[minmax(0,1fr)_minmax(0,1.25fr)_auto] items-center gap-1.5" data-testid={`custom-header-row-${idx}`}>
                        {([
                          ['name', 'Header 名称，如 X-Tenant-Id', `请求头名称 ${idx + 1}`, `custom-header-name-${idx}`],
                          ['value', 'Header 值', `请求头值 ${idx + 1}`, `custom-header-value-${idx}`],
                        ] as const).map(([field, placeholder, ariaLabel, testId]) => (
                          <input
                            key={field} type="text" value={row[field]} onChange={(e) => updateHeaderRow(row.id, { [field]: e.target.value })}
                            placeholder={placeholder} aria-label={ariaLabel} data-testid={testId} className={`${INPUT_CLASS} font-mono`}
                          />
                        ))}
                        <Button type="button" size="icon" variant="ghost" aria-label={`删除请求头 ${idx + 1}`} data-testid={`custom-header-remove-${idx}`} onClick={() => patchDraft('headerRows', draft.headerRows.filter((r) => r.id !== row.id))}>
                          <Trash2 className="h-3.5 w-3.5" aria-hidden="true" />
                        </Button>
                      </div>
                    ))}
                  </div>
                )}

                {headerValidation.error && <p role="alert" data-testid="custom-header-error" className="text-[11px] text-danger">{headerValidation.error}</p>}
              </div>

              <div className="space-y-1.5 border-t border-hairline/70 pt-3">
                <label htmlFor="custom-extra-body" className="block space-y-0.5 text-xs">
                  <span className="font-medium text-ink">额外请求体（JSON 对象）</span>
                  <p className="text-[11px] text-ink-muted">合并至对话 / 翻译 / 视觉请求顶层 JSON（如 reasoning、top_p、metadata）；不会注入向量与重排接口。</p>
                </label>
                <textarea
                  id="custom-extra-body" rows={4} value={draft.extraBodyText} onChange={(e) => patchDraft('extraBodyText', e.target.value)}
                  placeholder={'{\n  "top_p": 0.9,\n  "reasoning": { "effort": "medium" }\n}'} data-testid="custom-extra-body-input"
                  className="w-full rounded-md border border-hairline bg-surface-elevated p-2.5 font-mono text-xs text-ink placeholder:text-ink-muted focus:border-accent-blue focus:outline-none"
                />
                {extraBodyValidation.error && <p role="alert" data-testid="custom-extra-body-error" className="text-[11px] text-danger">{extraBodyValidation.error}</p>}
              </div>
            </div>
          )}
        </SectionCard>
      )}

      {/* Section 3: Local Model Management */}
      {showModelStorage && (
        <SectionCard>
          <div className="flex flex-wrap items-center justify-between gap-2">
            <div className="flex items-center gap-1.5">
              <h4 className="text-xs font-semibold text-ink">本地模型管理</h4>
              {prepHint && <InfoHint content={prepHint} ariaLabel="查看模型下载后准备说明" testId={`local-model-prep-hint-${provider.id}`} />}
            </div>
            <span className="text-[11px] text-ink-muted">下载失败时严格报错，不自动回退其他下载源</span>
          </div>

          <div className="space-y-1 text-xs">
            <span className="block text-ink-secondary">{SERVICE_HUB_COPY.modelDirLabel}</span>
            <div className="flex flex-wrap items-center justify-between gap-2 rounded-md border border-hairline bg-canvas/60 px-2.5 py-1.5">
              <code data-testid="readonly-model-dir" className="min-w-0 flex-1 select-all truncate font-mono text-xs text-ink-secondary">{effectiveReadOnlyModelDir}</code>
              {onOpenModelDir && (
                <Tooltip content="在访达中打开默认模型目录" side="top">
                  <Button type="button" size="sm" variant="secondary" aria-label="打开模型目录" onClick={() => void onOpenModelDir()}>
                    <FolderOpen className="h-3.5 w-3.5" aria-hidden="true" /><span>打开目录</span>
                  </Button>
                </Tooltip>
              )}
            </div>
          </div>

          <ModelSourceSelector value={modelSource} onChange={onModelSourceChange} layout="between" testIdPrefix="model-source" showHint />

          {models.length > 0 ? (
            <div className="space-y-2">
              {models.map((item) => {
                const displayBytes = item.installed_size_bytes ?? item.entry.total_size_bytes
                const sizeText = displayBytes ? formatModelBytes(displayBytes) : null
                const files = item.entry.default_files
                const inferenceSupport = item.local_inference_support ?? 'managed_local'
                const isDownloadable = item.downloadable !== false && inferenceSupport !== 'unsupported' && files.length >= 1
                const unsupportedReason = item.unsupported_reason?.trim() || SERVICE_HUB_COPY.noPresetPackHint
                const isExternalRuntime = inferenceSupport === 'external_runtime'
                const canDeleteModel = item.installed && item.deletable !== false
                const isExternalOnlyCopy = item.installed && item.deletable === false
                const missingModelscopeRepo = isDownloadable && modelSource === 'modelscope' && !item.entry.modelscope_repo
                const isDownloading =
                  Boolean(downloadingAllModels?.[item.entry.id]) ||
                  Boolean(localBatch.batchDownloading[item.entry.id]) ||
                  files.some((file) => Boolean(activeDownloads[`${item.entry.id}::${file.filename}`]))
                const isDeleting = Boolean(deletingModels[item.entry.id])
                const downloadDisabledReason = offlineLock
                  ? '已开启严格离线锁，请先关闭离线锁再下载。'
                  : modelSource === 'local' ? SERVICE_HUB_COPY.localModeNoRemote : missingModelscopeRepo ? SERVICE_HUB_COPY.modelscopeMissingRepo : null
                const aggProgress = isDownloading ? resolveModelAggregateProgress(item) : null
                const aggPct = aggProgress && aggProgress.totalBytes > 0 ? Math.min(100, Math.round((aggProgress.downloadedBytes / aggProgress.totalBytes) * 100)) : null
                const variantHint = MODEL_VARIANT_HINT_BY_ID[item.entry.id]

                return (
                  <div key={item.entry.id} data-testid={`model-card-${item.entry.id}`} className="space-y-2 rounded-md border border-hairline bg-surface-elevated px-3 py-2.5 text-xs">
                    <div className="flex flex-wrap items-start justify-between gap-2">
                      <div className="min-w-0 flex-1 space-y-0.5">
                        <div className="flex flex-wrap items-center gap-1.5">
                          <span className="font-medium text-ink">{item.entry.display_name}</span>
                          {variantHint && <InfoHint content={variantHint} ariaLabel={`查看 ${item.entry.display_name} 版本选择说明`} testId={`model-variant-hint-${item.entry.id}`} />}
                          {isDownloadable ? (
                            <Badge tone={item.installed ? 'ok' : 'neutral'}>{item.installed ? SERVICE_HUB_COPY.installed : SERVICE_HUB_COPY.notInstalled}</Badge>
                          ) : (
                            <BadgeWithHint tone="neutral" label={SERVICE_HUB_COPY.unsupportedModelDownload} hint={unsupportedReason} hintAriaLabel={`查看 ${item.entry.display_name} 不支持原因`} hintTestId={`model-unsupported-hint-${item.entry.id}`} />
                          )}
                          {isDownloadable && isExternalRuntime && (
                            <BadgeWithHint tone="amber" label="需外部服务" hint={item.unsupported_reason?.trim() || SERVICE_HUB_COPY.externalRuntimeHint} hintAriaLabel={`查看 ${item.entry.display_name} 外部运行说明`} hintTestId={`model-external-hint-${item.entry.id}`} />
                          )}
                          {sizeText && <span className="text-[11px] text-ink-muted tabular-nums">{sizeText}</span>}
                        </div>
                        <p className="truncate font-mono text-[11px] text-ink-muted">
                          {modelSource === 'modelscope' && item.entry.modelscope_repo ? item.entry.modelscope_repo : item.entry.hf_repo}
                        </p>
                      </div>

                      {isDownloadable && (
                        <div className="flex shrink-0 flex-wrap items-center gap-1.5">
                          {item.installed && onRevealModelInFinder && (
                            <Tooltip content="在访达中选中此模型目录" side="top">
                              <Button type="button" size="sm" variant="secondary" disabled={isDeleting} data-testid={`reveal-model-${item.entry.id}`} onClick={() => void onRevealModelInFinder(item.entry.id)}>
                                <FolderOpen className="h-3.5 w-3.5" aria-hidden="true" /><span>{SERVICE_HUB_COPY.revealInFinder}</span>
                              </Button>
                            </Tooltip>
                          )}

                          {isDownloading ? (
                            <Button type="button" size="sm" variant="ghost" data-testid={`cancel-model-${item.entry.id}`} onClick={() => void (onCancelModelBatchDownload ? onCancelModelBatchDownload(item.entry.id) : localBatch.cancelBatch(item.entry.id))}>
                              <X className="h-3.5 w-3.5" aria-hidden="true" /><span>{SERVICE_HUB_COPY.cancelDownload}</span>
                            </Button>
                          ) : item.installed ? (
                            <>
                              <ActionWithHint hint={downloadDisabledReason} hintAriaLabel={`查看 ${item.entry.display_name} 无法重新下载原因`} hintTestId={`model-download-disabled-hint-${item.entry.id}`}>
                                <Button type="button" size="sm" variant="secondary" disabled={Boolean(downloadDisabledReason) || isDeleting} aria-label={`重新下载 ${item.entry.display_name}`} data-testid={`redownload-model-${item.entry.id}`} onClick={() => !isDownloading && !isDeleting && startModelBatch(item, true)}>
                                  <RefreshCw className="h-3.5 w-3.5" aria-hidden="true" /><span>{SERVICE_HUB_COPY.redownloadModel}</span>
                                </Button>
                              </ActionWithHint>
                              {canDeleteModel && onDeleteModel && (
                                <Button type="button" size="sm" variant="ghost" disabled={isDeleting} aria-label={`删除模型 ${item.entry.display_name}`} data-testid={`delete-model-${item.entry.id}`} onClick={() => setPendingDeleteModel(item)} className="text-danger hover:text-danger">
                                  {isDeleting ? <Loader2 className="h-3.5 w-3.5 animate-spin" aria-hidden="true" /> : <Trash2 className="h-3.5 w-3.5" aria-hidden="true" />}
                                  <span>{SERVICE_HUB_COPY.deleteModel}</span>
                                </Button>
                              )}
                              {isExternalOnlyCopy && <InfoHint content={SERVICE_HUB_COPY.externalOnlyModelHint} ariaLabel={`查看 ${item.entry.display_name} 无法应用内删除原因`} testId={`model-external-only-hint-${item.entry.id}`} />}
                            </>
                          ) : (
                            <ActionWithHint hint={downloadDisabledReason} hintAriaLabel={`查看 ${item.entry.display_name} 无法下载原因`} hintTestId={`model-download-disabled-hint-${item.entry.id}`}>
                              <Button type="button" size="sm" variant="default" disabled={Boolean(downloadDisabledReason) || isDeleting} aria-label={`下载模型 ${item.entry.display_name}`} data-testid={`download-model-${item.entry.id}`} onClick={() => !isDownloading && !isDeleting && startModelBatch(item)}>
                                <Download className="h-3.5 w-3.5" aria-hidden="true" />
                                <span>{item.entry.id === OVIS_OCR3_MODEL_HUB_ID ? SERVICE_HUB_COPY.downloadOvisOcr3 : SERVICE_HUB_COPY.downloadModel}</span>
                              </Button>
                            </ActionWithHint>
                          )}
                        </div>
                      )}
                    </div>

                    {isDownloading && aggProgress && (
                      <div data-testid={`model-progress-${item.entry.id}`} className="space-y-1.5 rounded-md border border-accent-blue-border/50 bg-accent-blue-soft/60 px-2.5 py-2 text-[11px]">
                        <div className="flex flex-wrap items-center justify-between gap-2 text-accent-blue">
                          <span className="inline-flex items-center gap-1.5 font-medium tabular-nums">
                            <Loader2 className="h-3 w-3 animate-spin" aria-hidden="true" />
                            <span>
                              已完成 {aggProgress.doneFiles} / {aggProgress.totalFiles}
                              {aggProgress.totalBytes > 0
                                ? ` · ${formatModelBytes(aggProgress.downloadedBytes)} / ${formatModelBytes(aggProgress.totalBytes)}`
                                : aggProgress.downloadedBytes > 0 ? ` · ${formatModelBytes(aggProgress.downloadedBytes)}` : ''}
                              {aggPct !== null ? ` (${aggPct}%)` : ''}
                            </span>
                          </span>
                        </div>
                        {aggPct !== null && (
                          <div className="h-1.5 w-full overflow-hidden rounded-full bg-surface">
                            <div className="h-full bg-accent-blue transition-all" style={{ width: `${aggPct}%` }} />
                          </div>
                        )}
                      </div>
                    )}

                    {missingModelscopeRepo && (
                      <div data-testid={`modelscope-missing-${item.entry.id}`} className="flex flex-wrap items-center justify-between gap-2 rounded border border-amber-highlight/35 bg-amber-soft px-2.5 py-1.5 text-[11px] text-ink">
                        <span>{SERVICE_HUB_COPY.modelscopeMissingRepo}</span>
                        <Button type="button" size="sm" variant="secondary" data-testid={`switch-hf-mirror-${item.entry.id}`} onClick={() => onModelSourceChange('hf_mirror')}>
                          {SERVICE_HUB_COPY.switchToHfMirror}
                        </Button>
                      </div>
                    )}
                  </div>
                )
              })}
            </div>
          ) : provider.id === 'mlx_lm' ? (
            <div data-testid="mlx-lm-empty-models" className="flex items-center gap-2 rounded-md border border-hairline bg-surface-elevated px-3 py-2.5 text-[11px] text-ink-secondary">
              <span>mlx-lm 仅加载 MLX 8-bit 权重，由外部 mlx-lm 进程自行拉取；Folio 不提供应用内 GGUF 预置下载。</span>
              <InfoHint
                content="mlx-lm 无法加载 llama.cpp 的 GGUF 权重。请在终端启动 mlx-lm 服务（默认 http://127.0.0.1:8081/v1），由其直接拉取 MLX 权重后连接上方接口地址。"
                ariaLabel="查看 mlx-lm 本地模型说明" testId="mlx-lm-empty-hint"
              />
            </div>
          ) : (
            <p className="text-[11px] text-ink-muted">当前运行时无绑定预置下载包，请按服务地址连接本机已有实例或导入本地资源。</p>
          )}
        </SectionCard>
      )}

      {/* Section 4: Provider-specific Advanced Options */}
      {!isLocal && (provider.supports_clear_thinking || provider.supports_provider_pin) && (
        <SectionCard>
          <h4 className="text-xs font-semibold text-ink">协议高级选项</h4>
          {provider.supports_clear_thinking && (
            <div className="flex items-center justify-between gap-3">
              <div className="space-y-0.5">
                <p className="text-xs font-medium text-ink">{SERVICE_HUB_COPY.clearThinkingLabel}</p>
                <p className="text-[11px] text-ink-secondary">{SERVICE_HUB_COPY.clearThinkingHint}</p>
              </div>
              <Switch aria-label={SERVICE_HUB_COPY.clearThinkingLabel} checked={draft.clearThinking} onCheckedChange={(v) => patchDraft('clearThinking', v)} />
            </div>
          )}
          {provider.supports_provider_pin && (
            <LabeledTextInput id={`provider-pin-${provider.id}`} label={SERVICE_HUB_COPY.providerPinLabel} value={draft.providerPin} onChange={(v) => patchDraft('providerPin', v)} placeholder={SERVICE_HUB_COPY.providerPinPlaceholder} mono={false} />
          )}
        </SectionCard>
      )}

      {/* Section 5: Footer Save Bar */}
      <div className="flex flex-wrap items-center justify-between gap-2 border-t border-hairline pt-3">
        <span className="text-[11px] text-ink-muted tabular-nums">
          {hasCustomGatewayErrors && customGatewayErrorMessage ? (
            <span className="font-medium text-danger" data-testid="custom-gateway-footer-error">{customGatewayErrorMessage}</span>
          ) : isDirty ? (
            <span className="font-medium text-amber-text">有未保存修改 · 点击右侧保存生效</span>
          ) : isCustomGateway ? 'API Key 可选；支持选择协议、配置请求头/额外请求体与模型 ID。'
            : isGoogleTranslate ? '免 API Key；保存自定义地址覆写后可测试连接。'
              : isLocal ? `预计统一内存：${(provider.estimated_memory_mb / 1024).toFixed(2)} GB` : `协议：${provider.protocol}`}
        </span>
        <MaybeTooltip content={customGatewayErrorMessage}>
          <Button type="button" size="sm" variant={isDirty ? 'default' : 'secondary'} disabled={hasCustomGatewayErrors} onClick={handleSave}>
            {SERVICE_HUB_COPY.saveConfig}
          </Button>
        </MaybeTooltip>
      </div>

      <ConfirmDialog
        open={pendingDeleteGateway} onOpenChange={setPendingDeleteGateway}
        title="删除自定义云端网关"
        description={`将删除「${provider.name}」，清除本地安全库中对应的 API Key，并关闭指向该网关的能力路由。`}
        confirmLabel="确认删除" cancelLabel="取消" destructive
        onConfirm={() => { setPendingDeleteGateway(false); void onDeleteCustomCloudGateway?.(provider.id) }}
      />

      <ConfirmDialog
        open={Boolean(pendingDeleteModel)} onOpenChange={(open) => { if (!open) setPendingDeleteModel(null) }}
        title={SERVICE_HUB_COPY.deleteModelConfirmTitle}
        description={
          pendingDeleteModel ? (
            <>
              将从 Folio 模型目录永久删除「{pendingDeleteModel.entry.display_name}」
              {pendingDeleteModel.installed_size_bytes || pendingDeleteModel.entry.total_size_bytes
                ? `（预计释放 ${formatModelBytes(pendingDeleteModel.installed_size_bytes ?? pendingDeleteModel.entry.total_size_bytes ?? 0)}）`
                : ''}
              。此操作不会触碰外部 Hugging Face 缓存目录；如需再次使用可随时重新下载。
            </>
          ) : ''
        }
        confirmLabel={SERVICE_HUB_COPY.deleteModelConfirmAction} cancelLabel="取消" destructive
        onConfirm={() => { if (pendingDeleteModel && onDeleteModel) void onDeleteModel(pendingDeleteModel); setPendingDeleteModel(null) }}
      />
    </div>
  )
}

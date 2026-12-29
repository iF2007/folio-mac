import { useEffect, useMemo, useRef, useState } from 'react'
import {
  Check,
  Download,
  FolderOpen,
  KeyRound,
  Loader2,
  Play,
  PlugZap,
  Plus,
  RefreshCw,
  Square,
  Trash2,
  X,
} from 'lucide-react'
import { ModelSourceSelector } from '@/components/NetworkSourceControls'
import { Badge } from '@/components/ui/badge'
import { Button } from '@/components/ui/button'
import { ConfirmDialog } from '@/components/ui/dialog'
import { InfoHint } from '@/components/ui/info-hint'
import { SegmentedControl } from '@/components/ui/segmented-control'
import { Select } from '@/components/ui/select'
import { Switch } from '@/components/ui/switch'
import { Tooltip } from '@/components/ui/tooltip'
import {
  CAPABILITY_SHORT_LABELS,
  REASONING_LEVEL_META,
  SERVICE_HUB_COPY,
} from '@/lib/copy'
import { mapPool, SETUP_DOWNLOAD_CONCURRENCY } from '@/lib/downloadPool'
import { formatModelBytes } from '@/lib/format'
import {
  isCustomCloudGatewayId,
  isMineruModelId,
  OVIS_OCR3_MODEL_HUB_ID,
  REASONING_LEVELS,
  restartMineruIfRunning,
  type CapabilityId,
  type CustomCloudGateway,
  type CustomGatewayProtocol,
  type MinerUHealthStatus,
  type ModelCatalogStatus,
  type ModelSource,
  type ProviderOverride,
  type ProviderProfile,
  type ProviderProtocol,
  type ReasoningLevel,
} from '@/lib/ipc'
import { DEFAULT_MODEL_DIR } from './defaults'

export interface ConnectionTestResult {
  ok: boolean
  text: string
  latencyMs?: number
  models?: string[]
}

export interface FileDownloadProgress {
  downloaded: number
  total?: number | null
}

export interface ModelBatchProgress {
  doneFiles: number
  totalFiles: number
  downloadedBytes: number
  totalBytes: number
}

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
  onSaveConfig: (
    providerId: string,
    baseUrl: string,
    flags: SaveProviderConfigPayload,
  ) => void | Promise<void>
  onDownloadModel: (
    modelId: string,
    filename: string,
    options?: { skipRestart?: boolean; force?: boolean },
  ) => void | boolean | Promise<void | boolean>
  onDownloadAllModels?: (
    modelId: string,
    files: ModelCatalogStatus['entry']['default_files'],
    options?: { force?: boolean },
  ) => void | Promise<void>
  onRedownloadModel?: (model: ModelCatalogStatus) => void | Promise<void>
  onDeleteModel?: (model: ModelCatalogStatus) => void | Promise<void>
  deletingModels?: Record<string, boolean>
  onAfterModelBatchDownload?: (modelId: string) => void | Promise<void>
  onCancelDownload?: (modelId: string, filename: string) => void | Promise<void>
  onCancelModelBatchDownload?: (modelId: string) => void | Promise<void>
  onTestConnection: (
    providerId: string,
    draftBaseUrl?: string,
    options?: TestConnectionDraftOptions,
  ) => void | Promise<void>
}

interface HeaderRow {
  id: string
  name: string
  value: string
}

const FORBIDDEN_HEADER_NAMES = new Set([
  'host',
  'content-length',
  'transfer-encoding',
  'connection',
  'te',
  'upgrade',
  'keep-alive',
  'proxy-connection',
])

const VALID_HEADER_NAME_RE = /^[!#$%&'*+\-.^_`|~0-9A-Za-z]+$/

function headersRecordToRows(headers?: Record<string, string>): HeaderRow[] {
  if (!headers) return []
  return Object.entries(headers).map(([name, value], idx) => ({
    id: `hdr-${idx}-${name}`,
    name,
    value,
  }))
}

export function validateCustomHeaderRows(rows: ReadonlyArray<HeaderRow>): {
  headers: Record<string, string>
  error: string | null
} {
  const headers: Record<string, string> = {}
  const seenLower = new Set<string>()
  for (const row of rows) {
    const name = row.name.trim()
    const value = row.value
    if (!name && !value.trim()) continue
    if (!name) {
      return { headers: {}, error: '自定义请求头名称不能为空。' }
    }
    if (!VALID_HEADER_NAME_RE.test(name)) {
      return { headers: {}, error: `请求头名称无效：${name}` }
    }
    const lower = name.toLowerCase()
    if (FORBIDDEN_HEADER_NAMES.has(lower)) {
      return { headers: {}, error: `不允许覆写受限请求头：${name}` }
    }
    if (seenLower.has(lower)) {
      return { headers: {}, error: `存在重复请求头（忽略大小写）：${name}` }
    }
    if (/[\r\n\u0000-\u0008\u000b\u000c\u000e-\u001f\u007f]/.test(value)) {
      return { headers: {}, error: `请求头「${name}」的值包含非法换行或控制字符。` }
    }
    seenLower.add(lower)
    headers[name] = value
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

function stableJson(value: unknown): string {
  if (value === null || value === undefined) return ''
  if (Array.isArray(value)) return `[${value.map(stableJson).join(',')}]`
  if (typeof value === 'object') {
    const entries = Object.entries(value as Record<string, unknown>).sort(([a], [b]) =>
      a.localeCompare(b),
    )
    return `{${entries.map(([k, v]) => `${JSON.stringify(k)}:${stableJson(v)}`).join(',')}}`
  }
  return JSON.stringify(value)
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

const CUSTOM_CLOUD_CAPABILITY_OPTIONS: ReadonlyArray<CapabilityId> = [
  'ocr',
  'chat',
  'vision_qa',
  'translation',
  'embedding',
  'reranker',
  'postprocess',
]

const CUSTOM_CLOUD_PROTOCOLS: ReadonlyArray<{
  id: 'openai_compat' | 'anthropic_messages'
  label: string
}> = [
  { id: 'openai_compat', label: 'OpenAI 兼容' },
  { id: 'anthropic_messages', label: 'Anthropic Messages' },
]

const LOCAL_CAPABILITY_MODEL_MAPPING: Record<
  string,
  ReadonlyArray<{ capability: string; format: string; models: string }>
> = {
  omlx: [
    {
      capability: '问答 / 视觉 / 翻译',
      format: 'MLX 连续批处理',
      models: '由 oMLX 服务加载的 MLX Chat / VLM 模型（支持 SSD KV 前缀缓存）',
    },
    {
      capability: '语义向量',
      format: 'MLX',
      models: 'embeddinggemma-2 · Qwen3-Embedding-0.6B（无原生 /rerank）',
    },
  ],
  llama_cpp: [
    { capability: '双语翻译 / 问答', format: 'GGUF Metal', models: 'Hy-MT3-1.8B-Q8_0 等 GGUF 模型' },
    { capability: '语义向量', format: 'GGUF Metal', models: 'Qwen3-Embedding-0.6B-Q8_0' },
    { capability: '语义重排', format: 'GGUF Metal', models: 'Qwen3-Reranker-0.6B-Q8_0（/rerank）' },
  ],
  mlx_lm: [
    { capability: '纯文本问答 / 翻译', format: 'MLX 8-bit', models: 'Hy-MT3-1.8B-8bit 等纯文本 MLX 模型' },
  ],
  mlx_vlm: [
    {
      capability: '视觉 OCR / 框选问答',
      format: 'MLX 8-bit',
      models: 'MinerU2.5-Pro-2605-1.2B-8bit 等多模态 MLX 模型',
    },
  ],
  ollama: [
    {
      capability: '问答 / 视觉 / 翻译 / 向量',
      format: 'Ollama GGUF',
      models: '复用本机 ollama pull 已拉取模型（如 nomic-embed-text、bge-m3；无原生 /rerank）',
    },
  ],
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

  const defaultBaseUrl = override?.base_url ?? customCloudGateway?.base_url ?? provider.base_url
  const defaultClearThinking = override?.clear_thinking_enabled ?? provider.supports_clear_thinking
  const defaultProviderPin = override?.provider_pin ?? ''
  const defaultApiProtocol: CustomGatewayProtocol = override?.api_protocol ?? 'chat_completions'
  const defaultModelValue = override?.default_model ?? ''
  const defaultReasoningLevel: ReasoningLevel | '' = override?.reasoning_level ?? ''
  const defaultCustomHeaders = override?.custom_headers ?? {}
  const defaultExtraBodyText =
    override?.extra_body && Object.keys(override.extra_body).length > 0
      ? JSON.stringify(override.extra_body, null, 2)
      : ''

  const defaultGatewayName = customCloudGateway?.name ?? provider.name
  const defaultGatewayProtocol: 'openai_compat' | 'anthropic_messages' =
    (customCloudGateway?.protocol ?? provider.protocol) === 'anthropic_messages'
      ? 'anthropic_messages'
      : 'openai_compat'
  const defaultGatewayCapabilities: CapabilityId[] =
    customCloudGateway?.capabilities ?? provider.capabilities
  const defaultGatewayModelsText = (
    customCloudGateway?.default_models ?? provider.default_models
  ).join(', ')
  const defaultGatewayNotes = customCloudGateway?.notes ?? provider.notes

  const [baseUrl, setBaseUrl] = useState(defaultBaseUrl)
  const [apiKeyDraft, setApiKeyDraft] = useState('')
  const [savingApiKey, setSavingApiKey] = useState(false)
  const [clearThinking, setClearThinking] = useState(defaultClearThinking)
  const [providerPin, setProviderPin] = useState(defaultProviderPin)
  const [apiProtocol, setApiProtocol] = useState<CustomGatewayProtocol>(defaultApiProtocol)
  const [defaultModel, setDefaultModel] = useState(defaultModelValue)
  const [reasoningLevel, setReasoningLevel] = useState<ReasoningLevel | ''>(defaultReasoningLevel)
  const [headerRows, setHeaderRows] = useState<HeaderRow[]>(() =>
    headersRecordToRows(defaultCustomHeaders),
  )
  const [extraBodyText, setExtraBodyText] = useState(defaultExtraBodyText)
  const [gatewayName, setGatewayName] = useState(defaultGatewayName)
  const [gatewayProtocol, setGatewayProtocol] = useState<'openai_compat' | 'anthropic_messages'>(
    defaultGatewayProtocol,
  )
  const [gatewayCapabilities, setGatewayCapabilities] = useState<CapabilityId[]>(
    defaultGatewayCapabilities,
  )
  const [gatewayModelsText, setGatewayModelsText] = useState(defaultGatewayModelsText)
  const [gatewayNotes, setGatewayNotes] = useState(defaultGatewayNotes)
  const [pendingDeleteGateway, setPendingDeleteGateway] = useState(false)
  const [localBatchDownloading, setLocalBatchDownloading] = useState<Record<string, boolean>>({})
  const [localBatchProgress, setLocalBatchProgress] = useState<Record<string, ModelBatchProgress>>(
    {},
  )
  const [pendingDeleteModel, setPendingDeleteModel] = useState<ModelCatalogStatus | null>(null)

  const nextHeaderSeqRef = useRef(1)
  const localCancelFlagsRef = useRef<Record<string, boolean>>({})
  const localActiveFilesRef = useRef<Record<string, Set<string>>>({})

  const defaultHeadersSignature = useMemo(
    () => stableJson(defaultCustomHeaders),
    [defaultCustomHeaders],
  )
  const defaultExtraBodySignature = useMemo(
    () => stableJson(override?.extra_body ?? null),
    [override?.extra_body],
  )
  const defaultGatewayCapsSignature = useMemo(
    () => [...defaultGatewayCapabilities].sort().join(','),
    [defaultGatewayCapabilities],
  )

  useEffect(() => {
    setBaseUrl(defaultBaseUrl)
    setClearThinking(defaultClearThinking)
    setProviderPin(defaultProviderPin)
    setApiProtocol(defaultApiProtocol)
    setDefaultModel(defaultModelValue)
    setReasoningLevel(defaultReasoningLevel)
    setHeaderRows(headersRecordToRows(defaultCustomHeaders))
    setExtraBodyText(defaultExtraBodyText)
    setGatewayName(defaultGatewayName)
    setGatewayProtocol(defaultGatewayProtocol)
    setGatewayCapabilities(defaultGatewayCapabilities)
    setGatewayModelsText(defaultGatewayModelsText)
    setGatewayNotes(defaultGatewayNotes)
  }, [
    provider.id,
    defaultBaseUrl,
    defaultClearThinking,
    defaultProviderPin,
    defaultApiProtocol,
    defaultModelValue,
    defaultReasoningLevel,
    defaultHeadersSignature,
    defaultExtraBodySignature,
    defaultExtraBodyText,
    defaultGatewayName,
    defaultGatewayProtocol,
    defaultGatewayCapsSignature,
    defaultGatewayModelsText,
    defaultGatewayNotes,
  ])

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

  const headerValidation = useMemo(() => validateCustomHeaderRows(headerRows), [headerRows])
  const extraBodyValidation = useMemo(() => parseExtraBodyText(extraBodyText), [extraBodyText])
  const customCloudMetaError = useMemo(() => {
    if (!isCustomCloud) return null
    if (!gatewayName.trim()) return '自定义云端网关名称不能为空。'
    const urlErr = validateHttpBaseUrl(baseUrl)
    if (urlErr) return urlErr
    if (gatewayCapabilities.length === 0) return '请至少勾选一项能力标签。'
    return null
  }, [isCustomCloud, gatewayName, baseUrl, gatewayCapabilities])

  const customGatewayErrorMessage = isCustomGateway
    ? (customCloudMetaError || headerValidation.error || extraBodyValidation.error)
    : null
  const hasCustomGatewayErrors = Boolean(customGatewayErrorMessage)

  const fetchedModels = connectionTestResult?.models ?? []

  const parsedGatewayDefaultModels = useMemo(
    () =>
      gatewayModelsText
        .split(/[\n,，]/)
        .map((s) => s.trim())
        .filter(Boolean),
    [gatewayModelsText],
  )

  const isDirty = useMemo(() => {
    if (baseUrl.trim() !== defaultBaseUrl.trim()) return true
    if (clearThinking !== defaultClearThinking) return true
    if (providerPin.trim() !== defaultProviderPin.trim()) return true
    if (isCustomGateway) {
      if (apiProtocol !== defaultApiProtocol) return true
      if (defaultModel.trim() !== defaultModelValue.trim()) return true
      if (isCustomLocal && reasoningLevel !== defaultReasoningLevel) return true
      if (stableJson(headerValidation.headers) !== defaultHeadersSignature) return true
      if (
        extraBodyValidation.error !== null ||
        stableJson(extraBodyValidation.value) !== defaultExtraBodySignature
      ) {
        return true
      }
    }
    if (isCustomCloud) {
      if (gatewayName.trim() !== defaultGatewayName.trim()) return true
      if (gatewayProtocol !== defaultGatewayProtocol) return true
      if ([...gatewayCapabilities].sort().join(',') !== defaultGatewayCapsSignature) return true
      if (gatewayModelsText.trim() !== defaultGatewayModelsText.trim()) return true
      if (gatewayNotes.trim() !== defaultGatewayNotes.trim()) return true
    }
    return false
  }, [
    baseUrl,
    defaultBaseUrl,
    clearThinking,
    defaultClearThinking,
    providerPin,
    defaultProviderPin,
    isCustomGateway,
    isCustomLocal,
    isCustomCloud,
    apiProtocol,
    defaultApiProtocol,
    defaultModel,
    defaultModelValue,
    reasoningLevel,
    defaultReasoningLevel,
    headerValidation.headers,
    defaultHeadersSignature,
    extraBodyValidation.error,
    extraBodyValidation.value,
    defaultExtraBodySignature,
    gatewayName,
    defaultGatewayName,
    gatewayProtocol,
    defaultGatewayProtocol,
    gatewayCapabilities,
    defaultGatewayCapsSignature,
    gatewayModelsText,
    defaultGatewayModelsText,
    gatewayNotes,
    defaultGatewayNotes,
  ])

  async function submitApiKey() {
    const val = apiKeyDraft.trim()
    if (!val || savingApiKey) return
    setSavingApiKey(true)
    try {
      const ok = await onSaveKey(keyId, val)
      if (ok !== false) {
        setApiKeyDraft('')
      }
    } finally {
      setSavingApiKey(false)
    }
  }

  function buildDraftTestOptions(): TestConnectionDraftOptions | undefined {
    if (!isCustomGateway) return undefined
    return {
      apiProtocol,
      customHeaders: headerValidation.error ? null : headerValidation.headers,
      extraBody: extraBodyValidation.error ? null : extraBodyValidation.value,
    }
  }

  function handleAddHeaderRow() {
    const seq = nextHeaderSeqRef.current++
    setHeaderRows((prev) => [...prev, { id: `hdr-new-${seq}`, name: '', value: '' }])
  }

  function handleUpdateHeaderRow(id: string, field: 'name' | 'value', nextValue: string) {
    setHeaderRows((prev) =>
      prev.map((row) => (row.id === id ? { ...row, [field]: nextValue } : row)),
    )
  }

  function handleRemoveHeaderRow(id: string) {
    setHeaderRows((prev) => prev.filter((row) => row.id !== id))
  }

  function toggleGatewayCapability(cap: CapabilityId) {
    setGatewayCapabilities((prev) =>
      prev.includes(cap) ? prev.filter((c) => c !== cap) : [...prev, cap],
    )
  }

  function handleSave() {
    if (hasCustomGatewayErrors) return
    const mergedModels = Array.from(
      new Set([
        ...parsedGatewayDefaultModels,
        ...(defaultModel.trim() ? [defaultModel.trim()] : []),
      ]),
    )
    const payload: SaveProviderConfigPayload = {
      clearThinking,
      providerPin: providerPin.trim(),
      ...(isCustomGateway
        ? {
            apiProtocol:
              isCustomCloud && gatewayProtocol === 'anthropic_messages'
                ? 'chat_completions'
                : apiProtocol,
            defaultModel: defaultModel.trim(),
            customHeaders: headerValidation.headers,
            extraBody: extraBodyValidation.value,
          }
        : {}),
      ...(isCustomLocal
        ? {
            reasoningLevel: reasoningLevel || null,
          }
        : {}),
      ...(isCustomCloud
        ? {
            customCloudGateway: {
              id: provider.id,
              name: gatewayName.trim(),
              protocol: gatewayProtocol as ProviderProtocol,
              base_url: baseUrl.trim(),
              capabilities: gatewayCapabilities,
              default_models: mergedModels,
              notes: gatewayNotes.trim(),
              ...(customCloudGateway?.secret_key_id
                ? { secret_key_id: customCloudGateway.secret_key_id }
                : {}),
            },
          }
        : {}),
    }
    void onSaveConfig(provider.id, baseUrl.trim(), payload)
  }

  function startLocalBatchDownload(
    modelId: string,
    files: ModelCatalogStatus['entry']['default_files'],
    options?: { force?: boolean },
  ) {
    localCancelFlagsRef.current[modelId] = false
    const activeSet = new Set<string>()
    localActiveFilesRef.current[modelId] = activeSet
    const totalBytesExpected = files.reduce((sum, f) => sum + (f.size_bytes ?? 0), 0)
    const perFileBytes = new Map<string, { downloaded: number; total: number }>()
    for (const f of files) {
      perFileBytes.set(f.filename, { downloaded: 0, total: f.size_bytes ?? 0 })
    }
    let doneFiles = 0

    setLocalBatchDownloading((prev) => ({ ...prev, [modelId]: true }))
    setLocalBatchProgress((prev) => ({
      ...prev,
      [modelId]: {
        doneFiles: 0,
        totalFiles: files.length,
        downloadedBytes: 0,
        totalBytes: totalBytesExpected,
      },
    }))

    void (async () => {
      let anySucceeded = false
      try {
        await mapPool(files, SETUP_DOWNLOAD_CONCURRENCY, async (file) => {
          if (localCancelFlagsRef.current[modelId]) {
            throw new Error('已取消模型下载。')
          }
          activeSet.add(file.filename)
          try {
            const ok = await onDownloadModel(modelId, file.filename, {
              skipRestart: true,
              ...(options?.force ? { force: true } : {}),
            })
            if (ok === false) {
              throw new Error(`下载失败：${file.filename}`)
            }
            anySucceeded = true
            doneFiles += 1
            const knownSize = file.size_bytes ?? 0
            perFileBytes.set(file.filename, { downloaded: knownSize, total: knownSize })
            let downloadedSum = 0
            let totalSum = 0
            for (const entry of perFileBytes.values()) {
              downloadedSum += entry.downloaded
              totalSum += entry.total
            }
            setLocalBatchProgress((prev) => ({
              ...prev,
              [modelId]: {
                doneFiles,
                totalFiles: files.length,
                downloadedBytes: downloadedSum,
                totalBytes: Math.max(totalBytesExpected, totalSum),
              },
            }))
          } finally {
            activeSet.delete(file.filename)
          }
        })
      } catch {
        // Individual download errors are surfaced by onDownloadModel.
      } finally {
        if (anySucceeded && isMineruModelId(modelId)) {
          try {
            if (onAfterModelBatchDownload) {
              await onAfterModelBatchDownload(modelId)
            } else {
              await restartMineruIfRunning()
            }
          } catch {
            // Non-fatal: models are already saved on disk.
          }
        }
        delete localActiveFilesRef.current[modelId]
        setLocalBatchDownloading((prev) => {
          const next = { ...prev }
          delete next[modelId]
          return next
        })
        setLocalBatchProgress((prev) => {
          const next = { ...prev }
          delete next[modelId]
          return next
        })
      }
    })()
  }

  function cancelLocalBatchDownload(modelId: string) {
    localCancelFlagsRef.current[modelId] = true
    const activeFiles = Array.from(localActiveFilesRef.current[modelId] ?? [])
    for (const filename of activeFiles) {
      void onCancelDownload?.(modelId, filename)
    }
  }

  function resolveModelAggregateProgress(item: ModelCatalogStatus): ModelBatchProgress | null {
    const modelId = item.entry.id
    if (batchDownloadProgress?.[modelId]) return batchDownloadProgress[modelId]
    if (localBatchProgress[modelId]) return localBatchProgress[modelId]
    const files = item.entry.default_files
    const anyFileActive = files.some((f) => Boolean(activeDownloads[`${modelId}::${f.filename}`]))
    if (!anyFileActive) return null
    let downloadedBytes = 0
    let totalBytes = 0
    for (const f of files) {
      const prog = downloadProgress[`${modelId}::${f.filename}`]
      downloadedBytes += prog?.downloaded ?? 0
      totalBytes += prog?.total ?? f.size_bytes ?? 0
    }
    return {
      doneFiles: 0,
      totalFiles: files.length,
      downloadedBytes,
      totalBytes,
    }
  }

  const activeProtocolMeta =
    CUSTOM_GATEWAY_PROTOCOLS.find((p) => p.id === apiProtocol) ?? CUSTOM_GATEWAY_PROTOCOLS[0]

  return (
    <div
      className="rounded-lg border border-hairline bg-surface-elevated p-3.5 space-y-3"
      data-testid={`provider-editor-${provider.id}`}
    >
      {/* Section 1: Header & Connection Status */}
      <section className="space-y-2">
        <div className="flex flex-wrap items-start justify-between gap-2">
          <div className="space-y-1 min-w-0">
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
                <span>
                  {keyConfigured ? SERVICE_HUB_COPY.keyConfigured : SERVICE_HUB_COPY.keyMissing}
                </span>
              </Badge>
            )}
            {isCustomCloud && onDeleteCustomCloudGateway && (
              <Button
                type="button"
                size="sm"
                variant="ghost"
                data-testid="delete-custom-cloud-gateway-btn"
                onClick={() => setPendingDeleteGateway(true)}
                className="text-danger hover:text-danger"
              >
                <Trash2 className="h-3.5 w-3.5" aria-hidden="true" />
                <span>{SERVICE_HUB_COPY.deleteCustomCloudGateway}</span>
              </Button>
            )}
            {customGatewayErrorMessage ? (
              <Tooltip content={customGatewayErrorMessage} side="top">
                <Button
                  size="sm"
                  variant="secondary"
                  disabled={testingConnection || hasCustomGatewayErrors}
                  data-testid="test-connection-btn"
                  onClick={() =>
                    void onTestConnection(provider.id, baseUrl, buildDraftTestOptions())
                  }
                >
                  {testingConnection ? (
                    <Loader2 className="h-3.5 w-3.5 animate-spin" aria-hidden="true" />
                  ) : (
                    <PlugZap className="h-3.5 w-3.5" aria-hidden="true" />
                  )}
                  <span>
                    {isLocalVlmOcr
                      ? SERVICE_HUB_COPY.checkLocalVlmReady
                      : SERVICE_HUB_COPY.testConnection}
                  </span>
                </Button>
              </Tooltip>
            ) : (
              <Button
                size="sm"
                variant="secondary"
                disabled={testingConnection || hasCustomGatewayErrors}
                data-testid="test-connection-btn"
                onClick={() =>
                  void onTestConnection(provider.id, baseUrl, buildDraftTestOptions())
                }
              >
                {testingConnection ? (
                  <Loader2 className="h-3.5 w-3.5 animate-spin" aria-hidden="true" />
                ) : (
                  <PlugZap className="h-3.5 w-3.5" aria-hidden="true" />
                )}
                <span>
                  {isLocalVlmOcr
                    ? SERVICE_HUB_COPY.checkLocalVlmReady
                    : SERVICE_HUB_COPY.testConnection}
                </span>
              </Button>
            )}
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
            {typeof connectionTestResult.latencyMs === 'number' && (
              <span className="font-mono tabular-nums">{connectionTestResult.latencyMs} ms</span>
            )}
          </div>
        )}

        {/* Local MinerU lifecycle controls hosted inside mineru_local editor */}
        {provider.id === 'mineru_local' && onMineruAction && (
          <div
            data-testid="mineru-service-controls"
            className="flex flex-wrap items-center justify-between gap-2.5 rounded-md border border-hairline bg-surface px-3 py-2"
          >
            <div className="min-w-0 flex-1 space-y-0.5">
              <div className="flex flex-wrap items-center gap-2 text-xs font-medium text-ink">
                <span>MinerU 本地服务进程</span>
                <Badge
                  tone={mineruHealth?.reachable ? 'ok' : 'neutral'}
                  data-testid="mineru-status-badge"
                >
                  {mineruHealth?.reachable
                    ? `运行中${mineruHealth.version ? ` · ${mineruHealth.version}` : ''}`
                    : !mineruHealth
                      ? '未检测'
                      : mineruHealth.status === 'stopped'
                        ? '已停止'
                        : '未启动'}
                </Badge>
              </div>
              {mineruHealth &&
                !mineruHealth.reachable &&
                mineruHealth.status &&
                mineruHealth.status !== 'stopped' && (
                  <p
                    data-testid="mineru-status-detail"
                    className="break-words text-[11px] text-ink-secondary"
                  >
                    {mineruHealth.status}
                  </p>
                )}
            </div>
            <div className="flex shrink-0 items-center gap-1.5">
              <Button
                type="button"
                size="sm"
                variant="secondary"
                disabled={mineruBusy}
                onClick={() => void onMineruAction('check')}
              >
                <RefreshCw className="h-3.5 w-3.5" aria-hidden="true" />
                <span>检查状态</span>
              </Button>
              <Button
                type="button"
                size="sm"
                variant="default"
                disabled={mineruBusy}
                onClick={() => void onMineruAction('start')}
              >
                <Play className="h-3.5 w-3.5" aria-hidden="true" />
                <span>启动</span>
              </Button>
              <Button
                type="button"
                size="sm"
                variant="ghost"
                disabled={mineruBusy}
                onClick={() => void onMineruAction('stop')}
              >
                <Square className="h-3.5 w-3.5" aria-hidden="true" />
                <span>停止</span>
              </Button>
            </div>
          </div>
        )}

        {/* Purpose-to-Model Mapping clarity strip for multi-capability local runtimes */}
        {localMappingRows && (
          <div
            data-testid={`engine-capability-map-${provider.id}`}
            className="rounded-md border border-hairline bg-surface px-3 py-2 space-y-1.5"
          >
            <div className="text-[11px] font-semibold text-ink">能力与模型格式对应</div>
            <div className="space-y-1">
              {localMappingRows.map((row) => (
                <div
                  key={row.capability}
                  className="grid gap-1 text-[11px] sm:grid-cols-[118px_96px_minmax(0,1fr)]"
                >
                  <span className="font-medium text-ink">{row.capability}</span>
                  <span className="font-mono text-local-text">{row.format}</span>
                  <span className="text-ink-secondary">{row.models}</span>
                </div>
              ))}
            </div>
          </div>
        )}
      </section>

      {/* Section 2: Connection & Protocol Configuration (or streamlined local_vlm_ocr runtime summary) */}
      {isLocalVlmOcr ? (
        <section
          className="rounded-md border border-hairline bg-surface p-3.5 space-y-2.5"
          data-testid="local-vlm-ocr-summary"
        >
          <div className="space-y-1">
            <h4 className="text-xs font-semibold text-ink">
              {SERVICE_HUB_COPY.localVlmOcrSummaryTitle}
            </h4>
            <p className="text-[11px] leading-relaxed text-ink-secondary">
              {SERVICE_HUB_COPY.localVlmOcrSummaryBody}
            </p>
          </div>
          <details className="rounded-md border border-hairline/70 bg-surface-elevated px-3 py-2 text-xs">
            <summary className="cursor-pointer select-none text-[11px] font-medium text-ink-secondary hover:text-ink">
              {SERVICE_HUB_COPY.localVlmOcrAdvancedEndpoint}
            </summary>
            <div className="mt-2.5 space-y-1.5 text-xs">
              <label
                htmlFor={`local-vlm-base-url-${provider.id}`}
                className="flex h-5 items-center text-ink-secondary"
              >
                {SERVICE_HUB_COPY.baseUrlLabel}
              </label>
              <input
                id={`local-vlm-base-url-${provider.id}`}
                type="text"
                value={baseUrl}
                onChange={(e) => setBaseUrl(e.target.value)}
                className="h-8 w-full rounded-md border border-hairline bg-surface px-2.5 font-mono text-xs text-ink focus:border-accent-blue focus:outline-none"
              />
            </div>
          </details>
        </section>
      ) : (
        <section className="rounded-md border border-hairline bg-surface p-3.5 space-y-3">
          <div className="flex items-center justify-between gap-2">
            <h4 className="text-xs font-semibold text-ink">连接与协议配置</h4>
            {isGoogleTranslate && (
              <span className="text-[11px] text-ink-muted">
                无需配置密钥；默认自动探测源语言并执行中英互译
              </span>
            )}
          </div>

          <div className="grid items-start gap-3 xl:grid-cols-2">
            <div className="space-y-1.5 text-xs">
              <label
                htmlFor={`base-url-${provider.id}`}
                className="flex h-5 items-center gap-1.5 text-ink-secondary"
              >
                {SERVICE_HUB_COPY.baseUrlLabel}
              </label>
              <input
                id={`base-url-${provider.id}`}
                type="text"
                value={baseUrl}
                onChange={(e) => setBaseUrl(e.target.value)}
                className="h-8 w-full rounded-md border border-hairline bg-surface-elevated px-2.5 font-mono text-xs text-ink focus:border-accent-blue focus:outline-none"
              />
            </div>

            {showApiKey && (
              <div className="space-y-1.5 text-xs">
                <label
                  htmlFor={`api-key-${provider.id}`}
                  className="flex h-5 items-center gap-1.5 text-ink-secondary"
                >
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
                        void submitApiKey()
                      }
                    }}
                    placeholder={SERVICE_HUB_COPY.apiKeyPlaceholder}
                    className="h-8 min-w-0 flex-1 rounded-md border border-hairline bg-surface-elevated px-2.5 font-mono text-xs text-ink placeholder:text-ink-muted focus:border-accent-blue focus:outline-none"
                  />
                  <Button
                    size="md"
                    variant="default"
                    disabled={!apiKeyDraft.trim() || savingApiKey}
                    onClick={() => void submitApiKey()}
                  >
                    <Check className="h-3.5 w-3.5" aria-hidden="true" />
                    <span>{SERVICE_HUB_COPY.saveKey}</span>
                  </Button>
                  {keyConfigured && (
                    <Button
                      size="md"
                      variant="ghost"
                      onClick={() => void onDeleteKey(keyId)}
                    >
                      <Trash2 className="h-3.5 w-3.5" aria-hidden="true" />
                      <span>{SERVICE_HUB_COPY.deleteKey}</span>
                    </Button>
                  )}
                </div>
              </div>
            )}
          </div>

        {/* Custom Local / Cloud Gateway Controls */}
        {isCustomGateway && (
          <div className="space-y-3 border-t border-hairline pt-3" data-testid="custom-gateway-config">
            {/* Custom Cloud Gateway Metadata: Name, Wire Protocol, Capability Tags, Default Models, Notes */}
            {isCustomCloud && (
              <div className="space-y-3 border-b border-hairline/70 pb-3" data-testid="custom-cloud-meta">
                <div className="grid items-start gap-3 sm:grid-cols-2">
                  <div className="space-y-1 text-xs">
                    <label
                      htmlFor={`custom-cloud-name-${provider.id}`}
                      className="flex h-5 items-center text-ink-secondary"
                    >
                      网关名称
                    </label>
                    <input
                      id={`custom-cloud-name-${provider.id}`}
                      type="text"
                      value={gatewayName}
                      onChange={(e) => setGatewayName(e.target.value)}
                      data-testid="custom-cloud-name-input"
                      placeholder="例如：公司网关 / 自建 One API"
                      className="h-8 w-full rounded-md border border-hairline bg-surface-elevated px-2.5 text-xs text-ink focus:border-accent-blue focus:outline-none"
                    />
                  </div>
                  <div className="space-y-1 text-xs">
                    <span className="flex h-5 items-center text-ink-secondary">供应商协议</span>
                    <div className="flex h-8 items-center">
                      <SegmentedControl
                        value={gatewayProtocol}
                        onValueChange={setGatewayProtocol}
                        ariaLabel="自定义云端网关协议"
                        size="sm"
                        options={CUSTOM_CLOUD_PROTOCOLS.map((p) => ({
                          value: p.id,
                          testId: `custom-cloud-proto-${p.id}`,
                          label: p.label,
                        }))}
                      />
                    </div>
                  </div>
                </div>

                <div className="space-y-1.5 text-xs">
                  <span className="text-ink-secondary block">支持的能力标签（可多选）</span>
                  <div className="flex flex-wrap gap-1.5">
                    {CUSTOM_CLOUD_CAPABILITY_OPTIONS.map((cap) => {
                      const checked = gatewayCapabilities.includes(cap)
                      return (
                        <label
                          key={cap}
                          data-testid={`custom-cloud-cap-${cap}`}
                          className={`inline-flex cursor-pointer items-center gap-1.5 rounded-md border px-2 py-1 text-[11px] transition-colors ${
                            checked
                              ? 'border-cloud-border bg-cloud-bg font-medium text-cloud-text'
                              : 'border-hairline bg-surface-elevated text-ink-secondary hover:text-ink'
                          }`}
                        >
                          <input
                            type="checkbox"
                            checked={checked}
                            onChange={() => toggleGatewayCapability(cap)}
                            className="h-3 w-3 accent-accent-blue"
                          />
                          <span>{CAPABILITY_SHORT_LABELS[cap]}</span>
                        </label>
                      )
                    })}
                  </div>
                </div>

                <div className="grid items-start gap-3 sm:grid-cols-2">
                  <div className="space-y-1 text-xs">
                    <label
                      htmlFor={`custom-cloud-models-${provider.id}`}
                      className="flex h-5 items-center text-ink-secondary"
                    >
                      预置模型列表（逗号分隔，可选）
                    </label>
                    <input
                      id={`custom-cloud-models-${provider.id}`}
                      type="text"
                      value={gatewayModelsText}
                      onChange={(e) => setGatewayModelsText(e.target.value)}
                      data-testid="custom-cloud-models-input"
                      placeholder="gpt-4.1-mini, text-embedding-3-small"
                      className="h-8 w-full rounded-md border border-hairline bg-surface-elevated px-2.5 font-mono text-xs text-ink focus:border-accent-blue focus:outline-none"
                    />
                  </div>
                  <div className="space-y-1 text-xs">
                    <label
                      htmlFor={`custom-cloud-notes-${provider.id}`}
                      className="flex h-5 items-center text-ink-secondary"
                    >
                      备注说明（可选）
                    </label>
                    <input
                      id={`custom-cloud-notes-${provider.id}`}
                      type="text"
                      value={gatewayNotes}
                      onChange={(e) => setGatewayNotes(e.target.value)}
                      data-testid="custom-cloud-notes-input"
                      placeholder="例如：中转 API，支持问答与向量"
                      className="h-8 w-full rounded-md border border-hairline bg-surface-elevated px-2.5 text-xs text-ink focus:border-accent-blue focus:outline-none"
                    />
                  </div>
                </div>

                {customCloudMetaError && (
                  <p role="alert" data-testid="custom-cloud-meta-error" className="text-[11px] text-danger">
                    {customCloudMetaError}
                  </p>
                )}
              </div>
            )}

            {/* OpenAI Wire Endpoint Selector (Chat Completions vs Responses) */}
            {(!isCustomCloud || gatewayProtocol === 'openai_compat') && (
              <div className="space-y-1.5">
                <div className="flex flex-wrap items-center justify-between gap-2">
                  <span className="text-xs font-medium text-ink">接口协议</span>
                  <SegmentedControl
                    value={apiProtocol}
                    onValueChange={setApiProtocol}
                    ariaLabel="自定义网关协议"
                    size="sm"
                    options={CUSTOM_GATEWAY_PROTOCOLS.map((proto) => ({
                      value: proto.id,
                      testId: `custom-protocol-${proto.id}`,
                      label: (
                        <>
                          <span>{proto.label}</span>
                          <span className="font-mono text-[10px] opacity-80">{proto.path}</span>
                        </>
                      ),
                    }))}
                  />
                </div>
                <p className="text-[11px] text-ink-muted">{activeProtocolMeta.hint}</p>
              </div>
            )}

            {/* Local Custom Gateway Reasoning Level Selector */}
            {isCustomLocal && (
              <div className="space-y-1.5 border-t border-hairline/70 pt-3">
                <div className="grid items-start gap-2.5 sm:grid-cols-[minmax(0,1fr)_220px]">
                  <div className="space-y-0.5">
                    <span className="text-xs font-medium text-ink">
                      {SERVICE_HUB_COPY.reasoningLevelLabel}
                    </span>
                    <p className="text-[11px] text-ink-muted">
                      {reasoningLevel
                        ? REASONING_LEVEL_META[reasoningLevel].note
                        : SERVICE_HUB_COPY.reasoningLevelHint}
                    </p>
                  </div>
                  <Select
                    ariaLabel={SERVICE_HUB_COPY.reasoningLevelLabel}
                    testId="custom-local-reasoning-level-select"
                    size="sm"
                    value={reasoningLevel}
                    className="w-full"
                    options={[
                      { value: '', label: SERVICE_HUB_COPY.reasoningLevelDefault },
                      ...REASONING_LEVELS.map((lvl) => ({
                        value: lvl,
                        label: REASONING_LEVEL_META[lvl].label,
                      })),
                    ]}
                    onValueChange={(next) => setReasoningLevel(next as ReasoningLevel | '')}
                  />
                </div>
              </div>
            )}

            {/* Model Selection: Fetch Model List + Picker + Manual Model ID Input */}
            <div className="space-y-2">
              <div className="flex flex-wrap items-center justify-between gap-2">
                <span className="text-xs font-medium text-ink">默认模型选择</span>
                {customGatewayErrorMessage ? (
                  <Tooltip content={customGatewayErrorMessage} side="top">
                    <Button
                      type="button"
                      size="sm"
                      variant="secondary"
                      disabled={testingConnection || hasCustomGatewayErrors}
                      data-testid="custom-gateway-fetch-models"
                      onClick={() =>
                        void onTestConnection(provider.id, baseUrl, buildDraftTestOptions())
                      }
                    >
                      {testingConnection ? (
                        <Loader2 className="h-3.5 w-3.5 animate-spin" aria-hidden="true" />
                      ) : (
                        <RefreshCw className="h-3.5 w-3.5" aria-hidden="true" />
                      )}
                      <span>{SERVICE_HUB_COPY.fetchModels}</span>
                    </Button>
                  </Tooltip>
                ) : (
                  <Button
                    type="button"
                    size="sm"
                    variant="secondary"
                    disabled={testingConnection || hasCustomGatewayErrors}
                    data-testid="custom-gateway-fetch-models"
                    onClick={() =>
                      void onTestConnection(provider.id, baseUrl, buildDraftTestOptions())
                    }
                  >
                    {testingConnection ? (
                      <Loader2 className="h-3.5 w-3.5 animate-spin" aria-hidden="true" />
                    ) : (
                      <RefreshCw className="h-3.5 w-3.5" aria-hidden="true" />
                    )}
                    <span>{SERVICE_HUB_COPY.fetchModels}</span>
                  </Button>
                )}
              </div>

              <div className="grid items-start gap-2.5 md:grid-cols-2">
                {fetchedModels.length > 0 && (
                  <div className="space-y-1.5 text-xs">
                    <span className="flex h-5 items-center text-ink-secondary">
                      已拉取模型（点选自动填入）
                    </span>
                    <Select
                      ariaLabel="从拉取列表选择模型"
                      testId="custom-gateway-model-select"
                      value={fetchedModels.includes(defaultModel) ? defaultModel : ''}
                      placeholder={`共 ${fetchedModels.length} 个模型，点击选择`}
                      className="w-full"
                      options={fetchedModels.map((modelId) => ({
                        value: modelId,
                        label: modelId,
                      }))}
                      onValueChange={(nextModel) => setDefaultModel(nextModel)}
                    />
                  </div>
                )}

                <div
                  className={
                    fetchedModels.length > 0
                      ? 'space-y-1.5 text-xs'
                      : 'space-y-1.5 text-xs md:col-span-2'
                  }
                >
                  <label
                    htmlFor="custom-gateway-model-id"
                    className="flex h-5 items-center text-ink-secondary"
                  >
                    模型 ID（支持手动输入）
                  </label>
                  <input
                    id="custom-gateway-model-id"
                    type="text"
                    value={defaultModel}
                    onChange={(e) => setDefaultModel(e.target.value)}
                    placeholder="例如：qwen3-8b、gpt-4.1-mini 或网关部署名"
                    data-testid="custom-gateway-model-input"
                    className="h-8 w-full rounded-md border border-hairline bg-surface-elevated px-2.5 font-mono text-xs text-ink placeholder:text-ink-muted focus:border-accent-blue focus:outline-none"
                  />
                </div>
              </div>

              {fetchedModels.length > 0 && (
                <div className="flex flex-wrap gap-1.5" data-testid="custom-gateway-model-pills">
                  {fetchedModels.slice(0, 8).map((modelId) => {
                    const active = defaultModel.trim() === modelId
                    return (
                      <button
                        key={modelId}
                        type="button"
                        aria-pressed={active}
                        onClick={() => setDefaultModel(modelId)}
                        className={`rounded-md border px-2 py-0.5 font-mono text-[11px] transition-colors cursor-pointer ${
                          active
                            ? 'border-accent-blue-border bg-accent-blue-soft font-semibold text-accent-blue'
                            : 'border-hairline bg-surface-elevated text-ink-secondary hover:border-ink-muted hover:text-ink'
                        }`}
                      >
                        {modelId}
                      </button>
                    )
                  })}
                </div>
              )}
            </div>

            {/* Custom HTTP Headers Key-Value Editor */}
            <div className="space-y-2 border-t border-hairline/70 pt-3">
              <div className="flex items-center justify-between gap-2">
                <div className="space-y-0.5">
                  <span className="text-xs font-medium text-ink">自定义 HTTP 请求头</span>
                  <p className="text-[11px] text-ink-muted">
                    随每次网关请求发送（包括拉取模型、问答、翻译与向量接口）。
                  </p>
                </div>
                <Button
                  type="button"
                  size="sm"
                  variant="secondary"
                  data-testid="custom-header-add"
                  onClick={handleAddHeaderRow}
                >
                  <Plus className="h-3.5 w-3.5" aria-hidden="true" />
                  <span>添加请求头</span>
                </Button>
              </div>

              {headerRows.length === 0 ? (
                <p className="text-[11px] text-ink-muted">暂未配置自定义请求头。</p>
              ) : (
                <div className="space-y-1.5">
                  {headerRows.map((row, idx) => (
                    <div
                      key={row.id}
                      className="grid grid-cols-[minmax(0,1fr)_minmax(0,1.25fr)_auto] items-center gap-1.5"
                      data-testid={`custom-header-row-${idx}`}
                    >
                      <input
                        type="text"
                        value={row.name}
                        onChange={(e) => handleUpdateHeaderRow(row.id, 'name', e.target.value)}
                        placeholder="Header 名称，如 X-Tenant-Id"
                        aria-label={`请求头名称 ${idx + 1}`}
                        data-testid={`custom-header-name-${idx}`}
                        className="h-8 rounded-md border border-hairline bg-surface-elevated px-2.5 font-mono text-xs text-ink placeholder:text-ink-muted focus:border-accent-blue focus:outline-none"
                      />
                      <input
                        type="text"
                        value={row.value}
                        onChange={(e) => handleUpdateHeaderRow(row.id, 'value', e.target.value)}
                        placeholder="Header 值"
                        aria-label={`请求头值 ${idx + 1}`}
                        data-testid={`custom-header-value-${idx}`}
                        className="h-8 rounded-md border border-hairline bg-surface-elevated px-2.5 font-mono text-xs text-ink placeholder:text-ink-muted focus:border-accent-blue focus:outline-none"
                      />
                      <Button
                        type="button"
                        size="icon"
                        variant="ghost"
                        aria-label={`删除请求头 ${idx + 1}`}
                        data-testid={`custom-header-remove-${idx}`}
                        onClick={() => handleRemoveHeaderRow(row.id)}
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
                  data-testid="custom-header-error"
                  className="text-[11px] text-danger"
                >
                  {headerValidation.error}
                </p>
              )}
            </div>

            {/* Extra Request Body JSON Editor */}
            <div className="space-y-1.5 border-t border-hairline/70 pt-3">
              <label htmlFor="custom-extra-body" className="block space-y-0.5 text-xs">
                <span className="font-medium text-ink">额外请求体（JSON 对象）</span>
                <p className="text-[11px] text-ink-muted">
                  合并至对话 / 翻译 / 视觉请求顶层 JSON（如 reasoning、top_p、metadata）；不会注入向量与重排接口。
                </p>
              </label>
              <textarea
                id="custom-extra-body"
                rows={4}
                value={extraBodyText}
                onChange={(e) => setExtraBodyText(e.target.value)}
                placeholder={'{\n  "top_p": 0.9,\n  "reasoning": { "effort": "medium" }\n}'}
                data-testid="custom-extra-body-input"
                className="w-full rounded-md border border-hairline bg-surface-elevated p-2.5 font-mono text-xs text-ink placeholder:text-ink-muted focus:border-accent-blue focus:outline-none"
              />
              {extraBodyValidation.error && (
                <p
                  role="alert"
                  data-testid="custom-extra-body-error"
                  className="text-[11px] text-danger"
                >
                  {extraBodyValidation.error}
                </p>
              )}
            </div>
          </div>
        )}
        </section>
      )}

      {/* Section 3: Model Download & Read-Only Storage (Local runtimes with model packs) */}
      {showModelStorage && (
        <section className="rounded-md border border-hairline bg-surface p-3.5 space-y-3">
          <div className="flex flex-wrap items-center justify-between gap-2">
            <h4 className="text-xs font-semibold text-ink">本地模型管理</h4>
            <span className="text-[11px] text-ink-muted">
              下载失败时严格报错，不自动回退其他下载源
            </span>
          </div>

          {/* Read-only default download path */}
          <div className="space-y-1 text-xs">
            <span className="text-ink-secondary block">{SERVICE_HUB_COPY.modelDirLabel}</span>
            <div className="flex flex-wrap items-center justify-between gap-2 rounded-md border border-hairline bg-canvas/60 px-2.5 py-1.5">
              <code
                data-testid="readonly-model-dir"
                className="min-w-0 flex-1 truncate font-mono text-xs text-ink-secondary select-all"
              >
                {effectiveReadOnlyModelDir}
              </code>
              {onOpenModelDir && (
                <Tooltip content="在访达中打开默认模型目录" side="top">
                  <Button
                    type="button"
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

          <ModelSourceSelector
            value={modelSource}
            onChange={onModelSourceChange}
            layout="between"
            testIdPrefix="model-source"
            showHint
          />

          {models.length > 0 ? (
            <div className="space-y-2">
              {models.map((item) => {
                const displayBytes = item.installed_size_bytes ?? item.entry.total_size_bytes
                const sizeText = displayBytes ? formatModelBytes(displayBytes) : null
                const files = item.entry.default_files
                const hasPresetFiles = files.length >= 1
                const inferenceSupport = item.local_inference_support ?? 'managed_local'
                const isDownloadable =
                  item.downloadable !== false &&
                  inferenceSupport !== 'unsupported' &&
                  hasPresetFiles
                const unsupportedReason =
                  item.unsupported_reason?.trim() || SERVICE_HUB_COPY.noPresetPackHint
                const isExternalRuntime = inferenceSupport === 'external_runtime'
                const canDeleteModel = item.installed && item.deletable !== false
                const isExternalOnlyCopy = item.installed && item.deletable === false
                const missingModelscopeRepo =
                  isDownloadable && modelSource === 'modelscope' && !item.entry.modelscope_repo
                const isDownloading =
                  Boolean(downloadingAllModels?.[item.entry.id]) ||
                  Boolean(localBatchDownloading[item.entry.id]) ||
                  files.some((file) =>
                    Boolean(activeDownloads[`${item.entry.id}::${file.filename}`]),
                  )
                const isDeleting = Boolean(deletingModels[item.entry.id])
                const downloadDisabledReason = offlineLock
                  ? '已开启严格离线锁，请先关闭离线锁再下载。'
                  : modelSource === 'local'
                    ? SERVICE_HUB_COPY.localModeNoRemote
                    : missingModelscopeRepo
                      ? SERVICE_HUB_COPY.modelscopeMissingRepo
                      : null
                const aggProgress = isDownloading ? resolveModelAggregateProgress(item) : null
                const aggPct =
                  aggProgress && aggProgress.totalBytes > 0
                    ? Math.min(
                        100,
                        Math.round((aggProgress.downloadedBytes / aggProgress.totalBytes) * 100),
                      )
                    : null

                return (
                  <div
                    key={item.entry.id}
                    data-testid={`model-card-${item.entry.id}`}
                    className="rounded-md border border-hairline bg-surface-elevated px-3 py-2.5 text-xs space-y-2"
                  >
                    <div className="flex flex-wrap items-start justify-between gap-2">
                      <div className="min-w-0 flex-1 space-y-0.5">
                        <div className="flex flex-wrap items-center gap-1.5">
                          <span className="font-medium text-ink">{item.entry.display_name}</span>
                          {isDownloadable ? (
                            <Badge tone={item.installed ? 'ok' : 'neutral'}>
                              {item.installed
                                ? SERVICE_HUB_COPY.installed
                                : SERVICE_HUB_COPY.notInstalled}
                            </Badge>
                          ) : (
                            <span className="inline-flex items-center gap-1">
                              <Badge tone="neutral">
                                {SERVICE_HUB_COPY.unsupportedModelDownload}
                              </Badge>
                              <InfoHint
                                content={unsupportedReason}
                                ariaLabel={`查看 ${item.entry.display_name} 不支持原因`}
                                testId={`model-unsupported-hint-${item.entry.id}`}
                              />
                            </span>
                          )}
                          {isDownloadable && isExternalRuntime && (
                            <span className="inline-flex items-center gap-1">
                              <Badge tone="amber">需外部服务</Badge>
                              <InfoHint
                                content={
                                  item.unsupported_reason?.trim() ||
                                  SERVICE_HUB_COPY.externalRuntimeHint
                                }
                                ariaLabel={`查看 ${item.entry.display_name} 外部运行说明`}
                                testId={`model-external-hint-${item.entry.id}`}
                              />
                            </span>
                          )}
                          {sizeText && (
                            <span className="text-[11px] text-ink-muted tabular-nums">
                              {sizeText}
                            </span>
                          )}
                        </div>
                        <p className="truncate font-mono text-[11px] text-ink-muted">
                          {modelSource === 'modelscope' && item.entry.modelscope_repo
                            ? item.entry.modelscope_repo
                            : item.entry.hf_repo}
                        </p>
                      </div>

                      {isDownloadable && (
                        <div className="flex shrink-0 flex-wrap items-center gap-1.5">
                          {item.installed && onRevealModelInFinder && (
                            <Tooltip content="在访达中选中此模型目录" side="top">
                              <Button
                                type="button"
                                size="sm"
                                variant="secondary"
                                disabled={isDeleting}
                                data-testid={`reveal-model-${item.entry.id}`}
                                onClick={() => void onRevealModelInFinder(item.entry.id)}
                              >
                                <FolderOpen className="h-3.5 w-3.5" aria-hidden="true" />
                                <span>{SERVICE_HUB_COPY.revealInFinder}</span>
                              </Button>
                            </Tooltip>
                          )}

                          {isDownloading ? (
                            <Button
                              type="button"
                              size="sm"
                              variant="ghost"
                              data-testid={`cancel-model-${item.entry.id}`}
                              onClick={() => {
                                if (onCancelModelBatchDownload) {
                                  void onCancelModelBatchDownload(item.entry.id)
                                } else {
                                  cancelLocalBatchDownload(item.entry.id)
                                }
                              }}
                            >
                              <X className="h-3.5 w-3.5" aria-hidden="true" />
                              <span>{SERVICE_HUB_COPY.cancelDownload}</span>
                            </Button>
                          ) : item.installed ? (
                            <>
                              <span className="inline-flex items-center gap-1">
                                <Button
                                  type="button"
                                  size="sm"
                                  variant="secondary"
                                  disabled={Boolean(downloadDisabledReason) || isDeleting}
                                  aria-label={`重新下载 ${item.entry.display_name}`}
                                  data-testid={`redownload-model-${item.entry.id}`}
                                  onClick={() => {
                                    if (isDownloading || isDeleting) return
                                    if (onRedownloadModel) {
                                      void onRedownloadModel(item)
                                      return
                                    }
                                    if (onDownloadAllModels) {
                                      void onDownloadAllModels(item.entry.id, files, {
                                        force: true,
                                      })
                                      return
                                    }
                                    startLocalBatchDownload(item.entry.id, files, { force: true })
                                  }}
                                >
                                  <RefreshCw className="h-3.5 w-3.5" aria-hidden="true" />
                                  <span>{SERVICE_HUB_COPY.redownloadModel}</span>
                                </Button>
                                {downloadDisabledReason && (
                                  <InfoHint
                                    content={downloadDisabledReason}
                                    ariaLabel={`查看 ${item.entry.display_name} 无法重新下载原因`}
                                    testId={`model-download-disabled-hint-${item.entry.id}`}
                                  />
                                )}
                              </span>

                              {canDeleteModel && onDeleteModel && (
                                <Button
                                  type="button"
                                  size="sm"
                                  variant="ghost"
                                  disabled={isDeleting}
                                  aria-label={`删除模型 ${item.entry.display_name}`}
                                  data-testid={`delete-model-${item.entry.id}`}
                                  onClick={() => setPendingDeleteModel(item)}
                                  className="text-danger hover:text-danger"
                                >
                                  {isDeleting ? (
                                    <Loader2 className="h-3.5 w-3.5 animate-spin" aria-hidden="true" />
                                  ) : (
                                    <Trash2 className="h-3.5 w-3.5" aria-hidden="true" />
                                  )}
                                  <span>{SERVICE_HUB_COPY.deleteModel}</span>
                                </Button>
                              )}

                              {isExternalOnlyCopy && (
                                <InfoHint
                                  content={SERVICE_HUB_COPY.externalOnlyModelHint}
                                  ariaLabel={`查看 ${item.entry.display_name} 无法应用内删除原因`}
                                  testId={`model-external-only-hint-${item.entry.id}`}
                                />
                              )}
                            </>
                          ) : (
                            <span className="inline-flex items-center gap-1">
                              <Button
                                type="button"
                                size="sm"
                                variant="default"
                                disabled={Boolean(downloadDisabledReason) || isDeleting}
                                aria-label={`下载模型 ${item.entry.display_name}`}
                                data-testid={`download-model-${item.entry.id}`}
                                onClick={() => {
                                  if (isDownloading || isDeleting) return
                                  if (onDownloadAllModels) {
                                    void onDownloadAllModels(item.entry.id, files)
                                    return
                                  }
                                  startLocalBatchDownload(item.entry.id, files)
                                }}
                              >
                                <Download className="h-3.5 w-3.5" aria-hidden="true" />
                                <span>
                                  {item.entry.id === OVIS_OCR3_MODEL_HUB_ID
                                    ? SERVICE_HUB_COPY.downloadOvisOcr3
                                    : SERVICE_HUB_COPY.downloadModel}
                                </span>
                              </Button>
                              {downloadDisabledReason && (
                                <InfoHint
                                  content={downloadDisabledReason}
                                  ariaLabel={`查看 ${item.entry.display_name} 无法下载原因`}
                                  testId={`model-download-disabled-hint-${item.entry.id}`}
                                />
                              )}
                            </span>
                          )}
                        </div>
                      )}
                    </div>

                    {isDownloading && aggProgress && (
                      <div
                        data-testid={`model-progress-${item.entry.id}`}
                        className="space-y-1.5 rounded-md border border-accent-blue-border/50 bg-accent-blue-soft/60 px-2.5 py-2 text-[11px]"
                      >
                        <div className="flex flex-wrap items-center justify-between gap-2 text-accent-blue">
                          <span className="inline-flex items-center gap-1.5 font-medium tabular-nums">
                            <Loader2 className="h-3 w-3 animate-spin" aria-hidden="true" />
                            <span>
                              已完成 {aggProgress.doneFiles} / {aggProgress.totalFiles}
                              {aggProgress.totalBytes > 0
                                ? ` · ${formatModelBytes(aggProgress.downloadedBytes)} / ${formatModelBytes(aggProgress.totalBytes)}`
                                : aggProgress.downloadedBytes > 0
                                  ? ` · ${formatModelBytes(aggProgress.downloadedBytes)}`
                                  : ''}
                              {aggPct !== null ? ` (${aggPct}%)` : ''}
                            </span>
                          </span>
                        </div>
                        {aggPct !== null && (
                          <div className="h-1.5 w-full overflow-hidden rounded-full bg-surface">
                            <div
                              className="h-full bg-accent-blue transition-all"
                              style={{ width: `${aggPct}%` }}
                            />
                          </div>
                        )}
                      </div>
                    )}

                    {missingModelscopeRepo && (
                      <div
                        data-testid={`modelscope-missing-${item.entry.id}`}
                        className="flex flex-wrap items-center justify-between gap-2 rounded border border-amber-highlight/35 bg-amber-soft px-2.5 py-1.5 text-[11px] text-ink"
                      >
                        <span>{SERVICE_HUB_COPY.modelscopeMissingRepo}</span>
                        <Button
                          type="button"
                          size="sm"
                          variant="secondary"
                          data-testid={`switch-hf-mirror-${item.entry.id}`}
                          onClick={() => onModelSourceChange('hf_mirror')}
                        >
                          {SERVICE_HUB_COPY.switchToHfMirror}
                        </Button>
                      </div>
                    )}
                  </div>
                )
              })}
            </div>
          ) : provider.id === 'mlx_lm' ? (
            <div
              data-testid="mlx-lm-empty-models"
              className="flex items-center gap-2 rounded-md border border-hairline bg-surface-elevated px-3 py-2.5 text-[11px] text-ink-secondary"
            >
              <span>
                mlx-lm 仅加载 MLX 8-bit 权重，由外部 mlx-lm 进程自行拉取；Folio 不提供应用内 GGUF 预置下载。
              </span>
              <InfoHint
                content="mlx-lm 无法加载 llama.cpp 的 GGUF 权重。请在终端启动 mlx-lm 服务（默认 http://127.0.0.1:8081/v1），由其直接拉取 MLX 权重后连接上方接口地址。"
                ariaLabel="查看 mlx-lm 本地模型说明"
                testId="mlx-lm-empty-hint"
              />
            </div>
          ) : (
            <p className="text-[11px] text-ink-muted">
              当前运行时无绑定预置下载包，请按服务地址连接本机已有实例或导入本地资源。
            </p>
          )}
        </section>
      )}

      {/* Section 4: Provider-specific Advanced Options */}
      {!isLocal && (provider.supports_clear_thinking || provider.supports_provider_pin) && (
        <section className="rounded-md border border-hairline bg-surface p-3.5 space-y-3">
          <h4 className="text-xs font-semibold text-ink">协议高级选项</h4>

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
            <div className="space-y-1.5 text-xs">
              <label
                htmlFor={`provider-pin-${provider.id}`}
                className="flex h-5 items-center text-ink-secondary"
              >
                {SERVICE_HUB_COPY.providerPinLabel}
              </label>
              <input
                id={`provider-pin-${provider.id}`}
                type="text"
                value={providerPin}
                onChange={(e) => setProviderPin(e.target.value)}
                placeholder={SERVICE_HUB_COPY.providerPinPlaceholder}
                className="h-8 w-full rounded-md border border-hairline bg-surface-elevated px-2.5 text-xs text-ink placeholder:text-ink-muted focus:border-accent-blue focus:outline-none"
              />
            </div>
          )}
        </section>
      )}

      {/* Section 5: Footer Save Bar */}
      <div className="flex flex-wrap items-center justify-between gap-2 border-t border-hairline pt-3">
        <span className="text-[11px] text-ink-muted tabular-nums">
          {hasCustomGatewayErrors && customGatewayErrorMessage ? (
            <span className="font-medium text-danger" data-testid="custom-gateway-footer-error">
              {customGatewayErrorMessage}
            </span>
          ) : isDirty ? (
            <span className="font-medium text-amber-text">有未保存修改 · 点击右侧保存生效</span>
          ) : isCustomGateway ? (
            'API Key 可选；支持选择协议、配置请求头/额外请求体与模型 ID。'
          ) : isGoogleTranslate ? (
            '免 API Key；保存自定义地址覆写后可测试连接。'
          ) : isLocal ? (
            `预计统一内存：${(provider.estimated_memory_mb / 1024).toFixed(2)} GB`
          ) : (
            `协议：${provider.protocol}`
          )}
        </span>
        {customGatewayErrorMessage ? (
          <Tooltip content={customGatewayErrorMessage} side="top">
            <Button
              type="button"
              size="sm"
              variant={isDirty ? 'default' : 'secondary'}
              disabled={hasCustomGatewayErrors}
              onClick={handleSave}
            >
              {SERVICE_HUB_COPY.saveConfig}
            </Button>
          </Tooltip>
        ) : (
          <Button
            type="button"
            size="sm"
            variant={isDirty ? 'default' : 'secondary'}
            disabled={hasCustomGatewayErrors}
            onClick={handleSave}
          >
            {SERVICE_HUB_COPY.saveConfig}
          </Button>
        )}
      </div>

      <ConfirmDialog
        open={pendingDeleteGateway}
        onOpenChange={setPendingDeleteGateway}
        title="删除自定义云端网关"
        description={`将删除「${provider.name}」，清除本地安全库中对应的 API Key，并关闭指向该网关的能力路由。`}
        confirmLabel="确认删除"
        cancelLabel="取消"
        destructive
        onConfirm={() => {
          setPendingDeleteGateway(false)
          if (onDeleteCustomCloudGateway) {
            void onDeleteCustomCloudGateway(provider.id)
          }
        }}
      />

      <ConfirmDialog
        open={Boolean(pendingDeleteModel)}
        onOpenChange={(open) => {
          if (!open) setPendingDeleteModel(null)
        }}
        title={SERVICE_HUB_COPY.deleteModelConfirmTitle}
        description={
          pendingDeleteModel ? (
            <>
              将从 Folio 模型目录永久删除「{pendingDeleteModel.entry.display_name}」
              {pendingDeleteModel.installed_size_bytes || pendingDeleteModel.entry.total_size_bytes
                ? `（预计释放 ${formatModelBytes(
                    pendingDeleteModel.installed_size_bytes ??
                      pendingDeleteModel.entry.total_size_bytes ??
                      0,
                  )}）`
                : ''}
              。此操作不会触碰外部 Hugging Face 缓存目录；如需再次使用可随时重新下载。
            </>
          ) : (
            ''
          )
        }
        confirmLabel={SERVICE_HUB_COPY.deleteModelConfirmAction}
        cancelLabel="取消"
        destructive
        onConfirm={() => {
          if (pendingDeleteModel && onDeleteModel) {
            void onDeleteModel(pendingDeleteModel)
          }
          setPendingDeleteModel(null)
        }}
      />
    </div>
  )
}

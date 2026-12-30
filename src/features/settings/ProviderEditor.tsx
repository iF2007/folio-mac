import { Fragment, useEffect, useMemo, useRef, useState, type ReactNode } from 'react'
import { Check, Download, FolderOpen, Loader2, Play, PlugZap, Plus, RefreshCw, Square, Trash2, X } from 'lucide-react'
import { ModelSourceSelector } from '@/components/NetworkSourceControls'
import { StatusBadge, type StatusKind } from '@/components/ui/badge'
import { Button } from '@/components/ui/button'
import { ConfirmDialog } from '@/components/ui/dialog'
import { InfoHint } from '@/components/ui/info-hint'
import { Input, Textarea } from '@/components/ui/input'
import { ProgressBar } from '@/components/ui/progress-bar'
import { ActionWithHint, LabeledInput, SectionCard } from '@/components/ui/section'
import { SegmentedControl } from '@/components/ui/segmented-control'
import { Select } from '@/components/ui/select'
import { Switch } from '@/components/ui/switch'
import { Tooltip } from '@/components/ui/tooltip'
import { completeDownloadFile, downloadProgressScale, mapPool, SETUP_DOWNLOAD_CONCURRENCY, summarizeDownloadProgress } from '@/lib/downloadPool'
import { formatModelBytes } from '@/lib/format'
import { getMessages, useI18n, type Locale } from '@/lib/i18n'
import { getLocalCapMap, localizeModelEntry, localizeProviderName, localizeProviderNotes } from '@/lib/i18n/catalog'
import {
  isCustomCloudGatewayId, isMineruModelId, OVIS_OCR3_MODEL_HUB_ID, REASONING_LEVELS, TEXTIN_APP_ID_SECRET_ID, restartMineruIfRunning,
  type CapabilityId, type CustomCloudGateway, type CustomGatewayProtocol, type MinerUHealthStatus,
  type ModelCatalogStatus, type ModelSource, type ProviderOverride, type ProviderProfile,
  type ProviderProtocol, type ReasoningLevel,
} from '@/lib/ipc'
import { CustomCloudGatewayFields, type CustomCloudWireProtocol } from './CustomCloudGatewayFields'
import { canDownloadModel, DEFAULT_MODEL_DIR, isModelDownloading, modelDownloadingStatus, modelFileStatus, providerRestriction, providerRuntimeStatus, type ProviderStatus } from './defaults'
import type { FileDownloadProgress, ModelBatchProgress } from './useModelBatchDownload'

export type { FileDownloadProgress, ModelBatchProgress }
export { canDownloadModel }
export interface ConnectionTestResult { ok: boolean; text: string; models?: string[] }
export interface SaveProviderConfigPayload {
  clearThinking: boolean; providerPin: string; apiProtocol?: CustomGatewayProtocol; defaultModel?: string
  customHeaders?: Record<string, string>; extraBody?: Record<string, unknown> | null
  reasoningLevel?: ReasoningLevel | null; customCloudGateway?: CustomCloudGateway
}
export interface TestConnectionDraftOptions { apiProtocol?: CustomGatewayProtocol | null; customHeaders?: Record<string, string> | null; extraBody?: Record<string, unknown> | null }

export interface ProviderEditorProps {
  provider: ProviderProfile; override?: ProviderOverride; customCloudGateway?: CustomCloudGateway
  keyConfigured?: boolean; modelDir: string; modelSource: ModelSource; models: ModelCatalogStatus[]; offlineLock: boolean
  status?: ProviderStatus; catalogChecked?: boolean
  textInAppIdConfigured?: boolean
  activeDownloads?: Record<string, boolean>; downloadProgress?: Record<string, FileDownloadProgress>
  downloadingAllModels?: Record<string, boolean>; batchDownloadProgress?: Record<string, ModelBatchProgress>
  connectionTestResult?: ConnectionTestResult | null; testingConnection?: boolean
  mineruHealth?: MinerUHealthStatus | null; mineruBusy?: boolean; mineruBusyAction?: 'check' | 'start' | 'stop' | null
  onMineruAction?: (action: 'check' | 'start' | 'stop') => void | Promise<void>
  onDeleteCustomCloudGateway?: (gatewayId: string) => void | Promise<void>
  onOpenModelDir?: () => void | Promise<void>; onRevealModelInFinder?: (modelId: string) => void | Promise<void>
  onModelSourceChange: (source: ModelSource) => void
  onSaveKey: (keyId: string, value: string) => void | boolean | Promise<void | boolean>
  onDeleteKey: (keyId: string) => void | Promise<void>
  onSaveConfig: (providerId: string, baseUrl: string, flags: SaveProviderConfigPayload) => void | Promise<void>
  onDownloadModel: (modelId: string, filename: string, options?: { skipRestart?: boolean; force?: boolean }) => void | boolean | Promise<void | boolean>
  onDownloadAllModels?: (modelId: string, files: ModelCatalogStatus['entry']['default_files'], options?: { force?: boolean }) => void | Promise<void>
  onRedownloadModel?: (model: ModelCatalogStatus) => void | Promise<void>
  onDeleteModel?: (model: ModelCatalogStatus) => void | Promise<void>
  deletingModels?: Record<string, boolean>; onAfterModelBatchDownload?: (modelId: string) => void | Promise<void>
  onCancelDownload?: (modelId: string, filename: string) => void | Promise<void>
  onCancelModelBatchDownload?: (modelId: string) => void | Promise<void>
  onTestConnection: (providerId: string, draftBaseUrl?: string, options?: TestConnectionDraftOptions) => void | Promise<void>
}

interface HeaderRow { id: string; name: string; value: string }
interface ProviderDraft {
  baseUrl: string; clearThinking: boolean; providerPin: string; apiProtocol: CustomGatewayProtocol
  defaultModel: string; reasoningLevel: ReasoningLevel | ''; headerRows: HeaderRow[]; extraBodyText: string
  gatewayName: string; gatewayProtocol: CustomCloudWireProtocol; gatewayCapabilities: CapabilityId[]
  gatewayModelsText: string; gatewayNotes: string
}

const FORBIDDEN_HEADERS = new Set(['host', 'content-length', 'transfer-encoding', 'connection', 'te', 'upgrade', 'keep-alive', 'proxy-connection'])
const VALID_HEADER_RE = /^[!#$%&'*+\-.^_`|~0-9A-Za-z]+$/

export function validateCustomHeaderRows(rows: ReadonlyArray<HeaderRow>, locale: Locale = 'zh-CN'): { headers: Record<string, string>; error: string | null } {
  const errs = getMessages(locale).serviceHub.errors
  const headers: Record<string, string> = {}, seen = new Set<string>()
  for (const row of rows) {
    const name = row.name.trim()
    if (!name && !row.value.trim()) continue
    if (!name) return { headers: {}, error: errs.headerNameEmpty }
    if (!VALID_HEADER_RE.test(name)) return { headers: {}, error: errs.headerNameInvalid(name) }
    const lower = name.toLowerCase()
    if (FORBIDDEN_HEADERS.has(lower)) return { headers: {}, error: errs.headerForbidden(name) }
    if (seen.has(lower)) return { headers: {}, error: errs.headerDuplicate(name) }
    if (/[\r\n\u0000-\u0008\u000b\u000c\u000e-\u001f\u007f]/.test(row.value)) return { headers: {}, error: errs.headerInvalidChars(name) }
    seen.add(lower); headers[name] = row.value
  }
  return { headers, error: null }
}

export function parseExtraBodyText(raw: string, locale: Locale = 'zh-CN'): { value: Record<string, unknown> | null; error: string | null } {
  const errs = getMessages(locale).serviceHub.errors
  const trimmed = raw.trim()
  if (!trimmed) return { value: null, error: null }
  try {
    const parsed: unknown = JSON.parse(trimmed)
    if (typeof parsed !== 'object' || parsed === null || Array.isArray(parsed)) return { value: null, error: errs.extraBodyNotObject }
    return { value: parsed as Record<string, unknown>, error: null }
  } catch { return { value: null, error: errs.extraBodySyntax } }
}

export function validateHttpBaseUrl(raw: string, locale: Locale = 'zh-CN'): string | null {
  const errs = getMessages(locale).serviceHub.errors
  const trimmed = raw.trim()
  if (!trimmed) return errs.urlRequired
  try {
    const parsed = new URL(trimmed)
    return parsed.protocol === 'http:' || parsed.protocol === 'https:' ? null : errs.urlScheme
  } catch { return errs.urlInvalid }
}

const stableJson = (v: unknown): string =>
  v === null || v === undefined ? '' : Array.isArray(v) ? `[${v.map(stableJson).join(',')}]`
    : typeof v === 'object' ? `{${Object.entries(v as Record<string, unknown>).sort(([a], [b]) => a.localeCompare(b)).map(([k, x]) => `${JSON.stringify(k)}:${stableJson(x)}`).join(',')}}` : JSON.stringify(v)

const buildDraft = (provider: ProviderProfile, override?: ProviderOverride, gw?: CustomCloudGateway): ProviderDraft => ({
  baseUrl: override?.base_url ?? gw?.base_url ?? provider.base_url,
  clearThinking: override?.clear_thinking_enabled ?? provider.supports_clear_thinking,
  providerPin: override?.provider_pin ?? '',
  apiProtocol: override?.api_protocol ?? 'chat_completions',
  defaultModel: override?.default_model ?? '',
  reasoningLevel: override?.reasoning_level ?? '',
  headerRows: override?.custom_headers ? Object.entries(override.custom_headers).map(([name, value], i) => ({ id: `hdr-${i}-${name}`, name, value })) : [],
  extraBodyText: override?.extra_body && Object.keys(override.extra_body).length ? JSON.stringify(override.extra_body, null, 2) : '',
  gatewayName: gw?.name ?? provider.name,
  gatewayProtocol: (gw?.protocol ?? provider.protocol) === 'anthropic_messages' ? 'anthropic_messages' : 'openai_compat',
  gatewayCapabilities: [...(gw?.capabilities ?? provider.capabilities)],
  gatewayModelsText: (gw?.default_models ?? provider.default_models).join(', '),
  gatewayNotes: gw?.notes ?? provider.notes,
})

const draftSig = (d: ProviderDraft, headers: Record<string, string>, eb: { value: Record<string, unknown> | null; error: string | null }, isGw: boolean, isLocal: boolean, isCloud: boolean) =>
  JSON.stringify({
    u: d.baseUrl.trim(), c: d.clearThinking, p: d.providerPin.trim(),
    gw: isGw ? { ap: d.apiProtocol, dm: d.defaultModel.trim(), rl: isLocal ? d.reasoningLevel : '', hd: stableJson(headers), eb: eb.error === null ? stableJson(eb.value) : '__ERR__' } : null,
    cc: isCloud ? { n: d.gatewayName.trim(), gp: d.gatewayProtocol, caps: [...d.gatewayCapabilities].sort(), ms: d.gatewayModelsText.trim(), nt: d.gatewayNotes.trim() } : null,
  })

const CUSTOM_GATEWAY_PROTOCOLS: ReadonlyArray<{ id: CustomGatewayProtocol; label: string }> = [
  { id: 'chat_completions', label: 'Chat Completions' },
  { id: 'responses', label: 'Responses' },
]

const LOCAL_CAP_MAP: Record<string, ReadonlyArray<{ capability: string; format: string; models: string }>> = {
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

const MaybeTooltip = ({ content, children }: { content?: string | null; children: ReactNode }) =>
  content ? <Tooltip content={content} side="top">{children}</Tooltip> : <>{children}</>
const BadgeWithHint = ({ state, label, hint, ariaLabel, testId }: { state: StatusKind; label: string; hint: string; ariaLabel: string; testId: string }) =>
  <ActionWithHint hint={hint} hintAriaLabel={ariaLabel} hintTestId={testId}><StatusBadge state={state} label={label} /></ActionWithHint>

export function ProviderStatusBadges({ status, id, compact = false }: { status: ProviderStatus; id?: string; compact?: boolean }) {
  const { t } = useI18n()
  return (
    <span id={id} role={compact ? undefined : 'status'} aria-label={compact ? undefined : t.serviceHub.providerStatusAria} className="flex flex-wrap items-center gap-1">
      {[status.route, status.preparation, status.download, status.runtime, status.restriction].map((indicator) => indicator && (
        <Fragment key={indicator.label}>
          <StatusBadge {...indicator}
            label={!compact && indicator === status.route && indicator.state === 'enabled' && indicator.title ? `${indicator.label} · ${indicator.title}` : indicator.label}
            className={compact ? 'gap-1 px-1.5 py-0 text-[10px]' : 'max-w-full'} />{' '}
        </Fragment>
      ))}
    </span>
  )
}

function ProviderSecretField({ id, keyId, label, configured, onSaveKey, onDeleteKey }: {
  id: string; keyId: string; label: string; configured?: boolean
} & Pick<ProviderEditorProps, 'onSaveKey' | 'onDeleteKey'>) {
  const { t } = useI18n()
  const sh = t.serviceHub
  const [draft, setDraft] = useState('')
  const [saving, setSaving] = useState(false)
  const submit = async () => {
    const value = draft.trim()
    if (!value || saving) return
    setSaving(true)
    try { if ((await onSaveKey(keyId, value)) !== false) setDraft('') } finally { setSaving(false) }
  }
  return (
    <div className="space-y-1.5 text-xs">
      <div className="flex h-5 items-center gap-1.5 text-ink-secondary">
        <label htmlFor={id}>{label}</label>
        <StatusBadge id={`${id}-status`} state={configured === undefined ? 'unknown' : configured ? 'saved' : 'unconfigured'} />
      </div>
      <div className="flex items-center gap-2">
        <Input id={id} type="password" aria-describedby={`${id}-status`} value={draft} onChange={(e) => setDraft(e.target.value)}
          onKeyDown={(e) => { if (e.key === 'Enter' && !e.nativeEvent.isComposing && e.keyCode !== 229) { e.preventDefault(); void submit() } }}
          placeholder={sh.apiKeyPlaceholder} className="min-w-0 flex-1 font-mono" />
        <Button size="md" variant="default" disabled={!draft.trim() || saving} onClick={() => void submit()}><Check className="h-3.5 w-3.5" aria-hidden="true" /><span>{label === 'API Key' ? sh.saveKey : sh.saveNamedKey(label)}</span></Button>
        {configured && <Button size="md" variant="ghost" onClick={() => void onDeleteKey(keyId)}><Trash2 className="h-3.5 w-3.5" aria-hidden="true" /><span>{label === 'API Key' ? sh.deleteKey : sh.deleteNamedKey(label)}</span></Button>}
      </div>
    </div>
  )
}

export function ProviderEditor({
  provider, override, customCloudGateway, keyConfigured, textInAppIdConfigured, modelDir, modelSource, models, offlineLock, status, catalogChecked = true,
  activeDownloads = {}, downloadProgress = {}, downloadingAllModels, batchDownloadProgress,
  connectionTestResult, testingConnection = false, mineruHealth = null, mineruBusy = false, mineruBusyAction = null,
  onMineruAction, onDeleteCustomCloudGateway, onOpenModelDir, onRevealModelInFinder, onModelSourceChange,
  onSaveKey, onDeleteKey, onSaveConfig, onDownloadModel, onDownloadAllModels, onRedownloadModel,
  onDeleteModel, deletingModels = {}, onAfterModelBatchDownload, onCancelDownload, onCancelModelBatchDownload,
  onTestConnection,
}: ProviderEditorProps) {
  const { locale, t } = useI18n()
  const sh = t.serviceHub
  const variantHintById: Record<string, string> = {
    'MinerU-4.5_models_onnx': sh.modelVariantHints.mineruSmall,
    'MinerU-4.5_models_torch': sh.modelVariantHints.mineruSmall,
    'MinerU2.5-Pro-2605-1.2B-GGUF': sh.modelVariantHints.mineruPack,
    [OVIS_OCR3_MODEL_HUB_ID]: sh.modelVariantHints.ovisQuant,
    'tencent/Hy-MT3-1.8B-GGUF': sh.modelVariantHints.hyMt3,
  }
  const providerDisplayName = localizeProviderName(provider, locale)
  const providerNotes = localizeProviderNotes(provider, locale)
  const isCustomCloud = isCustomCloudGatewayId(provider.id), isCustomLocal = provider.id === 'custom_local', isCustomGateway = isCustomLocal || isCustomCloud
  const initialDraft = useMemo(() => buildDraft(provider, override, customCloudGateway), [provider, override, customCloudGateway])
  const initialSig = useMemo(() => draftSig(initialDraft, validateCustomHeaderRows(initialDraft.headerRows, locale).headers, parseExtraBodyText(initialDraft.extraBodyText, locale), isCustomGateway, isCustomLocal, isCustomCloud), [initialDraft, isCustomGateway, isCustomLocal, isCustomCloud, locale])

  const [draft, setDraft] = useState<ProviderDraft>(initialDraft)
  const [pendingDeleteGateway, setPendingDeleteGateway] = useState(false)
  const [pendingDeleteModel, setPendingDeleteModel] = useState<ModelCatalogStatus | null>(null)
  const [standaloneCompleted, setStandaloneCompleted] = useState<Record<string, Set<string>>>({})
  const standaloneFilesRef = useRef<Record<string, string[]>>({})
  const nextHeaderSeqRef = useRef(1)
  const prevResetKeyRef = useRef(`${provider.id}::${initialSig}`)

  useEffect(() => {
    const key = `${provider.id}::${initialSig}`
    if (prevResetKeyRef.current !== key) { prevResetKeyRef.current = key; setDraft(initialDraft) }
  }, [provider.id, initialSig, initialDraft])

  const patchDraft = <K extends keyof ProviderDraft>(key: K, value: ProviderDraft[K]) => setDraft((prev) => ({ ...prev, [key]: value }))
  const updateHeaderRow = (id: string, patch: Partial<HeaderRow>) => patchDraft('headerRows', draft.headerRows.map((r) => (r.id === id ? { ...r, ...patch } : r)))

  const isLocal = provider.kind === 'local', isLocalVlmOcr = provider.protocol === 'local_vlm_ocr', isGoogleTranslate = provider.protocol === 'google_translate_free'
  const showModelStorage = isLocal && !isCustomLocal && provider.id !== 'mdx_local' && provider.id !== 'ollama'
  const visibleModels = useMemo(
    () => models.filter((item) => canDownloadModel(item) || item.installed || (item.installed_size_bytes ?? 0) > 0),
    [models],
  )
  const showApiKey = (provider.requires_api_key || Boolean(provider.secret_key_id)) && provider.protocol !== 'local_mdx' && !isLocalVlmOcr && !isGoogleTranslate
  const isTextIn = provider.id === 'textin'
  const localMappingRows = getLocalCapMap(provider.id, locale, LOCAL_CAP_MAP)
  const prepHint = sh.localPrepHints[provider.id as keyof typeof sh.localPrepHints]

  const headerValidation = useMemo(() => validateCustomHeaderRows(draft.headerRows, locale), [draft.headerRows, locale])
  const extraBodyValidation = useMemo(() => parseExtraBodyText(draft.extraBodyText, locale), [draft.extraBodyText, locale])
  const customCloudMetaError = useMemo(() => {
    if (!isCustomCloud) return null
    if (!draft.gatewayName.trim()) return sh.errors.gatewayNameNotEmpty
    return validateHttpBaseUrl(draft.baseUrl, locale) ?? (draft.gatewayCapabilities.length === 0 ? sh.errors.gatewayCapRequired : null)
  }, [isCustomCloud, draft.gatewayName, draft.baseUrl, draft.gatewayCapabilities, locale, sh.errors])
  const customGatewayError = isCustomGateway ? customCloudMetaError || headerValidation.error || extraBodyValidation.error : null
  const hasErrors = Boolean(customGatewayError)
  const connectionBlocked = customGatewayError || providerRestriction(provider, offlineLock, draft.baseUrl, locale)?.title
  const fetchedModels = connectionTestResult?.models ?? []
  const isDirty = useMemo(() => draftSig(draft, headerValidation.headers, extraBodyValidation, isCustomGateway, isCustomLocal, isCustomCloud) !== initialSig, [draft, headerValidation.headers, extraBodyValidation, isCustomGateway, isCustomLocal, isCustomCloud, initialSig])

  const testOptions = (): TestConnectionDraftOptions | undefined => isCustomGateway
    ? { apiProtocol: draft.apiProtocol, customHeaders: headerValidation.error ? null : headerValidation.headers, extraBody: extraBodyValidation.error ? null : extraBodyValidation.value }
    : undefined

  function handleSave() {
    if (hasErrors) return
    const parsedModels = draft.gatewayModelsText.split(/[\n,，]/).map((s) => s.trim()).filter(Boolean)
    const defaultModel = draft.defaultModel.trim()
    void onSaveConfig(provider.id, draft.baseUrl.trim(), {
      clearThinking: draft.clearThinking, providerPin: draft.providerPin.trim(),
      ...(isCustomGateway ? {
        apiProtocol: isCustomCloud && draft.gatewayProtocol === 'anthropic_messages' ? 'chat_completions' : draft.apiProtocol,
        defaultModel, customHeaders: headerValidation.headers, extraBody: extraBodyValidation.value,
      } : {}),
      ...(isCustomLocal ? { reasoningLevel: draft.reasoningLevel || null } : {}),
      ...(isCustomCloud ? {
        customCloudGateway: {
          id: provider.id, name: draft.gatewayName.trim(), protocol: draft.gatewayProtocol as ProviderProtocol,
          base_url: draft.baseUrl.trim(), capabilities: draft.gatewayCapabilities,
          default_models: Array.from(new Set([...parsedModels, ...(defaultModel ? [defaultModel] : [])])),
          notes: draft.gatewayNotes.trim(), ...(customCloudGateway?.secret_key_id ? { secret_key_id: customCloudGateway.secret_key_id } : {}),
        },
      } : {}),
    })
  }

  // Standalone fallback only when parent omits `onDownloadAllModels` (ServiceHub always passes shared batch state).
  async function runStandaloneBatch(modelId: string, files: ModelCatalogStatus['entry']['default_files'], force: boolean) {
    if (standaloneFilesRef.current[modelId]) return
    standaloneFilesRef.current[modelId] = files.map((f) => f.filename)
    setStandaloneCompleted((prev) => ({ ...prev, [modelId]: new Set() }))
    let ok = false
    try {
      await mapPool(files, SETUP_DOWNLOAD_CONCURRENCY, async (f) => {
        if ((await onDownloadModel(modelId, f.filename, { skipRestart: true, ...(force ? { force: true } : {}) })) !== false) {
          ok = true
          setStandaloneCompleted((prev) => ({ ...prev, [modelId]: new Set(prev[modelId]).add(f.filename) }))
        }
      })
    } catch { /* surfaced by caller */ }
    finally {
      if (ok && isMineruModelId(modelId)) {
        try { await (onAfterModelBatchDownload ? onAfterModelBatchDownload(modelId) : restartMineruIfRunning()) } catch { /* non-fatal */ }
      }
      delete standaloneFilesRef.current[modelId]
      setStandaloneCompleted((prev) => { const next = { ...prev }; delete next[modelId]; return next })
    }
  }

  const startModelBatch = (item: ModelCatalogStatus, force = false) =>
    force && onRedownloadModel ? void onRedownloadModel(item)
      : onDownloadAllModels ? void onDownloadAllModels(item.entry.id, item.entry.default_files, force ? { force: true } : undefined)
        : void runStandaloneBatch(item.entry.id, item.entry.default_files, force)

  const cancelModelBatch = (modelId: string) => {
    if (onCancelModelBatchDownload) return void onCancelModelBatchDownload(modelId)
    for (const filename of standaloneFilesRef.current[modelId] ?? []) void onCancelDownload?.(modelId, filename)
  }

  function resolveProgress(item: ModelCatalogStatus): ModelBatchProgress {
    const modelId = item.entry.id
    if (batchDownloadProgress?.[modelId]) return batchDownloadProgress[modelId]
    return summarizeDownloadProgress(item.entry.default_files.map((f) => {
      const live = downloadProgress[`${modelId}::${f.filename}`]
      const file = { downloaded: live?.downloaded ?? 0, total: live?.total ?? f.size_bytes }
      return standaloneCompleted[modelId]?.has(f.filename) || live?.done ? completeDownloadFile(file) : file
    }))
  }

  const mineruService = provider.id === 'mineru_local' && onMineruAction
    ? status?.runtime ?? providerRuntimeStatus(provider, undefined, mineruHealth, undefined, locale) : undefined

  return (
    <div className="space-y-3 rounded-lg border border-hairline bg-surface-elevated p-3.5" data-testid={`provider-editor-${provider.id}`}>
      <section className="space-y-2">
        <div className="flex flex-wrap items-start justify-between gap-2">
          <div className="min-w-0 space-y-1">
            <h3 className="text-sm font-semibold text-ink">{providerDisplayName}</h3>
            {status && <ProviderStatusBadges status={mineruService ? { ...status, runtime: undefined } : status} />}
            {!isCustomCloud && provider.capabilities.length > 1 && (
              <p className="text-[11px] text-ink-muted">{provider.capabilities.map((cap) => t.capabilityShort[cap]).join(' · ')}</p>
            )}
          </div>
          <div className="flex flex-wrap items-center gap-1.5">
            {isCustomCloud && onDeleteCustomCloudGateway && (
              <Button type="button" size="sm" variant="ghost" data-testid="delete-custom-cloud-gateway-btn" onClick={() => setPendingDeleteGateway(true)} className="text-danger hover:text-danger">
                <Trash2 className="h-3.5 w-3.5" aria-hidden="true" /><span>{sh.deleteCustomCloudGateway}</span>
              </Button>
            )}
            {provider.id !== 'mdx_local' && <MaybeTooltip content={connectionBlocked}>
              <Button size="sm" variant="secondary" disabled={testingConnection || Boolean(connectionBlocked)} data-testid="test-connection-btn" onClick={() => void onTestConnection(provider.id, draft.baseUrl, testOptions())}>
                {testingConnection ? <Loader2 className="h-3.5 w-3.5 animate-spin" aria-hidden="true" /> : <PlugZap className="h-3.5 w-3.5" aria-hidden="true" />}
                <span>{isLocalVlmOcr ? sh.checkLocalVlmReady : sh.testConnection}</span>
              </Button>
            </MaybeTooltip>}
          </div>
        </div>

        {connectionTestResult && (
          <div role="status" data-testid="connection-test-result" className="flex items-start gap-2 rounded-md bg-surface px-2.5 py-2 text-[11px] text-ink-secondary">
            <StatusBadge state={connectionTestResult.ok ? 'success' : 'warning'} label={connectionTestResult.ok ? sh.testOk : sh.testFail} iconOnly />
            <span>{connectionTestResult.text}</span>
          </div>
        )}

        {mineruService && onMineruAction && (
          <div data-testid="mineru-service-controls" className="flex flex-wrap items-center justify-between gap-2.5 rounded-md border border-hairline bg-surface px-3 py-2">
            <div className="min-w-0 flex-1 space-y-0.5">
              <div className="flex flex-wrap items-center gap-2 text-xs font-medium text-ink">
                <span>{sh.mineruService}</span>
                <StatusBadge {...mineruService} role="status" aria-label={sh.mineruStatusAria} data-testid="mineru-status-badge" />
              </div>
              {mineruHealth && !mineruHealth.reachable && mineruHealth.status && mineruHealth.status !== 'stopped' && <p data-testid="mineru-status-detail" className="break-words text-[11px] text-ink-secondary">{mineruHealth.status}</p>}
            </div>
            <div className="flex shrink-0 items-center gap-1.5">
              {([['check', 'secondary', RefreshCw, sh.checkStatus], ['start', 'default', Play, sh.start], ['stop', 'ghost', Square, sh.stop]] as const).map(([action, variant, Icon, label]) => {
                const isActionBusy = mineruBusy && mineruBusyAction === action
                return (
                  <Button key={action} type="button" size="sm" variant={variant} disabled={mineruBusy} aria-busy={isActionBusy || undefined} onClick={() => void onMineruAction(action)}>
                    {isActionBusy && action !== 'check'
                      ? <Loader2 className="h-3.5 w-3.5 animate-spin" aria-hidden="true" />
                      : <Icon className={isActionBusy && action === 'check' ? 'h-3.5 w-3.5 animate-spin' : 'h-3.5 w-3.5'} aria-hidden="true" />}
                    <span>{label}</span>
                  </Button>
                )
              })}
            </div>
          </div>
        )}

        {provider.id === 'mdx_local' && <p className="text-xs text-ink-secondary">{sh.mdxHint}</p>}
        {!isCustomGateway && !isLocalVlmOcr && !isGoogleTranslate && provider.id !== 'mdx_local' && (providerNotes || localMappingRows) && (
          <details className="text-[11px] text-ink-secondary">
            <summary className="cursor-pointer select-none">{sh.providerDetails}</summary>
            {providerNotes && <p className="mt-1.5">{providerNotes}</p>}
            {localMappingRows && (
              <div data-testid={`engine-capability-map-${provider.id}`} className="mt-1.5 space-y-1">
                {localMappingRows.map((row) => (
                  <div key={row.capability} className="grid gap-1 sm:grid-cols-[118px_96px_minmax(0,1fr)]">
                    <span className="font-medium text-ink">{row.capability}</span><span className="font-mono text-local-text">{row.format}</span><span>{row.models}</span>
                  </div>
                ))}
              </div>
            )}
          </details>
        )}
      </section>

      {isLocalVlmOcr ? (
        <SectionCard testId="local-vlm-ocr-summary" className="space-y-2.5">
          <div className="space-y-1">
            <h4 className="text-xs font-semibold text-ink">{sh.localVlmOcrSummaryTitle}</h4>
            <p className="text-[11px] leading-relaxed text-ink-secondary">{sh.localVlmOcrSummaryBody}</p>
          </div>
          <details className="rounded-md border border-hairline/70 bg-surface-elevated px-3 py-2 text-xs">
            <summary className="cursor-pointer select-none text-[11px] font-medium text-ink-secondary hover:text-ink">{sh.localVlmOcrAdvancedEndpoint}</summary>
            <LabeledInput id={`local-vlm-base-url-${provider.id}`} label={sh.baseUrlLabel} value={draft.baseUrl} onChange={(v) => patchDraft('baseUrl', v)} className="mt-2.5" />
          </details>
        </SectionCard>
      ) : (
        <SectionCard className="space-y-3">
          <div className="flex items-center justify-between gap-2">
            <h4 className="text-xs font-semibold text-ink">{sh.connectionSettings}</h4>
          </div>
          <div className="grid items-start gap-3 xl:grid-cols-2">
            <LabeledInput id={`base-url-${provider.id}`} label={sh.baseUrlLabel} value={draft.baseUrl} onChange={(v) => patchDraft('baseUrl', v)} />
            {isTextIn && <ProviderSecretField id="textin-app-id" keyId={TEXTIN_APP_ID_SECRET_ID} label="App ID"
              configured={textInAppIdConfigured} onSaveKey={onSaveKey} onDeleteKey={onDeleteKey} />}
            {showApiKey && <ProviderSecretField id={'api-key-' + provider.id} keyId={provider.secret_key_id ?? provider.id}
              label={isTextIn ? 'Secret Code' : 'API Key'} configured={keyConfigured} onSaveKey={onSaveKey} onDeleteKey={onDeleteKey} />}
          </div>

          {isCustomGateway && (
            <div className="space-y-3 border-t border-hairline pt-3" data-testid="custom-gateway-config">
              {isCustomCloud && (
                <div className="border-b border-hairline/70 pb-3" data-testid="custom-cloud-meta">
                  <CustomCloudGatewayFields
                    idPrefix={`custom-cloud-${provider.id}`} testIdPrefix="custom-cloud" name={draft.gatewayName} protocol={draft.gatewayProtocol}
                    capabilities={draft.gatewayCapabilities} modelsText={draft.gatewayModelsText} notes={draft.gatewayNotes} error={customCloudMetaError}
                    onNameChange={(v) => patchDraft('gatewayName', v)} onProtocolChange={(v) => patchDraft('gatewayProtocol', v)}
                    onToggleCapability={(cap) => patchDraft('gatewayCapabilities', draft.gatewayCapabilities.includes(cap) ? draft.gatewayCapabilities.filter((c) => c !== cap) : [...draft.gatewayCapabilities, cap])}
                    onModelsTextChange={(v) => patchDraft('gatewayModelsText', v)} onNotesChange={(v) => patchDraft('gatewayNotes', v)}
                  />
                </div>
              )}
              {(!isCustomCloud || draft.gatewayProtocol === 'openai_compat') && (
                <div className="space-y-1.5">
                  <div className="flex flex-wrap items-center justify-between gap-2">
                    <span className="text-xs font-medium text-ink">{sh.protocolTitle}</span>
                    <SegmentedControl value={draft.apiProtocol} onValueChange={(v) => patchDraft('apiProtocol', v)} ariaLabel={sh.customGatewayProtocolAria} size="sm"
                      options={CUSTOM_GATEWAY_PROTOCOLS.map((proto) => ({ value: proto.id, testId: `custom-protocol-${proto.id}`, label: proto.label }))}
                    />
                  </div>
                </div>
              )}
              {isCustomLocal && (
                <div className="grid items-start gap-2.5 border-t border-hairline/70 pt-3 sm:grid-cols-[minmax(0,1fr)_220px]">
                  <div className="space-y-0.5">
                    <span className="text-xs font-medium text-ink">{sh.reasoningLevelLabel}</span>
                    <p className="text-[11px] text-ink-muted">{sh.reasoningLevelHint}</p>
                  </div>
                  <Select ariaLabel={sh.reasoningLevelLabel} testId="custom-local-reasoning-level-select" size="sm" value={draft.reasoningLevel} className="w-full"
                    options={[{ value: '', label: sh.reasoningLevelDefault }, ...REASONING_LEVELS.map((lvl) => ({ value: lvl, label: t.reasoningLevels[lvl] }))]}
                    onValueChange={(next) => patchDraft('reasoningLevel', next as ReasoningLevel | '')}
                  />
                </div>
              )}
              <div className="space-y-2">
                <div className="flex flex-wrap items-center justify-between gap-2">
                  <span className="text-xs font-medium text-ink">{sh.defaultModelTitle}</span>
                  <MaybeTooltip content={connectionBlocked}>
                    <Button type="button" size="sm" variant="secondary" disabled={testingConnection || Boolean(connectionBlocked)} data-testid="custom-gateway-fetch-models" onClick={() => void onTestConnection(provider.id, draft.baseUrl, testOptions())}>
                      {testingConnection ? <Loader2 className="h-3.5 w-3.5 animate-spin" aria-hidden="true" /> : <RefreshCw className="h-3.5 w-3.5" aria-hidden="true" />}
                      <span>{sh.fetchModels}</span>
                    </Button>
                  </MaybeTooltip>
                </div>
                <div className="grid items-start gap-2.5 md:grid-cols-2">
                  {fetchedModels.length > 0 && (
                    <div className="space-y-1.5 text-xs">
                      <span className="flex h-5 items-center text-ink-secondary">{sh.fetchedModelsLabel}</span>
                      <Select ariaLabel={sh.selectFromFetchedAria} testId="custom-gateway-model-select" value={fetchedModels.includes(draft.defaultModel) ? draft.defaultModel : ''} placeholder={sh.selectModelPlaceholder} className="w-full" options={fetchedModels.map((m) => ({ value: m, label: m }))} onValueChange={(v) => patchDraft('defaultModel', v)} />
                    </div>
                  )}
                  <LabeledInput id="custom-gateway-model-id" label={sh.manualModelIdLabel} value={draft.defaultModel} onChange={(v) => patchDraft('defaultModel', v)} placeholder={sh.manualModelIdPlaceholder} testId="custom-gateway-model-input" className={fetchedModels.length ? undefined : 'md:col-span-2'} />
                </div>
              </div>

              <div className="space-y-2 border-t border-hairline/70 pt-3">
                <div className="flex items-center justify-between gap-2">
                  <div className="space-y-0.5">
                    <span className="text-xs font-medium text-ink">{sh.customHeadersTitle}</span>
                    <p className="text-[11px] text-ink-muted">{sh.customHeadersNote}</p>
                  </div>
                  <Button type="button" size="sm" variant="secondary" data-testid="custom-header-add" onClick={() => patchDraft('headerRows', [...draft.headerRows, { id: `hdr-new-${nextHeaderSeqRef.current++}`, name: '', value: '' }])}>
                    <Plus className="h-3.5 w-3.5" aria-hidden="true" /><span>{sh.addHeader}</span>
                  </Button>
                </div>
                {draft.headerRows.length > 0 && (
                  <div className="space-y-1.5">
                    {draft.headerRows.map((row, idx) => (
                      <div key={row.id} className="grid grid-cols-[minmax(0,1fr)_minmax(0,1.25fr)_auto] items-center gap-1.5" data-testid={`custom-header-row-${idx}`}>
                        {([['name', sh.headerNamePlaceholder, sh.headerNameAria(idx + 1), `custom-header-name-${idx}`], ['value', sh.headerValuePlaceholder, sh.headerValueAria(idx + 1), `custom-header-value-${idx}`]] as const).map(([field, ph, aria, tid]) => (
                          <Input key={field} type="text" value={row[field]} onChange={(e) => updateHeaderRow(row.id, { [field]: e.target.value })} placeholder={ph} aria-label={aria} data-testid={tid} className="font-mono" />
                        ))}
                        <Button type="button" size="icon" variant="ghost" aria-label={sh.removeHeaderAria(idx + 1)} data-testid={`custom-header-remove-${idx}`} onClick={() => patchDraft('headerRows', draft.headerRows.filter((r) => r.id !== row.id))}><Trash2 className="h-3.5 w-3.5" aria-hidden="true" /></Button>
                      </div>
                    ))}
                  </div>
                )}
                {headerValidation.error && <p role="alert" data-testid="custom-header-error" className="text-[11px] text-danger">{headerValidation.error}</p>}
              </div>

              <div className="space-y-1.5 border-t border-hairline/70 pt-3">
                <label htmlFor="custom-extra-body" className="block space-y-0.5 text-xs">
                  <span className="font-medium text-ink">{sh.extraBodyLabel}</span>
                  <span className="block text-[11px] text-ink-muted">{sh.extraBodyNote}</span>
                </label>
                <Textarea id="custom-extra-body" rows={4} value={draft.extraBodyText} onChange={(e) => patchDraft('extraBodyText', e.target.value)} placeholder={'{\n  "top_p": 0.9,\n  "reasoning": { "effort": "medium" }\n}'} data-testid="custom-extra-body-input" aria-invalid={Boolean(extraBodyValidation.error)} aria-describedby={extraBodyValidation.error ? 'custom-extra-body-error' : undefined} className="font-mono" />
                {extraBodyValidation.error && <p role="alert" id="custom-extra-body-error" data-testid="custom-extra-body-error" className="text-[11px] text-danger">{extraBodyValidation.error}</p>}
              </div>
            </div>
          )}
        </SectionCard>
      )}

      {showModelStorage && (
        <SectionCard className="space-y-3">
          <div className="flex flex-wrap items-center justify-between gap-2">
            <div className="flex items-center gap-1.5">
              <h4 className="text-xs font-semibold text-ink">{sh.localModelMgmtTitle}</h4>
              {prepHint && <InfoHint content={prepHint} ariaLabel={sh.localModelPrepHintAria} testId={`local-model-prep-hint-${provider.id}`} />}
            </div>
          </div>
          <div className="space-y-1 text-xs">
            <span className="block text-ink-secondary">{sh.modelDirLabel}</span>
            <div className="flex flex-wrap items-center justify-between gap-2 rounded-md border border-hairline bg-canvas/60 px-2.5 py-1.5">
              <code data-testid="readonly-model-dir" className="min-w-0 flex-1 select-all truncate font-mono text-xs text-ink-secondary">{modelDir.trim() || DEFAULT_MODEL_DIR}</code>
              {onOpenModelDir && (
                <Tooltip content={sh.openModelDirTooltip} side="top">
                  <Button type="button" size="sm" variant="secondary" aria-label={sh.openModelDirAria} onClick={() => void onOpenModelDir()}><FolderOpen className="h-3.5 w-3.5" aria-hidden="true" /><span>{sh.openModelDir}</span></Button>
                </Tooltip>
              )}
            </div>
          </div>
          <ModelSourceSelector value={modelSource} onChange={onModelSourceChange} layout="between" testIdPrefix="model-source" showHint />
          {visibleModels.length > 0 ? (
            <div className="space-y-2">
              {visibleModels.map((item) => {
                const localized = localizeModelEntry(item, locale)
                const displayBytes = item.installed_size_bytes ?? item.entry.total_size_bytes
                const sizeText = displayBytes ? formatModelBytes(displayBytes) : null
                const support = item.local_inference_support ?? 'managed_local'
                const isDownloadable = canDownloadModel(item)
                const unsupportedReason = localized.unsupportedReason?.trim() || sh.noPresetPackHint
                const missingMs = isDownloadable && modelSource === 'modelscope' && !item.entry.modelscope_repo
                const isDownloading = Boolean(standaloneCompleted[item.entry.id]) || isModelDownloading(item, downloadingAllModels, activeDownloads)
                const fileStatus = modelFileStatus([item], catalogChecked, isDownloading, locale)
                const isDeleting = Boolean(deletingModels[item.entry.id])
                const disabledReason = offlineLock ? sh.offlineLockDownloadBlocked : modelSource === 'local' ? sh.localModeNoRemote : missingMs ? sh.modelscopeMissingRepo : null
                const agg = isDownloading ? resolveProgress(item) : null
                const scale = agg && downloadProgressScale(agg)
                const variantHint = variantHintById[item.entry.id]
                return (
                  <div key={item.entry.id} data-testid={`model-card-${item.entry.id}`} className="space-y-2 rounded-md border border-hairline bg-surface-elevated px-3 py-2.5 text-xs">
                    <div className="flex flex-wrap items-start justify-between gap-2">
                      <div className="min-w-0 flex-1 space-y-0.5">
                        <div className="flex flex-wrap items-center gap-1.5">
                          <span className="font-medium text-ink">{localized.displayName}</span>
                          {variantHint && <InfoHint content={variantHint} ariaLabel={locale === 'en' ? `${localized.displayName} notes` : `查看 ${localized.displayName} 版本选择说明`} testId={`model-variant-hint-${item.entry.id}`} />}
                          {fileStatus && <StatusBadge {...fileStatus} />}
                          {isDownloading && <StatusBadge {...modelDownloadingStatus(locale)} />}
                          {!isDownloadable && <BadgeWithHint state="disabled" label={sh.unsupportedModelDownload} hint={unsupportedReason} ariaLabel={locale === 'en' ? `${localized.displayName} unavailable reason` : `查看 ${localized.displayName} 不支持原因`} testId={`model-unsupported-hint-${item.entry.id}`} />}
                          {isDownloadable && support === 'external_runtime' && <BadgeWithHint state="external" label={sh.externalServiceBadge} hint={localized.unsupportedReason?.trim() || sh.externalRuntimeHint} ariaLabel={locale === 'en' ? `${localized.displayName} external runtime notes` : `查看 ${localized.displayName} 外部运行说明`} testId={`model-external-hint-${item.entry.id}`} />}
                          {sizeText && <span className="text-[11px] text-ink-muted tabular-nums">{sizeText}</span>}
                        </div>
                        {localized.purposeNote && (
                          <p data-testid={`model-note-${item.entry.id}`} className="text-[11px] leading-snug text-ink-muted">
                            {localized.purposeNote}
                          </p>
                        )}
                      </div>
                      {isDownloadable && (
                        <div className="flex shrink-0 flex-wrap items-center gap-1.5">
                          {item.installed && onRevealModelInFinder && (
                            <Tooltip content={sh.revealModelTooltip} side="top">
                              <Button type="button" size="sm" variant="secondary" disabled={isDeleting} data-testid={`reveal-model-${item.entry.id}`} onClick={() => void onRevealModelInFinder(item.entry.id)}><FolderOpen className="h-3.5 w-3.5" aria-hidden="true" /><span>{sh.revealInFinder}</span></Button>
                            </Tooltip>
                          )}
                          {isDownloading ? (
                            <Button type="button" size="sm" variant="ghost" data-testid={`cancel-model-${item.entry.id}`} onClick={() => cancelModelBatch(item.entry.id)}><X className="h-3.5 w-3.5" aria-hidden="true" /><span>{sh.cancelDownload}</span></Button>
                          ) : item.installed ? (
                            <>
                              <ActionWithHint hint={disabledReason} hintAriaLabel={locale === 'en' ? `Cannot re-download ${localized.displayName}` : `查看 ${localized.displayName} 无法重新下载原因`} hintTestId={`model-download-disabled-hint-${item.entry.id}`}>
                                <Button type="button" size="sm" variant="secondary" disabled={Boolean(disabledReason) || isDeleting} aria-label={`${sh.redownloadModel} ${localized.displayName}`} data-testid={`redownload-model-${item.entry.id}`} onClick={() => !isDeleting && startModelBatch(item, true)}><RefreshCw className="h-3.5 w-3.5" aria-hidden="true" /><span>{sh.redownloadModel}</span></Button>
                              </ActionWithHint>
                              {item.deletable !== false && onDeleteModel && (
                                <Button type="button" size="sm" variant="ghost" disabled={isDeleting} aria-label={`${sh.deleteModel} ${localized.displayName}`} data-testid={`delete-model-${item.entry.id}`} onClick={() => setPendingDeleteModel(item)} className="text-danger hover:text-danger">
                                  {isDeleting ? <Loader2 className="h-3.5 w-3.5 animate-spin" aria-hidden="true" /> : <Trash2 className="h-3.5 w-3.5" aria-hidden="true" />}<span>{sh.deleteModel}</span>
                                </Button>
                              )}
                              {item.deletable === false && <InfoHint content={sh.externalOnlyModelHint} ariaLabel={locale === 'en' ? `Cannot delete ${localized.displayName} in app` : `查看 ${localized.displayName} 无法应用内删除原因`} testId={`model-external-only-hint-${item.entry.id}`} />}
                            </>
                          ) : (
                            <ActionWithHint hint={disabledReason} hintAriaLabel={locale === 'en' ? `Cannot download ${localized.displayName}` : `查看 ${localized.displayName} 无法下载原因`} hintTestId={`model-download-disabled-hint-${item.entry.id}`}>
                              <Button type="button" size="sm" variant="default" disabled={Boolean(disabledReason) || isDeleting} aria-label={`${sh.downloadModel} ${localized.displayName}`} data-testid={`download-model-${item.entry.id}`} onClick={() => !isDeleting && startModelBatch(item)}>
                                <Download className="h-3.5 w-3.5" aria-hidden="true" /><span>{item.entry.id === OVIS_OCR3_MODEL_HUB_ID ? sh.downloadOvisOcr3 : sh.downloadModel}</span>
                              </Button>
                            </ActionWithHint>
                          )}
                        </div>
                      )}
                    </div>
                    {isDownloading && agg && (
                      <div data-testid={`model-progress-${item.entry.id}`} className="space-y-1.5 rounded-md border border-accent-blue-border/50 bg-accent-blue-soft/60 px-2.5 py-2 text-[11px]">
                        <div className="flex flex-wrap items-center justify-between gap-2 text-accent-blue">
                          <span className="inline-flex items-center gap-1.5 font-medium tabular-nums">
                            <span>{sh.completedFiles(agg.doneFiles, agg.totalFiles)}{agg.totalBytes > 0 ? ` · ${formatModelBytes(agg.downloadedBytes)} / ${formatModelBytes(agg.totalBytes)}` : agg.downloadedBytes > 0 ? ` · ${formatModelBytes(agg.downloadedBytes)}` : ''}{scale?.percent != null ? ` (${scale.valueText})` : ''}</span>
                          </span>
                        </div>
                        {scale && <ProgressBar label={sh.downloadProgressAria(localized.displayName)} value={scale.value} max={scale.max} aria-valuetext={scale.valueText} />}
                      </div>
                    )}
                    {missingMs && (
                      <div data-testid={`modelscope-missing-${item.entry.id}`} className="flex flex-wrap items-center justify-between gap-2 rounded border border-amber-highlight/35 bg-amber-soft px-2.5 py-1.5 text-[11px] text-ink">
                        <span>{sh.modelscopeMissingRepo}</span>
                        <Button type="button" size="sm" variant="secondary" data-testid={`switch-hf-mirror-${item.entry.id}`} onClick={() => onModelSourceChange('hf_mirror')}>{sh.switchToHfMirror}</Button>
                      </div>
                    )}
                  </div>
                )
              })}
            </div>
          ) : provider.id === 'mlx_lm' ? (
            <div data-testid="mlx-lm-empty-models" className="flex items-center gap-2 rounded-md border border-hairline bg-surface-elevated px-3 py-2.5 text-[11px] text-ink-secondary">
              <span>{sh.mlxLmEmpty}</span>
              <InfoHint content={sh.mlxLmEmptyHint} ariaLabel={sh.mlxLmEmptyHintAria} testId="mlx-lm-empty-hint" />
            </div>
          ) : <p className="text-[11px] text-ink-muted">{sh.connectLocalService}</p>}
        </SectionCard>
      )}

      {!isLocal && (provider.supports_clear_thinking || provider.supports_provider_pin) && (
        <SectionCard className="space-y-3">
          <h4 className="text-xs font-semibold text-ink">{sh.protocolAdvancedTitle}</h4>
          {provider.supports_clear_thinking && (
            <div className="flex items-center justify-between gap-3">
              <div className="space-y-0.5"><p className="text-xs font-medium text-ink">{sh.clearThinkingLabel}</p><p className="text-[11px] text-ink-secondary">{sh.clearThinkingHint}</p></div>
              <Switch aria-label={sh.clearThinkingLabel} checked={draft.clearThinking} onCheckedChange={(v) => patchDraft('clearThinking', v)} />
            </div>
          )}
          {provider.supports_provider_pin && <LabeledInput id={`provider-pin-${provider.id}`} label={sh.providerPinLabel} value={draft.providerPin} onChange={(v) => patchDraft('providerPin', v)} placeholder={sh.providerPinPlaceholder} mono={false} />}
        </SectionCard>
      )}

      <div className="flex flex-wrap items-center justify-between gap-2 border-t border-hairline pt-3">
        <span className="text-[11px] text-ink-muted tabular-nums">
          {hasErrors && customGatewayError ? <span className="font-medium text-danger" data-testid="custom-gateway-footer-error">{customGatewayError}</span>
            : isDirty && <StatusBadge state="warning" label={t.common.unsavedChanges} />}
        </span>
        <MaybeTooltip content={customGatewayError}>
          <Button type="button" size="sm" variant={isDirty ? 'default' : 'secondary'} disabled={hasErrors} onClick={handleSave}>{sh.saveConfig}</Button>
        </MaybeTooltip>
      </div>

      <ConfirmDialog open={pendingDeleteGateway} onOpenChange={setPendingDeleteGateway} title={sh.deleteGatewayTitle} description={sh.deleteGatewayDesc(providerDisplayName)} confirmLabel={sh.confirmDelete} cancelLabel={t.common.cancel} destructive onConfirm={() => { setPendingDeleteGateway(false); void onDeleteCustomCloudGateway?.(provider.id) }} />
      <ConfirmDialog
        open={Boolean(pendingDeleteModel)} onOpenChange={(open) => { if (!open) setPendingDeleteModel(null) }} title={sh.deleteModelConfirmTitle}
        description={pendingDeleteModel ? sh.deleteModelDesc(localizeModelEntry(pendingDeleteModel, locale).displayName, pendingDeleteModel.installed_size_bytes || pendingDeleteModel.entry.total_size_bytes ? formatModelBytes(pendingDeleteModel.installed_size_bytes ?? pendingDeleteModel.entry.total_size_bytes ?? 0) : '') : ''}
        confirmLabel={sh.deleteModelConfirmAction} cancelLabel={t.common.cancel} destructive
        onConfirm={() => { if (pendingDeleteModel && onDeleteModel) void onDeleteModel(pendingDeleteModel); setPendingDeleteModel(null) }}
      />
    </div>
  )
}

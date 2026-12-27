import { useEffect, useState } from 'react'
import { Check, Download, FolderOpen, KeyRound, Loader2, PlugZap, Trash2, X } from 'lucide-react'
import { ModelSourceSelector } from '@/components/NetworkSourceControls'
import { Badge } from '@/components/ui/badge'
import { Button } from '@/components/ui/button'
import { Switch } from '@/components/ui/switch'
import { SERVICE_HUB_COPY } from '@/lib/copy'
import { mapPool, SETUP_DOWNLOAD_CONCURRENCY } from '@/lib/downloadPool'
import { formatModelBytes } from '@/lib/format'
import {
  isMineruModelId,
  restartMineruIfRunning,
  type HfModelPreview,
  type ModelCatalogStatus,
  type ModelSource,
  type ProviderOverride,
  type ProviderProfile,
} from '@/lib/ipc'

export interface ConnectionTestResult {
  ok: boolean
  text: string
  latencyMs?: number
}

export interface FileDownloadProgress {
  downloaded: number
  total?: number | null
}

export interface ProviderEditorProps {
  provider: ProviderProfile
  override?: ProviderOverride
  keyConfigured: boolean
  modelDir: string
  modelSource: ModelSource
  models: ModelCatalogStatus[]
  offlineLock: boolean
  activeDownloads?: Record<string, boolean>
  downloadProgress?: Record<string, FileDownloadProgress>
  downloadingAllModels?: Record<string, boolean>
  connectionTestResult?: ConnectionTestResult | null
  testingConnection?: boolean
  onModelDirChange: (dir: string) => void
  onModelDirBlur?: (dir: string) => void | Promise<void>
  onOpenModelDir?: () => void | Promise<void>
  onModelSourceChange: (source: ModelSource) => void
  onSaveKey: (keyId: string, value: string) => void | Promise<void>
  onDeleteKey: (keyId: string) => void | Promise<void>
  onSaveConfig: (
    providerId: string,
    baseUrl: string,
    flags: { clearThinking: boolean; providerPin: string },
  ) => void | Promise<void>
  onDownloadModel: (
    modelId: string,
    filename: string,
    options?: { skipRestart?: boolean },
  ) => void | boolean | Promise<void | boolean>
  onDownloadAllModels?: (
    modelId: string,
    files: ModelCatalogStatus['entry']['default_files'],
  ) => void | Promise<void>
  onAfterModelBatchDownload?: (modelId: string) => void | Promise<void>
  onCancelDownload?: (modelId: string, filename: string) => void | Promise<void>
  onPreviewHfVariant?: (catalogModelId: string, repo: string) => Promise<HfModelPreview>
  onDownloadHfFile?: (
    catalogModelId: string,
    repo: string,
    filename: string,
    confirmed: boolean,
  ) => void | Promise<void>
  onTestConnection: (providerId: string, draftBaseUrl?: string) => void | Promise<void>
}

function ModelFileRow({
  filename,
  sizeBytes,
  downloading,
  progress,
  downloadDisabled,
  downloadTestId,
  progressTestId,
  onDownload,
  onCancel,
}: {
  filename: string
  sizeBytes?: number | null
  downloading: boolean
  progress?: FileDownloadProgress
  downloadDisabled: boolean
  downloadTestId?: string
  progressTestId?: string
  onDownload: () => void
  onCancel?: () => void
}) {
  const fileSize = sizeBytes ? formatModelBytes(sizeBytes) : null
  const progTotal = progress?.total ?? sizeBytes ?? null
  const progPct =
    progress && progTotal && progTotal > 0
      ? Math.min(100, Math.round((progress.downloaded / progTotal) * 100))
      : null

  return (
    <li className="flex items-center justify-between gap-2 text-[11px]">
      <div className="min-w-0 flex-1 flex items-center gap-2">
        <span className="min-w-0 truncate font-mono text-ink-secondary" title={filename}>
          {filename}
        </span>
        {downloading && progress ? (
          <span
            data-testid={progressTestId}
            className="shrink-0 font-mono text-accent-blue tabular-nums"
          >
            {formatModelBytes(progress.downloaded)}
            {progTotal ? ` / ${formatModelBytes(progTotal)}` : ''}
            {progPct !== null ? ` (${progPct}%)` : ''}
          </span>
        ) : (
          fileSize && <span className="shrink-0 text-ink-muted tabular-nums">{fileSize}</span>
        )}
      </div>
      {downloading && onCancel ? (
        <Button
          size="sm"
          variant="ghost"
          className="shrink-0"
          aria-label={`取消下载 ${filename}`}
          onClick={onCancel}
        >
          <X className="h-3 w-3" aria-hidden="true" />
          <span>{SERVICE_HUB_COPY.cancelDownload}</span>
        </Button>
      ) : (
        <Button
          size="sm"
          variant="secondary"
          className="shrink-0"
          disabled={downloadDisabled || downloading}
          aria-label={`下载 ${filename}`}
          data-testid={downloadTestId}
          onClick={onDownload}
        >
          <Download className="h-3 w-3" aria-hidden="true" />
          <span>{SERVICE_HUB_COPY.downloadModel}</span>
        </Button>
      )}
    </li>
  )
}

function AlternateVersionDownload({
  catalogModelId,
  modelSource,
  offlineLock,
  activeDownloads,
  downloadProgress,
  onCancelDownload,
  onPreviewHfVariant,
  onDownloadHfFile,
}: {
  catalogModelId: string
  modelSource: ModelSource
  offlineLock: boolean
  activeDownloads: Record<string, boolean>
  downloadProgress: Record<string, FileDownloadProgress>
  onCancelDownload?: (modelId: string, filename: string) => void | Promise<void>
  onPreviewHfVariant?: (catalogModelId: string, repo: string) => Promise<HfModelPreview>
  onDownloadHfFile?: (
    catalogModelId: string,
    repo: string,
    filename: string,
    confirmed: boolean,
  ) => void | Promise<void>
}) {
  const [repo, setRepo] = useState('')
  const [preview, setPreview] = useState<HfModelPreview | null>(null)
  const [confirmed, setConfirmed] = useState(false)
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState<string | null>(null)
  const hfReady = modelSource === 'huggingface' || modelSource === 'hf_mirror'

  async function lookup() {
    if (!onPreviewHfVariant || !repo.trim()) return
    setBusy(true)
    setError(null)
    try {
      const next = await onPreviewHfVariant(catalogModelId, repo.trim())
      setPreview(next)
      setConfirmed(next.series_match)
    } catch (err: unknown) {
      setPreview(null)
      setError(err instanceof Error ? err.message : String(err))
    } finally {
      setBusy(false)
    }
  }

  return (
    <div className="space-y-2 border-t border-hairline/70 pt-2">
      <p className="text-[11px] text-ink-secondary">{SERVICE_HUB_COPY.otherVersion}</p>
      {!hfReady ? (
        <p className="text-[11px] text-ink-muted">{SERVICE_HUB_COPY.otherVersionNeedHf}</p>
      ) : (
        <>
          <div className="flex flex-wrap items-center gap-1.5">
            <input
              type="text"
              value={repo}
              onChange={(e) => setRepo(e.target.value)}
              placeholder="tencent/Hy-MT3-1.8B-GGUF"
              aria-label={`${SERVICE_HUB_COPY.otherVersionRepo} ${catalogModelId}`}
              data-testid={`hf-repo-${catalogModelId}`}
              className="min-w-0 flex-1 rounded-md border border-hairline bg-surface px-2.5 py-1.5 font-mono text-[11px] text-ink focus:border-accent-blue focus:outline-none"
            />
            <Button
              size="sm"
              variant="secondary"
              disabled={offlineLock || busy || !repo.trim() || !onPreviewHfVariant}
              data-testid={`hf-lookup-${catalogModelId}`}
              onClick={() => void lookup()}
            >
              {SERVICE_HUB_COPY.otherVersionLookup}
            </Button>
          </div>
          {error && <p className="text-[11px] text-danger">{error}</p>}
          {preview && !preview.series_match && (
            <label className="flex items-center gap-2 text-[11px] text-ink-secondary">
              <input
                type="checkbox"
                checked={confirmed}
                onChange={(e) => setConfirmed(e.target.checked)}
              />
              <span>{SERVICE_HUB_COPY.otherVersionConfirm}</span>
            </label>
          )}
          {preview && (
            <ul className="space-y-1.5">
              {preview.files.map((file) => {
                const dlKey = `${preview.repo}::${file.filename}`
                return (
                  <ModelFileRow
                    key={file.filename}
                    filename={file.filename}
                    sizeBytes={file.size_bytes}
                    downloading={Boolean(activeDownloads[dlKey])}
                    progress={downloadProgress[dlKey]}
                    downloadDisabled={offlineLock || (!preview.series_match && !confirmed)}
                    downloadTestId={`hf-download-${catalogModelId}-${file.filename}`}
                    progressTestId={`hf-progress-${catalogModelId}-${file.filename}`}
                    onDownload={() =>
                      void onDownloadHfFile?.(catalogModelId, preview.repo, file.filename, confirmed)
                    }
                    onCancel={
                      onCancelDownload
                        ? () => void onCancelDownload(preview.repo, file.filename)
                        : undefined
                    }
                  />
                )
              })}
            </ul>
          )}
        </>
      )}
    </div>
  )
}

export function ProviderEditor({
  provider,
  override,
  keyConfigured,
  modelDir,
  modelSource,
  models,
  offlineLock,
  activeDownloads = {},
  downloadProgress = {},
  downloadingAllModels,
  connectionTestResult,
  testingConnection = false,
  onModelDirChange,
  onModelDirBlur,
  onOpenModelDir,
  onModelSourceChange,
  onSaveKey,
  onDeleteKey,
  onSaveConfig,
  onDownloadModel,
  onDownloadAllModels,
  onAfterModelBatchDownload,
  onCancelDownload,
  onPreviewHfVariant,
  onDownloadHfFile,
  onTestConnection,
}: ProviderEditorProps) {
  const defaultBaseUrl = override?.base_url ?? provider.base_url
  const defaultClearThinking = override?.clear_thinking_enabled ?? provider.supports_clear_thinking
  const defaultProviderPin = override?.provider_pin ?? ''

  const [baseUrl, setBaseUrl] = useState(defaultBaseUrl)
  const [apiKeyDraft, setApiKeyDraft] = useState('')
  const [clearThinking, setClearThinking] = useState(defaultClearThinking)
  const [providerPin, setProviderPin] = useState(defaultProviderPin)
  const [downloadingAll, setDownloadingAll] = useState<Record<string, boolean>>({})

  useEffect(() => {
    setBaseUrl(defaultBaseUrl)
    setClearThinking(defaultClearThinking)
    setProviderPin(defaultProviderPin)
  }, [provider.id, defaultBaseUrl, defaultClearThinking, defaultProviderPin])

  const isLocal = provider.kind === 'local'
  const isCustomGateway = provider.id === 'custom_local'
  const showModelDir = isLocal && !isCustomGateway
  const showApiKey =
    (provider.requires_api_key || Boolean(provider.secret_key_id)) && provider.protocol !== 'local_mdx'
  const keyId = provider.secret_key_id ?? provider.id
  const isDirty =
    baseUrl.trim() !== defaultBaseUrl.trim() ||
    clearThinking !== defaultClearThinking ||
    providerPin.trim() !== defaultProviderPin.trim()

  function submitApiKey() {
    const val = apiKeyDraft.trim()
    if (!val) return
    void onSaveKey(keyId, val)
    setApiKeyDraft('')
  }

  return (
    <div
      className="rounded-lg border border-hairline bg-surface-elevated p-4 space-y-4"
      data-testid={`provider-editor-${provider.id}`}
    >
      <div className="flex flex-wrap items-start justify-between gap-2">
        <div className="space-y-1 min-w-0">
          <div className="flex flex-wrap items-center gap-2">
            <h3 className="text-sm font-semibold text-ink">{provider.name}</h3>
            <Badge tone={isLocal ? 'ok' : 'amber'}>
              {isLocal ? SERVICE_HUB_COPY.localRuntime : SERVICE_HUB_COPY.cloudProvider}
            </Badge>
            <Badge tone="neutral">{provider.protocol}</Badge>
          </div>
          <p className="text-xs text-ink-secondary">{provider.notes}</p>
        </div>

        <div className="flex flex-wrap items-center gap-2">
          {showApiKey && (
            <Badge tone={keyConfigured ? 'ok' : 'neutral'}>
              <KeyRound className="h-3 w-3" aria-hidden="true" />
              <span>{keyConfigured ? SERVICE_HUB_COPY.keyConfigured : SERVICE_HUB_COPY.keyMissing}</span>
            </Badge>
          )}
          <Button
            size="sm"
            variant="secondary"
            disabled={testingConnection}
            onClick={() => void onTestConnection(provider.id, baseUrl)}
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

      {/* Shared endpoint & secret controls */}
      <div className="grid gap-3 xl:grid-cols-2">
        <label className="space-y-1 text-xs">
          <span className="text-ink-secondary">{SERVICE_HUB_COPY.baseUrlLabel}</span>
          <input
            type="text"
            value={baseUrl}
            onChange={(e) => setBaseUrl(e.target.value)}
            className="w-full rounded-md border border-hairline bg-surface px-2.5 py-1.5 font-mono text-xs text-ink focus:border-accent-blue focus:outline-none"
          />
        </label>

        {showModelDir && (
          <div className="space-y-1 text-xs">
            <label htmlFor={`model-dir-${provider.id}`} className="text-ink-secondary block">
              {SERVICE_HUB_COPY.modelDirLabel}
            </label>
            <div className="flex items-center gap-1.5">
              <input
                id={`model-dir-${provider.id}`}
                type="text"
                value={modelDir}
                onChange={(e) => onModelDirChange(e.target.value)}
                onBlur={(e) => void onModelDirBlur?.(e.target.value)}
                title={modelDir}
                className="min-w-0 flex-1 rounded-md border border-hairline bg-surface px-2.5 py-1.5 font-mono text-xs text-ink focus:border-accent-blue focus:outline-none"
              />
              {onOpenModelDir && (
                <Button
                  size="sm"
                  variant="secondary"
                  aria-label="打开模型目录"
                  title="在访达中打开模型目录"
                  onClick={() => void onOpenModelDir()}
                >
                  <FolderOpen className="h-3.5 w-3.5" aria-hidden="true" />
                  <span>打开</span>
                </Button>
              )}
            </div>
          </div>
        )}

        {showApiKey && (
          <div className="space-y-1 text-xs">
            <label htmlFor={`api-key-${provider.id}`} className="text-ink-secondary block">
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
                <Button
                  size="sm"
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

      {/* Local runtime controls: download source + provider-filtered model catalog */}
      {showModelDir && (
        <div className="space-y-3 border-t border-hairline pt-3">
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
                const sizeMb = item.entry.total_size_bytes
                  ? formatModelBytes(item.entry.total_size_bytes)
                  : null
                const files = item.entry.default_files
                const missingModelscopeRepo =
                  modelSource === 'modelscope' && !item.entry.modelscope_repo
                const isBatchDownloading =
                  Boolean(downloadingAllModels?.[item.entry.id]) ||
                  Boolean(downloadingAll[item.entry.id]) ||
                  files.some((file) => Boolean(activeDownloads[`${item.entry.id}::${file.filename}`]))
                return (
                  <div
                    key={item.entry.id}
                    className="rounded-md border border-hairline bg-surface px-3 py-2.5 text-xs space-y-2"
                  >
                    <div className="flex flex-wrap items-start justify-between gap-2">
                      <div className="min-w-0 flex-1 space-y-0.5">
                        <div className="flex flex-wrap items-center gap-2">
                          <span className="font-medium text-ink">{item.entry.display_name}</span>
                          <Badge tone={item.installed ? 'ok' : 'neutral'}>
                            {item.installed ? SERVICE_HUB_COPY.installed : SERVICE_HUB_COPY.notInstalled}
                          </Badge>
                          {sizeMb && (
                            <span className="text-[11px] text-ink-muted tabular-nums">{sizeMb}</span>
                          )}
                        </div>
                        <p className="truncate font-mono text-[11px] text-ink-muted">
                          {modelSource === 'modelscope' && item.entry.modelscope_repo
                            ? item.entry.modelscope_repo
                            : item.entry.hf_repo}
                          {item.entry.file_count ? ` · ${item.entry.file_count} 文件` : ''}
                          {files.length === 0 ? ' · 暂无预置文件清单' : ''}
                        </p>
                      </div>

                      {files.length === 0 && (
                        <Button
                          size="sm"
                          variant="secondary"
                          className="shrink-0"
                          disabled
                          title="暂无预置文件清单"
                        >
                          <Download className="h-3.5 w-3.5" aria-hidden="true" />
                          <span>{SERVICE_HUB_COPY.downloadModel}</span>
                        </Button>
                      )}
                      {files.length > 1 && (
                        <Button
                          size="sm"
                          variant="secondary"
                          className="shrink-0"
                          disabled={
                            modelSource === 'local' ||
                            offlineLock ||
                            missingModelscopeRepo ||
                            isBatchDownloading
                          }
                          aria-label={`下载全部 ${item.entry.display_name}`}
                          data-testid={`download-all-${item.entry.id}`}
                          onClick={() => {
                            if (isBatchDownloading) return
                            if (onDownloadAllModels) {
                              void onDownloadAllModels(item.entry.id, files)
                              return
                            }
                            setDownloadingAll((prev) => ({ ...prev, [item.entry.id]: true }))
                            void (async () => {
                              let anySucceeded = false
                              try {
                                await mapPool(files, SETUP_DOWNLOAD_CONCURRENCY, async (file) => {
                                  const ok = await onDownloadModel(item.entry.id, file.filename, {
                                    skipRestart: true,
                                  })
                                  if (ok === false) {
                                    throw new Error(`下载失败：${file.filename}`)
                                  }
                                  anySucceeded = true
                                })
                              } catch {
                                // Individual download errors are already toasted by onDownloadModel.
                              } finally {
                                if (anySucceeded && isMineruModelId(item.entry.id)) {
                                  try {
                                    if (onAfterModelBatchDownload) {
                                      await onAfterModelBatchDownload(item.entry.id)
                                    } else {
                                      await restartMineruIfRunning()
                                    }
                                  } catch {
                                    // Non-fatal: models are already saved on disk.
                                  }
                                }
                                setDownloadingAll((prev) => {
                                  const next = { ...prev }
                                  delete next[item.entry.id]
                                  return next
                                })
                              }
                            })()
                          }}
                        >
                          {isBatchDownloading ? (
                            <Loader2 className="h-3.5 w-3.5 animate-spin" aria-hidden="true" />
                          ) : (
                            <Download className="h-3.5 w-3.5" aria-hidden="true" />
                          )}
                          <span>{SERVICE_HUB_COPY.downloadAll}</span>
                        </Button>
                      )}
                    </div>

                    {missingModelscopeRepo && (
                      <div
                        data-testid={`modelscope-missing-${item.entry.id}`}
                        className="flex flex-wrap items-center justify-between gap-2 rounded border border-amber-highlight/35 bg-amber-soft px-2.5 py-1.5 text-[11px] text-ink"
                      >
                        <span>{SERVICE_HUB_COPY.modelscopeMissingRepo}</span>
                        <Button
                          size="sm"
                          variant="secondary"
                          data-testid={`switch-hf-mirror-${item.entry.id}`}
                          onClick={() => onModelSourceChange('hf_mirror')}
                        >
                          {SERVICE_HUB_COPY.switchToHfMirror}
                        </Button>
                      </div>
                    )}

                    {files.length > 0 && (
                      <ul className="space-y-1.5 border-t border-hairline/70 pt-2">
                        {files.map((file) => {
                          const dlKey = `${item.entry.id}::${file.filename}`
                          return (
                            <ModelFileRow
                              key={file.filename}
                              filename={file.filename}
                              sizeBytes={file.size_bytes}
                              downloading={Boolean(activeDownloads[dlKey])}
                              progress={downloadProgress[dlKey]}
                              downloadDisabled={
                                modelSource === 'local' || offlineLock || missingModelscopeRepo
                              }
                              downloadTestId={`download-${item.entry.id}-${file.filename}`}
                              progressTestId={`progress-${item.entry.id}-${file.filename}`}
                              onDownload={() => void onDownloadModel(item.entry.id, file.filename)}
                              onCancel={
                                onCancelDownload
                                  ? () => void onCancelDownload(item.entry.id, file.filename)
                                  : undefined
                              }
                            />
                          )
                        })}
                      </ul>
                    )}
                    <AlternateVersionDownload
                      catalogModelId={item.entry.id}
                      modelSource={modelSource}
                      offlineLock={offlineLock}
                      activeDownloads={activeDownloads}
                      downloadProgress={downloadProgress}
                      onCancelDownload={onCancelDownload}
                      onPreviewHfVariant={onPreviewHfVariant}
                      onDownloadHfFile={onDownloadHfFile}
                    />
                  </div>
                )
              })}
            </div>
          ) : (
            <p className="text-[11px] text-ink-muted">
              当前运行时无绑定预置下载包，请按服务地址连接本机已有实例或导入本地资源。
            </p>
          )}
        </div>
      )}

      {/* Provider-specific cloud flags */}
      {!isLocal && (provider.supports_clear_thinking || provider.supports_provider_pin) && (
        <div className="space-y-3 border-t border-hairline pt-3">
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
              <span className="text-ink-secondary">{SERVICE_HUB_COPY.providerPinLabel}</span>
              <input
                type="text"
                value={providerPin}
                onChange={(e) => setProviderPin(e.target.value)}
                placeholder={SERVICE_HUB_COPY.providerPinPlaceholder}
                className="w-full rounded-md border border-hairline bg-surface px-2.5 py-1.5 text-xs text-ink placeholder:text-ink-muted focus:border-accent-blue focus:outline-none"
              />
            </label>
          )}
        </div>
      )}

      <div className="flex flex-wrap items-center justify-between gap-2 border-t border-hairline pt-3">
        <span className="text-[11px] text-ink-muted tabular-nums">
          {isDirty ? (
            <span className="font-medium text-amber-text">有未保存修改 · 点击右侧保存生效</span>
          ) : isCustomGateway ? (
            'API Key 可选；保存接口地址后即可测试连接。'
          ) : isLocal ? (
            `预计统一内存：${(provider.estimated_memory_mb / 1024).toFixed(2)} GB`
          ) : (
            `协议：${provider.protocol}`
          )}
        </span>
        <Button
          size="sm"
          variant={isDirty ? 'default' : 'secondary'}
          onClick={() =>
            onSaveConfig(provider.id, baseUrl.trim(), {
              clearThinking,
              providerPin: providerPin.trim(),
            })
          }
        >
          {SERVICE_HUB_COPY.saveConfig}
        </Button>
      </div>
    </div>
  )
}

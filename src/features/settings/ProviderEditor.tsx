import { useEffect, useState } from 'react'
import { Check, Download, KeyRound, PlugZap, Trash2 } from 'lucide-react'
import { Badge } from '@/components/ui/badge'
import { Button } from '@/components/ui/button'
import { Switch } from '@/components/ui/switch'
import { MODEL_SOURCE_META, SERVICE_HUB_COPY } from '@/lib/copy'
import type {
  ModelCatalogStatus,
  ModelSource,
  ProviderOverride,
  ProviderProfile,
} from '@/lib/ipc'

export interface ProviderEditorProps {
  provider: ProviderProfile
  override?: ProviderOverride
  keyConfigured: boolean
  modelDir: string
  modelSource: ModelSource
  models: ModelCatalogStatus[]
  offlineLock: boolean
  onModelDirChange: (dir: string) => void
  onModelDirBlur?: (dir: string) => void | Promise<void>
  onModelSourceChange: (source: ModelSource) => void
  onSaveKey: (keyId: string, value: string) => void | Promise<void>
  onDeleteKey: (keyId: string) => void | Promise<void>
  onSaveConfig: (
    providerId: string,
    baseUrl: string,
    flags: { clearThinking: boolean; providerPin: string },
  ) => void | Promise<void>
  onDownloadModel: (modelId: string, filename: string) => void | Promise<void>
  onTestConnection: (providerId: string) => void | Promise<void>
}

export function ProviderEditor({
  provider,
  override,
  keyConfigured,
  modelDir,
  modelSource,
  models,
  offlineLock,
  onModelDirChange,
  onModelDirBlur,
  onModelSourceChange,
  onSaveKey,
  onDeleteKey,
  onSaveConfig,
  onDownloadModel,
  onTestConnection,
}: ProviderEditorProps) {
  const [baseUrl, setBaseUrl] = useState(override?.base_url ?? provider.base_url)
  const [apiKeyDraft, setApiKeyDraft] = useState('')
  const [clearThinking, setClearThinking] = useState(
    override?.clear_thinking_enabled ?? provider.supports_clear_thinking,
  )
  const [providerPin, setProviderPin] = useState(override?.provider_pin ?? '')

  useEffect(() => {
    setBaseUrl(override?.base_url ?? provider.base_url)
    setClearThinking(override?.clear_thinking_enabled ?? provider.supports_clear_thinking)
    setProviderPin(override?.provider_pin ?? '')
  }, [
    provider.id,
    provider.base_url,
    provider.supports_clear_thinking,
    override?.base_url,
    override?.clear_thinking_enabled,
    override?.provider_pin,
  ])

  const isLocal = provider.kind === 'local'
  const keyId = provider.secret_key_id ?? provider.id

  return (
    <div
      className="rounded-lg border border-hairline bg-surface-elevated p-4 space-y-4"
      data-testid={`provider-editor-${provider.id}`}
    >
      <div className="flex flex-wrap items-center justify-between gap-2">
        <div className="space-y-1">
          <div className="flex items-center gap-2">
            <h3 className="text-sm font-semibold text-ink">{provider.name}</h3>
            <Badge tone={isLocal ? 'ok' : 'amber'}>
              {isLocal ? SERVICE_HUB_COPY.localRuntime : SERVICE_HUB_COPY.cloudProvider}
            </Badge>
            <Badge tone="neutral">{provider.protocol}</Badge>
          </div>
          <p className="text-xs text-ink-secondary">{provider.notes}</p>
        </div>

        <div className="flex items-center gap-2">
          {!isLocal && (
            <Badge tone={keyConfigured ? 'ok' : 'neutral'}>
              <KeyRound className="h-3 w-3" aria-hidden="true" />
              <span>{keyConfigured ? SERVICE_HUB_COPY.keyConfigured : SERVICE_HUB_COPY.keyMissing}</span>
            </Badge>
          )}
          <Button
            size="sm"
            variant="secondary"
            onClick={() => void onTestConnection(provider.id)}
          >
            <PlugZap className="h-3.5 w-3.5" aria-hidden="true" />
            <span>{SERVICE_HUB_COPY.testConnection}</span>
          </Button>
        </div>
      </div>

      {/* Shared endpoint configuration */}
      <div className="grid gap-3 md:grid-cols-2">
        <label className="space-y-1 text-xs">
          <span className="text-ink-secondary">{SERVICE_HUB_COPY.baseUrlLabel}</span>
          <input
            type="text"
            value={baseUrl}
            onChange={(e) => setBaseUrl(e.target.value)}
            className="w-full rounded-md border border-hairline bg-surface px-2.5 py-1.5 font-mono text-xs text-ink focus:border-accent-blue focus:outline-none"
          />
        </label>

        {isLocal && (
          <label className="space-y-1 text-xs">
            <span className="text-ink-secondary">{SERVICE_HUB_COPY.modelDirLabel}</span>
            <input
              type="text"
              value={modelDir}
              onChange={(e) => onModelDirChange(e.target.value)}
              onBlur={(e) => void onModelDirBlur?.(e.target.value)}
              className="w-full rounded-md border border-hairline bg-surface px-2.5 py-1.5 font-mono text-xs text-ink focus:border-accent-blue focus:outline-none"
            />
          </label>
        )}

        {!isLocal && provider.requires_api_key && (
          <div className="space-y-1 text-xs">
            <span className="text-ink-secondary">API Key</span>
            <div className="flex items-center gap-2">
              <input
                type="password"
                value={apiKeyDraft}
                onChange={(e) => setApiKeyDraft(e.target.value)}
                placeholder={SERVICE_HUB_COPY.apiKeyPlaceholder}
                className="min-w-0 flex-1 rounded-md border border-hairline bg-surface px-2.5 py-1.5 font-mono text-xs text-ink placeholder:text-ink-muted focus:border-accent-blue focus:outline-none"
              />
              <Button
                size="sm"
                variant="default"
                disabled={!apiKeyDraft.trim()}
                onClick={() => {
                  const val = apiKeyDraft.trim()
                  if (!val) return
                  void onSaveKey(keyId, val)
                  setApiKeyDraft('')
                }}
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

      {/* Local runtime controls: download source + manifest status */}
      {isLocal && (
        <div className="space-y-3 border-t border-hairline pt-3">
          <div className="flex flex-wrap items-center justify-between gap-2">
            <span className="text-xs font-medium text-ink">
              {SERVICE_HUB_COPY.modelSourceTitle}
            </span>
            <div className="flex flex-wrap items-center gap-1.5" role="group" aria-label={SERVICE_HUB_COPY.modelSourceTitle}>
              {MODEL_SOURCE_META.map((src) => (
                <Button
                  key={src.id}
                  size="sm"
                  variant={modelSource === src.id ? 'default' : 'secondary'}
                  onClick={() => onModelSourceChange(src.id)}
                  data-testid={`model-source-${src.id}`}
                >
                  {src.label}
                </Button>
              ))}
            </div>
          </div>

          {modelSource === 'hf_mirror' && (
            <p className="text-[11px] font-mono text-ink-secondary">
              {SERVICE_HUB_COPY.hfMirrorEnvHint}
            </p>
          )}
          {modelSource === 'local' && (
            <p className="text-[11px] text-ink-secondary">
              {SERVICE_HUB_COPY.localModeNoRemote}
            </p>
          )}

          {models.length > 0 && (
            <div className="space-y-2">
              {models.map((item) => {
                const sizeMb = item.entry.total_size_bytes
                  ? `${(item.entry.total_size_bytes / 1_000_000).toFixed(1)} MB`
                  : null
                const primaryFile = item.entry.default_files[0]?.filename ?? null
                return (
                  <div
                    key={item.entry.id}
                    className="flex flex-wrap items-center justify-between gap-2 rounded-md border border-hairline bg-surface px-3 py-2 text-xs"
                  >
                    <div className="min-w-0 space-y-0.5">
                      <div className="flex items-center gap-2">
                        <span className="font-medium text-ink">{item.entry.display_name}</span>
                        <Badge tone={item.installed ? 'ok' : 'neutral'}>
                          {item.installed ? SERVICE_HUB_COPY.installed : SERVICE_HUB_COPY.notInstalled}
                        </Badge>
                        {sizeMb && (
                          <span className="text-[11px] text-ink-muted tabular-nums">{sizeMb}</span>
                        )}
                      </div>
                      <p className="truncate font-mono text-[11px] text-ink-muted">
                        {item.entry.hf_repo}
                        {item.entry.file_count ? ` · ${item.entry.file_count} 文件` : ''}
                        {!primaryFile ? ' · 暂无预置文件清单' : ''}
                      </p>
                    </div>
                    <Button
                      size="sm"
                      variant="secondary"
                      disabled={modelSource === 'local' || offlineLock || !primaryFile}
                      title={!primaryFile ? '暂无预置文件清单' : undefined}
                      onClick={() => {
                        if (!primaryFile) return
                        void onDownloadModel(item.entry.id, primaryFile)
                      }}
                    >
                      <Download className="h-3.5 w-3.5" aria-hidden="true" />
                      <span>{SERVICE_HUB_COPY.downloadModel}</span>
                    </Button>
                  </div>
                )
              })}
            </div>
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

      <div className="flex items-center justify-between border-t border-hairline pt-3">
        <span className="text-[11px] text-ink-muted tabular-nums">
          {isLocal
            ? `预计统一内存：${(provider.estimated_memory_mb / 1024).toFixed(2)} GB`
            : SERVICE_HUB_COPY.neverEscalate}
        </span>
        <Button
          size="sm"
          variant="default"
          onClick={() =>
            onSaveConfig(provider.id, baseUrl.trim(), { clearThinking, providerPin: providerPin.trim() })
          }
        >
          {SERVICE_HUB_COPY.saveConfig}
        </Button>
      </div>
    </div>
  )
}

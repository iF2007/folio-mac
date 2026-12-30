import { History, Loader2, Plus, RefreshCw, Send, Settings2, Sparkles, Trash2, X } from 'lucide-react'
import { memo, useEffect, useMemo, useRef, useState, useSyncExternalStore } from 'react'
import { MarkdownContent } from '@/components/MarkdownContent'
import { Badge, StatusBadge } from '@/components/ui/badge'
import { Button } from '@/components/ui/button'
import { ModelCombobox } from '@/components/ui/combobox'
import { Textarea } from '@/components/ui/input'
import { Popover, PopoverContent, PopoverTrigger } from '@/components/ui/popover'
import { Select } from '@/components/ui/select'
import { Tooltip } from '@/components/ui/tooltip'
import { filterModelsForCapability } from '@/features/settings/defaults'
import { useI18n } from '@/lib/i18n'
import { localizeProviderName } from '@/lib/i18n/catalog'
import { compareProviderNames, type CapabilityRoute, type CitationCandidate, type ConversationRecord, type ProviderProfile } from '@/lib/ipc'
import type { CompanionStreamSnapshot, CompanionStreamStore } from './streamStore'

export { createCompanionStreamStore, type CompanionStreamSnapshot, type CompanionStreamStore } from './streamStore'

export interface CompanionMessage {
  id: string
  role: 'user' | 'assistant'
  content: string
  selected_text?: string | null
  region_label?: string | null
  reasoning_content?: string | null
  citations?: CitationCandidate[]
  invalid_refs?: number[]
  model?: string
  streaming?: boolean
}

interface CompanionPanelProps {
  bookTitle: string | null
  messages: CompanionMessage[]
  loading: boolean
  error: string | null
  attachedSelection: string | null
  attachedRegionLabel: string | null
  streamStore?: CompanionStreamStore
  conversations?: ConversationRecord[]
  activeConversationId?: string | null
  modelConfigured?: boolean | null
  activeModelLabel?: string | null
  chatRoute?: CapabilityRoute | null
  providers?: ReadonlyArray<ProviderProfile>
  offlineLock?: boolean
  modelSwitching?: boolean
  onFetchProviderModels?: (providerId: string) => Promise<string[]>
  onSwitchChatModel?: (providerId: string, modelId: string) => Promise<boolean | void> | boolean | void
  onClearSelection: () => void
  onSend: (question: string, thinkingMode: 'default' | 'enabled' | 'disabled') => Promise<void> | void
  onJumpToCitation: (citation: CitationCandidate) => void
  onNewConversation?: () => void
  onSelectConversation?: (conversationId: string) => void
  onDeleteConversation?: (conversationId: string) => void
  onOpenSettings?: () => void
  onClose?: () => void
}

const EMPTY_CITATIONS: CitationCandidate[] = []

function ReasoningBlock({ reasoning, streaming }: { reasoning?: string | null; streaming?: boolean }) {
  const { t } = useI18n()
  if (!reasoning) return null
  return (
    <details className="mb-2 rounded border border-hairline/70 bg-canvas/50 px-2 py-1 text-[11px] text-ink-muted">
      <summary className="cursor-pointer select-none">{t.companion.viewReasoning}</summary>
      <div className="mt-1"><MarkdownContent content={reasoning} streaming={streaming} /></div>
    </details>
  )
}

interface MessageProps {
  msg: CompanionMessage
  onJumpToCitation: CompanionPanelProps['onJumpToCitation']
}

function AssistantBody({ msg, snapshot, onJumpToCitation }: MessageProps & { snapshot?: CompanionStreamSnapshot }) {
  const { t } = useI18n()
  const active = snapshot?.msgId === msg.id ? snapshot : undefined
  const content = active?.content || msg.content
  return (
    <>
      <ReasoningBlock reasoning={active?.reasoning || msg.reasoning_content} streaming={Boolean(snapshot)} />
      <div className="text-xs">
        {content ? (
          <>
            <MarkdownContent content={content} citations={msg.citations ?? EMPTY_CITATIONS} onJumpToCitation={onJumpToCitation} streaming={Boolean(snapshot)} />
            {msg.streaming && <span className="ml-0.5 inline-block h-3 w-1.5 bg-accent-blue align-middle motion-safe:animate-pulse" aria-hidden="true" />}
          </>
        ) : msg.streaming && <StatusBadge state="working" label={t.companion.generating} role="status" />}
      </div>
    </>
  )
}

function StreamingAssistantBody({ streamStore, ...props }: MessageProps & { streamStore: CompanionStreamStore }) {
  const snapshot = useSyncExternalStore(streamStore.subscribe, streamStore.getSnapshot, streamStore.getSnapshot)
  return <AssistantBody {...props} snapshot={snapshot} />
}

const MessageBubble = memo(function MessageBubble({
  msg,
  streamStore,
  onJumpToCitation,
}: MessageProps & { streamStore?: CompanionStreamStore }) {
  const { t } = useI18n()
  const bubbleCls = msg.role === 'user'
    ? 'ml-6 rounded-lg bg-accent-blue-soft px-2.5 py-2 text-ink'
    : 'rounded-lg border border-hairline bg-surface-elevated px-2.5 py-2 text-ink-secondary'
  return (
    <div className={bubbleCls}>
      {msg.role === 'assistant' ? (
        msg.streaming && streamStore ? (
          <StreamingAssistantBody msg={msg} streamStore={streamStore} onJumpToCitation={onJumpToCitation} />
        ) : (
          <AssistantBody msg={msg} onJumpToCitation={onJumpToCitation} />
        )
      ) : (
        <div className="space-y-1.5">
          {msg.selected_text && (
            <blockquote
              data-testid="companion-message-selection"
              className="line-clamp-4 rounded border-l-2 border-accent-blue/60 bg-canvas/55 px-2 py-1 text-[11px] leading-snug text-ink-secondary whitespace-pre-wrap"
            >
              {msg.selected_text}
            </blockquote>
          )}
          {msg.region_label && (
            <Badge tone="blue" data-testid="companion-message-region" className="max-w-full whitespace-normal wrap-anywhere">
              {t.companion.regionPrefix(msg.region_label)}
            </Badge>
          )}
          <div className="whitespace-pre-wrap leading-relaxed">{msg.content}</div>
        </div>
      )}
      {msg.invalid_refs && msg.invalid_refs.length > 0 && (
        <p className="mt-1.5 text-[11px] text-amber-text">
          <StatusBadge state="warning" iconOnly aria-hidden="true" className="mr-1.5 align-text-bottom" />
          {t.companion.invalidRefs(msg.invalid_refs.join(', '))}
        </p>
      )}
      {msg.model && !msg.streaming && <Badge className="mt-1 max-w-full" title={msg.model}><span className="truncate font-mono">{msg.model}</span></Badge>}
    </div>
  )
})

export function CompanionPanel({
  bookTitle, messages, loading, error, attachedSelection, attachedRegionLabel, streamStore,
  conversations = [], activeConversationId = null, modelConfigured = true, activeModelLabel = null,
  chatRoute = null, providers = [], offlineLock = false, modelSwitching = false,
  onFetchProviderModels, onSwitchChatModel,
  onClearSelection, onSend, onJumpToCitation, onNewConversation, onSelectConversation,
  onDeleteConversation, onOpenSettings, onClose,
}: CompanionPanelProps) {
  const { locale, t } = useI18n()
  const c = t.companion
  const [input, setInput] = useState('')
  const [thinkingMode, setThinkingMode] = useState<'default' | 'enabled' | 'disabled'>('default')
  const [historyOpen, setHistoryOpen] = useState(false)
  const [modelPopoverOpen, setModelPopoverOpen] = useState(false)
  const [fetchedModelsByProvider, setFetchedModelsByProvider] = useState<Record<string, string[]>>({})
  const [fetchingModels, setFetchingModels] = useState(false)
  const [fetchError, setFetchError] = useState<string | null>(null)
  const [modelSavedHint, setModelSavedHint] = useState(false)
  const savedHintTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null)
  const listRef = useRef<HTMLDivElement | null>(null)
  const stickToBottomRef = useRef(true)
  const rafRef = useRef<number | null>(null)

  useEffect(() => () => { if (savedHintTimerRef.current) clearTimeout(savedHintTimerRef.current) }, [])

  const chatProviders = useMemo(
    () => providers.filter((p) => p.capabilities.includes('chat') && (!offlineLock || p.kind === 'local')).sort(compareProviderNames),
    [providers, offlineLock],
  )
  const activeProviderId = chatRoute?.provider_id ?? chatProviders[0]?.id ?? ''
  const [draftProviderId, setDraftProviderId] = useState(activeProviderId)
  useEffect(() => { setDraftProviderId(activeProviderId) }, [activeProviderId])
  const selectedProvider = useMemo(
    () => chatProviders.find((p) => p.id === draftProviderId) ?? providers.find((p) => p.id === draftProviderId) ?? chatProviders[0],
    [chatProviders, providers, draftProviderId],
  )
  const mergedModelOptions = useMemo(() => {
    const pid = selectedProvider?.id ?? ''
    const fetched = fetchedModelsByProvider[pid] ?? []
    const preset = selectedProvider ? filterModelsForCapability(selectedProvider.default_models, 'chat') : []
    return Array.from(new Set([...fetched, ...preset]))
  }, [selectedProvider, fetchedModelsByProvider])
  const currentModelId = selectedProvider?.id === chatRoute?.provider_id ? (chatRoute?.model_id ?? '') : ''

  async function handleRefreshModels(targetPid?: string) {
    const pid = targetPid ?? selectedProvider?.id
    if (!pid || !onFetchProviderModels || fetchingModels) return
    setFetchingModels(true); setFetchError(null)
    try {
      const list = await onFetchProviderModels(pid)
      setFetchedModelsByProvider((prev) => ({ ...prev, [pid]: list }))
      if (list.length === 0) setFetchError(c.fetchModelsEmpty)
    } catch (err: unknown) {
      setFetchError(err instanceof Error && err.message.trim() ? err.message : typeof err === 'string' && err.trim() ? err : c.fetchModelsError)
    } finally {
      setFetchingModels(false)
    }
  }

  async function applyModelSwitch(pid: string, modelId: string) {
    if (!pid || !onSwitchChatModel) return
    setModelSavedHint(false)
    if (savedHintTimerRef.current) clearTimeout(savedHintTimerRef.current)
    const ok = await onSwitchChatModel(pid, modelId)
    if (ok === false) { setDraftProviderId(activeProviderId); return }
    setModelSavedHint(true)
    savedHintTimerRef.current = setTimeout(() => setModelSavedHint(false), 2400)
  }

  const scheduleScroll = () => {
    if (!stickToBottomRef.current) return
    if (rafRef.current !== null) cancelAnimationFrame(rafRef.current)
    rafRef.current = requestAnimationFrame(() => {
      if (listRef.current && stickToBottomRef.current) listRef.current.scrollTop = listRef.current.scrollHeight
      rafRef.current = null
    })
  }

  useEffect(() => {
    scheduleScroll()
    return () => { if (rafRef.current !== null) cancelAnimationFrame(rafRef.current) }
  }, [messages, loading])

  useEffect(() => (streamStore ? streamStore.subscribe(scheduleScroll) : undefined), [streamStore])

  function submit() {
    const q = input.trim()
    if (!q || loading) return
    setInput('')
    stickToBottomRef.current = true
    void onSend(q, thinkingMode)
  }

  return (
    <div className="flex h-full flex-col" data-testid="companion-panel">
      <div className="flex h-10 shrink-0 items-center justify-between gap-1.5 border-b border-hairline px-2.5">
        <div className="flex min-w-0 items-center gap-1.5">
          <Sparkles className="h-3.5 w-3.5 shrink-0 text-accent-blue" aria-hidden="true" />
          <span className="shrink-0 text-xs font-semibold text-ink">{c.title}</span>
          {bookTitle && <Badge tone="neutral" className="max-w-[96px] truncate" title={bookTitle}><span className="truncate">{bookTitle}</span></Badge>}
        </div>

        <div className="flex shrink-0 items-center gap-1">
          {onNewConversation && (
            <Tooltip content={c.newChat} side="bottom">
              <Button type="button" size="icon" variant="ghost" onClick={onNewConversation} aria-label={c.newChat} className="size-7">
                <Plus className="h-3.5 w-3.5" aria-hidden="true" />
              </Button>
            </Tooltip>
          )}
          {onSelectConversation && (
            <Popover open={historyOpen} onOpenChange={setHistoryOpen}>
              <Tooltip content={c.history} side="bottom">
                <PopoverTrigger render={<Button type="button" size="icon" variant="ghost" aria-label={c.history} className="size-7"><History className="h-3.5 w-3.5" aria-hidden="true" /></Button>} />
              </Tooltip>
              <PopoverContent className="w-64 p-2">
                <p className="px-2 pb-1.5 text-[11px] font-semibold text-ink">{c.history}</p>
                {conversations.length === 0 ? (
                  <p className="px-2 py-3 text-[11px] text-ink-muted">{c.emptyHistory}</p>
                ) : (
                  <ul className="folio-scroll max-h-60 space-y-1 overflow-y-auto">
                    {conversations.map((conv) => (
                      <li key={conv.id} className="flex items-center gap-1">
                        <Button type="button" size="sm" variant="ghost" aria-current={conv.id === activeConversationId ? 'true' : undefined} onClick={() => { onSelectConversation(conv.id); setHistoryOpen(false) }} className="min-w-0 flex-1 justify-start aria-[current=true]:bg-accent-blue-soft aria-[current=true]:text-accent-blue">
                          <span className="truncate">{conv.title || c.untitledChat}</span>
                        </Button>
                        {onDeleteConversation && (
                          <Button type="button" size="icon" variant="ghost" aria-label={c.deleteChatAria(conv.title)} onClick={() => onDeleteConversation(conv.id)} className="size-7 shrink-0">
                            <Trash2 className="h-3 w-3" aria-hidden="true" />
                          </Button>
                        )}
                      </li>
                    ))}
                  </ul>
                )}
              </PopoverContent>
            </Popover>
          )}
          <Select
            ariaLabel={c.thinkingAria} size="sm" value={thinkingMode} className="max-w-[92px] shrink-0 px-2 text-[11px]"
            options={[{ value: 'default', label: c.thinkingDefault }, { value: 'enabled', label: c.thinkingEnabled }, { value: 'disabled', label: c.thinkingDisabled }]}
            onValueChange={setThinkingMode}
          />
          {onClose && (
            <Tooltip content={c.closeAria} side="bottom">
              <Button type="button" size="icon" variant="ghost" onClick={onClose} aria-label={c.closeAria} className="size-7">
                <X className="h-3.5 w-3.5" aria-hidden="true" />
              </Button>
            </Tooltip>
          )}
        </div>
      </div>

      {onSwitchChatModel && chatProviders.length > 0 && (
        <div className="flex shrink-0 items-center justify-between gap-1.5 border-b border-hairline bg-surface-elevated/45 px-2.5 py-1 text-[11px] [&>span]:min-w-0">
          <Popover open={modelPopoverOpen} onOpenChange={(next) => { setModelPopoverOpen(next); if (!next) setFetchError(null) }}>
            <Tooltip content={c.switchModelTooltip} side="bottom">
              <PopoverTrigger render={
                <Button
                  type="button" size="sm" variant="ghost" data-testid="companion-model-trigger" disabled={modelSwitching}
                  className="min-w-0 justify-start px-1.5"
                >
                  <span className="truncate font-mono">{activeModelLabel || c.selectChatModel}</span>
                </Button>
              } />
            </Tooltip>
            <PopoverContent align="start" sideOffset={6} data-testid="companion-model-popover" className="w-72 space-y-2.5 p-3">
              <div className="flex items-center justify-between gap-2">
                <span className="text-xs font-semibold text-ink">{c.chatModelTitle}</span>
                {onFetchProviderModels && (
                  <Button type="button" size="sm" variant="secondary" disabled={fetchingModels || !selectedProvider} data-testid="companion-fetch-models-btn" onClick={() => void handleRefreshModels()}>
                    {fetchingModels ? <Loader2 className="h-3 w-3 animate-spin" aria-hidden="true" /> : <RefreshCw className="h-3 w-3" aria-hidden="true" />}
                    <span>{c.fetchModels}</span>
                  </Button>
                )}
              </div>
              <div className="space-y-1.5 text-xs">
                <span className="block text-[11px] text-ink-secondary">{c.providerLabel}</span>
                <Select
                  ariaLabel={c.providerAria} testId="companion-provider-select" size="sm" className="w-full"
                  disabled={modelSwitching} value={selectedProvider?.id ?? ''}
                  options={chatProviders.map((p) => ({ value: p.id, label: `${localizeProviderName(p, locale)} (${p.kind === 'local' ? t.common.local : t.common.cloud})` }))}
                  onValueChange={(nextPid) => {
                    setDraftProviderId(nextPid); setFetchError(null)
                    const nextProv = chatProviders.find((p) => p.id === nextPid)
                    const defaultModel = (fetchedModelsByProvider[nextPid]?.[0]) ?? (nextProv ? filterModelsForCapability(nextProv.default_models, 'chat')[0] : '') ?? ''
                    void applyModelSwitch(nextPid, defaultModel)
                  }}
                />
              </div>
              <div className="space-y-1.5 text-xs">
                <span className="block text-[11px] text-ink-secondary">{c.modelLabel}</span>
                <ModelCombobox
                  ariaLabel={c.modelAria} inputTestId="companion-model-input" triggerTestId="companion-model-select-trigger"
                  size="sm" className="w-full" disabled={modelSwitching || !selectedProvider}
                  value={currentModelId} options={mergedModelOptions} placeholder={c.modelPlaceholder}
                  onValueChange={(nextModel) => {
                    if (selectedProvider) void applyModelSwitch(selectedProvider.id, nextModel.trim())
                  }}
                />
              </div>
              {fetchError && (
                <p role="alert" data-testid="companion-fetch-models-error" className="text-[11px] text-danger wrap-anywhere">
                  <StatusBadge state="error" iconOnly aria-hidden="true" className="mr-1.5 align-text-bottom" />{fetchError}
                </p>
              )}
              <p className="text-[10px] text-ink-muted">{c.routeSyncHint}</p>
            </PopoverContent>
          </Popover>
          <div className="flex shrink-0 items-center gap-1">
            {modelSavedHint && (
              <StatusBadge state="saved" label={c.savedBadge} role="status" data-testid="companion-model-saved-badge" />
            )}
            {onFetchProviderModels && (
              <Tooltip content={c.refreshTooltip} side="bottom">
                <Button
                  type="button" size="icon" variant="ghost" aria-label={c.refreshAria} data-testid="companion-refresh-models-btn"
                  disabled={fetchingModels || !selectedProvider}
                  onClick={() => { setModelPopoverOpen(true); void handleRefreshModels() }}
                  className="size-7"
                >
                  {fetchingModels ? <Loader2 className="h-3 w-3 animate-spin" aria-hidden="true" /> : <RefreshCw className="h-3 w-3" aria-hidden="true" />}
                </Button>
              </Tooltip>
            )}
          </div>
        </div>
      )}

      {!modelConfigured && (
        <div className="mx-2.5 mt-2.5 flex flex-wrap items-center justify-between gap-1.5" data-testid="companion-unconfigured-banner">
          {chatRoute && (!chatRoute.enabled || chatRoute.target === 'disabled') ? <StatusBadge state="disabled" label={c.routeDisabled} />
            : offlineLock && chatRoute?.target === 'cloud' ? <StatusBadge state="blocked" label={c.offlineBlocked} />
            : modelConfigured === null ? <StatusBadge state="unknown" label={c.statusUnknown} />
            : <StatusBadge state="warning" label={c.modelUnready} />}
          {onOpenSettings && <Button size="sm" variant="secondary" onClick={onOpenSettings}><Settings2 className="h-3 w-3" aria-hidden="true" />{c.configureBtn}</Button>}
        </div>
      )}

      <div
        ref={listRef}
        onScroll={(e) => { const el = e.currentTarget; stickToBottomRef.current = el.scrollHeight - el.scrollTop - el.clientHeight < 80 }}
        className="folio-scroll flex-1 space-y-2.5 overflow-y-auto p-2.5 text-xs"
      >
        {messages.length === 0 ? (
          <p className="rounded-md border border-hairline bg-surface-elevated/50 p-2.5 text-ink-secondary">{c.emptyPrompt}</p>
        ) : messages.map((msg) => <MessageBubble key={msg.id} msg={msg} streamStore={streamStore} onJumpToCitation={onJumpToCitation} />)}

        {loading && !messages.some((m) => m.streaming) && (
          <StatusBadge state="working" label={c.retrieving} role="status" />
        )}
        {error && (
          <div role="alert" className="rounded-md border border-danger/35 bg-danger/10 px-3 py-2 text-ink wrap-anywhere">
            <StatusBadge state="error" iconOnly aria-hidden="true" className="mr-1.5 align-text-bottom" />{error}
          </div>
        )}
      </div>

      <div className="shrink-0 space-y-2 border-t border-hairline p-2.5">
        {(attachedSelection || attachedRegionLabel) && (
          <div data-testid="companion-attached-context" className="flex items-start justify-between gap-2 rounded-md border border-accent-blue-border/50 bg-surface-elevated px-2.5 py-1.5 text-[11px] text-ink-secondary">
            <div className="min-w-0 flex-1 space-y-0.5">
              <Badge tone="blue" className="max-w-full whitespace-normal wrap-anywhere">{attachedRegionLabel ? c.attachedRegion(attachedRegionLabel) : c.attachedSelection}</Badge>
              {attachedSelection && <p className="line-clamp-3 whitespace-pre-wrap leading-snug text-ink">{attachedSelection}</p>}
            </div>
            <Button type="button" size="icon" variant="ghost" onClick={onClearSelection} aria-label={c.clearContextAria} className="size-6 shrink-0">
              <X className="h-3 w-3" aria-hidden="true" />
            </Button>
          </div>
        )}
        <div className="flex items-end gap-1.5">
          <Textarea
            rows={2} value={input} onChange={(e) => setInput(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === 'Enter' && !e.shiftKey && !e.nativeEvent.isComposing && e.keyCode !== 229) { e.preventDefault(); submit() }
            }}
            placeholder={c.inputPlaceholder} aria-label={c.inputAria}
            className="min-w-0 flex-1 resize-none"
          />
          <Button size="sm" variant="default" onClick={submit} disabled={loading || !input.trim()} aria-label={c.sendAria}>
            <Send className="h-3.5 w-3.5" aria-hidden="true" />
          </Button>
        </div>
      </div>
    </div>
  )
}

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
  if (!reasoning) return null
  return (
    <details className="mb-2 rounded border border-hairline/70 bg-canvas/50 px-2 py-1 text-[11px] text-ink-muted">
      <summary className="cursor-pointer select-none">查看思考过程</summary>
      <div className="mt-1"><MarkdownContent content={reasoning} streaming={streaming} /></div>
    </details>
  )
}

interface MessageProps {
  msg: CompanionMessage
  onJumpToCitation: CompanionPanelProps['onJumpToCitation']
}

function AssistantBody({ msg, snapshot, onJumpToCitation }: MessageProps & { snapshot?: CompanionStreamSnapshot }) {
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
        ) : msg.streaming && <StatusBadge state="working" label="正在生成…" role="status" />}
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
              框选区域：{msg.region_label}
            </Badge>
          )}
          <div className="whitespace-pre-wrap leading-relaxed">{msg.content}</div>
        </div>
      )}
      {msg.invalid_refs && msg.invalid_refs.length > 0 && (
        <p className="mt-1.5 text-[11px] text-amber-text">
          <StatusBadge state="warning" iconOnly aria-hidden="true" className="mr-1.5 align-text-bottom" />
          已过滤无效引用编号：{msg.invalid_refs.join(', ')}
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
      if (list.length === 0) setFetchError('接口未返回可用模型列表，可手动输入模型 ID。')
    } catch (err: unknown) {
      setFetchError(err instanceof Error && err.message.trim() ? err.message : typeof err === 'string' && err.trim() ? err : '拉取模型列表失败。')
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
          <span className="shrink-0 text-xs font-semibold text-ink">伴读</span>
          {bookTitle && <Badge tone="neutral" className="max-w-[96px] truncate" title={bookTitle}><span className="truncate">{bookTitle}</span></Badge>}
        </div>

        <div className="flex shrink-0 items-center gap-1">
          {onNewConversation && (
            <Tooltip content="新对话" side="bottom">
              <Button type="button" size="icon" variant="ghost" onClick={onNewConversation} aria-label="新对话" className="size-7">
                <Plus className="h-3.5 w-3.5" aria-hidden="true" />
              </Button>
            </Tooltip>
          )}
          {onSelectConversation && (
            <Popover open={historyOpen} onOpenChange={setHistoryOpen}>
              <Tooltip content="历史对话" side="bottom">
                <PopoverTrigger render={<Button type="button" size="icon" variant="ghost" aria-label="历史对话" className="size-7"><History className="h-3.5 w-3.5" aria-hidden="true" /></Button>} />
              </Tooltip>
              <PopoverContent className="w-64 p-2">
                <p className="px-2 pb-1.5 text-[11px] font-semibold text-ink">历史对话</p>
                {conversations.length === 0 ? (
                  <p className="px-2 py-3 text-[11px] text-ink-muted">暂无历史记录。</p>
                ) : (
                  <ul className="folio-scroll max-h-60 space-y-1 overflow-y-auto">
                    {conversations.map((conv) => (
                      <li key={conv.id} className="flex items-center gap-1">
                        <Button type="button" size="sm" variant="ghost" aria-current={conv.id === activeConversationId ? 'true' : undefined} onClick={() => { onSelectConversation(conv.id); setHistoryOpen(false) }} className="min-w-0 flex-1 justify-start aria-[current=true]:bg-accent-blue-soft aria-[current=true]:text-accent-blue">
                          <span className="truncate">{conv.title || '未命名对话'}</span>
                        </Button>
                        {onDeleteConversation && (
                          <Button type="button" size="icon" variant="ghost" aria-label={`删除对话 ${conv.title}`} onClick={() => onDeleteConversation(conv.id)} className="size-7 shrink-0">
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
            ariaLabel="思考" size="sm" value={thinkingMode} className="max-w-[92px] shrink-0 px-2 text-[11px]"
            options={[{ value: 'default', label: '思考：默认' }, { value: 'enabled', label: '思考：开启' }, { value: 'disabled', label: '思考：关闭' }]}
            onValueChange={setThinkingMode}
          />
          {onClose && (
            <Tooltip content="关闭伴读面板" side="bottom">
              <Button type="button" size="icon" variant="ghost" onClick={onClose} aria-label="关闭伴读面板" className="size-7">
                <X className="h-3.5 w-3.5" aria-hidden="true" />
              </Button>
            </Tooltip>
          )}
        </div>
      </div>

      {onSwitchChatModel && chatProviders.length > 0 && (
        <div className="flex shrink-0 items-center justify-between gap-1.5 border-b border-hairline bg-surface-elevated/45 px-2.5 py-1 text-[11px] [&>span]:min-w-0">
          <Popover open={modelPopoverOpen} onOpenChange={(next) => { setModelPopoverOpen(next); if (!next) setFetchError(null) }}>
            <Tooltip content="切换伴读模型" side="bottom">
              <PopoverTrigger render={
                <Button
                  type="button" size="sm" variant="ghost" data-testid="companion-model-trigger" disabled={modelSwitching}
                  className="min-w-0 justify-start px-1.5"
                >
                  <span className="truncate font-mono">{activeModelLabel || '选择对话模型'}</span>
                </Button>
              } />
            </Tooltip>
            <PopoverContent align="start" sideOffset={6} data-testid="companion-model-popover" className="w-72 space-y-2.5 p-3">
              <div className="flex items-center justify-between gap-2">
                <span className="text-xs font-semibold text-ink">伴读对话模型</span>
                {onFetchProviderModels && (
                  <Button type="button" size="sm" variant="secondary" disabled={fetchingModels || !selectedProvider} data-testid="companion-fetch-models-btn" onClick={() => void handleRefreshModels()}>
                    {fetchingModels ? <Loader2 className="h-3 w-3 animate-spin" aria-hidden="true" /> : <RefreshCw className="h-3 w-3" aria-hidden="true" />}
                    <span>拉取模型</span>
                  </Button>
                )}
              </div>
              <div className="space-y-1.5 text-xs">
                <span className="block text-[11px] text-ink-secondary">供应商</span>
                <Select
                  ariaLabel="伴读供应商" testId="companion-provider-select" size="sm" className="w-full"
                  disabled={modelSwitching} value={selectedProvider?.id ?? ''}
                  options={chatProviders.map((p) => ({ value: p.id, label: `${p.name}（${p.kind === 'local' ? '本地' : '云端'}）` }))}
                  onValueChange={(nextPid) => {
                    setDraftProviderId(nextPid); setFetchError(null)
                    const nextProv = chatProviders.find((p) => p.id === nextPid)
                    const defaultModel = (fetchedModelsByProvider[nextPid]?.[0]) ?? (nextProv ? filterModelsForCapability(nextProv.default_models, 'chat')[0] : '') ?? ''
                    void applyModelSwitch(nextPid, defaultModel)
                  }}
                />
              </div>
              <div className="space-y-1.5 text-xs">
                <span className="block text-[11px] text-ink-secondary">模型</span>
                <ModelCombobox
                  ariaLabel="伴读模型" inputTestId="companion-model-input" triggerTestId="companion-model-select-trigger"
                  size="sm" className="w-full" disabled={modelSwitching || !selectedProvider}
                  value={currentModelId} options={mergedModelOptions} placeholder="输入或选择模型 ID"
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
              <p className="text-[10px] text-ink-muted">也会更新设置中的主问答路由。</p>
            </PopoverContent>
          </Popover>
          <div className="flex shrink-0 items-center gap-1">
            {modelSavedHint && (
              <StatusBadge state="saved" label="已生效" role="status" data-testid="companion-model-saved-badge" />
            )}
            {onFetchProviderModels && (
              <Tooltip content="重新拉取当前供应商可用模型" side="bottom">
                <Button
                  type="button" size="icon" variant="ghost" aria-label="重新拉取伴读模型" data-testid="companion-refresh-models-btn"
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
          {chatRoute && (!chatRoute.enabled || chatRoute.target === 'disabled') ? <StatusBadge state="disabled" label="问答路由已关闭" />
            : offlineLock && chatRoute?.target === 'cloud' ? <StatusBadge state="blocked" label="离线锁限制云端问答" />
            : modelConfigured === null ? <StatusBadge state="unknown" label="问答状态未检测" />
            : <StatusBadge state="warning" label="问答模型未就绪" />}
          {onOpenSettings && <Button size="sm" variant="secondary" onClick={onOpenSettings}><Settings2 className="h-3 w-3" aria-hidden="true" />去配置</Button>}
        </div>
      )}

      <div
        ref={listRef}
        onScroll={(e) => { const el = e.currentTarget; stickToBottomRef.current = el.scrollHeight - el.scrollTop - el.clientHeight < 80 }}
        className="folio-scroll flex-1 space-y-2.5 overflow-y-auto p-2.5 text-xs"
      >
        {messages.length === 0 ? (
          <p className="rounded-md border border-hairline bg-surface-elevated/50 p-2.5 text-ink-secondary">就当前文档提问</p>
        ) : messages.map((msg) => <MessageBubble key={msg.id} msg={msg} streamStore={streamStore} onJumpToCitation={onJumpToCitation} />)}

        {loading && !messages.some((m) => m.streaming) && (
          <StatusBadge state="working" label="正在检索原文并生成回答…" role="status" />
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
              <Badge tone="blue" className="max-w-full whitespace-normal wrap-anywhere">{attachedRegionLabel ? `已附框选 · ${attachedRegionLabel}` : '已附选中原文'}</Badge>
              {attachedSelection && <p className="line-clamp-3 whitespace-pre-wrap leading-snug text-ink">{attachedSelection}</p>}
            </div>
            <Button type="button" size="icon" variant="ghost" onClick={onClearSelection} aria-label="移除引用上下文" className="size-6 shrink-0">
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
            placeholder="针对文档内容提问…" aria-label="伴读提问输入"
            className="min-w-0 flex-1 resize-none"
          />
          <Button size="sm" variant="default" onClick={submit} disabled={loading || !input.trim()} aria-label="发送问题">
            <Send className="h-3.5 w-3.5" aria-hidden="true" />
          </Button>
        </div>
      </div>
    </div>
  )
}

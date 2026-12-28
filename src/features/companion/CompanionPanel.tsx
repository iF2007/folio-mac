import { History, Plus, Send, Settings2, Sparkles, Trash2, X } from 'lucide-react'
import { useEffect, useRef, useState } from 'react'
import { MarkdownContent } from '@/components/MarkdownContent'
import { Badge } from '@/components/ui/badge'
import { Button } from '@/components/ui/button'
import { Popover, PopoverContent, PopoverTrigger } from '@/components/ui/popover'
import { Select } from '@/components/ui/select'
import { Tooltip } from '@/components/ui/tooltip'
import type { CitationCandidate, CompanionReply, ConversationRecord } from '@/lib/ipc'
import { cn } from '@/lib/utils'

export interface CompanionMessage {
  id: string
  role: 'user' | 'assistant'
  content: string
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
  conversations?: ConversationRecord[]
  activeConversationId?: string | null
  modelConfigured?: boolean
  activeModelLabel?: string | null
  onClearSelection: () => void
  onSend: (question: string, thinkingMode: 'default' | 'enabled' | 'disabled') => Promise<void> | void
  onJumpToCitation: (citation: CitationCandidate) => void
  onNewConversation?: () => void
  onSelectConversation?: (conversationId: string) => void
  onDeleteConversation?: (conversationId: string) => void
  onOpenSettings?: () => void
  onClose?: () => void
}

export type CompanionSubmitResult = CompanionReply

export function CompanionPanel({
  bookTitle,
  messages,
  loading,
  error,
  attachedSelection,
  attachedRegionLabel,
  conversations = [],
  activeConversationId = null,
  modelConfigured = true,
  activeModelLabel = null,
  onClearSelection,
  onSend,
  onJumpToCitation,
  onNewConversation,
  onSelectConversation,
  onDeleteConversation,
  onOpenSettings,
  onClose,
}: CompanionPanelProps) {
  const [input, setInput] = useState('')
  const [thinkingMode, setThinkingMode] = useState<'default' | 'enabled' | 'disabled'>('default')
  const [historyOpen, setHistoryOpen] = useState(false)
  const listRef = useRef<HTMLDivElement | null>(null)
  const stickToBottomRef = useRef(true)
  const rafRef = useRef<number | null>(null)

  // Smart auto-scroll: follow stream only when reader is already near the bottom.
  useEffect(() => {
    if (!stickToBottomRef.current) return
    if (rafRef.current !== null) cancelAnimationFrame(rafRef.current)
    rafRef.current = requestAnimationFrame(() => {
      if (listRef.current && stickToBottomRef.current) {
        listRef.current.scrollTop = listRef.current.scrollHeight
      }
      rafRef.current = null
    })
    return () => {
      if (rafRef.current !== null) cancelAnimationFrame(rafRef.current)
    }
  }, [messages, loading])

  function submit() {
    const q = input.trim()
    if (!q || loading) return
    setInput('')
    stickToBottomRef.current = true
    void onSend(q, thinkingMode)
  }

  return (
    <div className="flex h-full min-h-0 min-w-0 flex-col" data-testid="companion-panel">
      {/* Header */}
      <div className="flex h-10 shrink-0 min-w-0 items-center justify-between gap-1 border-b border-hairline px-2">
        <div className="flex min-w-0 flex-1 items-center gap-1.5 overflow-hidden">
          <Sparkles className="h-3.5 w-3.5 shrink-0 text-accent-blue" aria-hidden="true" />
          <span className="shrink-0 text-xs font-semibold text-ink">伴读</span>
          {bookTitle && (
            <Tooltip content={bookTitle} side="bottom" className="min-w-0 max-w-[180px] flex-1">
              <Badge tone="neutral" className="min-w-0 max-w-full truncate">
                <span className="truncate">{bookTitle}</span>
              </Badge>
            </Tooltip>
          )}
        </div>

        <div className="flex shrink-0 items-center gap-1">
          {onNewConversation && (
            <Tooltip content="新对话" side="bottom">
              <button
                type="button"
                onClick={onNewConversation}
                aria-label="新对话"
                className="shrink-0 rounded p-1 text-ink-muted hover:bg-surface-elevated hover:text-ink focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-accent-blue cursor-pointer"
              >
                <Plus className="h-3.5 w-3.5" aria-hidden="true" />
              </button>
            </Tooltip>
          )}
          {onSelectConversation && (
            <Popover open={historyOpen} onOpenChange={setHistoryOpen}>
              <Tooltip content="历史对话" side="bottom">
                <PopoverTrigger
                  render={
                    <button
                      type="button"
                      aria-label="历史对话"
                      className={cn(
                        'shrink-0 rounded p-1 transition-colors focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-accent-blue cursor-pointer',
                        historyOpen
                          ? 'bg-selected-bg text-selected-ink'
                          : 'text-ink-muted hover:bg-surface-elevated hover:text-ink',
                      )}
                    >
                      <History className="h-3.5 w-3.5" aria-hidden="true" />
                    </button>
                  }
                />
              </Tooltip>
              <PopoverContent className="w-64 p-2">
                <p className="px-2 pb-1.5 text-[11px] font-semibold text-ink">历史对话</p>
                {conversations.length === 0 ? (
                  <p className="px-2 py-3 text-[11px] text-ink-muted">暂无历史记录。</p>
                ) : (
                  <ul className="folio-scroll max-h-60 space-y-1 overflow-y-auto">
                    {conversations.map((conv) => {
                      const isActiveConv = conv.id === activeConversationId
                      return (
                        <li
                          key={conv.id}
                          data-testid={`companion-history-item-${conv.id}`}
                          className={cn(
                            'flex min-w-0 items-center justify-between gap-1 rounded-md border px-2 py-1.5 text-[11px] transition-colors',
                            isActiveConv
                              ? 'border-selected-border bg-selected-bg font-semibold text-selected-ink'
                              : 'border-transparent text-ink-secondary hover:bg-surface hover:text-ink',
                          )}
                        >
                          <button
                            type="button"
                            onClick={() => {
                              onSelectConversation(conv.id)
                              setHistoryOpen(false)
                            }}
                            className="min-w-0 flex-1 truncate text-left cursor-pointer"
                          >
                            {conv.title || '未命名对话'}
                          </button>
                          {onDeleteConversation && (
                            <Tooltip content="删除对话" side="left">
                              <button
                                type="button"
                                aria-label={`删除对话 ${conv.title}`}
                                onClick={() => onDeleteConversation(conv.id)}
                                className="shrink-0 p-0.5 text-ink-muted hover:text-ink cursor-pointer"
                              >
                                <Trash2 className="h-3 w-3" aria-hidden="true" />
                              </button>
                            </Tooltip>
                          )}
                        </li>
                      )
                    })}
                  </ul>
                )}
              </PopoverContent>
            </Popover>
          )}
          <Select
            ariaLabel="思考深度"
            size="sm"
            value={thinkingMode}
            className="h-6 w-[76px] shrink-0 px-1.5 text-[10px]"
            options={[
              { value: 'default', label: '思考：中' },
              { value: 'enabled', label: '思考：高' },
              { value: 'disabled', label: '思考：关' },
            ]}
            onValueChange={setThinkingMode}
          />
          {onClose && (
            <Tooltip content="关闭伴读面板" side="bottom">
              <button
                type="button"
                onClick={onClose}
                aria-label="关闭伴读面板"
                className="shrink-0 rounded p-1 text-ink-muted hover:bg-surface-elevated hover:text-ink focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-accent-blue cursor-pointer"
              >
                <X className="h-3.5 w-3.5" aria-hidden="true" />
              </button>
            </Tooltip>
          )}
        </div>
      </div>

      {/* Unconfigured Model Prompt */}
      {!modelConfigured && (
        <div
          className="mx-2.5 mt-2.5 flex min-w-0 flex-wrap items-center justify-between gap-2 rounded-md border border-amber-highlight/35 bg-amber-soft px-2.5 py-2 text-[11px] text-ink"
          data-testid="companion-unconfigured-banner"
        >
          <span className="min-w-0 break-words">尚未配置对话模型或密钥。</span>
          {onOpenSettings && (
            <Button size="sm" variant="secondary" className="shrink-0" onClick={onOpenSettings}>
              <Settings2 className="h-3 w-3" aria-hidden="true" />
              去配置
            </Button>
          )}
        </div>
      )}

      {/* Message List */}
      <div
        ref={listRef}
        onScroll={(e) => {
          const el = e.currentTarget
          stickToBottomRef.current = el.scrollHeight - el.scrollTop - el.clientHeight < 80
        }}
        className="folio-scroll min-h-0 min-w-0 flex-1 space-y-3 overflow-y-auto overflow-x-hidden p-3 text-xs"
      >
        {messages.length === 0 ? (
          <div className="min-w-0 space-y-2 rounded-md border border-hairline bg-surface-elevated/50 p-3 text-ink-secondary break-words [overflow-wrap:anywhere]">
            <p>围绕当前文档提问，回复中的 [n] 引用编号经硬校验后可点击跳转至原文坐标。</p>
            <p className="text-[11px] text-ink-muted">
              选中段落可触发「问伴读」；点击工具栏「⋯ → 框选截图」或按住 Option 拖曳可框选图表提问。
            </p>
            {activeModelLabel && (
              <p className="truncate font-mono text-[10px] text-ink-muted">当前路由：{activeModelLabel}</p>
            )}
          </div>
        ) : (
          messages.map((msg) => (
            <div
              key={msg.id}
              className={
                msg.role === 'user'
                  ? 'ml-4 min-w-0 max-w-full rounded-lg bg-accent-blue-soft px-3 py-2 text-ink break-words [overflow-wrap:anywhere]'
                  : 'min-w-0 max-w-full overflow-hidden rounded-lg border border-hairline bg-surface-elevated px-3 py-2 text-ink-secondary'
              }
            >
              {msg.reasoning_content && (
                <details className="mb-2 min-w-0 overflow-hidden rounded border border-hairline/70 bg-canvas/50 px-2 py-1 text-[11px] text-ink-muted">
                  <summary className="cursor-pointer select-none">查看思考过程</summary>
                  <div className="mt-1 min-w-0 overflow-x-auto">
                    <MarkdownContent content={msg.reasoning_content} />
                  </div>
                </details>
              )}

              {msg.role === 'assistant' ? (
                <div className="min-w-0 max-w-full overflow-x-auto text-xs break-words [overflow-wrap:anywhere] [&_.katex-display]:overflow-x-auto [&_.katex-display]:overflow-y-hidden [&_.folio-prose_table]:block [&_.folio-prose_table]:max-w-full [&_.folio-prose_table]:overflow-x-auto [&_.folio-prose_pre]:max-w-full [&_.folio-prose_pre]:overflow-x-auto">
                  {msg.content ? (
                    <MarkdownContent
                      content={msg.content}
                      citations={msg.citations ?? []}
                      onJumpToCitation={onJumpToCitation}
                    />
                  ) : msg.streaming ? (
                    <span className="text-ink-muted">正在生成…</span>
                  ) : null}
                  {msg.streaming && (
                    <span
                      className="ml-0.5 inline-block h-3 w-1.5 animate-pulse bg-accent-blue align-middle"
                      aria-hidden="true"
                    />
                  )}
                </div>
              ) : (
                <div className="whitespace-pre-wrap break-words leading-relaxed [overflow-wrap:anywhere]">
                  {msg.content}
                </div>
              )}

              {msg.invalid_refs && msg.invalid_refs.length > 0 && (
                <p className="mt-1.5 break-words text-[10px] text-amber-text">
                  已过滤无效引用编号：{msg.invalid_refs.join(', ')}
                </p>
              )}
              {msg.model && !msg.streaming && (
                <p className="mt-1 truncate font-mono text-[10px] text-ink-muted">{msg.model}</p>
              )}
            </div>
          ))
        )}

        {loading && !messages.some((m) => m.streaming) && (
          <div className="min-w-0 break-words rounded-lg border border-hairline bg-surface-elevated px-3 py-2 text-ink-muted">
            正在检索原文并生成回答…
          </div>
        )}
        {error && (
          <div
            role="alert"
            className="min-w-0 break-words rounded-md border border-amber-highlight/40 bg-amber-soft px-3 py-2 text-ink [overflow-wrap:anywhere]"
          >
            {error}
          </div>
        )}
      </div>

      {/* Composer */}
      <div className="shrink-0 min-w-0 space-y-2 border-t border-hairline p-2.5">
        {(attachedSelection || attachedRegionLabel) && (
          <div className="flex min-w-0 items-center justify-between gap-2 rounded bg-surface-elevated px-2 py-1 text-[11px] text-ink-secondary">
            <span className="min-w-0 flex-1 truncate">
              {attachedRegionLabel ? `已附框选：${attachedRegionLabel}` : `已附选区：${attachedSelection}`}
            </span>
            <Tooltip content="移除引用上下文" side="top">
              <button
                type="button"
                onClick={onClearSelection}
                aria-label="移除引用上下文"
                className="shrink-0 text-ink-muted hover:text-ink cursor-pointer"
              >
                <X className="h-3 w-3" aria-hidden="true" />
              </button>
            </Tooltip>
          </div>
        )}
        <div className="flex min-w-0 items-end gap-1.5">
          <textarea
            rows={2}
            value={input}
            onChange={(e) => setInput(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === 'Enter' && !e.shiftKey) {
                e.preventDefault()
                if (e.nativeEvent.isComposing || e.keyCode === 229) return
                submit()
              }
            }}
            placeholder="针对文档内容提问…"
            aria-label="伴读提问输入"
            className="min-w-0 flex-1 resize-none rounded-md border border-hairline bg-canvas px-2.5 py-1.5 text-xs text-ink placeholder:text-ink-muted focus:border-accent-blue focus:outline-none"
          />
          <Tooltip content="发送问题（Enter）" side="top">
            <Button
              size="sm"
              variant="default"
              className="shrink-0"
              onClick={submit}
              disabled={loading || !input.trim()}
              aria-label="发送问题"
            >
              <Send className="h-3.5 w-3.5" aria-hidden="true" />
            </Button>
          </Tooltip>
        </div>
      </div>
    </div>
  )
}

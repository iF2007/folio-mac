import { Send, Sparkles, X } from 'lucide-react'
import { useEffect, useRef, useState } from 'react'
import { Badge } from '@/components/ui/badge'
import { Button } from '@/components/ui/button'
import type { CitationCandidate, CompanionReply } from '@/lib/ipc'
import { extractAndValidateCitations } from '@/lib/markdown'

export interface CompanionMessage {
  id: string
  role: 'user' | 'assistant'
  content: string
  reasoning_content?: string | null
  citations?: CitationCandidate[]
  invalid_refs?: number[]
  model?: string
}

interface CompanionPanelProps {
  bookTitle: string | null
  messages: CompanionMessage[]
  loading: boolean
  error: string | null
  attachedSelection: string | null
  attachedRegionLabel: string | null
  onClearSelection: () => void
  onSend: (question: string, thinkingMode: 'default' | 'enabled' | 'disabled') => Promise<void> | void
  onJumpToCitation: (citation: CitationCandidate) => void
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
  onClearSelection,
  onSend,
  onJumpToCitation,
  onClose,
}: CompanionPanelProps) {
  const [input, setInput] = useState('')
  const [thinkingMode, setThinkingMode] = useState<'default' | 'enabled' | 'disabled'>('default')
  const listRef = useRef<HTMLDivElement | null>(null)
  const rafRef = useRef<number | null>(null)

  // rAF-batched scroll-to-bottom during streaming updates
  useEffect(() => {
    if (rafRef.current !== null) cancelAnimationFrame(rafRef.current)
    rafRef.current = requestAnimationFrame(() => {
      if (listRef.current) {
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
    void onSend(q, thinkingMode)
  }

  return (
    <div className="flex h-full flex-col" data-testid="companion-panel">
      <div className="flex h-10 shrink-0 items-center justify-between border-b border-hairline px-3">
        <div className="flex items-center gap-1.5 min-w-0">
          <Sparkles className="h-3.5 w-3.5 text-accent-blue shrink-0" aria-hidden="true" />
          <span className="truncate text-xs font-semibold text-ink">伴读问答</span>
          {bookTitle && <Badge tone="neutral">当前书</Badge>}
        </div>
        <div className="flex items-center gap-1.5">
          <select
            aria-label="思考深度"
            value={thinkingMode}
            onChange={(e) => setThinkingMode(e.target.value as 'default' | 'enabled' | 'disabled')}
            className="h-6 rounded border border-hairline bg-surface-elevated px-1 text-[10px] text-ink-secondary"
          >
            <option value="default">思考：中</option>
            <option value="enabled">思考：高</option>
            <option value="disabled">思考：关</option>
          </select>
          {onClose && (
            <button
              type="button"
              onClick={onClose}
              aria-label="关闭伴读面板"
              className="rounded p-0.5 text-ink-muted hover:text-ink cursor-pointer"
            >
              <X className="h-3.5 w-3.5" aria-hidden="true" />
            </button>
          )}
        </div>
      </div>

      <div ref={listRef} className="folio-scroll flex-1 space-y-3 overflow-y-auto p-3 text-xs">
        {messages.length === 0 ? (
          <div className="space-y-2 rounded-md border border-hairline bg-surface-elevated/50 p-3 text-ink-secondary">
            <p>围绕当前文档提问，回复中的 [n] 引用编号经 Rust 硬校验后可点击跳转至原文坐标。</p>
            <p className="text-[11px] text-ink-muted">
              选中段落可触发「问伴读」；按住 Option 在原版页拖曳可框选图表提问。
            </p>
          </div>
        ) : (
          messages.map((msg) => {
            const allowed = new Set((msg.citations ?? []).map((c) => c.ref_id))
            const byRef = new Map((msg.citations ?? []).map((c) => [c.ref_id, c]))
            const parts =
              msg.role === 'assistant'
                ? extractAndValidateCitations(msg.content, allowed)
                : [{ type: 'text' as const, value: msg.content }]

            return (
              <div
                key={msg.id}
                className={
                  msg.role === 'user'
                    ? 'ml-6 rounded-lg bg-accent-blue-soft px-3 py-2 text-ink'
                    : 'rounded-lg border border-hairline bg-surface-elevated px-3 py-2 text-ink-secondary'
                }
              >
                {msg.reasoning_content && (
                  <details className="mb-2 rounded border border-hairline/70 bg-canvas/50 px-2 py-1 text-[11px] text-ink-muted">
                    <summary className="cursor-pointer select-none">查看思考过程</summary>
                    <p className="mt-1 whitespace-pre-wrap">{msg.reasoning_content}</p>
                  </details>
                )}

                <div className="whitespace-pre-wrap leading-relaxed">
                  {parts.map((part, idx) => {
                    if (part.type === 'text') {
                      return <span key={idx}>{part.value}</span>
                    }
                    const cite = byRef.get(part.refId)
                    return (
                      <button
                        key={idx}
                        type="button"
                        data-testid={`citation-chip-${part.refId}`}
                        onClick={() => cite && onJumpToCitation(cite)}
                        className="mx-0.5 inline-flex items-center rounded bg-amber-soft px-1 py-0.5 align-baseline text-[10px] font-semibold text-amber-highlight hover:bg-amber-highlight/25 tabular-nums cursor-pointer"
                      >
                        [{part.refId}]
                      </button>
                    )
                  })}
                </div>

                {msg.invalid_refs && msg.invalid_refs.length > 0 && (
                  <p className="mt-1.5 text-[10px] text-amber-highlight">
                    已过滤无效引用编号：{msg.invalid_refs.join(', ')}
                  </p>
                )}
              </div>
            )
          })
        )}

        {loading && (
          <div className="rounded-lg border border-hairline bg-surface-elevated px-3 py-2 text-ink-muted">
            正在检索原文并生成回答…
          </div>
        )}
        {error && (
          <div
            role="alert"
            className="rounded-md border border-amber-highlight/40 bg-amber-soft px-3 py-2 text-ink"
          >
            {error}
          </div>
        )}
      </div>

      <div className="shrink-0 border-t border-hairline p-2.5 space-y-2">
        {(attachedSelection || attachedRegionLabel) && (
          <div className="flex items-center justify-between gap-2 rounded bg-surface-elevated px-2 py-1 text-[11px] text-ink-secondary">
            <span className="truncate">
              {attachedRegionLabel ? `已附框选：${attachedRegionLabel}` : `已附选区：${attachedSelection}`}
            </span>
            <button
              type="button"
              onClick={onClearSelection}
              aria-label="移除引用上下文"
              className="text-ink-muted hover:text-ink cursor-pointer"
            >
              <X className="h-3 w-3" aria-hidden="true" />
            </button>
          </div>
        )}
        <div className="flex items-end gap-1.5">
          <textarea
            rows={2}
            value={input}
            onChange={(e) => setInput(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === 'Enter' && !e.shiftKey) {
                e.preventDefault()
                submit()
              }
            }}
            placeholder="针对文档内容提问…"
            aria-label="伴读提问输入"
            className="flex-1 resize-none rounded-md border border-hairline bg-canvas px-2.5 py-1.5 text-xs text-ink placeholder:text-ink-muted focus:border-accent-blue focus:outline-none"
          />
          <Button size="sm" onClick={submit} disabled={loading || !input.trim()} aria-label="发送问题">
            <Send className="h-3.5 w-3.5" aria-hidden="true" />
          </Button>
        </div>
      </div>
    </div>
  )
}

import { useMemo } from 'react'
import ReactMarkdown from 'react-markdown'
import rehypeKatex from 'rehype-katex'
import remarkGfm from 'remark-gfm'
import remarkMath from 'remark-math'
import type { CitationCandidate } from '@/lib/ipc'
import { prepareMarkdownWithCitations } from '@/lib/markdown'
import { cn } from '@/lib/utils'

const SAFE_HREF_RE = /^(?:https?:\/\/|mailto:|#)/i
const CITE_HREF_RE = /^#folio-cite-(\d+)$/

export interface MarkdownContentProps {
  content: string
  citations?: ReadonlyArray<CitationCandidate>
  onJumpToCitation?: (citation: CitationCandidate) => void
  className?: string
  stripInvalidCitations?: boolean
}

export function MarkdownContent({
  content,
  citations,
  onJumpToCitation,
  className,
  stripInvalidCitations = true,
}: MarkdownContentProps) {
  const { prepared, byRef } = useMemo(() => {
    const map = new Map<number, CitationCandidate>()
    const allowed = new Set<number>()
    if (citations) {
      for (const c of citations) {
        allowed.add(c.ref_id)
        map.set(c.ref_id, c)
      }
    }
    const text =
      citations !== undefined
        ? prepareMarkdownWithCitations(content, allowed, stripInvalidCitations)
        : content
    return { prepared: text, byRef: map }
  }, [content, citations, stripInvalidCitations])

  return (
    <div className={cn('folio-prose', className)}>
      <ReactMarkdown
        remarkPlugins={[remarkGfm, remarkMath]}
        rehypePlugins={[[rehypeKatex, { strict: 'ignore', throwOnError: false, trust: false }]]}
        urlTransform={(url) => (SAFE_HREF_RE.test(url) ? url : '')}
        components={{
          a: ({ href, children, ...props }) => {
            const match = href ? CITE_HREF_RE.exec(href) : null
            if (match) {
              const refId = Number.parseInt(match[1], 10)
              const cite = byRef.get(refId)
              return (
                <button
                  type="button"
                  data-testid={`citation-chip-${refId}`}
                  onClick={() => cite && onJumpToCitation?.(cite)}
                  className="mx-0.5 inline-flex items-center rounded bg-amber-soft px-1 py-0.5 align-baseline text-[10px] font-semibold text-amber-text hover:bg-amber-highlight/25 tabular-nums cursor-pointer"
                >
                  [{refId}]
                </button>
              )
            }
            if (!href) return <span>{children}</span>
            return (
              <a href={href} target="_blank" rel="noreferrer noopener" {...props}>
                {children}
              </a>
            )
          },
        }}
      >
        {prepared}
      </ReactMarkdown>
    </div>
  )
}

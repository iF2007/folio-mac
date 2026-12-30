import { memo, useMemo, useRef } from 'react'
import ReactMarkdown, { type Components } from 'react-markdown'
import rehypeKatex from 'rehype-katex'
import remarkGfm from 'remark-gfm'
import remarkMath from 'remark-math'
import { Button } from '@/components/ui/button'
import type { CitationCandidate } from '@/lib/ipc'
import { prepareMarkdownWithCitations } from '@/lib/markdown'
import { cn } from '@/lib/utils'

const SAFE_HREF_RE = /^(?:https?:\/\/|mailto:|#)/i
const CITE_HREF_RE = /^#folio-cite-(\d+)$/
const REMARK_PLUGINS = [remarkGfm, remarkMath]
const REHYPE_PLUGINS: [typeof rehypeKatex, Record<string, unknown>][] = [
  [rehypeKatex, { strict: 'ignore', throwOnError: false, trust: false }],
]
const urlTransform = (url: string) => (SAFE_HREF_RE.test(url) ? url : '')

/** Split markdown into top-level blocks separated by blank lines outside fenced code and `$$` display math. */
function splitMarkdownBlocks(markdown: string): string[] {
  if (!markdown) return []
  const lines = markdown.split('\n')
  const blocks: string[] = []
  let current: string[] = []
  let fence: { char: string; len: number } | null = null
  let inDisplayMath = false

  const flush = () => {
    if (current.length > 0) {
      blocks.push(current.join('\n'))
      current = []
    }
  }

  for (const line of lines) {
    const fenceMatch = /^\s*(`{3,}|~{3,})/.exec(line)
    if (!inDisplayMath && fenceMatch) {
      const marker = fenceMatch[1]
      if (!fence) fence = { char: marker[0], len: marker.length }
      else if (marker[0] === fence.char && marker.length >= fence.len && /^\s*(?:`{3,}|~{3,})\s*$/.test(line)) {
        fence = null
      }
      current.push(line)
      continue
    }
    if (!fence) {
      const mathDelims = line.match(/\$\$/g)
      if (mathDelims && mathDelims.length % 2 === 1) inDisplayMath = !inDisplayMath
      if (!inDisplayMath && line.trim() === '') {
        flush()
        continue
      }
    }
    current.push(line)
  }
  flush()
  return blocks
}

const MemoMarkdownBlock = memo(function MemoMarkdownBlock({
  source,
  components,
  citations,
  stripInvalidCitations,
}: {
  source: string
  components: Components
  citations?: ReadonlySet<number>
  stripInvalidCitations: boolean
}) {
  return (
    <ReactMarkdown
      remarkPlugins={REMARK_PLUGINS}
      rehypePlugins={REHYPE_PLUGINS}
      urlTransform={urlTransform}
      components={components}
    >
      {citations ? prepareMarkdownWithCitations(source, citations, stripInvalidCitations) : source}
    </ReactMarkdown>
  )
})

export interface MarkdownContentProps {
  content: string
  citations?: ReadonlyArray<CitationCandidate>
  onJumpToCitation?: (citation: CitationCandidate) => void
  className?: string
  stripInvalidCitations?: boolean
  streaming?: boolean
}

export function MarkdownContent({
  content,
  citations,
  onJumpToCitation,
  className,
  stripInvalidCitations = true,
  streaming = false,
}: MarkdownContentProps) {
  const onJumpRef = useRef(onJumpToCitation)
  onJumpRef.current = onJumpToCitation

  const { allowed, byRef } = useMemo(() => {
    const map = new Map<number, CitationCandidate>()
    const ids = new Set<number>()
    if (citations) {
      for (const c of citations) {
        ids.add(c.ref_id)
        map.set(c.ref_id, c)
      }
    }
    return { allowed: ids, byRef: map }
  }, [citations])
  const byRefRef = useRef(byRef)
  byRefRef.current = byRef

  const components = useMemo<Components>(
    () => ({
      a: ({ href, children, ...props }) => {
        const match = href ? CITE_HREF_RE.exec(href) : null
        if (match) {
          const refId = Number.parseInt(match[1], 10)
          return (
            <Button
              type="button" size="sm" variant="ghost"
              title="定位到引用原文"
              data-testid={`citation-chip-${refId}`}
              onClick={() => {
                const cite = byRefRef.current.get(refId)
                if (cite) onJumpRef.current?.(cite)
              }}
              className="mx-0.5 h-auto bg-amber-soft px-1 py-0.5 align-baseline text-[10px] font-semibold text-amber-text tabular-nums hover:bg-amber-highlight/25 hover:text-amber-text"
            >
              [{refId}]
            </Button>
          )
        }
        if (!href) return <span>{children}</span>
        return (
          <a href={href} target="_blank" rel="noreferrer noopener" {...props}>
            {children}
          </a>
        )
      },
    }),
    [],
  )

  const rawBlocks = useMemo(() => streaming ? splitMarkdownBlocks(content) : [content], [content, streaming])

  return (
    <div className={cn('folio-prose', className)}>
      {rawBlocks.map((block, idx) => <MemoMarkdownBlock key={idx} source={block} components={components}
        citations={citations ? allowed : undefined} stripInvalidCitations={stripInvalidCitations} />)}
    </div>
  )
}

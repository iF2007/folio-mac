import DOMPurify from 'dompurify'
import katex from 'katex'
import 'katex/dist/katex.min.css'

const SAFE_URL_RE = /^(?:(?:https?|folio):\/\/|mailto:|#|[^a-z]|[a-z0-9+.\-]+(?:[^a-z0-9+.\-:]|$))/i
const HTML_CACHE_LIMIT = 128
const MATH_CACHE_LIMIT = 512

const sanitizedHtmlCache = new Map<string, string>()
const mainThreadMathCache = new Map<string, RenderedMath>()

function lruGet<T>(cache: Map<string, T>, key: string): T | undefined {
  const hit = cache.get(key)
  if (hit !== undefined) {
    cache.delete(key)
    cache.set(key, hit)
  }
  return hit
}

function lruSet<T>(cache: Map<string, T>, limit: number, key: string, value: T): T {
  if (cache.size >= limit) {
    const oldest = cache.keys().next().value
    if (oldest !== undefined) cache.delete(oldest)
  }
  cache.set(key, value)
  return value
}

/** Single global HTML sanitization gateway with a bounded LRU cache (128 entries). */
export function sanitizeHtml(dirtyHtml: string): string {
  const hit = lruGet(sanitizedHtmlCache, dirtyHtml)
  if (hit !== undefined) return hit
  const clean = DOMPurify.sanitize(dirtyHtml, {
    USE_PROFILES: { html: true, mathMl: true, svg: true },
    FORBID_TAGS: ['script', 'iframe', 'object', 'embed', 'form', 'input', 'textarea', 'select'],
    FORBID_ATTR: ['onerror', 'onload', 'onclick', 'onmouseover', 'onfocus', 'formaction'],
    ALLOWED_URI_REGEXP: SAFE_URL_RE,
  })
  return lruSet(sanitizedHtmlCache, HTML_CACHE_LIMIT, dirtyHtml, clean)
}

export interface RenderedMath {
  html: string
  ok: boolean
  error?: string
}

/** Render LaTeX synchronously with a bounded LRU cache (512 entries). */
export function renderLatexCached(latex: string, displayMode: boolean): RenderedMath {
  const key = `${displayMode ? 'D' : 'I'}:${latex}`
  const hit = lruGet(mainThreadMathCache, key)
  if (hit) return hit
  let result: RenderedMath
  try {
    const html = katex.renderToString(latex, { displayMode, throwOnError: true, strict: 'ignore', trust: false })
    result = { html: sanitizeHtml(html), ok: true }
  } catch (err: unknown) {
    result = { html: '', ok: false, error: err instanceof Error ? err.message : '公式语法无法解析。' }
  }
  return lruSet(mainThreadMathCache, MATH_CACHE_LIMIT, key, result)
}

/** Split text into plain and inline/display LaTeX segments while ignoring currency spans like `$5-$10`. */
export function tokenizeInlineMath(
  text: string,
): Array<{ type: 'text'; value: string } | { type: 'math'; latex: string; display: boolean }> {
  const out: Array<{ type: 'text'; value: string } | { type: 'math'; latex: string; display: boolean }> = []
  let i = 0
  let plainStart = 0
  const flushPlain = (end: number) => {
    if (end > plainStart) out.push({ type: 'text', value: text.slice(plainStart, end) })
  }
  while (i < text.length) {
    if (text[i] === '\\' && text[i + 1] === '$') { i += 2; continue }
    if (text[i] === '$') {
      const isDisplay = text[i + 1] === '$'
      const delim = isDisplay ? '$$' : '$'
      const closeIdx = text.indexOf(delim, i + delim.length)
      if (closeIdx > i + delim.length) {
        const inner = text.slice(i + delim.length, closeIdx)
        const trimmed = inner.trim()
        const looksCurrency =
          !isDisplay &&
          (inner.startsWith(' ') ||
            inner.endsWith(' ') ||
            /^\d+(?:[.,]\d+)?\s*[-–—~]\s*$/.test(inner) ||
            /^\d+(?:[.,]\d+)?$/.test(trimmed))
        if (!looksCurrency && trimmed.length > 0 && (isDisplay || !inner.includes('\n'))) {
          flushPlain(i)
          out.push({ type: 'math', latex: trimmed, display: isDisplay })
          i = closeIdx + delim.length
          plainStart = i
          continue
        }
      }
    }
    i += 1
  }
  flushPlain(text.length)
  return out
}

const isCodeIndexPrefix = (prefix: string): boolean =>
  Boolean(prefix && (/^[a-z_]/.test(prefix) || /[_0-9]/.test(prefix)))

/** Transform validated `[n]` citations outside code/math spans into `#folio-cite-<n>` anchors. */
export function prepareMarkdownWithCitations(
  markdown: string,
  allowedIds: ReadonlySet<number>,
  stripInvalidCitations = true,
): string {
  return markdown
    .split(/(```[\s\S]*?```|`[^`\n]+`|\$\$[\s\S]*?\$\$|\$[^$\n]+\$)/g)
    .map((seg, idx) =>
      idx % 2 === 1
        ? seg
        : seg.replace(/([A-Za-z0-9_]+)?\[(\d+)\]/g, (full, prefix: string | undefined, num: string) => {
            if (prefix && isCodeIndexPrefix(prefix)) return full
            const id = Number.parseInt(num, 10)
            if (allowedIds.has(id)) return `${prefix ?? ''}[${num}](#folio-cite-${id})`
            return stripInvalidCitations ? (prefix ?? '') : full
          }),
    )
    .join('')
}

/** Estimate initial reflow block height in pixels from normalized `bbox` to minimize CLS. */
export function estimateBlockHeightPx(
  bbox: { y0: number; y1: number },
  blockType: string,
  pageRefHeightPx = 1120,
): number {
  const raw = Math.max(0.02, Math.min(1, bbox.y1 - bbox.y0)) * pageRefHeightPx
  if (blockType === 'equation' || blockType === 'table') return Math.max(64, Math.round(raw * 1.15))
  if (blockType === 'doc_title' || blockType === 'paragraph_title') return Math.max(36, Math.round(raw))
  return Math.max(44, Math.round(raw))
}

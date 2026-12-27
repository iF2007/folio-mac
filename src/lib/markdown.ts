import DOMPurify from 'dompurify'
import katex from 'katex'
import 'katex/dist/katex.min.css'

const SAFE_URL_RE = /^(?:(?:https?|folio):\/\/|mailto:|#|[^a-z]|[a-z0-9+.\-]+(?:[^a-z0-9+.\-:]|$))/i

/**
 * Single global HTML sanitization gateway.
 * All reflow HTML tables, OCR snippets, dictionary entries, and rendered math pass through here.
 */
export function sanitizeHtml(dirtyHtml: string): string {
  return DOMPurify.sanitize(dirtyHtml, {
    USE_PROFILES: { html: true, mathMl: true, svg: true },
    FORBID_TAGS: ['script', 'iframe', 'object', 'embed', 'form', 'input', 'textarea', 'select'],
    FORBID_ATTR: ['onerror', 'onload', 'onclick', 'onmouseover', 'onfocus', 'formaction'],
    ALLOWED_URI_REGEXP: SAFE_URL_RE,
  })
}

export interface RenderedMath {
  html: string
  ok: boolean
  error?: string
}

const MATH_CACHE_LIMIT = 512
const mainThreadMathCache = new Map<string, RenderedMath>()

function cacheMathResult(key: string, result: RenderedMath): RenderedMath {
  if (mainThreadMathCache.size >= MATH_CACHE_LIMIT) {
    const oldest = mainThreadMathCache.keys().next().value
    if (oldest !== undefined) mainThreadMathCache.delete(oldest)
  }
  mainThreadMathCache.set(key, result)
  return result
}

/** Render LaTeX synchronously with a bounded LRU cache. */
export function renderLatexCached(latex: string, displayMode: boolean): RenderedMath {
  const key = `${displayMode ? 'D' : 'I'}:${latex}`
  const hit = mainThreadMathCache.get(key)
  if (hit) {
    mainThreadMathCache.delete(key)
    mainThreadMathCache.set(key, hit)
    return hit
  }

  let result: RenderedMath
  try {
    const html = katex.renderToString(latex, {
      displayMode,
      throwOnError: true,
      strict: 'ignore',
      trust: false,
    })
    result = { html: sanitizeHtml(html), ok: true }
  } catch (err: unknown) {
    result = {
      html: '',
      ok: false,
      error: err instanceof Error ? err.message : '公式语法无法解析。',
    }
  }

  return cacheMathResult(key, result)
}

/**
 * Split text into plain segments and inline/display LaTeX math segments (`$$...$$`, `$...$`),
 * ignoring currency spans such as `$5-$10`.
 */
export function tokenizeInlineMath(
  text: string,
): Array<{ type: 'text'; value: string } | { type: 'math'; latex: string; display: boolean }> {
  const out: Array<{ type: 'text'; value: string } | { type: 'math'; latex: string; display: boolean }> = []
  let i = 0
  let plainStart = 0

  const flushPlain = (end: number) => {
    if (end > plainStart) {
      out.push({ type: 'text', value: text.slice(plainStart, end) })
    }
  }

  while (i < text.length) {
    if (text[i] === '\\' && i + 1 < text.length && text[i + 1] === '$') {
      i += 2
      continue
    }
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

/**
 * Validate `[n]` citation markers in companion replies against the turn's allowed citation IDs.
 * Preserves code/index brackets like `arr[0]` and removes invalid standalone/prose citations.
 */
export function extractAndValidateCitations(
  text: string,
  allowedIds: ReadonlySet<number>,
): Array<{ type: 'text'; value: string } | { type: 'citation'; refId: number }> {
  const parts: Array<{ type: 'text'; value: string } | { type: 'citation'; refId: number }> = []
  const re = /\[(\d+)\]/g
  let lastIndex = 0
  let match: RegExpExecArray | null
  while ((match = re.exec(text)) !== null) {
    if (match.index > lastIndex) {
      parts.push({ type: 'text', value: text.slice(lastIndex, match.index) })
    }
    const id = Number.parseInt(match[1], 10)
    if (allowedIds.has(id)) {
      parts.push({ type: 'citation', refId: id })
    }
    lastIndex = re.lastIndex
  }
  if (lastIndex < text.length) {
    parts.push({ type: 'text', value: text.slice(lastIndex) })
  }
  return parts
}

function isCodeIndexPrefix(prefix: string): boolean {
  if (!prefix) return false
  // Mirrors Rust `rag.rs::is_code_index_prefix`: preserve lowercase/underscore-led identifiers
  // (`arr[0]`, `myArr[1]`, `_buf[0]`) and identifiers containing digits or underscores
  // (`v2[0]`, `V2[0]`, `foo_bar[2]`, `Foo_Bar[2]`), while treating standalone or TitleCase
  // prose prefixes (`Theorem[99]`) as citations.
  return /^[a-z_]/.test(prefix) || /[_0-9]/.test(prefix)
}

/**
 * Transform validated `[n]` citations outside code fences, inline code, and math spans
 * into safe anchor links `#folio-cite-<n>` for cohesive rendering inside `react-markdown`.
 */
export function prepareMarkdownWithCitations(
  markdown: string,
  allowedIds: ReadonlySet<number>,
  stripInvalidCitations = true,
): string {
  const segments = markdown.split(/(```[\s\S]*?```|`[^`\n]+`|\$\$[\s\S]*?\$\$|\$[^$\n]+\$)/g)
  return segments
    .map((seg, idx) => {
      if (idx % 2 === 1) return seg
      return seg.replace(/([A-Za-z0-9_]+)?\[(\d+)\]/g, (full, prefix: string | undefined, num: string) => {
        if (prefix && isCodeIndexPrefix(prefix)) {
          return full
        }
        const id = Number.parseInt(num, 10)
        if (allowedIds.has(id)) {
          return `${prefix ?? ''}[${num}](#folio-cite-${id})`
        }
        return stripInvalidCitations ? (prefix ?? '') : full
      })
    })
    .join('')
}

/** Estimate initial reflow block height in pixels from normalized `bbox` to minimize CLS. */
export function estimateBlockHeightPx(
  bbox: { y0: number; y1: number },
  blockType: string,
  pageRefHeightPx = 1120,
): number {
  const h = Math.max(0.02, Math.min(1, bbox.y1 - bbox.y0))
  const raw = h * pageRefHeightPx
  if (blockType === 'equation' || blockType === 'table') {
    return Math.max(64, Math.round(raw * 1.15))
  }
  if (blockType === 'doc_title' || blockType === 'paragraph_title') {
    return Math.max(36, Math.round(raw))
  }
  return Math.max(44, Math.round(raw))
}

interface PendingWorkerJob {
  resolve: (result: RenderedMath) => void
  reject: (err: Error) => void
  latex: string
  displayMode: boolean
}

let sharedKatexWorker: Worker | null = null
let workerSeq = 1
const pendingWorker = new Map<number, PendingWorkerJob>()

function flushPendingWorkerError(reason: string): void {
  const jobs = Array.from(pendingWorker.values())
  pendingWorker.clear()
  for (const job of jobs) {
    // Reject on worker failure when caller opts into rejection, otherwise fall back cleanly to sync render
    try {
      job.resolve(renderLatexCached(job.latex, job.displayMode))
    } catch {
      job.reject(new Error(reason))
    }
  }
}

/** Exposed purely for unit testing worker failure rejection/fallback cleanup. */
export function __rejectPendingKatexJobsForTest(reason = 'KaTeX Worker 错误'): number {
  const count = pendingWorker.size
  for (const [id, job] of pendingWorker.entries()) {
    pendingWorker.delete(id)
    job.reject(new Error(reason))
  }
  return count
}

function getKatexWorker(): Worker | null {
  if (typeof Worker === 'undefined') return null
  if (sharedKatexWorker) return sharedKatexWorker
  try {
    const worker = new Worker(new URL('../workers/katex.worker.ts', import.meta.url), {
      type: 'module',
    })
    worker.onmessage = (evt: MessageEvent<{ id: number; html: string; ok: boolean; error?: string }>) => {
      const job = pendingWorker.get(evt.data.id)
      if (!job) return
      pendingWorker.delete(evt.data.id)
      job.resolve({ html: sanitizeHtml(evt.data.html), ok: evt.data.ok, error: evt.data.error })
    }
    worker.onerror = (evt) => {
      sharedKatexWorker = null
      worker.terminate()
      flushPendingWorkerError(evt.message || 'KaTeX Worker 异常终止。')
    }
    sharedKatexWorker = worker
    return worker
  } catch {
    return null
  }
}

export async function renderLatexAsync(latex: string, displayMode: boolean): Promise<RenderedMath> {
  const key = `${displayMode ? 'D' : 'I'}:${latex}`
  const hit = mainThreadMathCache.get(key)
  if (hit) return hit

  const worker = getKatexWorker()
  if (!worker) {
    return renderLatexCached(latex, displayMode)
  }

  return new Promise<RenderedMath>((resolve, reject) => {
    const id = workerSeq++
    pendingWorker.set(id, {
      latex,
      displayMode,
      reject,
      resolve: (res) => {
        resolve(cacheMathResult(key, res))
      },
    })
    try {
      worker.postMessage({ id, latex, displayMode })
    } catch {
      pendingWorker.delete(id)
      resolve(renderLatexCached(latex, displayMode))
    }
  })
}

import DOMPurify from 'dompurify'
import katex from 'katex'

const SAFE_URL_RE = /^(?:https?:\/\/|folio:\/\/|mailto:|#)/i

/**
 * Single global HTML sanitization gateway (plan §2#10 & §4).
 * All reflow HTML tables, OCR snippets, dictionary entries, and AI responses pass through here.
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

/**
 * Render LaTeX synchronously with a bounded LRU cache.
 * Used as a fast cache hit path and inside jsdom/Vitest or when the Worker is unavailable.
 */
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

  if (mainThreadMathCache.size >= MATH_CACHE_LIMIT) {
    const oldest = mainThreadMathCache.keys().next().value
    if (oldest !== undefined) mainThreadMathCache.delete(oldest)
  }
  mainThreadMathCache.set(key, result)
  return result
}

/**
 * Validate `[n]` citation markers in companion replies against the turn's allowed citation IDs.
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

/**
 * Estimate initial reflow block height in pixels from normalized `bbox` to minimize CLS.
 */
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

let sharedKatexWorker: Worker | null = null
let workerSeq = 1
const pendingWorker = new Map<
  number,
  (result: RenderedMath) => void
>()

function getKatexWorker(): Worker | null {
  if (typeof Worker === 'undefined') return null
  if (sharedKatexWorker) return sharedKatexWorker
  try {
    const worker = new Worker(new URL('../workers/katex.worker.ts', import.meta.url), {
      type: 'module',
    })
    worker.onmessage = (evt: MessageEvent<{ id: number; html: string; ok: boolean; error?: string }>) => {
      const cb = pendingWorker.get(evt.data.id)
      if (!cb) return
      pendingWorker.delete(evt.data.id)
      cb({ html: sanitizeHtml(evt.data.html), ok: evt.data.ok, error: evt.data.error })
    }
    worker.onerror = () => {
      sharedKatexWorker = null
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

  return new Promise<RenderedMath>((resolve) => {
    const id = workerSeq++
    pendingWorker.set(id, (res) => {
      if (mainThreadMathCache.size >= MATH_CACHE_LIMIT) {
        const oldest = mainThreadMathCache.keys().next().value
        if (oldest !== undefined) mainThreadMathCache.delete(oldest)
      }
      mainThreadMathCache.set(key, res)
      resolve(res)
    })
    worker.postMessage({ id, latex, displayMode })
  })
}

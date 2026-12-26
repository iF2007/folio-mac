import katex from 'katex'

interface RenderRequest {
  id: number
  latex: string
  displayMode: boolean
}

interface RenderResponse {
  id: number
  html: string
  ok: boolean
  error?: string
}

const LRU_LIMIT = 512
const cache = new Map<string, Omit<RenderResponse, 'id'>>()

self.onmessage = (event: MessageEvent<RenderRequest>) => {
  const { id, latex, displayMode } = event.data
  const key = `${displayMode ? 'D' : 'I'}:${latex}`
  const hit = cache.get(key)
  if (hit) {
    cache.delete(key)
    cache.set(key, hit)
    self.postMessage({ id, ...hit } satisfies RenderResponse)
    return
  }

  let res: Omit<RenderResponse, 'id'>
  try {
    const html = katex.renderToString(latex, {
      displayMode,
      throwOnError: true,
      strict: 'ignore',
      trust: false,
    })
    res = { html, ok: true }
  } catch (err: unknown) {
    res = {
      html: '',
      ok: false,
      error: err instanceof Error ? err.message : '公式语法无法解析。',
    }
  }

  if (cache.size >= LRU_LIMIT) {
    const oldest = cache.keys().next().value
    if (oldest !== undefined) cache.delete(oldest)
  }
  cache.set(key, res)
  self.postMessage({ id, ...res } satisfies RenderResponse)
}

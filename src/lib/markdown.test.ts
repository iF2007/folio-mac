import { describe, expect, it } from 'vitest'
import {
  estimateBlockHeightPx,
  extractAndValidateCitations,
  renderLatexCached,
  sanitizeHtml,
} from './markdown'

describe('markdown & safety pipeline', () => {
  it('strips scripts, event handlers, and unsafe URLs via DOMPurify', () => {
    const dirty =
      '<table><tr><td>ok</td></tr></table><script>alert(1)</script><img src="x" onerror="alert(2)"><a href="javascript:alert(3)">bad</a>'
    const clean = sanitizeHtml(dirty)
    expect(clean).toContain('<td>ok</td>')
    expect(clean).not.toContain('<script')
    expect(clean).not.toContain('onerror')
    expect(clean).not.toContain('javascript:')
  })

  it('renders valid KaTeX and returns fallback error on invalid LaTeX', () => {
    const ok = renderLatexCached('E = mc^2', true)
    expect(ok.ok).toBe(true)
    expect(ok.html).toContain('katex')

    const bad = renderLatexCached('\\frac{1}{', true)
    expect(bad.ok).toBe(false)
    expect(bad.error).toBeTruthy()
  })

  it('extracts valid [n] citations and filters out-of-range references', () => {
    const parts = extractAndValidateCitations('参见[1]，但忽略[2]并结合[3]。', new Set([1, 3]))
    expect(parts.filter((p) => p.type === 'citation').map((p) => p.refId)).toEqual([1, 3])
    expect(parts.map((p) => (p.type === 'text' ? p.value : `[${p.refId}]`)).join('')).toBe(
      '参见[1]，但忽略并结合[3]。',
    )
  })

  it('estimates block heights from normalized bbox bounds', () => {
    expect(estimateBlockHeightPx({ y0: 0.1, y1: 0.2 }, 'text', 1000)).toBe(100)
    expect(estimateBlockHeightPx({ y0: 0.1, y1: 0.12 }, 'equation', 1000)).toBeGreaterThanOrEqual(64)
  })
})

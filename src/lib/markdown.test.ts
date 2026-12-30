import DOMPurify from 'dompurify'
import { describe, expect, it, vi } from 'vitest'
import {
  estimateBlockHeightPx,
  prepareMarkdownWithCitations,
  renderLatexCached,
  sanitizeHtml,
  tokenizeInlineMath,
} from './markdown'

describe('markdown & safety pipeline', () => {
  it('strips scripts, event handlers, and unsafe URLs via DOMPurify', () => {
    const dirty =
      '<table><tr><td>ok</td></tr></table><script>alert(1)</script><img src="x" onerror="alert(2)"><a href="javascript:alert(3)">bad</a><a href="data:text/html,x">d</a><a href="vbscript:x">v</a>'
    const clean = sanitizeHtml(dirty)
    expect(clean).toContain('<td>ok</td>')
    expect(clean).not.toContain('<script')
    expect(clean).not.toContain('onerror')
    expect(clean).not.toContain('javascript:')
    expect(clean).not.toContain('data:text/html')
    expect(clean).not.toContain('vbscript:')
  })

  it('renders valid KaTeX including SVG radicals and returns fallback error on invalid LaTeX', () => {
    const ok = renderLatexCached('\\sqrt{d_k}', true)
    expect(ok.ok).toBe(true)
    expect(ok.html).toContain('katex')
    expect(ok.html).toContain('viewBox=')
    expect(ok.html).toContain('<path d=')

    const bad = renderLatexCached('\\frac{1}{', true)
    expect(bad.ok).toBe(false)
    expect(bad.error).toBeTruthy()
  })

  it('caches sanitized HTML in the LRU cache while stripping scripts and event handlers', () => {
    const spy = vi.spyOn(DOMPurify, 'sanitize')
    const dirty = '<div><p>cache-check</p><script>alert(1)</script><img src="x" onerror="alert(2)"></div>'
    try {
      const first = sanitizeHtml(dirty)
      const second = sanitizeHtml(dirty)
      expect(second).toBe(first)
      expect(spy).toHaveBeenCalledTimes(1)
      expect(first).toContain('<p>cache-check</p>')
      expect(first).not.toContain('<script')
      expect(first).not.toContain('onerror')
    } finally {
      spy.mockRestore()
    }
  })

  it('transforms valid prose citations while preserving code brackets and math spans (P1-8)', () => {
    const out = prepareMarkdownWithCitations(
      '结论[1]与伪引[9]，代码 `arr[0]`、arr[1]、myArr[1]、v2[0]、V2[0]、foo_bar[2]、Foo_Bar[3]、_buf[0]，英文伪引 Theorem[99] 与 Figure[1]，以及公式 $x[2]$。',
      new Set([1]),
    )
    expect(out).toContain('[1](#folio-cite-1)')
    expect(out).not.toContain('[9]')
    expect(out).not.toContain('[99]')
    expect(out).toContain('Theorem')
    expect(out).toContain('Figure[1](#folio-cite-1)')
    expect(out).toContain('`arr[0]`')
    expect(out).toContain('arr[1]')
    expect(out).toContain('myArr[1]')
    expect(out).toContain('v2[0]')
    expect(out).toContain('V2[0]')
    expect(out).toContain('foo_bar[2]')
    expect(out).toContain('Foo_Bar[3]')
    expect(out).toContain('_buf[0]')
    expect(out).toContain('$x[2]$')
  })

  it('tokenizes inline math while ignoring currency spans', () => {
    const parts = tokenizeInlineMath('成本 $5-$10，而公式 $E = mc^2$ 成立。')
    expect(parts.filter((p) => p.type === 'math')).toEqual([
      { type: 'math', latex: 'E = mc^2', display: false },
    ])
  })

  it('reuses cached KaTeX output across repeated synchronous renders', () => {
    const first = renderLatexCached('x^2 + y^2 = z^2', true)
    const second = renderLatexCached('x^2 + y^2 = z^2', true)
    expect(first.ok).toBe(true)
    expect(second).toBe(first)
  })

  it('estimates block heights from normalized bbox bounds', () => {
    expect(estimateBlockHeightPx({ y0: 0.1, y1: 0.2 }, 'text', 1000)).toBe(100)
    expect(estimateBlockHeightPx({ y0: 0.1, y1: 0.12 }, 'equation', 1000)).toBeGreaterThanOrEqual(64)
  })
})

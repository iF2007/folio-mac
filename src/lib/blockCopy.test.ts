import { describe, expect, it } from 'vitest'
import {
  extractBlockLatex,
  formatBlockCopy,
  formatPageBlocks,
  getBlockCopyOptions,
  getPrimaryBlockCopyOption,
  htmlTableToMarkdown,
  htmlTableToSanitizedHtml,
  htmlTableToTsv,
  parseHtmlTableToGrid,
} from './blockCopy'
import type { ParsedBlockRow, TranslateBlockResult } from './ipc'

function makeBlock(overrides: Partial<ParsedBlockRow> = {}): ParsedBlockRow {
  return {
    id: 'blk_1',
    book_id: 'bk_1',
    page_idx: 0,
    block_index: 0,
    block_type: 'text',
    bbox_json: '{"x0":0.1,"y0":0.1,"x1":0.9,"y1":0.2}',
    text: 'Attention Is All You Need',
    tokenized_text: 'Attention Is All You Need',
    ...overrides,
  }
}

const sampleTranslation: TranslateBlockResult = {
  block_id: 'blk_1',
  source_text: 'Attention Is All You Need',
  translated_text: '注意力机制就是你所需要的一切',
  from_cache: false,
  shield_fallback: false,
}

describe('blockCopy pure formatters', () => {
  it('formats headings, text, equations, and images into plain text and Markdown', () => {
    const title = makeBlock({ block_type: 'doc_title', text: 'Transformer Architecture' })
    expect(formatBlockCopy(title, 'plain')).toBe('Transformer Architecture')
    expect(formatBlockCopy(title, 'markdown')).toBe('# Transformer Architecture')

    const sub = makeBlock({ block_type: 'paragraph_title', text: 'Scaled Dot-Product', level: 3 })
    expect(formatBlockCopy(sub, 'markdown')).toBe('### Scaled Dot-Product')

    const eq = makeBlock({
      block_type: 'equation',
      text: '',
      latex: '\\text{Attention}(Q,K,V) = \\text{softmax}\\left(\\frac{QK^T}{\\sqrt{d_k}}\\right)V',
    })
    expect(formatBlockCopy(eq, 'plain')).toBe(eq.latex)
    expect(formatBlockCopy(eq, 'latex')).toBe(eq.latex)
    expect(formatBlockCopy(eq, 'markdown')).toBe(`$$\n${eq.latex}\n$$`)

    const img = makeBlock({
      block_type: 'image',
      text: 'Figure 1: Model overview',
      image_path: 'images/fig1.webp',
    })
    expect(formatBlockCopy(img, 'markdown')).toBe('![Figure 1: Model overview](images/fig1.webp)')
  })

  it('extracts inline and display LaTeX from prose blocks while ignoring currency spans', () => {
    const prose = makeBlock({
      text: 'The budget is $5-$10 while $E = mc^2$ and $$a^2 + b^2 = c^2$$ hold.',
    })
    expect(extractBlockLatex(prose)).toBe('E = mc^2\na^2 + b^2 = c^2')
    expect(formatBlockCopy(prose, 'latex')).toBe('E = mc^2\na^2 + b^2 = c^2')

    const noMath = makeBlock({ text: 'Costs $12 per unit.' })
    expect(extractBlockLatex(noMath)).toBeNull()
  })

  it('parses complex HTML tables with thead/tbody, colspan, rowspan, <br>, and pipe escaping into Markdown, TSV, and sanitized HTML', () => {
    const dirtyTable = `
      <table>
        <thead>
          <tr>
            <th rowspan="2">Model<br/>Name</th>
            <th colspan="2">BLEU | Score</th>
          </tr>
          <tr>
            <th>EN-DE</th>
            <th>EN-FR</th>
          </tr>
        </thead>
        <tbody>
          <tr>
            <td rowspan="2">Transformer</td>
            <td>28.4</td>
            <td>41.8</td>
          </tr>
          <tr>
            <td>27.3\t(base)</td>
            <td>38.1<script>alert(1)</script></td>
          </tr>
        </tbody>
      </table>
    `

    const parsed = parseHtmlTableToGrid(dirtyTable)
    expect(parsed.hasExplicitHeader).toBe(true)
    expect(parsed.rows).toEqual([
      ['Model Name', 'BLEU | Score', ''],
      ['', 'EN-DE', 'EN-FR'],
      ['Transformer', '28.4', '41.8'],
      ['', '27.3 (base)', '38.1'],
    ])

    const md = htmlTableToMarkdown(dirtyTable)
    expect(md).toBe(
      [
        '| Model Name | BLEU \\| Score |  |',
        '| --- | --- | --- |',
        '|  | EN-DE | EN-FR |',
        '| Transformer | 28.4 | 41.8 |',
        '|  | 27.3 (base) | 38.1 |',
      ].join('\n'),
    )

    const tsv = htmlTableToTsv(dirtyTable)
    expect(tsv).toBe(
      [
        'Model Name\tBLEU | Score\t',
        '\tEN-DE\tEN-FR',
        'Transformer\t28.4\t41.8',
        '\t27.3 (base)\t38.1',
      ].join('\n'),
    )

    const safeHtml = htmlTableToSanitizedHtml(dirtyTable)
    expect(safeHtml.startsWith('<table')).toBe(true)
    expect(safeHtml).toContain('rowspan="2"')
    expect(safeHtml).toContain('colspan="2"')
    expect(safeHtml).not.toContain('<script')
    expect(safeHtml).not.toContain('alert(1)')

    const tableBlock = makeBlock({ block_type: 'table', text: '', content_html: dirtyTable })
    expect(formatBlockCopy(tableBlock, 'plain')).toBe(tsv)
    expect(formatBlockCopy(tableBlock, 'markdown')).toBe(md)
    expect(formatBlockCopy(tableBlock, 'table_markdown')).toBe(md)
    expect(formatBlockCopy(tableBlock, 'table_tsv')).toBe(tsv)
    expect(formatBlockCopy(tableBlock, 'table_html')).toBe(safeHtml)
  })

  it('formats bilingual blocks and picks smart primary & available copy options', () => {
    const textBlock = makeBlock()
    expect(formatBlockCopy(textBlock, 'bilingual', sampleTranslation)).toBe(
      'Attention Is All You Need\n\n注意力机制就是你所需要的一切',
    )

    expect(
      getPrimaryBlockCopyOption(textBlock, { bilingualEnabled: false, translation: sampleTranslation }),
    ).toEqual({ format: 'plain', label: '复制纯文本' })

    expect(
      getPrimaryBlockCopyOption(textBlock, { bilingualEnabled: true, translation: sampleTranslation }),
    ).toEqual({ format: 'bilingual', label: '复制双语' })

    const eqBlock = makeBlock({ block_type: 'equation', latex: 'x^2 + 1 = 0', text: '' })
    expect(
      getPrimaryBlockCopyOption(eqBlock, { bilingualEnabled: true, translation: sampleTranslation }),
    ).toEqual({ format: 'latex', label: '复制 LaTeX' })

    const tableBlock = makeBlock({
      block_type: 'table',
      content_html: '<table><tr><th>A</th><th>B</th></tr><tr><td>1</td><td>2</td></tr></table>',
    })
    expect(getPrimaryBlockCopyOption(tableBlock, { bilingualEnabled: false })).toEqual({
      format: 'table_markdown',
      label: '复制表格 Markdown',
    })
    expect(getBlockCopyOptions(tableBlock, sampleTranslation).map((o) => o.format)).toEqual([
      'plain',
      'markdown',
      'table_markdown',
      'table_tsv',
      'table_html',
      'bilingual',
    ])
  })

  it('formats full page blocks across plain, markdown, bilingual, and latex modes', () => {
    const blocks: ParsedBlockRow[] = [
      makeBlock({ id: 'b1', block_type: 'doc_title', text: 'Introduction' }),
      makeBlock({ id: 'b2', block_type: 'text', text: 'Given $x > 0$.' }),
      makeBlock({ id: 'b3', block_type: 'equation', text: '', latex: 'y = \\log x' }),
      makeBlock({
        id: 'b4',
        block_type: 'table',
        text: '',
        content_html: '<table><tr><th>k</th><th>v</th></tr><tr><td>1</td><td>2</td></tr></table>',
      }),
    ]
    const translations: Record<string, TranslateBlockResult> = {
      b1: {
        block_id: 'b1',
        source_text: 'Introduction',
        translated_text: '引言',
        from_cache: true,
        shield_fallback: false,
      },
      b2: {
        block_id: 'b2',
        source_text: 'Given $x > 0$.',
        translated_text: '给定 $x > 0$。',
        from_cache: false,
        shield_fallback: false,
      },
    }

    expect(formatPageBlocks(blocks, translations, 'plain')).toBe(
      ['Introduction', 'Given $x > 0$.', 'y = \\log x', 'k\tv\n1\t2'].join('\n\n'),
    )
    expect(formatPageBlocks(blocks, translations, 'markdown')).toBe(
      [
        '# Introduction',
        'Given $x > 0$.',
        '$$\ny = \\log x\n$$',
        '| k | v |\n| --- | --- |\n| 1 | 2 |',
      ].join('\n\n'),
    )
    expect(formatPageBlocks(blocks, translations, 'bilingual')).toBe(
      [
        'Introduction\n\n引言',
        'Given $x > 0$.\n\n给定 $x > 0$。',
        'y = \\log x',
        'k\tv\n1\t2',
      ].join('\n\n'),
    )
    expect(formatPageBlocks(blocks, translations, 'latex')).toBe('x > 0\n\ny = \\log x')
    expect(formatPageBlocks([{ ...blocks[0], text: 'Corrected heading' }], translations, 'bilingual')).toBe('Corrected heading')
  })

  it('inserts spaces between nested block elements in table cells, clamps excessive rowspan, and avoids double-wrapping $$...$$ equations', () => {
    const nestedAndExcessiveSpanTable = `
      <table>
        <tbody>
          <tr>
            <td rowspan="100"><p>Para1</p><p>Para2</p></td>
            <td><div>LineA</div><div>LineB</div></td>
          </tr>
          <tr>
            <td><ul><li>Item1</li><li>Item2</li></ul></td>
          </tr>
        </tbody>
      </table>
    `

    const parsed = parseHtmlTableToGrid(nestedAndExcessiveSpanTable)
    expect(parsed.rows).toHaveLength(2)
    expect(parsed.rows).toEqual([
      ['Para1 Para2', 'LineA LineB'],
      ['', 'Item1 Item2'],
    ])
    expect(htmlTableToMarkdown(nestedAndExcessiveSpanTable)).toBe(
      [
        '| Para1 Para2 | LineA LineB |',
        '| --- | --- |',
        '|  | Item1 Item2 |',
      ].join('\n'),
    )
    expect(htmlTableToTsv(nestedAndExcessiveSpanTable)).toBe(
      'Para1 Para2\tLineA LineB\n\tItem1 Item2',
    )

    const preWrappedEq = makeBlock({
      block_type: 'equation',
      text: '',
      latex: '$$E = mc^2$$',
    })
    expect(formatBlockCopy(preWrappedEq, 'markdown')).toBe('$$\nE = mc^2\n$$')
  })
})

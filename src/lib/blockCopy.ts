import { getMessages, type Locale } from './i18n'
import type { ParsedBlockRow, TranslateBlockResult } from './ipc'
import { sanitizeHtml, tokenizeInlineMath } from './markdown'

export type BlockCopyFormat =
  | 'plain'
  | 'markdown'
  | 'latex'
  | 'table_markdown'
  | 'table_tsv'
  | 'table_html'
  | 'bilingual'

export type PageCopyFormat = 'plain' | 'markdown' | 'bilingual' | 'latex'

export interface BlockCopyOption {
  format: BlockCopyFormat
  label: string
}

export interface ParsedHtmlTable {
  rows: string[][]
  hasExplicitHeader: boolean
}

function normalizeCellText(raw: string): string {
  return raw
    .replace(/\u00a0/g, ' ')
    .replace(/[\r\n\t]+/g, ' ')
    .replace(/\s+/g, ' ')
    .trim()
}

function extractElementCellText(cell: Element): string {
  const clone = cell.cloneNode(true) as Element
  const doc = cell.ownerDocument
  for (const br of Array.from(clone.querySelectorAll('br'))) {
    br.replaceWith(doc.createTextNode(' '))
  }
  for (const blk of Array.from(clone.querySelectorAll('p, div, li, tr, td, th'))) {
    blk.before(doc.createTextNode(' '))
    blk.after(doc.createTextNode(' '))
  }
  return normalizeCellText(clone.textContent ?? '')
}

function parseSpanAttr(cell: Element, attr: 'colspan' | 'rowspan'): number {
  const raw = cell.getAttribute(attr)
  if (!raw) return 1
  const parsed = Number.parseInt(raw, 10)
  if (!Number.isFinite(parsed) || parsed < 1) return 1
  return Math.min(parsed, 64)
}

/**
 * Parse an HTML `<table>` into a rectangular 2D cell grid while honoring
 * `<thead>`/`<tbody>`, `<th>`/`<td>`, `colspan`, `rowspan`, and `<br>` line breaks.
 */
export function parseHtmlTableToGrid(html: string): ParsedHtmlTable {
  const safe = sanitizeHtml(html)
  if (typeof DOMParser === 'undefined') {
    const plain = normalizeCellText(safe.replace(/<[^>]+>/g, ' '))
    return { rows: plain ? [[plain]] : [], hasExplicitHeader: false }
  }

  const doc = new DOMParser().parseFromString(safe, 'text/html')
  const table = doc.querySelector('table')
  if (!table) {
    const plain = normalizeCellText(doc.body.textContent ?? '')
    return { rows: plain ? [[plain]] : [], hasExplicitHeader: false }
  }

  // Collect rows belonging directly to this table (in visual section order).
  const orderedRows: HTMLTableRowElement[] = []
  const sections: Element[] = []
  for (const child of Array.from(table.children)) {
    const tag = child.tagName.toLowerCase()
    if (tag === 'thead' || tag === 'tbody' || tag === 'tfoot') {
      sections.push(child)
    } else if (tag === 'tr') {
      orderedRows.push(child as HTMLTableRowElement)
    }
  }
  if (sections.length > 0) {
    const thead = sections.filter((s) => s.tagName.toLowerCase() === 'thead')
    const tbody = sections.filter((s) => s.tagName.toLowerCase() === 'tbody')
    const tfoot = sections.filter((s) => s.tagName.toLowerCase() === 'tfoot')
    for (const sec of [...thead, ...tbody, ...tfoot]) {
      for (const child of Array.from(sec.children)) {
        if (child.tagName.toLowerCase() === 'tr') {
          orderedRows.push(child as HTMLTableRowElement)
        }
      }
    }
  }

  if (orderedRows.length === 0) {
    return { rows: [], hasExplicitHeader: false }
  }

  const firstRow = orderedRows[0]
  const firstRowCells = Array.from(firstRow.children).filter((el) => {
    const t = el.tagName.toLowerCase()
    return t === 'th' || t === 'td'
  })
  const hasExplicitHeader =
    firstRow.parentElement?.tagName.toLowerCase() === 'thead' ||
    (firstRowCells.length > 0 && firstRowCells.every((c) => c.tagName.toLowerCase() === 'th'))

  const grid: Array<Array<string | undefined>> = []
  let maxCols = 0

  for (let rowIdx = 0; rowIdx < orderedRows.length; rowIdx += 1) {
    const tr = orderedRows[rowIdx]
    if (!grid[rowIdx]) grid[rowIdx] = []

    const cells = Array.from(tr.children).filter((el) => {
      const t = el.tagName.toLowerCase()
      return t === 'th' || t === 'td'
    })

    let colIdx = 0
    for (const cell of cells) {
      while (grid[rowIdx][colIdx] !== undefined) {
        colIdx += 1
      }
      const text = extractElementCellText(cell)
      const colSpan = parseSpanAttr(cell, 'colspan')
      const rawRowSpan = parseSpanAttr(cell, 'rowspan')
      const effectiveRowSpan = Math.min(rawRowSpan, orderedRows.length - rowIdx)

      for (let r = 0; r < effectiveRowSpan; r += 1) {
        const targetRow = rowIdx + r
        if (!grid[targetRow]) grid[targetRow] = []
        for (let c = 0; c < colSpan; c += 1) {
          grid[targetRow][colIdx + c] = r === 0 && c === 0 ? text : ''
        }
      }

      colIdx += colSpan
      if (colIdx > maxCols) maxCols = colIdx
    }
  }

  for (const row of grid) {
    if (row.length > maxCols) maxCols = row.length
  }

  const normalizedRows = grid
    .map((row) => {
      const filled: string[] = []
      for (let c = 0; c < maxCols; c += 1) {
        filled.push(row[c] ?? '')
      }
      return filled
    })
    .filter((row) => row.length > 0)

  return { rows: normalizedRows, hasExplicitHeader }
}

function escapeMarkdownPipeCell(cell: string): string {
  return normalizeCellText(cell).replace(/\|/g, '\\|')
}

/** Convert an HTML `<table>` into a GFM Markdown pipe table. */
export function htmlTableToMarkdown(html: string): string {
  const { rows } = parseHtmlTableToGrid(html)
  if (rows.length === 0) return ''
  const colCount = rows[0].length
  if (colCount === 0) return ''

  const formatRow = (row: string[]) => `| ${row.map(escapeMarkdownPipeCell).join(' | ')} |`
  const header = formatRow(rows[0])
  const separator = `| ${Array.from({ length: colCount }, () => '---').join(' | ')} |`
  const body = rows.slice(1).map(formatRow)
  return [header, separator, ...body].join('\n')
}

function sanitizeTsvCell(cell: string): string {
  return cell
    .replace(/\u00a0/g, ' ')
    .replace(/[\t\r\n]+/g, ' ')
    .replace(/\s+/g, ' ')
    .trim()
}

/** Convert an HTML `<table>` into Excel/Numbers/Sheets-ready TSV text. */
export function htmlTableToTsv(html: string): string {
  const { rows } = parseHtmlTableToGrid(html)
  if (rows.length === 0) return ''
  return rows.map((row) => row.map(sanitizeTsvCell).join('\t')).join('\n')
}

/** Extract sanitized `<table>...</table>` HTML (falling back to sanitized fragment). */
export function htmlTableToSanitizedHtml(html: string): string {
  const safe = sanitizeHtml(html).trim()
  if (!safe || typeof DOMParser === 'undefined') return safe
  const doc = new DOMParser().parseFromString(safe, 'text/html')
  const table = doc.querySelector('table')
  return table ? table.outerHTML : safe
}

/** Convert an HTML `<table>` into clean readable plain text without tags. */
export function htmlTableToPlain(html: string): string {
  const { rows } = parseHtmlTableToGrid(html)
  if (rows.length === 0) {
    const safe = sanitizeHtml(html)
    return normalizeCellText(safe.replace(/<[^>]+>/g, ' '))
  }
  return rows.map((row) => row.map(sanitizeTsvCell).join('\t')).join('\n')
}

/** Extract raw LaTeX from an equation block or inline/display math spans inside a text block. */
export function extractBlockLatex(block: ParsedBlockRow): string | null {
  const direct = block.latex?.trim()
  if (direct) return direct

  if (!block.text) return null
  const tokens = tokenizeInlineMath(block.text)
  const mathParts = tokens
    .filter((t): t is { type: 'math'; latex: string; display: boolean } => t.type === 'math')
    .map((t) => t.latex.trim())
    .filter(Boolean)

  if (mathParts.length === 0) return null
  return mathParts.join('\n')
}

export function hasBlockTableHtml(block: ParsedBlockRow): boolean {
  return Boolean(block.content_html && /<table[\s>]/i.test(block.content_html))
}

function headingPrefix(block: ParsedBlockRow): string {
  if (block.block_type === 'doc_title') return '#'
  if (block.block_type === 'paragraph_title' || block.block_type === 'heading') {
    const level =
      typeof block.level === 'number' && Number.isFinite(block.level)
        ? Math.min(6, Math.max(1, Math.round(block.level)))
        : 2
    return '#'.repeat(level)
  }
  return ''
}

function formatBlockPlain(block: ParsedBlockRow): string {
  if (block.block_type === 'table' && block.content_html) {
    const tablePlain = htmlTableToPlain(block.content_html)
    if (tablePlain) return tablePlain
  }
  if (block.block_type === 'equation') {
    const latex = block.latex?.trim()
    if (latex) return latex
  }
  if (block.text.trim()) return block.text.trim()
  if (block.content_html) {
    return normalizeCellText(sanitizeHtml(block.content_html).replace(/<[^>]+>/g, ' '))
  }
  return ''
}

function formatBlockMarkdown(block: ParsedBlockRow): string {
  const heading = headingPrefix(block)
  if (heading) {
    const title = block.text.trim()
    return title ? `${heading} ${title}` : ''
  }
  if (block.block_type === 'equation') {
    const rawLatex = block.latex?.trim() || extractBlockLatex(block) || block.text.trim()
    const unwrapped =
      rawLatex.startsWith('$$') && rawLatex.endsWith('$$') && rawLatex.length > 4
        ? rawLatex.slice(2, -2).trim()
        : rawLatex
    return unwrapped ? `$$\n${unwrapped}\n$$` : ''
  }
  if (block.block_type === 'table' && block.content_html) {
    const md = htmlTableToMarkdown(block.content_html)
    if (md) return md
  }
  if (block.block_type === 'image') {
    const caption = block.text.trim() || `第 ${block.page_idx + 1} 页插图`
    if (block.image_path) {
      return `![${caption}](${block.image_path})`
    }
    return caption
  }
  return block.text.trim()
}

/** Format a single parsed block into the requested clipboard representation. */
export function formatBlockCopy(
  block: ParsedBlockRow,
  format: BlockCopyFormat,
  translation?: TranslateBlockResult | null,
): string {
  switch (format) {
    case 'plain':
      return formatBlockPlain(block)
    case 'markdown':
      return formatBlockMarkdown(block)
    case 'latex':
      return extractBlockLatex(block) ?? ''
    case 'table_markdown':
      return block.content_html ? htmlTableToMarkdown(block.content_html) : ''
    case 'table_tsv':
      return block.content_html ? htmlTableToTsv(block.content_html) : ''
    case 'table_html':
      return block.content_html ? htmlTableToSanitizedHtml(block.content_html) : ''
    case 'bilingual': {
      const original = formatBlockPlain(block)
      const translated = translation?.translated_text?.trim() ?? ''
      if (original && translated) return `${original}\n\n${translated}`
      return original || translated
    }
  }
}

/** Choose the smartest 1-click primary copy format for a block. */
export function getPrimaryBlockCopyOption(
  block: ParsedBlockRow,
  opts: { bilingualEnabled: boolean; translation?: TranslateBlockResult | null },
  locale: Locale = 'zh-CN',
): BlockCopyOption {
  const labels = getMessages(locale).reflow.copyLabels
  if (block.block_type === 'equation' && extractBlockLatex(block)) {
    return { format: 'latex', label: labels.primaryLatex }
  }
  if (block.block_type === 'table' && hasBlockTableHtml(block)) {
    return { format: 'table_markdown', label: labels.primaryTableMd }
  }
  if (opts.bilingualEnabled && opts.translation?.translated_text?.trim()) {
    return { format: 'bilingual', label: labels.primaryBilingual }
  }
  return { format: 'plain', label: labels.primaryPlain }
}

/** List all applicable copy formats for a given block. */
export function getBlockCopyOptions(
  block: ParsedBlockRow,
  translation?: TranslateBlockResult | null,
  locale: Locale = 'zh-CN',
): BlockCopyOption[] {
  const labels = getMessages(locale).reflow.copyLabels
  const options: BlockCopyOption[] = [
    { format: 'plain', label: labels.plain },
    { format: 'markdown', label: labels.markdown },
  ]

  if (extractBlockLatex(block)) {
    options.push({ format: 'latex', label: labels.latex })
  }

  if (hasBlockTableHtml(block)) {
    options.push(
      { format: 'table_markdown', label: labels.table_markdown },
      { format: 'table_tsv', label: labels.table_tsv },
      { format: 'table_html', label: labels.table_html },
    )
  }

  if (translation?.translated_text?.trim()) {
    options.push({ format: 'bilingual', label: labels.bilingual })
  }

  return options
}

export function getBlockTranslation(block: ParsedBlockRow, translations: Readonly<Record<string, TranslateBlockResult | undefined>>) {
  const translation = translations[block.id]
  return translation?.source_text === block.text ? translation : undefined
}

/** Format all blocks on a page in plain, Markdown, bilingual, or LaTeX-only form. */
export function formatPageBlocks(
  blocks: ReadonlyArray<ParsedBlockRow>,
  translations: Readonly<Record<string, TranslateBlockResult | undefined>>,
  format: PageCopyFormat,
): string {
  const parts: string[] = []
  for (const block of blocks) {
    if (format === 'latex') {
      const latex = extractBlockLatex(block)
      if (latex) parts.push(latex)
      continue
    }
    const tr = getBlockTranslation(block, translations)
    const text = formatBlockCopy(block, format === 'bilingual' && !tr?.translated_text?.trim() ? 'plain' : format, tr)
    if (text) parts.push(text)
  }
  return parts.join('\n\n')
}

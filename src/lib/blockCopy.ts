import type { ParsedBlockRow, TranslateBlockResult } from './ipc'
import { sanitizeHtml, tokenizeInlineMath } from './markdown'

export type CopyFormat =
  | 'plain'
  | 'markdown'
  | 'latex'
  | 'table_markdown'
  | 'table_tsv'
  | 'table_html'
  | 'bilingual'

export interface CopyFormatOption {
  format: CopyFormat
  label: string
  description: string
}

const MAX_SPAN = 64
const MAX_COLUMNS = 512

const BLOCK_FORMAT_META: Record<CopyFormat, CopyFormatOption> = {
  plain: {
    format: 'plain',
    label: '纯文本',
    description: '无格式文本，适合直接粘贴',
  },
  markdown: {
    format: 'markdown',
    label: 'Markdown',
    description: '保留标题、公式与代码块格式',
  },
  latex: {
    format: 'latex',
    label: '公式 LaTeX',
    description: '仅提取纯净 LaTeX 源码',
  },
  table_markdown: {
    format: 'table_markdown',
    label: '表格 Markdown',
    description: 'GFM 管道表格，适合文档与笔记',
  },
  table_tsv: {
    format: 'table_tsv',
    label: '表格 TSV',
    description: '制表符分隔，可直接粘贴至表格软件',
  },
  table_html: {
    format: 'table_html',
    label: '表格 HTML',
    description: '清洗后的结构化 HTML 表格',
  },
  bilingual: {
    format: 'bilingual',
    label: '双语对照',
    description: '原文与译文 Markdown 对照',
  },
}

const PAGE_FORMAT_OPTIONS: ReadonlyArray<CopyFormatOption> = [
  {
    format: 'markdown',
    label: '整页 Markdown',
    description: '按阅读顺序导出整页 Markdown',
  },
  {
    format: 'plain',
    label: '整页纯文本',
    description: '按阅读顺序导出整页纯文本',
  },
  {
    format: 'latex',
    label: '本页公式 LaTeX',
    description: '仅提取本页公式与行内 LaTeX',
  },
  {
    format: 'table_markdown',
    label: '本页表格 Markdown',
    description: '仅提取本页表格为 GFM 格式',
  },
  {
    format: 'table_tsv',
    label: '本页表格 TSV',
    description: '仅提取本页表格为制表符分隔',
  },
  {
    format: 'bilingual',
    label: '整页双语对照',
    description: '按阅读顺序导出原文与译文对照',
  },
]

function parseSpan(raw: string | null): number {
  if (!raw) return 1
  const parsed = Number.parseInt(raw, 10)
  if (!Number.isFinite(parsed) || parsed < 1) return 1
  return Math.min(MAX_SPAN, parsed)
}

/**
 * Sanitize an HTML table string via `sanitizeHtml` and expand `colspan`/`rowspan`
 * into a bounded rectangular 2D string matrix.
 */
export function htmlTableToMatrix(html: string): string[][] {
  const clean = sanitizeHtml(html).trim()
  if (!clean || typeof DOMParser === 'undefined') return []

  const parser = new DOMParser()
  let doc = parser.parseFromString(clean, 'text/html')
  let table = doc.querySelector('table')
  if (!table && /<tr[\s>]/i.test(clean)) {
    doc = parser.parseFromString(`<table>${clean}</table>`, 'text/html')
    table = doc.querySelector('table')
  }
  if (!table) return []

  const rows = Array.from(table.rows)
  if (rows.length === 0) return []

  const grid: Array<Array<string | undefined>> = Array.from({ length: rows.length }, () => [])

  for (let r = 0; r < rows.length; r += 1) {
    const cells = Array.from(rows[r].cells)
    let c = 0
    for (const cell of cells) {
      while (c < MAX_COLUMNS && grid[r][c] !== undefined) {
        c += 1
      }
      if (c >= MAX_COLUMNS) break

      const colSpan = Math.min(parseSpan(cell.getAttribute('colspan')), MAX_COLUMNS - c)
      const rowSpan = Math.min(parseSpan(cell.getAttribute('rowspan')), rows.length - r)
      const cellText = (cell.textContent ?? '').replace(/\s+/g, ' ').trim()

      for (let dr = 0; dr < rowSpan; dr += 1) {
        const targetRow = grid[r + dr]
        for (let dc = 0; dc < colSpan; dc += 1) {
          if (targetRow[c + dc] === undefined) {
            targetRow[c + dc] = dr === 0 && dc === 0 ? cellText : ''
          }
        }
      }
      c += colSpan
    }
  }

  let maxCols = 0
  for (const row of grid) {
    if (row.length > maxCols) maxCols = row.length
  }
  maxCols = Math.min(MAX_COLUMNS, maxCols)
  if (maxCols === 0) return []

  const matrix = grid.map((row) => {
    const normalized = new Array<string>(maxCols)
    for (let i = 0; i < maxCols; i += 1) {
      normalized[i] = row[i] ?? ''
    }
    return normalized
  })

  const hasContent = matrix.some((row) => row.some((cell) => cell.length > 0))
  return hasContent ? matrix : []
}

function matrixToGfmTable(matrix: ReadonlyArray<ReadonlyArray<string>>): string {
  if (matrix.length === 0) return ''
  const escapeCell = (cell: string) =>
    cell.replace(/\r?\n+/g, ' ').replace(/\|/g, '\\|').trim()
  const header = matrix[0].map(escapeCell)
  const sep = header.map(() => '---')
  const lines = [
    `| ${header.join(' | ')} |`,
    `| ${sep.join(' | ')} |`,
    ...matrix.slice(1).map((row) => `| ${row.map(escapeCell).join(' | ')} |`),
  ]
  return lines.join('\n')
}

function matrixToTsv(matrix: ReadonlyArray<ReadonlyArray<string>>): string {
  if (matrix.length === 0) return ''
  const cleanCell = (cell: string) => cell.replace(/[\t\r\n]+/g, ' ').trim()
  return matrix.map((row) => row.map(cleanCell).join('\t')).join('\n')
}

function extractLatexFromBlock(block: ParsedBlockRow): string {
  if (block.block_type === 'equation') {
    const explicit = block.latex?.trim()
    if (explicit) return explicit
  }
  const text = block.text ?? ''
  if (!text.trim()) return ''
  const mathParts = tokenizeInlineMath(text)
    .filter((part): part is { type: 'math'; latex: string; display: boolean } => part.type === 'math')
    .map((part) => part.latex.trim())
    .filter(Boolean)
  return mathParts.join('\n')
}

function formatCodeFence(text: string): string {
  const fence = text.includes('```') ? '````' : '```'
  return `${fence}\n${text}\n${fence}`
}

export function getDefaultCopyFormat(block: ParsedBlockRow): CopyFormat {
  if (block.block_type === 'equation') {
    return extractLatexFromBlock(block).length > 0 ? 'latex' : 'plain'
  }
  if (block.block_type === 'table') {
    return 'table_markdown'
  }
  return 'plain'
}

export function formatBlockForCopy(
  block: ParsedBlockRow,
  format: CopyFormat,
  translation?: TranslateBlockResult,
): string {
  const text = (block.text ?? '').trim()

  switch (format) {
    case 'plain': {
      if (block.block_type === 'equation') {
        return block.latex?.trim() || text
      }
      if (block.block_type === 'table' && block.content_html) {
        const matrix = htmlTableToMatrix(block.content_html)
        if (matrix.length > 0) return matrixToTsv(matrix)
      }
      return text
    }

    case 'markdown': {
      if (block.block_type === 'doc_title') {
        return text ? `# ${text}` : ''
      }
      if (block.block_type === 'paragraph_title') {
        const level = Math.min(6, Math.max(2, Math.round(block.level ?? 2)))
        return text ? `${'#'.repeat(level)} ${text}` : ''
      }
      if (block.block_type === 'equation') {
        const latex = block.latex?.trim() ?? ''
        if (latex) return `$$\n${latex}\n$$`
        return text
      }
      if (block.block_type === 'table') {
        if (block.content_html) {
          const matrix = htmlTableToMatrix(block.content_html)
          if (matrix.length > 0) return matrixToGfmTable(matrix)
        }
        return text
      }
      if (
        block.block_type === 'code' ||
        block.block_type === 'code_body' ||
        block.block_type === 'algorithm_body'
      ) {
        return text ? formatCodeFence(text) : ''
      }
      if (block.block_type === 'image') {
        if (!text) return ''
        const imagePath = block.image_path?.trim()
        return imagePath ? `![${text}](${imagePath})` : text
      }
      return text
    }

    case 'latex': {
      return extractLatexFromBlock(block)
    }

    case 'table_markdown': {
      if (block.block_type !== 'table') return ''
      if (block.content_html) {
        const matrix = htmlTableToMatrix(block.content_html)
        if (matrix.length > 0) return matrixToGfmTable(matrix)
      }
      return text
    }

    case 'table_tsv': {
      if (block.block_type !== 'table') return ''
      if (block.content_html) {
        const matrix = htmlTableToMatrix(block.content_html)
        if (matrix.length > 0) return matrixToTsv(matrix)
      }
      return text
    }

    case 'table_html': {
      if (block.block_type !== 'table' || !block.content_html?.trim()) return ''
      return sanitizeHtml(block.content_html).trim()
    }

    case 'bilingual': {
      const translated = translation?.translated_text?.trim() ?? ''
      if (!translated) return ''
      const original = formatBlockForCopy(block, 'markdown')
      if (!original) return ''
      const quoted = translated
        .split(/\r?\n/)
        .map((line) => (line.trim() ? `> ${line.trim()}` : '>'))
        .join('\n')
      return `${original}\n\n${quoted}`
    }
  }
}

export function getAvailableCopyFormats(
  block: ParsedBlockRow,
  translation?: TranslateBlockResult,
): CopyFormatOption[] {
  const candidates: CopyFormat[] =
    block.block_type === 'equation'
      ? ['latex', 'markdown', 'plain', 'bilingual']
      : block.block_type === 'table'
        ? ['table_markdown', 'table_tsv', 'table_html', 'plain', 'bilingual']
        : ['plain', 'markdown', 'latex', 'bilingual']

  const available: CopyFormatOption[] = []
  for (const format of candidates) {
    if (formatBlockForCopy(block, format, translation).trim().length > 0) {
      available.push(BLOCK_FORMAT_META[format])
    }
  }
  return available
}

export function formatPageBlocksForCopy(
  blocks: ReadonlyArray<ParsedBlockRow>,
  format: CopyFormat,
  translations?: Record<string, TranslateBlockResult>,
): string {
  if (blocks.length === 0) return ''
  const sorted = [...blocks].sort((a, b) => a.block_index - b.block_index)

  if (format === 'bilingual') {
    const hasAnyTranslation = sorted.some(
      (b) => formatBlockForCopy(b, 'bilingual', translations?.[b.id]).trim().length > 0,
    )
    if (!hasAnyTranslation) return ''
    return sorted
      .map((b) => {
        const tr = translations?.[b.id]
        const bilingual = formatBlockForCopy(b, 'bilingual', tr)
        return bilingual || formatBlockForCopy(b, 'markdown')
      })
      .filter((s) => s.trim().length > 0)
      .join('\n\n')
  }

  if (format === 'table_markdown' || format === 'table_tsv' || format === 'table_html') {
    return sorted
      .filter((b) => b.block_type === 'table')
      .map((b) => formatBlockForCopy(b, format))
      .filter((s) => s.trim().length > 0)
      .join('\n\n')
  }

  return sorted
    .map((b) => formatBlockForCopy(b, format, translations?.[b.id]))
    .filter((s) => s.trim().length > 0)
    .join('\n\n')
}

export function getAvailablePageCopyFormats(
  blocks: ReadonlyArray<ParsedBlockRow>,
  translations?: Record<string, TranslateBlockResult>,
): CopyFormatOption[] {
  if (blocks.length === 0) return []
  return PAGE_FORMAT_OPTIONS.filter(
    (opt) => formatPageBlocksForCopy(blocks, opt.format, translations).trim().length > 0,
  )
}

/**
 * Copy non-empty text to clipboard with `navigator.clipboard.writeText` and
 * a DOM `execCommand('copy')` fallback for WebViews without Clipboard API access.
 */
export async function copyTextToClipboard(text: string): Promise<boolean> {
  if (!text || text.trim().length === 0) return false

  try {
    if (
      typeof navigator !== 'undefined' &&
      navigator.clipboard &&
      typeof navigator.clipboard.writeText === 'function'
    ) {
      await navigator.clipboard.writeText(text)
      return true
    }
  } catch {
    // Fall through to legacy selection copy fallback.
  }

  if (typeof document === 'undefined' || !document.body) return false
  let textarea: HTMLTextAreaElement | null = null
  try {
    textarea = document.createElement('textarea')
    textarea.value = text
    textarea.setAttribute('readonly', '')
    textarea.style.position = 'fixed'
    textarea.style.top = '-9999px'
    textarea.style.left = '-9999px'
    textarea.style.opacity = '0'
    document.body.appendChild(textarea)
    textarea.focus()
    textarea.select()
    return typeof document.execCommand === 'function' && document.execCommand('copy')
  } catch {
    return false
  } finally {
    if (textarea && textarea.parentNode) {
      textarea.parentNode.removeChild(textarea)
    }
  }
}

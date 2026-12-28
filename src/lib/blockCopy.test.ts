import { fireEvent, render, screen } from '@testing-library/react'
import { createElement } from 'react'
import { describe, expect, it, vi } from 'vitest'
import { ModelSourceSelector, PypiMirrorSelector } from '@/components/NetworkSourceControls'
import { Button } from '@/components/ui/button'
import { Popover, PopoverContent, PopoverTrigger } from '@/components/ui/popover'
import { Tooltip, TOOLTIP_DELAY_MS, TooltipProvider } from '@/components/ui/tooltip'
import {
  createDefaultServiceHubConfig,
  FALLBACK_MODELS,
  FALLBACK_PROVIDERS,
} from '@/features/settings/defaults'
import {
  copyTextToClipboard,
  formatBlockForCopy,
  formatPageBlocksForCopy,
  getAvailableCopyFormats,
  getAvailablePageCopyFormats,
  getDefaultCopyFormat,
  htmlTableToMatrix,
} from './blockCopy'
import { MODEL_SOURCE_META, SERVICE_HUB_COPY } from './copy'
import type { ParsedBlockRow, TranslateBlockResult } from './ipc'
import {
  ALL_CAPABILITIES,
  applyQuickRouteChoice,
  buildQuickRouteOptions,
  encodeRouteChoice,
  filterModelsForCapability,
  pickDefaultModelForCapability,
  syncCustomGatewayModelToRoutes,
  TRANSLATION_TARGET_LANGS,
} from './routing'

function makeBlock(overrides: Partial<ParsedBlockRow> = {}): ParsedBlockRow {
  return {
    id: 'blk-1',
    book_id: 'book-1',
    page_idx: 0,
    block_index: 0,
    block_type: 'text',
    bbox_json: '{"x0":0,"y0":0,"x1":1,"y1":0.1}',
    text: 'Default paragraph text.',
    tokenized_text: 'Default paragraph text.',
    content_html: null,
    latex: null,
    image_path: null,
    level: null,
    ...overrides,
  }
}

function makeTranslation(overrides: Partial<TranslateBlockResult> = {}): TranslateBlockResult {
  return {
    block_id: 'blk-1',
    source_text: 'Default paragraph text.',
    translated_text: '默认段落译文。',
    from_cache: false,
    shield_fallback: false,
    detected_source_lang: 'en',
    resolved_target_lang: 'zh-CN',
    ...overrides,
  }
}

describe('htmlTableToMatrix', () => {
  it('parses standard thead/tbody tables into a rectangular matrix', () => {
    const html = `
      <table>
        <thead><tr><th>Model</th><th>Score</th></tr></thead>
        <tbody><tr><td>Folio</td><td>98.5</td></tr></tbody>
      </table>
    `
    expect(htmlTableToMatrix(html)).toEqual([
      ['Model', 'Score'],
      ['Folio', '98.5'],
    ])
  })

  it('expands colspan and rowspan while keeping column alignment', () => {
    const html = `
      <table>
        <tr><th rowspan="2">Metric</th><th colspan="2">Benchmark</th></tr>
        <tr><th>Speed</th><th>Accuracy</th></tr>
        <tr><td>v1</td><td>12ms</td><td>99%</td></tr>
      </table>
    `
    expect(htmlTableToMatrix(html)).toEqual([
      ['Metric', 'Benchmark', ''],
      ['', 'Speed', 'Accuracy'],
      ['v1', '12ms', '99%'],
    ])
  })

  it('sanitizes XSS scripts and event handlers before parsing', () => {
    const dirty =
      '<table><tr><td onclick="alert(1)">Safe<script>alert(2)</script></td><td><img src="x" onerror="alert(3)">OK</td></tr></table>'
    expect(htmlTableToMatrix(dirty)).toEqual([['Safe', 'OK']])
  })

  it('clamps pathological colspan/rowspan to [1, 64] and caps columns at 512', () => {
    const hugeSpan =
      '<table><tr><td colspan="999999" rowspan="999999">A</td><td>B</td></tr><tr><td>C</td></tr></table>'
    const matrix = htmlTableToMatrix(hugeSpan)
    expect(matrix).toHaveLength(2)
    expect(matrix[0]).toHaveLength(65)
    expect(matrix[0][0]).toBe('A')
    expect(matrix[0][64]).toBe('B')
    expect(matrix[1][64]).toBe('C')

    const manyCols = `<table><tr>${'<td>x</td>'.repeat(600)}</tr></table>`
    const capped = htmlTableToMatrix(manyCols)
    expect(capped).toHaveLength(1)
    expect(capped[0]).toHaveLength(512)
  })

  it('returns empty array for non-table or all-empty HTML', () => {
    expect(htmlTableToMatrix('')).toEqual([])
    expect(htmlTableToMatrix('<p>not a table</p>')).toEqual([])
    expect(htmlTableToMatrix('<table><tr><td>   </td></tr></table>')).toEqual([])
  })
})

describe('formatBlockForCopy & getAvailableCopyFormats', () => {
  it('formats doc_title, paragraph_title, code, and prose blocks across plain/markdown/bilingual', () => {
    const docTitle = makeBlock({ block_type: 'doc_title', text: 'Attention Is All You Need' })
    expect(getDefaultCopyFormat(docTitle)).toBe('plain')
    expect(formatBlockForCopy(docTitle, 'plain')).toBe('Attention Is All You Need')
    expect(formatBlockForCopy(docTitle, 'markdown')).toBe('# Attention Is All You Need')

    const h3 = makeBlock({ block_type: 'paragraph_title', level: 3, text: 'Method' })
    expect(formatBlockForCopy(h3, 'markdown')).toBe('### Method')

    const clampedHeading = makeBlock({ block_type: 'paragraph_title', level: 9, text: 'Deep' })
    expect(formatBlockForCopy(clampedHeading, 'markdown')).toBe('###### Deep')

    const code = makeBlock({ block_type: 'code_body', text: 'fn main() {\n  println!("hi");\n}' })
    expect(formatBlockForCopy(code, 'markdown')).toBe('```\nfn main() {\n  println!("hi");\n}\n```')

    const tr = makeTranslation({ translated_text: '注意力就是一切。\n第二行译文。' })
    expect(formatBlockForCopy(docTitle, 'bilingual', tr)).toBe(
      '# Attention Is All You Need\n\n> 注意力就是一切。\n> 第二行译文。',
    )
  })

  it('formats equation blocks and extracts inline LaTeX while ignoring currency', () => {
    const eq = makeBlock({
      block_type: 'equation',
      text: 'E = mc^2',
      latex: '\\sum_{i=1}^n x_i',
    })
    expect(getDefaultCopyFormat(eq)).toBe('latex')
    expect(formatBlockForCopy(eq, 'latex')).toBe('\\sum_{i=1}^n x_i')
    expect(formatBlockForCopy(eq, 'plain')).toBe('\\sum_{i=1}^n x_i')
    expect(formatBlockForCopy(eq, 'markdown')).toBe('$$\n\\sum_{i=1}^n x_i\n$$')

    const inlineProse = makeBlock({
      block_type: 'text',
      text: '成本 $5-$10，其中 $E = mc^2$ 且 $$a^2 + b^2 = c^2$$。',
    })
    expect(formatBlockForCopy(inlineProse, 'latex')).toBe('E = mc^2\na^2 + b^2 = c^2')
    expect(getAvailableCopyFormats(inlineProse).map((o) => o.format)).toEqual([
      'plain',
      'markdown',
      'latex',
    ])

    const plainProse = makeBlock({ block_type: 'text', text: 'Price is $5-$10 only.' })
    expect(formatBlockForCopy(plainProse, 'latex')).toBe('')
    expect(getAvailableCopyFormats(plainProse).map((o) => o.format)).toEqual(['plain', 'markdown'])
  })

  it('formats tables as GFM Markdown (escaping pipes), TSV, sanitized HTML, and falls back on empty matrix', () => {
    const tableBlock = makeBlock({
      block_type: 'table',
      text: 'fallback table text',
      content_html:
        '<table><tr><th>A | B</th><th>Val</th></tr><tr><td>x\ty</td><td>1<script>bad()</script></td></tr></table>',
    })
    expect(getDefaultCopyFormat(tableBlock)).toBe('table_markdown')
    expect(formatBlockForCopy(tableBlock, 'table_markdown')).toBe(
      '| A \\| B | Val |\n| --- | --- |\n| x y | 1 |',
    )
    expect(formatBlockForCopy(tableBlock, 'markdown')).toBe(
      '| A \\| B | Val |\n| --- | --- |\n| x y | 1 |',
    )
    expect(formatBlockForCopy(tableBlock, 'table_tsv')).toBe('A | B\tVal\nx y\t1')
    expect(formatBlockForCopy(tableBlock, 'plain')).toBe('A | B\tVal\nx y\t1')
    const safeHtml = formatBlockForCopy(tableBlock, 'table_html')
    expect(safeHtml).toContain('<table>')
    expect(safeHtml).not.toContain('<script')
    expect(getAvailableCopyFormats(tableBlock).map((o) => o.format)).toEqual([
      'table_markdown',
      'table_tsv',
      'table_html',
      'plain',
    ])

    const malformedTable = makeBlock({
      block_type: 'table',
      text: 'Fallback plain text',
      content_html: '<table><tr><td>  </td></tr></table>',
    })
    expect(formatBlockForCopy(malformedTable, 'plain')).toBe('Fallback plain text')
    expect(formatBlockForCopy(malformedTable, 'markdown')).toBe('Fallback plain text')
    expect(formatBlockForCopy(malformedTable, 'table_markdown')).toBe('Fallback plain text')
    expect(formatBlockForCopy(malformedTable, 'table_tsv')).toBe('Fallback plain text')
  })

  it('filters out empty blocks, image-only flash equations, and captionless image blocks', () => {
    const flashEq = makeBlock({
      block_type: 'equation',
      text: '',
      latex: null,
      image_path: 'imgs/eq0.png',
    })
    expect(getAvailableCopyFormats(flashEq)).toEqual([])

    const captionlessImage = makeBlock({
      block_type: 'image',
      text: '   ',
      image_path: 'imgs/fig1.png',
    })
    expect(getAvailableCopyFormats(captionlessImage)).toEqual([])

    const captionedImage = makeBlock({
      block_type: 'image',
      text: '图 1：系统架构',
      image_path: 'imgs/fig1.png',
    })
    expect(formatBlockForCopy(captionedImage, 'plain')).toBe('图 1：系统架构')
    expect(formatBlockForCopy(captionedImage, 'markdown')).toBe('![图 1：系统架构](imgs/fig1.png)')
    expect(getAvailableCopyFormats(captionedImage).map((o) => o.format)).toEqual([
      'plain',
      'markdown',
    ])
  })
})

describe('formatPageBlocksForCopy & getAvailablePageCopyFormats', () => {
  it('sorts blocks by block_index and exports markdown, plain, latex, tables, and bilingual formats', () => {
    const blocks: ParsedBlockRow[] = [
      makeBlock({
        id: 'b3',
        block_index: 2,
        block_type: 'table',
        text: 't',
        content_html: '<table><tr><th>K</th><th>V</th></tr><tr><td>a</td><td>1</td></tr></table>',
      }),
      makeBlock({
        id: 'b1',
        block_index: 0,
        block_type: 'doc_title',
        text: 'Title',
      }),
      makeBlock({
        id: 'b2',
        block_index: 1,
        block_type: 'equation',
        text: 'x^2',
        latex: 'x^2 + y^2 = 1',
      }),
      makeBlock({
        id: 'b4',
        block_index: 3,
        block_type: 'image',
        text: '',
        image_path: 'imgs/empty.png',
      }),
    ]

    const translations: Record<string, TranslateBlockResult> = {
      b1: makeTranslation({ block_id: 'b1', translated_text: '标题' }),
    }

    expect(formatPageBlocksForCopy(blocks, 'markdown')).toBe(
      '# Title\n\n$$\nx^2 + y^2 = 1\n$$\n\n| K | V |\n| --- | --- |\n| a | 1 |',
    )
    expect(formatPageBlocksForCopy(blocks, 'plain')).toBe('Title\n\nx^2 + y^2 = 1\n\nK\tV\na\t1')
    expect(formatPageBlocksForCopy(blocks, 'latex')).toBe('x^2 + y^2 = 1')
    expect(formatPageBlocksForCopy(blocks, 'table_markdown')).toBe(
      '| K | V |\n| --- | --- |\n| a | 1 |',
    )
    expect(formatPageBlocksForCopy(blocks, 'table_tsv')).toBe('K\tV\na\t1')
    expect(formatPageBlocksForCopy(blocks, 'bilingual', translations)).toBe(
      '# Title\n\n> 标题\n\n$$\nx^2 + y^2 = 1\n$$\n\n| K | V |\n| --- | --- |\n| a | 1 |',
    )
    expect(formatPageBlocksForCopy(blocks, 'bilingual', {})).toBe('')

    expect(getAvailablePageCopyFormats(blocks, translations).map((o) => o.format)).toEqual([
      'markdown',
      'plain',
      'latex',
      'table_markdown',
      'table_tsv',
      'bilingual',
    ])
    expect(getAvailablePageCopyFormats(blocks, {}).map((o) => o.format)).toEqual([
      'markdown',
      'plain',
      'latex',
      'table_markdown',
      'table_tsv',
    ])
  })
})

describe('copyTextToClipboard', () => {
  it('refuses to copy empty or whitespace-only strings', async () => {
    const writeText = vi.fn().mockResolvedValue(undefined)
    Object.defineProperty(navigator, 'clipboard', {
      value: { writeText },
      configurable: true,
    })

    expect(await copyTextToClipboard('')).toBe(false)
    expect(await copyTextToClipboard('   \n\t  ')).toBe(false)
    expect(writeText).not.toHaveBeenCalled()
  })

  it('writes non-empty text via navigator.clipboard.writeText', async () => {
    const writeText = vi.fn().mockResolvedValue(undefined)
    Object.defineProperty(navigator, 'clipboard', {
      value: { writeText },
      configurable: true,
    })

    expect(await copyTextToClipboard('E = mc^2')).toBe(true)
    expect(writeText).toHaveBeenCalledWith('E = mc^2')
  })

  it('falls back to document.execCommand when clipboard API rejects', async () => {
    const writeText = vi.fn().mockRejectedValue(new Error('denied'))
    Object.defineProperty(navigator, 'clipboard', {
      value: { writeText },
      configurable: true,
    })
    const execCommand = vi.fn().mockReturnValue(true)
    Object.defineProperty(document, 'execCommand', {
      value: execCommand,
      configurable: true,
    })

    expect(await copyTextToClipboard('fallback text')).toBe(true)
    expect(execCommand).toHaveBeenCalledWith('copy')
  })
})

describe('routing pure helpers', () => {
  it('exposes all 8 capabilities and 10 translation target languages starting with auto', () => {
    expect(ALL_CAPABILITIES).toEqual([
      'ocr',
      'chat',
      'vision_qa',
      'translation',
      'embedding',
      'reranker',
      'dictionary',
      'postprocess',
    ])
    expect(TRANSLATION_TARGET_LANGS[0]).toEqual({
      value: 'auto',
      label: '自动（中↔英）',
      shortLabel: '中↔英',
    })
    expect(TRANSLATION_TARGET_LANGS.map((l) => l.value)).toEqual([
      'auto',
      'zh-CN',
      'zh-TW',
      'en',
      'ja',
      'ko',
      'fr',
      'de',
      'es',
      'ru',
    ])
  })

  it('filters models by capability and honors provider override default_model', () => {
    const dashscope = FALLBACK_PROVIDERS.find((p) => p.id === 'dashscope')!
    expect(filterModelsForCapability(dashscope.default_models, 'ocr')).toEqual([
      'qwen3.5-ocr',
      'qwen-vl-ocr-2025-11-20',
    ])
    expect(filterModelsForCapability(dashscope.default_models, 'embedding')).toEqual([
      'qwen3.7-text-embedding',
      'text-embedding-v4',
    ])
    expect(filterModelsForCapability(dashscope.default_models, 'reranker')).toEqual([
      'qwen3.7-text-rerank',
      'qwen3-rerank',
    ])

    const customLocal = FALLBACK_PROVIDERS.find((p) => p.id === 'custom_local')!
    expect(
      pickDefaultModelForCapability(customLocal, 'chat', { default_model: 'my-qwen-32b' }),
    ).toBe('my-qwen-32b')
    expect(
      pickDefaultModelForCapability(customLocal, 'chat', { default_model: 'text-embedding-3-small' }),
    ).toBeNull()
  })

  it('builds quick route options with google_translate_free first for cloud translation and honors offlineLock', () => {
    const translationOpts = buildQuickRouteOptions('translation', FALLBACK_PROVIDERS, false)
    const cloudOpts = translationOpts.filter((o) => o.target === 'cloud')
    expect(cloudOpts[0]?.value).toBe('cloud:google_translate_free')
    expect(cloudOpts.every((o) => !o.disabled)).toBe(true)
    expect(translationOpts.some((o) => o.value === 'follow_chat')).toBe(true)
    expect(translationOpts[translationOpts.length - 1]?.value).toBe('disabled')

    const offlineOpts = buildQuickRouteOptions('translation', FALLBACK_PROVIDERS, true)
    expect(offlineOpts.filter((o) => o.target === 'cloud').every((o) => o.disabled)).toBe(true)
    expect(offlineOpts.filter((o) => o.target === 'local').every((o) => !o.disabled)).toBe(true)

    const chatOpts = buildQuickRouteOptions('chat', FALLBACK_PROVIDERS, false)
    expect(chatOpts.some((o) => o.value === 'follow_chat')).toBe(false)
  })

  it('applies quick route choices across all capabilities and encodes choices consistently', () => {
    const base = createDefaultServiceHubConfig('hybrid_fast')
    base.default_parse_tier = 'advanced'
    base.provider_overrides = {
      custom_local: { base_url: 'http://127.0.0.1:1234/v1', default_model: 'qwen-local' },
    }

    const withGoogle = applyQuickRouteChoice(
      base,
      'translation',
      'cloud:google_translate_free',
      FALLBACK_PROVIDERS,
    )
    expect(withGoogle.preset).toBe('custom')
    const trRoute = withGoogle.routes.find((r) => r.capability === 'translation')
    expect(trRoute?.provider_id).toBe('google_translate_free')
    expect(trRoute?.model_id).toBe('google-gtx')
    expect(encodeRouteChoice(trRoute)).toBe('cloud:google_translate_free')

    const withCustomChat = applyQuickRouteChoice(
      withGoogle,
      'chat',
      'local:custom_local',
      FALLBACK_PROVIDERS,
    )
    const chatRoute = withCustomChat.routes.find((r) => r.capability === 'chat')
    expect(chatRoute?.model_id).toBe('qwen-local')
    expect(encodeRouteChoice(chatRoute)).toBe('local:custom_local')

    const withMineru = applyQuickRouteChoice(
      withCustomChat,
      'ocr',
      'local:mineru_local',
      FALLBACK_PROVIDERS,
    )
    expect(withMineru.routes.find((r) => r.capability === 'ocr')?.model_id).toBe(
      'MinerU-4.5-advanced',
    )

    const offlineBase = createDefaultServiceHubConfig('local_offline')
    const blockedCloud = applyQuickRouteChoice(
      offlineBase,
      'translation',
      'cloud:google_translate_free',
      FALLBACK_PROVIDERS,
    )
    expect(blockedCloud).toBe(offlineBase)
  })

  it('syncs custom gateway default_model to matching routes without overwriting explicit route overrides', () => {
    const base = createDefaultServiceHubConfig('hybrid_fast')
    base.routes = base.routes.map((r) => {
      if (r.capability === 'chat') {
        return { ...r, enabled: true, target: 'local', provider_id: 'custom_local', model_id: null }
      }
      if (r.capability === 'translation') {
        return {
          ...r,
          enabled: true,
          target: 'local',
          provider_id: 'custom_local',
          model_id: 'old-model',
        }
      }
      if (r.capability === 'postprocess') {
        return {
          ...r,
          enabled: true,
          target: 'local',
          provider_id: 'custom_local',
          model_id: 'pinned-other-model',
        }
      }
      return r
    })

    const synced = syncCustomGatewayModelToRoutes(base, 'custom_local', 'old-model', 'new-model')
    expect(synced.provider_overrides?.custom_local?.default_model).toBe('new-model')
    expect(synced.routes.find((r) => r.capability === 'chat')?.model_id).toBe('new-model')
    expect(synced.routes.find((r) => r.capability === 'translation')?.model_id).toBe('new-model')
    expect(synced.routes.find((r) => r.capability === 'postprocess')?.model_id).toBe(
      'pinned-other-model',
    )
  })
})

describe('M2 design tokens, tooltip delay, 3-source order & defaults', () => {
  it('sets TOOLTIP_DELAY_MS strictly faster than 250ms baseline and <= 300ms', () => {
    expect(TOOLTIP_DELAY_MS).toBe(120)
    expect(TOOLTIP_DELAY_MS).toBeLessThan(250)
    expect(TOOLTIP_DELAY_MS).toBeLessThanOrEqual(300)
  })

  it('orders MODEL_SOURCE_META strictly as Hugging Face -> hf-mirror -> ModelScope and defaults to huggingface', () => {
    expect(MODEL_SOURCE_META.map((m) => m.label)).toEqual([
      'Hugging Face',
      'hf-mirror',
      'ModelScope',
    ])
    const cfg = createDefaultServiceHubConfig('hybrid_fast')
    expect(cfg.model_source).toBe('huggingface')
    expect(cfg.translation_target_lang).toBe('auto')
    expect(FALLBACK_MODELS.every((m) => m.resolved_sample_url?.startsWith('https://huggingface.co/'))).toBe(true)
    expect(FALLBACK_MODELS.every((m) => m.mirror_env[0]?.[1] === 'huggingface')).toBe(true)
  })

  it('includes google_translate_free in FALLBACK_PROVIDERS (30 total) with requires_api_key=false', () => {
    expect(FALLBACK_PROVIDERS).toHaveLength(30)
    const google = FALLBACK_PROVIDERS.find((p) => p.id === 'google_translate_free')
    expect(google).toBeDefined()
    expect(google?.protocol).toBe('google_translate_free')
    expect(google?.requires_api_key).toBe(false)
    expect(google?.secret_key_id).toBeNull()
    expect(google?.capabilities).toEqual(['translation'])
    expect(google?.default_models).toEqual(['google-gtx'])
  })

  it('renders strictly 3 source buttons even when includeLocal is passed, and shows gentle hint for legacy local value', () => {
    const onChange = vi.fn()
    render(
      createElement(ModelSourceSelector, {
        value: 'local',
        onChange,
        includeLocal: true,
        testIdPrefix: 'src',
      }),
    )
    const buttons = screen.getAllByRole('button')
    expect(buttons.map((b) => b.textContent)).toEqual([
      'Hugging Face',
      'hf-mirror',
      'ModelScope',
    ])
    expect(screen.getByTestId('legacy-local-source-hint')).toHaveTextContent(
      SERVICE_HUB_COPY.legacyLocalSourceHint,
    )
  })

  it('sets aria-pressed accurately on ModelSourceSelector and PypiMirrorSelector', () => {
    const onSrc = vi.fn()
    const onMirror = vi.fn()
    const { rerender } = render(
      createElement(ModelSourceSelector, {
        value: 'huggingface',
        onChange: onSrc,
        testIdPrefix: 'src',
      }),
    )
    expect(screen.getByTestId('src-huggingface')).toHaveAttribute('aria-pressed', 'true')
    expect(screen.getByTestId('src-hf_mirror')).toHaveAttribute('aria-pressed', 'false')
    expect(screen.getByTestId('src-modelscope')).toHaveAttribute('aria-pressed', 'false')

    rerender(
      createElement(PypiMirrorSelector, {
        value: 'tsinghua',
        onChange: onMirror,
        testIdPrefix: 'pypi',
      }),
    )
    expect(screen.getByTestId('pypi-aliyun')).toHaveAttribute('aria-pressed', 'false')
    expect(screen.getByTestId('pypi-tsinghua')).toHaveAttribute('aria-pressed', 'true')
    expect(screen.getByTestId('pypi-official')).toHaveAttribute('aria-pressed', 'false')
  })

  it('renders Button variant="selected" with selected-state tokens and preserves PopoverTrigger inside Tooltip', () => {
    render(
      createElement(TooltipProvider, {
        children: createElement(
          'div',
          null,
          createElement(Button, { variant: 'selected' }, '已选中'),
          createElement(Tooltip, {
            content: '   ',
            children: createElement('button', { type: 'button' }, '无提示'),
          }),
          createElement(Tooltip, {
            content: '已禁用提示',
            disabled: true,
            children: createElement('button', { type: 'button' }, '禁用提示'),
          }),
          createElement(
            Popover,
            null,
            createElement(Tooltip, {
              content: '历史对话',
              side: 'bottom',
              children: createElement(PopoverTrigger, {
                render: createElement(Button, { type: 'button' }, '打开面板'),
              }),
            }),
            createElement(PopoverContent, null, '历史对话列表'),
          ),
        ),
      }),
    )

    const selBtn = screen.getByRole('button', { name: '已选中' })
    expect(selBtn.className).toContain('border-selected-border')
    expect(selBtn.className).toContain('bg-selected-bg')
    expect(selBtn.className).toContain('text-selected-ink')

    // Empty / disabled Tooltip renders children directly without Trigger wrapper
    expect(screen.getByRole('button', { name: '无提示' }).parentElement?.tagName).toBe('DIV')
    expect(screen.getByRole('button', { name: '禁用提示' }).parentElement?.tagName).toBe('DIV')

    // PopoverTrigger nested inside Tooltip keeps click & ref intact
    fireEvent.click(screen.getByRole('button', { name: '打开面板' }))
    expect(screen.getByText('历史对话列表')).toBeInTheDocument()
  })
})

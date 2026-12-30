import { fireEvent, render, screen, waitFor } from '@testing-library/react'
import { describe, expect, it, vi } from 'vitest'
import { CompanionPanel } from '@/features/companion/CompanionPanel'
import { ExcerptsView } from '@/features/excerpts/ExcerptsView'
import { LibraryView } from '@/features/library/LibraryView'
import { DictPopover } from '@/features/reader/DictPopover'
import { EpubSandbox } from '@/features/reader/EpubSandbox'
import { OriginalPdfPane } from '@/features/reader/OriginalPdfPane'
import {
  clampCompanionWidth,
  COMPANION_WIDTH_STORAGE_KEY,
  DEFAULT_COMPANION_WIDTH,
  MIN_COMPANION_WIDTH,
  ReaderView,
  resolveFormulaUpgradeTier,
} from '@/features/reader/ReaderView'
import { ReflowPane, resolveBlockImageUrl } from '@/features/reader/ReflowPane'
import { BANNED_COPY_WORDS, EXCLUDED_SCOPE_TERMS } from '@/test/copyPolicies'
import type { BookRecord, ExcerptRecord, ReaderTypography } from '@/lib/ipc'
import { getOcrEngineDescriptor } from '@/lib/ocrEngines'

const sampleBook: BookRecord = {
  id: 'bk_1',
  title: 'Attention Is All You Need',
  authors_json: '[]',
  file_path: '/tmp/a.pdf',
  file_sha256: 'abc',
  file_format: 'pdf',
  page_count: 15,
  last_page_idx: 2,
  parse_tier: 'standard',
  parse_mode: 'auto',
  engine_id: 'mineru_local',
  added_at: 1,
  updated_at: 1,
}

const defaultTypography: ReaderTypography = {
  font_family: 'sans',
  font_size_px: 16,
  line_height: 1.75,
  measure_ch: 68,
  preload_pages: 2,
  original_dark_invert: false,
  view_mode: 'split',
}

describe('Phase 2-4 Reader, Companion, Excerpts, EPUB & Dict flows', () => {
  it('LibraryView filters books, handles page_count=0 cleanly, confirms delete, and opens selected book', () => {
    const onOpen = vi.fn()
    const onDelete = vi.fn()
    const unparsedBook: BookRecord = { ...sampleBook, id: 'bk_0', title: 'Draft Paper', page_count: 0, last_page_idx: 0 }
    const epubBook: BookRecord = {
      ...sampleBook,
      id: 'bk_epub',
      title: 'folio-fixture',
      file_format: 'epub',
      page_count: 2,
      last_page_idx: 0,
      parse_tier: 'flash',
    }
    render(
      <LibraryView
        books={[sampleBook, unparsedBook, epubBook]}
        activeBookId={null}
        desktopConnected={false}
        onImport={vi.fn()}
        onOpenBook={onOpen}
        onDeleteBook={onDelete}
        onOpenSettings={vi.fn()}
      />,
    )
    expect(screen.getByTestId('book-card-bk_0')).toHaveTextContent('—')
    expect(screen.getByTestId('book-card-bk_epub')).toHaveTextContent('第 1 / 2 章')
    expect(screen.queryByText('已索引')).not.toBeInTheDocument()
    expect(screen.queryByText('预览·待精排')).not.toBeInTheDocument()

    fireEvent.change(screen.getByRole('searchbox', { name: '搜索资源库' }), {
      target: { value: 'Attention' },
    })
    fireEvent.click(screen.getByRole('button', { name: '打开阅读' }))
    expect(onOpen).toHaveBeenCalledWith(sampleBook)

    fireEvent.click(screen.getByRole('button', { name: `移除 ${sampleBook.title}` }))
    expect(onDelete).not.toHaveBeenCalled()
    expect(screen.getByText('确认移除文档？')).toBeInTheDocument()
    fireEvent.click(screen.getByRole('button', { name: '移除文档' }))
    expect(onDelete).toHaveBeenCalledWith(sampleBook.id)
  })

  it('ReflowPane image URL includes encoded bookId prefix', () => {
    expect(resolveBlockImageUrl('bk 1', '/images/page_0_equation_5.webp')).toBe(
      'folio://localhost/bk%201/images/page_0_equation_5.webp',
    )
  })

  it('ReaderView shows empty unparsed page state instead of leaking other pages', () => {
    render(
      <ReaderView
        book={sampleBook}
        pageIdx={3}
        blocks={[
          {
            id: 'b_p0',
            book_id: 'bk_1',
            page_idx: 0,
            block_index: 0,
            block_type: 'text',
            bbox_json: '{"x0":0.1,"y0":0.1,"x1":0.9,"y1":0.2}',
            text: 'Page 0 only text',
            tokenized_text: 'Page 0 only text',
          },
        ]}
        toc={[]}
        excerpts={[]}
        snapshots={[]}
        nativePdfAvailable={false}
        fileUrl={null}
        translations={{}}
        bilingualEnabled={false}
        typography={defaultTypography}
        companionOpen={false}
        activeBlockId={null}
        dictState={{ open: false, query: '', loading: false, result: null, error: null }}
        onChangePage={vi.fn()}
        onSelectBlock={vi.fn()}
        onToggleBilingual={vi.fn()}
        onTypographyChange={vi.fn()}
        onToggleCompanion={vi.fn()}
        onReparsePage={vi.fn()}
        onRequestTranslateVisible={vi.fn()}
        onAskSelection={vi.fn()}
        onSaveExcerptSelection={vi.fn()}
        onLookupWord={vi.fn()}
        onCloseDict={vi.fn()}
        onExplainWordWithCompanion={vi.fn()}
        onJumpToExcerpt={vi.fn()}
        onBackToLibrary={vi.fn()}
      />,
    )
    expect(screen.getByTestId('reflow-empty-page')).toBeInTheDocument()
    expect(screen.queryByText('Page 0 only text')).not.toBeInTheDocument()
  })

  it('EPUB reflow renders the sandboxed chapter instead of flattened title text', () => {
    const epubBook: BookRecord = { ...sampleBook, id: 'bk_epub', title: 'folio-fixture', file_format: 'epub', page_count: 2 }
    const excerpt: ExcerptRecord = { id: 'exc-epub', book_id: epubBook.id, page_idx: 1, bbox_json: '{}', quote_text: '章节摘录', note_text: '', color: 'amber', created_at: 1, updated_at: 1 }
    const onJumpToExcerpt = vi.fn()
    render(
      <ReaderView
        book={epubBook}
        pageIdx={0}
        blocks={[
          {
            id: 'b_epub',
            book_id: 'bk_epub',
            page_idx: 0,
            block_index: 0,
            block_type: 'paragraph',
            bbox_json: '{"x0":0,"y0":0,"x1":1,"y1":1}',
            text: '第一章 第一章 本地阅读',
            tokenized_text: '第一章 第一章 本地阅读',
          },
        ]}
        toc={[]}
        excerpts={[excerpt]}
        snapshots={[]}
        nativePdfAvailable={false}
        fileUrl={null}
        epubHtml="<h1>第一章</h1><p>本地阅读</p>"
        translations={{}}
        bilingualEnabled={false}
        typography={{ ...defaultTypography, view_mode: 'reflow' }}
        companionOpen={false}
        activeBlockId={null}
        dictState={{ open: false, query: '', loading: false, result: null, error: null }}
        onChangePage={vi.fn()}
        onSelectBlock={vi.fn()}
        onToggleBilingual={vi.fn()}
        onTypographyChange={vi.fn()}
        onToggleCompanion={vi.fn()}
        onReparsePage={vi.fn()}
        onRequestTranslateVisible={vi.fn()}
        onAskSelection={vi.fn()}
        onSaveExcerptSelection={vi.fn()}
        onLookupWord={vi.fn()}
        onCloseDict={vi.fn()}
        onExplainWordWithCompanion={vi.fn()}
        onJumpToExcerpt={onJumpToExcerpt}
        onBackToLibrary={vi.fn()}
      />,
    )
    const iframe = screen.getByTestId('epub-sandbox-iframe')
    expect(iframe.getAttribute('srcdoc') ?? '').toContain('本地阅读')
    expect(screen.queryByText('第一章 第一章 本地阅读')).not.toBeInTheDocument()
    expect(screen.getByText('已索引')).toBeInTheDocument()
    expect(screen.queryByText('flash')).not.toBeInTheDocument()
    // B14: EPUB hides split/PiP view-mode buttons and bilingual toggle
    expect(screen.queryByTestId('view-mode-split')).not.toBeInTheDocument()
    expect(screen.queryByRole('button', { name: '切换双语对照' })).not.toBeInTheDocument()
    expect(screen.getByRole('textbox', { name: '当前章节' })).toHaveValue('1')
    fireEvent.click(screen.getByRole('button', { name: '切换目录与摘录抽屉' }))
    fireEvent.click(screen.getByRole('tab', { name: '摘录 (1)' }))
    const excerptButton = screen.getByRole('button', { name: /章节摘录.*第 2 章/ })
    fireEvent.click(excerptButton)
    expect(onJumpToExcerpt).toHaveBeenCalledWith(excerpt)
  })

  it('EpubSandbox isolates untrusted content without allow-same-origin and adapts to light theme', () => {
    render(
      <EpubSandbox
        title="Test EPUB"
        theme="light"
        chapterHtml="<p>Hello</p><script>alert(1)</script>"
      />,
    )
    const iframe = screen.getByTestId('epub-sandbox-iframe')
    expect(iframe.getAttribute('sandbox')).toBe('allow-scripts')
    expect(iframe.getAttribute('sandbox')).not.toContain('allow-same-origin')
    const srcDoc = iframe.getAttribute('srcdoc') ?? ''
    expect(srcDoc).not.toContain('<script>alert(1)</script>')
    expect(srcDoc).toContain('#ffffff')
    expect(srcDoc).not.toContain('#faf8f4')
  })

  it('DictPopover exposes manual companion fallback, uses theme-aware prose, and closes on Escape', () => {
    const onExplain = vi.fn()
    const onClose = vi.fn()
    const props = { query: 'attention', result: null, onClose, onExplainWithCompanion: onExplain }
    const { rerender } = render(<DictPopover {...props} loading />)
    expect(screen.getByRole('status')).toHaveTextContent('正在查词…')
    expect(screen.queryByRole('button', { name: '用伴读解释' })).not.toBeInTheDocument()

    rerender(<DictPopover {...props} loading={false} />)
    expect(screen.getByText('本地词典未找到释义。')).toBeInTheDocument()
    fireEvent.click(screen.getByRole('button', { name: '用伴读解释' }))
    expect(onExplain).toHaveBeenCalledWith('attention')

    fireEvent.keyDown(document, { key: 'Escape' })
    expect(onClose).toHaveBeenCalledTimes(1)
  })

  it('CompanionPanel renders GFM Markdown, KaTeX math, real bookTitle, and validated [n] citation chips', () => {
    const onJump = vi.fn()
    const cite = {
      ref_id: 1,
      block_id: 'b1',
      book_id: 'bk_1',
      page_idx: 3,
      snippet: 'Scaled Dot-Product Attention',
      bbox_json: '{"x0":0.1,"y0":0.2,"x1":0.9,"y1":0.4}',
      score: 0.9,
    }
    const { container } = render(
      <CompanionPanel
        bookTitle="Attention Is All You Need"
        messages={[
          {
            id: 'm1',
            role: 'assistant',
            content: '核心公式 $E = mc^2$ 见[1]，忽略伪编号[9]。见[手册][manual]。\n\n| 指标 | 值 |\n| --- | --- |\n| BLEU | 28.4 |\n\n[manual]: https://example.com/manual',
            citations: [cite],
            invalid_refs: [9],
          },
        ]}
        loading={false}
        error={null}
        attachedSelection={null}
        attachedRegionLabel={null}
        onClearSelection={vi.fn()}
        onSend={vi.fn()}
        onJumpToCitation={onJump}
      />,
    )
    expect(screen.getByText('Attention Is All You Need')).toBeInTheDocument()
    expect(container.querySelector('.katex')).not.toBeNull()
    expect(screen.getByText('BLEU')).toBeInTheDocument()
    expect(screen.getByRole('link', { name: '手册' })).toHaveAttribute('href', 'https://example.com/manual')
    expect(screen.queryByTestId('citation-chip-9')).not.toBeInTheDocument()
    const citation = screen.getByRole('button', { name: '[1]' })
    expect(citation).toBe(screen.getByTestId('citation-chip-1'))
    fireEvent.click(citation)
    expect(onJump).toHaveBeenCalledWith(cite)

    const text = container.textContent ?? ''
    for (const banned of BANNED_COPY_WORDS) expect(text).not.toContain(banned)
    for (const excluded of EXCLUDED_SCOPE_TERMS) expect(text).not.toContain(excluded)
  })

  it('distinguishes an unread readiness result from disabled or offline chat', () => {
    const props = { bookTitle: null, messages: [], loading: false, error: null, attachedSelection: null,
      attachedRegionLabel: null, onClearSelection: vi.fn(), onSend: vi.fn(), onJumpToCitation: vi.fn() }
    const route = { capability: 'chat', enabled: true, target: 'cloud', provider_id: 'anthropic', model_id: null, fallback_policy: 'never_escalate_to_cloud' } as const
    const { rerender } = render(<CompanionPanel {...props} chatRoute={route} modelConfigured={null} />)
    expect(screen.getByText('问答状态未检测')).toBeVisible()
    rerender(<CompanionPanel {...props} chatRoute={route} modelConfigured={false} offlineLock />)
    expect(screen.getByText('离线锁限制云端问答')).toBeVisible()
    rerender(<CompanionPanel {...props} chatRoute={{ ...route, enabled: false }} modelConfigured={false} />)
    expect(screen.getByText('问答路由已关闭')).toBeVisible()
  })

  it('keeps the companion draft on Shift+Enter and IME confirmation, then sends it once on Enter', () => {
    const onSend = vi.fn()
    render(
      <CompanionPanel bookTitle={sampleBook.title} messages={[]} loading={false} error={null}
        attachedSelection={null} attachedRegionLabel={null} onClearSelection={vi.fn()}
        onSend={onSend} onJumpToCitation={vi.fn()} />,
    )
    const input = screen.getByRole('textbox', { name: '伴读提问输入' })
    fireEvent.change(input, { target: { value: ' 请解释这段话 ' } })
    for (const event of [{ shiftKey: true }, { isComposing: true }, { keyCode: 229 }]) {
      expect(fireEvent.keyDown(input, { key: 'Enter', ...event })).toBe(true)
      expect(onSend).not.toHaveBeenCalled()
      expect(input).toHaveValue(' 请解释这段话 ')
    }
    expect(fireEvent.keyDown(input, { key: 'Enter' })).toBe(false)
    expect(onSend.mock.calls).toEqual([['请解释这段话', 'default']])
    expect(input).toHaveValue('')
    expect(screen.getByRole('button', { name: '发送问题' })).toBeDisabled()
  })

  it('ExcerptsView supports inline note editing, jump, and delete confirmation', () => {
    const onJump = vi.fn()
    const onSaveNote = vi.fn()
    const onDelete = vi.fn()
    const exc: ExcerptRecord = {
      id: 'e1',
      book_id: 'bk_1',
      page_idx: 4,
      block_id: 'b4',
      bbox_json: '{"x0":0.1,"y0":0.2,"x1":0.9,"y1":0.3}',
      quote_text: 'Transformer 抛弃了循环结构。',
      note_text: '关键结论',
      color: 'amber',
      created_at: 1,
      updated_at: 1,
    }
    render(
      <ExcerptsView
        excerpts={[exc]}
        books={[sampleBook]}
        onJumpToExcerpt={onJump}
        onSaveNote={onSaveNote}
        onDeleteExcerpt={onDelete}
        onExportMarkdown={vi.fn()}
        onOpenReader={vi.fn()}
      />,
    )
    fireEvent.click(screen.getByRole('button', { name: '定位原文' }))
    expect(onJump).toHaveBeenCalledWith(exc)

    fireEvent.click(screen.getByRole('button', { name: '编辑备注' }))
    fireEvent.change(screen.getByRole('textbox', { name: '摘录备注输入' }), {
      target: { value: '补充备注内容' },
    })
    fireEvent.click(screen.getByRole('button', { name: '保存备注' }))
    expect(onSaveNote).toHaveBeenCalledWith(exc, '补充备注内容')

    fireEvent.click(screen.getByRole('button', { name: '删除摘录' }))
    expect(onDelete).not.toHaveBeenCalled()
    expect(screen.getByText('确认删除摘录？')).toBeInTheDocument()
    fireEvent.click(screen.getByRole('button', { name: '删除摘录' }))
    expect(onDelete).toHaveBeenCalledWith('e1')
  })

  it('renders flash-tier equation blocks with image_path and no latex using original image + upgrade button (P0-5)', () => {
    const origOffsetHeight = Object.getOwnPropertyDescriptor(HTMLElement.prototype, 'offsetHeight')
    const origClientHeight = Object.getOwnPropertyDescriptor(HTMLElement.prototype, 'clientHeight')
    Object.defineProperty(HTMLElement.prototype, 'offsetHeight', { configurable: true, value: 800 })
    Object.defineProperty(HTMLElement.prototype, 'clientHeight', { configurable: true, value: 800 })
    const rectSpy = vi.spyOn(HTMLElement.prototype, 'getBoundingClientRect').mockReturnValue({
      x: 0,
      y: 0,
      width: 640,
      height: 800,
      top: 0,
      left: 0,
      bottom: 800,
      right: 640,
      toJSON: () => {},
    })
    const onUpgrade = vi.fn()
    try {
      render(
        <ReflowPane
          bookId="bk_1"
          blocks={[
            {
              id: 'eq_flash_1',
              book_id: 'bk_1',
              page_idx: 2,
              block_index: 0,
              block_type: 'equation',
              bbox_json: '{"x0":0.1,"y0":0.2,"x1":0.9,"y1":0.35}',
              text: '',
              tokenized_text: '',
              latex: null,
              image_path: 'images/page_2_eq_0.webp',
            },
          ]}
          activeBlockId={null}
          bilingualEnabled={false}
          translations={{}}
          fontFamily="sans"
          fontSizePx={16}
          lineHeight={1.75}
          measureCh={68}
          onSelectBlock={vi.fn()}
          onUpgradeAdvanced={onUpgrade}
        />,
      )
      expect(screen.getByTestId('formula-image-only')).toBeInTheDocument()
      expect(screen.getByText('公式原图')).toBeInTheDocument()
      expect(screen.queryByText(/解析失败/)).not.toBeInTheDocument()
      const img = screen.getByRole('img', { name: '第 3 页公式原图' })
      expect(img.getAttribute('src')).toBe('folio://localhost/bk_1/images/page_2_eq_0.webp')
      fireEvent.click(screen.getByRole('button', { name: '升档重排' }))
      expect(onUpgrade).toHaveBeenCalledWith(2)
    } finally {
      if (origOffsetHeight) Object.defineProperty(HTMLElement.prototype, 'offsetHeight', origOffsetHeight)
      else delete (HTMLElement.prototype as unknown as Record<string, unknown>).offsetHeight
      if (origClientHeight) Object.defineProperty(HTMLElement.prototype, 'clientHeight', origClientHeight)
      else delete (HTMLElement.prototype as unknown as Record<string, unknown>).clientHeight
      rectSpy.mockRestore()
    }
  })

  it('renders a single EpubSandbox in split and pip modes without double rendering (P1-3)', () => {
    const epubBook: BookRecord = {
      ...sampleBook,
      id: 'bk_epub_split',
      title: 'Split EPUB',
      file_format: 'epub',
      page_count: 3,
      parse_tier: 'flash',
    }
    const baseProps = {
      book: epubBook,
      pageIdx: 0,
      blocks: [],
      toc: [],
      excerpts: [],
      snapshots: [],
      nativePdfAvailable: false,
      fileUrl: null,
      epubHtml: '<h1>Chapter 1</h1><p>EPUB body</p>',
      translations: {},
      bilingualEnabled: false,
      companionOpen: false,
      activeBlockId: null,
      dictState: { open: false, query: '', loading: false, result: null, error: null },
      onChangePage: vi.fn(),
      onSelectBlock: vi.fn(),
      onToggleBilingual: vi.fn(),
      onTypographyChange: vi.fn(),
      onToggleCompanion: vi.fn(),
      onReparsePage: vi.fn(),
      onRequestTranslateVisible: vi.fn(),
      onAskSelection: vi.fn(),
      onSaveExcerptSelection: vi.fn(),
      onLookupWord: vi.fn(),
      onCloseDict: vi.fn(),
      onExplainWordWithCompanion: vi.fn(),
      onJumpToExcerpt: vi.fn(),
      onBackToLibrary: vi.fn(),
    }

    const { rerender } = render(
      <ReaderView {...baseProps} typography={{ ...defaultTypography, view_mode: 'split' }} />,
    )
    expect(screen.getAllByTestId('epub-sandbox-iframe')).toHaveLength(1)

    rerender(<ReaderView {...baseProps} typography={{ ...defaultTypography, view_mode: 'pip' }} />)
    expect(screen.getAllByTestId('epub-sandbox-iframe')).toHaveLength(1)
  })

  it('shows reading progress without legacy technical badges in the library', () => {
    const legacyBook: BookRecord = { ...sampleBook, id: 'bk_legacy', parse_tier: 'xhigh' }
    render(
      <LibraryView
        books={[legacyBook]}
        activeBookId={null}
        desktopConnected={false}
        onImport={vi.fn()}
        onOpenBook={vi.fn()}
        onDeleteBook={vi.fn()}
        onOpenSettings={vi.fn()}
      />,
    )
    expect(screen.getByText('第 3 / 15 页')).toBeInTheDocument()
    expect(screen.queryByText('advanced')).not.toBeInTheDocument()
    expect(screen.queryByText('xhigh')).not.toBeInTheDocument()
  })

  it('OriginalPdfPane native macOS hot path renders folio://tile image and bbox overlays without canvas fallback', () => {
    const onSelect = vi.fn()
    const block = {
      id: 'b_native_0',
      book_id: 'bk_1',
      page_idx: 1,
      block_index: 0,
      block_type: 'text',
      bbox_json: '{"x0":0.1,"y0":0.2,"x1":0.8,"y1":0.3}',
      text: 'Native PDF block',
      tokenized_text: 'Native PDF block',
    }
    const { container } = render(
      <OriginalPdfPane
        bookId="bk_1"
        pageIdx={1}
        scale={1.4}
        darkInvert={false}
        nativePdfAvailable
        blocks={[block]}
        activeBlockId="b_native_0"
        onSelectBlock={onSelect}
      />,
    )
    const img = screen.getByRole('img', { name: '第 2 页原版' })
    expect(img.getAttribute('src')).toContain('folio://tile/bk_1/1?scale=1.4&dark=0')
    expect(container.querySelector('canvas')).toBeNull()
    fireEvent.click(screen.getByRole('button', { name: '定位块 1' }))
    expect(onSelect).toHaveBeenCalledWith(block)
  })

  it('computes formula upgrade tier from current tier and packChoice instead of hardcoding advanced (B15)', () => {
    expect(resolveFormulaUpgradeTier('flash', 'small_only')).toBe('basic')
    expect(resolveFormulaUpgradeTier('basic', 'small_only')).toBe('basic')
    expect(resolveFormulaUpgradeTier('flash', 'recommended')).toBe('standard')
    expect(resolveFormulaUpgradeTier('basic', 'recommended')).toBe('standard')
    expect(resolveFormulaUpgradeTier('standard', 'recommended')).toBe('advanced')
    expect(resolveFormulaUpgradeTier('advanced', 'recommended')).toBe('advanced')
  })

  it('ExcerptsView exports with bookFilter scope and disables export when filtered book has zero excerpts (B7)', async () => {
    const onExport = vi.fn()
    const otherBook: BookRecord = { ...sampleBook, id: 'bk_2', title: 'Empty Book' }
    const exc: ExcerptRecord = {
      id: 'e_scope',
      book_id: 'bk_1',
      page_idx: 0,
      block_id: 'b0',
      bbox_json: '{"x0":0.1,"y0":0.1,"x1":0.9,"y1":0.2}',
      quote_text: 'Scoped excerpt quote',
      note_text: '',
      color: 'amber',
      created_at: 1,
      updated_at: 1,
    }
    render(
      <ExcerptsView
        excerpts={[exc]}
        books={[sampleBook, otherBook]}
        onJumpToExcerpt={vi.fn()}
        onDeleteExcerpt={vi.fn()}
        onExportMarkdown={onExport}
        onOpenReader={vi.fn()}
      />,
    )
    const exportBtn = screen.getByTestId('export-excerpts-btn')
    expect(exportBtn).toHaveTextContent('导出全部 Markdown')
    fireEvent.click(exportBtn)
    expect(onExport).toHaveBeenCalledWith(null)

    const selectBook = async (label: string) => {
      const trigger = screen.getByRole('combobox', { name: '按文档筛选摘录' })
      fireEvent.click(trigger)
      const opt = await screen.findByRole('option', { name: label })
      fireEvent.pointerDown(opt)
      fireEvent.mouseDown(opt)
      fireEvent.pointerUp(opt)
      fireEvent.mouseUp(opt)
      fireEvent.click(opt)
    }

    // Filter to bk_1 -> exports only bk_1
    await selectBook(sampleBook.title)
    await waitFor(() => {
      expect(exportBtn).toHaveTextContent('导出当前文档 Markdown')
    })
    expect(exportBtn).not.toBeDisabled()
    fireEvent.click(exportBtn)
    expect(onExport).toHaveBeenCalledWith('bk_1')

    // Filter to bk_2 (0 excerpts) -> export button disabled and clear empty copy
    await selectBook(otherBook.title)
    await waitFor(() => {
      expect(exportBtn).toBeDisabled()
    })
    expect(screen.getByText('当前文档暂无摘录。')).toBeInTheDocument()
  })

  it('ReaderView syncs selectedTier on book switch and hides PDF-only controls for image books (U4)', async () => {
    const imgBook: BookRecord = {
      ...sampleBook,
      id: 'bk_img',
      title: 'Scan Page',
      file_format: 'png',
      page_count: 1,
      parse_tier: 'basic',
    }
    const onReparse = vi.fn()
    const baseProps = {
      pageIdx: 0,
      blocks: [],
      toc: [],
      excerpts: [],
      snapshots: [],
      nativePdfAvailable: false,
      fileUrl: 'folio://localhost/bk_img/source.png',
      translations: {},
      bilingualEnabled: false,
      typography: defaultTypography,
      companionOpen: false,
      activeBlockId: null,
      dictState: { open: false, query: '', loading: false, result: null, error: null },
      onChangePage: vi.fn(),
      onSelectBlock: vi.fn(),
      onToggleBilingual: vi.fn(),
      onTypographyChange: vi.fn(),
      onToggleCompanion: vi.fn(),
      onReparsePage: onReparse,
      onRequestTranslateVisible: vi.fn(),
      onAskSelection: vi.fn(),
      onSaveExcerptSelection: vi.fn(),
      onLookupWord: vi.fn(),
      onCloseDict: vi.fn(),
      onExplainWordWithCompanion: vi.fn(),
      onJumpToExcerpt: vi.fn(),
      onBackToLibrary: vi.fn(),
    }

    const { rerender } = render(<ReaderView {...baseProps} book={{ ...sampleBook, parse_tier: 'flash' }} />)
    fireEvent.click(screen.getByTestId('reader-more-trigger'))
    fireEvent.click(await screen.findByRole('button', { name: '重排当前页' }))
    expect(onReparse).toHaveBeenLastCalledWith('flash')
    expect(screen.getByText('原版缩放')).toBeInTheDocument()
    expect(screen.getAllByRole('slider')).toHaveLength(3)
    expect(screen.queryByRole('slider', { name: '预载页数' })).not.toBeInTheDocument()
    fireEvent.change(screen.getByRole('slider', { name: '字号' }), { target: { value: '18' } })
    expect(baseProps.onTypographyChange).toHaveBeenLastCalledWith({ font_size_px: 18 })
    fireEvent.click(screen.getByRole('button', { name: '衬线' }))
    expect(baseProps.onTypographyChange).toHaveBeenLastCalledWith({ font_family: 'serif' })

    rerender(<ReaderView {...baseProps} book={imgBook} />)
    await waitFor(() => {
      expect(screen.queryByText('原版缩放')).not.toBeInTheDocument()
    })
    fireEvent.click(screen.getByRole('button', { name: '重排当前页' }))
    expect(onReparse).toHaveBeenLastCalledWith('basic')
  })

  it('ReflowPane skips onSelectBlock when user finishes a text selection drag (U5)', () => {
    const origOffsetHeight = Object.getOwnPropertyDescriptor(HTMLElement.prototype, 'offsetHeight')
    const origClientHeight = Object.getOwnPropertyDescriptor(HTMLElement.prototype, 'clientHeight')
    Object.defineProperty(HTMLElement.prototype, 'offsetHeight', { configurable: true, value: 800 })
    Object.defineProperty(HTMLElement.prototype, 'clientHeight', { configurable: true, value: 800 })
    const rectSpy = vi.spyOn(HTMLElement.prototype, 'getBoundingClientRect').mockReturnValue({
      x: 0,
      y: 0,
      width: 640,
      height: 800,
      top: 0,
      left: 0,
      bottom: 800,
      right: 640,
      toJSON: () => {},
    })
    const onSelect = vi.fn()
    const selSpy = vi
      .spyOn(window, 'getSelection')
      .mockReturnValue({ toString: () => 'selected phrase' } as Selection)
    try {
      render(
        <ReflowPane
          bookId="bk_1"
          blocks={[
            {
              id: 'blk_sel',
              book_id: 'bk_1',
              page_idx: 0,
              block_index: 0,
              block_type: 'text',
              bbox_json: '{"x0":0.1,"y0":0.1,"x1":0.9,"y1":0.2}',
              text: 'Selectable paragraph text',
              tokenized_text: 'Selectable paragraph text',
            },
          ]}
          activeBlockId={null}
          bilingualEnabled={false}
          translations={{}}
          fontFamily="sans"
          fontSizePx={16}
          lineHeight={1.75}
          measureCh={68}
          onSelectBlock={onSelect}
          onUpgradeAdvanced={vi.fn()}
        />,
      )
      fireEvent.click(screen.getByTestId('reflow-block-blk_sel'))
      expect(onSelect).not.toHaveBeenCalled()
    } finally {
      selSpy.mockRestore()
      if (origOffsetHeight) Object.defineProperty(HTMLElement.prototype, 'offsetHeight', origOffsetHeight)
      else delete (HTMLElement.prototype as unknown as Record<string, unknown>).offsetHeight
      if (origClientHeight) Object.defineProperty(HTMLElement.prototype, 'clientHeight', origClientHeight)
      else delete (HTMLElement.prototype as unknown as Record<string, unknown>).clientHeight
      rectSpy.mockRestore()
    }
  })

  it('supports per-block 1-click quick copy with stopPropagation and portal format menu in ReflowPane (R1.7)', async () => {
    const origOffsetHeight = Object.getOwnPropertyDescriptor(HTMLElement.prototype, 'offsetHeight')
    const origClientHeight = Object.getOwnPropertyDescriptor(HTMLElement.prototype, 'clientHeight')
    Object.defineProperty(HTMLElement.prototype, 'offsetHeight', { configurable: true, value: 800 })
    Object.defineProperty(HTMLElement.prototype, 'clientHeight', { configurable: true, value: 800 })
    const rectSpy = vi.spyOn(HTMLElement.prototype, 'getBoundingClientRect').mockReturnValue({
      x: 0,
      y: 0,
      width: 640,
      height: 800,
      top: 0,
      left: 0,
      bottom: 800,
      right: 640,
      toJSON: () => {},
    })
    const writeText = vi.fn().mockResolvedValue(undefined)
    Object.defineProperty(navigator, 'clipboard', {
      configurable: true,
      value: { writeText },
    })
    const onSelect = vi.fn()
    const onTextSelection = vi.fn()

    try {
      render(
        <ReflowPane
          bookId="bk_1"
          blocks={[
            {
              id: 'blk_eq',
              book_id: 'bk_1',
              page_idx: 0,
              block_index: 0,
              block_type: 'equation',
              bbox_json: '{"x0":0.1,"y0":0.05,"x1":0.9,"y1":0.15}',
              text: '',
              tokenized_text: '',
              latex: 'E = mc^2',
            },
            {
              id: 'blk_tbl',
              book_id: 'bk_1',
              page_idx: 0,
              block_index: 1,
              block_type: 'table',
              bbox_json: '{"x0":0.1,"y0":0.2,"x1":0.9,"y1":0.4}',
              text: '',
              tokenized_text: '',
              content_html:
                '<table><thead><tr><th>Model</th><th>BLEU</th></tr></thead><tbody><tr><td>Base</td><td>27.3</td></tr></tbody></table>',
            },
          ]}
          activeBlockId="blk_eq"
          bilingualEnabled={false}
          translations={{}}
          fontFamily="sans"
          fontSizePx={16}
          lineHeight={1.75}
          measureCh={68}
          onSelectBlock={onSelect}
          onUpgradeAdvanced={vi.fn()}
          onTextSelection={onTextSelection}
        />,
      )

      // 1-click primary quick copy on equation copies raw LaTeX without selecting block
      const quickCopyEq = screen.getByTestId('quick-copy-blk_eq')
      fireEvent.pointerDown(quickCopyEq)
      fireEvent.mouseUp(quickCopyEq)
      fireEvent.click(quickCopyEq)
      await waitFor(() => {
        expect(writeText).toHaveBeenCalledWith('E = mc^2')
      })
      expect(onSelect).not.toHaveBeenCalled()
      expect(onTextSelection).not.toHaveBeenCalled()

      // Portal Popover menu on table copies TSV cleanly without triggering block select
      fireEvent.click(screen.getByTestId('copy-menu-blk_tbl'))
      const tsvOpt = await screen.findByTestId('copy-option-blk_tbl-table_tsv')
      fireEvent.click(tsvOpt)
      await waitFor(() => {
        expect(writeText).toHaveBeenLastCalledWith('Model\tBLEU\nBase\t27.3')
      })
      expect(onSelect).not.toHaveBeenCalled()
    } finally {
      if (origOffsetHeight) Object.defineProperty(HTMLElement.prototype, 'offsetHeight', origOffsetHeight)
      else delete (HTMLElement.prototype as unknown as Record<string, unknown>).offsetHeight
      if (origClientHeight) Object.defineProperty(HTMLElement.prototype, 'clientHeight', origClientHeight)
      else delete (HTMLElement.prototype as unknown as Record<string, unknown>).clientHeight
      rectSpy.mockRestore()
    }
  })

  it('supports page copy popover and selection bar copy formats in ReaderView (R1.7)', async () => {
    const origOffsetHeight = Object.getOwnPropertyDescriptor(HTMLElement.prototype, 'offsetHeight')
    const origClientHeight = Object.getOwnPropertyDescriptor(HTMLElement.prototype, 'clientHeight')
    Object.defineProperty(HTMLElement.prototype, 'offsetHeight', { configurable: true, value: 800 })
    Object.defineProperty(HTMLElement.prototype, 'clientHeight', { configurable: true, value: 800 })
    const rectSpy = vi.spyOn(HTMLElement.prototype, 'getBoundingClientRect').mockReturnValue({
      x: 0,
      y: 0,
      width: 1200,
      height: 800,
      top: 0,
      left: 0,
      bottom: 800,
      right: 1200,
      toJSON: () => {},
    })
    const writeText = vi.fn().mockResolvedValue(undefined)
    Object.defineProperty(navigator, 'clipboard', {
      configurable: true,
      value: { writeText },
    })
    const selSpy = vi
      .spyOn(window, 'getSelection')
      .mockReturnValue({ toString: () => 'Attention mechanism' } as Selection)

    const blocks = [
      {
        id: 'b_title',
        book_id: 'bk_1',
        page_idx: 0,
        block_index: 0,
        block_type: 'doc_title',
        bbox_json: '{"x0":0.1,"y0":0.05,"x1":0.9,"y1":0.12}',
        text: 'Attention mechanism',
        tokenized_text: 'Attention mechanism',
      },
      {
        id: 'b_eq',
        book_id: 'bk_1',
        page_idx: 0,
        block_index: 1,
        block_type: 'equation',
        bbox_json: '{"x0":0.1,"y0":0.15,"x1":0.9,"y1":0.25}',
        text: '',
        tokenized_text: '',
        latex: '\\alpha = \\beta',
      },
    ]
    const translations = {
      b_title: {
        block_id: 'b_title',
        source_text: 'Attention mechanism',
        translated_text: '注意力机制',
        from_cache: false,
        shield_fallback: false,
      },
    }

    try {
      render(
        <ReaderView
          book={sampleBook}
          pageIdx={0}
          blocks={blocks}
          toc={[]}
          excerpts={[]}
          snapshots={[]}
          nativePdfAvailable={false}
          fileUrl={null}
          translations={translations}
          bilingualEnabled
          typography={{ ...defaultTypography, view_mode: 'reflow' }}
          companionOpen={false}
          activeBlockId={null}
          dictState={{ open: false, query: '', loading: false, result: null, error: null }}
          onChangePage={vi.fn()}
          onSelectBlock={vi.fn()}
          onToggleBilingual={vi.fn()}
          onTypographyChange={vi.fn()}
          onToggleCompanion={vi.fn()}
          onReparsePage={vi.fn()}
          onRequestTranslateVisible={vi.fn()}
          onAskSelection={vi.fn()}
          onSaveExcerptSelection={vi.fn()}
          onLookupWord={vi.fn()}
          onCloseDict={vi.fn()}
          onExplainWordWithCompanion={vi.fn()}
          onJumpToExcerpt={vi.fn()}
          onBackToLibrary={vi.fn()}
        />,
      )

      // Page copy popover offers plain, markdown, bilingual, and latex
      fireEvent.click(screen.getByTestId('page-copy-trigger'))
      fireEvent.click(await screen.findByTestId('page-copy-markdown'))
      await waitFor(() => {
        expect(writeText).toHaveBeenCalledWith('# Attention mechanism\n\n$$\n\\alpha = \\beta\n$$')
      })

      // Selection floating bar offers copy plain, markdown, and bilingual
      fireEvent.mouseUp(screen.getByTestId('reflow-block-b_title'))
      expect(await screen.findByTestId('ask-on-select-bar')).toBeInTheDocument()
      fireEvent.click(screen.getByTestId('selection-copy-bilingual'))
      await waitFor(() => {
        expect(writeText).toHaveBeenLastCalledWith('Attention mechanism\n\n注意力机制')
      })
    } finally {
      selSpy.mockRestore()
      if (origOffsetHeight) Object.defineProperty(HTMLElement.prototype, 'offsetHeight', origOffsetHeight)
      else delete (HTMLElement.prototype as unknown as Record<string, unknown>).offsetHeight
      if (origClientHeight) Object.defineProperty(HTMLElement.prototype, 'clientHeight', origClientHeight)
      else delete (HTMLElement.prototype as unknown as Record<string, unknown>).clientHeight
      rectSpy.mockRestore()
    }
  })

  it('clamps and drags companion pane width via pointer, keyboard, and double-click reset (R1.7)', () => {
    window.localStorage.removeItem(COMPANION_WIDTH_STORAGE_KEY)
    // Pure helper bounds checks
    expect(clampCompanionWidth(100, 1280, false)).toBe(MIN_COMPANION_WIDTH)
    expect(clampCompanionWidth(900, 1280, false)).toBe(720)
    // With 960px container and TOC drawer open (256px) + min main (320px) => max 384px
    expect(clampCompanionWidth(600, 960, true)).toBe(384)
    expect(clampCompanionWidth(Number.NaN, 1280, false)).toBe(DEFAULT_COMPANION_WIDTH)

    const rectSpy = vi.spyOn(HTMLElement.prototype, 'getBoundingClientRect').mockReturnValue({
      x: 0,
      y: 0,
      width: 1280,
      height: 800,
      top: 0,
      left: 0,
      bottom: 800,
      right: 1280,
      toJSON: () => {},
    })

    try {
      render(
        <ReaderView
          book={sampleBook}
          pageIdx={0}
          blocks={[]}
          toc={[]}
          excerpts={[]}
          snapshots={[]}
          nativePdfAvailable={false}
          fileUrl={null}
          translations={{}}
          bilingualEnabled={false}
          typography={{ ...defaultTypography, view_mode: 'reflow' }}
          companionOpen
          companionSlot={<div data-testid="mock-companion-slot">Companion</div>}
          activeBlockId={null}
          dictState={{ open: false, query: '', loading: false, result: null, error: null }}
          onChangePage={vi.fn()}
          onSelectBlock={vi.fn()}
          onToggleBilingual={vi.fn()}
          onTypographyChange={vi.fn()}
          onToggleCompanion={vi.fn()}
          onReparsePage={vi.fn()}
          onRequestTranslateVisible={vi.fn()}
          onAskSelection={vi.fn()}
          onSaveExcerptSelection={vi.fn()}
          onLookupWord={vi.fn()}
          onCloseDict={vi.fn()}
          onExplainWordWithCompanion={vi.fn()}
          onJumpToExcerpt={vi.fn()}
          onBackToLibrary={vi.fn()}
        />,
      )

      const handle = screen.getByTestId('companion-resize-handle')
      const sidebar = screen.getByTestId('companion-sidebar')
      expect(handle).toHaveAttribute('role', 'separator')
      expect(handle).toHaveAttribute('aria-valuenow', String(DEFAULT_COMPANION_WIDTH))
      expect(sidebar.style.width).toBe(`${DEFAULT_COMPANION_WIDTH}px`)

      // Drag left by 80px -> widens to 420px
      fireEvent.pointerDown(handle, { clientX: 800 })
      fireEvent.pointerMove(window, { clientX: 720 })
      fireEvent.pointerUp(window)
      expect(sidebar.style.width).toBe('420px')
      expect(window.localStorage.getItem(COMPANION_WIDTH_STORAGE_KEY)).toBe('420')

      // Keyboard ArrowLeft (+24) -> 444px, ArrowRight (-24) -> 420px, Home -> 260px
      fireEvent.keyDown(handle, { key: 'ArrowLeft' })
      expect(sidebar.style.width).toBe('444px')
      fireEvent.keyDown(handle, { key: 'ArrowRight' })
      expect(sidebar.style.width).toBe('420px')
      fireEvent.keyDown(handle, { key: 'Home' })
      expect(sidebar.style.width).toBe(`${MIN_COMPANION_WIDTH}px`)

      // Double-click resets to DEFAULT_COMPANION_WIDTH (340px)
      fireEvent.doubleClick(handle)
      expect(sidebar.style.width).toBe(`${DEFAULT_COMPANION_WIDTH}px`)
      expect(window.localStorage.getItem(COMPANION_WIDTH_STORAGE_KEY)).toBe(
        String(DEFAULT_COMPANION_WIDTH),
      )
    } finally {
      window.localStorage.removeItem(COMPANION_WIDTH_STORAGE_KEY)
      rectSpy.mockRestore()
    }
  })

  it('re-triggers translation immediately when target language or translationRouteKey changes (R1.8)', async () => {
    const origOffsetHeight = Object.getOwnPropertyDescriptor(HTMLElement.prototype, 'offsetHeight')
    const origClientHeight = Object.getOwnPropertyDescriptor(HTMLElement.prototype, 'clientHeight')
    Object.defineProperty(HTMLElement.prototype, 'offsetHeight', { configurable: true, value: 800 })
    Object.defineProperty(HTMLElement.prototype, 'clientHeight', { configurable: true, value: 800 })
    const rectSpy = vi.spyOn(HTMLElement.prototype, 'getBoundingClientRect').mockReturnValue({
      x: 0,
      y: 0,
      width: 1100,
      height: 800,
      top: 0,
      left: 0,
      bottom: 800,
      right: 1100,
      toJSON: () => {},
    })
    const onTranslate = vi.fn().mockResolvedValue(true)
    const onLangChange = vi.fn()
    const blocks = [
      {
        id: 'blk_tr_1',
        book_id: 'bk_1',
        page_idx: 0,
        block_index: 0,
        block_type: 'text',
        bbox_json: '{"x0":0.1,"y0":0.1,"x1":0.9,"y1":0.2}',
        text: 'Self-attention connects all positions.',
        tokenized_text: 'Self-attention connects all positions.',
      },
    ]

    const baseProps = {
      book: sampleBook,
      pageIdx: 0,
      blocks,
      toc: [],
      excerpts: [],
      snapshots: [],
      nativePdfAvailable: false,
      fileUrl: null,
      translations: {},
      bilingualEnabled: true,
      typography: { ...defaultTypography, view_mode: 'reflow' as const },
      companionOpen: false,
      activeBlockId: null,
      dictState: { open: false, query: '', loading: false, result: null, error: null },
      onChangePage: vi.fn(),
      onSelectBlock: vi.fn(),
      onToggleBilingual: vi.fn(),
      onTranslationTargetLangChange: onLangChange,
      onTypographyChange: vi.fn(),
      onToggleCompanion: vi.fn(),
      onReparsePage: vi.fn(),
      onRequestTranslateVisible: onTranslate,
      onAskSelection: vi.fn(),
      onSaveExcerptSelection: vi.fn(),
      onLookupWord: vi.fn(),
      onCloseDict: vi.fn(),
      onExplainWordWithCompanion: vi.fn(),
      onJumpToExcerpt: vi.fn(),
      onBackToLibrary: vi.fn(),
    }

    try {
      const { rerender } = render(
        <ReaderView
          {...baseProps}
          translationTargetLang="auto"
          translationRouteKey="1:cloud:google_translate:google-translate-free::v0"
        />,
      )

      await waitFor(() => {
        expect(onTranslate).toHaveBeenCalledTimes(1)
      })

      // Select 日本語 from toolbar target-language selector
      fireEvent.click(screen.getByTestId('reader-translation-target-lang'))
      const jaOpt = await screen.findByRole('option', { name: '日本語' })
      fireEvent.pointerDown(jaOpt)
      fireEvent.mouseDown(jaOpt)
      fireEvent.pointerUp(jaOpt)
      fireEvent.mouseUp(jaOpt)
      fireEvent.click(jaOpt)
      expect(onLangChange).toHaveBeenCalledWith('ja')

      // Rerender with updated target lang -> ReflowPane clears requestedTranslateRef and re-translates immediately
      rerender(
        <ReaderView
          {...baseProps}
          translationTargetLang="ja"
          translationRouteKey="1:cloud:google_translate:google-translate-free::v0"
        />,
      )
      await waitFor(() => {
        expect(onTranslate).toHaveBeenCalledTimes(2)
      })

      // Rerender with updated translationRouteKey (e.g. switched provider via QuickRoutingPopover) -> re-translates immediately
      rerender(
        <ReaderView
          {...baseProps}
          translationTargetLang="ja"
          translationRouteKey="1:cloud:deepseek:deepseek-flash::v1"
        />,
      )
      await waitFor(() => {
        expect(onTranslate).toHaveBeenCalledTimes(3)
      })
    } finally {
      if (origOffsetHeight) Object.defineProperty(HTMLElement.prototype, 'offsetHeight', origOffsetHeight)
      else delete (HTMLElement.prototype as unknown as Record<string, unknown>).offsetHeight
      if (origClientHeight) Object.defineProperty(HTMLElement.prototype, 'clientHeight', origClientHeight)
      else delete (HTMLElement.prototype as unknown as Record<string, unknown>).clientHeight
      rectSpy.mockRestore()
    }
  })

  it('transitions ReaderView cleanly between book=null and non-null book without violating React Rules of Hooks', () => {
    const consoleErr = vi.spyOn(console, 'error').mockImplementation(() => {})
    const sharedProps = {
      pageIdx: 0,
      blocks: [],
      toc: [],
      excerpts: [],
      snapshots: [],
      nativePdfAvailable: false,
      fileUrl: null,
      translations: {},
      bilingualEnabled: false,
      typography: { ...defaultTypography, view_mode: 'reflow' as const },
      companionOpen: false,
      activeBlockId: null,
      dictState: { open: false, query: '', loading: false, result: null, error: null },
      onChangePage: vi.fn(),
      onSelectBlock: vi.fn(),
      onToggleBilingual: vi.fn(),
      onTypographyChange: vi.fn(),
      onToggleCompanion: vi.fn(),
      onReparsePage: vi.fn(),
      onRequestTranslateVisible: vi.fn(),
      onAskSelection: vi.fn(),
      onSaveExcerptSelection: vi.fn(),
      onLookupWord: vi.fn(),
      onCloseDict: vi.fn(),
      onExplainWordWithCompanion: vi.fn(),
      onJumpToExcerpt: vi.fn(),
      onBackToLibrary: vi.fn(),
    }

    try {
      const { rerender } = render(<ReaderView {...sharedProps} book={null} />)
      expect(screen.getByText('当前无打开文档')).toBeInTheDocument()

      rerender(<ReaderView {...sharedProps} book={sampleBook} />)
      expect(screen.getByText(sampleBook.title)).toBeInTheDocument()

      rerender(<ReaderView {...sharedProps} book={null} />)
      expect(screen.getByText('当前无打开文档')).toBeInTheDocument()

      const hookErrors = consoleErr.mock.calls.filter((args) =>
        args.some((a) => typeof a === 'string' && /hook/i.test(a)),
      )
      expect(hookErrors).toEqual([])
    } finally {
      consoleErr.mockRestore()
    }
  })

  it('copies only the highlighted substring when clicking selection-copy-markdown on table and equation blocks', async () => {
    const origOffsetHeight = Object.getOwnPropertyDescriptor(HTMLElement.prototype, 'offsetHeight')
    const origClientHeight = Object.getOwnPropertyDescriptor(HTMLElement.prototype, 'clientHeight')
    Object.defineProperty(HTMLElement.prototype, 'offsetHeight', { configurable: true, value: 800 })
    Object.defineProperty(HTMLElement.prototype, 'clientHeight', { configurable: true, value: 800 })
    const rectSpy = vi.spyOn(HTMLElement.prototype, 'getBoundingClientRect').mockReturnValue({
      x: 0,
      y: 0,
      width: 1200,
      height: 800,
      top: 0,
      left: 0,
      bottom: 800,
      right: 1200,
      toJSON: () => {},
    })
    const writeText = vi.fn().mockResolvedValue(undefined)
    Object.defineProperty(navigator, 'clipboard', {
      configurable: true,
      value: { writeText },
    })

    let activeSelection = 'R1C1'
    const selSpy = vi
      .spyOn(window, 'getSelection')
      .mockImplementation(() => ({ toString: () => activeSelection }) as Selection)

    const blocks = [
      {
        id: 'b_tbl_sel',
        book_id: 'bk_1',
        page_idx: 0,
        block_index: 0,
        block_type: 'table',
        bbox_json: '{"x0":0.1,"y0":0.05,"x1":0.9,"y1":0.2}',
        text: 'R1C1 R1C2',
        tokenized_text: 'R1C1 R1C2',
        content_html: '<table><tr><td>R1C1</td><td>R1C2</td></tr></table>',
      },
      {
        id: 'b_eq_sel',
        book_id: 'bk_1',
        page_idx: 0,
        block_index: 1,
        block_type: 'equation',
        bbox_json: '{"x0":0.1,"y0":0.25,"x1":0.9,"y1":0.35}',
        text: 'a+b=c',
        tokenized_text: 'a+b=c',
        latex: 'a + b = c',
      },
    ]

    try {
      render(
        <ReaderView
          book={sampleBook}
          pageIdx={0}
          blocks={blocks}
          toc={[]}
          excerpts={[]}
          snapshots={[]}
          nativePdfAvailable={false}
          fileUrl={null}
          translations={{}}
          bilingualEnabled={false}
          typography={{ ...defaultTypography, view_mode: 'reflow' }}
          companionOpen={false}
          activeBlockId={null}
          dictState={{ open: false, query: '', loading: false, result: null, error: null }}
          onChangePage={vi.fn()}
          onSelectBlock={vi.fn()}
          onToggleBilingual={vi.fn()}
          onTypographyChange={vi.fn()}
          onToggleCompanion={vi.fn()}
          onReparsePage={vi.fn()}
          onRequestTranslateVisible={vi.fn()}
          onAskSelection={vi.fn()}
          onSaveExcerptSelection={vi.fn()}
          onLookupWord={vi.fn()}
          onCloseDict={vi.fn()}
          onExplainWordWithCompanion={vi.fn()}
          onJumpToExcerpt={vi.fn()}
          onBackToLibrary={vi.fn()}
        />,
      )

      // Table selection copies only highlighted substring "R1C1" (NOT full markdown table)
      fireEvent.mouseUp(screen.getByTestId('reflow-block-b_tbl_sel'))
      fireEvent.click(await screen.findByTestId('selection-copy-markdown'))
      await waitFor(() => {
        expect(writeText).toHaveBeenLastCalledWith('R1C1')
      })

      // Equation selection copies only highlighted substring "a+b" (NOT full $$ a + b = c $$ block)
      activeSelection = 'a+b'
      fireEvent.mouseUp(screen.getByTestId('reflow-block-b_eq_sel'))
      fireEvent.click(await screen.findByTestId('selection-copy-markdown'))
      await waitFor(() => {
        expect(writeText).toHaveBeenLastCalledWith('a+b')
      })
    } finally {
      selSpy.mockRestore()
      if (origOffsetHeight) Object.defineProperty(HTMLElement.prototype, 'offsetHeight', origOffsetHeight)
      else delete (HTMLElement.prototype as unknown as Record<string, unknown>).offsetHeight
      if (origClientHeight) Object.defineProperty(HTMLElement.prototype, 'clientHeight', origClientHeight)
      else delete (HTMLElement.prototype as unknown as Record<string, unknown>).clientHeight
      rectSpy.mockRestore()
    }
  })

  it('ignores non-primary mouse buttons on companion resize handle', () => {
    window.localStorage.removeItem(COMPANION_WIDTH_STORAGE_KEY)
    render(
      <ReaderView
        book={sampleBook}
        pageIdx={0}
        blocks={[]}
        toc={[]}
        excerpts={[]}
        snapshots={[]}
        nativePdfAvailable={false}
        fileUrl={null}
        translations={{}}
        bilingualEnabled={false}
        typography={{ ...defaultTypography, view_mode: 'reflow' }}
        companionOpen
        companionSlot={<div>Companion</div>}
        activeBlockId={null}
        dictState={{ open: false, query: '', loading: false, result: null, error: null }}
        onChangePage={vi.fn()}
        onSelectBlock={vi.fn()}
        onToggleBilingual={vi.fn()}
        onTypographyChange={vi.fn()}
        onToggleCompanion={vi.fn()}
        onReparsePage={vi.fn()}
        onRequestTranslateVisible={vi.fn()}
        onAskSelection={vi.fn()}
        onSaveExcerptSelection={vi.fn()}
        onLookupWord={vi.fn()}
        onCloseDict={vi.fn()}
        onExplainWordWithCompanion={vi.fn()}
        onJumpToExcerpt={vi.fn()}
        onBackToLibrary={vi.fn()}
      />,
    )

    const handle = screen.getByTestId('companion-resize-handle')
    const sidebar = screen.getByTestId('companion-sidebar')
    fireEvent.pointerDown(handle, { button: 2, clientX: 800 })
    fireEvent.pointerMove(window, { clientX: 600 })
    expect(sidebar.style.width).toBe(`${DEFAULT_COMPANION_WIDTH}px`)
    expect(document.body.style.userSelect).not.toBe('none')
  })

  it('adapts reparse profiles to the OCR engine and shows its configured route', async () => {
    const onReparse = vi.fn()
    const baseProps = {
      book: { ...sampleBook, parse_tier: 'advanced' },
      pageIdx: 0,
      blocks: [],
      toc: [],
      excerpts: [],
      snapshots: [],
      nativePdfAvailable: false,
      fileUrl: null,
      translations: {},
      bilingualEnabled: false,
      typography: { ...defaultTypography, view_mode: 'reflow' as const },
      companionOpen: false,
      activeBlockId: null,
      dictState: { open: false, query: '', loading: false, result: null, error: null },
      onChangePage: vi.fn(),
      onSelectBlock: vi.fn(),
      onToggleBilingual: vi.fn(),
      onTypographyChange: vi.fn(),
      onToggleCompanion: vi.fn(),
      onReparsePage: onReparse,
      onRequestTranslateVisible: vi.fn(),
      onAskSelection: vi.fn(),
      onSaveExcerptSelection: vi.fn(),
      onLookupWord: vi.fn(),
      onCloseDict: vi.fn(),
      onExplainWordWithCompanion: vi.fn(),
      onJumpToExcerpt: vi.fn(),
      onBackToLibrary: vi.fn(),
    }

    const { rerender } = render(
      <ReaderView {...baseProps} ocrDescriptor={getOcrEngineDescriptor('mineru_local')} />,
    )
    fireEvent.click(screen.getByTestId('reader-more-trigger'))
    expect(await screen.findByTestId('reader-active-ocr-badge')).toHaveTextContent(
      'MinerU 4.5.6（本地 ONNX）',
    )
    expect(screen.getByTestId('reader-active-ocr-badge')).toHaveAttribute('data-state', 'unknown')
    fireEvent.click(screen.getByTestId('reader-reparse-tier-select'))
    expect(await screen.findAllByRole('option')).toHaveLength(4)
    // Close Select popup before rerendering with OvisOCR 3.0
    fireEvent.keyDown(document.activeElement ?? document.body, { key: 'Escape' })
    await waitFor(() => {
      expect(screen.queryByRole('option')).not.toBeInTheDocument()
    })

    // Switch to OvisOCR 3.0 -> strictly 3 profiles (basic/standard/advanced)
    rerender(<ReaderView {...baseProps} ocrTarget="local" ocrDescriptor={getOcrEngineDescriptor('ovis_ocr3')} />)
    expect(screen.getByTestId('reader-active-ocr-badge')).toHaveTextContent('OvisOCR 3.0（本地 Metal）')
    expect(screen.getByTestId('reader-active-ocr-badge')).toHaveAttribute('data-state', 'local')
    fireEvent.click(screen.getByTestId('reader-reparse-tier-select'))
    const ovisOptions = await screen.findAllByRole('option')
    expect(ovisOptions).toHaveLength(3)
    expect(ovisOptions.map((o) => o.textContent)).toEqual([
      '快速 · Markdown 对齐',
      '标准 · 快速识别',
      '高精 · 原生结构化 JSON',
    ])
    fireEvent.keyDown(document.activeElement ?? document.body, { key: 'Escape' })
    fireEvent.click(screen.getByRole('button', { name: '重排当前页' }))
    expect(onReparse).toHaveBeenLastCalledWith('advanced')

    // Switch to cloud structured OCR (paddleocr_vl) -> tier selector hidden, single action button shown
    rerender(<ReaderView {...baseProps} ocrTarget="cloud" ocrDescriptor={getOcrEngineDescriptor('paddleocr_vl')} />)
    expect(screen.getByTestId('reader-active-ocr-badge')).toHaveTextContent('PaddleOCR-VL 1.8')
    expect(screen.getByTestId('reader-active-ocr-badge')).toHaveAttribute('data-state', 'cloud')
    expect(screen.queryByTestId('reader-reparse-tier-select')).not.toBeInTheDocument()
    const cloudReparseBtn = screen.getByRole('button', { name: '使用当前引擎重排当前页' })
    fireEvent.click(cloudReparseBtn)
    expect(onReparse).toHaveBeenLastCalledWith('standard')

    const disabled = { ...getOcrEngineDescriptor('paddleocr_vl'), provider_id: 'disabled', display_name: '已关闭' }
    rerender(<ReaderView {...baseProps} ocrTarget="cloud" ocrDescriptor={disabled} />)
    const disabledBadge = screen.getByTestId('reader-active-ocr-badge')
    expect(disabledBadge).toHaveTextContent('已关闭')
    expect(disabledBadge).toHaveAttribute('data-state', 'disabled')
    expect(disabledBadge).toHaveAttribute('title', '已关闭')
  })

  it('ReflowPane empty-page copy reflects active OCR engine instead of hardcoding MinerU', () => {
    const { rerender } = render(
      <ReflowPane
        bookId="bk_1"
        blocks={[]}
        activeBlockId={null}
        bilingualEnabled={false}
        translations={{}}
        activeOcrEngineName="OvisOCR 3.0（本地 Metal）"
        activeOcrProviderId="ovis_ocr3"
        fontFamily="sans"
        fontSizePx={16}
        lineHeight={1.75}
        measureCh={68}
        onSelectBlock={vi.fn()}
        onUpgradeAdvanced={vi.fn()}
      />,
    )
    const empty = screen.getByTestId('reflow-empty-page')
    expect(empty).toHaveTextContent('确认当前解析引擎（OvisOCR 3.0（本地 Metal））状态')
    expect(empty.textContent).not.toContain('MinerU 4.5.6')

    rerender(
      <ReflowPane
        bookId="bk_1"
        blocks={[]}
        activeBlockId={null}
        bilingualEnabled={false}
        translations={{}}
        activeOcrEngineName="PaddleOCR-VL 1.8"
        activeOcrProviderId="paddleocr_vl"
        fontFamily="sans"
        fontSizePx={16}
        lineHeight={1.75}
        measureCh={68}
        onSelectBlock={vi.fn()}
        onUpgradeAdvanced={vi.fn()}
      />,
    )
    expect(screen.getByTestId('reflow-empty-page')).toHaveTextContent(
      '确认当前解析引擎（PaddleOCR-VL 1.8）状态',
    )
    expect(screen.getByTestId('reflow-empty-page').textContent).not.toContain('MinerU 4.5.6')
  })

  it('resolveFormulaUpgradeTier handles ovis_ocr3 and single-tier cloud OCR while preserving mineru_local backwards compatibility', () => {
    expect(resolveFormulaUpgradeTier('basic', 'recommended', 'ovis_ocr3')).toBe('standard')
    expect(resolveFormulaUpgradeTier('flash', 'small_only', 'ovis_ocr3')).toBe('standard')
    expect(resolveFormulaUpgradeTier('standard', 'recommended', 'ovis_ocr3')).toBeNull()
    expect(resolveFormulaUpgradeTier('basic', 'recommended', 'paddleocr_vl')).toBeNull()
    expect(resolveFormulaUpgradeTier('standard', 'recommended', 'textin')).toBeNull()
    expect(resolveFormulaUpgradeTier('basic')).toBe('standard')
  })

  it('ExcerptsView disabled export button explains empty scope via tooltip and CompanionPanel Select keeps standard h-7 height', async () => {
    render(
      <ExcerptsView
        excerpts={[]}
        books={[sampleBook]}
        onJumpToExcerpt={vi.fn()}
        onDeleteExcerpt={vi.fn()}
        onExportMarkdown={vi.fn()}
        onOpenReader={vi.fn()}
      />,
    )
    const exportBtn = screen.getByTestId('export-excerpts-btn')
    expect(exportBtn).toBeDisabled()
    fireEvent.focus(exportBtn)
    expect(await screen.findByText('当前范围暂无可导出的摘录')).toBeInTheDocument()

    const onSend = vi.fn()
    const onSwitchChatModel = vi.fn().mockResolvedValue(true)
    const onFetchProviderModels = vi.fn().mockResolvedValue(['gpt-6.3-astra', 'gpt-6.2-sol', 'custom-live-model'])
    const providers = [
      {
        id: 'openai',
        name: 'OpenAI',
        kind: 'cloud' as const,
        region: 'us' as const,
        protocol: 'openai_compat',
        base_url: 'https://api.openai.com/v1',
        capabilities: ['chat' as const, 'vision_qa' as const],
        default_models: ['gpt-6.3-astra', 'gpt-6.2-sol'],
        secret_key_id: 'openai',
        requires_api_key: true,
        estimated_memory_mb: 0,
        supports_clear_thinking: false,
        rejects_thinking_disabled: false,
        supports_provider_pin: false,
        notes: 'OpenAI',
      },
      {
        id: 'omlx',
        name: 'oMLX（本地连续批处理）',
        kind: 'local' as const,
        region: 'local' as const,
        protocol: 'openai_compat',
        base_url: 'http://127.0.0.1:8088/v1',
        capabilities: ['chat' as const, 'embedding' as const],
        default_models: ['embeddinggemma-2'],
        secret_key_id: null,
        requires_api_key: false,
        estimated_memory_mb: 256,
        supports_clear_thinking: false,
        rejects_thinking_disabled: false,
        supports_provider_pin: false,
        notes: 'oMLX',
      },
    ]

    render(
      <CompanionPanel
        bookTitle={sampleBook.title}
        messages={[
          {
            id: 'u1',
            role: 'user',
            content: '这句话是什么意思？',
            selected_text: 'Self-attention connects all positions with constant operations.',
          },
        ]}
        loading={false}
        error={null}
        attachedSelection="Scaled dot-product attention"
        attachedRegionLabel={null}
        activeModelLabel="openai · gpt-6.3-astra"
        chatRoute={{
          capability: 'chat',
          enabled: true,
          target: 'cloud',
          provider_id: 'openai',
          model_id: 'gpt-6.3-astra',
          fallback_policy: 'never_escalate_to_cloud',
        }}
        providers={providers}
        onFetchProviderModels={onFetchProviderModels}
        onSwitchChatModel={onSwitchChatModel}
        onClearSelection={vi.fn()}
        onSend={onSend}
        onJumpToCitation={vi.fn()}
      />,
    )
    const thinkingSelect = screen.getByRole('combobox', { name: '思考' })
    expect(thinkingSelect.className).toContain('h-7')
    expect(thinkingSelect.className).not.toContain('h-6')
    expect(thinkingSelect).toHaveTextContent('思考：默认')
    fireEvent.click(thinkingSelect)
    expect(await screen.findByRole('option', { name: '思考：关闭' })).toBeInTheDocument()
    const enabledOption = screen.getByRole('option', { name: '思考：开启' })
    fireEvent.pointerDown(enabledOption)
    fireEvent.mouseDown(enabledOption)
    fireEvent.pointerUp(enabledOption)
    fireEvent.mouseUp(enabledOption)
    fireEvent.click(enabledOption)
    expect(thinkingSelect).toHaveTextContent('思考：开启')
    fireEvent.change(screen.getByLabelText('伴读提问输入'), { target: { value: '解释这句话' } })
    fireEvent.click(screen.getByRole('button', { name: '发送问题' }))
    expect(onSend).toHaveBeenCalledWith('解释这句话', 'enabled')

    // User bubble displays quoted selected text & composer shows attached selection
    expect(screen.getByTestId('companion-message-selection')).toHaveTextContent(
      'Self-attention connects all positions with constant operations.',
    )
    expect(screen.getByTestId('companion-attached-context')).toHaveTextContent(
      'Scaled dot-product attention',
    )

    // Companion model bar can refresh live models and switch model -> applies globally
    fireEvent.click(screen.getByTestId('companion-refresh-models-btn'))
    await waitFor(() => {
      expect(onFetchProviderModels).toHaveBeenCalledWith('openai')
    })
    fireEvent.click(screen.getByTestId('companion-model-select-trigger'))
    fireEvent.click(await screen.findByRole('option', { name: 'custom-live-model' }))
    await waitFor(() => {
      expect(onSwitchChatModel).toHaveBeenCalledWith('openai', 'custom-live-model')
      expect(screen.getByTestId('companion-model-saved-badge')).toHaveTextContent('已生效')
    })
  })

  it('positions floating selection toolbar near cursor/selection rect and clamps within container bounds', async () => {
    const { computeSelectionPopoverStyle } = await import('@/features/reader/ReaderView')
    const box = { left: 100, top: 80, width: 800, height: 600 }
    // Selection in middle -> positioned directly above selection
    const above = computeSelectionPopoverStyle(
      { clientX: 420, clientY: 300, top: 290, bottom: 312, left: 360, right: 480 },
      box,
      300,
      36,
    )
    expect(above.left).toBe(170)
    expect(above.top).toBe(166)

    // Selection near top edge -> flips below selection instead of clipping off top
    const below = computeSelectionPopoverStyle(
      { clientX: 120, clientY: 95, top: 90, bottom: 112, left: 110, right: 160 },
      box,
      300,
      36,
    )
    expect(below.left).toBe(10)
    expect(below.top).toBe(40)
  })
})

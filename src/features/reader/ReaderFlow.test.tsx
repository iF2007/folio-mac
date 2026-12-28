import { fireEvent, render, screen, waitFor } from '@testing-library/react'
import { describe, expect, it, vi } from 'vitest'
import { CompanionPanel } from '@/features/companion/CompanionPanel'
import { ExcerptsView } from '@/features/excerpts/ExcerptsView'
import { LibraryView } from '@/features/library/LibraryView'
import { DictPopover } from '@/features/reader/DictPopover'
import { EpubSandbox } from '@/features/reader/EpubSandbox'
import { OriginalPdfPane } from '@/features/reader/OriginalPdfPane'
import {
  COMPANION_WIDTH_STORAGE_KEY,
  ReaderView,
  resolveFormulaUpgradeTier,
} from '@/features/reader/ReaderView'
import { ReflowPane, resolveBlockImageUrl } from '@/features/reader/ReflowPane'
import { BANNED_COPY_WORDS, EXCLUDED_SCOPE_TERMS } from '@/lib/copy'
import type {
  BookRecord,
  ExcerptRecord,
  ParsedBlockRow,
  ReaderTypography,
  TranslateBlockResult,
} from '@/lib/ipc'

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
    expect(screen.getByText('页数待识别')).toBeInTheDocument()
    expect(screen.getByText('已索引')).toBeInTheDocument()
    expect(screen.queryByText('预览·待精排')).not.toBeInTheDocument()

    fireEvent.change(screen.getByRole('searchbox', { name: '搜索书库' }), {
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
        excerpts={[]}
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
        onJumpToExcerpt={vi.fn()}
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
    expect(srcDoc).toContain('#faf8f4')
  })

  it('DictPopover exposes manual companion fallback, uses theme-aware prose, and closes on Escape', () => {
    const onExplain = vi.fn()
    const onClose = vi.fn()
    render(
      <DictPopover
        query="attention"
        result={null}
        loading={false}
        onClose={onClose}
        onExplainWithCompanion={onExplain}
      />,
    )
    expect(screen.getByText(/默认不自动发起云端请求/)).toBeInTheDocument()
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
            content: '核心公式 $E = mc^2$ 见[1]，忽略伪编号[9]。\n\n| 指标 | 值 |\n| --- | --- |\n| BLEU | 28.4 |',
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
    expect(screen.queryByTestId('citation-chip-9')).not.toBeInTheDocument()
    fireEvent.click(screen.getByTestId('citation-chip-1'))
    expect(onJump).toHaveBeenCalledWith(cite)

    const text = container.textContent ?? ''
    for (const banned of BANNED_COPY_WORDS) expect(text).not.toContain(banned)
    for (const excluded of EXCLUDED_SCOPE_TERMS) expect(text).not.toContain(excluded)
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
      expect(screen.getByText('预览档仅保留公式原图，点击升档重排识别 LaTeX')).toBeInTheDocument()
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

  it('normalizes legacy medium/high/xhigh tiers in LibraryView and ReaderView (P0-8)', () => {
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
    expect(screen.getByText('advanced')).toBeInTheDocument()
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
        fileUrl="folio://localhost/bk_1/source.pdf"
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
    expect(screen.getByText('当前所选文档暂无摘录记录。')).toBeInTheDocument()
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
})

function installVirtualizerGeometry(width = 640, height = 900) {
  const origOffsetHeight = Object.getOwnPropertyDescriptor(HTMLElement.prototype, 'offsetHeight')
  const origClientHeight = Object.getOwnPropertyDescriptor(HTMLElement.prototype, 'clientHeight')
  Object.defineProperty(HTMLElement.prototype, 'offsetHeight', { configurable: true, value: height })
  Object.defineProperty(HTMLElement.prototype, 'clientHeight', { configurable: true, value: height })
  const rectSpy = vi.spyOn(HTMLElement.prototype, 'getBoundingClientRect').mockReturnValue({
    x: 0,
    y: 0,
    width,
    height,
    top: 0,
    left: 0,
    bottom: height,
    right: width,
    toJSON: () => {},
  })
  return () => {
    if (origOffsetHeight) Object.defineProperty(HTMLElement.prototype, 'offsetHeight', origOffsetHeight)
    else delete (HTMLElement.prototype as unknown as Record<string, unknown>).offsetHeight
    if (origClientHeight) Object.defineProperty(HTMLElement.prototype, 'clientHeight', origClientHeight)
    else delete (HTMLElement.prototype as unknown as Record<string, unknown>).clientHeight
    rectSpy.mockRestore()
  }
}

function installClipboardMock() {
  const writeText = vi.fn<(text: string) => Promise<void>>().mockResolvedValue(undefined)
  const origClipboard = Object.getOwnPropertyDescriptor(navigator, 'clipboard')
  Object.defineProperty(navigator, 'clipboard', {
    configurable: true,
    value: { writeText },
  })
  return {
    writeText,
    restore: () => {
      if (origClipboard) Object.defineProperty(navigator, 'clipboard', origClipboard)
      else delete (navigator as unknown as Record<string, unknown>).clipboard
    },
  }
}

const mixedPageBlocks: ParsedBlockRow[] = [
  {
    id: 'blk_title',
    book_id: 'bk_1',
    page_idx: 0,
    block_index: 0,
    block_type: 'doc_title',
    bbox_json: '{"x0":0.1,"y0":0.05,"x1":0.9,"y1":0.12}',
    text: 'Attention Is All You Need',
    tokenized_text: 'Attention Is All You Need',
  },
  {
    id: 'blk_text',
    book_id: 'bk_1',
    page_idx: 0,
    block_index: 1,
    block_type: 'text',
    bbox_json: '{"x0":0.1,"y0":0.15,"x1":0.9,"y1":0.25}',
    text: 'Scaled dot-product attention.',
    tokenized_text: 'Scaled dot-product attention.',
  },
  {
    id: 'blk_eq',
    book_id: 'bk_1',
    page_idx: 0,
    block_index: 2,
    block_type: 'equation',
    bbox_json: '{"x0":0.1,"y0":0.28,"x1":0.9,"y1":0.38}',
    text: 'E = mc^2',
    tokenized_text: 'E = mc^2',
    latex: 'E = mc^2',
  },
  {
    id: 'blk_tbl',
    book_id: 'bk_1',
    page_idx: 0,
    block_index: 3,
    block_type: 'table',
    bbox_json: '{"x0":0.1,"y0":0.42,"x1":0.9,"y1":0.56}',
    text: 'Model BLEU Base 27.3',
    tokenized_text: 'Model BLEU Base 27.3',
    content_html:
      '<table><tr><th>Model</th><th>BLEU</th></tr><tr><td>Base</td><td>27.3</td></tr></table>',
  },
  {
    id: 'blk_eq_empty',
    book_id: 'bk_1',
    page_idx: 0,
    block_index: 4,
    block_type: 'equation',
    bbox_json: '{"x0":0.1,"y0":0.6,"x1":0.9,"y1":0.7}',
    text: '',
    tokenized_text: '',
    latex: null,
    image_path: 'images/page_0_eq_4.webp',
  },
  {
    id: 'blk_img_empty',
    book_id: 'bk_1',
    page_idx: 0,
    block_index: 5,
    block_type: 'image',
    bbox_json: '{"x0":0.1,"y0":0.72,"x1":0.9,"y1":0.85}',
    text: '',
    tokenized_text: '',
    image_path: 'images/page_0_img_5.webp',
  },
]

const sampleTranslations: Record<string, TranslateBlockResult> = {
  blk_text: {
    block_id: 'blk_text',
    source_text: 'Scaled dot-product attention.',
    translated_text: '缩放点积注意力。',
    from_cache: false,
    shield_fallback: false,
    detected_source_lang: 'en',
    resolved_target_lang: 'zh-CN',
  },
}

function makeReaderBaseProps() {
  return {
    book: sampleBook,
    pageIdx: 0,
    blocks: mixedPageBlocks,
    toc: [],
    excerpts: [],
    snapshots: [],
    nativePdfAvailable: false,
    fileUrl: null,
    translations: sampleTranslations,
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
}

describe('M4: Reader Quick Copy, Resizable Companion, Translation Controls & Fast Tooltips', () => {
  it('ReflowPane supports block quick copy (plain/latex/table_markdown), multi-format menu, stopPropagation, empty block guard & lang direction (R4.1, R4.3)', async () => {
    const restoreGeom = installVirtualizerGeometry()
    const clipboard = installClipboardMock()
    const onSelectBlock = vi.fn()
    const onTextSelection = vi.fn()

    try {
      render(
        <ReflowPane
          bookId="bk_1"
          blocks={mixedPageBlocks}
          activeBlockId={null}
          bilingualEnabled
          translations={sampleTranslations}
          fontFamily="sans"
          fontSizePx={16}
          lineHeight={1.75}
          measureCh={68}
          onSelectBlock={onSelectBlock}
          onUpgradeAdvanced={vi.fn()}
          onTextSelection={onTextSelection}
        />,
      )

      // Empty content blocks (flash equation image-only & captionless image) expose no empty copy buttons
      expect(screen.queryByTestId('block-copy-quick-blk_eq_empty')).not.toBeInTheDocument()
      expect(screen.queryByTestId('block-copy-menu-blk_eq_empty')).not.toBeInTheDocument()
      expect(screen.queryByTestId('block-copy-quick-blk_img_empty')).not.toBeInTheDocument()
      expect(screen.queryByTestId('block-copy-menu-blk_img_empty')).not.toBeInTheDocument()

      // Detected translation language direction badge
      expect(screen.getByTestId('translation-lang-dir-blk_text')).toHaveTextContent('en → zh-CN')

      // One-click quick copy: text -> plain
      fireEvent.mouseDown(screen.getByTestId('block-copy-quick-blk_text'))
      fireEvent.mouseUp(screen.getByTestId('block-copy-quick-blk_text'))
      fireEvent.click(screen.getByTestId('block-copy-quick-blk_text'))
      await waitFor(() => {
        expect(clipboard.writeText).toHaveBeenLastCalledWith('Scaled dot-product attention.')
      })

      // One-click quick copy: equation -> LaTeX
      fireEvent.click(screen.getByTestId('block-copy-quick-blk_eq'))
      await waitFor(() => {
        expect(clipboard.writeText).toHaveBeenLastCalledWith('E = mc^2')
      })

      // One-click quick copy: table -> GFM Markdown
      fireEvent.click(screen.getByTestId('block-copy-quick-blk_tbl'))
      await waitFor(() => {
        expect(clipboard.writeText).toHaveBeenLastCalledWith(
          '| Model | BLEU |\n| --- | --- |\n| Base | 27.3 |',
        )
      })

      // Multi-format dropdown: title -> Markdown
      fireEvent.click(screen.getByTestId('block-copy-menu-blk_title'))
      fireEvent.click(await screen.findByTestId('block-copy-opt-blk_title-markdown'))
      await waitFor(() => {
        expect(clipboard.writeText).toHaveBeenLastCalledWith('# Attention Is All You Need')
      })

      // Multi-format dropdown: table -> TSV & HTML
      fireEvent.click(screen.getByTestId('block-copy-menu-blk_tbl'))
      fireEvent.click(await screen.findByTestId('block-copy-opt-blk_tbl-table_tsv'))
      await waitFor(() => {
        expect(clipboard.writeText).toHaveBeenLastCalledWith('Model\tBLEU\nBase\t27.3')
      })

      fireEvent.click(screen.getByTestId('block-copy-menu-blk_tbl'))
      fireEvent.click(await screen.findByTestId('block-copy-opt-blk_tbl-table_html'))
      await waitFor(() => {
        const lastHtml = clipboard.writeText.mock.calls.at(-1)?.[0] ?? ''
        expect(lastHtml).toContain('<table>')
        expect(lastHtml).toContain('27.3')
      })

      // Multi-format dropdown: translated text -> bilingual
      fireEvent.click(screen.getByTestId('block-copy-menu-blk_text'))
      fireEvent.click(await screen.findByTestId('block-copy-opt-blk_text-bilingual'))
      await waitFor(() => {
        expect(clipboard.writeText).toHaveBeenLastCalledWith(
          'Scaled dot-product attention.\n\n> 缩放点积注意力。',
        )
      })

      // Event propagation isolation: none of the copy button/menu interactions triggered block selection
      expect(onSelectBlock).not.toHaveBeenCalled()
      expect(onTextSelection).not.toHaveBeenCalled()
    } finally {
      clipboard.restore()
      restoreGeom()
    }
  })

  it('ReaderView supports page-level quick copy, multi-format dropdown, and selection floating bar copy (R4.1)', async () => {
    const restoreGeom = installVirtualizerGeometry()
    const clipboard = installClipboardMock()
    const selSpy = vi
      .spyOn(window, 'getSelection')
      .mockReturnValue({ toString: () => 'Selected phrase for copy' } as Selection)

    try {
      const props = makeReaderBaseProps()
      const { rerender } = render(<ReaderView {...props} />)

      // Page quick copy defaults to Markdown
      fireEvent.click(screen.getByTestId('page-copy-quick'))
      await waitFor(() => {
        const last = clipboard.writeText.mock.calls.at(-1)?.[0] ?? ''
        expect(last).toContain('# Attention Is All You Need')
        expect(last).toContain('$$\nE = mc^2\n$$')
        expect(last).toContain('| Model | BLEU |')
      })

      // Page format dropdown: LaTeX
      fireEvent.click(screen.getByTestId('page-copy-menu'))
      expect(await screen.findByTestId('page-copy-opt-markdown')).toBeInTheDocument()
      expect(screen.getByTestId('page-copy-opt-plain')).toBeInTheDocument()
      expect(screen.getByTestId('page-copy-opt-table_markdown')).toBeInTheDocument()
      expect(screen.getByTestId('page-copy-opt-table_tsv')).toBeInTheDocument()
      expect(screen.getByTestId('page-copy-opt-bilingual')).toBeInTheDocument()
      fireEvent.click(screen.getByTestId('page-copy-opt-latex'))
      await waitFor(() => {
        expect(clipboard.writeText).toHaveBeenLastCalledWith('E = mc^2')
      })

      // Page format dropdown: table TSV
      fireEvent.click(screen.getByTestId('page-copy-menu'))
      fireEvent.click(await screen.findByTestId('page-copy-opt-table_tsv'))
      await waitFor(() => {
        expect(clipboard.writeText).toHaveBeenLastCalledWith('Model\tBLEU\nBase\t27.3')
      })

      // Page format dropdown: bilingual
      fireEvent.click(screen.getByTestId('page-copy-menu'))
      fireEvent.click(await screen.findByTestId('page-copy-opt-bilingual'))
      await waitFor(() => {
        const last = clipboard.writeText.mock.calls.at(-1)?.[0] ?? ''
        expect(last).toContain('> 缩放点积注意力。')
      })

      // Selection floating bar copy button
      fireEvent.mouseUp(screen.getByTestId('reflow-block-blk_text'))
      const selCopyBtn = await screen.findByTestId('selection-copy-btn')
      fireEvent.click(selCopyBtn)
      await waitFor(() => {
        expect(clipboard.writeText).toHaveBeenLastCalledWith('Selected phrase for copy')
      })
      expect(screen.queryByTestId('ask-on-select-bar')).not.toBeInTheDocument()

      // EPUB hides page copy controls
      rerender(
        <ReaderView
          {...props}
          book={{ ...sampleBook, id: 'bk_epub_cp', file_format: 'epub' }}
          epubHtml="<p>EPUB text</p>"
        />,
      )
      expect(screen.queryByTestId('page-copy-quick')).not.toBeInTheDocument()
      expect(screen.queryByTestId('page-copy-menu')).not.toBeInTheDocument()
    } finally {
      selSpy.mockRestore()
      clipboard.restore()
      restoreGeom()
    }
  })

  it('ReaderView renders resizable companion handle without unmounting reader-main and safely guards localStorage width persistence (R4.2)', async () => {
    const props = makeReaderBaseProps()
    const companionSlot = (
      <CompanionPanel
        bookTitle={sampleBook.title}
        messages={[]}
        loading={false}
        error={null}
        attachedSelection={null}
        attachedRegionLabel={null}
        onClearSelection={vi.fn()}
        onSend={vi.fn()}
        onJumpToCitation={vi.fn()}
      />
    )

    // 1. Toggle companion open/close without unmounting main reading pane; jsdom mount never pollutes localStorage
    const { rerender, unmount } = render(
      <ReaderView {...props} companionOpen={false} companionSlot={undefined} />,
    )
    const reflowElBefore = screen.getByTestId('reflow-scroll-pane')
    expect(screen.queryByTestId('companion-resize-handle')).not.toBeInTheDocument()
    expect(screen.queryByTestId('companion-resizable-panel')).not.toBeInTheDocument()

    rerender(<ReaderView {...props} companionOpen companionSlot={companionSlot} />)
    expect(screen.getByTestId('reflow-scroll-pane')).toBe(reflowElBefore)
    const handle = screen.getByTestId('companion-resize-handle')
    expect(handle).toHaveAttribute('role', 'separator')
    expect(handle).toHaveAttribute('aria-label', '拖拽调整伴读区域宽度')
    expect(screen.getByTestId('companion-resizable-panel')).toBeInTheDocument()
    // jsdom has 0px layout on initial mount -> MUST NOT write 0 into localStorage
    expect(window.localStorage.getItem(COMPANION_WIDTH_STORAGE_KEY)).toBeNull()

    rerender(<ReaderView {...props} companionOpen={false} companionSlot={undefined} />)
    expect(screen.getByTestId('reflow-scroll-pane')).toBe(reflowElBefore)
    expect(screen.queryByTestId('companion-resize-handle')).not.toBeInTheDocument()
    unmount()

    // 2. Restore saved valid width, clamp oversized width, fallback invalid width,
    //    and persist valid width on real user keyboard resize interaction.
    const origOffsetWidth = Object.getOwnPropertyDescriptor(HTMLElement.prototype, 'offsetWidth')
    const rectSpy = vi.spyOn(HTMLElement.prototype, 'getBoundingClientRect').mockImplementation(function (
      this: HTMLElement,
    ) {
      const id = this.getAttribute('data-testid')
      if (id === 'reader-companion-group') {
        return {
          x: 0,
          y: 0,
          width: 1400,
          height: 800,
          top: 0,
          left: 0,
          bottom: 800,
          right: 1400,
          toJSON: () => {},
        }
      }
      if (id === 'companion-resize-handle') {
        return {
          x: 1054,
          y: 0,
          width: 6,
          height: 800,
          top: 0,
          left: 1054,
          bottom: 800,
          right: 1060,
          toJSON: () => {},
        }
      }
      if (id === 'reader-main') {
        return {
          x: 0,
          y: 0,
          width: 954,
          height: 800,
          top: 0,
          left: 0,
          bottom: 800,
          right: 954,
          toJSON: () => {},
        }
      }
      return {
        x: 0,
        y: 0,
        width: 440,
        height: 800,
        top: 0,
        left: 0,
        bottom: 800,
        right: 440,
        toJSON: () => {},
      }
    })
    Object.defineProperty(HTMLElement.prototype, 'offsetWidth', {
      configurable: true,
      get() {
        const el = this as HTMLElement
        if (el.getAttribute('data-testid') === 'companion-resizable-panel') return 440
        if (el.getAttribute('data-testid') === 'reader-main') return 954
        if (el.getAttribute('data-testid') === 'reader-companion-group') return 1400
        return 600
      },
    })

    try {
      const readCompanionPercent = () => {
        const mainPanel = screen.getByTestId('reader-main')
        const companionPanel = screen.getByTestId('companion-resizable-panel')
        const mainGrow = Number.parseFloat(mainPanel.style.flexGrow)
        const companionGrow = Number.parseFloat(companionPanel.style.flexGrow)
        return (companionGrow / (mainGrow + companionGrow)) * 100
      }

      // Saved 480px on 1394px available space (~34.43%)
      window.localStorage.setItem(COMPANION_WIDTH_STORAGE_KEY, '480')
      const rValid = render(<ReaderView {...props} companionOpen companionSlot={companionSlot} />)
      expect(readCompanionPercent()).toBeCloseTo((480 / 1394) * 100, 0)
      rValid.unmount()

      // Invalid '0' falls back to default 340px (~24.39%)
      window.localStorage.setItem(COMPANION_WIDTH_STORAGE_KEY, '0')
      const rZero = render(<ReaderView {...props} companionOpen companionSlot={companionSlot} />)
      expect(readCompanionPercent()).toBeCloseTo((340 / 1394) * 100, 0)
      rZero.unmount()

      // Oversized '920' clamps to max 680px (~48.78%, within 55% maxSize)
      window.localStorage.setItem(COMPANION_WIDTH_STORAGE_KEY, '920')
      const rOver = render(<ReaderView {...props} companionOpen companionSlot={companionSlot} />)
      expect(readCompanionPercent()).toBeCloseTo((680 / 1394) * 100, 0)
      rOver.unmount()

      // Real user keyboard resize persists clamped pixel width and restores on remount
      window.localStorage.clear()
      const rInteract = render(
        <ReaderView {...props} companionOpen companionSlot={companionSlot} />,
      )
      expect(window.localStorage.getItem(COMPANION_WIDTH_STORAGE_KEY)).toBeNull()
      const sep = screen.getByTestId('companion-resize-handle')
      sep.focus()
      fireEvent.keyDown(sep, { key: 'ArrowLeft' })

      await waitFor(() => {
        expect(window.localStorage.getItem(COMPANION_WIDTH_STORAGE_KEY)).toBe('440')
      })

      // Close and reopen companion -> keeps persisted 440px in storage without unmounting reader-main
      const reflowDuringResize = screen.getByTestId('reflow-scroll-pane')
      rInteract.rerender(
        <ReaderView {...props} companionOpen={false} companionSlot={undefined} />,
      )
      rInteract.rerender(
        <ReaderView {...props} companionOpen companionSlot={companionSlot} />,
      )
      expect(screen.getByTestId('reflow-scroll-pane')).toBe(reflowDuringResize)
      expect(window.localStorage.getItem(COMPANION_WIDTH_STORAGE_KEY)).toBe('440')
      rInteract.unmount()

      // Fresh mount restores persisted 440px (~31.56%)
      const rRestored = render(
        <ReaderView {...props} companionOpen companionSlot={companionSlot} />,
      )
      expect(readCompanionPercent()).toBeCloseTo((440 / 1394) * 100, 0)
      rRestored.unmount()
    } finally {
      rectSpy.mockRestore()
      if (origOffsetWidth) Object.defineProperty(HTMLElement.prototype, 'offsetWidth', origOffsetWidth)
      else delete (HTMLElement.prototype as unknown as Record<string, unknown>).offsetWidth
    }
  })

  it('ReaderView translation bar selects target language, triggers Google Free quick switch, respects offline lock & ReflowPane re-translates on translationResetKey change (R4.3)', async () => {
    const restoreGeom = installVirtualizerGeometry()
    const onChangeLang = vi.fn()
    const onSelectGoogle = vi.fn()
    const onRequestTranslate = vi.fn().mockResolvedValue(true)

    try {
      const props = makeReaderBaseProps()
      const { rerender } = render(
        <ReaderView
          {...props}
          bilingualEnabled
          translations={{}}
          translationTargetLang="auto"
          translationProviderLabel="DeepSeek"
          translationUsingGoogleFree={false}
          translationResetKey="lang:auto|prov:deepseek"
          onChangeTranslationTargetLang={onChangeLang}
          onSelectGoogleFreeTranslation={onSelectGoogle}
          onRequestTranslateVisible={onRequestTranslate}
        />,
      )

      expect(screen.getByTestId('translation-bar')).toBeInTheDocument()
      expect(screen.getByTestId('translation-provider-label')).toHaveTextContent('DeepSeek')

      // Initial visible translation request fires after 120ms debounce
      await waitFor(() => {
        expect(onRequestTranslate).toHaveBeenCalledTimes(1)
      })

      // Switch target language via Select
      fireEvent.click(screen.getByTestId('translation-target-lang-select'))
      const jaOption = await screen.findByRole('option', { name: '日语' })
      fireEvent.pointerDown(jaOption)
      fireEvent.mouseDown(jaOption)
      fireEvent.pointerUp(jaOption)
      fireEvent.mouseUp(jaOption)
      fireEvent.click(jaOption)
      await waitFor(() => {
        expect(onChangeLang).toHaveBeenCalledWith('ja')
      })

      // Click one-click Google Free switch button
      fireEvent.click(screen.getByTestId('use-google-free-translate-btn'))
      expect(onSelectGoogle).toHaveBeenCalledTimes(1)

      // Updating translationResetKey clears requestedTranslateRef and immediately re-triggers translate
      rerender(
        <ReaderView
          {...props}
          bilingualEnabled
          translations={{}}
          translationTargetLang="ja"
          translationProviderLabel="Google 翻译（免 Key）"
          translationUsingGoogleFree
          translationResetKey="lang:ja|prov:google_translate_free"
          onChangeTranslationTargetLang={onChangeLang}
          onSelectGoogleFreeTranslation={onSelectGoogle}
          onRequestTranslateVisible={onRequestTranslate}
        />,
      )
      expect(screen.queryByTestId('use-google-free-translate-btn')).not.toBeInTheDocument()
      expect(screen.getByTestId('translation-provider-label')).toHaveTextContent(
        'Google 翻译（免 Key）',
      )
      await waitFor(() => {
        expect(onRequestTranslate).toHaveBeenCalledTimes(2)
      })

      // Unconfigured + offlineLock disables Google Free quick button
      rerender(
        <ReaderView
          {...props}
          bilingualEnabled
          offlineLock
          translations={{}}
          translationTargetLang="auto"
          translationProviderLabel={null}
          translationUsingGoogleFree={false}
          translationResetKey="lang:auto|prov:none"
          onChangeTranslationTargetLang={onChangeLang}
          onSelectGoogleFreeTranslation={onSelectGoogle}
          onRequestTranslateVisible={onRequestTranslate}
        />,
      )
      expect(screen.getByTestId('translation-unconfigured-hint')).toBeInTheDocument()
      expect(screen.getByTestId('use-google-free-translate-btn')).toBeDisabled()
    } finally {
      restoreGeom()
    }
  })

  it('uses unified selected-state classes and zero hover-purpose native title attributes across ReaderView, CompanionPanel, and ExcerptsView (R1.3, R1.4)', async () => {
    const props = makeReaderBaseProps()
    const convs = [
      {
        id: 'c1',
        book_id: 'bk_1',
        title: '公式推导讨论',
        provider_id: 'deepseek',
        model_id: 'deepseek-chat',
        created_at: 1,
        updated_at: 1,
      },
      {
        id: 'c2',
        book_id: 'bk_1',
        title: '表格数据对比',
        provider_id: 'deepseek',
        model_id: 'deepseek-chat',
        created_at: 2,
        updated_at: 2,
      },
    ]
    const exc: ExcerptRecord = {
      id: 'e_tip',
      book_id: 'bk_1',
      page_idx: 0,
      block_id: 'blk_text',
      bbox_json: '{"x0":0.1,"y0":0.1,"x1":0.9,"y1":0.2}',
      quote_text: 'Excerpt quote for tooltip audit',
      note_text: '',
      color: 'amber',
      created_at: 1,
      updated_at: 1,
    }

    const { container } = render(
      <div>
        <ReaderView
          {...props}
          bilingualEnabled
          companionOpen
          typography={{ ...defaultTypography, view_mode: 'split' }}
          companionSlot={
            <CompanionPanel
              bookTitle={sampleBook.title}
              messages={[]}
              loading={false}
              error={null}
              attachedSelection={null}
              attachedRegionLabel={null}
              conversations={convs}
              activeConversationId="c1"
              onClearSelection={vi.fn()}
              onSend={vi.fn()}
              onJumpToCitation={vi.fn()}
              onNewConversation={vi.fn()}
              onSelectConversation={vi.fn()}
              onDeleteConversation={vi.fn()}
              onClose={vi.fn()}
            />
          }
        />
        <ExcerptsView
          excerpts={[exc]}
          books={[sampleBook]}
          onJumpToExcerpt={vi.fn()}
          onSaveNote={vi.fn()}
          onDeleteExcerpt={vi.fn()}
          onExportMarkdown={vi.fn()}
          onOpenReader={vi.fn()}
        />
      </div>,
    )

    // Segmented view mode active vs inactive selected tokens
    const splitBtn = screen.getByTestId('view-mode-split')
    const reflowBtn = screen.getByTestId('view-mode-reflow')
    expect(splitBtn).toHaveAttribute('aria-pressed', 'true')
    expect(splitBtn.className).toContain('bg-selected-bg')
    expect(splitBtn.className).toContain('border-selected-border')
    expect(splitBtn.className).toContain('text-selected-ink')
    expect(reflowBtn).toHaveAttribute('aria-pressed', 'false')
    expect(reflowBtn.className).not.toContain('bg-selected-bg')

    // Toolbar toggles active selected styling
    const bilingualBtn = screen.getByRole('button', { name: '切换双语对照' })
    const companionBtn = screen.getByRole('button', { name: '开关伴读面板' })
    expect(bilingualBtn).toHaveAttribute('aria-pressed', 'true')
    expect(bilingualBtn.className).toContain('bg-selected-bg')
    expect(companionBtn).toHaveAttribute('aria-pressed', 'true')
    expect(companionBtn.className).toContain('bg-selected-bg')

    const tocBtn = screen.getByRole('button', { name: '切换目录与摘录抽屉' })
    expect(tocBtn).toHaveAttribute('aria-pressed', 'false')
    fireEvent.click(tocBtn)
    expect(tocBtn).toHaveAttribute('aria-pressed', 'true')
    expect(tocBtn.className).toContain('bg-selected-bg')

    // Companion history active item uses unified selected tokens
    fireEvent.click(screen.getByRole('button', { name: '历史对话' }))
    const activeConv = await screen.findByTestId('companion-history-item-c1')
    const inactiveConv = screen.getByTestId('companion-history-item-c2')
    expect(activeConv.className).toContain('bg-selected-bg')
    expect(activeConv.className).toContain('border-selected-border')
    expect(activeConv.className).toContain('text-selected-ink')
    expect(inactiveConv.className).not.toContain('bg-selected-bg')

    // Zero hover-purpose native HTML `title` attributes across rendered views
    expect(container.querySelectorAll('[title]:not(iframe)')).toHaveLength(0)

    // Copy sanitation check
    const allText = container.textContent ?? ''
    for (const banned of BANNED_COPY_WORDS) expect(allText).not.toContain(banned)
    for (const excluded of EXCLUDED_SCOPE_TERMS) expect(allText).not.toContain(excluded)
  })
})

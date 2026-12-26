import { fireEvent, render, screen } from '@testing-library/react'
import { describe, expect, it, vi } from 'vitest'
import { CompanionPanel } from '@/features/companion/CompanionPanel'
import { ExcerptsView } from '@/features/excerpts/ExcerptsView'
import { LibraryView } from '@/features/library/LibraryView'
import { DictPopover } from '@/features/reader/DictPopover'
import { EpubSandbox } from '@/features/reader/EpubSandbox'
import type { BookRecord, ExcerptRecord } from '@/lib/ipc'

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

describe('Phase 2-4 Reader, Companion, Excerpts, EPUB & Dict flows', () => {
  it('LibraryView filters books and opens selected book', () => {
    const onOpen = vi.fn()
    render(
      <LibraryView
        books={[sampleBook]}
        activeBookId={null}
        desktopConnected={false}
        onImport={vi.fn()}
        onOpenBook={onOpen}
        onDeleteBook={vi.fn()}
        onOpenSettings={vi.fn()}
      />,
    )
    fireEvent.change(screen.getByRole('searchbox', { name: '搜索书库' }), {
      target: { value: 'Attention' },
    })
    fireEvent.click(screen.getByRole('button', { name: '打开阅读' }))
    expect(onOpen).toHaveBeenCalledWith(sampleBook)
  })

  it('EpubSandbox isolates untrusted content without allow-same-origin', () => {
    render(<EpubSandbox title="Test EPUB" chapterHtml="<p>Hello</p><script>alert(1)</script>" />)
    const iframe = screen.getByTestId('epub-sandbox-iframe')
    expect(iframe.getAttribute('sandbox')).toBe('allow-scripts')
    expect(iframe.getAttribute('sandbox')).not.toContain('allow-same-origin')
    expect(iframe.getAttribute('srcdoc')).not.toContain('<script>alert(1)</script>')
  })

  it('DictPopover exposes manual companion fallback on local miss', () => {
    const onExplain = vi.fn()
    render(
      <DictPopover
        query="attention"
        result={null}
        loading={false}
        onClose={vi.fn()}
        onExplainWithCompanion={onExplain}
      />,
    )
    expect(screen.getByText(/默认不自动发起云端请求/)).toBeInTheDocument()
    fireEvent.click(screen.getByRole('button', { name: '用伴读解释' }))
    expect(onExplain).toHaveBeenCalledWith('attention')
  })

  it('CompanionPanel renders validated [n] citation chips and jumps on click', () => {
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
    render(
      <CompanionPanel
        bookTitle="Attention"
        messages={[
          {
            id: 'm1',
            role: 'assistant',
            content: '核心公式见[1]，忽略伪编号[9]。',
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
    expect(screen.queryByTestId('citation-chip-9')).not.toBeInTheDocument()
    fireEvent.click(screen.getByTestId('citation-chip-1'))
    expect(onJump).toHaveBeenCalledWith(cite)
  })

  it('ExcerptsView lists excerpts and jumps back to reader', () => {
    const onJump = vi.fn()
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
        onDeleteExcerpt={vi.fn()}
        onExportMarkdown={vi.fn()}
        onOpenReader={vi.fn()}
      />,
    )
    fireEvent.click(screen.getByRole('button', { name: '定位原文' }))
    expect(onJump).toHaveBeenCalledWith(exc)
  })
})

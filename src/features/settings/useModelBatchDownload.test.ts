import { act, renderHook } from '@testing-library/react'
import { describe, expect, it, vi } from 'vitest'
import { downloadProgressScale } from '@/lib/downloadPool'
import { useModelBatchDownload } from './useModelBatchDownload'

describe('useModelBatchDownload', () => {
  it('counts completed files until every size is known and ignores events outside the batch', async () => {
    let finish!: (result: { ok: boolean; bytesWritten: number }) => void
    const pending = new Promise<{ ok: boolean; bytesWritten: number }>((resolve) => { finish = resolve })
    const onBatchFinished = vi.fn()
    const { result } = renderHook(() => useModelBatchDownload({
      downloadFile: (_id, name) => name === 'cached' ? Promise.resolve({ ok: true, bytesWritten: 0 }) : pending,
      cancelFile: vi.fn(), onBatchFinished,
    }))
    let batch!: Promise<void>
    await act(async () => {
      batch = result.current.startBatch('model', [{ filename: 'cached', size_bytes: 100 }, { filename: 'stream' }])
    })
    const event = (filename: string, downloaded_bytes: number, total_bytes?: number) =>
      act(() => result.current.recordProgressEvent({ model_id: 'model', filename, downloaded_bytes, total_bytes }))

    event('stream', 50)
    event('not-in-batch', 999, 999)
    event('cached', 60, 600)
    expect(result.current.batchProgress.model).toEqual({ doneFiles: 1, totalFiles: 2, downloadedBytes: 150, totalBytes: 0 })
    expect(downloadProgressScale(result.current.batchProgress.model)).toMatchObject({ value: 1, max: 2, percent: null })

    event('stream', 50, 100)
    event('stream', 40)
    expect(result.current.batchProgress.model).toEqual({ doneFiles: 1, totalFiles: 2, downloadedBytes: 150, totalBytes: 200 })
    expect(downloadProgressScale(result.current.batchProgress.model)).toMatchObject({ value: 75, max: 100, percent: 75 })

    await act(async () => { finish({ ok: false, bytesWritten: 0 }); await batch })
    expect(onBatchFinished).toHaveBeenCalledWith({ modelId: 'model', completedAll: false, anySucceeded: true })
    expect(result.current.batchProgress.model).toBeUndefined()
  })

  it('allows retry after refreshing the completed batch fails', async () => {
    const onBatchFinished = vi.fn().mockRejectedValueOnce(new Error('catalog unavailable'))
    const downloadFile = vi.fn().mockResolvedValue({ ok: true, bytesWritten: 12 })
    const { result } = renderHook(() => useModelBatchDownload({ downloadFile, cancelFile: vi.fn(), onBatchFinished }))
    await act(async () => { await expect(result.current.startBatch('model', [{ filename: 'part' }])).rejects.toThrow('catalog unavailable') })
    expect(result.current.batchDownloading.model).toBeUndefined()
    await act(async () => { await result.current.startBatch('model', [{ filename: 'part' }]) })
    expect(downloadFile).toHaveBeenCalledTimes(2)
  })
})

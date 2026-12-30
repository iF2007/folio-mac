import { describe, expect, it } from 'vitest'
import { completeDownloadFile, downloadProgressScale, mapPool, summarizeDownloadProgress } from './downloadPool'

describe('mapPool', () => {
  it('runs independent jobs together and keeps the concurrency cap', async () => {
    let active = 0
    let peak = 0
    const seen: number[] = []
    await mapPool([1, 2, 3, 4, 5], 2, async (item) => {
      active += 1
      peak = Math.max(peak, active)
      await new Promise((resolve) => setTimeout(resolve, 20))
      seen.push(item)
      active -= 1
    })
    expect(peak).toBe(2)
    expect(seen.sort((a, b) => a - b)).toEqual([1, 2, 3, 4, 5])
  })

  it('stops taking new jobs after the first failure', async () => {
    const started: number[] = []
    await expect(
      mapPool([1, 2, 3, 4], 2, async (item) => {
        started.push(item)
        if (item === 1) throw new Error('download failed')
        await new Promise((resolve) => setTimeout(resolve, 30))
      }),
    ).rejects.toThrow('download failed')
    expect(started).toContain(1)
    expect(started.length).toBeLessThan(4)
  })
})

describe('batch download progress', () => {
  it('uses a verified final size or a known file size, never the last chunk as an unknown file total', () => {
    const partial = { downloaded: 20 }
    const unknown = completeDownloadFile(partial)
    const known = completeDownloadFile({ ...partial, total: 80 })
    expect(summarizeDownloadProgress([unknown, known])).toEqual({ doneFiles: 2, totalFiles: 2, downloadedBytes: 100, totalBytes: 0 })
    expect(completeDownloadFile(known, 60)).toEqual({ done: true, downloaded: 60, total: 60 })
    expect(downloadProgressScale(summarizeDownloadProgress([]))).toBeNull()
  })

  it('keeps an incomplete transfer below 100 percent even after rounding', () => {
    expect(downloadProgressScale(summarizeDownloadProgress([{ downloaded: 999, total: 1000 }]))?.percent).toBe(99)
  })
})

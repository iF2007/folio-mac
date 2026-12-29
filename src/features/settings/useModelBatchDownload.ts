import { useCallback, useRef, useState } from 'react'
import { mapPool, SETUP_DOWNLOAD_CONCURRENCY } from '@/lib/downloadPool'
import type { ModelCatalogStatus, ModelDownloadProgressEvent } from '@/lib/ipc'

export interface FileDownloadProgress {
  downloaded: number
  total?: number | null
}

export interface ModelBatchProgress {
  doneFiles: number
  totalFiles: number
  downloadedBytes: number
  totalBytes: number
}

type FileByteMap = Map<string, { downloaded: number; total: number }>

function sumFileBytes(fileMap: FileByteMap): { downloadedBytes: number; totalBytes: number } {
  let downloadedBytes = 0
  let totalBytes = 0
  for (const entry of fileMap.values()) {
    downloadedBytes += entry.downloaded
    totalBytes += entry.total
  }
  return { downloadedBytes, totalBytes }
}

export interface UseModelBatchDownloadOptions {
  beforeStart?: () => boolean
  downloadFile: (
    modelId: string,
    filename: string,
    force: boolean,
  ) => Promise<{ ok: boolean; bytesWritten: number }>
  cancelFile: (modelId: string, filename: string) => void | Promise<unknown>
  onBatchFinished?: (args: {
    modelId: string
    completedAll: boolean
    anySucceeded: boolean
  }) => void | Promise<void>
  onCanceled?: (modelId: string) => void
}

/** Shared batch/single model download state, live progress aggregation, and cancellation. */
export function useModelBatchDownload(options: UseModelBatchDownloadOptions) {
  const optionsRef = useRef(options)
  optionsRef.current = options

  const [activeDownloads, setActiveDownloads] = useState<Record<string, boolean>>({})
  const [downloadProgress, setDownloadProgress] = useState<Record<string, FileDownloadProgress>>({})
  const [batchDownloading, setBatchDownloading] = useState<Record<string, boolean>>({})
  const [batchProgress, setBatchProgress] = useState<Record<string, ModelBatchProgress>>({})

  const batchDownloadingRef = useRef(batchDownloading)
  batchDownloadingRef.current = batchDownloading
  const cancelFlagsRef = useRef<Record<string, boolean>>({})
  const activeFilesRef = useRef<Record<string, Set<string>>>({})
  const fileBytesRef = useRef<Record<string, FileByteMap>>({})
  const metaRef = useRef<
    Record<string, { doneFiles: number; totalFiles: number; expectedTotalBytes: number }>
  >({})

  const recordProgressEvent = useCallback((evt: ModelDownloadProgressEvent) => {
    const key = `${evt.model_id}::${evt.filename}`
    setDownloadProgress((prev) => ({
      ...prev,
      [key]: { downloaded: evt.downloaded_bytes, total: evt.total_bytes ?? prev[key]?.total ?? null },
    }))
    const fileMap = fileBytesRef.current[evt.model_id]
    const meta = metaRef.current[evt.model_id]
    if (!fileMap || !meta) return
    const prevEntry = fileMap.get(evt.filename)
    const nextDownloaded = Math.max(prevEntry?.downloaded ?? 0, evt.downloaded_bytes)
    const nextTotal = Math.max(prevEntry?.total ?? 0, evt.total_bytes ?? 0, nextDownloaded)
    fileMap.set(evt.filename, { downloaded: nextDownloaded, total: nextTotal })
    const { downloadedBytes, totalBytes } = sumFileBytes(fileMap)
    setBatchProgress((prev) => ({
      ...prev,
      [evt.model_id]: {
        doneFiles: meta.doneFiles,
        totalFiles: meta.totalFiles,
        downloadedBytes,
        totalBytes: Math.max(meta.expectedTotalBytes, totalBytes),
      },
    }))
  }, [])

  const trackFile = useCallback(
    async (
      modelId: string,
      filename: string,
      task: () => Promise<{ ok: boolean; bytesWritten: number }>,
    ): Promise<{ ok: boolean; bytesWritten: number }> => {
      const dlKey = `${modelId}::${filename}`
      setActiveDownloads((prev) => ({ ...prev, [dlKey]: true }))
      try {
        return await task()
      } finally {
        setActiveDownloads((prev) => {
          const next = { ...prev }
          delete next[dlKey]
          return next
        })
        setDownloadProgress((prev) => {
          if (!(dlKey in prev)) return prev
          const next = { ...prev }
          delete next[dlKey]
          return next
        })
      }
    },
    [],
  )

  const startBatch = useCallback(
    async (
      modelId: string,
      files: ModelCatalogStatus['entry']['default_files'],
      opts?: { force?: boolean },
    ) => {
      if (batchDownloadingRef.current[modelId]) return
      if (optionsRef.current.beforeStart && !optionsRef.current.beforeStart()) return

      const force = Boolean(opts?.force)
      cancelFlagsRef.current[modelId] = false
      const activeFiles = new Set<string>()
      activeFilesRef.current[modelId] = activeFiles
      const expectedTotalBytes = files.reduce((sum, f) => sum + (f.size_bytes ?? 0), 0)
      const fileMap: FileByteMap = new Map(
        files.map((f) => [f.filename, { downloaded: 0, total: f.size_bytes ?? 0 }]),
      )
      fileBytesRef.current[modelId] = fileMap
      metaRef.current[modelId] = { doneFiles: 0, totalFiles: files.length, expectedTotalBytes }

      setBatchDownloading((prev) => ({ ...prev, [modelId]: true }))
      setBatchProgress((prev) => ({
        ...prev,
        [modelId]: { doneFiles: 0, totalFiles: files.length, downloadedBytes: 0, totalBytes: expectedTotalBytes },
      }))

      let anySucceeded = false
      let completedAll = false
      try {
        await mapPool(files, SETUP_DOWNLOAD_CONCURRENCY, async (file) => {
          if (cancelFlagsRef.current[modelId]) throw new Error('已取消模型下载。')
          activeFiles.add(file.filename)
          try {
            const result = await trackFile(modelId, file.filename, () =>
              optionsRef.current.downloadFile(modelId, file.filename, force),
            )
            if (!result.ok) throw new Error(`下载失败：${file.filename}`)
            anySucceeded = true
            const prevEntry = fileMap.get(file.filename)
            const doneSize = Math.max(prevEntry?.downloaded ?? 0, result.bytesWritten || file.size_bytes || 0)
            fileMap.set(file.filename, {
              downloaded: doneSize,
              total: Math.max(prevEntry?.total ?? 0, file.size_bytes ?? 0, doneSize),
            })
            const meta = metaRef.current[modelId]
            if (meta) {
              meta.doneFiles += 1
              const { downloadedBytes, totalBytes } = sumFileBytes(fileMap)
              setBatchProgress((prev) => ({
                ...prev,
                [modelId]: {
                  doneFiles: meta.doneFiles,
                  totalFiles: meta.totalFiles,
                  downloadedBytes,
                  totalBytes: Math.max(meta.expectedTotalBytes, totalBytes),
                },
              }))
            }
          } finally {
            activeFiles.delete(file.filename)
          }
        })
        completedAll = !cancelFlagsRef.current[modelId]
      } catch {
        // Individual errors are surfaced by downloadFile or cancellation notice.
      } finally {
        if (anySucceeded) {
          await optionsRef.current.onBatchFinished?.({ modelId, completedAll, anySucceeded })
        }
        delete activeFilesRef.current[modelId]
        delete fileBytesRef.current[modelId]
        delete metaRef.current[modelId]
        setBatchDownloading((prev) => {
          const next = { ...prev }
          delete next[modelId]
          return next
        })
        setBatchProgress((prev) => {
          const next = { ...prev }
          delete next[modelId]
          return next
        })
      }
    },
    [trackFile],
  )

  const cancelBatch = useCallback(async (modelId: string) => {
    cancelFlagsRef.current[modelId] = true
    const activeFiles = Array.from(activeFilesRef.current[modelId] ?? [])
    await Promise.allSettled(
      activeFiles.map((filename) => Promise.resolve(optionsRef.current.cancelFile(modelId, filename))),
    )
    optionsRef.current.onCanceled?.(modelId)
  }, [])

  return {
    activeDownloads,
    downloadProgress,
    batchDownloading,
    batchProgress,
    recordProgressEvent,
    trackFile,
    startBatch,
    cancelBatch,
  }
}

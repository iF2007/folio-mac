import { useCallback, useRef, useState } from 'react'
import {
  completeDownloadFile, mapPool, SETUP_DOWNLOAD_CONCURRENCY, summarizeDownloadProgress, updateDownloadFile,
  type FileDownloadProgress, type ModelBatchProgress,
} from '@/lib/downloadPool'
import type { ModelCatalogStatus, ModelDownloadProgressEvent } from '@/lib/ipc'

export type { FileDownloadProgress, ModelBatchProgress } from '@/lib/downloadPool'

type FileByteMap = Map<string, FileDownloadProgress>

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

  const cancelFlagsRef = useRef<Record<string, boolean>>({})
  const activeFilesRef = useRef<Record<string, Set<string>>>({})
  const fileBytesRef = useRef<Record<string, FileByteMap>>({})
  const publishBatchProgress = useCallback((modelId: string, files: FileByteMap) => {
    const progress = summarizeDownloadProgress(files.values())
    setBatchProgress((prev) => ({ ...prev, [modelId]: progress }))
  }, [])

  const recordProgressEvent = useCallback((evt: ModelDownloadProgressEvent) => {
    const key = `${evt.model_id}::${evt.filename}`
    setDownloadProgress((prev) => ({
      ...prev,
      [key]: updateDownloadFile(prev[key] ?? { downloaded: 0 }, evt.downloaded_bytes, evt.total_bytes),
    }))
    const fileMap = fileBytesRef.current[evt.model_id]
    const file = fileMap?.get(evt.filename)
    if (!file || file.done) return
    fileMap.set(evt.filename, updateDownloadFile(file, evt.downloaded_bytes, evt.total_bytes))
    publishBatchProgress(evt.model_id, fileMap)
  }, [publishBatchProgress])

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
      if (fileBytesRef.current[modelId]) return
      if (optionsRef.current.beforeStart && !optionsRef.current.beforeStart()) return

      const force = Boolean(opts?.force)
      cancelFlagsRef.current[modelId] = false
      const activeFiles = new Set<string>()
      activeFilesRef.current[modelId] = activeFiles
      const fileMap: FileByteMap = new Map(
        files.map((f) => [f.filename, { downloaded: 0, total: f.size_bytes ?? 0 }]),
      )
      fileBytesRef.current[modelId] = fileMap

      setBatchDownloading((prev) => ({ ...prev, [modelId]: true }))
      publishBatchProgress(modelId, fileMap)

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
            fileMap.set(file.filename, completeDownloadFile(fileMap.get(file.filename)!, result.bytesWritten))
            publishBatchProgress(modelId, fileMap)
          } finally {
            activeFiles.delete(file.filename)
          }
        })
        completedAll = !cancelFlagsRef.current[modelId]
      } catch {
        // Individual errors are surfaced by downloadFile or cancellation notice.
      } finally {
        try {
          if (anySucceeded) await optionsRef.current.onBatchFinished?.({ modelId, completedAll, anySucceeded })
        } finally {
          delete activeFilesRef.current[modelId]
          delete fileBytesRef.current[modelId]
          delete cancelFlagsRef.current[modelId]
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
      }
    },
    [publishBatchProgress, trackFile],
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

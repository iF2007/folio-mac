/** Run independent downloads with a fixed concurrency cap. */
export async function mapPool<T>(
  items: readonly T[],
  concurrency: number,
  worker: (item: T, index: number) => Promise<void>,
): Promise<void> {
  if (items.length === 0) return
  const limit = Math.max(1, Math.min(concurrency, items.length))
  let next = 0
  let firstError: unknown

  async function run() {
    while (firstError === undefined) {
      const index = next
      next += 1
      if (index >= items.length) return
      try {
        await worker(items[index], index)
      } catch (err) {
        firstError = err
        return
      }
    }
  }

  await Promise.all(Array.from({ length: limit }, () => run()))
  if (firstError !== undefined) throw firstError
}

export const SETUP_DOWNLOAD_CONCURRENCY = 4

export interface FileDownloadProgress {
  downloaded: number
  total?: number | null
  done?: boolean
}

export interface ModelBatchProgress {
  doneFiles: number
  totalFiles: number
  downloadedBytes: number
  totalBytes: number
}

export function updateDownloadFile(file: FileDownloadProgress, downloaded: number, total?: number | null): FileDownloadProgress {
  if (file.done) return file
  return { downloaded: Math.max(file.downloaded, downloaded), total: total && total > 0 ? total : file.total }
}

export function completeDownloadFile(file: FileDownloadProgress, bytesWritten?: number): FileDownloadProgress {
  if (bytesWritten != null && bytesWritten > 0) return { downloaded: bytesWritten, total: bytesWritten, done: true }
  return { downloaded: Math.max(file.total ?? 0, file.downloaded), total: file.total, done: true }
}

/** A partial sum of file sizes cannot serve as the byte denominator for the whole batch. */
export function summarizeDownloadProgress(files: Iterable<FileDownloadProgress>): ModelBatchProgress {
  let doneFiles = 0, totalFiles = 0, downloadedBytes = 0, totalBytes = 0
  let allSizesKnown = true
  for (const file of files) {
    totalFiles += 1
    if (file.done) doneFiles += 1
    downloadedBytes += file.downloaded
    if (file.total && file.total > 0 && file.total >= file.downloaded) totalBytes += file.total
    else allSizesKnown = false
  }
  return { doneFiles, totalFiles, downloadedBytes, totalBytes: allSizesKnown ? totalBytes : 0 }
}

export function downloadProgressScale({ doneFiles, totalFiles, downloadedBytes, totalBytes }: ModelBatchProgress) {
  if (totalBytes > 0) {
    const percent = downloadedBytes >= totalBytes ? 100 : Math.min(99, Math.round(downloadedBytes / totalBytes * 100))
    return { value: percent, max: 100, percent, valueText: `${percent}%` }
  }
  return totalFiles > 0 ? { value: doneFiles, max: totalFiles, percent: null, valueText: `已完成 ${doneFiles} / ${totalFiles} 个文件` } : null
}

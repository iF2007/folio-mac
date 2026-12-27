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

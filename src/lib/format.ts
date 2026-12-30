/** Human-readable model file size. Sub-megabyte files stay visible instead of rounding to 0.0 MB. */
export function formatModelBytes(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes < 0) return ''
  if (bytes < 1000) return `${Math.round(bytes)} B`
  if (bytes < 1_000_000) {
    const kb = bytes / 1000
    return `${kb < 10 ? kb.toFixed(1) : kb.toFixed(0)} KB`
  }
  return `${(bytes / 1_000_000).toFixed(1)} MB`
}

export async function writeClipboardText(text: string): Promise<boolean> {
  if (!text || !navigator.clipboard?.writeText) return false
  try {
    await navigator.clipboard.writeText(text)
    return true
  } catch {
    return false
  }
}

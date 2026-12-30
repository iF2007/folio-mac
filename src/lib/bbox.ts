import { getMessages, type Locale } from './i18n'
import type { NormalizedRect } from './ipc'

const DEFAULT_RECT: NormalizedRect = { x0: 0.06, y0: 0.06, x1: 0.94, y1: 0.14 }

/** Parse a normalized `[0, 1]` bbox JSON string, returning `null` if malformed. */
export function parseBbox(raw: string): NormalizedRect | null {
  try {
    const v = JSON.parse(raw) as Partial<NormalizedRect>
    if (
      typeof v.x0 === 'number' &&
      typeof v.y0 === 'number' &&
      typeof v.x1 === 'number' &&
      typeof v.y1 === 'number'
    ) {
      return { x0: v.x0, y0: v.y0, x1: v.x1, y1: v.y1 }
    }
  } catch {
    return null
  }
  return null
}

/** Parse a normalized bbox JSON string, falling back to a default single-line box. */
export function parseBboxOrDefault(raw: string): NormalizedRect {
  return parseBbox(raw) ?? DEFAULT_RECT
}

/** Format a cropped region reference cleanly for display in Companion context chips. */
export function formatRegionLabel(rect: NormalizedRect, pageIdx: number, locale: Locale = 'zh-CN'): string {
  const coords = `(${rect.x0.toFixed(2)}, ${rect.y0.toFixed(2)})–(${rect.x1.toFixed(2)}, ${rect.y1.toFixed(2)})`
  return getMessages(locale).reader.regionLabel(pageIdx + 1, coords)
}

import { describe, expect, it } from 'vitest'
import { formatModelBytes } from './format'

describe('formatModelBytes', () => {
  it('keeps small MinerU sidecar files readable', () => {
    expect(formatModelBytes(711)).toBe('711 B')
    expect(formatModelBytes(1482)).toBe('1.5 KB')
    expect(formatModelBytes(150_752)).toBe('151 KB')
    expect(formatModelBytes(9_880_512)).toBe('9.9 MB')
  })
})

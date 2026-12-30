import { SegmentedControl } from '@/components/ui/segmented-control'
import { FONT_LABELS } from '@/lib/copy'
import type { ReaderTypography } from '@/lib/ipc'

const sliders = [
  { key: 'font_size_px', label: '字号', min: 13, max: 22, step: 1, format: (v: number) => `${v} px` },
  { key: 'line_height', label: '行高', min: 1.4, max: 2.1, step: 0.05, format: (v: number) => v.toFixed(2) },
  { key: 'measure_ch', label: '栏宽', min: 52, max: 88, step: 2, format: (v: number) => `${v} ch` },
  { key: 'preload_pages', label: '预载页数', min: 0, max: 5, step: 1, format: (v: number) => `前后 ${v} 页` },
] as const
const fonts = (['sans', 'serif'] as const).map((value) => ({ value, label: FONT_LABELS[value] }))

export function FontFamilySelect({ value, onChange, ariaLabel }: {
  value: ReaderTypography['font_family']
  onChange: (family: ReaderTypography['font_family']) => void
  ariaLabel: string
}) {
  return <SegmentedControl ariaLabel={ariaLabel} size="sm" value={value} options={fonts} onValueChange={onChange} />
}

export function TypographySliders({ typography, onChange, includePreload = false, idPrefix }: {
  typography: ReaderTypography
  onChange: (patch: Partial<ReaderTypography>) => void
  includePreload?: boolean
  idPrefix?: string
}) {
  return sliders.filter((s) => includePreload || s.key !== 'preload_pages').map(({ key, label, min, max, step, format }) => (
    <label key={key} className="block space-y-1 text-xs">
      <span className="flex justify-between text-ink-secondary tabular-nums"><span>{label}</span><span>{format(typography[key])}</span></span>
      <input id={idPrefix ? idPrefix + '-' + key : undefined} aria-label={label} type="range" min={min} max={max} step={step} value={typography[key]} onChange={(event) => onChange({ [key]: Number(event.target.value) })} className="w-full" />
    </label>
  ))
}

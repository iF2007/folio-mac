import { SegmentedControl } from '@/components/ui/segmented-control'
import { useI18n } from '@/lib/i18n'
import type { ReaderTypography } from '@/lib/ipc'

const sliders = [
  { key: 'font_size_px', min: 13, max: 22, step: 1, format: (v: number) => `${v} px` },
  { key: 'line_height', min: 1.4, max: 2.1, step: 0.05, format: (v: number) => v.toFixed(2) },
  { key: 'measure_ch', min: 52, max: 88, step: 2, format: (v: number) => `${v} ch` },
  { key: 'preload_pages', min: 0, max: 5, step: 1 },
] as const

export function FontFamilySelect({ value, onChange, ariaLabel }: {
  value: ReaderTypography['font_family']
  onChange: (family: ReaderTypography['font_family']) => void
  ariaLabel: string
}) {
  const { t } = useI18n()
  const fonts = (['sans', 'serif'] as const).map((val) => ({ value: val, label: t.font[val] }))
  return <SegmentedControl ariaLabel={ariaLabel} size="sm" value={value} options={fonts} onValueChange={onChange} />
}

export function TypographySliders({ typography, onChange, includePreload = false, idPrefix }: {
  typography: ReaderTypography
  onChange: (patch: Partial<ReaderTypography>) => void
  includePreload?: boolean
  idPrefix?: string
}) {
  const { t } = useI18n()
  return sliders.filter((s) => includePreload || s.key !== 'preload_pages').map((s) => {
    const label = t.typography[s.key]
    const display = 'format' in s ? s.format(typography[s.key]) : t.typography.preloadFormat(typography[s.key])
    return (
      <label key={s.key} className="block space-y-1 text-xs">
        <span className="flex justify-between text-ink-secondary tabular-nums"><span>{label}</span><span>{display}</span></span>
        <input id={idPrefix ? idPrefix + '-' + s.key : undefined} aria-label={label} type="range" min={s.min} max={s.max} step={s.step} value={typography[s.key]} onChange={(event) => onChange({ [s.key]: Number(event.target.value) })} className="w-full" />
      </label>
    )
  })
}

import { SegmentedControl, type SegmentedControlOption } from '@/components/ui/segmented-control'
import { MODEL_SOURCE_META, PYPI_MIRROR_META } from '@/lib/copy'
import { useI18n } from '@/lib/i18n'
import type { ModelSource, PypiMirror } from '@/lib/ipc'

interface SourceSelectorProps<T extends string> {
  value: T
  onChange: (value: T) => void
  disabled?: boolean
  label?: string
  testIdPrefix?: string
  layout?: 'inline' | 'between'
}

function SourceSelectorRow<T extends string>({
  label, layout = 'inline', value, onChange, options, disabled, testIdPrefix,
}: SourceSelectorProps<T> & { label: string; options: ReadonlyArray<SegmentedControlOption<T>> }) {
  const between = layout === 'between'
  return (
    <div className={between ? 'flex flex-wrap items-center justify-between gap-2' : 'flex flex-wrap items-center gap-2'}>
      <span className={between ? 'text-xs font-medium text-ink' : 'min-w-[88px] shrink-0 text-[11px] text-ink-muted'}>{label}</span>
      <SegmentedControl value={value} onValueChange={onChange} options={options} ariaLabel={label}
        size="sm" disabled={disabled} testIdPrefix={testIdPrefix} />
    </div>
  )
}

export interface ModelSourceSelectorProps extends SourceSelectorProps<ModelSource> {
  includeLocal?: boolean
  showHint?: boolean
}

export function ModelSourceSelector({
  value, includeLocal = true, label, showHint = false, ...props
}: ModelSourceSelectorProps) {
  const { t } = useI18n()
  const sources = includeLocal ? MODEL_SOURCE_META : MODEL_SOURCE_META.filter((src) => src.id !== 'local')
  return (
    <div className="space-y-1.5">
      <SourceSelectorRow {...props} value={value} label={label ?? t.serviceHub.modelSourceTitle} options={sources.map((src) => ({ value: src.id, label: t.modelSources[src.id] }))} />
      {showHint && value === 'local' && (
        <p className="text-[11px] text-ink-secondary">{t.serviceHub.localModeNoRemote}</p>
      )}
    </div>
  )
}

export type PypiMirrorSelectorProps = SourceSelectorProps<PypiMirror>

export function PypiMirrorSelector({ label, ...props }: PypiMirrorSelectorProps) {
  const { t } = useI18n()
  const options = PYPI_MIRROR_META.map((mirror) => ({ value: mirror.id, label: t.pypiMirrors[mirror.id] }))
  return <SourceSelectorRow {...props} label={label ?? t.serviceHub.pypiMirrorTitle} options={options} />
}

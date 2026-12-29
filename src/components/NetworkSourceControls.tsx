import { SegmentedControl } from '@/components/ui/segmented-control'
import { MODEL_SOURCE_META, PYPI_MIRROR_META, SERVICE_HUB_COPY } from '@/lib/copy'
import type { ModelSource, PypiMirror } from '@/lib/ipc'

export interface ModelSourceSelectorProps {
  value: ModelSource
  onChange: (source: ModelSource) => void
  includeLocal?: boolean
  disabled?: boolean
  label?: string
  testIdPrefix?: string
  showHint?: boolean
  layout?: 'inline' | 'between'
}

export function ModelSourceSelector({
  value,
  onChange,
  includeLocal = true,
  disabled = false,
  label = SERVICE_HUB_COPY.modelSourceTitle,
  testIdPrefix,
  showHint = false,
  layout = 'inline',
}: ModelSourceSelectorProps) {
  const options = (
    includeLocal ? MODEL_SOURCE_META : MODEL_SOURCE_META.filter((src) => src.id !== 'local')
  ).map((src) => ({
    value: src.id,
    label: src.label,
  }))

  return (
    <div className="space-y-1.5">
      <div
        className={
          layout === 'between'
            ? 'flex flex-wrap items-center justify-between gap-2'
            : 'flex flex-wrap items-center gap-2'
        }
      >
        <span
          className={
            layout === 'between'
              ? 'text-xs font-medium text-ink'
              : 'min-w-[88px] shrink-0 text-[11px] text-ink-muted'
          }
        >
          {label}
        </span>
        <SegmentedControl
          value={value}
          onValueChange={onChange}
          options={options}
          ariaLabel={label}
          size="sm"
          disabled={disabled}
          testIdPrefix={testIdPrefix}
        />
      </div>

      {showHint && value === 'hf_mirror' && (
        <p className="font-mono text-[11px] text-ink-secondary">{SERVICE_HUB_COPY.hfMirrorEnvHint}</p>
      )}
      {showHint && value === 'local' && (
        <p className="text-[11px] text-ink-secondary">{SERVICE_HUB_COPY.localModeNoRemote}</p>
      )}
    </div>
  )
}

export interface PypiMirrorSelectorProps {
  value: PypiMirror
  onChange: (mirror: PypiMirror) => void
  disabled?: boolean
  label?: string
  testIdPrefix?: string
  layout?: 'inline' | 'between'
}

export function PypiMirrorSelector({
  value,
  onChange,
  disabled = false,
  label = SERVICE_HUB_COPY.pypiMirrorTitle,
  testIdPrefix,
  layout = 'inline',
}: PypiMirrorSelectorProps) {
  const options = PYPI_MIRROR_META.map((mirror) => ({
    value: mirror.id,
    label: mirror.label,
  }))

  return (
    <div
      className={
        layout === 'between'
          ? 'flex flex-wrap items-center justify-between gap-2'
          : 'flex flex-wrap items-center gap-2'
      }
    >
      <span
        className={
          layout === 'between'
            ? 'text-xs font-medium text-ink'
            : 'min-w-[88px] shrink-0 text-[11px] text-ink-muted'
        }
      >
        {label}
      </span>
      <SegmentedControl
        value={value}
        onValueChange={onChange}
        options={options}
        ariaLabel={label}
        size="sm"
        disabled={disabled}
        testIdPrefix={testIdPrefix}
      />
    </div>
  )
}

import { Button } from '@/components/ui/button'
import { MODEL_SOURCE_META, PYPI_MIRROR_META, SERVICE_HUB_COPY } from '@/lib/copy'
import type { ModelSource, PypiMirror } from '@/lib/ipc'
import { cn } from '@/lib/utils'

export interface ModelSourceSelectorProps {
  value: ModelSource
  onChange: (source: ModelSource) => void
  /** Retained for backwards compatibility with existing callers; selector strictly renders 3 sources. */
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
  includeLocal: _includeLocal,
  disabled = false,
  label = SERVICE_HUB_COPY.modelSourceTitle,
  testIdPrefix,
  showHint = false,
  layout = 'inline',
}: ModelSourceSelectorProps) {
  void _includeLocal

  return (
    <div className="space-y-1.5">
      <div
        className={
          layout === 'between'
            ? 'flex flex-wrap items-center justify-between gap-2'
            : 'flex flex-wrap items-center gap-1.5'
        }
        role="group"
        aria-label={label}
      >
        <span className={layout === 'between' ? 'text-xs font-medium text-ink' : 'text-[11px] text-ink-muted'}>
          {label}
        </span>
        <div className="flex flex-wrap items-center gap-1.5">
          {MODEL_SOURCE_META.map((src) => {
            const active = value === src.id
            return (
              <Button
                key={src.id}
                type="button"
                size="sm"
                variant={active ? 'default' : 'secondary'}
                aria-pressed={active}
                disabled={disabled}
                onClick={() => onChange(src.id)}
                data-testid={testIdPrefix ? `${testIdPrefix}-${src.id}` : undefined}
                className={cn(
                  active
                    ? 'font-semibold shadow-xs ring-1 ring-selected-ring'
                    : 'text-ink-secondary',
                )}
              >
                {src.label}
              </Button>
            )
          })}
        </div>
      </div>

      {showHint && value === 'hf_mirror' && (
        <p className="font-mono text-[11px] text-ink-secondary">{SERVICE_HUB_COPY.hfMirrorEnvHint}</p>
      )}
      {value === 'local' && (
        <p
          className="text-[11px] text-ink-secondary"
          data-testid="legacy-local-source-hint"
        >
          {SERVICE_HUB_COPY.legacyLocalSourceHint}
        </p>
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
}

export function PypiMirrorSelector({
  value,
  onChange,
  disabled = false,
  label = SERVICE_HUB_COPY.pypiMirrorTitle,
  testIdPrefix,
}: PypiMirrorSelectorProps) {
  return (
    <div className="flex flex-wrap items-center gap-1.5" role="group" aria-label={label}>
      <span className="text-[11px] text-ink-muted">{label}</span>
      {PYPI_MIRROR_META.map((mirror) => {
        const active = value === mirror.id
        return (
          <Button
            key={mirror.id}
            type="button"
            size="sm"
            variant={active ? 'default' : 'secondary'}
            aria-pressed={active}
            disabled={disabled}
            onClick={() => onChange(mirror.id)}
            data-testid={testIdPrefix ? `${testIdPrefix}-${mirror.id}` : undefined}
            className={cn(
              active
                ? 'font-semibold shadow-xs ring-1 ring-selected-ring'
                : 'text-ink-secondary',
            )}
          >
            {mirror.label}
          </Button>
        )
      })}
    </div>
  )
}

import { Badge } from '@/components/ui/badge'
import { LabeledInput } from '@/components/ui/section'
import { SegmentedControl } from '@/components/ui/segmented-control'
import { useI18n } from '@/lib/i18n'
import type { CapabilityId } from '@/lib/ipc'
import { cn } from '@/lib/utils'

export type CustomCloudWireProtocol = 'openai_compat' | 'anthropic_messages'
export const CUSTOM_CLOUD_CAPABILITY_OPTIONS: ReadonlyArray<CapabilityId> = ['ocr', 'chat', 'vision_qa', 'translation', 'embedding', 'reranker', 'postprocess']
export const CUSTOM_CLOUD_PROTOCOLS: ReadonlyArray<{ id: CustomCloudWireProtocol; label: string }> = [
  { id: 'openai_compat', label: 'OpenAI 兼容' },
  { id: 'anthropic_messages', label: 'Anthropic Messages' },
]

export interface CustomCloudGatewayFieldsProps {
  idPrefix: string; testIdPrefix: 'new-cloud-gw' | 'custom-cloud'; name: string; baseUrl?: string
  protocol: CustomCloudWireProtocol; capabilities: CapabilityId[]; modelsText: string; notes: string
  error?: string | null; showBaseUrl?: boolean
  onNameChange: (v: string) => void; onBaseUrlChange?: (v: string) => void
  onProtocolChange: (v: CustomCloudWireProtocol) => void; onToggleCapability: (cap: CapabilityId) => void
  onModelsTextChange: (v: string) => void; onNotesChange: (v: string) => void
}

/** Shared create/edit metadata fields for custom cloud gateways. */
export function CustomCloudGatewayFields({
  idPrefix, testIdPrefix, name, baseUrl = '', protocol, capabilities, modelsText, notes, error, showBaseUrl = false,
  onNameChange, onBaseUrlChange, onProtocolChange, onToggleCapability, onModelsTextChange, onNotesChange,
}: CustomCloudGatewayFieldsProps) {
  const { t } = useI18n()
  const g = t.customGateway
  const isCreate = testIdPrefix === 'new-cloud-gw'
  const protocols: ReadonlyArray<{ id: CustomCloudWireProtocol; label: string }> = [
    { id: 'openai_compat', label: g.protocolOpenAI },
    { id: 'anthropic_messages', label: g.protocolAnthropic },
  ]
  return (
    <div className="space-y-3">
      <div className={cn('grid items-start gap-2.5 sm:grid-cols-2', showBaseUrl && 'lg:grid-cols-3')}>
        <LabeledInput
          id={`${idPrefix}-name`} label={g.nameLabel} value={name} onChange={onNameChange} mono={false}
          placeholder={g.namePlaceholder}
          testId={isCreate ? 'new-cloud-gw-name' : 'custom-cloud-name-input'}
        />
        {showBaseUrl && (
          <LabeledInput
            id={`${idPrefix}-url`} label={g.urlLabel} value={baseUrl} onChange={(v) => onBaseUrlChange?.(v)}
            placeholder="https://gateway.example.com/v1" testId="new-cloud-gw-url"
          />
        )}
        <div className="space-y-1.5 text-xs">
          <span className="flex h-5 items-center text-ink-secondary">{g.protocolLabel}</span>
          <div className="flex h-8 items-center">
            <SegmentedControl
              value={protocol} onValueChange={onProtocolChange} size="sm"
              ariaLabel={isCreate ? g.ariaNewProto : g.ariaEditProto}
              options={protocols.map((p) => ({
                value: p.id, label: p.label,
                testId: isCreate ? (p.id === 'openai_compat' ? 'new-cloud-gw-proto-openai' : 'new-cloud-gw-proto-anthropic') : `custom-cloud-proto-${p.id}`,
              }))}
            />
          </div>
        </div>
      </div>

      <fieldset className="text-xs">
        <legend className="mb-1.5 text-ink-secondary">{g.capsLegend}</legend>
        <div className="flex flex-wrap gap-1.5">
          {CUSTOM_CLOUD_CAPABILITY_OPTIONS.map((cap) => {
            const checked = capabilities.includes(cap)
            return (
              <label key={cap} data-testid={`${testIdPrefix}-cap-${cap}`} className="inline-flex cursor-pointer">
                <Badge tone={checked ? 'cloud' : 'neutral'} className="rounded-md px-2 py-1 transition-colors">
                  <input type="checkbox" checked={checked} onChange={() => onToggleCapability(cap)} className="h-3 w-3 accent-accent-blue" />
                  {t.capabilityShort[cap]}
                </Badge>
              </label>
            )
          })}
        </div>
      </fieldset>

      <div className="grid items-start gap-2.5 sm:grid-cols-2">
        <LabeledInput
          id={`${idPrefix}-models`} label={g.modelsLabel}
          value={modelsText} onChange={onModelsTextChange} placeholder="gpt-4.1-mini, text-embedding-3-small"
          testId={isCreate ? 'new-cloud-gw-models' : 'custom-cloud-models-input'}
        />
        <LabeledInput
          id={`${idPrefix}-notes`} label={g.notesLabel} value={notes} onChange={onNotesChange} mono={false}
          testId={isCreate ? 'new-cloud-gw-notes' : 'custom-cloud-notes-input'}
        />
      </div>
      {error && <p role="alert" data-testid={isCreate ? 'new-cloud-gw-error' : 'custom-cloud-meta-error'} className="text-[11px] text-danger">{error}</p>}
    </div>
  )
}

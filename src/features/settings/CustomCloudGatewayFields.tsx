import { LabeledInput } from '@/components/ui/section'
import { SegmentedControl } from '@/components/ui/segmented-control'
import { CAPABILITY_SHORT_LABELS } from '@/lib/copy'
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
  const isCreate = testIdPrefix === 'new-cloud-gw'
  return (
    <div className="space-y-3">
      <div className={cn('grid items-start gap-2.5 sm:grid-cols-2', showBaseUrl && 'lg:grid-cols-3')}>
        <LabeledInput
          id={`${idPrefix}-name`} label="网关名称" value={name} onChange={onNameChange} mono={false}
          placeholder={isCreate ? '例如：公司 OpenAI 网关' : '例如：公司网关 / 自建 One API'}
          testId={isCreate ? 'new-cloud-gw-name' : 'custom-cloud-name-input'}
        />
        {showBaseUrl && (
          <LabeledInput
            id={`${idPrefix}-url`} label="接口地址（Base URL）" value={baseUrl} onChange={(v) => onBaseUrlChange?.(v)}
            placeholder="https://gateway.example.com/v1" testId="new-cloud-gw-url"
          />
        )}
        <div className="space-y-1.5 text-xs">
          <span className="flex h-5 items-center text-ink-secondary">{isCreate ? '协议' : '供应商协议'}</span>
          <div className="flex h-8 items-center">
            <SegmentedControl
              value={protocol} onValueChange={onProtocolChange} size="sm"
              ariaLabel={isCreate ? '新云端网关协议' : '自定义云端网关协议'}
              options={CUSTOM_CLOUD_PROTOCOLS.map((p) => ({
                value: p.id, label: p.label,
                testId: isCreate ? (p.id === 'openai_compat' ? 'new-cloud-gw-proto-openai' : 'new-cloud-gw-proto-anthropic') : `custom-cloud-proto-${p.id}`,
              }))}
            />
          </div>
        </div>
      </div>

      <div className="space-y-1.5 text-xs">
        <span className="block text-ink-secondary">{isCreate ? '能力标签（按需勾选）' : '支持的能力标签（可多选）'}</span>
        <div className="flex flex-wrap gap-1.5">
          {CUSTOM_CLOUD_CAPABILITY_OPTIONS.map((cap) => {
            const checked = capabilities.includes(cap)
            return (
              <label key={cap} data-testid={`${testIdPrefix}-cap-${cap}`}
                className={cn('inline-flex cursor-pointer items-center gap-1.5 rounded-md border px-2 py-1 text-[11px] transition-colors', checked ? 'border-cloud-border bg-cloud-bg font-medium text-cloud-text' : 'border-hairline bg-surface-elevated text-ink-secondary hover:text-ink')}
              >
                <input type="checkbox" checked={checked} onChange={() => onToggleCapability(cap)} className="h-3 w-3 accent-accent-blue" />
                <span>{CAPABILITY_SHORT_LABELS[cap]}</span>
              </label>
            )
          })}
        </div>
      </div>

      <div className="grid items-start gap-2.5 sm:grid-cols-2">
        <LabeledInput
          id={`${idPrefix}-models`} label={isCreate ? '默认模型（逗号分隔，可选）' : '预置模型列表（逗号分隔，可选）'}
          value={modelsText} onChange={onModelsTextChange} placeholder="gpt-4.1-mini, text-embedding-3-small"
          testId={isCreate ? 'new-cloud-gw-models' : 'custom-cloud-models-input'}
        />
        <LabeledInput
          id={`${idPrefix}-notes`} label={isCreate ? '备注（可选）' : '备注说明（可选）'} value={notes} onChange={onNotesChange} mono={false}
          placeholder={isCreate ? '例如：内部代理网关' : '例如：中转 API，支持问答与向量'}
          testId={isCreate ? 'new-cloud-gw-notes' : 'custom-cloud-notes-input'}
        />
      </div>
      {error && <p role="alert" data-testid={isCreate ? 'new-cloud-gw-error' : 'custom-cloud-meta-error'} className="text-[11px] text-danger">{error}</p>}
    </div>
  )
}

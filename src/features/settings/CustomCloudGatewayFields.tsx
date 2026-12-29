import { SegmentedControl } from '@/components/ui/segmented-control'
import { CAPABILITY_SHORT_LABELS } from '@/lib/copy'
import type { CapabilityId } from '@/lib/ipc'
import { cn } from '@/lib/utils'

export type CustomCloudWireProtocol = 'openai_compat' | 'anthropic_messages'

export const CUSTOM_CLOUD_CAPABILITY_OPTIONS: ReadonlyArray<CapabilityId> = [
  'ocr',
  'chat',
  'vision_qa',
  'translation',
  'embedding',
  'reranker',
  'postprocess',
]

export const CUSTOM_CLOUD_PROTOCOLS: ReadonlyArray<{
  id: CustomCloudWireProtocol
  label: string
}> = [
  { id: 'openai_compat', label: 'OpenAI 兼容' },
  { id: 'anthropic_messages', label: 'Anthropic Messages' },
]

export interface CustomCloudGatewayFieldsProps {
  idPrefix: string
  testIdPrefix: 'new-cloud-gw' | 'custom-cloud'
  name: string
  baseUrl?: string
  protocol: CustomCloudWireProtocol
  capabilities: CapabilityId[]
  modelsText: string
  notes: string
  error?: string | null
  showBaseUrl?: boolean
  onNameChange: (v: string) => void
  onBaseUrlChange?: (v: string) => void
  onProtocolChange: (v: CustomCloudWireProtocol) => void
  onToggleCapability: (cap: CapabilityId) => void
  onModelsTextChange: (v: string) => void
  onNotesChange: (v: string) => void
}

const INPUT_CLASS =
  'h-8 w-full rounded-md border border-hairline bg-surface-elevated px-2.5 text-xs text-ink focus:border-accent-blue focus:outline-none'

/** Shared create/edit metadata fields for custom cloud gateways. */
export function CustomCloudGatewayFields({
  idPrefix,
  testIdPrefix,
  name,
  baseUrl = '',
  protocol,
  capabilities,
  modelsText,
  notes,
  error,
  showBaseUrl = false,
  onNameChange,
  onBaseUrlChange,
  onProtocolChange,
  onToggleCapability,
  onModelsTextChange,
  onNotesChange,
}: CustomCloudGatewayFieldsProps) {
  const isCreate = testIdPrefix === 'new-cloud-gw'
  const nameTestId = isCreate ? 'new-cloud-gw-name' : 'custom-cloud-name-input'
  const modelsTestId = isCreate ? 'new-cloud-gw-models' : 'custom-cloud-models-input'
  const notesTestId = isCreate ? 'new-cloud-gw-notes' : 'custom-cloud-notes-input'
  const errorTestId = isCreate ? 'new-cloud-gw-error' : 'custom-cloud-meta-error'

  return (
    <div className="space-y-3">
      <div className={cn('grid items-start gap-2.5 sm:grid-cols-2', showBaseUrl && 'lg:grid-cols-3')}>
        <div className="space-y-1 text-xs">
          <label htmlFor={`${idPrefix}-name`} className="flex h-5 items-center text-ink-secondary">
            网关名称
          </label>
          <input
            id={`${idPrefix}-name`}
            type="text"
            value={name}
            onChange={(e) => onNameChange(e.target.value)}
            placeholder={isCreate ? '例如：公司 OpenAI 网关' : '例如：公司网关 / 自建 One API'}
            data-testid={nameTestId}
            className={INPUT_CLASS}
          />
        </div>

        {showBaseUrl && (
          <div className="space-y-1 text-xs">
            <label htmlFor={`${idPrefix}-url`} className="flex h-5 items-center text-ink-secondary">
              接口地址（Base URL）
            </label>
            <input
              id={`${idPrefix}-url`}
              type="text"
              value={baseUrl}
              onChange={(e) => onBaseUrlChange?.(e.target.value)}
              placeholder="https://gateway.example.com/v1"
              data-testid="new-cloud-gw-url"
              className={cn(INPUT_CLASS, 'font-mono')}
            />
          </div>
        )}

        <div className="space-y-1 text-xs">
          <span className="flex h-5 items-center text-ink-secondary">
            {isCreate ? '协议' : '供应商协议'}
          </span>
          <div className="flex h-8 items-center">
            <SegmentedControl
              value={protocol}
              onValueChange={onProtocolChange}
              ariaLabel={isCreate ? '新云端网关协议' : '自定义云端网关协议'}
              size="sm"
              options={CUSTOM_CLOUD_PROTOCOLS.map((p) => ({
                value: p.id,
                label: p.label,
                testId: isCreate
                  ? p.id === 'openai_compat'
                    ? 'new-cloud-gw-proto-openai'
                    : 'new-cloud-gw-proto-anthropic'
                  : `custom-cloud-proto-${p.id}`,
              }))}
            />
          </div>
        </div>
      </div>

      <div className="space-y-1.5 text-xs">
        <span className="block text-ink-secondary">
          {isCreate ? '能力标签（按需勾选）' : '支持的能力标签（可多选）'}
        </span>
        <div className="flex flex-wrap gap-1.5">
          {CUSTOM_CLOUD_CAPABILITY_OPTIONS.map((cap) => {
            const checked = capabilities.includes(cap)
            return (
              <label
                key={cap}
                data-testid={`${testIdPrefix}-cap-${cap}`}
                className={cn(
                  'inline-flex cursor-pointer items-center gap-1.5 rounded-md border px-2 py-1 text-[11px] transition-colors',
                  checked
                    ? 'border-cloud-border bg-cloud-bg font-medium text-cloud-text'
                    : 'border-hairline bg-surface-elevated text-ink-secondary hover:text-ink',
                )}
              >
                <input
                  type="checkbox"
                  checked={checked}
                  onChange={() => onToggleCapability(cap)}
                  className="h-3 w-3 accent-accent-blue"
                />
                <span>{CAPABILITY_SHORT_LABELS[cap]}</span>
              </label>
            )
          })}
        </div>
      </div>

      <div className="grid items-start gap-2.5 sm:grid-cols-2">
        <div className="space-y-1 text-xs">
          <label htmlFor={`${idPrefix}-models`} className="flex h-5 items-center text-ink-secondary">
            {isCreate ? '默认模型（逗号分隔，可选）' : '预置模型列表（逗号分隔，可选）'}
          </label>
          <input
            id={`${idPrefix}-models`}
            type="text"
            value={modelsText}
            onChange={(e) => onModelsTextChange(e.target.value)}
            placeholder="gpt-4.1-mini, text-embedding-3-small"
            data-testid={modelsTestId}
            className={cn(INPUT_CLASS, 'font-mono')}
          />
        </div>
        <div className="space-y-1 text-xs">
          <label htmlFor={`${idPrefix}-notes`} className="flex h-5 items-center text-ink-secondary">
            {isCreate ? '备注（可选）' : '备注说明（可选）'}
          </label>
          <input
            id={`${idPrefix}-notes`}
            type="text"
            value={notes}
            onChange={(e) => onNotesChange(e.target.value)}
            placeholder={isCreate ? '例如：内部代理网关' : '例如：中转 API，支持问答与向量'}
            data-testid={notesTestId}
            className={INPUT_CLASS}
          />
        </div>
      </div>

      {error && (
        <p role="alert" data-testid={errorTestId} className="text-[11px] text-danger">
          {error}
        </p>
      )}
    </div>
  )
}

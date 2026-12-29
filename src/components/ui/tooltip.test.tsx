import { act, fireEvent, render, screen } from '@testing-library/react'
import { afterEach, describe, expect, it, vi } from 'vitest'
// Intentionally import ipc BEFORE ocrEngines to guard against circular runtime TDZ bugs.
import { ipc, OVIS_OCR3_PROVIDER_ID } from '@/lib/ipc'
import {
  FALLBACK_OCR_ENGINE_DESCRIPTORS,
  getOcrEngineDescriptor,
  normalizeDpiForEngine,
  normalizeTierForEngine,
  withSyncedOcrRoute,
} from '@/lib/ocrEngines'
import { createDefaultServiceHubConfig } from '@/features/settings/defaults'
import { ModelCombobox } from './combobox'
import { InfoHint } from './info-hint'
import { SegmentedControl } from './segmented-control'
import {
  Tooltip,
  TOOLTIP_CLOSE_DELAY_MS,
  TOOLTIP_DELAY_MS,
  TooltipProvider,
} from './tooltip'

describe('Tooltip speed & rendering', () => {
  afterEach(() => {
    vi.useRealTimers()
  })

  it('uses a hover delay strictly below the 250ms baseline and <= 300ms', () => {
    expect(TOOLTIP_DELAY_MS).toBeGreaterThan(0)
    expect(TOOLTIP_DELAY_MS).toBeLessThan(250)
    expect(TOOLTIP_DELAY_MS).toBeLessThanOrEqual(300)
    expect(TOOLTIP_CLOSE_DELAY_MS).toBe(0)
  })

  it('opens tooltip popup within TOOLTIP_DELAY_MS on mouse hover', () => {
    vi.useFakeTimers()

    render(
      <TooltipProvider>
        <Tooltip content="在访达中查看">
          <button type="button">触发按钮</button>
        </Tooltip>
      </TooltipProvider>,
    )

    const button = screen.getByRole('button', { name: '触发按钮' })
    const triggerWrapper = button.parentElement as HTMLElement

    fireEvent.pointerEnter(triggerWrapper, { pointerType: 'mouse' })
    fireEvent.mouseEnter(triggerWrapper)
    fireEvent.mouseMove(triggerWrapper, { clientX: 10, clientY: 10 })

    act(() => {
      vi.advanceTimersByTime(TOOLTIP_DELAY_MS - 10)
    })
    expect(screen.queryByText('在访达中查看')).not.toBeInTheDocument()

    act(() => {
      vi.advanceTimersByTime(10)
    })
    const popup = screen.getByText('在访达中查看')
    expect(popup).toBeInTheDocument()
    expect(popup.className).toContain('max-w-xs')
    expect(popup.className).toContain('whitespace-normal')
  })
})

describe('InfoHint', () => {
  afterEach(() => {
    vi.useRealTimers()
  })

  it('renders an accessible info button and displays explanatory tooltip on hover', () => {
    vi.useFakeTimers()
    const reason = '当前后端尚未接入 GLM-OCR 自动托管推理，暂不开放应用内一键下载。'

    render(
      <TooltipProvider>
        <InfoHint content={reason} ariaLabel="查看不支持原因" testId="glm-info-hint" />
      </TooltipProvider>,
    )

    const button = screen.getByTestId('glm-info-hint')
    expect(button).toHaveAttribute('type', 'button')
    expect(button).toHaveAttribute('aria-label', '查看不支持原因')

    fireEvent.pointerEnter(button, { pointerType: 'mouse' })
    fireEvent.mouseEnter(button)
    fireEvent.mouseMove(button, { clientX: 10, clientY: 10 })

    act(() => {
      vi.advanceTimersByTime(TOOLTIP_DELAY_MS)
    })
    expect(screen.getByText(reason)).toBeInTheDocument()
  })

  it('opens explanatory tooltip on keyboard focus', () => {
    const reason = '离线锁已开启，禁止切换云端路由。'

    render(
      <TooltipProvider>
        <InfoHint content={reason} ariaLabel="查看离线锁说明" testId="focus-info-hint" />
      </TooltipProvider>,
    )

    const button = screen.getByTestId('focus-info-hint')
    fireEvent.focus(button)
    expect(screen.getByText(reason)).toBeInTheDocument()
  })
})

describe('ModelCombobox', () => {
  it('selects a preset option from the dropdown popover', () => {
    const onValueChange = vi.fn()
    render(
      <ModelCombobox
        value="MinerU-4.5-standard"
        onValueChange={onValueChange}
        options={['MinerU-4.5-flash', 'MinerU-4.5-basic', 'MinerU-4.5-standard']}
        ariaLabel="OCR 模型"
        inputTestId="ocr-model-input"
        triggerTestId="ocr-model-trigger"
      />,
    )

    fireEvent.click(screen.getByTestId('ocr-model-trigger'))
    const option = screen.getByRole('option', { name: 'MinerU-4.5-basic' })
    fireEvent.click(option)

    expect(onValueChange).toHaveBeenCalledWith('MinerU-4.5-basic')
  })

  it('commits a custom model ID on Enter and ignores IME composition Enter', () => {
    const onValueChange = vi.fn()
    render(
      <ModelCombobox
        value="deepseek-v4-pro"
        onValueChange={onValueChange}
        options={['deepseek-v4-pro', 'deepseek-flash']}
        ariaLabel="问答模型"
        inputTestId="chat-model-input"
      />,
    )

    const input = screen.getByTestId('chat-model-input')
    fireEvent.change(input, { target: { value: 'custom-model-v2' } })

    // Simulate IME composition Enter (keyCode 229 / isComposing)
    fireEvent.keyDown(input, { key: 'Enter', isComposing: true, keyCode: 229 })
    expect(onValueChange).not.toHaveBeenCalled()

    // Commit on normal Enter
    fireEvent.keyDown(input, { key: 'Enter' })
    expect(onValueChange).toHaveBeenCalledWith('custom-model-v2')
  })

  it('supports keyboard ArrowDown/ArrowUp navigation and Escape close', () => {
    const onValueChange = vi.fn()
    render(
      <ModelCombobox
        value="model-a"
        onValueChange={onValueChange}
        options={['model-a', 'model-b', 'model-c']}
        ariaLabel="测试模型"
        inputTestId="nav-model-input"
      />,
    )

    const input = screen.getByTestId('nav-model-input')
    fireEvent.focus(input)
    expect(screen.getByRole('listbox')).toBeInTheDocument()

    // Initially model-a is highlighted -> ArrowDown moves to model-b -> Enter commits model-b
    fireEvent.keyDown(input, { key: 'ArrowDown' })
    fireEvent.keyDown(input, { key: 'Enter' })
    expect(onValueChange).toHaveBeenCalledWith('model-b')

    // Reopen and close with Escape
    fireEvent.keyDown(input, { key: 'ArrowDown' })
    expect(screen.getByRole('listbox')).toBeInTheDocument()
    fireEvent.keyDown(input, { key: 'Escape' })
    expect(screen.queryByRole('listbox')).not.toBeInTheDocument()
  })

  it('reverts uncommitted custom draft on Escape so subsequent blur does not commit it', () => {
    const onValueChange = vi.fn()
    render(
      <ModelCombobox
        value="deepseek-v4-pro"
        onValueChange={onValueChange}
        options={['deepseek-v4-pro', 'deepseek-flash']}
        ariaLabel="问答模型"
        inputTestId="esc-model-input"
      />,
    )

    const input = screen.getByTestId('esc-model-input') as HTMLInputElement
    fireEvent.focus(input)
    fireEvent.change(input, { target: { value: 'cancelled-draft-model' } })
    expect(input.value).toBe('cancelled-draft-model')

    fireEvent.keyDown(input, { key: 'Escape' })
    expect(input.value).toBe('deepseek-v4-pro')
    expect(screen.queryByRole('listbox')).not.toBeInTheDocument()

    fireEvent.blur(input)
    expect(onValueChange).not.toHaveBeenCalled()
  })

  it('behaves as a read-only select when allowCustom is false', () => {
    const onValueChange = vi.fn()
    render(
      <ModelCombobox
        value="OvisOCR3-Q4_K_M"
        onValueChange={onValueChange}
        options={['OvisOCR3-Q4_K_M', 'OvisOCR3-Q8_0']}
        ariaLabel="OvisOCR 模型"
        allowCustom={false}
        triggerTestId="ovis-select"
      />,
    )

    const trigger = screen.getByTestId('ovis-select')
    expect(trigger.tagName).toBe('BUTTON')
    fireEvent.click(trigger)
    fireEvent.click(screen.getByRole('option', { name: 'OvisOCR3-Q8_0' }))
    expect(onValueChange).toHaveBeenCalledWith('OvisOCR3-Q8_0')
  })
})

describe('SegmentedControl', () => {
  it('renders options with aria-pressed and invokes onValueChange on click', () => {
    const onValueChange = vi.fn()
    render(
      <SegmentedControl
        value="system"
        onValueChange={onValueChange}
        ariaLabel="代理模式"
        testIdPrefix="seg-mode"
        options={[
          { value: 'direct', label: '直连' },
          { value: 'system', label: '系统代理' },
          { value: 'custom', label: '自定义代理' },
        ]}
      />,
    )

    const systemBtn = screen.getByTestId('seg-mode-system')
    const customBtn = screen.getByTestId('seg-mode-custom')
    expect(systemBtn).toHaveAttribute('aria-pressed', 'true')
    expect(customBtn).toHaveAttribute('aria-pressed', 'false')

    fireEvent.click(customBtn)
    expect(onValueChange).toHaveBeenCalledWith('custom')
  })

  it('respects disabled options and group-level disabled', () => {
    const onValueChange = vi.fn()
    render(
      <SegmentedControl
        value="a"
        onValueChange={onValueChange}
        ariaLabel="模式"
        options={[
          { value: 'a', label: 'A', testId: 'opt-a' },
          { value: 'b', label: 'B', disabled: true, testId: 'opt-b' },
        ]}
      />,
    )

    const btnB = screen.getByTestId('opt-b')
    expect(btnB).toBeDisabled()
    fireEvent.click(btnB)
    expect(onValueChange).not.toHaveBeenCalled()
  })
})

describe('OCR engine descriptors module initialization', () => {
  it('initializes ovis_ocr3 descriptor cleanly even when ipc.ts is imported before ocrEngines.ts', async () => {
    const ovis = getOcrEngineDescriptor(OVIS_OCR3_PROVIDER_ID)
    expect(ovis.provider_id).toBe('ovis_ocr3')
    expect(ovis.supports_parse_tier).toBe(true)
    expect(ovis.parse_profiles).toHaveLength(3)
    expect(ovis.parse_profiles.map((p) => p.tier)).toEqual(['basic', 'standard', 'advanced'])

    expect(FALLBACK_OCR_ENGINE_DESCRIPTORS.every((d) => typeof d.provider_id === 'string' && d.provider_id.length > 0)).toBe(true)
    expect(normalizeTierForEngine('ovis_ocr3', 'flash')).toBe('basic')
    expect(normalizeTierForEngine('ovis_ocr3', 'advanced')).toBe('advanced')
    expect(normalizeDpiForEngine('textin', 168)).toBe(144)

    const previewDescriptors = await ipc.listOcrEngineDescriptors()
    expect(previewDescriptors.find((d) => d.provider_id === 'ovis_ocr3')?.supports_parse_tier).toBe(true)
  })

  it('withSyncedOcrRoute preserves default_parse_tier when non-model route fields update on mineru_local', () => {
    const base = createDefaultServiceHubConfig('hybrid_fast')
    const drifted = {
      ...base,
      default_parse_tier: 'advanced' as const,
      routes: base.routes.map((r) =>
        r.capability === 'ocr'
          ? { ...r, enabled: false, provider_id: 'mineru_local', model_id: 'MinerU-4.5-basic' }
          : r,
      ),
    }

    // Re-enabling OCR without changing model_id should NOT overwrite default_parse_tier ('advanced') with stale 'basic'
    const reenabled = withSyncedOcrRoute(drifted, { enabled: true })
    expect(reenabled.default_parse_tier).toBe('advanced')
    expect(reenabled.routes.find((r) => r.capability === 'ocr')?.model_id).toBe('MinerU-4.5-advanced')

    // Explicitly changing model_id to MinerU-4.5-flash DOES reverse-sync default_parse_tier
    const reverseSynced = withSyncedOcrRoute(reenabled, { model_id: 'MinerU-4.5-flash' })
    expect(reverseSynced.default_parse_tier).toBe('flash')
    expect(reverseSynced.routes.find((r) => r.capability === 'ocr')?.model_id).toBe('MinerU-4.5-flash')
  })
})

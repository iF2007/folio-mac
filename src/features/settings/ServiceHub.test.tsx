import { fireEvent, render, screen, waitFor } from '@testing-library/react'
import { describe, expect, it } from 'vitest'
import { useState } from 'react'
import { BANNED_COPY_WORDS, EXCLUDED_SCOPE_TERMS, SERVICE_HUB_COPY } from '@/lib/copy'
import { ServiceHub } from './ServiceHub'

function Harness() {
  const [offlineLock, setOfflineLock] = useState(false)
  const [cloudCount, setCloudCount] = useState(0)
  return (
    <div>
      <span data-testid="harness-lock">{offlineLock ? 'locked' : 'unlocked'}</span>
      <span data-testid="harness-cloud">{cloudCount}</span>
      <ServiceHub
        offlineLock={offlineLock}
        onOfflineLockChange={setOfflineLock}
        onActiveCloudCountChange={setCloudCount}
      />
    </div>
  )
}

describe('Unified ServiceHub', () => {
  it('renders all 4 scene presets and switches routes, offline lock, and memory bar dynamically', async () => {
    render(<Harness />)

    expect(screen.getByTestId('preset-local_offline')).toBeInTheDocument()
    expect(screen.getByTestId('preset-hybrid_fast')).toBeInTheDocument()
    expect(screen.getByTestId('preset-cloud_lite')).toBeInTheDocument()
    expect(screen.getByTestId('preset-custom')).toBeInTheDocument()

    // Default hybrid_fast: 0 cloud, ~4.1 GB
    expect(screen.getByTestId('harness-cloud')).toHaveTextContent('0')
    expect(screen.getByTestId('harness-lock')).toHaveTextContent('unlocked')
    expect(screen.getByTestId('memory-budget-value')).toHaveTextContent('4.1 / 16.0 GB')

    // Switch to 全本地离线 -> enables strict offline lock & updates memory to include llama_cpp (5.9 GB)
    fireEvent.click(screen.getByTestId('preset-local_offline'))
    await waitFor(() => {
      expect(screen.getByTestId('harness-lock')).toHaveTextContent('locked')
      expect(screen.getByTestId('harness-cloud')).toHaveTextContent('0')
      expect(screen.getByTestId('memory-budget-value')).toHaveTextContent('5.9 / 16.0 GB')
    })

    // Switch to 全云端轻装 -> 5 cloud capabilities, 0.0 GB local大模型 (24 MB mdx_local)
    fireEvent.click(screen.getByTestId('preset-cloud_lite'))
    await waitFor(() => {
      expect(screen.getByTestId('harness-lock')).toHaveTextContent('unlocked')
      expect(screen.getByTestId('harness-cloud')).toHaveTextContent('5')
      expect(screen.getByTestId('memory-budget-value')).toHaveTextContent('0.0 / 16.0 GB')
    })
  })

  it('renders all 8 capability routing rows', () => {
    render(<Harness />)
    for (const cap of [
      'ocr',
      'chat',
      'vision_qa',
      'translation',
      'embedding',
      'reranker',
      'dictionary',
      'postprocess',
    ]) {
      expect(screen.getByTestId(`route-row-${cap}`), `missing row ${cap}`).toBeInTheDocument()
    }
  })

  it('renders local download sources and cloud secret/flag controls via single ProviderEditor', () => {
    render(<Harness />)

    // Local runtime MinerU shows all 4 download sources + hf-mirror env hint
    expect(screen.getByTestId('model-source-huggingface')).toBeInTheDocument()
    expect(screen.getByTestId('model-source-hf_mirror')).toBeInTheDocument()
    expect(screen.getByTestId('model-source-modelscope')).toBeInTheDocument()
    expect(screen.getByTestId('model-source-local')).toBeInTheDocument()

    fireEvent.click(screen.getByTestId('model-source-hf_mirror'))
    expect(screen.getByText(SERVICE_HUB_COPY.hfMirrorEnvHint)).toBeInTheDocument()

    // Switch to local mode -> disables remote download button
    fireEvent.click(screen.getByTestId('model-source-local'))
    expect(screen.getByText(SERVICE_HUB_COPY.localModeNoRemote)).toBeInTheDocument()
    const dlButtons = screen.getAllByRole('button', { name: SERVICE_HUB_COPY.downloadModel })
    expect(dlButtons.every((b) => (b as HTMLButtonElement).disabled)).toBe(true)

    // Switch to Zhipu GLM -> renders API Key input + clear_thinking switch
    fireEvent.click(screen.getByTestId('provider-tab-zhipu_glm'))
    expect(screen.getByPlaceholderText(SERVICE_HUB_COPY.apiKeyPlaceholder)).toBeInTheDocument()
    expect(
      screen.getByRole('switch', { name: SERVICE_HUB_COPY.clearThinkingLabel }),
    ).toBeInTheDocument()

    // Switch to OpenRouter -> renders provider pin field
    fireEvent.click(screen.getByTestId('provider-tab-openrouter'))
    expect(
      screen.getByPlaceholderText(SERVICE_HUB_COPY.providerPinPlaceholder),
    ).toBeInTheDocument()
  })

  it('contains zero banned AI-fluff words and zero excluded scope terms across all rendered text', () => {
    const { container } = render(<Harness />)
    const textParts: string[] = [container.textContent ?? '']

    // Also inspect cloud provider editor text (GLM + OpenRouter)
    fireEvent.click(screen.getByTestId('provider-tab-zhipu_glm'))
    textParts.push(container.textContent ?? '')
    fireEvent.click(screen.getByTestId('provider-tab-openrouter'))
    textParts.push(container.textContent ?? '')

    const combined = textParts.join('\n')
    for (const banned of BANNED_COPY_WORDS) {
      expect(combined, `found banned word: ${banned}`).not.toContain(banned)
    }
    for (const excluded of EXCLUDED_SCOPE_TERMS) {
      expect(combined, `found excluded term: ${excluded}`).not.toContain(excluded)
    }
  })
})

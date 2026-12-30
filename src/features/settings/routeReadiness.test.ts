import { beforeEach, describe, expect, it, vi } from 'vitest'
import { toast } from 'sonner'
import { ipc, type CapabilityRoute } from '@/lib/ipc'
import { FALLBACK_PROVIDERS } from './defaults'
import { checkRouteReadiness, didRouteSelectionChange } from './routeReadiness'

describe('routeReadiness', () => {
  beforeEach(() => {
    vi.restoreAllMocks()
  })

  it('detects meaningful route selection changes', () => {
    const prev: CapabilityRoute = {
      capability: 'ocr',
      enabled: true,
      target: 'local',
      provider_id: 'ovis_ocr3',
      model_id: 'OvisOCR3-Q4_K_M',
      fallback_policy: 'never_escalate_to_cloud',
    }
    expect(didRouteSelectionChange(prev, { ...prev })).toBe(false)
    expect(didRouteSelectionChange(prev, { ...prev, model_id: 'OvisOCR3-Q8_0' })).toBe(true)
    expect(didRouteSelectionChange(prev, { ...prev, provider_id: 'mineru_local' })).toBe(true)
    expect(didRouteSelectionChange(prev, { ...prev, enabled: false, target: 'disabled' })).toBe(false)
    expect(didRouteSelectionChange(prev, { ...prev, target: 'follow_chat', provider_id: null })).toBe(false)
  })

  it('offers one-click start when switching to stopped mineru_local', async () => {
    const spyHealth = vi.spyOn(ipc, 'checkMineruHealth').mockResolvedValue({
      reachable: false,
      status: 'stopped',
      endpoint: 'http://127.0.0.1:47130/v1',
    })
    const spyStart = vi.spyOn(ipc, 'startMineru').mockResolvedValue({
      reachable: true,
      status: 'ok',
      endpoint: 'http://127.0.0.1:47130/v1',
    })
    const spyWarn = vi.spyOn(toast, 'warning').mockReturnValue('w1')
    vi.spyOn(toast, 'loading').mockReturnValue('l1')
    const spyOk = vi.spyOn(toast, 'success').mockReturnValue('s1')
    const onMineruHealth = vi.fn()

    await checkRouteReadiness({
      route: {
        capability: 'ocr',
        enabled: true,
        target: 'local',
        provider_id: 'mineru_local',
        model_id: 'MinerU-4.5-standard',
        fallback_policy: 'never_escalate_to_cloud',
      },
      providers: FALLBACK_PROVIDERS,
      offlineLock: false,
      locale: 'zh-CN',
      isCurrent: () => true,
      onMineruHealth,
    })

    expect(spyHealth).toHaveBeenCalledTimes(1)
    expect(onMineruHealth).toHaveBeenCalledWith(expect.objectContaining({ status: 'stopped' }))
    expect(spyWarn).toHaveBeenCalledTimes(1)
    const opts = spyWarn.mock.calls[0]?.[1] as { action?: { label: string; onClick: () => void } }
    expect(opts.action?.label).toBe('启动')
    opts.action?.onClick()
    await Promise.resolve()
    await Promise.resolve()
    expect(spyStart).toHaveBeenCalledTimes(1)
    expect(spyOk).toHaveBeenCalledTimes(1)
  })

  it('offers one-click start when switching to stopped ovis_ocr3', async () => {
    const spyStatus = vi.spyOn(ipc, 'checkLocalVlmStatus').mockResolvedValue({
      provider_id: 'ovis_ocr3',
      running: false,
      ready: false,
      can_start: true,
      active_model: 'OvisOCR3-Q4_K_M',
      message: 'not running',
    })
    const spyStart = vi.spyOn(ipc, 'startLocalVlm').mockResolvedValue({
      provider_id: 'ovis_ocr3',
      running: true,
      ready: true,
      can_start: true,
      active_model: 'OvisOCR3-Q4_K_M',
      endpoint: 'http://127.0.0.1:47140/v1',
      message: 'ready',
    })
    const spyWarn = vi.spyOn(toast, 'warning').mockReturnValue('w2')
    vi.spyOn(toast, 'loading').mockReturnValue('l2')
    const spyOk = vi.spyOn(toast, 'success').mockReturnValue('s2')

    await checkRouteReadiness({
      route: {
        capability: 'ocr',
        enabled: true,
        target: 'local',
        provider_id: 'ovis_ocr3',
        model_id: 'OvisOCR3-Q4_K_M',
        fallback_policy: 'never_escalate_to_cloud',
      },
      providers: FALLBACK_PROVIDERS,
      offlineLock: true,
      locale: 'en',
      isCurrent: () => true,
    })

    expect(spyStatus).toHaveBeenCalledWith('ovis_ocr3', 'OvisOCR3-Q4_K_M')
    const opts = spyWarn.mock.calls[0]?.[1] as { action?: { label: string; onClick: () => void } }
    expect(opts.action?.label).toBe('Start')
    opts.action?.onClick()
    await Promise.resolve()
    await Promise.resolve()
    expect(spyStart).toHaveBeenCalledWith('ovis_ocr3', 'OvisOCR3-Q4_K_M')
    expect(spyOk).toHaveBeenCalledTimes(1)
  })

  it('blocks cloud readiness probes under offline lock', async () => {
    const spyConn = vi.spyOn(ipc, 'testProviderConnection')
    const spyWarn = vi.spyOn(toast, 'warning').mockReturnValue('w3')

    await checkRouteReadiness({
      route: {
        capability: 'chat',
        enabled: true,
        target: 'cloud',
        provider_id: 'openai',
        model_id: 'gpt-4.1-mini',
        fallback_policy: 'never_escalate_to_cloud',
      },
      providers: FALLBACK_PROVIDERS,
      offlineLock: true,
      locale: 'zh-CN',
      isCurrent: () => true,
    })

    expect(spyConn).not.toHaveBeenCalled()
    expect(spyWarn).toHaveBeenCalledTimes(1)
  })
})

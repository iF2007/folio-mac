import { toast } from 'sonner'
import { getMessages, type Locale } from '@/lib/i18n'
import { localizeProviderName } from '@/lib/i18n/catalog'
import {
  ipc, ipcErrorMessage, isCustomCloudGatewayId,
  type CapabilityRoute, type MinerUHealthStatus, type ProviderOverride, type ProviderProfile,
} from '@/lib/ipc'

export function didRouteSelectionChange(prev: CapabilityRoute | undefined, next: CapabilityRoute | undefined): boolean {
  if (!next?.enabled || (next.target !== 'local' && next.target !== 'cloud') || !next.provider_id) return false
  return (
    prev?.enabled !== next.enabled ||
    prev?.target !== next.target ||
    prev?.provider_id !== next.provider_id ||
    (prev?.model_id ?? '') !== (next.model_id ?? '')
  )
}

export async function startMineruFromToast(
  locale: Locale,
  onMineruHealth?: (health: MinerUHealthStatus | null) => void,
): Promise<void> {
  const sh = getMessages(locale).serviceHub
  const tid = toast.loading(sh.toasts.routeStarting('MinerU'))
  try {
    const health = await ipc.startMineru()
    onMineruHealth?.(health)
    if (health.reachable) toast.success(sh.toasts.routeStarted('MinerU'), { id: tid })
    else toast.warning(sh.toasts.mineruCheckUnreachable(health.status), { id: tid })
  } catch (err: unknown) {
    toast.error(sh.toasts.routeStartFailed('MinerU', ipcErrorMessage(err, sh.errors.mineruAction)), { id: tid })
  }
}

export async function startLocalVlmFromToast(
  providerId: string,
  modelId: string | null | undefined,
  providerLabel: string,
  locale: Locale,
): Promise<void> {
  const sh = getMessages(locale).serviceHub
  const tid = toast.loading(sh.toasts.routeStarting(providerLabel))
  try {
    const status = await ipc.startLocalVlm(providerId, modelId ?? null)
    if (status.ready) toast.success(sh.toasts.routeStarted(providerLabel), { id: tid })
    else toast.warning(sh.toasts.routeCheckFailed(providerLabel, status.message), { id: tid })
  } catch (err: unknown) {
    toast.error(sh.toasts.routeStartFailed(providerLabel, ipcErrorMessage(err, sh.errors.testConnection)), { id: tid })
  }
}

export async function checkRouteReadiness(params: {
  route: CapabilityRoute
  providers: ReadonlyArray<ProviderProfile>
  providerOverrides?: Readonly<Record<string, ProviderOverride>>
  offlineLock: boolean
  locale: Locale
  isCurrent: () => boolean
  onMineruHealth?: (health: MinerUHealthStatus | null) => void
  onConfigureProvider?: (providerId: string) => void
}): Promise<void> {
  const { route, providers, providerOverrides, offlineLock, locale, isCurrent, onMineruHealth, onConfigureProvider } = params
  if (!route.enabled || (route.target !== 'local' && route.target !== 'cloud') || !route.provider_id) return
  const provider = providers.find((p) => p.id === route.provider_id)
  if (!provider || provider.id === 'mdx_local' || provider.protocol === 'google_translate_free') return

  const msg = getMessages(locale)
  const sh = msg.serviceHub
  const label = localizeProviderName(provider, locale)
  const ov = providerOverrides?.[provider.id]

  if (provider.kind === 'cloud' && offlineLock) {
    let host = ov?.base_url?.trim() || provider.base_url
    try { host = new URL(host).host } catch { /* raw */ }
    if (isCurrent()) toast.warning(msg.status.offlineBlocked(host))
    return
  }

  try {
    if (provider.id === 'mineru_local') {
      const health = await ipc.checkMineruHealth()
      if (!isCurrent()) return
      onMineruHealth?.(health)
      if (health.reachable) {
        toast.success(sh.toasts.routeReady(label))
      } else {
        const detail = health.status !== 'stopped' ? health.status : undefined
        toast.warning(sh.toasts.routeNotReadyStartable(label, detail), {
          action: { label: sh.start, onClick: () => void startMineruFromToast(locale, onMineruHealth) },
          duration: 8000,
        })
      }
      return
    }

    if (provider.protocol === 'local_vlm_ocr') {
      const status = await ipc.checkLocalVlmStatus(provider.id, route.model_id ?? null)
      if (!isCurrent()) return
      if (status.ready) {
        toast.success(sh.toasts.routeReady(label))
      } else if (status.can_start) {
        toast.warning(sh.toasts.routeNotReadyStartable(label, status.running ? status.message : undefined), {
          action: { label: sh.start, onClick: () => void startLocalVlmFromToast(provider.id, route.model_id, label, locale) },
          duration: 8000,
        })
      } else {
        toast.warning(sh.toasts.routeCheckFailed(label, status.message), onConfigureProvider ? {
          action: { label: sh.configureAction, onClick: () => onConfigureProvider(provider.id) },
          duration: 8000,
        } : undefined)
      }
      return
    }

    const opts = provider.id === 'custom_local' || isCustomCloudGatewayId(provider.id)
      ? { apiProtocol: ov?.api_protocol ?? 'chat_completions', customHeaders: ov?.custom_headers ?? null, extraBody: ov?.extra_body ?? null }
      : undefined
    await ipc.testProviderConnection(provider.id, ov?.base_url, opts)
    if (!isCurrent()) return
    toast.success(sh.toasts.routeReady(label))
  } catch (err: unknown) {
    if (!isCurrent()) return
    const detail = ipcErrorMessage(err, sh.errors.testConnection)
    toast.warning(sh.toasts.routeCheckFailed(label, detail), onConfigureProvider ? {
      action: { label: sh.configureAction, onClick: () => onConfigureProvider(provider.id) },
      duration: 8000,
    } : undefined)
  }
}

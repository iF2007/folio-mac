import { Download, X } from 'lucide-react'
import { useEffect, useMemo, useRef, useState, type ReactNode } from 'react'
import { ModelSourceSelector, PypiMirrorSelector } from '@/components/NetworkSourceControls'
import { StatusBadge } from '@/components/ui/badge'
import { Button } from '@/components/ui/button'
import { Dialog, DialogContent, DialogDescription, DialogTitle } from '@/components/ui/dialog'
import { InfoHint } from '@/components/ui/info-hint'
import { ProgressBar } from '@/components/ui/progress-bar'
import { ActionWithHint } from '@/components/ui/section'
import {
  completeDownloadFile, downloadProgressScale, mapPool, SETUP_DOWNLOAD_CONCURRENCY, summarizeDownloadProgress, updateDownloadFile,
  type FileDownloadProgress, type ModelBatchProgress,
} from '@/lib/downloadPool'
import { formatModelBytes } from '@/lib/format'
import { cn } from '@/lib/utils'
import { DEFAULT_MODEL_DIR } from '@/features/settings/defaults'
import { useI18n } from '@/lib/i18n'
import {
  bindTauriEvent, ipc, ipcErrorMessage, listenMineruInstallProgress, listenModelDownloadProgress,
  normalizeParseTier, restartMineruIfRunning, withSyncedParseTier,
  type AppSettings, type MinerUPackChoice, type MineruInstallProgressEvent, type ModelSource, type ParseTier,
  type PypiMirror, type SaveSettings, type SetupDownloadItem, type SetupStatus,
} from '@/lib/ipc'

const MIN_COMPATIBLE_MINERU: readonly [number, number, number] = [4, 5, 0]
const RECOMMENDED_MINERU: readonly [number, number, number] = [4, 5, 6]
const MAX_INSTALL_LOG_LINES = 40

export function parseSemver(version: string | null | undefined): [number, number, number] | null {
  const m = version?.trim().match(/^v?(\d+)\.(\d+)(?:\.(\d+))?/)
  return m ? [Number.parseInt(m[1], 10), Number.parseInt(m[2], 10), m[3] ? Number.parseInt(m[3], 10) : 0] : null
}
export const compareSemver = (a: readonly [number, number, number], b: readonly [number, number, number]): number =>
  a[0] - b[0] || a[1] - b[1] || a[2] - b[2]

interface SetupDialogProps {
  open: boolean; status: SetupStatus; settings: AppSettings; offlineLock: boolean
  onOpenChange: (open: boolean) => void; onStatusChange: (status: SetupStatus) => void
  onSettingsChange?: (settings: AppSettings) => void; onSaveSettings?: SaveSettings
}

const resolveSetupParseTier = (currentTier: ParseTier, packChoice: MinerUPackChoice): ParseTier =>
  packChoice === 'small_only' ? 'basic' : currentTier === 'basic' ? 'standard' : currentTier
const buildLocalSetupPrefs = (packChoice: MinerUPackChoice, completed: boolean) => ({
  completed, deferred: false, auto_start_mineru: true, mineru_choice: 'local' as const, pack_choice: packChoice,
})
const StepSection = ({ title, className = 'mt-2.5 space-y-1.5', children }: { title: string; className?: string; children: ReactNode }) => (
  <section className={className}>
    <h3 className="text-xs font-medium text-ink">{title}</h3>
    {children}
  </section>
)

export function SetupDialog({ open, status, settings, offlineLock, onOpenChange, onStatusChange, onSettingsChange, onSaveSettings }: SetupDialogProps) {
  const { t } = useI18n()
  const sc = t.setup
  const packOptions = [
    ['recommended', sc.recommended, sc.recommendedNote],
    ['small_only', sc.smallOnly, sc.smallOnlyNote],
  ] as const
  const [packChoice, setPackChoice] = useState<MinerUPackChoice>(settings.setup?.pack_choice === 'small_only' ? 'small_only' : 'recommended')
  const [packCheck, setPackCheck] = useState<'idle' | 'working' | 'error'>('idle')
  const latestCheck = useRef(0)
  const [busy, setBusy] = useState(false)
  const [installing, setInstalling] = useState(false)
  const [cancelingInstall, setCancelingInstall] = useState(false)
  const [installProgress, setInstallProgress] = useState<MineruInstallProgressEvent | null>(null)
  const [installLogs, setInstallLogs] = useState<string[]>([])
  const [downloading, setDownloading] = useState(false)
  const [downloadProgress, setDownloadProgress] = useState<ModelBatchProgress | null>(null)
  const [error, setError] = useState<string | null>(null)
  const [copied, setCopied] = useState(false)

  const cancelingInstallRef = useRef(false)
  const downloadCanceledRef = useRef(false)
  const inFlightDownloadsRef = useRef<SetupDownloadItem[]>([])
  const fileProgressRef = useRef(new Map<string, FileDownloadProgress>())

  const syncDownloadProgress = () => setDownloadProgress(summarizeDownloadProgress(fileProgressRef.current.values()))

  useEffect(() => { setCopied(false) }, [status.runtime.install_hint])
  useEffect(() => {
    if (!open) return
    let cancelled = false
    const unlisteners: Array<() => void> = []
    bindTauriEvent(
      listenMineruInstallProgress,
      (evt) => {
        if (evt.message) setInstallProgress(evt)
        if (evt.line?.trim()) setInstallLogs((prev) => [...prev.slice(-(MAX_INSTALL_LOG_LINES - 1)), evt.line!.trim()])
      },
      () => cancelled,
      (fn) => unlisteners.push(fn),
    )
    bindTauriEvent(
      listenModelDownloadProgress,
      (evt) => {
        const key = `${evt.model_id}::${evt.filename}`
        const file = fileProgressRef.current.get(key)
        if (!file || file.done) return
        fileProgressRef.current.set(key, updateDownloadFile(file, evt.downloaded_bytes, evt.total_bytes))
        syncDownloadProgress()
      },
      () => cancelled,
      (fn) => unlisteners.push(fn),
    )
    return () => { cancelled = true; for (const fn of unlisteners) fn() }
  }, [open])

  const pending = useMemo(() => status.runtime.downloads.filter((item) => !item.installed && item.filename), [status.runtime.downloads])
  const pendingSize = pending.every((item) => item.size_bytes != null)
    ? formatModelBytes(pending.reduce((sum, item) => sum + (item.size_bytes ?? 0), 0)) : ''
  const pypiMirror: PypiMirror = settings.service_hub.pypi_mirror ?? 'aliyun'
  const mineruVersion = status.runtime.mineru_version
  const parsedMineruVersion = parseSemver(mineruVersion)
  const versionTooOld = parsedMineruVersion !== null && compareSemver(parsedMineruVersion, MIN_COMPATIBLE_MINERU) < 0
  const mineruVersionOk = !versionTooOld && (status.runtime.mineru_version_ok ?? (parsedMineruVersion !== null))
  const mineruVersionUnknown = status.runtime.mineru_api_found && !mineruVersionOk && parsedMineruVersion === null
  const mineruIncompatible = status.runtime.mineru_api_found && !mineruVersionOk && !mineruVersionUnknown
  const mineruNeedsUpgrade = status.runtime.mineru_api_found && mineruVersionOk && parsedMineruVersion !== null && compareSemver(parsedMineruVersion, RECOMMENDED_MINERU) < 0
  const showInstallSection = !status.runtime.mineru_api_found || !mineruVersionOk || mineruNeedsUpgrade
  const versionBlockedReason = mineruVersionUnknown ? sc.downloadBlockedVersionUnknown : sc.downloadBlockedVersion
  const controlsLocked = busy || installing || downloading
  const installDisabledReason = offlineLock ? sc.installOffline : !status.runtime.python_ok ? sc.installBlockedPython : null
  const downloadDisabledReason = offlineLock ? sc.offline : !status.runtime.mineru_api_found ? sc.downloadBlocked : !mineruVersionOk ? versionBlockedReason : null

  const persist: SaveSettings = onSaveSettings ?? (async (update, write = ipc.saveSettings) => {
    const saved = await write(update(settings)); onSettingsChange?.(saved); return saved
  })
  const persistSetupTier = (tier: ParseTier, completed: boolean) =>
    persist((current) => ({ ...current, service_hub: withSyncedParseTier(current.service_hub, tier), setup: buildLocalSetupPrefs(packChoice, completed) }))
  const refresh = async (targetPack: MinerUPackChoice = packChoice) => {
    const request = ++latestCheck.current
    setPackCheck('working')
    try {
      const next = await ipc.getSetupStatus(targetPack)
      if (request === latestCheck.current) { onStatusChange(next); setPackCheck('idle') }
      return next
    } catch (err) {
      if (request === latestCheck.current) setPackCheck('error')
      throw err
    }
  }

  async function runBusy(fallback: string, task: () => Promise<void>) {
    setBusy(true); setError(null)
    try { await task() } catch (err: unknown) { setError(ipcErrorMessage(err, fallback)) } finally { setBusy(false) }
  }

  const handleCopy = async () => {
    try { await navigator.clipboard.writeText(status.runtime.install_hint); setCopied(true) } catch { setError(sc.copyFailed) }
  }
  const handlePackChange = async (next: MinerUPackChoice) => {
    setPackChoice(next)
    await refresh(next).catch(() => {}) // The model status shows the failed check.
  }
  const handleSourceChange = (model_source: ModelSource) =>
    runBusy(sc.saveSourceError, async () => { await persist((current) => ({ ...current, service_hub: { ...current.service_hub, model_source } })) })
  const handlePypiMirrorChange = (mirror: PypiMirror) =>
    runBusy(sc.saveMirrorError, async () => { await persist((current) => current, async (current) => ({ ...current, service_hub: await ipc.setPypiMirror(mirror) })); await refresh() })
  const handleRecheck = () => runBusy(sc.recheckError, async () => { await refresh() })

  async function handleInstallMineru() {
    if (installDisabledReason) { setError(installDisabledReason); return }
    setInstalling(true); setCancelingInstall(false); cancelingInstallRef.current = false
    setError(null); setInstallProgress(null); setInstallLogs([])
    try {
      const updated = await ipc.installMineru()
      await refresh(packChoice).catch(() => onStatusChange(updated))
    } catch (err: unknown) {
      const msg = ipcErrorMessage(err, sc.installError)
      if (cancelingInstallRef.current || msg.includes('取消') || msg.toLowerCase().includes('cancel')) { setError(sc.installCanceled); await refresh().catch(() => {}) }
      else setError(msg)
    } finally { setInstalling(false); setCancelingInstall(false); cancelingInstallRef.current = false }
  }

  const handleCancelInstall = async () => {
    setCancelingInstall(true); cancelingInstallRef.current = true
    await ipc.cancelMineruInstall().catch(() => {})
  }
  const handleCancelModelDownloads = async () => {
    downloadCanceledRef.current = true
    await Promise.allSettled([...inFlightDownloadsRef.current].map((item) => ipc.cancelModelDownload(item.model_id, item.filename)))
  }

  async function handleDownload() {
    if (offlineLock) { setError(sc.offline); return }
    downloadCanceledRef.current = false; inFlightDownloadsRef.current = []; fileProgressRef.current.clear()
    setDownloading(true)
    try {
      await runBusy(sc.downloadOrStartError, async () => {
        const currentTier = normalizeParseTier(settings.service_hub.default_parse_tier)
        const initialTier = packChoice === 'small_only' ? 'basic' : currentTier
        await persistSetupTier(initialTier, false)
        const files = (await refresh()).runtime.downloads.filter((item) => !item.installed && item.filename)
        for (const item of files) fileProgressRef.current.set(`${item.model_id}::${item.filename}`, { downloaded: 0, total: item.size_bytes })
        syncDownloadProgress()

        await mapPool(files, SETUP_DOWNLOAD_CONCURRENCY, async (item) => {
          if (downloadCanceledRef.current) throw new Error(sc.downloadCanceled)
          inFlightDownloadsRef.current.push(item)
          try {
            const out = await ipc.downloadModel(item.model_id, item.filename)
            const key = `${item.model_id}::${item.filename}`
            fileProgressRef.current.set(key, completeDownloadFile(fileProgressRef.current.get(key)!, out.bytes_written))
            syncDownloadProgress()
          } finally {
            inFlightDownloadsRef.current = inFlightDownloadsRef.current.filter((e) => !(e.model_id === item.model_id && e.filename === item.filename))
          }
        })

        const after = await refresh()
        if (after.runtime.runtime_ready) {
          const finalTier = resolveSetupParseTier(currentTier, packChoice)
          if (finalTier !== initialTier) await persist((current) => ({ ...current, service_hub: withSyncedParseTier(current.service_hub, finalTier) }))
          if (!(await restartMineruIfRunning())?.reachable) await ipc.startMineru()
          await refresh()
          await persistSetupTier(finalTier, true)
          onOpenChange(false)
        } else {
          if (files.length > 0) await restartMineruIfRunning()
          setError(sc.stillMissing)
        }
      })
    } finally {
      setDownloading(false); setDownloadProgress(null); inFlightDownloadsRef.current = []
      fileProgressRef.current.clear()
    }
  }

  const handleLater = () => runBusy(sc.saveSettingsError, async () => {
    await persist((current) => ({ ...current, setup: { completed: true, deferred: true, auto_start_mineru: false, mineru_choice: 'later', pack_choice: packChoice } }))
    onOpenChange(false)
  })
  const handleStart = () => runBusy(sc.startMineruError, async () => {
    const currentTier = normalizeParseTier(settings.service_hub.default_parse_tier)
    const nextTier = resolveSetupParseTier(currentTier, packChoice)
    if (nextTier !== currentTier || settings.setup?.pack_choice !== packChoice) await persistSetupTier(nextTier, false)
    await ipc.startMineru(); await refresh(); await persistSetupTier(nextTier, true); onOpenChange(false)
  })

  const downloadScale = downloadProgress && downloadProgressScale(downloadProgress)
  const { python_found, python_ok, python_version, mineru_api_found, missing_models, required_models } = status.runtime
  const pythonState = python_ok ? 'available' : !python_found ? 'missing' : python_version ? 'blocked' : 'unknown'
  const mineruState = !mineru_api_found ? 'missing' : mineruVersionUnknown ? 'unknown' : mineruIncompatible ? 'blocked' : 'available'
  const installState = installProgress?.stage === 'failed' ? 'error' : installProgress?.stage === 'canceled' ? 'stopped'
    : installProgress?.stage === 'done' ? 'success' : 'working'
  const partialModels = missing_models.length < required_models.length || status.runtime.downloads.some((file) => file.installed)
  const modelsState = downloading || packCheck === 'working' ? 'working' : packCheck === 'error' ? 'error'
    : missing_models.length ? (partialModels ? 'partial' : 'missing') : required_models.length ? 'available' : 'unknown'
  const modelsLabel = {
    available: sc.modelsReady, missing: sc.modelsMissing, partial: sc.modelsPartial, unknown: sc.modelsUnknown, error: sc.modelsError,
    working: !downloading ? sc.modelsChecking : downloadProgress && downloadProgress.doneFiles < downloadProgress.totalFiles ? sc.downloading : sc.modelsPreparing,
  }[modelsState]

  return (
    <Dialog open={open} onOpenChange={(next) => { if (!next && (installing || downloading)) { setError(installing ? sc.closeBlockedInstall : sc.closeBlockedDownload); return } onOpenChange(next) }}>
      <DialogContent className="w-[min(92vw,38rem)]" data-testid="setup-dialog">
        <DialogTitle>{sc.title}</DialogTitle>
        <DialogDescription>{sc.description}</DialogDescription>

        <StepSection title={sc.stepPython} className="mt-3 space-y-1">
          <StatusBadge state={pythonState} label={python_ok ? [sc.pythonReady, python_version].filter(Boolean).join(' ')
            : !python_found ? sc.pythonMissing : python_version ? sc.pythonDetected(python_version, null) : sc.pythonUnknown} />
          {pythonState === 'blocked' && <p className="text-[11px] text-status-warn">{sc.pythonOld}</p>}
          {!python_ok && <p className="text-[11px] text-ink-muted">{sc.pythonHint}</p>}
        </StepSection>

        <StepSection title={sc.stepMineru}>
          {installing ? (
            <div role="status" className="flex flex-wrap items-center gap-2">
              <StatusBadge state={installState} label={installState === 'working' ? (cancelingInstall ? sc.canceling : sc.installing) : undefined} />
              {installProgress?.message && <span className="min-w-0 break-words text-xs text-ink-secondary">{installProgress.message}</span>}
            </div>
          ) : (
            <div className="flex flex-wrap items-center gap-2">
              <StatusBadge state={mineruState} label={mineruVersionUnknown ? sc.mineruVersionUnknown : mineru_api_found ? sc.mineruReady : sc.mineruMissing} />
              {mineruVersion && <span className="min-w-0 break-words text-xs text-ink-secondary">{sc.mineruVersion(mineruVersion)}</span>}
            </div>
          )}
          {!installing && mineruIncompatible && <p role="alert" className="text-[11px] text-status-warn">{sc.mineruIncompatible}</p>}
          {!installing && mineruNeedsUpgrade && <p className="text-[11px] text-status-warn">{sc.mineruUpgrade}</p>}

          {showInstallSection && (
            <div className="space-y-2 rounded-md border border-hairline bg-surface px-3 py-2">
              <PypiMirrorSelector value={pypiMirror} onChange={(m) => void handlePypiMirrorChange(m)} disabled={controlsLocked} label={sc.pypiMirror} testIdPrefix="setup-pypi-mirror" />
              <div className="flex flex-wrap items-center gap-2">
                {installing ? (
                  <Button type="button" variant="secondary" size="sm" disabled={cancelingInstall} data-testid="setup-cancel-install" onClick={() => void handleCancelInstall()}>
                    <X className="h-3.5 w-3.5" aria-hidden="true" /><span>{cancelingInstall ? sc.canceling : sc.cancelInstall}</span>
                  </Button>
                ) : (
                  <ActionWithHint hint={installDisabledReason} hintAriaLabel={sc.installBlockedHintAria} hintTestId="setup-install-disabled-hint">
                    <Button type="button" variant="default" size="sm" disabled={busy || downloading || offlineLock || !status.runtime.python_ok} data-testid="setup-install-mineru" onClick={() => void handleInstallMineru()}>
                      <Download className="h-3.5 w-3.5" aria-hidden="true" /><span>{status.runtime.mineru_api_found ? sc.reinstallNow : sc.installNow}</span>
                    </Button>
                  </ActionWithHint>
                )}
              </div>
              {installing && installLogs.length > 0 && (
                <details className="text-[11px] text-ink-secondary">
                  <summary className="cursor-pointer select-none">{sc.installLogs}</summary>
                  <pre data-testid="setup-install-logs" className="folio-scroll max-h-28 overflow-y-auto whitespace-pre-wrap break-words font-mono text-[10px] leading-relaxed">{installLogs.join('\n')}</pre>
                </details>
              )}
              <details className="text-[11px] text-ink-secondary">
                <summary className="cursor-pointer select-none">{sc.installHintLabel}</summary>
                <code data-testid="setup-install-command" className="folio-scroll mt-1 block overflow-x-auto whitespace-pre-wrap break-words rounded bg-canvas/70 px-2 py-1.5 font-mono text-[11px] text-ink">{status.runtime.install_hint}</code>
                <p className="mt-1.5 text-[11px] text-ink-muted">{sc.afterInstall}</p>
                <Button type="button" variant="secondary" size="sm" className="mt-1.5" disabled={installing} onClick={() => void handleCopy()}>{copied ? sc.copied : sc.copyCommand}</Button>
              </details>
            </div>
          )}
        </StepSection>

        <StepSection title={sc.stepModels}>
          <div role="status" className="flex flex-wrap items-center gap-2">
            <StatusBadge state={modelsState} label={modelsLabel} />
            {(modelsState === 'missing' || modelsState === 'partial') && (
              <span className="min-w-0 break-all text-xs text-ink-secondary">{modelsState === 'partial' && `${sc.modelsMissing} `}{missing_models.join('、')}</span>
            )}
          </div>
          <ModelSourceSelector value={settings.service_hub.model_source} onChange={(src) => void handleSourceChange(src)} includeLocal={false} disabled={controlsLocked} label={sc.downloadSource} testIdPrefix="setup-model-source" />
          <div className="flex items-center gap-1.5 text-[11px] font-medium text-ink-secondary">
            <span id="setup-model-pack-label">{sc.choosePack}</span>
            <InfoHint content={t.serviceHub.modelVariantHints.mineruPack} ariaLabel={sc.packHintAria} testId="setup-pack-variant-hint" />
          </div>
          <fieldset aria-labelledby="setup-model-pack-label" className="space-y-1.5">
            {packOptions.map(([value, label, note]) => {
              const selected = packChoice === value
              return (
                <label key={value} className={cn('flex cursor-pointer items-start gap-2 rounded-md border px-3 py-2 transition-colors', selected ? 'border-accent-blue bg-accent-blue-soft ring-1 ring-accent-blue/40' : 'border-hairline bg-surface hover:border-ink-muted')}>
                  <input type="radio" name="mineru-pack" className="mt-0.5 accent-accent-blue" disabled={controlsLocked} checked={selected} onChange={() => void handlePackChange(value)} />
                  <span>
                    <span className={cn('block text-xs font-medium', selected ? 'font-semibold text-accent-blue' : 'text-ink')}>{label}</span>
                    <span className="block text-[11px] text-ink-muted">{note}</span>
                  </span>
                </label>
              )
            })}
          </fieldset>
          {pending.length > 0 && packCheck === 'idle' && !downloading && <p className="text-[11px] text-ink-muted tabular-nums">{sc.pendingFiles(pending.length, pendingSize)}</p>}
        </StepSection>

        {!status.runtime.mineru_api_found ? <p className="mt-2 text-[11px] text-ink-muted">{sc.downloadBlocked}</p>
          : !mineruVersionOk ? <p className="mt-2 text-[11px] text-status-warn">{versionBlockedReason}</p> : null}

        <details className="mt-2 text-[11px] text-ink-secondary">
          <summary className="cursor-pointer select-none">{sc.pathDetails}</summary>
          <dl className="mt-1 space-y-1 break-words">
            {([['Python', status.runtime.python_path], ['uv', status.runtime.uv_path], ['MinerU', status.runtime.mineru_api_path]] as const).map(([label, path]) => path && (
              <div key={label} className="flex flex-wrap gap-x-2"><dt>{label}</dt><dd><code>{path}</code></dd></div>
            ))}
            <div className="flex flex-wrap gap-x-2">
              <dt>{t.serviceHub.modelDirLabel}</dt>
              <dd><code data-testid="setup-readonly-model-dir">{settings.service_hub.model_dir?.trim() || DEFAULT_MODEL_DIR}</code></dd>
            </div>
          </dl>
          {!status.runtime.uv_found && <p className="mt-1">{sc.uvMissing}</p>}
        </details>

        {downloadProgress && (
          <div data-testid="setup-download-progress" className="mt-2.5 space-y-1.5 rounded-md border border-accent-blue/30 bg-accent-blue-soft px-3 py-2 text-[11px]">
            <div className="flex flex-wrap items-center justify-between gap-2 text-accent-blue">
              <span className="font-medium tabular-nums">
                {sc.downloadingCount(downloadProgress.doneFiles, downloadProgress.totalFiles)}
                {downloadProgress.totalBytes > 0 ? ` · ${formatModelBytes(downloadProgress.downloadedBytes)} / ${formatModelBytes(downloadProgress.totalBytes)}`
                  : downloadProgress.downloadedBytes > 0 ? ` · ${formatModelBytes(downloadProgress.downloadedBytes)}` : ''}
                {downloadScale?.percent != null ? ` (${downloadScale.valueText})` : ''}
              </span>
              <Button type="button" variant="ghost" size="sm" data-testid="setup-cancel-download" onClick={() => void handleCancelModelDownloads()}>
                <X className="h-3 w-3" aria-hidden="true" /><span>{sc.cancelDownload}</span>
              </Button>
            </div>
            {downloadScale && <ProgressBar value={downloadScale.value} max={downloadScale.max} aria-valuetext={downloadScale.valueText} label={sc.downloadProgressAria} className="bg-surface" />}
          </div>
        )}

        {error && <p role="alert" className="mt-2 text-[11px] text-status-warn">{error}</p>}

        <div className="mt-3 flex flex-wrap items-center justify-end gap-2">
          <Button type="button" variant="ghost" size="sm" disabled={controlsLocked} onClick={() => void handleLater()}>{sc.later}</Button>
          <Button type="button" variant="secondary" size="sm" disabled={controlsLocked} onClick={() => void handleRecheck()}>{sc.recheck}</Button>
          {status.runtime.runtime_ready ? (
            <Button type="button" variant="default" size="sm" disabled={controlsLocked || packCheck !== 'idle'} onClick={() => void handleStart()}>{sc.start}</Button>
          ) : (
            <ActionWithHint hint={downloadDisabledReason} hintAriaLabel={sc.downloadBlockedHintAria} hintTestId="setup-download-disabled-hint">
              <Button type="button" variant="default" size="sm" disabled={controlsLocked || offlineLock || !status.runtime.mineru_api_found || !mineruVersionOk} onClick={() => void handleDownload()}>{sc.download}</Button>
            </ActionWithHint>
          )}
        </div>
      </DialogContent>
    </Dialog>
  )
}

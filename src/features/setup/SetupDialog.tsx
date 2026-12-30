import { Check, Download, Loader2, X } from 'lucide-react'
import { useEffect, useMemo, useRef, useState, type ReactNode } from 'react'
import { ModelSourceSelector, PypiMirrorSelector } from '@/components/NetworkSourceControls'
import { Button } from '@/components/ui/button'
import { Dialog, DialogContent, DialogDescription, DialogTitle } from '@/components/ui/dialog'
import { InfoHint } from '@/components/ui/info-hint'
import { ActionWithHint } from '@/components/ui/section'
import { DEFAULT_MODEL_DIR } from '@/features/settings/defaults'
import { MODEL_VARIANT_HINTS, SERVICE_HUB_COPY, SETUP_COPY } from '@/lib/copy'
import { mapPool, SETUP_DOWNLOAD_CONCURRENCY } from '@/lib/downloadPool'
import { formatModelBytes } from '@/lib/format'
import { cn } from '@/lib/utils'
import {
  bindTauriEvent, ipc, ipcErrorMessage, listenMineruInstallProgress, listenModelDownloadProgress,
  normalizeParseTier, restartMineruIfRunning, withSyncedParseTier,
  type AppSettings, type MinerUPackChoice, type ModelSource, type ParseTier,
  type PypiMirror, type SaveSettings, type SetupDownloadItem, type SetupStatus,
} from '@/lib/ipc'

const MIN_COMPATIBLE_MINERU: readonly [number, number, number] = [4, 5, 0]
const RECOMMENDED_MINERU: readonly [number, number, number] = [4, 5, 6]
const MAX_INSTALL_LOG_LINES = 40
const PACK_OPTIONS = [
  ['recommended', SETUP_COPY.recommended, SETUP_COPY.recommendedNote],
  ['small_only', SETUP_COPY.smallOnly, SETUP_COPY.smallOnlyNote],
] as const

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
interface DownloadProgressState { doneFiles: number; totalFiles: number; downloadedBytes: number; totalBytes: number }

const resolveSetupParseTier = (currentTier: ParseTier, packChoice: MinerUPackChoice): ParseTier =>
  packChoice === 'small_only' ? 'basic' : currentTier === 'basic' ? 'standard' : currentTier
const buildLocalSetupPrefs = (packChoice: MinerUPackChoice, completed: boolean) => ({
  completed, deferred: false, auto_start_mineru: true, mineru_choice: 'local' as const, pack_choice: packChoice,
})
const computeProgressPct = (downloaded: number, total: number): number | null =>
  total > 0 ? Math.min(100, Math.round((downloaded / total) * 100)) : null
const StepSection = ({ title, className = 'mt-2.5 space-y-1.5', children }: { title: string; className?: string; children: ReactNode }) => (
  <section className={className}>
    <h3 className="text-xs font-medium text-ink">{title}</h3>
    {children}
  </section>
)

export function SetupDialog({ open, status, settings, offlineLock, onOpenChange, onStatusChange, onSettingsChange, onSaveSettings }: SetupDialogProps) {
  const [packChoice, setPackChoice] = useState<MinerUPackChoice>(settings.setup?.pack_choice === 'small_only' ? 'small_only' : 'recommended')
  const [busy, setBusy] = useState(false)
  const [installing, setInstalling] = useState(false)
  const [cancelingInstall, setCancelingInstall] = useState(false)
  const [installStageMessage, setInstallStageMessage] = useState<string | null>(null)
  const [installLogs, setInstallLogs] = useState<string[]>([])
  const [downloading, setDownloading] = useState(false)
  const [downloadProgress, setDownloadProgress] = useState<DownloadProgressState | null>(null)
  const [error, setError] = useState<string | null>(null)
  const [copied, setCopied] = useState(false)

  const cancelingInstallRef = useRef(false)
  const downloadCanceledRef = useRef(false)
  const inFlightDownloadsRef = useRef<SetupDownloadItem[]>([])
  const fileProgressRef = useRef<Map<string, { downloaded: number; total: number }>>(new Map())
  const downloadMetaRef = useRef({ doneFiles: 0, totalFiles: 0, totalBytes: 0 })

  const syncDownloadProgress = () => {
    const meta = downloadMetaRef.current
    if (meta.totalFiles <= 0) return
    let downloaded = 0, total = 0
    for (const entry of fileProgressRef.current.values()) { downloaded += entry.downloaded; total += entry.total }
    setDownloadProgress({ doneFiles: meta.doneFiles, totalFiles: meta.totalFiles, downloadedBytes: downloaded, totalBytes: Math.max(meta.totalBytes, total) })
  }

  useEffect(() => { setCopied(false) }, [status.runtime.install_hint])
  useEffect(() => {
    if (!open) return
    let cancelled = false
    const unlisteners: Array<() => void> = []
    bindTauriEvent(
      listenMineruInstallProgress,
      (evt) => {
        if (evt.message) setInstallStageMessage(evt.message)
        if (evt.line?.trim()) setInstallLogs((prev) => [...prev.slice(-(MAX_INSTALL_LOG_LINES - 1)), evt.line!.trim()])
      },
      () => cancelled,
      (fn) => unlisteners.push(fn),
    )
    bindTauriEvent(
      listenModelDownloadProgress,
      (evt) => {
        const key = `${evt.model_id}::${evt.filename}`
        fileProgressRef.current.set(key, { downloaded: evt.downloaded_bytes, total: evt.total_bytes ?? fileProgressRef.current.get(key)?.total ?? 0 })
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
  const mineruVersionOk = typeof status.runtime.mineru_version_ok === 'boolean'
    ? status.runtime.mineru_version_ok
    : parsedMineruVersion !== null && compareSemver(parsedMineruVersion, MIN_COMPATIBLE_MINERU) >= 0
  const mineruIncompatible = Boolean(status.runtime.mineru_api_found && (!mineruVersionOk || (parsedMineruVersion !== null && compareSemver(parsedMineruVersion, MIN_COMPATIBLE_MINERU) < 0)))
  const mineruNeedsUpgrade = Boolean(status.runtime.mineru_api_found && !mineruIncompatible && parsedMineruVersion !== null && compareSemver(parsedMineruVersion, RECOMMENDED_MINERU) < 0)
  const showInstallSection = !status.runtime.mineru_api_found || mineruIncompatible || mineruNeedsUpgrade
  const controlsLocked = busy || installing || downloading
  const installDisabledReason = offlineLock ? SETUP_COPY.installOffline : !status.runtime.python_ok ? SETUP_COPY.installBlockedPython : null
  const downloadDisabledReason = offlineLock ? SETUP_COPY.offline : !status.runtime.mineru_api_found ? SETUP_COPY.downloadBlocked : !mineruVersionOk ? SETUP_COPY.downloadBlockedVersion : null

  const persist: SaveSettings = onSaveSettings ?? (async (update, write = ipc.saveSettings) => {
    const saved = await write(update(settings)); onSettingsChange?.(saved); return saved
  })
  const persistSetupTier = (tier: ParseTier, completed: boolean) =>
    persist((current) => ({ ...current, service_hub: withSyncedParseTier(current.service_hub, tier), setup: buildLocalSetupPrefs(packChoice, completed) }))
  const refresh = async (targetPack: MinerUPackChoice = packChoice) => { const next = await ipc.getSetupStatus(targetPack); onStatusChange(next); return next }

  async function runBusy(fallback: string, task: () => Promise<void>) {
    setBusy(true); setError(null)
    try { await task() } catch (err: unknown) { setError(ipcErrorMessage(err, fallback)) } finally { setBusy(false) }
  }

  const handleCopy = async () => {
    try { await navigator.clipboard.writeText(status.runtime.install_hint); setCopied(true) } catch { setError(SETUP_COPY.copyFailed) }
  }
  const handlePackChange = async (next: MinerUPackChoice) => {
    setPackChoice(next)
    try { await refresh(next) } catch { /* Preview mode keeps the last checklist. */ }
  }
  const handleSourceChange = (model_source: ModelSource) =>
    runBusy('保存下载源失败。', async () => { await persist((current) => ({ ...current, service_hub: { ...current.service_hub, model_source } })) })
  const handlePypiMirrorChange = (mirror: PypiMirror) =>
    runBusy('保存 PyPI 镜像源失败。', async () => { await persist((current) => current, async (current) => ({ ...current, service_hub: await ipc.setPypiMirror(mirror) })); await refresh() })
  const handleRecheck = () => runBusy('重新检查失败。', async () => { await refresh() })

  async function handleInstallMineru() {
    if (installDisabledReason) { setError(installDisabledReason); return }
    setInstalling(true); setCancelingInstall(false); cancelingInstallRef.current = false
    setError(null); setInstallStageMessage(SETUP_COPY.installing); setInstallLogs([])
    try {
      const updated = await ipc.installMineru()
      await refresh(packChoice).catch(() => onStatusChange(updated))
      setInstallStageMessage(null)
    } catch (err: unknown) {
      const msg = ipcErrorMessage(err, '安装 MinerU 失败。')
      if (cancelingInstallRef.current || msg.includes('取消')) { setError(SETUP_COPY.installCanceled); await refresh().catch(() => {}) }
      else setError(msg)
      setInstallStageMessage(null)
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
    if (offlineLock) { setError(SETUP_COPY.offline); return }
    downloadCanceledRef.current = false; inFlightDownloadsRef.current = []; fileProgressRef.current.clear()
    setDownloading(true)
    try {
      await runBusy('下载或启动失败。', async () => {
        const currentTier = normalizeParseTier(settings.service_hub.default_parse_tier)
        const initialTier = packChoice === 'small_only' ? 'basic' : currentTier
        await persistSetupTier(initialTier, false)
        const files = (await refresh()).runtime.downloads.filter((item) => !item.installed && item.filename)
        const expectedTotalBytes = files.reduce((sum, item) => sum + (item.size_bytes ?? 0), 0)
        for (const item of files) fileProgressRef.current.set(`${item.model_id}::${item.filename}`, { downloaded: 0, total: item.size_bytes ?? 0 })
        downloadMetaRef.current = { doneFiles: 0, totalFiles: files.length, totalBytes: expectedTotalBytes }
        setDownloadProgress({ doneFiles: 0, totalFiles: files.length, downloadedBytes: 0, totalBytes: expectedTotalBytes })

        await mapPool(files, SETUP_DOWNLOAD_CONCURRENCY, async (item) => {
          if (downloadCanceledRef.current) throw new Error(SETUP_COPY.downloadCanceled)
          inFlightDownloadsRef.current.push(item)
          try {
            const out = await ipc.downloadModel(item.model_id, item.filename)
            const doneSize = out.bytes_written || item.size_bytes || 0
            fileProgressRef.current.set(`${item.model_id}::${item.filename}`, { downloaded: doneSize, total: item.size_bytes ?? doneSize })
            downloadMetaRef.current.doneFiles += 1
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
          setError(SETUP_COPY.stillMissing)
        }
      })
    } finally {
      setDownloading(false); setDownloadProgress(null); inFlightDownloadsRef.current = []
      fileProgressRef.current.clear(); downloadMetaRef.current = { doneFiles: 0, totalFiles: 0, totalBytes: 0 }
    }
  }

  const handleLater = () => runBusy('保存设置失败。', async () => {
    await persist((current) => ({ ...current, setup: { completed: true, deferred: true, auto_start_mineru: false, mineru_choice: 'later', pack_choice: packChoice } }))
    onOpenChange(false)
  })
  const handleStart = () => runBusy('启动 MinerU 失败。', async () => {
    const currentTier = normalizeParseTier(settings.service_hub.default_parse_tier)
    const nextTier = resolveSetupParseTier(currentTier, packChoice)
    if (nextTier !== currentTier || settings.setup?.pack_choice !== packChoice) await persistSetupTier(nextTier, false)
    await ipc.startMineru(); await refresh(); await persistSetupTier(nextTier, true); onOpenChange(false)
  })

  const downloadPct = downloadProgress ? computeProgressPct(downloadProgress.downloadedBytes, downloadProgress.totalBytes) : null

  return (
    <Dialog open={open} onOpenChange={(next) => { if (!next && (installing || downloading)) { setError(installing ? SETUP_COPY.closeBlockedInstall : SETUP_COPY.closeBlockedDownload); return } onOpenChange(next) }}>
      <DialogContent className="w-[min(92vw,38rem)]" data-testid="setup-dialog">
        <DialogTitle>{SETUP_COPY.title}</DialogTitle>
        <DialogDescription>{SETUP_COPY.description}</DialogDescription>

        <StepSection title={SETUP_COPY.stepPython} className="mt-3 space-y-1">
          <p className="break-words text-xs text-ink-secondary">
            {status.runtime.python_ok ? (
              <>{SETUP_COPY.pythonReady}{status.runtime.python_version ? ` ${status.runtime.python_version}` : ''}</>
            ) : status.runtime.python_found ? SETUP_COPY.pythonOld : SETUP_COPY.pythonMissing}
          </p>
          {!status.runtime.python_ok && status.runtime.python_found && (
            <p className="text-[11px] text-ink-muted">{SETUP_COPY.pythonDetected(status.runtime.python_version, null)}</p>
          )}
          {!status.runtime.python_ok && <p className="text-[11px] text-ink-muted">{SETUP_COPY.pythonHint}</p>}
        </StepSection>

        <StepSection title={SETUP_COPY.stepMineru}>
          <p className="break-words text-xs text-ink-secondary">
            {status.runtime.mineru_api_found ? SETUP_COPY.mineruReady : SETUP_COPY.mineruMissing}
            {mineruVersion ? ` · ${SETUP_COPY.mineruVersion(mineruVersion)}` : ''}
          </p>
          {mineruIncompatible && <p role="alert" className="text-[11px] text-status-warn">{SETUP_COPY.mineruIncompatible}</p>}
          {mineruNeedsUpgrade && <p className="text-[11px] text-status-warn">{SETUP_COPY.mineruUpgrade}</p>}

          {showInstallSection && (
            <div className="space-y-2 rounded-md border border-hairline bg-surface px-3 py-2">
              <PypiMirrorSelector value={pypiMirror} onChange={(m) => void handlePypiMirrorChange(m)} disabled={controlsLocked} label={SETUP_COPY.pypiMirror} testIdPrefix="setup-pypi-mirror" />
              <div className="flex flex-wrap items-center gap-2">
                {installing ? (
                  <Button type="button" variant="secondary" size="sm" disabled={cancelingInstall} data-testid="setup-cancel-install" onClick={() => void handleCancelInstall()}>
                    <X className="h-3.5 w-3.5" aria-hidden="true" /><span>{cancelingInstall ? SETUP_COPY.canceling : SETUP_COPY.cancelInstall}</span>
                  </Button>
                ) : (
                  <ActionWithHint hint={installDisabledReason} hintAriaLabel="查看无法安装原因" hintTestId="setup-install-disabled-hint">
                    <Button type="button" variant="default" size="sm" disabled={busy || downloading || offlineLock || !status.runtime.python_ok} data-testid="setup-install-mineru" onClick={() => void handleInstallMineru()}>
                      <Download className="h-3.5 w-3.5" aria-hidden="true" /><span>{status.runtime.mineru_api_found ? SETUP_COPY.reinstallNow : SETUP_COPY.installNow}</span>
                    </Button>
                  </ActionWithHint>
                )}
              </div>
              {installing && (
                <div className="space-y-1.5 rounded border border-hairline bg-canvas p-2">
                  <div role="status" className="flex items-center gap-1.5 text-[11px] font-medium text-accent-blue">
                    <Loader2 className="h-3 w-3 animate-spin" aria-hidden="true" /><span>{installStageMessage ?? SETUP_COPY.installing}</span>
                  </div>
                  {installLogs.length > 0 && (
                    <details className="text-[11px] text-ink-secondary">
                      <summary className="cursor-pointer select-none">安装日志</summary>
                      <pre data-testid="setup-install-logs" className="folio-scroll max-h-28 overflow-y-auto whitespace-pre-wrap break-words font-mono text-[10px] leading-relaxed">{installLogs.join('\n')}</pre>
                    </details>
                  )}
                </div>
              )}
              <details className="text-[11px] text-ink-secondary">
                <summary className="cursor-pointer select-none">{SETUP_COPY.installHintLabel}</summary>
                <code data-testid="setup-install-command" className="folio-scroll mt-1 block overflow-x-auto whitespace-pre-wrap break-words rounded bg-canvas/70 px-2 py-1.5 font-mono text-[11px] text-ink">{status.runtime.install_hint}</code>
                <p className="mt-1.5 text-[11px] text-ink-muted">{SETUP_COPY.afterInstall}</p>
                <Button type="button" variant="secondary" size="sm" className="mt-1.5" disabled={installing} onClick={() => void handleCopy()}>{copied ? SETUP_COPY.copied : SETUP_COPY.copyCommand}</Button>
              </details>
            </div>
          )}
        </StepSection>

        <StepSection title={SETUP_COPY.stepModels}>
          <p className="break-words text-xs text-ink-secondary">
            {status.runtime.missing_models.length === 0 ? SETUP_COPY.modelsReady : `${SETUP_COPY.modelsMissing} ${status.runtime.missing_models.join('、')}`}
          </p>
          <ModelSourceSelector value={settings.service_hub.model_source} onChange={(src) => void handleSourceChange(src)} includeLocal={false} disabled={controlsLocked} label={SETUP_COPY.downloadSource} testIdPrefix="setup-model-source" />
          <div className="flex items-center gap-1.5 text-[11px] font-medium text-ink-secondary">
            <span>选择模型包</span>
            <InfoHint content={MODEL_VARIANT_HINTS.mineruPack} ariaLabel="查看模型包选择说明" testId="setup-pack-variant-hint" />
          </div>
          <fieldset className="space-y-1.5">
            {PACK_OPTIONS.map(([value, label, note]) => {
              const selected = packChoice === value
              return (
                <label key={value} className={cn('flex cursor-pointer items-start justify-between gap-2 rounded-md border px-3 py-2 transition-colors', selected ? 'border-accent-blue bg-accent-blue-soft ring-1 ring-accent-blue/40' : 'border-hairline bg-surface hover:border-ink-muted')}>
                  <span className="flex items-start gap-2">
                    <input type="radio" name="mineru-pack" className="mt-0.5" disabled={controlsLocked} checked={selected} onChange={() => void handlePackChange(value)} />
                    <span>
                      <span className={cn('block text-xs font-medium', selected ? 'font-semibold text-accent-blue' : 'text-ink')}>{label}</span>
                      <span className="block text-[11px] text-ink-muted">{note}</span>
                    </span>
                  </span>
                  {selected && <Check className="mt-0.5 h-3.5 w-3.5 shrink-0 text-accent-blue" aria-hidden="true" />}
                </label>
              )
            })}
          </fieldset>
          {pending.length > 0 && <p className="text-[11px] text-ink-muted tabular-nums">{SETUP_COPY.pendingFiles(pending.length, pendingSize)}</p>}
        </StepSection>

        {!status.runtime.mineru_api_found ? <p className="mt-2 text-[11px] text-ink-muted">{SETUP_COPY.downloadBlocked}</p>
          : !mineruVersionOk ? <p className="mt-2 text-[11px] text-status-warn">{SETUP_COPY.downloadBlockedVersion}</p> : null}

        <details className="mt-2 text-[11px] text-ink-secondary">
          <summary className="cursor-pointer select-none">路径详情</summary>
          <dl className="mt-1 space-y-1 break-words">
            {([['Python', status.runtime.python_path], ['uv', status.runtime.uv_path], ['MinerU', status.runtime.mineru_api_path]] as const).map(([label, path]) => path && (
              <div key={label} className="flex flex-wrap gap-x-2"><dt>{label}</dt><dd><code>{path}</code></dd></div>
            ))}
            <div className="flex flex-wrap gap-x-2">
              <dt>{SERVICE_HUB_COPY.modelDirLabel}</dt>
              <dd><code data-testid="setup-readonly-model-dir">{settings.service_hub.model_dir?.trim() || DEFAULT_MODEL_DIR}</code></dd>
            </div>
          </dl>
          {!status.runtime.uv_found && <p className="mt-1">{SETUP_COPY.uvMissing}</p>}
        </details>

        {downloadProgress && (
          <div data-testid="setup-download-progress" className="mt-2.5 space-y-1.5 rounded-md border border-accent-blue/30 bg-accent-blue-soft px-3 py-2 text-[11px]">
            <div className="flex flex-wrap items-center justify-between gap-2 text-accent-blue">
              <span className="font-medium tabular-nums">
                {SETUP_COPY.downloadingCount(downloadProgress.doneFiles, downloadProgress.totalFiles)}
                {downloadProgress.totalBytes > 0 ? ` · ${formatModelBytes(downloadProgress.downloadedBytes)} / ${formatModelBytes(downloadProgress.totalBytes)}`
                  : downloadProgress.downloadedBytes > 0 ? ` · ${formatModelBytes(downloadProgress.downloadedBytes)}` : ''}
                {downloadPct !== null ? ` (${downloadPct}%)` : ''}
              </span>
              <Button type="button" variant="ghost" size="sm" data-testid="setup-cancel-download" onClick={() => void handleCancelModelDownloads()}>
                <X className="h-3 w-3" aria-hidden="true" /><span>{SETUP_COPY.cancelDownload}</span>
              </Button>
            </div>
            {downloadPct !== null && (
              <div className="h-1.5 w-full overflow-hidden rounded-full bg-surface"><div className="h-full bg-accent-blue transition-all" style={{ width: `${downloadPct}%` }} /></div>
            )}
          </div>
        )}

        {error && <p role="alert" className="mt-2 text-[11px] text-status-warn">{error}</p>}

        <div className="mt-3 flex flex-wrap items-center justify-end gap-2">
          <Button type="button" variant="ghost" size="sm" disabled={controlsLocked} onClick={() => void handleLater()}>{SETUP_COPY.later}</Button>
          <Button type="button" variant="secondary" size="sm" disabled={controlsLocked} onClick={() => void handleRecheck()}>{SETUP_COPY.recheck}</Button>
          {status.runtime.runtime_ready ? (
            <Button type="button" variant="default" size="sm" disabled={controlsLocked} onClick={() => void handleStart()}>{SETUP_COPY.start}</Button>
          ) : (
            <ActionWithHint hint={downloadDisabledReason} hintAriaLabel="查看无法下载原因" hintTestId="setup-download-disabled-hint">
              <Button type="button" variant="default" size="sm" disabled={controlsLocked || offlineLock || !status.runtime.mineru_api_found || !mineruVersionOk} onClick={() => void handleDownload()}>{SETUP_COPY.download}</Button>
            </ActionWithHint>
          )}
        </div>
      </DialogContent>
    </Dialog>
  )
}

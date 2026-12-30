import { open, save } from '@tauri-apps/plugin-dialog'
import { ArchiveRestore, BarChart3, BookText, Download, ExternalLink, Gauge, Loader2, RefreshCw, Server, Trash2 } from 'lucide-react'
import { useEffect, useState } from 'react'
import { Badge, StatusBadge, type StatusKind } from '@/components/ui/badge'
import { Button } from '@/components/ui/button'
import { ConfirmDialog } from '@/components/ui/dialog'
import { Textarea } from '@/components/ui/input'
import { ProgressBar } from '@/components/ui/progress-bar'
import { SectionCard, SettingSwitchRow } from '@/components/ui/section'
import { Switch } from '@/components/ui/switch'
import { formatModelBytes } from '@/lib/format'
import { useI18n } from '@/lib/i18n'
import { cn } from '@/lib/utils'
import {
  ipc, ipcErrorMessage, isTauriRuntime, runWithErrorToast,
  type BackendBenchmarkReport, type BenchmarkComparison, type DictionaryRecord, type McpServerConfig,
  type StageTiming, type UpdateCheckResult, type UpdatePreferences, type UpdateProgressEvent,
} from '@/lib/ipc'

const ACTIVE_UPDATE_STAGES = new Set<UpdateProgressEvent['stage']>(['downloading', 'verifying', 'extracting', 'installing', 'restarting'])

const ToolHeading = ({ icon: Icon, title }: { icon: typeof BookText; title: string }) => (
  <div className="flex items-center gap-2 text-xs font-medium text-ink">
    <Icon className="h-3.5 w-3.5 text-accent-blue" aria-hidden="true" />
    <span>{title}</span>
  </div>
)

function formatUpdateProgress(
  progress: UpdateProgressEvent | null,
  pct: number | null,
  stageLabels: Record<UpdateProgressEvent['stage'], string>,
  preparingLabel: string,
): string {
  const stage = progress ? stageLabels[progress.stage] : preparingLabel
  const bytes = pct !== null && progress?.total_bytes ? ` · ${formatModelBytes(progress.downloaded_bytes)} / ${formatModelBytes(progress.total_bytes)}` : ''
  return `${stage}${bytes}${pct !== null ? ` (${pct}%)` : ''}`
}

export interface SystemToolsSectionProps {
  onNotice: (msg: string, tone?: 'info' | 'error' | 'ok') => void; safeLimitMb?: number; onRestored?: () => void
  appVersion?: string; updates?: UpdatePreferences; updateInfo?: UpdateCheckResult | null
  updateProgress?: UpdateProgressEvent | null; updateChecking?: boolean; updateInstalling?: boolean; updateError?: string | null
  updateErrorStage?: 'check' | 'install' | null
  onCheckUpdate?: () => void | Promise<void>; onInstallUpdate?: (tag?: string) => void | Promise<void>
  onOpenReleasePage?: (url: string) => void | Promise<void>; onUpdatePrefsChange?: (patch: Partial<UpdatePreferences>) => void | Promise<void>
}

export function SystemToolsSection({
  onNotice, safeLimitMb = 8704, onRestored, appVersion = '0.0.0', updates, updateInfo = null,
  updateProgress = null, updateChecking = false, updateInstalling = false, updateError = null, updateErrorStage = null,
  onCheckUpdate, onInstallUpdate, onOpenReleasePage, onUpdatePrefsChange,
}: SystemToolsSectionProps) {
  const { t } = useI18n()
  const st = t.systemTools
  const desktopConnected = isTauriRuntime()
  const [dicts, setDicts] = useState<DictionaryRecord[]>([])
  const [mcp, setMcp] = useState<McpServerConfig>({ enabled: false, bind_addr: '127.0.0.1:47120', read_only: true })
  const [localUpdates, setLocalUpdates] = useState<UpdatePreferences>({ auto_check: true, auto_update: false })
  const [benchRaw, setBenchRaw] = useState('')
  const [stages, setStages] = useState<StageTiming[]>([])
  const [reportsJson, setReportsJson] = useState('')
  const [comparison, setComparison] = useState<BenchmarkComparison | null>(null)
  const [restoreConfirmOpen, setRestoreConfirmOpen] = useState(false)

  const effectiveUpdates: UpdatePreferences = updates ?? localUpdates
  const updateBusy = updateInstalling || Boolean(updateProgress && ACTIVE_UPDATE_STAGES.has(updateProgress.stage))
  const updatePct = updateProgress?.stage === 'downloading' && updateProgress.total_bytes && updateProgress.total_bytes > 0
    ? Math.min(100, Math.round((updateProgress.downloaded_bytes / updateProgress.total_bytes) * 100)) : null
  const updateFailed = Boolean(updateError || updateProgress?.stage === 'failed')
  const updateCompleted = updateProgress?.stage === 'completed'
  const failedLabel = updateErrorStage === 'check' ? st.checkFailed
    : updateErrorStage === 'install' || updateProgress?.stage === 'failed' ? st.updateStages.failed : st.updateFailed
  const updateStatus: { state: StatusKind; label: string } | null =
    updateFailed ? { state: 'error', label: failedLabel } :
    updateChecking ? { state: 'working', label: st.checkingUpdate } :
    updateCompleted ? { state: 'success', label: st.updateStages.completed } :
    updateInfo?.has_update ? { state: updateBusy ? 'working' : 'update', label: st.foundNewVersion(updateInfo.latest_tag) } :
    updateBusy ? { state: 'working', label: st.updating } :
    updateInfo ? { state: 'success', label: st.upToDate } : null
  const updateErrorMessage = updateError || (updateProgress?.stage === 'failed' ? updateProgress.message : null)
  const handleToggleUpdatePref = (patch: Partial<UpdatePreferences>) =>
    onUpdatePrefsChange ? void onUpdatePrefsChange(patch) : setLocalUpdates((prev) => ({ ...prev, ...patch }))
  const runDesktopTask = (fallbackError: string, task: () => Promise<void>) =>
    runWithErrorToast(task, fallbackError, (msg) => onNotice(msg, 'error'), { requireDesktop: true, onPreview: () => onNotice(t.common.previewModeNotice, 'info') })

  useEffect(() => {
    if (!desktopConnected) return
    let alive = true
    Promise.all([ipc.listDictionaries(), ipc.getMcpConfig()])
      .then(([d, m]) => { if (alive) { setDicts(d); setMcp(m) } }).catch(() => {})
    return () => { alive = false }
  }, [desktopConnected])

  async function handleToggleMcp(enabled: boolean) {
    const prev = mcp
    const next: McpServerConfig = { ...mcp, enabled, read_only: true }
    setMcp(next)
    if (!desktopConnected) { onNotice(t.common.previewModeNotice, 'info'); return }
    try {
      setMcp(await ipc.setMcpConfig(next))
    } catch (err: unknown) { setMcp(prev); onNotice(ipcErrorMessage(err, st.errors.mcpUpdate), 'error') }
  }

  const handleParseBenchmark = () => benchRaw.trim()
    ? runDesktopTask(st.errors.parseBenchmark, async () => {
        const parsed = await ipc.parseBenchmarkLog(benchRaw)
        setStages(parsed)
      })
    : undefined

  async function handleCompareReports() {
    if (!reportsJson.trim()) return
    let parsed: BackendBenchmarkReport[]
    try {
      const v = JSON.parse(reportsJson)
      if (!Array.isArray(v) || v.length === 0) { onNotice(st.errors.reportArrayRequired, 'error'); return }
      parsed = v as BackendBenchmarkReport[]
    } catch { onNotice(st.errors.reportJsonInvalid, 'error'); return }
    if (!desktopConnected) {
      const sorted = [...parsed].sort((a, b) => b.pages_per_minute - a.pages_per_minute)
      setComparison({ baseline_device: 'M1 Pro 16GB', reports: sorted, recommended_backend_id: sorted[0]?.backend_id ?? null, reason: st.comparePreviewReason })
      return
    }
    await runDesktopTask(st.errors.compareReports, async () => {
      const res = await ipc.compareBenchmarkReports(parsed, safeLimitMb)
      setComparison(res)
    })
  }

  const handleAddDict = () => runDesktopTask(st.errors.addDict, async () => {
    const selected = await open({ multiple: false, filters: [{ name: st.dialogFilters.mdx, extensions: ['mdx'] }] })
    if (!selected || Array.isArray(selected)) return
    const added = await ipc.addDictionary(selected)
    setDicts((prev) => [...prev.filter((d) => d.id !== added.id), added])
  })
  const handleRemoveDict = async (id: string) => {
    if (!desktopConnected) { setDicts((prev) => prev.filter((d) => d.id !== id)); return }
    await runDesktopTask(st.errors.removeDict, async () => { await ipc.removeDictionary(id); setDicts((prev) => prev.filter((d) => d.id !== id)) })
  }
  const handleExportBackup = () => runDesktopTask(st.errors.exportBackup, async () => {
    const target = await save({ defaultPath: 'folio-backup.zip', filters: [{ name: st.dialogFilters.backup, extensions: ['zip'] }] })
    if (!target) return
    await ipc.exportBackup(target)
    onNotice(st.backupExported, 'ok')
  })
  const executeRestoreBackup = () => runDesktopTask(st.errors.restoreBackup, async () => {
    const source = await open({ multiple: false, filters: [{ name: st.dialogFilters.backup, extensions: ['zip'] }] })
    if (!source || Array.isArray(source)) return
    await ipc.restoreBackup(source)
    onNotice(st.backupRestored, 'ok')
    onRestored?.()
  })

  return (
    <div className="space-y-3">
      <SectionCard variant="lg" testId="app-update-card" className="space-y-3">
        <div className="flex flex-wrap items-center justify-between gap-2">
          <div className="flex flex-wrap items-center gap-2">
            <h2 className="text-sm font-semibold text-ink">{st.appUpdateTitle}</h2>
            <Badge tone="neutral" data-testid="app-version-badge">v{appVersion.replace(/^v/, '')}</Badge>
            {updateStatus && (
              <StatusBadge {...updateStatus} role="status" data-testid="app-update-status-badge" />
            )}
          </div>
          <div className="flex flex-wrap items-center gap-1.5">
            {updateInfo?.has_update && (
              <>
                <Button type="button" size="sm" variant="default" disabled={updateBusy} data-testid="install-app-update-btn" onClick={() => void onInstallUpdate?.(updateInfo.latest_tag)}>
                  {updateBusy ? <Loader2 className="h-3.5 w-3.5 animate-spin" aria-hidden="true" /> : <Download className="h-3.5 w-3.5" aria-hidden="true" />}
                  <span>{st.installUpdate}</span>
                </Button>
                <Button type="button" size="sm" variant="ghost" data-testid="open-release-page-btn" onClick={() => void onOpenReleasePage?.(updateInfo.release_url)}>
                  <ExternalLink className="h-3.5 w-3.5" aria-hidden="true" /><span>{st.releaseNotes}</span>
                </Button>
              </>
            )}
            <Button type="button" size="sm" variant="secondary" disabled={updateChecking || updateBusy} data-testid="check-app-update-btn" onClick={() => (onCheckUpdate ? void onCheckUpdate() : onNotice(t.common.previewModeNotice, 'info'))}>
              {updateChecking ? <Loader2 className="h-3.5 w-3.5 animate-spin" aria-hidden="true" /> : <RefreshCw className="h-3.5 w-3.5" aria-hidden="true" />}
              <span>{st.checkUpdate}</span>
            </Button>
          </div>
        </div>
        {updateErrorMessage && <p role="alert" className="text-[11px] text-danger">{updateErrorMessage}</p>}
        {updateCompleted && !updateFailed && <p className="text-[11px] text-ink-secondary">{st.manualReplaceHint}</p>}
        {updateBusy && !updateFailed && !updateCompleted && (
          <div role="status" data-testid="app-update-progress" className="space-y-1.5 rounded-md border border-accent-blue-border/50 bg-accent-blue-soft/60 px-2.5 py-2 text-[11px]">
            <span className="font-medium text-accent-blue tabular-nums">{formatUpdateProgress(updateProgress, updatePct, st.updateStages, st.preparingUpdate)}</span>
            {updatePct !== null && <ProgressBar value={updatePct} label={st.downloadProgressAria} className="bg-surface" />}
          </div>
        )}
        <div className="divide-y divide-hairline border-t border-hairline">
          <SettingSwitchRow className="py-2.5" label={st.autoCheckLabel} testId="update-auto-check-switch" checked={effectiveUpdates.auto_check} onCheckedChange={(auto_check) => handleToggleUpdatePref({ auto_check })} />
          <SettingSwitchRow
            className="pt-2.5" label={st.autoUpdateLabel} testId="update-auto-update-switch"
            checked={effectiveUpdates.auto_update} onCheckedChange={(auto_update) => handleToggleUpdatePref({ auto_update })}
            note={st.autoUpdateNote}
          />
        </div>
      </SectionCard>

      <SectionCard variant="lg" className="space-y-3">
        <h2 className="text-sm font-semibold text-ink">{st.toolsTitle}</h2>

        <SectionCard variant="canvas" className="space-y-2">
          <div className="flex items-center justify-between gap-2">
            <ToolHeading icon={BookText} title={st.mdxTitle} />
            <Button size="sm" variant="secondary" onClick={() => void handleAddDict()}>{st.addDict}</Button>
          </div>
          {dicts.length === 0 ? (
            <p className="text-[11px] text-ink-muted">{st.emptyDict}</p>
          ) : (
            <ul className="space-y-1.5 text-xs">
              {dicts.map((d) => (
                <li key={d.id} className="flex items-center justify-between gap-2 rounded bg-surface px-2.5 py-1.5">
                  <div className="min-w-0">
                    <span className="font-medium text-ink">{d.name}</span>
                    <span className="ml-2 text-[10px] text-ink-muted tabular-nums">{st.entryCount(d.entry_count)}</span>
                  </div>
                  <Button type="button" size="icon" variant="ghost" className="h-7 w-7 shrink-0 text-ink-muted hover:text-ink" onClick={() => void handleRemoveDict(d.id)} aria-label={st.removeDictAria(d.name)}>
                    <Trash2 className="h-3.5 w-3.5" aria-hidden="true" />
                  </Button>
                </li>
              ))}
            </ul>
          )}
        </SectionCard>

        <SectionCard variant="canvas" className="flex items-center justify-between gap-4">
          <div className="space-y-0.5">
            <ToolHeading icon={Server} title={st.mcpTitle} />
            <p className="text-[11px] text-ink-muted">{st.mcpDesc}</p>
            <details className="text-[11px] text-ink-secondary">
              <summary className="cursor-pointer select-none">{st.mcpAddress}</summary>
              <code className="font-mono">{mcp.bind_addr}</code>
            </details>
          </div>
          <Switch aria-label={st.mcpToggleAria} checked={mcp.enabled} onCheckedChange={(v) => void handleToggleMcp(v)} />
        </SectionCard>

        <SectionCard variant="canvas" className="flex flex-wrap items-center justify-between gap-3">
          <div className="space-y-0.5">
            <p className="text-xs font-medium text-ink">{st.backupTitle}</p>
            <p className="text-[11px] text-ink-muted">{st.backupDesc}</p>
          </div>
          <div className="flex items-center gap-2">
            <Button size="sm" variant="secondary" onClick={() => void handleExportBackup()}><Download className="h-3.5 w-3.5" aria-hidden="true" />{st.exportBackup}</Button>
            <Button size="sm" variant="ghost" onClick={() => setRestoreConfirmOpen(true)}><ArchiveRestore className="h-3.5 w-3.5" aria-hidden="true" />{st.restoreBackup}</Button>
          </div>
        </SectionCard>

        <details className="rounded-md border border-hairline bg-canvas/50 p-3">
          <summary className="cursor-pointer select-none text-xs font-medium text-ink">
            <Gauge className="mr-1.5 inline h-3.5 w-3.5 text-accent-blue" aria-hidden="true" /><span>{st.benchmarkTitle}</span>
          </summary>
          <div className="mt-3 space-y-2">
            <p className="text-[11px] text-ink-muted">{st.benchmarkHint}</p>
            <Textarea rows={3} value={benchRaw} onChange={(e) => setBenchRaw(e.target.value)} aria-label={st.benchmarkInputAria}
              placeholder="MinerU stage: name=layout, elapsed_s=0.420500, pid=12345"
              className="bg-surface font-mono text-[11px]" />
            <Button size="sm" variant="secondary" onClick={() => void handleParseBenchmark()}>{st.parseLog}</Button>
            {stages.length > 0 && (
              <div className="grid grid-cols-2 gap-1.5 text-[11px] tabular-nums sm:grid-cols-3">
                {stages.map((stItem, idx) => (
                  <div key={`${stItem.stage}-${idx}`} className="flex justify-between rounded bg-surface px-2 py-1">
                    <span className="text-ink-secondary">{stItem.stage}</span>
                    <span className="font-medium text-ink">{stItem.duration_ms.toFixed(1)} ms</span>
                  </div>
                ))}
              </div>
            )}
          </div>
        </details>

        <details className="rounded-md border border-hairline bg-canvas/50 p-3">
          <summary className="cursor-pointer select-none text-xs font-medium text-ink">
            <BarChart3 className="mr-1.5 inline h-3.5 w-3.5 text-accent-blue" aria-hidden="true" /><span>{st.compareTitle}</span>
          </summary>
          <div className="mt-3 space-y-2.5">
            <Textarea rows={4} value={reportsJson} onChange={(e) => setReportsJson(e.target.value)} aria-label={st.compareInputAria}
              placeholder='[{"backend_id":"mineru_mps","model_label":"MinerU 4.5","quant":"Q8_0","pages_tested":10,"total_ms":12000,"pages_per_minute":50,"ttft_ms":380,"peak_unified_memory_mb":4200,"stages":[]}]'
              className="bg-surface font-mono text-[11px]" />
            <Button size="sm" variant="secondary" onClick={() => void handleCompareReports()}>{st.compareBtn}</Button>
            {comparison && (
              <div className="space-y-2">
                <p className="text-[11px] text-ink-secondary">{comparison.recommended_backend_id ? st.recommendedPrefix(comparison.recommended_backend_id) : ''}{comparison.reason}</p>
                <div className="overflow-x-auto">
                  <table className="w-full border-collapse text-[11px] tabular-nums">
                    <thead>
                      <tr className="border-b border-hairline text-left text-ink-muted">
                        {st.compareCols.map((h, i) => <th key={h} className={cn('py-1.5 font-medium', i < 4 && 'pr-3')}>{h}</th>)}
                      </tr>
                    </thead>
                    <tbody className="divide-y divide-hairline/60">
                      {comparison.reports.map((rep) => (
                        <tr key={rep.backend_id}>
                          <td className="py-1.5 pr-3 font-medium text-ink">
                            {rep.backend_id}{comparison.recommended_backend_id === rep.backend_id && <Badge tone="blue" className="ml-1.5">{st.recommended}</Badge>}
                          </td>
                          <td className="py-1.5 pr-3 text-ink-secondary">{rep.quant}</td>
                          <td className="py-1.5 pr-3 text-ink">{rep.pages_per_minute.toFixed(1)}</td>
                          <td className="py-1.5 pr-3 text-ink-secondary">{rep.ttft_ms.toFixed(0)} ms</td>
                          <td className="py-1.5 text-ink-secondary">{(rep.peak_unified_memory_mb / 1024).toFixed(2)} GB</td>
                        </tr>
                      ))}
                    </tbody>
                  </table>
                </div>
              </div>
            )}
          </div>
        </details>

        <ConfirmDialog open={restoreConfirmOpen} onOpenChange={setRestoreConfirmOpen} title={st.restoreConfirmTitle}
          description={st.restoreConfirmDesc}
          confirmLabel={st.restoreConfirmAction} cancelLabel={t.common.cancel} onConfirm={() => void executeRestoreBackup()} />
      </SectionCard>
    </div>
  )
}

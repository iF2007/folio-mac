import { open, save } from '@tauri-apps/plugin-dialog'
import { ArchiveRestore, BarChart3, BookText, Download, ExternalLink, Gauge, Loader2, RefreshCw, Server, Trash2 } from 'lucide-react'
import { useEffect, useState } from 'react'
import { Badge } from '@/components/ui/badge'
import { Button } from '@/components/ui/button'
import { ConfirmDialog } from '@/components/ui/dialog'
import { SectionCard, SettingSwitchRow } from '@/components/ui/section'
import { Switch } from '@/components/ui/switch'
import { PREVIEW_MODE_NOTICE } from '@/lib/copy'
import { formatModelBytes } from '@/lib/format'
import { cn } from '@/lib/utils'
import {
  ipc, ipcErrorMessage, isTauriRuntime, runWithErrorToast,
  type BackendBenchmarkReport, type BenchmarkComparison, type DictionaryRecord, type McpServerConfig,
  type StageTiming, type UpdateCheckResult, type UpdatePreferences, type UpdateProgressEvent,
} from '@/lib/ipc'

const UPDATE_STAGE_LABELS: Record<UpdateProgressEvent['stage'], string> = {
  downloading: '正在下载更新包', verifying: '正在校验更新包', extracting: '正在解压更新包',
  installing: '正在安装更新', restarting: '正在重启 Folio', completed: '更新包已准备好', failed: '安装更新失败',
}
const ACTIVE_UPDATE_STAGES = new Set<UpdateProgressEvent['stage']>(['downloading', 'verifying', 'extracting', 'installing', 'restarting'])

const ToolHeading = ({ icon: Icon, title }: { icon: typeof BookText; title: string }) => (
  <div className="flex items-center gap-2 text-xs font-medium text-ink">
    <Icon className="h-3.5 w-3.5 text-accent-blue" aria-hidden="true" />
    <span>{title}</span>
  </div>
)

function formatUpdateProgress(progress: UpdateProgressEvent | null, pct: number | null): string {
  const stage = progress ? UPDATE_STAGE_LABELS[progress.stage] : '正在准备更新'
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
  const updateStatus = updateFailed
    ? updateErrorStage === 'check' ? '检查更新失败' : updateErrorStage === 'install' || updateProgress?.stage === 'failed' ? UPDATE_STAGE_LABELS.failed : '更新失败'
    : updateChecking ? '正在检查更新'
      : updateCompleted ? UPDATE_STAGE_LABELS.completed
        : updateInfo ? (updateInfo.has_update ? `发现新版本 ${updateInfo.latest_tag}` : '已是最新') : null
  const updateErrorMessage = updateError || (updateProgress?.stage === 'failed' ? updateProgress.message : null)
  const handleToggleUpdatePref = (patch: Partial<UpdatePreferences>) =>
    onUpdatePrefsChange ? void onUpdatePrefsChange(patch) : setLocalUpdates((prev) => ({ ...prev, ...patch }))
  const runDesktopTask = (fallbackError: string, task: () => Promise<void>) =>
    runWithErrorToast(task, fallbackError, (msg) => onNotice(msg, 'error'), { requireDesktop: true, onPreview: () => onNotice(PREVIEW_MODE_NOTICE, 'info') })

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
    if (!desktopConnected) { onNotice(PREVIEW_MODE_NOTICE, 'info'); return }
    try {
      setMcp(await ipc.setMcpConfig(next))
    } catch (err: unknown) { setMcp(prev); onNotice(ipcErrorMessage(err, '更新 MCP 状态失败。'), 'error') }
  }

  const handleParseBenchmark = () => benchRaw.trim()
    ? runDesktopTask('解析基准日志失败。', async () => {
        const parsed = await ipc.parseBenchmarkLog(benchRaw)
        setStages(parsed)
      })
    : undefined

  async function handleCompareReports() {
    if (!reportsJson.trim()) return
    let parsed: BackendBenchmarkReport[]
    try {
      const v = JSON.parse(reportsJson)
      if (!Array.isArray(v) || v.length === 0) { onNotice('请填入非空 BenchmarkReport JSON 数组。', 'error'); return }
      parsed = v as BackendBenchmarkReport[]
    } catch { onNotice('报告 JSON 格式无效。', 'error'); return }
    if (!desktopConnected) {
      const sorted = [...parsed].sort((a, b) => b.pages_per_minute - a.pages_per_minute)
      setComparison({ baseline_device: 'M1 Pro 16GB', reports: sorted, recommended_backend_id: sorted[0]?.backend_id ?? null, reason: '预览模式按 pages_per_minute 降序排序；桌面端将执行内存安全线校验。' })
      return
    }
    await runDesktopTask('对比报告失败。', async () => {
      const res = await ipc.compareBenchmarkReports(parsed, safeLimitMb)
      setComparison(res)
    })
  }

  const handleAddDict = () => runDesktopTask('添加词典失败。', async () => {
    const selected = await open({ multiple: false, filters: [{ name: 'MDict 词典', extensions: ['mdx'] }] })
    if (!selected || Array.isArray(selected)) return
    const added = await ipc.addDictionary(selected)
    setDicts((prev) => [...prev.filter((d) => d.id !== added.id), added])
  })
  const handleRemoveDict = async (id: string) => {
    if (!desktopConnected) { setDicts((prev) => prev.filter((d) => d.id !== id)); return }
    await runDesktopTask('移除词典失败。', async () => { await ipc.removeDictionary(id); setDicts((prev) => prev.filter((d) => d.id !== id)) })
  }
  const handleExportBackup = () => runDesktopTask('导出备份失败。', async () => {
    const target = await save({ defaultPath: 'folio-backup.zip', filters: [{ name: 'Folio 备份归档', extensions: ['zip'] }] })
    if (!target) return
    await ipc.exportBackup(target)
    onNotice('已导出备份。', 'ok')
  })
  const executeRestoreBackup = () => runDesktopTask('恢复备份失败。', async () => {
    const source = await open({ multiple: false, filters: [{ name: 'Folio 备份归档', extensions: ['zip'] }] })
    if (!source || Array.isArray(source)) return
    await ipc.restoreBackup(source)
    onNotice('已恢复备份。可能需要重新填写凭据。', 'ok')
    onRestored?.()
  })

  return (
    <div className="space-y-3">
      <SectionCard variant="lg" testId="app-update-card" className="space-y-3">
        <div className="flex flex-wrap items-center justify-between gap-2">
          <div className="flex flex-wrap items-center gap-2">
            <h2 className="text-sm font-semibold text-ink">应用更新</h2>
            <Badge tone="neutral" data-testid="app-version-badge">v{appVersion.replace(/^v/, '')}</Badge>
            {updateStatus && (
              <Badge tone={updateFailed || updateInfo?.has_update ? 'amber' : updateChecking ? 'neutral' : 'ok'} role="status" data-testid="app-update-status-badge">
                {updateStatus}
              </Badge>
            )}
          </div>
          <div className="flex flex-wrap items-center gap-1.5">
            {updateInfo?.has_update && (
              <>
                <Button type="button" size="sm" variant="default" disabled={updateBusy} data-testid="install-app-update-btn" onClick={() => void onInstallUpdate?.(updateInfo.latest_tag)}>
                  {updateBusy ? <Loader2 className="h-3.5 w-3.5 animate-spin" aria-hidden="true" /> : <Download className="h-3.5 w-3.5" aria-hidden="true" />}
                  <span>安装更新</span>
                </Button>
                <Button type="button" size="sm" variant="ghost" data-testid="open-release-page-btn" onClick={() => void onOpenReleasePage?.(updateInfo.release_url)}>
                  <ExternalLink className="h-3.5 w-3.5" aria-hidden="true" /><span>发布说明</span>
                </Button>
              </>
            )}
            <Button type="button" size="sm" variant="secondary" disabled={updateChecking || updateBusy} data-testid="check-app-update-btn" onClick={() => (onCheckUpdate ? void onCheckUpdate() : onNotice(PREVIEW_MODE_NOTICE, 'info'))}>
              {updateChecking ? <Loader2 className="h-3.5 w-3.5 animate-spin" aria-hidden="true" /> : <RefreshCw className="h-3.5 w-3.5" aria-hidden="true" />}
              <span>检查更新</span>
            </Button>
          </div>
        </div>
        {updateErrorMessage && <p role="alert" className="text-[11px] text-status-warn">{updateErrorMessage}</p>}
        {updateCompleted && <p className="text-[11px] text-ink-secondary">请在访达中手动替换应用。</p>}
        {updateBusy && (
          <div role="status" data-testid="app-update-progress" className="space-y-1.5 rounded-md border border-accent-blue-border/50 bg-accent-blue-soft/60 px-2.5 py-2 text-[11px]">
            <span className="inline-flex items-center gap-1.5 font-medium text-accent-blue tabular-nums">
              <Loader2 className="h-3 w-3 animate-spin" aria-hidden="true" /><span>{formatUpdateProgress(updateProgress, updatePct)}</span>
            </span>
            {updatePct !== null && <div className="h-1.5 w-full overflow-hidden rounded-full bg-surface"><div className="h-full bg-accent-blue transition-all" style={{ width: `${updatePct}%` }} /></div>}
          </div>
        )}
        <div className="divide-y divide-hairline border-t border-hairline">
          <SettingSwitchRow className="py-2.5" label="启动时自动检查更新" testId="update-auto-check-switch" checked={effectiveUpdates.auto_check} onCheckedChange={(auto_check) => handleToggleUpdatePref({ auto_check })} />
          <SettingSwitchRow
            className="pt-2.5" label="自动安装更新" testId="update-auto-update-switch"
            checked={effectiveUpdates.auto_update} onCheckedChange={(auto_update) => handleToggleUpdatePref({ auto_update })}
            note="需要开启启动时检查。安装后会重启 Folio。"
          />
        </div>
      </SectionCard>

      <SectionCard variant="lg" className="space-y-3">
        <h2 className="text-sm font-semibold text-ink">系统工具与词典</h2>

        <SectionCard variant="canvas" className="space-y-2">
          <div className="flex items-center justify-between gap-2">
            <ToolHeading icon={BookText} title="离线 .mdx 词典" />
            <Button size="sm" variant="secondary" onClick={() => void handleAddDict()}>添加词典</Button>
          </div>
          {dicts.length === 0 ? (
            <p className="text-[11px] text-ink-muted">添加 .mdx 文件即可离线查词。</p>
          ) : (
            <ul className="space-y-1.5 text-xs">
              {dicts.map((d) => (
                <li key={d.id} className="flex items-center justify-between gap-2 rounded bg-surface px-2.5 py-1.5">
                  <div className="min-w-0">
                    <span className="font-medium text-ink">{d.name}</span>
                    <span className="ml-2 text-[10px] text-ink-muted tabular-nums">{d.entry_count} 条</span>
                  </div>
                  <Button type="button" size="icon" variant="ghost" className="h-7 w-7 shrink-0 text-ink-muted hover:text-ink" onClick={() => void handleRemoveDict(d.id)} aria-label={`移除词典 ${d.name}`}>
                    <Trash2 className="h-3.5 w-3.5" aria-hidden="true" />
                  </Button>
                </li>
              ))}
            </ul>
          )}
        </SectionCard>

        <SectionCard variant="canvas" className="flex items-center justify-between gap-4">
          <div className="space-y-0.5">
            <ToolHeading icon={Server} title="本机只读 MCP 服务" />
            <p className="text-[11px] text-ink-muted">开启后，本机 MCP 客户端可读取资源库。</p>
            <details className="text-[11px] text-ink-secondary">
              <summary className="cursor-pointer select-none">连接地址</summary>
              <code className="font-mono">{mcp.bind_addr}</code>
            </details>
          </div>
          <Switch aria-label="切换本机只读 MCP 服务" checked={mcp.enabled} onCheckedChange={(v) => void handleToggleMcp(v)} />
        </SectionCard>

        <SectionCard variant="canvas" className="flex flex-wrap items-center justify-between gap-3">
          <div className="space-y-0.5">
            <p className="text-xs font-medium text-ink">备份与恢复</p>
            <p className="text-[11px] text-ink-muted">包括资源库文档、摘录和设置。备份会移除密钥栏保存的 API Key 和可识别的凭据。恢复后可能需要重新填写凭据。</p>
          </div>
          <div className="flex items-center gap-2">
            <Button size="sm" variant="secondary" onClick={() => void handleExportBackup()}><Download className="h-3.5 w-3.5" aria-hidden="true" />导出备份</Button>
            <Button size="sm" variant="ghost" onClick={() => setRestoreConfirmOpen(true)}><ArchiveRestore className="h-3.5 w-3.5" aria-hidden="true" />恢复备份</Button>
          </div>
        </SectionCard>

        <details className="rounded-md border border-hairline bg-canvas/50 p-3">
          <summary className="cursor-pointer select-none text-xs font-medium text-ink">
            <Gauge className="mr-1.5 inline h-3.5 w-3.5 text-accent-blue" aria-hidden="true" /><span>性能基准</span>
          </summary>
          <div className="mt-3 space-y-2">
            <p className="text-[11px] text-ink-muted">粘贴启用 <code>MINERU_PROFILE_STAGES=1</code> 后生成的日志。</p>
            <textarea rows={3} value={benchRaw} onChange={(e) => setBenchRaw(e.target.value)} aria-label="基准日志输入"
              placeholder="MinerU stage: name=layout, elapsed_s=0.420500, pid=12345"
              className="w-full rounded border border-hairline bg-surface p-2 font-mono text-[11px] text-ink placeholder:text-ink-muted focus:border-accent-blue focus:outline-none" />
            <Button size="sm" variant="secondary" onClick={() => void handleParseBenchmark()}>解析日志</Button>
            {stages.length > 0 && (
              <div className="grid grid-cols-2 gap-1.5 text-[11px] tabular-nums sm:grid-cols-3">
                {stages.map((st, idx) => (
                  <div key={`${st.stage}-${idx}`} className="flex justify-between rounded bg-surface px-2 py-1">
                    <span className="text-ink-secondary">{st.stage}</span>
                    <span className="font-medium text-ink">{st.duration_ms.toFixed(1)} ms</span>
                  </div>
                ))}
              </div>
            )}
          </div>
        </details>

        <details className="rounded-md border border-hairline bg-canvas/50 p-3">
          <summary className="cursor-pointer select-none text-xs font-medium text-ink">
            <BarChart3 className="mr-1.5 inline h-3.5 w-3.5 text-accent-blue" aria-hidden="true" /><span>后端吞吐报告对比</span>
          </summary>
          <div className="mt-3 space-y-2.5">
            <textarea rows={4} value={reportsJson} onChange={(e) => setReportsJson(e.target.value)} aria-label="基准报告 JSON 输入"
              placeholder='粘贴 JSON 数组：[{"backend_id":"mineru_mps","model_label":"MinerU 4.5","quant":"Q8_0","pages_tested":10,"total_ms":12000,"pages_per_minute":50,"ttft_ms":380,"peak_unified_memory_mb":4200,"stages":[]}]'
              className="w-full rounded border border-hairline bg-surface p-2 font-mono text-[11px] text-ink placeholder:text-ink-muted focus:border-accent-blue focus:outline-none" />
            <Button size="sm" variant="secondary" onClick={() => void handleCompareReports()}>对比报告</Button>
            {comparison && (
              <div className="space-y-2">
                <p className="text-[11px] text-ink-secondary">{comparison.recommended_backend_id ? `推荐：${comparison.recommended_backend_id} · ` : ''}{comparison.reason}</p>
                <div className="overflow-x-auto">
                  <table className="w-full border-collapse text-[11px] tabular-nums">
                    <thead>
                      <tr className="border-b border-hairline text-left text-ink-muted">
                        {['后端', '量化', '页/分钟', 'TTFT', '峰值内存'].map((h, i) => <th key={h} className={cn('py-1.5 font-medium', i < 4 && 'pr-3')}>{h}</th>)}
                      </tr>
                    </thead>
                    <tbody className="divide-y divide-hairline/60">
                      {comparison.reports.map((rep) => (
                        <tr key={rep.backend_id}>
                          <td className="py-1.5 pr-3 font-medium text-ink">
                            {rep.backend_id}{comparison.recommended_backend_id === rep.backend_id && <Badge tone="ok" className="ml-1.5">推荐</Badge>}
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

        <ConfirmDialog open={restoreConfirmOpen} onOpenChange={setRestoreConfirmOpen} title="恢复备份？"
          description="备份会替换现有资源库、摘录和设置。恢复后可能需要重新填写凭据。"
          confirmLabel="选择归档并恢复" cancelLabel="取消" onConfirm={() => void executeRestoreBackup()} />
      </SectionCard>
    </div>
  )
}

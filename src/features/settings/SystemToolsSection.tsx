import { open, save } from '@tauri-apps/plugin-dialog'
import { ArchiveRestore, BarChart3, BookText, Download, ExternalLink, Gauge, Loader2, RefreshCw, Server, Trash2 } from 'lucide-react'
import { useEffect, useState, type ReactNode } from 'react'
import { Badge } from '@/components/ui/badge'
import { Button } from '@/components/ui/button'
import { ConfirmDialog } from '@/components/ui/dialog'
import { InfoHint } from '@/components/ui/info-hint'
import { Switch } from '@/components/ui/switch'
import { PREVIEW_MODE_NOTICE } from '@/lib/copy'
import { formatModelBytes } from '@/lib/format'
import { cn } from '@/lib/utils'
import {
  ipc, ipcErrorMessage, isTauriRuntime,
  type BackendBenchmarkReport, type BenchmarkComparison, type DictionaryRecord, type McpServerConfig,
  type StageTiming, type UpdateCheckResult, type UpdatePreferences, type UpdateProgressEvent,
} from '@/lib/ipc'

const UPDATE_STAGE_LABELS: Record<UpdateProgressEvent['stage'], string> = {
  downloading: '正在下载更新包',
  verifying: '正在校验 SHA-256',
  extracting: '正在解压更新包',
  installing: '正在替换应用包',
  restarting: '正在重启应用',
  completed: '更新完成',
  failed: '更新失败',
}

function ToolCard({ className, children }: { className?: string; children: ReactNode }) {
  return <div className={cn('rounded-md border border-hairline bg-canvas/50 p-3', className)}>{children}</div>
}

function ToolHeading({ icon: Icon, title, children }: { icon: typeof BookText; title: string; children?: ReactNode }) {
  return (
    <div className="flex items-center gap-2 text-xs font-medium text-ink">
      <Icon className="h-3.5 w-3.5 text-accent-blue" aria-hidden="true" />
      <span>{title}</span>
      {children}
    </div>
  )
}

function UpdateSwitchRow({
  label, testId, checked, onCheckedChange, hint, hintAriaLabel, hintTestId, className,
}: {
  label: string; testId: string; checked: boolean; onCheckedChange: (checked: boolean) => void
  hint?: string; hintAriaLabel?: string; hintTestId?: string; className?: string
}) {
  return (
    <div className={cn('flex items-center justify-between gap-4', className)}>
      <div className="flex items-center gap-1.5">
        <span className="text-xs font-medium text-ink">{label}</span>
        {hint && hintAriaLabel && hintTestId && <InfoHint content={hint} ariaLabel={hintAriaLabel} testId={hintTestId} />}
      </div>
      <Switch aria-label={label} data-testid={testId} checked={checked} onCheckedChange={onCheckedChange} />
    </div>
  )
}

function formatUpdateProgress(progress: UpdateProgressEvent | null, pct: number | null): string {
  const stage = progress ? UPDATE_STAGE_LABELS[progress.stage] : '正在准备更新'
  const bytes = progress?.total_bytes
    ? ` · ${formatModelBytes(progress.downloaded_bytes)} / ${formatModelBytes(progress.total_bytes)}`
    : ''
  return `${stage}${bytes}${pct !== null ? ` (${pct}%)` : ''}`
}

export interface SystemToolsSectionProps {
  onNotice: (msg: string, tone?: 'info' | 'error' | 'ok') => void
  safeLimitMb?: number
  onRestored?: () => void
  appVersion?: string
  updates?: UpdatePreferences
  updateInfo?: UpdateCheckResult | null
  updateProgress?: UpdateProgressEvent | null
  updateChecking?: boolean
  updateInstalling?: boolean
  updateError?: string | null
  onCheckUpdate?: () => void | Promise<void>
  onInstallUpdate?: (tag?: string) => void | Promise<void>
  onOpenReleasePage?: (url: string) => void | Promise<void>
  onUpdatePrefsChange?: (patch: Partial<UpdatePreferences>) => void | Promise<void>
}

export function SystemToolsSection({
  onNotice,
  safeLimitMb = 8704,
  onRestored,
  appVersion = '0.0.0',
  updates,
  updateInfo = null,
  updateProgress = null,
  updateChecking = false,
  updateInstalling = false,
  updateError = null,
  onCheckUpdate,
  onInstallUpdate,
  onOpenReleasePage,
  onUpdatePrefsChange,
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
  const updateBusy =
    updateInstalling ||
    Boolean(
      updateProgress &&
        ['downloading', 'verifying', 'extracting', 'installing', 'restarting'].includes(
          updateProgress.stage,
        ),
    )
  const updatePct =
    updateProgress?.total_bytes && updateProgress.total_bytes > 0
      ? Math.min(100, Math.round((updateProgress.downloaded_bytes / updateProgress.total_bytes) * 100))
      : null

  const handleToggleUpdatePref = (patch: Partial<UpdatePreferences>) =>
    onUpdatePrefsChange ? void onUpdatePrefsChange(patch) : setLocalUpdates((prev) => ({ ...prev, ...patch }))

  useEffect(() => {
    if (!desktopConnected) return
    let alive = true
    Promise.all([ipc.listDictionaries(), ipc.getMcpConfig()])
      .then(([d, m]) => { if (alive) { setDicts(d); setMcp(m) } })
      .catch(() => {})
    return () => { alive = false }
  }, [desktopConnected])

  async function handleToggleMcp(enabled: boolean) {
    const prev = mcp
    const next: McpServerConfig = { ...mcp, enabled, read_only: true }
    setMcp(next)
    if (!desktopConnected) {
      onNotice(enabled ? '浏览器预览模式无法绑定 127.0.0.1 端口。' : '已关闭本机只读 MCP 服务。', 'info')
      return
    }
    try {
      const saved = await ipc.setMcpConfig(next)
      setMcp(saved)
      onNotice(saved.enabled ? `已开启只读 MCP（${saved.bind_addr}）。` : '已关闭本机只读 MCP 服务。', 'ok')
    } catch (err: unknown) {
      setMcp(prev)
      onNotice(ipcErrorMessage(err, '更新 MCP 状态失败。'), 'error')
    }
  }

  async function runDesktopTask(fallbackError: string, task: () => Promise<void>) {
    if (!desktopConnected) {
      onNotice(PREVIEW_MODE_NOTICE, 'info')
      return
    }
    try {
      await task()
    } catch (err: unknown) {
      onNotice(ipcErrorMessage(err, fallbackError), 'error')
    }
  }

  const handleParseBenchmark = () =>
    benchRaw.trim()
      ? runDesktopTask('解析基准日志失败。', async () => {
          const parsed = await ipc.parseBenchmarkLog(benchRaw)
          setStages(parsed)
          onNotice(`已解析 ${parsed.length} 条阶段耗时。`, 'ok')
        })
      : undefined

  async function handleCompareReports() {
    if (!reportsJson.trim()) return
    let parsed: BackendBenchmarkReport[]
    try {
      const v = JSON.parse(reportsJson)
      if (!Array.isArray(v) || v.length === 0) {
        onNotice('请填入非空 BenchmarkReport JSON 数组。', 'error')
        return
      }
      parsed = v as BackendBenchmarkReport[]
    } catch {
      onNotice('报告 JSON 格式无效。', 'error')
      return
    }
    if (!desktopConnected) {
      const sorted = [...parsed].sort((a, b) => b.pages_per_minute - a.pages_per_minute)
      setComparison({
        baseline_device: 'M1 Pro 16GB',
        reports: sorted,
        recommended_backend_id: sorted[0]?.backend_id ?? null,
        reason: '预览模式按 pages_per_minute 降序排序；桌面端将执行内存安全线校验。',
      })
      return
    }
    await runDesktopTask('对比报告失败。', async () => {
      const res = await ipc.compareBenchmarkReports(parsed, safeLimitMb)
      setComparison(res)
      onNotice(res.recommended_backend_id ? `推荐后端：${res.recommended_backend_id}` : '已完成对比。', 'ok')
    })
  }

  const handleAddDict = () =>
    runDesktopTask('添加词典失败。', async () => {
      const selected = await open({
        multiple: false,
        filters: [{ name: 'MDict 词典', extensions: ['mdx'] }],
      })
      if (!selected || Array.isArray(selected)) return
      const added = await ipc.addDictionary(selected)
      setDicts((prev) => [...prev.filter((d) => d.id !== added.id), added])
      onNotice(`已添加离线词典：${added.name}（${added.entry_count} 条）。`, 'ok')
    })

  async function handleRemoveDict(id: string) {
    if (!desktopConnected) {
      setDicts((prev) => prev.filter((d) => d.id !== id))
      return
    }
    await runDesktopTask('移除词典失败。', async () => {
      await ipc.removeDictionary(id)
      setDicts((prev) => prev.filter((d) => d.id !== id))
      onNotice('已移除离线词典。', 'ok')
    })
  }

  const handleExportBackup = () =>
    runDesktopTask('导出备份失败。', async () => {
      const target = await save({
        defaultPath: 'folio-backup.zip',
        filters: [{ name: 'Folio 备份归档', extensions: ['zip'] }],
      })
      if (!target) return
      const manifest = await ipc.exportBackup(target)
      onNotice(`已导出备份（${manifest.file_count} 个文件，已剔除凭据与 API Key）。`, 'ok')
    })

  const executeRestoreBackup = () =>
    runDesktopTask('恢复备份失败。', async () => {
      const source = await open({
        multiple: false,
        filters: [{ name: 'Folio 备份归档', extensions: ['zip'] }],
      })
      if (!source || Array.isArray(source)) return
      const manifest = await ipc.restoreBackup(source)
      onNotice(`已恢复备份（${manifest.file_count} 个文件，数据库已重载）。`, 'ok')
      onRestored?.()
    })

  return (
    <div className="space-y-3">
      {/* App Update Card */}
      <section data-testid="app-update-card" className="space-y-3 rounded-lg border border-hairline bg-surface p-3.5">
        <div className="flex flex-wrap items-center justify-between gap-2">
          <div className="flex flex-wrap items-center gap-2">
            <h2 className="text-sm font-semibold text-ink">应用更新</h2>
            <Badge tone="neutral" data-testid="app-version-badge">v{appVersion.replace(/^v/, '')}</Badge>
            {(updateError || updateInfo) && (
              <Badge tone={updateError || updateInfo?.has_update ? 'amber' : 'ok'} data-testid="app-update-status-badge">
                {updateError ? '检查失败' : updateInfo?.has_update ? `发现新版本 ${updateInfo.latest_tag}` : '已是最新'}
              </Badge>
            )}
          </div>

          <div className="flex flex-wrap items-center gap-1.5">
            {updateInfo?.has_update && (
              <>
                <Button type="button" size="sm" variant="default" disabled={updateBusy} data-testid="install-app-update-btn" onClick={() => void onInstallUpdate?.(updateInfo.latest_tag)}>
                  {updateBusy ? <Loader2 className="h-3.5 w-3.5 animate-spin" aria-hidden="true" /> : <Download className="h-3.5 w-3.5" aria-hidden="true" />}
                  <span>立即更新并重启</span>
                </Button>
                <Button type="button" size="sm" variant="ghost" data-testid="open-release-page-btn" onClick={() => void onOpenReleasePage?.(updateInfo.release_url)}>
                  <ExternalLink className="h-3.5 w-3.5" aria-hidden="true" />
                  <span>发布说明</span>
                </Button>
              </>
            )}
            <Button
              type="button" size="sm" variant="secondary" disabled={updateChecking || updateBusy}
              data-testid="check-app-update-btn"
              onClick={() => (onCheckUpdate ? void onCheckUpdate() : onNotice(PREVIEW_MODE_NOTICE, 'info'))}
            >
              {updateChecking ? <Loader2 className="h-3.5 w-3.5 animate-spin" aria-hidden="true" /> : <RefreshCw className="h-3.5 w-3.5" aria-hidden="true" />}
              <span>检查更新</span>
            </Button>
          </div>
        </div>

        {updateError && <p role="alert" className="text-[11px] text-status-warn">{updateError}</p>}

        {updateBusy && (
          <div data-testid="app-update-progress" className="space-y-1.5 rounded-md border border-accent-blue-border/50 bg-accent-blue-soft/60 px-2.5 py-2 text-[11px]">
            <div className="flex flex-wrap items-center justify-between gap-2 text-accent-blue">
              <span className="inline-flex items-center gap-1.5 font-medium tabular-nums">
                <Loader2 className="h-3 w-3 animate-spin" aria-hidden="true" />
                <span>{formatUpdateProgress(updateProgress, updatePct)}</span>
              </span>
            </div>
            {updatePct !== null && (
              <div className="h-1.5 w-full overflow-hidden rounded-full bg-surface">
                <div className="h-full bg-accent-blue transition-all" style={{ width: `${updatePct}%` }} />
              </div>
            )}
          </div>
        )}

        <div className="divide-y divide-hairline border-t border-hairline">
          <UpdateSwitchRow
            className="py-2.5"
            label="启动时自动检查更新"
            testId="update-auto-check-switch"
            checked={effectiveUpdates.auto_check}
            onCheckedChange={(auto_check) => handleToggleUpdatePref({ auto_check })}
          />
          <UpdateSwitchRow
            className="pt-2.5"
            label="发现新版本自动下载并更新"
            testId="update-auto-update-switch"
            checked={effectiveUpdates.auto_update}
            onCheckedChange={(auto_update) => handleToggleUpdatePref({ auto_update })}
            hint="检查 GitHub 最新发布（含测试/alpha 版本），下载后校验 SHA-256 并自动重启；遵循严格离线锁。"
            hintAriaLabel="查看自动更新说明"
            hintTestId="update-auto-update-hint"
          />
        </div>
      </section>

      <section className="space-y-3 rounded-lg border border-hairline bg-surface p-3.5">
        <div className="space-y-0.5">
          <h2 className="text-sm font-semibold text-ink">系统工具与词典</h2>
          <p className="text-xs text-ink-secondary">管理离线 .mdx 词典、本机只读 MCP、无凭据全库备份与 MinerU 阶段基准分析。</p>
        </div>

        <ToolCard className="space-y-2">
          <div className="flex items-center justify-between gap-2">
            <ToolHeading icon={BookText} title="离线 .mdx 词典">
              <Badge tone="neutral">{dicts.length} 本</Badge>
            </ToolHeading>
            <Button size="sm" variant="secondary" onClick={() => void handleAddDict()}>添加词典</Button>
          </div>
          {dicts.length === 0 ? (
            <p className="text-[11px] text-ink-muted">未添加 .mdx 文件（支持 v1.2 / v2.0 明文与 0x02 索引混淆，查询耗时通常低于 1 ms）。</p>
          ) : (
            <ul className="space-y-1.5 text-xs">
              {dicts.map((d) => (
                <li key={d.id} className="flex items-center justify-between gap-2 rounded bg-surface px-2.5 py-1.5">
                  <div className="min-w-0">
                    <span className="font-medium text-ink">{d.name}</span>
                    <span className="ml-2 text-[10px] text-ink-muted tabular-nums">v{d.format_version} · {d.entry_count} 条</span>
                  </div>
                  <Button type="button" size="icon" variant="ghost" className="h-7 w-7 shrink-0 text-ink-muted hover:text-ink" onClick={() => void handleRemoveDict(d.id)} aria-label={`移除词典 ${d.name}`}>
                    <Trash2 className="h-3.5 w-3.5" aria-hidden="true" />
                  </Button>
                </li>
              ))}
            </ul>
          )}
        </ToolCard>

        <ToolCard className="flex items-center justify-between gap-4">
          <div className="space-y-0.5">
            <ToolHeading icon={Server} title="本机只读 MCP 服务">
              <Badge tone={mcp.enabled ? 'ok' : 'neutral'} data-testid="mcp-status-badge">{mcp.enabled ? '已开启' : '已关闭'}</Badge>
            </ToolHeading>
            <p className="text-[11px] text-ink-muted tabular-nums">仅绑定 {mcp.bind_addr}，开放只读工具 list_books、search_blocks、list_excerpts；不暴露密钥与写接口。</p>
          </div>
          <Switch aria-label="切换本机只读 MCP 服务" checked={mcp.enabled} onCheckedChange={(v) => void handleToggleMcp(v)} />
        </ToolCard>

        <ToolCard className="flex flex-wrap items-center justify-between gap-3">
          <div className="space-y-0.5">
            <p className="text-xs font-medium text-ink">全库备份与恢复</p>
            <p className="text-[11px] text-ink-muted">导出 SQLite 快照与资源库文件，自动剔除 secrets 表密文与 master.dek 主密钥。</p>
          </div>
          <div className="flex items-center gap-2">
            <Button size="sm" variant="secondary" onClick={() => void handleExportBackup()}>
              <Download className="h-3.5 w-3.5" aria-hidden="true" />导出备份
            </Button>
            <Button size="sm" variant="ghost" onClick={() => setRestoreConfirmOpen(true)}>
              <ArchiveRestore className="h-3.5 w-3.5" aria-hidden="true" />恢复备份
            </Button>
          </div>
        </ToolCard>

        <ToolCard className="space-y-2">
          <div className="flex items-center justify-between gap-2">
            <ToolHeading icon={Gauge} title="性能基准台（MINERU_PROFILE_STAGES=1）" />
            <Button size="sm" variant="secondary" onClick={() => void handleParseBenchmark()}>解析日志</Button>
          </div>
          <textarea
            rows={3} value={benchRaw} onChange={(e) => setBenchRaw(e.target.value)} aria-label="基准日志输入"
            placeholder="粘贴日志，例如：MinerU stage: name=layout, elapsed_s=0.420500, pid=12345"
            className="w-full rounded border border-hairline bg-surface p-2 font-mono text-[11px] text-ink placeholder:text-ink-muted focus:border-accent-blue focus:outline-none"
          />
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
        </ToolCard>

        <details className="rounded-md border border-hairline bg-canvas/50 p-3">
          <summary className="flex cursor-pointer select-none items-center gap-2 text-xs font-medium text-ink">
            <BarChart3 className="h-3.5 w-3.5 text-accent-blue" aria-hidden="true" />
            <span>后端吞吐报告对比</span>
          </summary>
          <div className="mt-3 space-y-2.5">
            <textarea
              rows={4} value={reportsJson} onChange={(e) => setReportsJson(e.target.value)} aria-label="基准报告 JSON 输入"
              placeholder='粘贴 JSON 数组：[{"backend_id":"mineru_mps","model_label":"MinerU 4.5","quant":"Q8_0","pages_tested":10,"total_ms":12000,"pages_per_minute":50,"ttft_ms":380,"peak_unified_memory_mb":4200,"stages":[]}]'
              className="w-full rounded border border-hairline bg-surface p-2 font-mono text-[11px] text-ink placeholder:text-ink-muted focus:border-accent-blue focus:outline-none"
            />
            <Button size="sm" variant="secondary" onClick={() => void handleCompareReports()}>对比报告</Button>
            {comparison && (
              <div className="space-y-2">
                <p className="text-[11px] text-ink-secondary">
                  {comparison.recommended_backend_id ? `推荐：${comparison.recommended_backend_id} · ` : ''}
                  {comparison.reason}
                </p>
                <div className="overflow-x-auto">
                  <table className="w-full border-collapse text-[11px] tabular-nums">
                    <thead>
                      <tr className="border-b border-hairline text-left text-ink-muted">
                        {['后端', '量化', '页/分钟', 'TTFT', '峰值内存'].map((h, i) => (
                          <th key={h} className={cn('py-1.5 font-medium', i < 4 && 'pr-3')}>{h}</th>
                        ))}
                      </tr>
                    </thead>
                    <tbody className="divide-y divide-hairline/60">
                      {comparison.reports.map((rep) => (
                        <tr key={rep.backend_id}>
                          <td className="py-1.5 pr-3 font-medium text-ink">
                            {rep.backend_id}
                            {comparison.recommended_backend_id === rep.backend_id && <Badge tone="ok" className="ml-1.5">推荐</Badge>}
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

        <ConfirmDialog
          open={restoreConfirmOpen}
          onOpenChange={setRestoreConfirmOpen}
          title="确认恢复全库备份？"
          description="恢复将用备份归档覆盖当前 SQLite 数据库与文档文件，现有未备份改动将被替换。密钥表保持隔离。"
          confirmLabel="选择归档并恢复"
          cancelLabel="取消"
          onConfirm={() => void executeRestoreBackup()}
        />
      </section>
    </div>
  )
}

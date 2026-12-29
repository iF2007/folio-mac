import { open, save } from '@tauri-apps/plugin-dialog'
import { ArchiveRestore, BarChart3, BookText, Download, Gauge, Server, Trash2 } from 'lucide-react'
import { useEffect, useState } from 'react'
import { Badge } from '@/components/ui/badge'
import { Button } from '@/components/ui/button'
import { ConfirmDialog } from '@/components/ui/dialog'
import { Switch } from '@/components/ui/switch'
import { PREVIEW_MODE_NOTICE } from '@/lib/copy'
import {
  ipc,
  ipcErrorMessage,
  isTauriRuntime,
  type BackendBenchmarkReport,
  type BenchmarkComparison,
  type DictionaryRecord,
  type McpServerConfig,
  type StageTiming,
} from '@/lib/ipc'

export function SystemToolsSection({
  onNotice,
  safeLimitMb = 8704,
  onRestored,
}: {
  onNotice: (msg: string, tone?: 'info' | 'error' | 'ok') => void
  safeLimitMb?: number
  onRestored?: () => void
}) {
  const desktopConnected = isTauriRuntime()
  const [dicts, setDicts] = useState<DictionaryRecord[]>([])
  const [mcp, setMcp] = useState<McpServerConfig>({
    enabled: false,
    bind_addr: '127.0.0.1:47120',
    read_only: true,
  })
  const [benchRaw, setBenchRaw] = useState('')
  const [stages, setStages] = useState<StageTiming[]>([])
  const [reportsJson, setReportsJson] = useState('')
  const [comparison, setComparison] = useState<BenchmarkComparison | null>(null)
  const [restoreConfirmOpen, setRestoreConfirmOpen] = useState(false)

  useEffect(() => {
    if (!desktopConnected) return
    let alive = true
    Promise.all([ipc.listDictionaries(), ipc.getMcpConfig()])
      .then(([d, m]) => {
        if (!alive) return
        setDicts(d)
        setMcp(m)
      })
      .catch(() => {
        // non-fatal initialization
      })
    return () => {
      alive = false
    }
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

  async function handleParseBenchmark() {
    if (!benchRaw.trim()) return
    if (!desktopConnected) {
      onNotice(PREVIEW_MODE_NOTICE, 'info')
      return
    }
    try {
      const parsed = await ipc.parseBenchmarkLog(benchRaw)
      setStages(parsed)
      onNotice(`已解析 ${parsed.length} 条阶段耗时。`, 'ok')
    } catch (err: unknown) {
      onNotice(ipcErrorMessage(err, '解析基准日志失败。'), 'error')
    }
  }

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
    try {
      const res = await ipc.compareBenchmarkReports(parsed, safeLimitMb)
      setComparison(res)
      onNotice(res.recommended_backend_id ? `推荐后端：${res.recommended_backend_id}` : '已完成对比。', 'ok')
    } catch (err: unknown) {
      onNotice(ipcErrorMessage(err, '对比报告失败。'), 'error')
    }
  }

  async function handleAddDict() {
    if (!desktopConnected) {
      onNotice(PREVIEW_MODE_NOTICE, 'info')
      return
    }
    try {
      const selected = await open({
        multiple: false,
        filters: [{ name: 'MDict 词典', extensions: ['mdx'] }],
      })
      if (!selected || Array.isArray(selected)) return
      const added = await ipc.addDictionary(selected)
      setDicts((prev) => [...prev.filter((d) => d.id !== added.id), added])
      onNotice(`已添加离线词典：${added.name}（${added.entry_count} 条）。`, 'ok')
    } catch (err: unknown) {
      onNotice(ipcErrorMessage(err, '添加词典失败。'), 'error')
    }
  }

  async function handleRemoveDict(id: string) {
    if (!desktopConnected) {
      setDicts((prev) => prev.filter((d) => d.id !== id))
      return
    }
    try {
      await ipc.removeDictionary(id)
      setDicts((prev) => prev.filter((d) => d.id !== id))
      onNotice('已移除离线词典。', 'ok')
    } catch (err: unknown) {
      onNotice(ipcErrorMessage(err, '移除词典失败。'), 'error')
    }
  }

  async function handleExportBackup() {
    if (!desktopConnected) {
      onNotice(PREVIEW_MODE_NOTICE, 'info')
      return
    }
    try {
      const target = await save({
        defaultPath: 'folio-backup.zip',
        filters: [{ name: 'Folio 备份归档', extensions: ['zip'] }],
      })
      if (!target) return
      const manifest = await ipc.exportBackup(target)
      onNotice(`已导出备份（${manifest.file_count} 个文件，已剔除凭据与 API Key）。`, 'ok')
    } catch (err: unknown) {
      onNotice(ipcErrorMessage(err, '导出备份失败。'), 'error')
    }
  }

  async function executeRestoreBackup() {
    if (!desktopConnected) {
      onNotice(PREVIEW_MODE_NOTICE, 'info')
      return
    }
    try {
      const source = await open({
        multiple: false,
        filters: [{ name: 'Folio 备份归档', extensions: ['zip'] }],
      })
      if (!source || Array.isArray(source)) return
      const manifest = await ipc.restoreBackup(source)
      onNotice(`已恢复备份（${manifest.file_count} 个文件，数据库已重载）。`, 'ok')
      onRestored?.()
    } catch (err: unknown) {
      onNotice(ipcErrorMessage(err, '恢复备份失败。'), 'error')
    }
  }

  return (
    <section className="space-y-4 rounded-lg border border-hairline bg-surface p-5">
      <div className="space-y-1">
        <h2 className="text-sm font-semibold text-ink">系统工具与词典</h2>
        <p className="text-xs text-ink-secondary">
          管理离线 .mdx 词典、本机只读 MCP、无凭据全库备份与 MinerU 阶段基准分析。
        </p>
      </div>

      {/* Offline .mdx Dictionaries */}
      <div className="rounded-md border border-hairline bg-canvas/50 p-3.5 space-y-2.5">
        <div className="flex items-center justify-between gap-2">
          <div className="flex items-center gap-2 text-xs font-medium text-ink">
            <BookText className="h-3.5 w-3.5 text-accent-blue" aria-hidden="true" />
            <span>离线 .mdx 词典</span>
            <Badge tone="neutral">{dicts.length} 本</Badge>
          </div>
          <Button size="sm" variant="secondary" onClick={() => void handleAddDict()}>
            添加词典
          </Button>
        </div>
        {dicts.length === 0 ? (
          <p className="text-[11px] text-ink-muted">
            未添加 .mdx 文件（支持 v1.2 / v2.0 明文与 0x02 索引混淆，查询耗时通常低于 1 ms）。
          </p>
        ) : (
          <ul className="space-y-1.5 text-xs">
            {dicts.map((d) => (
              <li
                key={d.id}
                className="flex items-center justify-between gap-2 rounded bg-surface px-2.5 py-1.5"
              >
                <div className="min-w-0">
                  <span className="font-medium text-ink">{d.name}</span>
                  <span className="ml-2 text-[10px] text-ink-muted tabular-nums">
                    v{d.format_version} · {d.entry_count} 条
                  </span>
                </div>
                <Button
                  type="button"
                  size="icon"
                  variant="ghost"
                  className="h-7 w-7 shrink-0 text-ink-muted hover:text-ink"
                  onClick={() => void handleRemoveDict(d.id)}
                  aria-label={`移除词典 ${d.name}`}
                >
                  <Trash2 className="h-3.5 w-3.5" aria-hidden="true" />
                </Button>
              </li>
            ))}
          </ul>
        )}
      </div>

      {/* Local Read-Only MCP Server */}
      <div className="flex items-center justify-between gap-4 rounded-md border border-hairline bg-canvas/50 p-3.5">
        <div className="space-y-1">
          <div className="flex items-center gap-2 text-xs font-medium text-ink">
            <Server className="h-3.5 w-3.5 text-accent-blue" aria-hidden="true" />
            <span>本机只读 MCP 服务</span>
            <Badge tone={mcp.enabled ? 'ok' : 'neutral'} data-testid="mcp-status-badge">
              {mcp.enabled ? '已开启' : '已关闭'}
            </Badge>
          </div>
          <p className="text-[11px] text-ink-muted tabular-nums">
            仅绑定 {mcp.bind_addr}，开放只读工具 list_books、search_blocks、list_excerpts；不暴露密钥与写接口。
          </p>
        </div>
        <Switch
          aria-label="切换本机只读 MCP 服务"
          checked={mcp.enabled}
          onCheckedChange={(v) => void handleToggleMcp(v)}
        />
      </div>

      {/* Full Library Backup & Restore */}
      <div className="flex flex-wrap items-center justify-between gap-3 rounded-md border border-hairline bg-canvas/50 p-3.5">
        <div className="space-y-1">
          <p className="text-xs font-medium text-ink">全库备份与恢复</p>
          <p className="text-[11px] text-ink-muted">
            导出 SQLite 快照与书库文件，自动剔除 secrets 表密文与 master.dek 主密钥。
          </p>
        </div>
        <div className="flex items-center gap-2">
          <Button size="sm" variant="secondary" onClick={() => void handleExportBackup()}>
            <Download className="h-3.5 w-3.5" aria-hidden="true" />
            导出备份
          </Button>
          <Button size="sm" variant="ghost" onClick={() => setRestoreConfirmOpen(true)}>
            <ArchiveRestore className="h-3.5 w-3.5" aria-hidden="true" />
            恢复备份
          </Button>
        </div>
      </div>

      {/* MINERU_PROFILE_STAGES=1 Benchmark Log Analyzer */}
      <div className="rounded-md border border-hairline bg-canvas/50 p-3.5 space-y-2.5">
        <div className="flex items-center justify-between gap-2">
          <div className="flex items-center gap-2 text-xs font-medium text-ink">
            <Gauge className="h-3.5 w-3.5 text-accent-blue" aria-hidden="true" />
            <span>性能基准台（MINERU_PROFILE_STAGES=1）</span>
          </div>
          <Button size="sm" variant="secondary" onClick={() => void handleParseBenchmark()}>
            解析日志
          </Button>
        </div>
        <textarea
          rows={3}
          value={benchRaw}
          onChange={(e) => setBenchRaw(e.target.value)}
          placeholder="粘贴日志，例如：MinerU stage: name=layout, elapsed_s=0.420500, pid=12345"
          aria-label="基准日志输入"
          className="w-full rounded border border-hairline bg-surface p-2 font-mono text-[11px] text-ink placeholder:text-ink-muted focus:border-accent-blue focus:outline-none"
        />
        {stages.length > 0 && (
          <div className="grid grid-cols-2 gap-1.5 sm:grid-cols-3 text-[11px] tabular-nums">
            {stages.map((st, idx) => (
              <div key={`${st.stage}-${idx}`} className="flex justify-between rounded bg-surface px-2 py-1">
                <span className="text-ink-secondary">{st.stage}</span>
                <span className="font-medium text-ink">{st.duration_ms.toFixed(1)} ms</span>
              </div>
            ))}
          </div>
        )}
      </div>

      {/* Backend Benchmark Report Comparison */}
      <details className="rounded-md border border-hairline bg-canvas/50 p-3.5">
        <summary className="flex cursor-pointer items-center gap-2 text-xs font-medium text-ink select-none">
          <BarChart3 className="h-3.5 w-3.5 text-accent-blue" aria-hidden="true" />
          <span>后端吞吐报告对比</span>
        </summary>
        <div className="mt-3 space-y-2.5">
          <textarea
            rows={4}
            value={reportsJson}
            onChange={(e) => setReportsJson(e.target.value)}
            placeholder='粘贴 JSON 数组：[{"backend_id":"mineru_mps","model_label":"MinerU 4.5","quant":"Q8_0","pages_tested":10,"total_ms":12000,"pages_per_minute":50,"ttft_ms":380,"peak_unified_memory_mb":4200,"stages":[]}]'
            aria-label="基准报告 JSON 输入"
            className="w-full rounded border border-hairline bg-surface p-2 font-mono text-[11px] text-ink placeholder:text-ink-muted focus:border-accent-blue focus:outline-none"
          />
          <Button size="sm" variant="secondary" onClick={() => void handleCompareReports()}>
            对比报告
          </Button>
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
                      <th className="py-1.5 pr-3 font-medium">后端</th>
                      <th className="py-1.5 pr-3 font-medium">量化</th>
                      <th className="py-1.5 pr-3 font-medium">页/分钟</th>
                      <th className="py-1.5 pr-3 font-medium">TTFT</th>
                      <th className="py-1.5 font-medium">峰值内存</th>
                    </tr>
                  </thead>
                  <tbody className="divide-y divide-hairline/60">
                    {comparison.reports.map((rep) => (
                      <tr key={rep.backend_id}>
                        <td className="py-1.5 pr-3 font-medium text-ink">
                          {rep.backend_id}
                          {comparison.recommended_backend_id === rep.backend_id && (
                            <Badge tone="ok" className="ml-1.5">推荐</Badge>
                          )}
                        </td>
                        <td className="py-1.5 pr-3 text-ink-secondary">{rep.quant}</td>
                        <td className="py-1.5 pr-3 text-ink">{rep.pages_per_minute.toFixed(1)}</td>
                        <td className="py-1.5 pr-3 text-ink-secondary">{rep.ttft_ms.toFixed(0)} ms</td>
                        <td className="py-1.5 text-ink-secondary">
                          {(rep.peak_unified_memory_mb / 1024).toFixed(2)} GB
                        </td>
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
  )
}

import { ArchiveRestore, BookText, Download, Gauge, Server, Trash2 } from 'lucide-react'
import { useEffect, useState } from 'react'
import { Badge } from '@/components/ui/badge'
import { Button } from '@/components/ui/button'
import { Switch } from '@/components/ui/switch'
import {
  ipc,
  isTauriRuntime,
  type DictionaryRecord,
  type McpServerConfig,
  type StageTiming,
} from '@/lib/ipc'

export function SystemToolsSection({ onNotice }: { onNotice: (msg: string) => void }) {
  const desktopConnected = isTauriRuntime()
  const [dicts, setDicts] = useState<DictionaryRecord[]>([])
  const [mcp, setMcp] = useState<McpServerConfig>({
    enabled: false,
    bind_addr: '127.0.0.1:47120',
    read_only: true,
  })
  const [benchRaw, setBenchRaw] = useState('')
  const [stages, setStages] = useState<StageTiming[]>([])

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
    const next: McpServerConfig = { ...mcp, enabled, read_only: true }
    setMcp(next)
    if (!desktopConnected) {
      onNotice(enabled ? '浏览器预览模式无法绑定 127.0.0.1 端口。' : '已关闭本机只读 MCP 服务。')
      return
    }
    try {
      const saved = await ipc.setMcpConfig(next)
      setMcp(saved)
      onNotice(saved.enabled ? `已启用只读 MCP（${saved.bind_addr}）。` : '已关闭本机只读 MCP 服务。')
    } catch (err: unknown) {
      setMcp(mcp)
      onNotice(err instanceof Error ? err.message : '更新 MCP 状态失败。')
    }
  }

  async function handleParseBenchmark() {
    if (!benchRaw.trim()) return
    if (!desktopConnected) {
      onNotice('当前在浏览器预览模式，解析需在桌面端执行。')
      return
    }
    try {
      const parsed = await ipc.parseBenchmarkLog(benchRaw)
      setStages(parsed)
      onNotice(`已解析 ${parsed.length} 条 MINERU_PROFILE_STAGES 阶段耗时。`)
    } catch (err: unknown) {
      onNotice(err instanceof Error ? err.message : '解析基准日志失败。')
    }
  }

  async function handleAddDict() {
    if (!desktopConnected) {
      onNotice('导入本地 .mdx 词典需在桌面端执行。')
      return
    }
    try {
      const { open } = await import('@tauri-apps/plugin-dialog')
      const selected = await open({
        multiple: false,
        filters: [{ name: 'MDict 词典', extensions: ['mdx'] }],
      })
      if (!selected || Array.isArray(selected)) return
      const added = await ipc.addDictionary(selected)
      setDicts((prev) => [...prev.filter((d) => d.id !== added.id), added])
      onNotice(`已添加离线词典：${added.name}（${added.entry_count} 条）。`)
    } catch (err: unknown) {
      onNotice(err instanceof Error ? err.message : '添加词典失败。')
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
    } catch (err: unknown) {
      onNotice(err instanceof Error ? err.message : '移除词典失败。')
    }
  }

  async function handleExportBackup() {
    if (!desktopConnected) {
      onNotice('导出备份需在桌面端执行。')
      return
    }
    try {
      const { save } = await import('@tauri-apps/plugin-dialog')
      const target = await save({
        defaultPath: 'folio-backup.zip',
        filters: [{ name: 'Folio 备份归档', extensions: ['zip'] }],
      })
      if (!target) return
      const manifest = await ipc.exportBackup(target)
      onNotice(`已导出备份（${manifest.file_count} 个文件，已剔除凭据与 API Key）。`)
    } catch (err: unknown) {
      onNotice(err instanceof Error ? err.message : '导出备份失败。')
    }
  }

  async function handleRestoreBackup() {
    if (!desktopConnected) {
      onNotice('恢复备份需在桌面端执行。')
      return
    }
    try {
      const { open } = await import('@tauri-apps/plugin-dialog')
      const source = await open({
        multiple: false,
        filters: [{ name: 'Folio 备份归档', extensions: ['zip'] }],
      })
      if (!source || Array.isArray(source)) return
      const manifest = await ipc.restoreBackup(source)
      onNotice(`已恢复备份（${manifest.file_count} 个文件，请重启应用以重载数据库）。`)
    } catch (err: unknown) {
      onNotice(err instanceof Error ? err.message : '恢复备份失败。')
    }
  }

  return (
    <section className="space-y-4 rounded-lg border border-hairline bg-surface p-5">
      <div className="space-y-1">
        <h2 className="text-sm font-semibold text-ink">系统工具、词典与交付</h2>
        <p className="text-xs text-ink-secondary">
          包含离线 .mdx 词典管理、MINERU_PROFILE_STAGES=1 阶段分析、本机只读 MCP 与无凭据全库备份。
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
              <li key={d.id} className="flex items-center justify-between gap-2 rounded bg-surface px-2.5 py-1.5">
                <div className="min-w-0">
                  <span className="font-medium text-ink">{d.name}</span>
                  <span className="ml-2 text-[10px] text-ink-muted tabular-nums">
                    v{d.format_version} · {d.entry_count} 条
                  </span>
                </div>
                <button
                  type="button"
                  onClick={() => void handleRemoveDict(d.id)}
                  aria-label={`移除词典 ${d.name}`}
                  className="text-ink-muted hover:text-ink cursor-pointer"
                >
                  <Trash2 className="h-3.5 w-3.5" aria-hidden="true" />
                </button>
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
            <Badge tone="neutral">默认关</Badge>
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
          <Button size="sm" variant="ghost" onClick={() => void handleRestoreBackup()}>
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
          placeholder='粘贴日志，例如：[profile] layout: 420.5ms 或 {"stage":"vlm","duration_ms":980}'
          aria-label="基准日志输入"
          className="w-full rounded border border-hairline bg-surface p-2 font-mono text-[11px] text-ink placeholder:text-ink-muted focus:border-accent-blue focus:outline-none"
        />
        {stages.length > 0 && (
          <div className="grid grid-cols-2 gap-1.5 sm:grid-cols-3 text-[11px] tabular-nums">
            {stages.map((st, idx) => (
              <div key={`${st.stage}-${idx}`} className="flex justify-between rounded bg-surface px-2 py-1">
                <span className="text-ink-secondary">{st.stage}</span>
                <span className="text-ink font-medium">{st.duration_ms.toFixed(1)} ms</span>
              </div>
            ))}
          </div>
        )}
      </div>
    </section>
  )
}

import { useMemo, useState } from 'react'
import { Button } from '@/components/ui/button'
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogTitle,
} from '@/components/ui/dialog'
import { SETUP_COPY } from '@/lib/copy'
import {
  ipc,
  ipcErrorMessage,
  type AppSettings,
  type MinerUPackChoice,
  type SetupStatus,
} from '@/lib/ipc'

interface SetupDialogProps {
  open: boolean
  status: SetupStatus
  settings: AppSettings
  offlineLock: boolean
  onOpenChange: (open: boolean) => void
  onStatusChange: (status: SetupStatus) => void
  onSettingsChange: (settings: AppSettings) => void
}

function formatMb(bytes?: number | null): string {
  if (!bytes) return ''
  return `${(bytes / 1_000_000).toFixed(0)} MB`
}

export function SetupDialog({
  open,
  status,
  settings,
  offlineLock,
  onOpenChange,
  onStatusChange,
  onSettingsChange,
}: SetupDialogProps) {
  const [packChoice, setPackChoice] = useState<MinerUPackChoice>(
    settings.setup?.pack_choice ?? 'recommended',
  )
  const [busy, setBusy] = useState(false)
  const [progress, setProgress] = useState<string | null>(null)
  const [error, setError] = useState<string | null>(null)

  const pending = useMemo(
    () => status.runtime.downloads.filter((item) => !item.installed && item.filename),
    [status.runtime.downloads],
  )

  async function persist(next: AppSettings) {
    const saved = await ipc.saveSettings(next)
    onSettingsChange(saved)
    return saved
  }

  async function refresh() {
    const next = await ipc.getSetupStatus()
    onStatusChange(next)
    return next
  }

  async function handleRecheck() {
    setBusy(true)
    setError(null)
    try {
      await refresh()
    } catch (err: unknown) {
      setError(ipcErrorMessage(err, '重新检查失败。'))
    } finally {
      setBusy(false)
    }
  }

  async function handleDownload() {
    if (offlineLock) {
      setError(SETUP_COPY.offline)
      return
    }
    setBusy(true)
    setError(null)
    try {
      const latest = await persist({
        ...settings,
        service_hub: {
          ...settings.service_hub,
          default_parse_tier:
            packChoice === 'small_only' ? 'medium' : settings.service_hub.default_parse_tier,
        },
        setup: {
          completed: false,
          deferred: false,
          auto_start_mineru: true,
          mineru_choice: 'local',
          pack_choice: packChoice,
        },
      })
      const current = await refresh()
      const files = current.runtime.downloads.filter((item) => !item.installed && item.filename)
      for (const item of files) {
        setProgress(`${SETUP_COPY.downloading} ${item.filename}`)
        await ipc.downloadModel(item.model_id, item.filename)
      }
      const after = await refresh()
      if (after.runtime.runtime_ready) {
        await ipc.startMineru()
        await persist({
          ...latest,
          setup: {
            completed: true,
            deferred: false,
            auto_start_mineru: true,
            mineru_choice: 'local',
            pack_choice: packChoice,
          },
        })
        onOpenChange(false)
      }
    } catch (err: unknown) {
      setError(ipcErrorMessage(err, '下载或启动失败。'))
    } finally {
      setProgress(null)
      setBusy(false)
    }
  }

  async function handleLater() {
    setBusy(true)
    setError(null)
    try {
      await persist({
        ...settings,
        setup: {
          completed: true,
          deferred: true,
          auto_start_mineru: false,
          mineru_choice: 'later',
          pack_choice: 'later',
        },
      })
      onOpenChange(false)
    } catch (err: unknown) {
      setError(ipcErrorMessage(err, '保存设置失败。'))
    } finally {
      setBusy(false)
    }
  }

  async function handleStart() {
    setBusy(true)
    setError(null)
    try {
      await ipc.startMineru()
      await persist({
        ...settings,
        setup: {
          completed: true,
          deferred: false,
          auto_start_mineru: true,
          mineru_choice: 'local',
          pack_choice: packChoice,
        },
      })
      onOpenChange(false)
    } catch (err: unknown) {
      setError(ipcErrorMessage(err, '启动 MinerU 失败。'))
    } finally {
      setBusy(false)
    }
  }

  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent className="w-[min(92vw,36rem)]" data-testid="setup-dialog">
        <DialogTitle>{SETUP_COPY.title}</DialogTitle>
        <DialogDescription>{SETUP_COPY.description}</DialogDescription>

        <ul className="mt-4 space-y-1.5 text-xs text-ink-secondary">
          <li>
            {status.runtime.mineru_api_found ? SETUP_COPY.mineruReady : SETUP_COPY.mineruMissing}
            {status.runtime.mineru_api_path ? ` · ${status.runtime.mineru_api_path}` : ''}
          </li>
          <li>{status.runtime.python_found ? SETUP_COPY.pythonReady : SETUP_COPY.pythonMissing}</li>
          <li>
            {status.runtime.missing_models.length === 0
              ? SETUP_COPY.modelsReady
              : `${SETUP_COPY.modelsMissing}：${status.runtime.missing_models.join('、')}`}
          </li>
        </ul>

        {!status.runtime.mineru_api_found && (
          <div className="mt-3 rounded-md border border-hairline bg-surface px-3 py-2">
            <div className="text-[11px] text-ink-muted">{SETUP_COPY.installHintLabel}</div>
            <code className="mt-1 block break-all text-[11px] text-ink">
              {status.runtime.install_hint}
            </code>
          </div>
        )}

        <fieldset className="mt-4 space-y-2">
          {(
            [
              ['recommended', SETUP_COPY.recommended, SETUP_COPY.recommendedNote],
              ['small_only', SETUP_COPY.smallOnly, SETUP_COPY.smallOnlyNote],
              ['later', SETUP_COPY.later, SETUP_COPY.laterNote],
            ] as const
          ).map(([value, label, note]) => (
            <label
              key={value}
              className="flex cursor-pointer items-start gap-2 rounded-md border border-hairline px-3 py-2"
            >
              <input
                type="radio"
                name="mineru-pack"
                className="mt-0.5"
                checked={packChoice === value}
                onChange={() => setPackChoice(value)}
              />
              <span>
                <span className="block text-xs font-medium text-ink">{label}</span>
                <span className="block text-[11px] text-ink-muted">{note}</span>
              </span>
            </label>
          ))}
        </fieldset>

        {pending.length > 0 && packChoice !== 'later' && (
          <p className="mt-3 text-[11px] text-ink-muted">
            待下载 {pending.length} 个文件
            {pending[0]?.size_bytes ? `，首个 ${formatMb(pending[0].size_bytes)}` : ''}
          </p>
        )}
        {progress && <p className="mt-2 text-[11px] text-accent-blue">{progress}</p>}
        {error && (
          <p role="alert" className="mt-2 text-[11px] text-status-warn">
            {error}
          </p>
        )}

        <div className="mt-4 flex flex-wrap items-center justify-end gap-2">
          <Button type="button" variant="ghost" size="sm" disabled={busy} onClick={() => void handleLater()}>
            {SETUP_COPY.later}
          </Button>
          <Button type="button" variant="secondary" size="sm" disabled={busy} onClick={() => void handleRecheck()}>
            {SETUP_COPY.recheck}
          </Button>
          {status.runtime.runtime_ready ? (
            <Button type="button" size="sm" disabled={busy} onClick={() => void handleStart()}>
              {SETUP_COPY.start}
            </Button>
          ) : packChoice === 'later' ? (
            <Button type="button" size="sm" disabled={busy} onClick={() => void handleLater()}>
              {SETUP_COPY.continue}
            </Button>
          ) : (
            <Button
              type="button"
              size="sm"
              disabled={busy || !status.runtime.mineru_api_found}
              onClick={() => void handleDownload()}
            >
              {SETUP_COPY.download}
            </Button>
          )}
        </div>
      </DialogContent>
    </Dialog>
  )
}

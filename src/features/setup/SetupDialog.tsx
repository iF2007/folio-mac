import { useMemo, useState } from 'react'
import { Button } from '@/components/ui/button'
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogTitle,
} from '@/components/ui/dialog'
import { MODEL_SOURCE_META, SETUP_COPY } from '@/lib/copy'
import { mapPool, SETUP_DOWNLOAD_CONCURRENCY } from '@/lib/downloadPool'
import { formatModelBytes } from '@/lib/format'
import {
  ipc,
  ipcErrorMessage,
  normalizeParseTier,
  restartMineruIfRunning,
  type AppSettings,
  type MinerUPackChoice,
  type ModelSource,
  type SetupStatus,
} from '@/lib/ipc'

const MIN_COMPATIBLE_MINERU: readonly [number, number, number] = [4, 5, 0]
const RECOMMENDED_MINERU: readonly [number, number, number] = [4, 5, 6]

export function parseSemver(version: string | null | undefined): [number, number, number] | null {
  if (!version) return null
  const match = version.trim().match(/^v?(\d+)\.(\d+)(?:\.(\d+))?/)
  if (!match) return null
  return [
    Number.parseInt(match[1], 10),
    Number.parseInt(match[2], 10),
    match[3] ? Number.parseInt(match[3], 10) : 0,
  ]
}

export function compareSemver(
  a: readonly [number, number, number],
  b: readonly [number, number, number],
): number {
  for (let i = 0; i < 3; i += 1) {
    if (a[i] !== b[i]) return a[i] - b[i]
  }
  return 0
}

interface SetupDialogProps {
  open: boolean
  status: SetupStatus
  settings: AppSettings
  offlineLock: boolean
  onOpenChange: (open: boolean) => void
  onStatusChange: (status: SetupStatus) => void
  onSettingsChange: (settings: AppSettings) => void
}

function pendingBytes(status: SetupStatus): number {
  return status.runtime.downloads
    .filter((item) => !item.installed && item.filename)
    .reduce((sum, item) => sum + (item.size_bytes ?? 0), 0)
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
  const savedPack = settings.setup?.pack_choice
  const [packChoice, setPackChoice] = useState<MinerUPackChoice>(
    savedPack === 'small_only' ? 'small_only' : 'recommended',
  )
  const [busy, setBusy] = useState(false)
  const [progress, setProgress] = useState<string | null>(null)
  const [error, setError] = useState<string | null>(null)
  const [copied, setCopied] = useState(false)

  const pending = useMemo(
    () => status.runtime.downloads.filter((item) => !item.installed && item.filename),
    [status.runtime.downloads],
  )
  const pendingSize = formatModelBytes(pendingBytes(status))
  const mineruVersion = status.runtime.mineru_version
  const parsedMineruVersion = parseSemver(mineruVersion)
  const mineruVersionOk =
    typeof status.runtime.mineru_version_ok === 'boolean'
      ? status.runtime.mineru_version_ok
      : parsedMineruVersion !== null && compareSemver(parsedMineruVersion, MIN_COMPATIBLE_MINERU) >= 0
  const mineruIncompatible = Boolean(
    status.runtime.mineru_api_found &&
      (!mineruVersionOk ||
        (parsedMineruVersion !== null &&
          compareSemver(parsedMineruVersion, MIN_COMPATIBLE_MINERU) < 0)),
  )
  const mineruNeedsUpgrade = Boolean(
    status.runtime.mineru_api_found &&
      !mineruIncompatible &&
      parsedMineruVersion !== null &&
      compareSemver(parsedMineruVersion, RECOMMENDED_MINERU) < 0,
  )

  async function persist(next: AppSettings) {
    const saved = await ipc.saveSettings(next)
    onSettingsChange(saved)
    return saved
  }

  async function refresh() {
    const next = await ipc.getSetupStatus(packChoice)
    onStatusChange(next)
    return next
  }

  async function handleCopy() {
    try {
      await navigator.clipboard.writeText(status.runtime.install_hint)
      setCopied(true)
    } catch {
      setError(SETUP_COPY.copyFailed)
    }
  }

  async function handlePackChange(next: MinerUPackChoice) {
    setPackChoice(next)
    try {
      const status = await ipc.getSetupStatus(next)
      onStatusChange(status)
    } catch {
      // Preview mode has no desktop runtime. Keep the last checklist.
    }
  }

  async function runBusy(fallback: string, task: () => Promise<void>) {
    setBusy(true)
    setError(null)
    try {
      await task()
    } catch (err: unknown) {
      setError(ipcErrorMessage(err, fallback))
    } finally {
      setBusy(false)
    }
  }

  function handleSourceChange(source: ModelSource) {
    return runBusy('保存下载源失败。', async () => {
      await persist({
        ...settings,
        service_hub: { ...settings.service_hub, model_source: source },
      })
    })
  }

  function handleRecheck() {
    return runBusy('重新检查失败。', async () => {
      await refresh()
    })
  }

  async function handleDownload() {
    if (offlineLock) {
      setError(SETUP_COPY.offline)
      return
    }
    try {
      await runBusy('下载或启动失败。', async () => {
        const latest = await persist({
          ...settings,
          service_hub: {
            ...settings.service_hub,
            default_parse_tier:
              packChoice === 'small_only'
                ? 'basic'
                : normalizeParseTier(settings.service_hub.default_parse_tier),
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
        let finished = 0
        setProgress(SETUP_COPY.downloadingCount(0, files.length))
        await mapPool(files, SETUP_DOWNLOAD_CONCURRENCY, async (item) => {
          await ipc.downloadModel(item.model_id, item.filename)
          finished += 1
          setProgress(SETUP_COPY.downloadingCount(finished, files.length))
        })
        const after = await refresh()
        if (after.runtime.runtime_ready) {
          const restarted = await restartMineruIfRunning()
          if (!restarted?.reachable) {
            await ipc.startMineru()
          }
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
        } else {
          if (files.length > 0) {
            await restartMineruIfRunning()
          }
          setError(SETUP_COPY.stillMissing)
        }
      })
    } finally {
      setProgress(null)
    }
  }

  function handleLater() {
    return runBusy('保存设置失败。', async () => {
      await persist({
        ...settings,
        setup: {
          completed: true,
          deferred: true,
          auto_start_mineru: false,
          mineru_choice: 'later',
          pack_choice: packChoice,
        },
      })
      onOpenChange(false)
    })
  }

  function handleStart() {
    return runBusy('启动 MinerU 失败。', async () => {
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
    })
  }

  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent className="w-[min(92vw,36rem)]" data-testid="setup-dialog">
        <DialogTitle>{SETUP_COPY.title}</DialogTitle>
        <DialogDescription>{SETUP_COPY.description}</DialogDescription>

        <section className="mt-4 space-y-1.5">
          <h3 className="text-xs font-medium text-ink">{SETUP_COPY.stepPython}</h3>
          <p className="text-xs text-ink-secondary">
            {status.runtime.python_ok
              ? `${SETUP_COPY.pythonReady}${status.runtime.python_version ? ` ${status.runtime.python_version}` : ''}`
              : status.runtime.python_found
                ? SETUP_COPY.pythonOld
                : SETUP_COPY.pythonMissing}
          </p>
          {!status.runtime.python_ok && (
            <p className="text-[11px] text-ink-muted">{SETUP_COPY.pythonHint}</p>
          )}
          <p className="text-[11px] text-ink-muted">
            {status.runtime.uv_found ? SETUP_COPY.uvReady : SETUP_COPY.uvMissing}
          </p>
        </section>

        <section className="mt-3 space-y-1.5">
          <h3 className="text-xs font-medium text-ink">{SETUP_COPY.stepMineru}</h3>
          <p className="text-xs text-ink-secondary">
            {status.runtime.mineru_api_found ? SETUP_COPY.mineruReady : SETUP_COPY.mineruMissing}
            {status.runtime.mineru_api_path ? ` · ${status.runtime.mineru_api_path}` : ''}
            {mineruVersion ? ` · ${SETUP_COPY.mineruVersion(mineruVersion)}` : ''}
          </p>
          {mineruIncompatible && (
            <p role="alert" className="text-[11px] text-status-warn">
              {SETUP_COPY.mineruIncompatible}
            </p>
          )}
          {mineruNeedsUpgrade && (
            <p className="text-[11px] text-status-warn">{SETUP_COPY.mineruUpgrade}</p>
          )}
          {(!status.runtime.mineru_api_found || mineruIncompatible || mineruNeedsUpgrade) && (
            <div className="rounded-md border border-hairline bg-surface px-3 py-2">
              <div className="text-[11px] text-ink-muted">{SETUP_COPY.installHintLabel}</div>
              <code className="mt-1 block break-all text-[11px] text-ink">
                {status.runtime.install_hint}
              </code>
              <div className="mt-2 flex flex-wrap items-center gap-2">
                <Button type="button" variant="secondary" size="sm" onClick={() => void handleCopy()}>
                  {copied ? SETUP_COPY.copied : SETUP_COPY.copyCommand}
                </Button>
              </div>
              <p className="mt-2 text-[11px] text-ink-muted">{SETUP_COPY.afterInstall}</p>
              <p className="mt-1 text-[11px] text-ink-muted">{SETUP_COPY.chinaMirror}</p>
            </div>
          )}
        </section>

        <section className="mt-3 space-y-2">
          <h3 className="text-xs font-medium text-ink">{SETUP_COPY.stepModels}</h3>
          <p className="text-xs text-ink-secondary">
            {status.runtime.missing_models.length === 0
              ? SETUP_COPY.modelsReady
              : `${SETUP_COPY.modelsMissing}：${status.runtime.missing_models.join('、')}`}
          </p>
          <div className="flex flex-wrap items-center gap-1.5" role="group" aria-label={SETUP_COPY.downloadSource}>
            <span className="text-[11px] text-ink-muted">{SETUP_COPY.downloadSource}</span>
            {MODEL_SOURCE_META.filter((src) => src.id !== 'local').map((src) => (
              <Button
                key={src.id}
                type="button"
                size="sm"
                variant={settings.service_hub.model_source === src.id ? 'default' : 'secondary'}
                disabled={busy}
                onClick={() => void handleSourceChange(src.id)}
              >
                {src.label}
              </Button>
            ))}
          </div>
          <fieldset className="space-y-2">
            {(
              [
                ['recommended', SETUP_COPY.recommended, SETUP_COPY.recommendedNote],
                ['small_only', SETUP_COPY.smallOnly, SETUP_COPY.smallOnlyNote],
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
                  onChange={() => void handlePackChange(value)}
                />
                <span>
                  <span className="block text-xs font-medium text-ink">{label}</span>
                  <span className="block text-[11px] text-ink-muted">{note}</span>
                </span>
              </label>
            ))}
          </fieldset>
        </section>

        {pending.length > 0 && (
          <p className="mt-3 text-[11px] text-ink-muted">
            {SETUP_COPY.pendingFiles(pending.length, pendingSize)}
          </p>
        )}
        {!status.runtime.mineru_api_found ? (
          <p className="mt-2 text-[11px] text-ink-muted">{SETUP_COPY.downloadBlocked}</p>
        ) : !mineruVersionOk ? (
          <p className="mt-2 text-[11px] text-status-warn">{SETUP_COPY.downloadBlockedVersion}</p>
        ) : null}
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
          ) : (
            <Button
              type="button"
              size="sm"
              disabled={busy || !status.runtime.mineru_api_found || !mineruVersionOk}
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

import { Popover as BasePopover } from '@base-ui/react/popover'
import { Check, ChevronDown } from 'lucide-react'
import { useEffect, useId, useMemo, useRef, useState } from 'react'
import { useHoverTooltip } from '@/components/ui/tooltip'
import { useI18n } from '@/lib/i18n'
import { cn } from '@/lib/utils'

export interface ComboboxOption {
  value: string
  label?: string
  disabled?: boolean
}

export interface ModelComboboxProps {
  value: string
  onValueChange: (value: string) => void
  options: ReadonlyArray<string | ComboboxOption>
  ariaLabel: string
  placeholder?: string
  disabled?: boolean
  allowCustom?: boolean
  size?: 'sm' | 'md'
  className?: string
  inputTestId?: string
  triggerTestId?: string
  emptyText?: string
}

function normalizeOptions(
  raw: ReadonlyArray<string | ComboboxOption>,
): ComboboxOption[] {
  const seen = new Set<string>()
  const out: ComboboxOption[] = []
  for (const item of raw) {
    const opt: ComboboxOption =
      typeof item === 'string'
        ? { value: item, label: item }
        : { value: item.value, label: item.label ?? item.value, disabled: item.disabled }
    if (!opt.value || seen.has(opt.value)) continue
    seen.add(opt.value)
    out.push(opt)
  }
  return out
}

export function ModelCombobox({
  value,
  onValueChange,
  options,
  ariaLabel,
  placeholder,
  disabled = false,
  allowCustom = true,
  size = 'sm',
  className,
  inputTestId,
  triggerTestId,
  emptyText,
}: ModelComboboxProps) {
  const { locale, t } = useI18n()
  const hover = useHoverTooltip()
  const resolvedPlaceholder = placeholder ?? t.serviceHub.modelIdPlaceholder
  const resolvedEmptyText = emptyText ?? (locale === 'en' ? 'No preset models; enter a model ID manually' : '无预置模型，可直接输入模型 ID')
  const [open, setOpen] = useState(false)
  const [draft, setDraft] = useState(value)
  const [isFiltering, setIsFiltering] = useState(false)
  const [highlightedIdx, setHighlightedIdx] = useState(-1)
  const anchorRef = useRef<HTMLDivElement>(null)
  const inputRef = useRef<HTMLInputElement>(null)
  const skipNextBlurCommitRef = useRef(false)
  const listboxId = useId()

  useEffect(() => {
    setDraft(value)
  }, [value])

  const normalizedOptions = useMemo(() => normalizeOptions(options), [options])

  const filteredOptions = useMemo(() => {
    if (!allowCustom || !isFiltering) return normalizedOptions
    const q = draft.trim().toLowerCase()
    if (!q) return normalizedOptions
    return normalizedOptions.filter(
      (opt) =>
        opt.value.toLowerCase().includes(q) ||
        (opt.label ?? '').toLowerCase().includes(q),
    )
  }, [allowCustom, draft, isFiltering, normalizedOptions])

  useEffect(() => {
    if (!open) {
      setHighlightedIdx(-1)
      return
    }
    const selectedIdx = filteredOptions.findIndex(
      (opt) => opt.value === value && !opt.disabled,
    )
    if (selectedIdx >= 0) {
      setHighlightedIdx(selectedIdx)
    } else {
      const firstEnabled = filteredOptions.findIndex((opt) => !opt.disabled)
      setHighlightedIdx(firstEnabled)
    }
  }, [open, filteredOptions, value])

  const selectedOption = normalizedOptions.find((opt) => opt.value === value)
  const hoverLabel = (allowCustom ? draft : selectedOption?.label ?? value).trim() || resolvedPlaceholder

  function commitCustomValue(raw: string) {
    const trimmed = raw.trim()
    setDraft(trimmed)
    if (trimmed !== value) {
      onValueChange(trimmed)
    }
  }

  function handleSelectOption(opt: ComboboxOption) {
    if (opt.disabled) return
    skipNextBlurCommitRef.current = true
    setDraft(opt.value)
    setIsFiltering(false)
    setOpen(false)
    if (opt.value !== value) {
      onValueChange(opt.value)
    }
    queueMicrotask(() => {
      skipNextBlurCommitRef.current = false
    })
  }

  function moveHighlight(step: 1 | -1) {
    if (filteredOptions.length === 0) return
    const len = filteredOptions.length
    let idx = highlightedIdx
    for (let i = 0; i < len; i += 1) {
      idx = idx < 0 ? (step === 1 ? 0 : len - 1) : (idx + step + len) % len
      if (!filteredOptions[idx].disabled) {
        setHighlightedIdx(idx)
        return
      }
    }
  }

  const heightCls = size === 'sm' ? 'h-7 text-[11px]' : 'h-8 text-xs'

  const anchorNode = (
      <div
        ref={anchorRef}
        onPointerEnter={(e) => hover.show(e.currentTarget, hoverLabel, 'top')}
        onPointerLeave={hover.hide}
        className={cn(
          'relative inline-flex min-w-0 max-w-full items-center overflow-hidden rounded-md border border-hairline bg-surface-elevated text-ink transition-colors hover:border-ink-muted focus-within:border-accent-blue focus-within:ring-2 focus-within:ring-accent-blue',
          disabled && 'cursor-not-allowed opacity-50',
          heightCls,
          className,
        )}
      >
        {allowCustom ? (
          <>
            <input
              ref={inputRef}
              type="text"
              role="combobox"
              aria-label={ariaLabel}
              aria-expanded={open}
              aria-controls={listboxId}
              aria-autocomplete="list"
              aria-activedescendant={
                open && highlightedIdx >= 0 && filteredOptions[highlightedIdx]
                  ? `${listboxId}-opt-${highlightedIdx}`
                  : undefined
              }
              disabled={disabled}
              value={draft}
              placeholder={resolvedPlaceholder}
              data-testid={inputTestId}
              onFocus={() => {
                if (!disabled && normalizedOptions.length > 0) {
                  setIsFiltering(false)
                  setOpen(true)
                }
              }}
              onChange={(e) => {
                setDraft(e.target.value)
                setIsFiltering(true)
                if (!open) setOpen(true)
              }}
              onBlur={() => {
                if (skipNextBlurCommitRef.current) return
                commitCustomValue(draft)
              }}
              onKeyDown={(e) => {
                if (e.nativeEvent.isComposing || e.keyCode === 229) return
                if (e.key === 'ArrowDown') {
                  e.preventDefault()
                  if (!open) {
                    setIsFiltering(false)
                    setOpen(true)
                  } else {
                    moveHighlight(1)
                  }
                  return
                }
                if (e.key === 'ArrowUp') {
                  e.preventDefault()
                  if (!open) {
                    setIsFiltering(false)
                    setOpen(true)
                  } else {
                    moveHighlight(-1)
                  }
                  return
                }
                if (e.key === 'Escape') {
                  if (open || draft !== value) {
                    e.preventDefault()
                    setDraft(value)
                    setOpen(false)
                    setIsFiltering(false)
                  }
                  return
                }
                if (e.key === 'Enter') {
                  e.preventDefault()
                  const trimmed = draft.trim()
                  const activeOpt =
                    open && highlightedIdx >= 0 ? filteredOptions[highlightedIdx] : undefined
                  const shouldPickHighlighted =
                    Boolean(activeOpt) &&
                    !activeOpt?.disabled &&
                    (!isFiltering ||
                      activeOpt?.value.toLowerCase() === trimmed.toLowerCase() ||
                      filteredOptions.length === 1)
                  if (shouldPickHighlighted && activeOpt) {
                    handleSelectOption(activeOpt)
                  } else {
                    commitCustomValue(draft)
                    setOpen(false)
                    setIsFiltering(false)
                  }
                }
              }}
              className={cn(
                'h-full min-w-0 flex-1 bg-transparent font-mono text-ink placeholder:text-ink-muted focus:outline-none disabled:cursor-not-allowed',
                size === 'sm' ? 'pl-2 pr-1 text-[11px]' : 'pl-2.5 pr-1 text-xs',
              )}
            />
            <button
              type="button"
              tabIndex={-1}
              disabled={disabled}
              aria-label={locale === 'en' ? `Open ${ariaLabel} list` : `展开${ariaLabel}列表`}
              data-testid={triggerTestId}
              onMouseDown={(e) => {
                // Prevent input blur before toggling popover
                e.preventDefault()
              }}
              onClick={() => {
                if (disabled) return
                setIsFiltering(false)
                setOpen((prev) => !prev)
                inputRef.current?.focus()
              }}
              className={cn(
                'inline-flex h-full shrink-0 items-center justify-center text-ink-muted transition-colors hover:text-ink disabled:cursor-not-allowed cursor-pointer',
                size === 'sm' ? 'px-1.5' : 'px-2',
              )}
            >
              <ChevronDown className="h-3.5 w-3.5 shrink-0" aria-hidden="true" />
            </button>
          </>
        ) : (
          <button
            type="button"
            role="combobox"
            aria-label={ariaLabel}
            aria-expanded={open}
            aria-controls={listboxId}
            disabled={disabled}
            data-testid={triggerTestId ?? inputTestId}
            onClick={() => {
              if (!disabled) setOpen((prev) => !prev)
            }}
            onKeyDown={(e) => {
              if (e.key === 'ArrowDown') {
                e.preventDefault()
                if (!open) setOpen(true)
                else moveHighlight(1)
              } else if (e.key === 'ArrowUp') {
                e.preventDefault()
                if (!open) setOpen(true)
                else moveHighlight(-1)
              } else if (e.key === 'Escape' && open) {
                e.preventDefault()
                setOpen(false)
              } else if (e.key === 'Enter' && open && highlightedIdx >= 0) {
                e.preventDefault()
                const activeOpt = filteredOptions[highlightedIdx]
                if (activeOpt && !activeOpt.disabled) {
                  handleSelectOption(activeOpt)
                }
              }
            }}
            className={cn(
              'inline-flex h-full min-w-0 flex-1 items-center justify-between gap-2 bg-transparent text-left text-ink focus:outline-none disabled:cursor-not-allowed cursor-pointer',
              size === 'sm' ? 'px-2 text-[11px]' : 'px-2.5 text-xs',
            )}
          >
            <span
              className={cn(
                'min-w-0 flex-1 truncate font-mono whitespace-nowrap',
                !selectedOption && !value && 'font-sans text-ink-muted',
              )}
            >
              {selectedOption?.label ?? (value || resolvedPlaceholder)}
            </span>
            <ChevronDown className="h-3.5 w-3.5 shrink-0 text-ink-muted" aria-hidden="true" />
          </button>
        )}
      </div>
  )

  return (
    <>
      <BasePopover.Root
        open={disabled ? false : open}
        onOpenChange={(nextOpen) => {
          if (disabled) return
          hover.hide()
          setOpen(nextOpen)
          if (!nextOpen) {
            setIsFiltering(false)
          }
        }}
      >
        {anchorNode}

        <BasePopover.Portal>
          <BasePopover.Positioner
            anchor={anchorRef}
            side="bottom"
            align="start"
            sideOffset={4}
            className="z-50"
          >
            <BasePopover.Popup
              initialFocus={false}
              finalFocus={false}
              onPointerLeave={hover.hide}
              className="max-h-64 min-w-[var(--anchor-width)] max-w-[min(460px,90vw)] overflow-y-auto rounded-lg border border-hairline bg-surface-elevated p-1 text-xs text-ink shadow-xl folio-scroll focus:outline-none"
            >
              <div id={listboxId} role="listbox" aria-label={locale === 'en' ? `${ariaLabel} options` : `${ariaLabel}选项`}>
                {filteredOptions.length > 0 ? (
                  filteredOptions.map((opt, idx) => {
                    const selected = opt.value === value
                    const highlighted = idx === highlightedIdx
                    const optLabel = opt.label ?? opt.value
                    return (
                      <div
                        key={opt.value}
                        id={`${listboxId}-opt-${idx}`}
                        role="option"
                        aria-selected={selected}
                        aria-disabled={opt.disabled || undefined}
                        onMouseDown={(e) => {
                          // Prevent input blur before option selection commits
                          e.preventDefault()
                        }}
                        onMouseEnter={(e) => {
                          if (!opt.disabled) setHighlightedIdx(idx)
                          hover.show(e.currentTarget, optLabel, 'right')
                        }}
                        onMouseLeave={hover.hide}
                        onClick={() => {
                          hover.hide()
                          handleSelectOption(opt)
                        }}
                        className={cn(
                          'flex cursor-pointer items-center justify-between gap-3 rounded-md px-2.5 py-1.5 font-mono text-xs text-ink outline-none select-none',
                          selected && 'bg-accent-blue-soft/80 font-semibold text-accent-blue',
                          highlighted && !opt.disabled && 'bg-accent-blue-soft text-accent-blue',
                          opt.disabled && 'cursor-not-allowed opacity-50',
                        )}
                      >
                        <span className="min-w-0 flex-1 truncate">{optLabel}</span>
                        {selected && (
                          <Check
                            className="h-3.5 w-3.5 shrink-0 text-accent-blue"
                            aria-hidden="true"
                          />
                        )}
                      </div>
                    )
                  })
                ) : (
                  <div className="px-2.5 py-2 text-[11px] text-ink-muted">{resolvedEmptyText}</div>
                )}
              </div>
            </BasePopover.Popup>
          </BasePopover.Positioner>
        </BasePopover.Portal>
      </BasePopover.Root>
      {hover.overlay}
    </>
  )
}

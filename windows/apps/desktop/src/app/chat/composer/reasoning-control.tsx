import { useMemo, useState } from 'react'

import { Button } from '@/components/ui/button'
import { Input } from '@/components/ui/input'
import { Switch } from '@/components/ui/switch'
import { Codicon } from '@/components/ui/codicon'
import { Check } from '@/lib/icons'
import { REASONING_LEVELS, reasoningButtonLabel } from '@/lib/model-picker-ui'
import { cn } from '@/lib/utils'

import type { ChatBarState } from './types'

export interface ReasoningChange {
  effort?: string
  showReasoning?: boolean
}

export function ComposerReasoningControl({
  disabled,
  reasoning,
  onChange
}: {
  disabled?: boolean
  reasoning?: ChatBarState['reasoning']
  onChange?: (next: ReasoningChange) => void
}) {
  const [open, setOpen] = useState(false)
  const effort = String(reasoning?.effort || '').trim().toLowerCase()
  const showReasoning = reasoning?.showReasoning !== false
  const label = reasoningButtonLabel(effort, showReasoning)
  const selected = useMemo(() => REASONING_LEVELS.find(level => level.value === effort), [effort])

  return (
    <div className="relative flex min-w-0 items-center" data-testid="composer-reasoning-control">
      <button
        aria-expanded={open}
        aria-haspopup="menu"
        aria-label="推理强度"
        className={cn(
          'flex h-(--composer-control-size) min-w-0 cursor-pointer items-center gap-1 rounded-md border border-transparent px-1.5 text-(--ui-text-secondary) hover:border-(--ui-stroke-tertiary) hover:bg-(--chrome-action-hover) hover:text-foreground',
          disabled && 'cursor-not-allowed opacity-60'
        )}
        disabled={disabled}
        onClick={() => setOpen(value => !value)}
        title={selected ? `推理强度 · ${selected.label}` : `推理强度 · ${label}`}
        type="button"
      >
        <span className="max-w-[7.5rem] truncate text-[0.72rem]">{label}</span>
        <Codicon className="shrink-0 text-(--ui-text-tertiary)" name="chevron-down" size="0.75rem" />
      </button>

      {open && (
        <div
          aria-label="推理选项"
          className="absolute right-0 bottom-full z-50 mb-2 w-[16.5rem] rounded-xl border border-(--ui-stroke-secondary) bg-(--ui-chat-bubble-background) p-1.5 shadow-md"
          role="menu"
        >
          <div className="px-2 py-1.5 text-[0.7rem] font-medium text-muted-foreground">选项</div>
          <div className="flex items-center justify-between gap-3 rounded-lg px-2 py-2">
            <span className="text-sm">思考</span>
            <Switch
              aria-label="思考"
              checked={showReasoning}
              disabled={disabled || !onChange}
              onCheckedChange={checked => onChange?.({ showReasoning: checked })}
            />
          </div>
          <div className="my-1 h-px bg-border/60" />
          <div className="px-2 py-1.5 text-[0.7rem] font-medium text-muted-foreground">推理强度</div>
          <div className="grid gap-0.5">
            {REASONING_LEVELS.map(level => {
              const active = level.value === effort
              return (
                <button
                  aria-label={level.label}
                  className={cn(
                    'flex items-center justify-between gap-2 rounded-lg px-2 py-1.5 text-left text-[0.8125rem] transition hover:bg-(--chrome-action-hover)',
                    active && 'bg-(--ui-bg-tertiary)'
                  )}
                  disabled={disabled || !onChange}
                  key={level.value}
                  onClick={() => onChange?.({ effort: level.value })}
                  role="menuitemradio"
                  aria-checked={active}
                  type="button"
                >
                  <span>{level.label}</span>
                  {active && <Check className="size-3.5 shrink-0 text-primary" />}
                </button>
              )
            })}
          </div>
        </div>
      )}
    </div>
  )
}

export function ReasoningControl(props: {
  disabled?: boolean
  reasoning?: ChatBarState['reasoning']
  onChange?: (next: ReasoningChange) => void
}) {
  return <ComposerReasoningControl {...props} />
}

export function reasoningLevelsForTest() {
  return REASONING_LEVELS
}

import { useCallback, useEffect, useMemo, useState } from 'react'

import { Button } from '@/components/ui/button'
import { Input } from '@/components/ui/input'
import { deleteEnvVar, getToolsetConfig, revealEnvVar, selectToolsetProvider, setEnvVar } from '@/hermes'
import { Check, ExternalLink, Eye, EyeOff, Loader2, Save, Trash2 } from '@/lib/icons'
import { cn } from '@/lib/utils'
import { notify, notifyError } from '@/store/notifications'

import { errorText } from './primitives'
import type { ToolEnvVar, ToolProvider, ToolsetConfig } from '@/types/hermes'

import { Pill } from './primitives'

interface ToolsetConfigPanelProps {
  toolset: string
  /** Called after a key is saved/cleared or a provider chosen, so the parent
   *  can refresh the "Configured / Needs keys" pill. */
  onConfiguredChange?: () => void
}

function providerConfigured(provider: ToolProvider, envState: Record<string, boolean>): boolean {
  if (provider.env_vars.length === 0) {
    return true
  }

  return provider.env_vars.every(ev => envState[ev.key])
}

interface EnvVarFieldProps {
  envVar: ToolEnvVar
  isSet: boolean
  onSaved: (key: string) => void
  onCleared: (key: string) => void
}

function EnvVarField({ envVar, isSet, onSaved, onCleared }: EnvVarFieldProps) {
  const [editing, setEditing] = useState(false)
  const [value, setValue] = useState('')
  const [revealed, setRevealed] = useState<string | null>(null)
  const [busy, setBusy] = useState(false)

  async function handleSave() {
    if (!value) {
      return
    }

    setBusy(true)

    try {
      const result = await setEnvVar(envVar.key, value)

      if (!result.ok) throw new Error('后端拒绝了这次保存')
      setEditing(false)
      setValue('')
      onSaved(envVar.key)
      notify({ kind: 'success', title: '密钥已保存', message: `${envVar.key} 已更新。` })
    } catch (err) {
      notifyError(err, `保存 ${envVar.key} 失败`)
    } finally {
      setBusy(false)
    }
  }

  async function handleClear() {
    if (!window.confirm(`确定删除密钥 ${envVar.key}？`)) {
      return
    }

    setBusy(true)

    try {
      const result = await deleteEnvVar(envVar.key)

      if (!result.ok) throw new Error('后端拒绝了这次删除')
      setRevealed(null)
      onCleared(envVar.key)
      notify({ kind: 'success', title: '密钥已删除', message: `${envVar.key} 已删除。` })
    } catch (err) {
      notifyError(err, `删除 ${envVar.key} 失败`)
    } finally {
      setBusy(false)
    }
  }

  async function handleReveal() {
    if (revealed !== null) {
      setRevealed(null)

      return
    }

    try {
      const result = await revealEnvVar(envVar.key)
      setRevealed(result.value)
    } catch (err) {
      notifyError(err, `显示 ${envVar.key} 失败`)
    }
  }

  return (
    <div className="grid gap-2 rounded-lg bg-background/55 p-2.5">
      <div className="flex flex-wrap items-start justify-between gap-2">
        <div className="min-w-0">
          <div className="flex flex-wrap items-center gap-2">
            <span className="font-mono text-xs font-medium">{envVar.key}</span>
            <Pill tone={isSet ? 'primary' : 'muted'}>
              {isSet && <Check className="size-3" />}
              {isSet ? '已设置' : '未设置'}
            </Pill>
          </div>
          {envVar.prompt && envVar.prompt !== envVar.key && (
            <p className="mt-0.5 text-[0.7rem] text-muted-foreground">{envVar.prompt}</p>
          )}
        </div>
        <div className="flex shrink-0 items-center gap-1.5">
          {envVar.url && (
            <Button asChild size="xs" title="打开服务商文档" variant="ghost">
              <a href={envVar.url} rel="noreferrer" target="_blank">
                文档
                <ExternalLink className="size-3" />
              </a>
            </Button>
          )}
          {isSet && (
            <Button onClick={() => void handleReveal()} size="icon-xs" title="显示值" variant="ghost">
              {revealed !== null ? <EyeOff /> : <Eye />}
            </Button>
          )}
          <Button onClick={() => setEditing(e => !e)} size="xs" variant="outline">
            {isSet ? '替换' : '设置'}
          </Button>
          {isSet && (
            <Button disabled={busy} onClick={() => void handleClear()} size="icon-xs" title="清除" variant="ghost">
              <Trash2 />
            </Button>
          )}
        </div>
      </div>

      {isSet && revealed !== null && (
        <div className="rounded-md bg-background px-2.5 py-1.5 font-mono text-xs text-foreground">
          {revealed || '---'}
        </div>
      )}

      {editing && (
        <div className="flex flex-wrap items-center gap-2">
          <Input
            autoFocus
            className="min-w-52 flex-1 font-mono"
            onChange={e => setValue(e.target.value)}
            placeholder={envVar.prompt || envVar.key}
            type={envVar.default ? 'text' : 'password'}
            value={value}
          />
          <Button disabled={busy || !value} onClick={() => void handleSave()} size="sm">
            {busy ? <Loader2 className="size-3.5 animate-spin" /> : <Save />}
            保存
          </Button>
          <Button onClick={() => setEditing(false)} size="sm" variant="outline">
            取消
          </Button>
        </div>
      )}
    </div>
  )
}

export function ToolsetConfigPanel({ toolset, onConfiguredChange }: ToolsetConfigPanelProps) {
  const [cfg, setCfg] = useState<ToolsetConfig | null>(null)
  const [loading, setLoading] = useState(true)
  const [loadError, setLoadError] = useState<string | null>(null)
  const [selecting, setSelecting] = useState<string | null>(null)
  const [activeProvider, setActiveProvider] = useState<string | null>(null)
  // Live per-key set/unset state, seeded from the endpoint then patched locally.
  const [envState, setEnvState] = useState<Record<string, boolean>>({})

  const refresh = useCallback(async () => {
    setLoading(true)
    setLoadError(null)

    try {
      const next = await getToolsetConfig(toolset)
      setCfg(next)
      const seeded: Record<string, boolean> = {}

      for (const provider of next.providers) {
        for (const ev of provider.env_vars) {
          seeded[ev.key] = ev.is_set
        }
      }

      setEnvState(seeded)
    } catch (err) {
      setLoadError(errorText(err))
    } finally {
      setLoading(false)
    }
  }, [toolset])

  useEffect(() => {
    void refresh()
  }, [refresh])

  const providers = useMemo(() => cfg?.providers ?? [], [cfg])

  // Default the expanded provider to the first one that is fully configured,
  // else the first provider.
  useEffect(() => {
    if (activeProvider || providers.length === 0) {
      return
    }

    const configured = providers.find(p => providerConfigured(p, envState))
    setActiveProvider((configured ?? providers[0]).name)
  }, [activeProvider, providers, envState])

  async function handleSelect(provider: ToolProvider) {
    setActiveProvider(provider.name)
    setSelecting(provider.name)

    try {
      const result = await selectToolsetProvider(toolset, provider.name)

      if (!result.ok) throw new Error('后端拒绝了这次切换')
      notify({ kind: 'success', title: '提供方已切换', message: `${provider.name} 已启用。` })
      onConfiguredChange?.()
    } catch (err) {
      notifyError(err, `切换到 ${provider.name} 失败`)
    } finally {
      setSelecting(null)
    }
  }

  function patchEnv(key: string, isSet: boolean) {
    setEnvState(c => ({ ...c, [key]: isSet }))
    onConfiguredChange?.()
  }

  const emptyMessage = useMemo(() => {
    if (loading || !cfg) {
      return null
    }

    if (!cfg.has_category) {
      return '该工具集没有提供方选项，启用后即可按当前配置使用。'
    }

    if (providers.length === 0) {
      return '该工具集当前没有可用提供方。'
    }

    return null
  }, [cfg, loading, providers.length])

  if (loading) {
    return (
      <div className="flex items-center gap-2 px-1 py-3 text-xs text-muted-foreground">
        <Loader2 className="size-3.5 animate-spin" />
        正在加载配置…
      </div>
    )
  }

  if (loadError) {
    return <p className="px-1 py-3 text-xs text-destructive">工具集配置加载失败：{loadError}</p>
  }

  if (emptyMessage) {
    return <p className="px-1 py-3 text-xs text-muted-foreground">{emptyMessage}</p>
  }

  return (
    <div className="mt-3 grid gap-2">
      {providers.map(provider => {
        const isActive = activeProvider === provider.name
        const configured = providerConfigured(provider, envState)

        return (
          <div className="overflow-hidden rounded-xl bg-background/60" key={provider.name}>
            <button
              aria-pressed={isActive}
              className={cn(
                'flex w-full items-center justify-between gap-3 px-3 py-2.5 text-left transition hover:bg-accent/50',
                isActive && 'bg-accent/40'
              )}
              onClick={() => void handleSelect(provider)}
              type="button"
            >
              <span className="flex min-w-0 items-center gap-2">
                <span className="truncate text-sm font-medium">{provider.name}</span>
                {provider.badge && <Pill>{provider.badge}</Pill>}
                {configured && (
                  <Pill tone="primary">
                    <Check className="size-3" />
                    已就绪
                  </Pill>
                )}
              </span>
              {selecting === provider.name && <Loader2 className="size-3.5 shrink-0 animate-spin" />}
            </button>

            {isActive && (
              <div className="grid gap-2 bg-muted/20 p-3">
                {provider.tag && <p className="text-[0.72rem] text-muted-foreground">{provider.tag}</p>}
                {provider.requires_nous_auth && (
                  <p className="text-[0.72rem] text-muted-foreground">包含在 Nous 订阅内，登录 Nous Portal 后启用。</p>
                )}
                {provider.env_vars.length === 0 ? (
                  <p className="text-[0.72rem] text-muted-foreground">无需 API 密钥。</p>
                ) : (
                  provider.env_vars.map(ev => (
                    <EnvVarField
                      envVar={ev}
                      isSet={Boolean(envState[ev.key])}
                      key={ev.key}
                      onCleared={key => patchEnv(key, false)}
                      onSaved={key => patchEnv(key, true)}
                    />
                  ))
                )}
                {provider.post_setup && (
                  <p className="text-[0.72rem] text-muted-foreground">
                    该提供方还需要额外设置（{provider.post_setup}），请先在命令行运行{' '}
                    <code className="font-mono">hermes tools</code>。
                  </p>
                )}
              </div>
            )}
          </div>
        )
      })}
    </div>
  )
}

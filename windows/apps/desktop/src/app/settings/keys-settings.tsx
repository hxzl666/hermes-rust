import { useCallback, useEffect, useMemo, useState } from 'react'

import { Button } from '@/components/ui/button'
import { Codicon } from '@/components/ui/codicon'
import { Input } from '@/components/ui/input'
import { deleteEnvVar, getEnvVars, revealEnvVar, setEnvVar } from '@/hermes'
import { Check, Eye, EyeOff, Save, Settings2, Trash2, Zap } from '@/lib/icons'
import { cn } from '@/lib/utils'
import { notify, notifyError } from '@/store/notifications'
import type { EnvVarInfo } from '@/types/hermes'

import { CONTROL_TEXT } from './constants'
import {
  asText,
  includesQuery,
  prettyName,
  providerGroup,
  providerPriority,
  redactedValue,
  withoutKey
} from './helpers'
import { ErrorState, errorText, LoadingState, Pill, SectionHeading, SettingsContent } from './primitives'
import type { EnvPatch, EnvRowProps, ProviderGroup, SearchProps } from './types'

const SHOW_ADVANCED_STORAGE_KEY = 'desktop.settings.keys.show_advanced'

interface EnvActionsProps {
  varKey: string
  info: EnvVarInfo
  saving: string | null
  onEdit: () => void
  onClear: (key: string) => void
  onReveal: (key: string) => void
  isRevealed: boolean
  showReveal?: boolean
}

function EnvActions({
  varKey,
  info,
  saving,
  onEdit,
  onClear,
  onReveal,
  isRevealed,
  showReveal = true
}: EnvActionsProps) {
  return (
    <div className="flex shrink-0 items-center gap-1.5">
      {info.url && (
        <Button asChild size="xs" title="打开服务商文档" variant="ghost">
          <a href={info.url} rel="noreferrer" target="_blank">
            文档
          </a>
        </Button>
      )}
      {info.is_set && showReveal && (
        <Button
          onClick={() => onReveal(varKey)}
          size="icon-xs"
          title={isRevealed ? '隐藏值' : '显示值'}
          variant="ghost"
        >
          {isRevealed ? <EyeOff /> : <Eye />}
        </Button>
      )}
      <Button onClick={onEdit} size="xs" variant="outline">
        {info.is_set ? '替换' : '设置'}
      </Button>
      {info.is_set && (
        <Button
          disabled={saving === varKey}
          onClick={() => onClear(varKey)}
          size="icon-xs"
          title="清除"
          variant="ghost"
        >
          <Trash2 />
        </Button>
      )}
    </div>
  )
}

function EnvVarRow({
  varKey,
  info,
  edits,
  revealed,
  saving,
  setEdits,
  onSave,
  onClear,
  onReveal,
  compact = false
}: EnvRowProps) {
  const isEditing = edits[varKey] !== undefined
  const isRevealed = revealed[varKey] !== undefined
  const value = isRevealed ? revealed[varKey] : info.redacted_value
  const startEdit = () => setEdits(c => ({ ...c, [varKey]: '' }))

  if (compact && !isEditing) {
    return (
      <div className="flex items-center justify-between gap-3 py-1.5">
        <div className="min-w-0">
          <div className="truncate font-mono text-[0.72rem] text-muted-foreground">{varKey}</div>
          <div className="truncate text-[0.68rem] text-muted-foreground/70">{info.description}</div>
        </div>
        <EnvActions
          info={info}
          isRevealed={isRevealed}
          onClear={onClear}
          onEdit={startEdit}
          onReveal={onReveal}
          saving={saving}
          showReveal={false}
          varKey={varKey}
        />
      </div>
    )
  }

  return (
    <div className="grid gap-2 rounded-xl bg-background/55 p-3">
      <div className="flex flex-wrap items-start justify-between gap-3">
        <div className="min-w-0">
          <div className="flex flex-wrap items-center gap-2">
            <span className="font-mono text-xs font-medium">{varKey}</span>
            <Pill tone={info.is_set ? 'primary' : 'muted'}>
              {info.is_set && <Check className="size-3" />}
              {info.is_set ? '已设置' : '未设置'}
            </Pill>
          </div>
          <p className="mt-1 text-xs leading-5 text-muted-foreground">{info.description}</p>
        </div>
        <EnvActions
          info={info}
          isRevealed={isRevealed}
          onClear={onClear}
          onEdit={startEdit}
          onReveal={onReveal}
          saving={saving}
          varKey={varKey}
        />
      </div>

      {!isEditing && info.is_set && (
        <div
          className={cn(
            'rounded-md px-3 py-2 font-mono text-xs',
            isRevealed ? 'bg-background text-foreground' : 'bg-muted/30 text-muted-foreground'
          )}
        >
          {value || '---'}
        </div>
      )}

      {isEditing && (
        <div className="flex flex-wrap items-center gap-2">
          <Input
            autoFocus
            className={cn('min-w-56 flex-1 font-mono', CONTROL_TEXT)}
            onChange={e => setEdits(c => ({ ...c, [varKey]: e.target.value }))}
            placeholder={info.is_set ? '输入新值替换当前值' : '输入值'}
            type={info.is_password ? 'password' : 'text'}
            value={edits[varKey]}
          />
          <Button disabled={saving === varKey || !edits[varKey]} onClick={() => onSave(varKey)} size="sm">
            <Save />
            {saving === varKey ? '保存中…' : '保存'}
          </Button>
          <Button onClick={() => setEdits(c => withoutKey(c, varKey))} size="sm" variant="outline">
            <Codicon name="close" />
            取消
          </Button>
        </div>
      )}
    </div>
  )
}

function EnvProviderGroup({
  group,
  rowProps
}: {
  group: ProviderGroup
  rowProps: Omit<EnvRowProps, 'varKey' | 'info'>
}) {
  const [expanded, setExpanded] = useState(false)
  const setCount = group.entries.filter(([, info]) => info.is_set).length

  return (
    <div className="overflow-hidden rounded-xl bg-background/60">
      <button
        className="flex w-full items-center justify-between gap-3 bg-transparent px-3 py-2.5 text-left hover:bg-accent/50"
        onClick={() => setExpanded(e => !e)}
        type="button"
      >
        <span className="flex min-w-0 items-center gap-2">
          <Zap className="size-4 shrink-0 text-muted-foreground" />
          <span className="truncate text-sm font-medium">{group.name === '其他' ? '其他服务商' : group.name}</span>
          {setCount > 0 && <Pill tone="primary">已设置 {setCount} 个</Pill>}
        </span>
        <span className="text-xs text-muted-foreground">{group.entries.length} 个密钥</span>
      </button>
      {expanded && (
        <div className="grid gap-2 bg-muted/20 p-3">
          {group.entries.map(([key, info]) => (
            <EnvVarRow compact={!info.is_set} info={info} key={key} varKey={key} {...rowProps} />
          ))}
        </div>
      )}
    </div>
  )
}

export function KeysSettings({ query, embedded = false }: SearchProps & { embedded?: boolean }) {
  const [vars, setVars] = useState<Record<string, EnvVarInfo> | null>(null)
  const [loadError, setLoadError] = useState<string | null>(null)
  const [reloadTick, setReloadTick] = useState(0)
  const [newKey, setNewKey] = useState('')
  const [newValue, setNewValue] = useState('')
  const [edits, setEdits] = useState<Record<string, string>>({})
  const [revealed, setRevealed] = useState<Record<string, string>>({})
  const [saving, setSaving] = useState<string | null>(null)

  const [showAdvanced, setShowAdvanced] = useState<boolean>(() => {
    try {
      const stored = window.localStorage.getItem(SHOW_ADVANCED_STORAGE_KEY)

      if (stored === null) {
        return false
      }

      return stored === 'true'
    } catch {
      return false
    }
  })

  useEffect(() => {
    try {
      window.localStorage.setItem(SHOW_ADVANCED_STORAGE_KEY, showAdvanced ? 'true' : 'false')
    } catch {
      // Ignore persistence failures and keep in-memory preference.
    }
  }, [showAdvanced])

  useEffect(() => {
    let cancelled = false

    void (async () => {
      try {
        const next = await getEnvVars()

        if (!cancelled) {
          setVars(next)
          setLoadError(null)
        }
      } catch (err) {
        if (!cancelled) {
          setLoadError(errorText(err))
        }
      }
    })()

    return () => void (cancelled = true)
  }, [reloadTick])

  const filterEnv = useCallback(
    (info: EnvVarInfo, key: string, q: string, cat: string, extra?: string) => {
      if (asText(info.category) !== cat) {
        return false
      }

      if (!showAdvanced && Boolean(info.advanced)) {
        return false
      }

      if (!q) {
        return true
      }

      return (
        key.toLowerCase().includes(q) ||
        includesQuery(info.description, q) ||
        Boolean(extra && extra.toLowerCase().includes(q))
      )
    },
    [showAdvanced]
  )

  const providerGroups = useMemo<ProviderGroup[]>(() => {
    if (!vars) {
      return []
    }

    const q = query.trim().toLowerCase()

    const entries = Object.entries(vars).filter(([key, info]) =>
      filterEnv(info, key, q, 'provider', providerGroup(key))
    )

    const groups = new Map<string, [string, EnvVarInfo][]>()

    for (const entry of entries) {
      const name = providerGroup(entry[0])
      groups.set(name, [...(groups.get(name) ?? []), entry])
    }

    return Array.from(groups, ([name, entries]) => ({
      name,
      priority: providerPriority(name),
      entries: entries.sort(([a], [b]) => a.localeCompare(b)),
      hasAnySet: entries.some(([, info]) => info.is_set)
    })).sort((a, b) => a.priority - b.priority || a.name.localeCompare(b.name))
  }, [filterEnv, query, vars])

  const otherGroups = useMemo(() => {
    if (!vars) {
      return []
    }

    const q = query.trim().toLowerCase()

    const labels: Record<string, string> = {
      tool: '工具密钥',
      messaging: '消息平台密钥',
      setting: '其他设置项'
    }

    return ['tool', 'messaging', 'setting'].flatMap(cat => {
      const entries = Object.entries(vars)
        .filter(([key, info]) => filterEnv(info, key, q, cat))
        .sort(([a], [b]) => a.localeCompare(b))

      return entries.length === 0 ? [] : [{ category: cat, label: labels[cat] ?? prettyName(cat), entries }]
    })
  }, [filterEnv, query, vars])

  function patchVar(key: string, patch: EnvPatch) {
    setVars(c => (c ? { ...c, [key]: { ...c[key], ...patch } } : c))
  }

  function clearLocalState(key: string) {
    setEdits(c => withoutKey(c, key))
    setRevealed(c => withoutKey(c, key))
  }

  async function handleSave(key: string) {
    const value = edits[key]

    if (!value) {
      return
    }

    setSaving(key)

    try {
      const result = await setEnvVar(key, value)

      if (!result.ok) {
        throw new Error('后端拒绝了这次保存')
      }

      patchVar(key, { is_set: true, redacted_value: redactedValue(value) })
      clearLocalState(key)
      notify({ kind: 'success', title: '密钥已保存', message: `${key} 已更新。` })
    } catch (err) {
      notifyError(err, `保存 ${key} 失败`)
    } finally {
      setSaving(null)
    }
  }

  async function handleClear(key: string) {
    if (!window.confirm(`确定删除密钥 ${key}？`)) {
      return
    }

    setSaving(key)

    try {
      const result = await deleteEnvVar(key)

      if (!result.ok) {
        throw new Error('后端拒绝了这次删除')
      }

      setVars(c => (c ? withoutKey(c, key) : c))
      clearLocalState(key)
      notify({ kind: 'success', title: '密钥已删除', message: `${key} 已删除。` })
    } catch (err) {
      notifyError(err, `删除 ${key} 失败`)
    } finally {
      setSaving(null)
    }
  }

  async function handleReveal(key: string) {
    if (revealed[key]) {
      setRevealed(c => withoutKey(c, key))

      return
    }

    try {
      const result = await revealEnvVar(key)

      if (!result.value && vars?.[key]?.is_set) {
        throw new Error('后端没有返回该密钥的值')
      }

      setRevealed(c => ({ ...c, [key]: result.value }))
    } catch (err) {
      notifyError(err, `显示 ${key} 失败`)
    }
  }

  async function handleAddKey() {
    const key = newKey.trim()

    if (!/^[A-Za-z_][A-Za-z0-9_]*$/.test(key)) {
      notify({
        kind: 'warning',
        title: '密钥名不合法',
        message: '请用字母、数字和下划线，且不能以数字开头，如 OPENAI_API_KEY。'
      })

      return
    }

    if (!newValue) {
      notify({ kind: 'warning', title: '密钥值为空', message: '请填写密钥值再保存。' })

      return
    }

    setSaving(key)

    try {
      const result = await setEnvVar(key, newValue)

      if (!result.ok) {
        throw new Error('后端拒绝了这次保存')
      }

      setNewKey('')
      setNewValue('')
      setReloadTick(t => t + 1)
      notify({ kind: 'success', title: '密钥已保存', message: `${key} 已保存。` })
    } catch (err) {
      notifyError(err, `保存 ${key} 失败`)
    } finally {
      setSaving(null)
    }
  }

  if (loadError && !vars) {
    const errorBody = (
      <ErrorState message={loadError} onRetry={() => setReloadTick(t => t + 1)} title="API 密钥加载失败" />
    )

    return embedded ? errorBody : <SettingsContent>{errorBody}</SettingsContent>
  }

  if (!vars) {
    return embedded ? (
      <div className="py-3 text-xs text-muted-foreground">正在加载 API 密钥…</div>
    ) : (
      <LoadingState label="正在加载 API 密钥…" />
    )
  }

  const rowProps = {
    edits,
    revealed,
    saving,
    setEdits,
    onSave: handleSave,
    onClear: handleClear,
    onReveal: handleReveal
  }

  const configuredCount = providerGroups.filter(g => g.hasAnySet).length

  const body = (
    <>
      <div className="mb-4 flex items-center justify-between gap-3">
        <SectionHeading icon={Zap} meta={`已配置 ${configuredCount}/${providerGroups.length} 组`} title="API 密钥" />
        <Button onClick={() => setShowAdvanced(s => !s)} size="sm" variant="outline">
          {showAdvanced ? '隐藏高级项' : '显示高级项'}
        </Button>
      </div>

      <div className="mb-6 grid gap-2 rounded-xl bg-background/55 p-3">
        <div className="text-sm font-medium">新增密钥</div>
        <div className="text-xs text-muted-foreground">
          密钥仅保存在本机，经系统安全存储加密后落盘（不存明文）；新建终端时注入终端环境变量。网关令牌请在「网关」页填写，这里是各服务商/工具的环境变量密钥。
        </div>
        <div className="flex flex-wrap items-center gap-2">
          <Input
            className={cn('min-w-48 flex-1 font-mono', CONTROL_TEXT)}
            onChange={e => setNewKey(e.target.value)}
            placeholder="密钥名，如 OPENAI_API_KEY"
            value={newKey}
          />
          <Input
            autoComplete="off"
            className={cn('min-w-48 flex-1 font-mono', CONTROL_TEXT)}
            onChange={e => setNewValue(e.target.value)}
            placeholder="密钥值"
            type="password"
            value={newValue}
          />
          <Button
            disabled={saving !== null || !newKey.trim() || !newValue}
            onClick={() => void handleAddKey()}
            size="sm"
          >
            <Save />
            保存密钥
          </Button>
        </div>
      </div>

      {Object.keys(vars).length === 0 && (
        <div className="mb-6 text-xs text-muted-foreground">暂无已保存的密钥，用上面的表单新增。</div>
      )}

      <div className="mb-6">
        <div className="grid gap-2">
          {providerGroups.map(group => (
            <EnvProviderGroup group={group} key={group.name} rowProps={rowProps} />
          ))}
        </div>
      </div>

      {otherGroups.map(group => (
        <div className="mb-6" key={group.category}>
          <SectionHeading
            icon={Settings2}
            meta={`已设置 ${group.entries.filter(([, i]) => i.is_set).length}/${group.entries.length} 个`}
            title={group.label}
          />
          <div className="grid gap-2">
            {group.entries.map(([key, info]) => (
              <EnvVarRow info={info} key={key} varKey={key} {...rowProps} />
            ))}
          </div>
        </div>
      ))}
    </>
  )

  return embedded ? <div>{body}</div> : <SettingsContent>{body}</SettingsContent>
}

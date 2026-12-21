import { useCallback, useEffect, useMemo, useState } from 'react'

import { Button } from '@/components/ui/button'
import { Input } from '@/components/ui/input'
import { deleteEnvVar, getEnvVars, revealEnvVar, setEnvVar } from '@/hermes'
import { Eye, EyeOff, KeyRound, Save, Trash2 } from '@/lib/icons'
import { cn } from '@/lib/utils'
import { notify, notifyError } from '@/store/notifications'
import type { EnvVarInfo } from '@/types/hermes'

import { CONTROL_TEXT } from './constants'
import { LoadingState, Pill, SectionHeading, SettingsContent } from './primitives'
import type { SearchProps } from './types'

interface GatewayEntry {
  envOverride: boolean
  mode: 'local' | 'remote'
  remoteTokenPreview: string | null
  remoteTokenSet: boolean
  remoteUrl: string
}

/** 密码与登录：环境变量密钥列表（脱敏/显示/删除/新增）+ 网关令牌状态 + 加密存储说明。 */
export function PasswordsSettings({ query }: SearchProps) {
  const [vars, setVars] = useState<Record<string, EnvVarInfo> | null>(null)
  const [gateway, setGateway] = useState<GatewayEntry | null>(null)
  const [revealed, setRevealed] = useState<Record<string, string>>({})
  const [saving, setSaving] = useState<string | null>(null)
  const [newKey, setNewKey] = useState('')
  const [newValue, setNewValue] = useState('')

  const load = useCallback(async () => {
    try {
      const next = await getEnvVars()
      setVars(next)
    } catch (err) {
      notifyError(err, '密钥列表加载失败')
    }
    try {
      const config = await window.hermesDesktop?.getConnectionConfig?.()
      if (config) {
        setGateway({
          envOverride: config.envOverride,
          mode: config.mode,
          remoteTokenPreview: config.remoteTokenPreview,
          remoteTokenSet: config.remoteTokenSet,
          remoteUrl: config.remoteUrl
        })
      }
    } catch {
      /* 网关状态读取失败不阻塞密钥管理 */
    }
  }, [])

  useEffect(() => {
    void load()
  }, [load])

  const entries = useMemo(() => {
    const q = query.trim().toLowerCase()
    return Object.entries(vars ?? {})
      .filter(([key, info]) => !q || key.toLowerCase().includes(q) || (info.description ?? '').toLowerCase().includes(q))
      .sort(([a], [b]) => a.localeCompare(b))
  }, [query, vars])

  async function toggleReveal(key: string) {
    if (revealed[key] !== undefined) {
      setRevealed(current => {
        const next = { ...current }
        delete next[key]
        return next
      })
      return
    }
    try {
      const result = await revealEnvVar(key)
      setRevealed(current => ({ ...current, [key]: result.value ?? '' }))
    } catch (err) {
      notifyError(err, `显示 ${key} 失败`)
    }
  }

  async function remove(key: string) {
    if (!window.confirm(`确定删除密钥 ${key}？此操作不可恢复。`)) return
    setSaving(key)
    try {
      const result = await deleteEnvVar(key)
      if (!result.ok) throw new Error('后端拒绝了这次删除')
      setVars(current => {
        if (!current) return current
        const next = { ...current }
        delete next[key]
        return next
      })
      notify({ kind: 'success', title: '密钥已删除', message: `${key} 已删除。` })
    } catch (err) {
      notifyError(err, `删除 ${key} 失败`)
    } finally {
      setSaving(null)
    }
  }

  async function addKey() {
    const key = newKey.trim()
    const value = newValue.trim()
    if (!key || !value) return
    setSaving(key)
    try {
      const result = await setEnvVar(key, value)
      if (!result.ok) throw new Error('后端拒绝了这次保存')
      setNewKey('')
      setNewValue('')
      await load()
      notify({ kind: 'success', title: '密钥已保存', message: `${key} 已加密保存。` })
    } catch (err) {
      notifyError(err, `保存 ${key} 失败`)
    } finally {
      setSaving(null)
    }
  }

  if (!vars) return <LoadingState label="正在加载密钥…" />

  const gatewayRows = [
    {
      title: '网关模式',
      value: gateway?.envOverride ? '环境变量覆盖' : gateway?.mode === 'remote' ? '远程网关' : '本地（不走网关）'
    },
    {
      title: '网关地址',
      value: gateway?.remoteUrl || '（未配置）'
    },
    {
      title: '网关令牌',
      value: gateway?.remoteTokenSet
        ? `已保存（${gateway.remoteTokenPreview ?? '已隐藏'}）`
        : '未保存（无鉴权网关可不填）'
    }
  ]

  return (
    <SettingsContent>
      <SectionHeading icon={KeyRound} title="网关与登录状态" />
      <div className="divide-y divide-border/40">
        {gatewayRows.map(row => (
          <div className="flex flex-wrap items-center justify-between gap-2 py-2.5" key={row.title}>
            <span className="text-sm">{row.title}</span>
            <span className="min-w-0 truncate font-mono text-xs text-muted-foreground">{row.value}</span>
          </div>
        ))}
      </div>
      <p className="mt-3 rounded-xl border border-border/70 bg-muted/20 px-3 py-2 text-xs leading-5 text-muted-foreground">
        所有密钥只保存在本机用户数据目录，通过 Electron safeStorage（系统安全存储）加密落盘；界面只回显掩码，
        点击「显示」才会临时解密。网关令牌在「设置 → 网关」页修改。本版本不支持官方 OAuth 登录流程，请使用网关地址与令牌。
      </p>

      <div className="mt-8">
        <SectionHeading icon={KeyRound} meta={`${entries.length} 个`} title="环境变量密钥" />
        <div className="mb-3 flex flex-wrap items-center gap-2 rounded-xl border border-border/70 bg-muted/10 p-2.5">
          <Input
            className={cn('h-8 min-w-40 flex-1 font-mono', CONTROL_TEXT)}
            onChange={e => setNewKey(e.target.value)}
            placeholder="KEY_NAME（如 OPENAI_API_KEY）"
            value={newKey}
          />
          <Input
            className={cn('h-8 min-w-40 flex-1 font-mono', CONTROL_TEXT)}
            onChange={e => setNewValue(e.target.value)}
            placeholder="密钥值（加密保存）"
            type="password"
            value={newValue}
          />
          <Button disabled={!newKey.trim() || !newValue.trim() || saving === newKey.trim()} onClick={() => void addKey()} size="sm">
            <Save className="size-3.5" />
            添加密钥
          </Button>
        </div>
        {entries.length === 0 ? (
          <div className="py-3 text-xs text-muted-foreground">
            {query.trim() ? '没有匹配的密钥。' : '尚未保存任何环境变量密钥。'}
          </div>
        ) : (
          <div className="divide-y divide-border/40">
            {entries.map(([key, info]) => {
              const isRevealed = revealed[key] !== undefined
              return (
                <div className="grid gap-2 py-3" key={key}>
                  <div className="flex flex-wrap items-center justify-between gap-2">
                    <div className="min-w-0">
                      <div className="flex flex-wrap items-center gap-2">
                        <span className="font-mono text-xs font-medium">{key}</span>
                        <Pill tone={info.is_set ? 'primary' : 'muted'}>{info.is_set ? '已设置' : '未设置'}</Pill>
                      </div>
                      {info.description && (
                        <p className="mt-1 text-xs leading-5 text-muted-foreground">{info.description}</p>
                      )}
                    </div>
                    <div className="flex items-center gap-1.5">
                      {info.is_set && (
                        <Button onClick={() => void toggleReveal(key)} size="icon-xs" title={isRevealed ? '隐藏值' : '显示值'} variant="ghost">
                          {isRevealed ? <EyeOff className="size-3.5" /> : <Eye className="size-3.5" />}
                        </Button>
                      )}
                      {info.is_set && (
                        <Button disabled={saving === key} onClick={() => void remove(key)} size="icon-xs" title="删除" variant="ghost">
                          <Trash2 className="size-3.5" />
                        </Button>
                      )}
                    </div>
                  </div>
                  {isRevealed && (
                    <div className="rounded-md bg-muted/30 px-3 py-2 font-mono text-xs break-all">
                      {revealed[key] || '---'}
                    </div>
                  )}
                </div>
              )
            })}
          </div>
        )}
      </div>
    </SettingsContent>
  )
}

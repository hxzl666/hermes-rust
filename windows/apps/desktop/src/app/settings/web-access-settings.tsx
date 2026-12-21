import { useEffect, useMemo, useState } from 'react'

import { Button } from '@/components/ui/button'
import { Input } from '@/components/ui/input'
import { Switch } from '@/components/ui/switch'
import {
  deleteEnvVar,
  getEnvVars,
  getHermesConfigRecord,
  revealEnvVar,
  saveHermesConfig,
  setEnvVar
} from '@/hermes'
import { Eye, EyeOff, Globe, Save, Trash2 } from '@/lib/icons'
import { cn } from '@/lib/utils'
import { notify, notifyError } from '@/store/notifications'
import type { EnvVarInfo } from '@/types/hermes'

import { CONTROL_TEXT } from './constants'
import { LoadingState, Pill, SectionHeading, SettingsContent } from './primitives'
import type { SearchProps } from './types'

const WEB_ENV_KEYS = [
  'TAVILY_API_KEY',
  'EXA_API_KEY',
  'FIRECRAWL_API_KEY',
  'JINA_API_KEY',
  'SERPER_API_KEY',
  'BRAVE_SEARCH_API_KEY'
] as const

const WEB_KEY_LABELS: Record<string, string> = {
  TAVILY_API_KEY: 'Tavily 搜索',
  EXA_API_KEY: 'Exa 搜索',
  FIRECRAWL_API_KEY: 'Firecrawl 抓取',
  JINA_API_KEY: 'Jina Reader',
  SERPER_API_KEY: 'Serper 搜索',
  BRAVE_SEARCH_API_KEY: 'Brave Search'
}

/** 网页访问：网页搜索/提取服务商密钥（/api/env 加密保存）+ 允许私有 URL 开关。 */
export function WebAccessSettings({ query, onConfigSaved }: SearchProps & { onConfigSaved?: () => void }) {
  const [vars, setVars] = useState<Record<string, EnvVarInfo> | null>(null)
  const [allowPrivate, setAllowPrivate] = useState(false)
  const [revealed, setRevealed] = useState<Record<string, string>>({})
  const [edits, setEdits] = useState<Record<string, string>>({})
  const [saving, setSaving] = useState<string | null>(null)

  async function load() {
    try {
      const [next, config] = await Promise.all([getEnvVars(), getHermesConfigRecord()])
      setVars(next)
      const security = config.security
      setAllowPrivate(
        Boolean(security && typeof security === 'object' && (security as Record<string, unknown>).allow_private_urls === true)
      )
    } catch (err) {
      notifyError(err, '网页访问设置加载失败')
    }
  }

  useEffect(() => {
    void load()
  }, [])

  const keys = useMemo(() => {
    const q = query.trim().toLowerCase()
    return WEB_ENV_KEYS.filter(
      key => !q || key.toLowerCase().includes(q) || (WEB_KEY_LABELS[key] ?? '').toLowerCase().includes(q)
    )
  }, [query])

  async function saveKey(key: string) {
    const value = edits[key]
    if (!value) return
    setSaving(key)
    try {
      const result = await setEnvVar(key, value)
      if (!result.ok) throw new Error('后端拒绝了这次保存')
      setEdits(current => {
        const next = { ...current }
        delete next[key]
        return next
      })
      await load()
      notify({ kind: 'success', title: '搜索密钥已保存', message: `${key} 已加密保存。` })
    } catch (err) {
      notifyError(err, `保存 ${key} 失败`)
    } finally {
      setSaving(null)
    }
  }

  async function removeKey(key: string) {
    if (!window.confirm(`确定删除 ${key}？`)) return
    setSaving(key)
    try {
      const result = await deleteEnvVar(key)
      if (!result.ok) throw new Error('后端拒绝了这次删除')
      await load()
      notify({ kind: 'success', title: '密钥已删除', message: `${key} 已删除。` })
    } catch (err) {
      notifyError(err, `删除 ${key} 失败`)
    } finally {
      setSaving(null)
    }
  }

  async function reveal(key: string) {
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

  async function togglePrivate(next: boolean) {
    const previous = allowPrivate
    setAllowPrivate(next)
    try {
      const result = await saveHermesConfig({ security: { allow_private_urls: next } })
      if (!result.ok) throw new Error('后端拒绝了这次保存')
      onConfigSaved?.()
      notify({ kind: 'success', title: '已保存', message: next ? '允许访问私有/本地 URL。' : '禁止访问私有/本地 URL。' })
    } catch (err) {
      setAllowPrivate(previous)
      notifyError(err, '保存私有 URL 设置失败')
    }
  }

  if (!vars) return <LoadingState label="正在加载网页访问设置…" />

  return (
    <SettingsContent>
      <SectionHeading icon={Globe} title="网页搜索与提取" />
      <p className="mb-3 text-xs leading-5 text-muted-foreground">
        网页搜索/提取由外部网关消费这些服务商密钥；密钥仅本机加密保存，不发送给渲染进程以外的任何地方。
      </p>
      {keys.length === 0 ? (
        <div className="py-3 text-xs text-muted-foreground">没有匹配的搜索服务商。</div>
      ) : (
        <div className="divide-y divide-border/40">
          {keys.map(key => {
            const info = vars[key]
            const isSet = Boolean(info?.is_set)
            const isEditing = edits[key] !== undefined
            const isRevealed = revealed[key] !== undefined
            return (
              <div className="grid gap-2 py-3" key={key}>
                <div className="flex flex-wrap items-center justify-between gap-2">
                  <div className="min-w-0">
                    <div className="flex flex-wrap items-center gap-2">
                      <span className="text-sm font-medium">{WEB_KEY_LABELS[key] ?? key}</span>
                      <span className="font-mono text-[0.7rem] text-muted-foreground">{key}</span>
                      <Pill tone={isSet ? 'primary' : 'muted'}>{isSet ? '已设置' : '未设置'}</Pill>
                    </div>
                    {info?.description && <p className="mt-1 text-xs text-muted-foreground">{info.description}</p>}
                  </div>
                  <div className="flex items-center gap-1.5">
                    {isSet && (
                      <Button onClick={() => void reveal(key)} size="icon-xs" title={isRevealed ? '隐藏' : '显示'} variant="ghost">
                        {isRevealed ? <EyeOff className="size-3.5" /> : <Eye className="size-3.5" />}
                      </Button>
                    )}
                    <Button
                      onClick={() => setEdits(current => ({ ...current, [key]: current[key] ?? '' }))}
                      size="xs"
                      variant="outline"
                    >
                      {isSet ? '替换' : '设置'}
                    </Button>
                    {isSet && (
                      <Button disabled={saving === key} onClick={() => void removeKey(key)} size="icon-xs" title="删除" variant="ghost">
                        <Trash2 className="size-3.5" />
                      </Button>
                    )}
                  </div>
                </div>
                {isRevealed && (
                  <div className="rounded-md bg-muted/30 px-3 py-2 font-mono text-xs break-all">{revealed[key] || '---'}</div>
                )}
                {isEditing && (
                  <div className="flex flex-wrap items-center gap-2">
                    <Input
                      autoFocus
                      className={cn('h-8 min-w-56 flex-1 font-mono', CONTROL_TEXT)}
                      onChange={e => setEdits(current => ({ ...current, [key]: e.target.value }))}
                      placeholder="粘贴 API 密钥"
                      type="password"
                      value={edits[key] ?? ''}
                    />
                    <Button disabled={!edits[key] || saving === key} onClick={() => void saveKey(key)} size="sm">
                      <Save className="size-3.5" />
                      保存
                    </Button>
                    <Button
                      onClick={() =>
                        setEdits(current => {
                          const next = { ...current }
                          delete next[key]
                          return next
                        })
                      }
                      size="sm"
                      variant="outline"
                    >
                      取消
                    </Button>
                  </div>
                )}
              </div>
            )
          })}
        </div>
      )}

      <div className="mt-8">
        <SectionHeading icon={Globe} title="私有 URL 策略" />
        <div className="flex items-center justify-between gap-3 rounded-xl border border-border/70 bg-muted/10 px-3 py-3">
          <div className="min-w-0">
            <div className="text-sm font-medium">允许访问私有 / 本地 URL</div>
            <p className="mt-1 text-xs leading-5 text-muted-foreground">
              开启后允许网页抓取访问 127.0.0.1、局域网与私有网段；此开关同时写入每轮系统提示的审批策略。
            </p>
          </div>
          <div className="flex shrink-0 items-center gap-2">
            <span className="text-xs text-muted-foreground">{allowPrivate ? '开' : '关'}</span>
            <Switch aria-label="允许访问私有 URL" checked={allowPrivate} onCheckedChange={value => void togglePrivate(value)} />
          </div>
        </div>
      </div>
    </SettingsContent>
  )
}

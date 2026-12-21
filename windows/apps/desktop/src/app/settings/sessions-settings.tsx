import { useEffect, useMemo, useState } from 'react'

import { Button } from '@/components/ui/button'
import { deleteSession, getSessionMessages, listSessions, type SessionInfo } from '@/hermes'
import { Brain, Download, History, Loader2, RefreshCw, Trash2 } from '@/lib/icons'
import { notify, notifyError } from '@/store/notifications'

import { ConfigSettings } from './config-settings'
import { ErrorState, errorText, ListRow, LoadingState, Pill, SectionHeading, SettingsContent } from './primitives'
import type { SearchProps } from './types'

const PAGE_LIMIT = 200

function formatTime(sec: number): string {
  if (!sec) return '—'
  return new Date(sec * 1000).toLocaleString('zh-CN', { hour12: false })
}

function sessionTitle(session: SessionInfo): string {
  return session.title?.trim() || session.preview?.trim() || '未命名会话'
}

export function SessionsSettings({ query, onConfigSaved }: SearchProps & { onConfigSaved?: () => void }) {
  const [sessions, setSessions] = useState<SessionInfo[] | null>(null)
  const [total, setTotal] = useState(0)
  const [loadError, setLoadError] = useState<string | null>(null)
  const [busyId, setBusyId] = useState<string | null>(null)
  const [reloadTick, setReloadTick] = useState(0)

  useEffect(() => {
    let cancelled = false

    listSessions(PAGE_LIMIT)
      .then(result => {
        if (cancelled) return
        setSessions(result.sessions)
        setTotal(typeof result.total === 'number' ? result.total : result.sessions.length)
        setLoadError(null)
      })
      .catch(err => {
        if (!cancelled) setLoadError(errorText(err))
      })

    return () => void (cancelled = true)
  }, [reloadTick])

  const visible = useMemo(() => {
    const q = query.trim().toLowerCase()
    return (sessions ?? []).filter(
      session =>
        !q ||
        sessionTitle(session).toLowerCase().includes(q) ||
        (session.model ?? '').toLowerCase().includes(q) ||
        session.id.toLowerCase().includes(q)
    )
  }, [sessions, query])

  async function remove(session: SessionInfo) {
    if (!window.confirm(`确定删除会话「${sessionTitle(session)}」？此操作不可恢复。`)) return
    setBusyId(session.id)

    try {
      const result = await deleteSession(session.id)

      if (!result.ok) {
        throw new Error('后端拒绝了这次删除')
      }

      setSessions(current => current?.filter(s => s.id !== session.id) ?? current)
      setTotal(current => Math.max(0, current - 1))
      notify({ kind: 'success', title: '会话已删除', message: sessionTitle(session) })
    } catch (err) {
      notifyError(err, '删除会话失败')
    } finally {
      setBusyId(null)
    }
  }

  async function exportOne(session: SessionInfo) {
    setBusyId(session.id)

    try {
      const { messages } = await getSessionMessages(session.id)
      const payload = {
        exported_at: new Date().toISOString(),
        session_id: session.id,
        title: session.title,
        session,
        message_count: messages.length,
        messages
      }
      const blob = new Blob([JSON.stringify(payload, null, 2)], { type: 'application/json' })
      const url = URL.createObjectURL(blob)
      const anchor = document.createElement('a')
      anchor.href = url
      anchor.download = `hermes-session-${session.id.slice(0, 24)}.json`
      anchor.click()
      URL.revokeObjectURL(url)
      notify({
        kind: 'success',
        title: '会话已导出',
        message: `${sessionTitle(session)}（${messages.length} 条消息）`
      })
    } catch (err) {
      notifyError(err, '导出会话失败')
    } finally {
      setBusyId(null)
    }
  }

  if (loadError && !sessions) {
    return (
      <SettingsContent>
        <ErrorState message={loadError} onRetry={() => setReloadTick(t => t + 1)} title="会话列表加载失败" />
      </SettingsContent>
    )
  }

  if (!sessions) {
    return <LoadingState label="正在加载会话…" />
  }

  return (
    <SettingsContent>
      <div className="flex flex-wrap items-center justify-between gap-3">
        <SectionHeading
          icon={History}
          meta={`共 ${total} 个${total > sessions.length ? `，显示最近 ${sessions.length} 个` : ''}`}
          title="会话"
        />
        <Button onClick={() => setReloadTick(t => t + 1)} size="sm" variant="ghost">
          <RefreshCw className="size-3.5" />
          刷新
        </Button>
      </div>
      {loadError && <p className="mt-1 text-xs text-destructive">刷新失败：{loadError}（下面是上一次数据）</p>}

      {visible.length === 0 ? (
        <div className="py-3 text-xs text-muted-foreground">{query.trim() ? '没有匹配的会话。' : '暂无会话。'}</div>
      ) : (
        <div className="divide-y divide-border/40">
          {visible.map(session => (
            <ListRow
              action={
                <div className="flex items-center justify-end gap-1.5">
                  {session.is_active && <Pill tone="primary">运行中</Pill>}
                  <Button
                    disabled={busyId !== null}
                    onClick={() => void exportOne(session)}
                    size="sm"
                    variant="outline"
                  >
                    {busyId === session.id ? (
                      <Loader2 className="size-3.5 animate-spin" />
                    ) : (
                      <Download className="size-3.5" />
                    )}
                    导出
                  </Button>
                  <Button
                    className="hover:text-destructive"
                    disabled={busyId !== null}
                    onClick={() => void remove(session)}
                    size="sm"
                    variant="ghost"
                  >
                    <Trash2 className="size-3.5" />
                    删除
                  </Button>
                </div>
              }
              description={`${session.message_count} 条消息 · 输入 ${session.input_tokens.toLocaleString('zh-CN')} / 输出 ${session.output_tokens.toLocaleString('zh-CN')} Token${session.model ? ` · ${session.model}` : ''} · 最后活跃 ${formatTime(session.last_active)}`}
              key={session.id}
              title={<span className="block max-w-xl truncate">{sessionTitle(session)}</span>}
            />
          ))}
        </div>
      )}

      <div className="mt-8">
        <ConfigSettings
          activeSectionId="memory"
          embedded
          heading={{ icon: Brain, title: '记忆与上下文' }}
          onConfigSaved={onConfigSaved}
          query={query}
        />
      </div>
    </SettingsContent>
  )
}

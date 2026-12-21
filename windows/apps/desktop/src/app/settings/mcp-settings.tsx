import { useStore } from '@nanostores/react'
import { useEffect, useMemo, useState } from 'react'

import { OverlayActionButton, OverlayCard } from '@/app/overlays/overlay-chrome'
import { Input } from '@/components/ui/input'
import { Textarea } from '@/components/ui/textarea'
import { getHermesConfigRecord, type HermesGateway, saveHermesConfig } from '@/hermes'
import { Package, Wrench } from '@/lib/icons'
import { notify, notifyError } from '@/store/notifications'
import { $activeSessionId } from '@/store/session'
import type { HermesConfigRecord } from '@/types/hermes'

import { includesQuery } from './helpers'
import { EmptyState, ErrorState, errorText, LoadingState, Pill, SectionHeading, SettingsContent } from './primitives'
import type { SearchProps } from './types'

interface McpSettingsProps extends SearchProps {
  gateway?: HermesGateway | null
  onConfigSaved?: () => void
  embedded?: boolean
}

type McpServers = Record<string, Record<string, unknown>>

const EMPTY_SERVER = {
  command: '',
  args: [],
  env: {}
}

function getServers(config: HermesConfigRecord | null): McpServers {
  const raw = config?.mcp_servers

  return raw && typeof raw === 'object' && !Array.isArray(raw) ? (raw as McpServers) : {}
}

const transportLabel = (server: Record<string, unknown>) =>
  typeof server.transport === 'string'
    ? server.transport
    : typeof server.url === 'string'
      ? 'http'
      : typeof server.command === 'string'
        ? 'stdio'
        : 'custom'

function serverMatches(name: string, server: Record<string, unknown>, query: string) {
  if (!query) {
    return true
  }

  return includesQuery(name, query) || includesQuery(JSON.stringify(server), query)
}

export function McpSettings({ gateway, onConfigSaved, query, embedded = false }: McpSettingsProps) {
  const activeSessionId = useStore($activeSessionId)
  const [config, setConfig] = useState<HermesConfigRecord | null>(null)
  const [selected, setSelected] = useState<string | null>(null)
  const [name, setName] = useState('')
  const [body, setBody] = useState('')
  const [saving, setSaving] = useState(false)
  const [reloading, setReloading] = useState(false)
  const [loadError, setLoadError] = useState<string | null>(null)
  const [reloadTick, setReloadTick] = useState(0)

  useEffect(() => {
    let cancelled = false

    getHermesConfigRecord()
      .then(next => {
        if (cancelled) {
          return
        }

        setConfig(next)
        const first = Object.keys(getServers(next)).sort()[0] ?? null
        setSelected(first)
      })
      .catch(err => {
        if (!cancelled) {
          setLoadError(errorText(err))
        }
      })

    return () => void (cancelled = true)
  }, [reloadTick])

  const servers = useMemo(() => getServers(config), [config])
  const names = useMemo(() => Object.keys(servers).sort(), [servers])

  const filtered = useMemo(
    () => names.filter(serverName => serverMatches(serverName, servers[serverName], query.trim().toLowerCase())),
    [names, query, servers]
  )

  useEffect(() => {
    const server = selected ? servers[selected] : null

    setName(selected ?? '')
    setBody(JSON.stringify(server ?? EMPTY_SERVER, null, 2))
  }, [selected, servers])

  if (loadError && !config) {
    const errorBody = (
      <ErrorState message={loadError} onRetry={() => setReloadTick(t => t + 1)} title="MCP 配置加载失败" />
    )

    return embedded ? errorBody : <SettingsContent>{errorBody}</SettingsContent>
  }

  if (!config) {
    return embedded ? (
      <div className="py-3 text-xs text-muted-foreground">正在加载 MCP 服务器…</div>
    ) : (
      <LoadingState label="正在加载 MCP 服务器…" />
    )
  }

  const saveServer = async () => {
    const nextName = name.trim()

    if (!nextName) {
      notify({ kind: 'error', title: '名称必填', message: '请给这个 MCP 服务器起一个配置名。' })

      return
    }

    let parsed: Record<string, unknown>

    try {
      const raw = JSON.parse(body)

      if (!raw || typeof raw !== 'object' || Array.isArray(raw)) {
        throw new Error('服务器配置必须是 JSON 对象')
      }

      parsed = raw as Record<string, unknown>
    } catch (err) {
      notifyError(err, 'MCP JSON 不合法')

      return
    }

    setSaving(true)

    try {
      const nextServers = { ...servers }

      if (selected && selected !== nextName) {
        delete nextServers[selected]
      }

      nextServers[nextName] = parsed

      await saveHermesConfig({ mcp_servers: nextServers })
      setConfig({ ...config, mcp_servers: nextServers })
      setSelected(nextName)
      onConfigSaved?.()
      notify({
        kind: 'success',
        title: 'MCP 服务器已保存',
        message: `${nextName} 已写入配置；当前网关模式下仅保存配置，不会真正启动 MCP。`
      })
    } catch (err) {
      notifyError(err, 'MCP 保存失败')
    } finally {
      setSaving(false)
    }
  }

  const removeServer = async (serverName: string) => {
    setSaving(true)

    try {
      const nextServers = { ...servers }
      delete nextServers[serverName]

      await saveHermesConfig({ mcp_servers: nextServers })
      setConfig({ ...config, mcp_servers: nextServers })
      setSelected(Object.keys(nextServers).sort()[0] ?? null)
      onConfigSaved?.()
    } catch (err) {
      notifyError(err, 'MCP 删除失败')
    } finally {
      setSaving(false)
    }
  }

  const reloadMcp = async () => {
    if (!gateway) {
      notify({ kind: 'warning', title: '网关不可用', message: '请先重新连接网关再重载 MCP。' })

      return
    }

    setReloading(true)

    try {
      await gateway.request('reload.mcp', {
        confirm: true,
        session_id: activeSessionId ?? undefined
      })
      notify({ kind: 'success', title: 'MCP 工具已重载', message: '新工具将在后续对话中生效。' })
    } catch (err) {
      notifyError(err, 'MCP 重载失败')
    } finally {
      setReloading(false)
    }
  }

  const content = (
    <>
      <div className="mb-4 flex items-center justify-between gap-3">
        <SectionHeading icon={Package} meta={`已配置 ${names.length} 个`} title="MCP 服务器" />
        <div className="flex items-center gap-2">
          <OverlayActionButton onClick={() => setSelected(null)}>新建服务器</OverlayActionButton>
          <OverlayActionButton disabled={reloading} onClick={() => void reloadMcp()}>
            {reloading ? '重载中…' : '重载 MCP'}
          </OverlayActionButton>
        </div>
      </div>

      <div className="grid min-h-0 gap-4 lg:grid-cols-[17rem_minmax(0,1fr)]">
        <OverlayCard className="min-h-64 overflow-hidden p-2">
          {filtered.length === 0 ? (
            <EmptyState
              description="添加 stdio 或 HTTP 服务器以暴露 MCP 工具。当前网关模式下配置会保存，但不会真正启动。"
              title="暂无 MCP 服务器"
            />
          ) : (
            <div className="grid gap-1">
              {filtered.map(serverName => {
                const server = servers[serverName]
                const active = selected === serverName

                return (
                  <button
                    className={`rounded-md px-2 py-2 text-left transition-colors hover:bg-(--chrome-action-hover) ${
                      active ? 'bg-accent/45 text-foreground' : 'text-muted-foreground'
                    }`}
                    key={serverName}
                    onClick={() => setSelected(serverName)}
                    type="button"
                  >
                    <div className="truncate text-sm font-medium">{serverName}</div>
                    <div className="mt-1 flex items-center gap-1.5">
                      <Pill>{transportLabel(server)}</Pill>
                      {server.disabled === true && <Pill>已停用</Pill>}
                    </div>
                  </button>
                )
              })}
            </div>
          )}
        </OverlayCard>

        <OverlayCard className="grid gap-3 p-4">
          <div className="flex items-center gap-2 text-sm font-medium">
            <Wrench className="size-4 text-muted-foreground" />
            {selected ? '编辑服务器' : '新建服务器'}
          </div>
          <label className="grid gap-1.5">
            <span className="text-xs text-muted-foreground">名称</span>
            <Input onChange={event => setName(event.currentTarget.value)} placeholder="filesystem" value={name} />
          </label>
          <label className="grid gap-1.5">
            <span className="text-xs text-muted-foreground">服务器 JSON</span>
            <Textarea
              className="min-h-80 font-mono text-xs"
              onChange={event => setBody(event.currentTarget.value)}
              spellCheck={false}
              value={body}
            />
          </label>
          <div className="flex items-center justify-between">
            {selected ? (
              <OverlayActionButton disabled={saving} onClick={() => void removeServer(selected)} tone="danger">
                删除
              </OverlayActionButton>
            ) : (
              <span />
            )}
            <OverlayActionButton disabled={saving} onClick={() => void saveServer()}>
              {saving ? '保存中…' : '保存服务器'}
            </OverlayActionButton>
          </div>
        </OverlayCard>
      </div>
    </>
  )

  return embedded ? <div>{content}</div> : <SettingsContent>{content}</SettingsContent>
}

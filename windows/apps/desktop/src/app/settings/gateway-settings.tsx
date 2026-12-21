import { useEffect, useMemo, useState } from 'react'

import { Button } from '@/components/ui/button'
import { Input } from '@/components/ui/input'
import { AlertCircle, Check, FileText, Globe, Loader2, Monitor } from '@/lib/icons'
import { cn } from '@/lib/utils'
import { notify, notifyError } from '@/store/notifications'

import { CONTROL_TEXT } from './constants'
import { EmptyState, ListRow, LoadingState, Pill, SettingsContent } from './primitives'

type Mode = 'local' | 'remote'

interface GatewaySettingsState {
  envOverride: boolean
  mode: Mode
  remoteTokenPreview: string | null
  remoteTokenSet: boolean
  remoteUrl: string
}

const EMPTY_STATE: GatewaySettingsState = {
  envOverride: false,
  mode: 'local',
  remoteTokenPreview: null,
  remoteTokenSet: false,
  remoteUrl: ''
}

function ModeCard({
  active,
  description,
  disabled,
  icon: Icon,
  onSelect,
  title
}: {
  active: boolean
  description: string
  disabled?: boolean
  icon: typeof Monitor
  onSelect: () => void
  title: string
}) {
  return (
    <button
      className={cn(
        'rounded-xl border p-3 text-left transition',
        active
          ? 'border-(--ui-stroke-secondary) bg-(--ui-bg-tertiary)'
          : 'border-(--ui-stroke-tertiary) bg-(--ui-bg-quinary) hover:bg-(--chrome-action-hover)',
        disabled && 'cursor-not-allowed opacity-50'
      )}
      disabled={disabled}
      onClick={onSelect}
      type="button"
    >
      <div className="flex items-center gap-2 text-[length:var(--conversation-text-font-size)] font-medium">
        <Icon className="size-4 text-muted-foreground" />
        <span>{title}</span>
        {active ? <Check className="ml-auto size-4 text-primary" /> : null}
      </div>
      <p className="mt-1.5 text-[length:var(--conversation-caption-font-size)] leading-(--conversation-caption-line-height) text-(--ui-text-tertiary)">
        {description}
      </p>
    </button>
  )
}

export function GatewaySettings({ embedded = false }: { embedded?: boolean } = {}) {
  const [loading, setLoading] = useState(true)
  const [saving, setSaving] = useState(false)
  const [testing, setTesting] = useState(false)
  const [state, setState] = useState<GatewaySettingsState>(EMPTY_STATE)
  const [remoteToken, setRemoteToken] = useState('')
  const [clearToken, setClearToken] = useState(false)
  const [lastTest, setLastTest] = useState<null | string>(null)

  useEffect(() => {
    let cancelled = false
    const desktop = window.hermesDesktop

    if (!desktop?.getConnectionConfig) {
      setLoading(false)

      return () => void (cancelled = true)
    }

    desktop
      .getConnectionConfig()
      .then(config => {
        if (cancelled) {
          return
        }

        setState(config)
      })
      .catch(err => notifyError(err, '网关设置加载失败'))
      .finally(() => {
        if (!cancelled) {
          setLoading(false)
        }
      })

    return () => void (cancelled = true)
  }, [])

  const canUseRemote = useMemo(
    () => Boolean(state.remoteUrl.trim()),
    [remoteToken, state.remoteTokenSet, state.remoteUrl]
  )

  const payload = () => ({
    // mode 真生效：选本地就不走网关（地址/令牌保留，切回再用）。
    clearRemoteToken: clearToken && !remoteToken.trim() ? true : undefined,
    mode: state.mode,
    remoteToken: remoteToken.trim() || undefined,
    remoteUrl: state.remoteUrl.trim()
  })

  const save = async (apply: boolean) => {
    if (state.mode === 'remote' && !canUseRemote) {
      notify({
        kind: 'warning',
        title: '网关地址未填',
        message: '请先填写 Reformed 网关地址（令牌可空）。'
      })

      return
    }

    setSaving(true)

    try {
      const next = apply
        ? await window.hermesDesktop.applyConnectionConfig(payload())
        : await window.hermesDesktop.saveConnectionConfig(payload())

      setState(next)
      setRemoteToken('')
      setClearToken(false)
      notify({
        kind: 'success',
        title: apply ? '正在按新设置重连' : '网关设置已保存并生效',
        message: apply
          ? '桌面端将使用保存的网关地址重新连接。'
          : '保存即生效：下一次发送消息/请求起按新网关走，无需重启；界面连接状态点「保存并重连」刷新。'
      })
    } catch (err) {
      notifyError(err, apply ? '应用网关设置失败' : '保存网关设置失败')
    } finally {
      setSaving(false)
    }
  }

  const testRemote = async () => {
    if (!canUseRemote) {
      notify({
        kind: 'warning',
        title: '网关地址未填',
        message: '请先填写 Reformed 网关地址再测试。'
      })

      return
    }

    setTesting(true)
    setLastTest(null)

    try {
      const result = await window.hermesDesktop.testConnectionConfig({
        mode: 'remote',
        remoteToken: remoteToken.trim() || undefined,
        remoteUrl: state.remoteUrl.trim()
      })

      const message = `已连通 ${result.baseUrl}${result.version ? ` · ${result.version}` : ''}`
      setLastTest(message)
      notify({ kind: 'success', title: '网关可达', message })
    } catch (err) {
      notifyError(err, '网关测试失败')
    } finally {
      setTesting(false)
    }
  }

  if (loading) {
    return embedded ? (
      <div className="py-3 text-xs text-muted-foreground">正在加载网关设置…</div>
    ) : (
      <LoadingState label="正在加载网关设置…" />
    )
  }

  if (!window.hermesDesktop?.getConnectionConfig) {
    return <EmptyState description="桌面桥接未暴露网关设置。" title="网关设置不可用" />
  }

  const body = (
    <>
      <div className="mb-5">
        <div className="flex items-center gap-2 text-[length:var(--conversation-text-font-size)] font-medium">
          <Globe className="size-4 text-muted-foreground" />
          网关连接
          {state.envOverride ? <Pill tone="primary">环境变量覆盖中</Pill> : null}
        </div>
        <p className="mt-2 max-w-2xl text-[length:var(--conversation-caption-font-size)] leading-(--conversation-caption-line-height) text-(--ui-text-tertiary)">
          界面与会话保存在本机，聊天转发到 Rust Reformed 网关的 OpenAI 兼容接口（/v1/models、
          /v1/chat/completions）。填写网关地址（例如 http://127.0.0.1:9120 或 https://example.com），令牌可空。
        </p>
      </div>

      {state.envOverride ? (
        <div className="mb-5 flex items-start gap-2 rounded-xl border border-destructive/30 bg-destructive/10 px-3 py-2.5 text-[length:var(--conversation-caption-font-size)] text-destructive">
          <AlertCircle className="mt-0.5 size-4 shrink-0" />
          <div>
            <div className="font-medium">环境变量正在控制本次会话。</div>
            <div className="mt-1 leading-5">
              取消 <code>HERMES_REFORMED_GATEWAY_URL</code> / <code>HERMES_DESKTOP_REMOTE_URL</code>{' '}
              环境变量后，才能使用下面保存的设置。
            </div>
          </div>
        </div>
      ) : null}

      <div className="grid gap-3 sm:grid-cols-2">
        <ModeCard
          active={state.mode === 'local'}
          description="不连接网关，只打开本机界面（会话/设置照常，聊天不可用）。已填地址与令牌保留。"
          disabled={state.envOverride}
          icon={Monitor}
          onSelect={() => setState(current => ({ ...current, mode: 'local' }))}
          title="本地模式（不走网关）"
        />
        <ModeCard
          active={state.mode === 'remote'}
          description="聊天转发到 Reformed 网关（本机、局域网或公网均可）。"
          disabled={state.envOverride}
          icon={Globe}
          onSelect={() => setState(current => ({ ...current, mode: 'remote' }))}
          title="Reformed 网关"
        />
      </div>

      <div className="mt-5 divide-y divide-border/40">
        <ListRow
          action={
            <Input
              className={cn('h-8', CONTROL_TEXT)}
              disabled={state.envOverride}
              onChange={event => setState(current => ({ ...current, remoteUrl: event.target.value }))}
              placeholder="http://127.0.0.1:9120"
              value={state.remoteUrl}
            />
          }
          description="网关基址，可带路径前缀或直接写到 /v1。"
          title="网关地址"
        />
        <ListRow
          action={
            <Input
              autoComplete="off"
              className={cn('h-8 font-mono', CONTROL_TEXT)}
              disabled={state.envOverride}
              onChange={event => {
                setRemoteToken(event.target.value)
                if (event.target.value.trim()) setClearToken(false)
              }}
              placeholder={
                clearToken
                  ? '保存后清除已保存令牌'
                  : state.remoteTokenSet
                    ? `已保存令牌 ${state.remoteTokenPreview ?? ''}`
                    : '粘贴令牌（可空）'
              }
              type="password"
              value={remoteToken}
            />
          }
          description="以 Bearer 方式发给网关；留空表示沿用已保存令牌，无鉴权网关可不填。"
          title="网关令牌"
        />
        {state.remoteTokenSet ? (
          <ListRow
            action={
              <Button
                disabled={state.envOverride || saving}
                onClick={() => {
                  setClearToken(current => !current)
                  setRemoteToken('')
                }}
                variant="outline"
              >
                {clearToken ? '撤销清除' : '清除已保存令牌'}
              </Button>
            }
            description={clearToken ? '点下方保存后，已保存令牌将被删除并立即生效。' : '删除本机保存的网关令牌（保存后立即生效）。'}
            title="清除令牌"
          />
        ) : null}
      </div>

      {lastTest ? <div className="mt-4 text-xs text-primary">{lastTest}</div> : null}

      <div className="mt-6 flex flex-wrap justify-end gap-3">
        <Button
          disabled={state.envOverride || testing || !canUseRemote}
          onClick={() => void testRemote()}
          variant="outline"
        >
          {testing ? <Loader2 className="size-4 animate-spin" /> : null}
          测试连接
        </Button>
        <Button disabled={state.envOverride || saving} onClick={() => void save(false)} variant="outline">
          保存（立即生效）
        </Button>
        <Button disabled={state.envOverride || saving} onClick={() => void save(true)}>
          {saving ? <Loader2 className="size-4 animate-spin" /> : null}
          保存并重连
        </Button>
      </div>

      <div className="mt-6 divide-y divide-border/40">
        <ListRow
          action={
            <Button onClick={() => void window.hermesDesktop?.revealLogs()} variant="outline">
              <FileText className="size-4" />
              打开日志
            </Button>
          }
          description="在文件管理器中定位 desktop.log，排查连接问题时有用。"
          title="诊断"
        />
      </div>
    </>
  )

  return embedded ? <div>{body}</div> : <SettingsContent>{body}</SettingsContent>
}

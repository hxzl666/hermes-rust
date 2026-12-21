import type * as React from 'react'
import { useCallback, useEffect, useMemo, useState } from 'react'

import { PageLoader } from '@/components/page-loader'
import { StatusDot, type StatusTone } from '@/components/status-dot'
import { Button } from '@/components/ui/button'
import { DisclosureCaret } from '@/components/ui/disclosure-caret'
import { Input } from '@/components/ui/input'
import { Switch } from '@/components/ui/switch'
import {
  getMessagingPlatforms,
  type MessagingEnvVarInfo,
  type MessagingPlatformInfo,
  updateMessagingPlatform
} from '@/hermes'
import { AlertTriangle, ExternalLink, Save, Trash2 } from '@/lib/icons'
import { cn } from '@/lib/utils'
import { notify, notifyError } from '@/store/notifications'

import { useRouteEnumParam } from '../hooks/use-route-enum-param'
import { PageSearchShell } from '../page-search-shell'
import type { SetStatusbarItemGroup } from '../shell/statusbar-controls'

interface MessagingViewProps extends React.ComponentProps<'section'> {
  setStatusbarItemGroup?: SetStatusbarItemGroup
}

type EditMap = Record<string, Record<string, string>>

const STATE_LABELS: Record<string, string> = {
  connected: '已连接',
  connecting: '连接中',
  disabled: '已禁用',
  fatal: '错误',
  gateway_stopped: '消息网关已停止',
  not_configured: '需要设置',
  pending_restart: '需要重启',
  retrying: '正在重试',
  startup_failed: '启动失败'
}

const PLATFORM_TINTS: Record<string, string> = {
  telegram: 'bg-sky-500/15 text-sky-600 dark:text-sky-300',
  discord: 'bg-indigo-500/15 text-indigo-600 dark:text-indigo-300',
  slack: 'bg-violet-500/15 text-violet-600 dark:text-violet-300',
  mattermost: 'bg-blue-500/15 text-blue-600 dark:text-blue-300',
  matrix: 'bg-emerald-500/15 text-emerald-600 dark:text-emerald-300',
  signal: 'bg-cyan-500/15 text-cyan-600 dark:text-cyan-300',
  whatsapp: 'bg-green-500/15 text-green-600 dark:text-green-300',
  bluebubbles: 'bg-blue-500/15 text-blue-600 dark:text-blue-300',
  homeassistant: 'bg-teal-500/15 text-teal-600 dark:text-teal-300',
  email: 'bg-amber-500/15 text-amber-600 dark:text-amber-300',
  sms: 'bg-rose-500/15 text-rose-600 dark:text-rose-300',
  dingtalk: 'bg-blue-500/15 text-blue-600 dark:text-blue-300',
  feishu: 'bg-cyan-500/15 text-cyan-600 dark:text-cyan-300',
  wecom: 'bg-emerald-500/15 text-emerald-600 dark:text-emerald-300',
  wecom_callback: 'bg-emerald-500/15 text-emerald-600 dark:text-emerald-300',
  weixin: 'bg-green-500/15 text-green-600 dark:text-green-300',
  qqbot: 'bg-amber-500/15 text-amber-600 dark:text-amber-300',
  yuanbao: 'bg-orange-500/15 text-orange-600 dark:text-orange-300',
  api_server: 'bg-slate-500/15 text-slate-600 dark:text-slate-300',
  webhook: 'bg-zinc-500/15 text-zinc-600 dark:text-zinc-300'
}

const PILL_TONE: Record<StatusTone, string> = {
  good: 'bg-primary/10 text-primary',
  muted: 'bg-muted text-muted-foreground',
  warn: 'bg-amber-500/10 text-amber-600 dark:text-amber-300',
  bad: 'bg-destructive/10 text-destructive'
}

const HINT_BY_STATE: Record<string, string> = {
  pending_restart: '请从状态栏重启网关以应用此更改。',
  gateway_stopped: '请从状态栏启动网关以连接。'
}

const stateLabel = (state?: null | string) => (state ? STATE_LABELS[state] || state.replace(/_/g, ' ') : '未知')

function stateTone({ enabled, state }: MessagingPlatformInfo): StatusTone {
  if (!enabled) {
    return 'muted'
  }

  if (state === 'connected') {
    return 'good'
  }

  if (state === 'fatal' || state === 'startup_failed') {
    return 'bad'
  }

  return 'warn'
}

const trimEdits = (edits: Record<string, string>): Record<string, string> =>
  Object.fromEntries(
    Object.entries(edits)
      .map(([k, v]) => [k, v.trim()])
      .filter(([, v]) => v)
  )

const FIELD_COPY: Record<string, { advanced?: boolean; help?: string; label: string; placeholder?: string }> = {
  TELEGRAM_BOT_TOKEN: {
    label: '机器人 Token',
    help: '用 @BotFather 创建机器人，然后粘贴它给你的 Token。',
    placeholder: '123456:ABC...'
  },
  TELEGRAM_ALLOWED_USERS: {
    label: '允许的 Telegram 用户 ID',
    help: '推荐填写。填写从 @userinfobot 获取的数字 ID，以逗号分隔。不填的话任何人都能私聊你的机器人。'
  },
  TELEGRAM_PROXY: {
    label: '代理 URL',
    help: '仅在 Telegram 被屏蔽的网络中需要。',
    advanced: true
  },
  DISCORD_BOT_TOKEN: {
    label: '机器人 Token',
    help: '在 Discord 开发者门户创建应用、添加机器人，然后粘贴其 Token。'
  },
  DISCORD_ALLOWED_USERS: {
    label: '允许的 Discord 用户 ID',
    help: '推荐填写。Discord 用户 ID 以逗号分隔。'
  },
  DISCORD_REPLY_TO_MODE: {
    label: '回复方式',
    help: 'first、all 或 off。',
    advanced: true
  },
  SLACK_BOT_TOKEN: {
    label: 'Slack 机器人 Token',
    help: '以 xoxb- 开头。安装 Slack 应用后可在 OAuth & Permissions 中找到。',
    placeholder: 'xoxb-...'
  },
  SLACK_APP_TOKEN: {
    label: 'Slack 应用 Token',
    help: '以 xapp- 开头，Socket Mode 必需。',
    placeholder: 'xapp-...'
  },
  SLACK_ALLOWED_USERS: {
    label: '允许的 Slack 用户 ID',
    help: '推荐填写。Slack 用户 ID 以逗号分隔。'
  },
  MATTERMOST_URL: {
    label: '服务器 URL',
    placeholder: 'https://mattermost.example.com'
  },
  MATTERMOST_TOKEN: {
    label: '机器人 Token'
  },
  MATTERMOST_ALLOWED_USERS: {
    label: '允许的用户 ID',
    help: '推荐填写。Mattermost 用户 ID 以逗号分隔。'
  },
  MATRIX_HOMESERVER: {
    label: 'Homeserver URL',
    placeholder: 'https://matrix.org'
  },
  MATRIX_ACCESS_TOKEN: {
    label: '访问 Token'
  },
  MATRIX_USER_ID: {
    label: '机器人用户 ID',
    placeholder: '@hermes:example.org'
  },
  MATRIX_ALLOWED_USERS: {
    label: '允许的 Matrix 用户 ID',
    help: '推荐填写。用户 ID 以逗号分隔，格式为 @user:server。'
  },
  SIGNAL_HTTP_URL: {
    label: 'Signal 桥接 URL',
    placeholder: 'http://127.0.0.1:8080',
    help: '正在运行的 signal-cli REST 桥接的 URL。'
  },
  SIGNAL_ACCOUNT: {
    label: '电话号码',
    help: '在 signal-cli 桥接中注册的号码。'
  },
  SIGNAL_ALLOWED_USERS: {
    label: '允许的 Signal 用户',
    help: '推荐填写。Signal 标识以逗号分隔。'
  },
  WHATSAPP_ENABLED: {
    label: '启用 WhatsApp 桥接',
    help: '由下方开关自动设置。除非明确需要，否则不要改动。',
    advanced: true
  },
  WHATSAPP_MODE: {
    label: '桥接模式',
    advanced: true
  },
  WHATSAPP_ALLOWED_USERS: {
    label: '允许的 WhatsApp 用户',
    help: '推荐填写。电话号码或 WhatsApp ID 以逗号分隔。'
  }
}

function fieldCopy(field: MessagingEnvVarInfo) {
  const copy = FIELD_COPY[field.key] || {}

  return {
    label: copy.label || field.prompt || field.key,
    help: copy.help || field.description,
    placeholder: copy.placeholder || field.prompt,
    advanced: Boolean(copy.advanced || field.advanced)
  }
}

export function MessagingView({ setStatusbarItemGroup: _setStatusbarItemGroup, ...props }: MessagingViewProps) {
  const [platforms, setPlatforms] = useState<MessagingPlatformInfo[] | null>(null)
  const [edits, setEdits] = useState<EditMap>({})
  const [query, setQuery] = useState('')
  const [refreshing, setRefreshing] = useState(false)
  const [saving, setSaving] = useState<string | null>(null)
  const platformIds = useMemo(() => platforms?.map(p => p.id) ?? [], [platforms])
  const [selectedId, setSelectedId] = useRouteEnumParam('platform', platformIds, platformIds[0] ?? '')

  const refreshPlatforms = useCallback(async (silent = false) => {
    if (!silent) {
      setRefreshing(true)
    }

    try {
      const result = await getMessagingPlatforms()
      setPlatforms(result.platforms)
    } catch (err) {
      if (!silent) {
        notifyError(err, '消息平台加载失败')
      }
    } finally {
      if (!silent) {
        setRefreshing(false)
      }
    }
  }, [])

  useEffect(() => {
    void refreshPlatforms()
  }, [refreshPlatforms])

  // Auto-poll while the user is on the messaging page so connection status
  // updates without a manual "check" click. Pause when the tab is hidden.
  useEffect(() => {
    let cancelled = false

    function tick() {
      if (cancelled || document.hidden) {
        return
      }

      void refreshPlatforms(true)
    }

    const id = window.setInterval(tick, 6000)

    return () => {
      cancelled = true
      window.clearInterval(id)
    }
  }, [refreshPlatforms])

  const selected = useMemo(() => {
    if (!platforms) {
      return null
    }

    return platforms.find(platform => platform.id === selectedId) || platforms[0] || null
  }, [platforms, selectedId])

  const visiblePlatforms = useMemo(() => {
    if (!platforms) {
      return []
    }

    const q = query.trim().toLowerCase()

    if (!q) {
      return platforms
    }

    return platforms.filter(platform =>
      [platform.id, platform.name, platform.description, platform.state]
        .filter(Boolean)
        .some(value => String(value).toLowerCase().includes(q))
    )
  }, [platforms, query])

  async function handleToggle(platform: MessagingPlatformInfo, enabled: boolean) {
    setSaving(`enabled:${platform.id}`)

    try {
      await updateMessagingPlatform(platform.id, { enabled })
      setPlatforms(
        current =>
          current?.map(row =>
            row.id === platform.id
              ? {
                  ...row,
                  enabled,
                  state: enabled ? (row.configured ? 'pending_restart' : 'not_configured') : 'disabled'
                }
              : row
          ) ?? current
      )
      notify({
        kind: 'success',
        title: enabled ? `${platform.name} 已启用` : `${platform.name} 已禁用`,
        message: '重启网关后此更改才会生效。'
      })
    } catch (err) {
      notifyError(err, `更新 ${platform.name} 失败`)
    } finally {
      setSaving(null)
    }
  }

  async function handleSave(platform: MessagingPlatformInfo) {
    const env = trimEdits(edits[platform.id] || {})

    if (Object.keys(env).length === 0) {
      return
    }

    setSaving(`env:${platform.id}`)

    try {
      await updateMessagingPlatform(platform.id, { env })
      setEdits(current => ({ ...current, [platform.id]: {} }))
      await refreshPlatforms()
      notify({
        kind: 'success',
        title: `${platform.name} 设置已保存`,
        message: '重启网关以使用新凭证重新连接。'
      })
    } catch (err) {
      notifyError(err, `保存 ${platform.name} 失败`)
    } finally {
      setSaving(null)
    }
  }

  async function handleClear(platform: MessagingPlatformInfo, key: string) {
    setSaving(`clear:${key}`)

    try {
      await updateMessagingPlatform(platform.id, { clear_env: [key] })
      setEdits(current => ({
        ...current,
        [platform.id]: {
          ...(current[platform.id] || {}),
          [key]: ''
        }
      }))
      await refreshPlatforms()
      notify({ kind: 'success', title: `${key} 已清除`, message: `${platform.name} 设置已更新。` })
    } catch (err) {
      notifyError(err, `清除 ${key} 失败`)
    } finally {
      setSaving(null)
    }
  }

  return (
    <PageSearchShell
      {...props}
      onSearchChange={setQuery}
      searchPlaceholder="搜索消息平台…"
      searchTrailingAction={null}
      searchValue={query}
    >
      {!platforms ? (
        <PageLoader label="正在加载消息平台…" />
      ) : (
        <div className="grid h-full min-h-0 grid-cols-1 lg:grid-cols-[14rem_minmax(0,1fr)]">
          <aside className="min-h-0 overflow-y-auto border-b border-(--ui-stroke-tertiary) p-2 lg:border-b-0 lg:border-r">
            <ul className="space-y-1">
              {visiblePlatforms.map(platform => (
                <li key={platform.id}>
                  <PlatformRow
                    active={selected?.id === platform.id}
                    onSelect={() => setSelectedId(platform.id)}
                    platform={platform}
                  />
                </li>
              ))}
            </ul>
          </aside>

          <main className="min-h-0 overflow-hidden">
            {selected && (
              <PlatformDetail
                edits={edits[selected.id] || {}}
                onClear={key => void handleClear(selected, key)}
                onEdit={(key, value) =>
                  setEdits(current => ({
                    ...current,
                    [selected.id]: {
                      ...(current[selected.id] || {}),
                      [key]: value
                    }
                  }))
                }
                onSave={() => void handleSave(selected)}
                onToggle={enabled => void handleToggle(selected, enabled)}
                platform={selected}
                saving={saving}
              />
            )}
          </main>
        </div>
      )}
    </PageSearchShell>
  )
}

function PlatformRow({
  active,
  onSelect,
  platform
}: {
  active: boolean
  onSelect: () => void
  platform: MessagingPlatformInfo
}) {
  return (
    <button
      className={cn(
        'flex w-full items-center gap-2 rounded-md px-2 py-1.5 text-left transition-colors',
        active
          ? 'bg-(--ui-bg-tertiary) text-foreground'
          : 'text-(--ui-text-secondary) hover:bg-(--chrome-action-hover) hover:text-foreground'
      )}
      onClick={onSelect}
      type="button"
    >
      <PlatformAvatar platformId={platform.id} platformName={platform.name} />
      <span className="flex min-w-0 flex-1 items-center justify-between gap-2">
        <span className="truncate text-[length:var(--conversation-text-font-size)] font-normal">{platform.name}</span>
        <StatusDot tone={stateTone(platform)} />
      </span>
    </button>
  )
}

function PlatformAvatar({ platformId, platformName }: { platformId: string; platformName: string }) {
  return (
    <span
      className={cn(
        'inline-flex size-6 shrink-0 items-center justify-center rounded-md text-[length:var(--conversation-caption-font-size)] font-medium',
        PLATFORM_TINTS[platformId] || 'bg-(--ui-bg-tertiary) text-(--ui-text-tertiary)'
      )}
    >
      {platformName.charAt(0).toUpperCase()}
    </span>
  )
}

function PlatformDetail({
  edits,
  onClear,
  onEdit,
  onSave,
  onToggle,
  platform,
  saving
}: {
  edits: Record<string, string>
  onClear: (key: string) => void
  onEdit: (key: string, value: string) => void
  onSave: () => void
  onToggle: (enabled: boolean) => void
  platform: MessagingPlatformInfo
  saving: string | null
}) {
  const [showAdvanced, setShowAdvanced] = useState(false)

  const hasEdits = Object.keys(trimEdits(edits)).length > 0
  const requiredFields = platform.env_vars.filter(field => field.required)
  const optionalFields = platform.env_vars.filter(field => !field.required && !fieldCopy(field).advanced)
  const advancedFields = platform.env_vars.filter(field => !field.required && fieldCopy(field).advanced)
  const hiddenCount = advancedFields.length
  const isSavingEnv = saving === `env:${platform.id}`

  return (
    <div className="flex h-full min-h-0 flex-col">
      <div className="min-h-0 flex-1 overflow-y-auto">
        <div className="mx-auto max-w-2xl space-y-5 px-5 py-4">
          <header className="flex items-start gap-3">
            <PlatformAvatar platformId={platform.id} platformName={platform.name} />
            <div className="min-w-0 flex-1">
              <h3 className="text-[0.9375rem] font-semibold tracking-tight">{platform.name}</h3>
              <p className="mt-1 text-[length:var(--conversation-caption-font-size)] leading-(--conversation-caption-line-height) text-(--ui-text-tertiary)">
                {platform.description}
              </p>
              <div className="mt-3 flex flex-wrap items-center gap-2">
                <StatePill tone={stateTone(platform)}>{stateLabel(platform.state)}</StatePill>
                <SetupPill active={platform.configured}>
                  {platform.configured ? '凭证已设置' : '需要设置'}
                </SetupPill>
                {!platform.gateway_running && <SetupPill active={false}>消息网关已停止</SetupPill>}
              </div>
              <PlatformHint platform={platform} />
            </div>
          </header>

          {platform.error_message && (
            <div className="flex items-start gap-2 rounded-xl border border-destructive/30 bg-destructive/10 px-3 py-2 text-[length:var(--conversation-caption-font-size)] leading-(--conversation-caption-line-height) text-destructive">
              <AlertTriangle className="mt-0.5 size-3.5 shrink-0" />
              <span>{platform.error_message}</span>
            </div>
          )}

          <section>
            <SectionTitle>获取你的凭证</SectionTitle>
            <p className="mt-1 text-[length:var(--conversation-caption-font-size)] leading-(--conversation-caption-line-height) text-(--ui-text-tertiary)">
              {introCopy(platform)}
            </p>
            <div className="mt-3">
              <Button asChild size="sm" variant="outline">
                <a href={platform.docs_url} rel="noreferrer" target="_blank">
                  打开设置指南
                  <ExternalLink className="size-3.5" />
                </a>
              </Button>
            </div>
          </section>

          <section>
            <SectionTitle>必填</SectionTitle>
            <div className="mt-3 space-y-4">
              {requiredFields.length > 0 ? (
                requiredFields.map(field => (
                  <MessagingField
                    edits={edits}
                    field={field}
                    key={field.key}
                    onClear={onClear}
                    onEdit={onEdit}
                    saving={saving}
                  />
                ))
              ) : (
                <p className="text-[length:var(--conversation-caption-font-size)] leading-(--conversation-caption-line-height) text-(--ui-text-tertiary)">
                  此平台无需在此填写 Token。请按上方设置指南操作，然后在下方启用。
                </p>
              )}
            </div>
          </section>

          {optionalFields.length > 0 && (
            <section>
              <SectionTitle>推荐</SectionTitle>
              <div className="mt-3 space-y-4">
                {optionalFields.map(field => (
                  <MessagingField
                    edits={edits}
                    field={field}
                    key={field.key}
                    onClear={onClear}
                    onEdit={onEdit}
                    saving={saving}
                  />
                ))}
              </div>
            </section>
          )}

          {hiddenCount > 0 && (
            <section>
              <button
                className="flex w-full items-center justify-between gap-2 rounded-lg px-1 py-1 text-left text-xs font-semibold uppercase tracking-[0.14em] text-muted-foreground hover:text-foreground"
                onClick={() => setShowAdvanced(value => !value)}
                type="button"
              >
                <span>Advanced ({hiddenCount})</span>
                <DisclosureCaret open={showAdvanced} size="0.875rem" />
              </button>
              {showAdvanced && (
                <div className="mt-3 space-y-4">
                  {advancedFields.map(field => (
                    <MessagingField
                      edits={edits}
                      field={field}
                      key={field.key}
                      onClear={onClear}
                      onEdit={onEdit}
                      saving={saving}
                    />
                  ))}
                </div>
              )}
            </section>
          )}
        </div>
      </div>

      <footer className="border-t border-(--ui-stroke-tertiary) bg-(--ui-chat-surface-background) px-5 py-2.5">
        <div className="mx-auto flex max-w-2xl flex-wrap items-center gap-2">
          <label className="flex shrink-0 items-center gap-2 rounded-md border border-(--ui-stroke-tertiary) bg-(--ui-bg-quinary) px-2.5 py-1.5 text-[length:var(--conversation-text-font-size)]">
            <Switch
              aria-label={platform.enabled ? `禁用 ${platform.name}` : `启用 ${platform.name}`}
              checked={platform.enabled}
              disabled={saving === `enabled:${platform.id}`}
              onCheckedChange={onToggle}
            />
            <span className="text-xs font-medium text-muted-foreground">
              {platform.enabled ? '已启用' : '已禁用'}
            </span>
          </label>

          <div className="ml-auto flex items-center gap-2">
            {hasEdits && <span className="text-xs text-muted-foreground">有未保存的更改</span>}
            <Button disabled={!hasEdits || isSavingEnv} onClick={onSave} size="sm">
              <Save />
              {isSavingEnv ? '保存中…' : '保存更改'}
            </Button>
          </div>
        </div>
      </footer>
    </div>
  )
}

const PLATFORM_INTRO: Record<string, string> = {
  telegram:
    '在 Telegram 中与 @BotFather 对话，运行 /newbot 并复制它给你的 Token，然后从 @userinfobot 获取你的数字用户 ID。',
  discord:
    '打开 Discord 开发者门户，创建应用、添加 Bot 并复制其 Token，然后以合适的权限范围将机器人邀请到你的服务器。',
  slack:
    '创建 Slack 应用、启用 Socket Mode 并安装到工作区，然后复制 Bot token（xoxb-）和 App-level token（xapp-）。',
  mattermost:
    '在 Mattermost 服务器上创建机器人账号或个人访问 Token，然后在此粘贴服务器 URL 和 Token。',
  matrix: '用机器人账号登录 homeserver，然后复制访问 Token、用户 ID 和 homeserver URL。',
  signal:
    '在可访问的位置运行 signal-cli REST 桥接，然后让 Hermes 指向该 URL 和已注册的电话号码。',
  whatsapp:
    '启动 Hermes 自带的 WhatsApp 桥接，首次运行时扫码，然后启用该平台。',
  bluebubbles:
    '在装有 iMessage 的 Mac 上运行 BlueBubbles Server 并开放其 API，然后让 Hermes 指向该 URL 并填写服务器密码。',
  homeassistant:
    '在 Home Assistant 中打开你的资料并创建长期访问 Token，连同 HA URL 一起粘贴到这里。',
  email:
    '请使用专用邮箱。Gmail/Workspace 请创建应用专用密码，并使用 imap.gmail.com / smtp.gmail.com。',
  sms: '从 Twilio 控制台获取 Account SID 和 Auth Token，以及一个可发送短信的电话号码。',
  dingtalk: '在开发者控制台创建钉钉应用，然后将 Client ID（App key）和 Client Secret 复制到这里。',
  feishu:
    '创建飞书 / Lark 应用、配置机器人能力，并复制 App ID、App secret 和事件加密密钥。',
  wecom:
    '在企业微信中添加群机器人，并将其 webhook key 作为 WECOM_BOT_ID 复制过来。仅支持发送——双向请使用企业微信（应用）选项。',
  wecom_callback:
    '设置企业微信自建应用、开放其回调 URL，并提供 corp ID、secret、agent ID 和 AES key。',
  weixin:
    '登录微信公众平台，复制 AppID 和 Token，并将消息回调 URL 指向 Hermes。',
  qqbot: '在 QQ 开放平台（q.qq.com）注册应用，并复制 App ID 和 Client Secret。',
  api_server:
    '将 Hermes 开放为 OpenAI 兼容 API。设置认证密钥，然后让 Open WebUI / LobeChat 等指向 host:port。',
  webhook:
    '运行一个 HTTP 服务器，供其他工具（GitHub、GitLab、自定义应用）POST 请求。用密钥验证签名。'
}

const introCopy = (platform: MessagingPlatformInfo) => PLATFORM_INTRO[platform.id] || platform.description

function MessagingField({
  edits,
  field,
  onClear,
  onEdit,
  saving
}: {
  edits: Record<string, string>
  field: MessagingEnvVarInfo
  onClear: (key: string) => void
  onEdit: (key: string, value: string) => void
  saving: string | null
}) {
  const copy = fieldCopy(field)

  return (
    <div className="space-y-1.5">
      <div className="flex flex-wrap items-baseline gap-2">
        <label className="text-sm font-medium text-foreground" htmlFor={`messaging-field-${field.key}`}>
          {copy.label}
        </label>
        {field.is_set && <span className="text-[0.66rem] font-medium text-primary">已保存</span>}
      </div>
      <div className="flex items-center gap-2">
        <Input
          className="h-9 rounded-lg font-mono text-sm"
          id={`messaging-field-${field.key}`}
          onChange={event => onEdit(field.key, event.target.value)}
          placeholder={field.is_set ? field.redacted_value || '替换当前值' : copy.placeholder}
          type={field.is_password ? 'password' : 'text'}
          value={edits[field.key] || ''}
        />
        {field.url && (
          <Button asChild size="icon-sm" title="打开文档" variant="ghost">
            <a href={field.url} rel="noreferrer" target="_blank">
              <ExternalLink className="size-3.5" />
            </a>
          </Button>
        )}
        {field.is_set && (
          <Button
            disabled={saving === `clear:${field.key}`}
            onClick={() => onClear(field.key)}
            size="icon-sm"
            title={`清除 ${field.key}`}
            variant="ghost"
          >
            <Trash2 className="size-3.5" />
          </Button>
        )}
      </div>
      {copy.help && <p className="text-xs leading-5 text-muted-foreground">{copy.help}</p>}
    </div>
  )
}

function SectionTitle({ children }: { children: React.ReactNode }) {
  return <h4 className="text-[0.7rem] font-semibold uppercase tracking-[0.14em] text-muted-foreground">{children}</h4>
}

function PlatformHint({ platform }: { platform: MessagingPlatformInfo }) {
  if (!platform.enabled || platform.state === 'connected') {
    return null
  }

  const hint = HINT_BY_STATE[platform.state || ''] || (platform.gateway_running ? null : HINT_BY_STATE.gateway_stopped)

  return hint ? <p className="mt-2 text-xs leading-5 text-muted-foreground">{hint}</p> : null
}

function StatePill({ children, tone }: { children: string; tone: StatusTone }) {
  return (
    <span
      className={cn(
        'inline-flex shrink-0 items-center gap-1.5 rounded-full px-2 py-0.5 text-[0.66rem] font-medium',
        PILL_TONE[tone]
      )}
    >
      <StatusDot tone={tone} />
      {children}
    </span>
  )
}

function SetupPill({ active, children }: { active: boolean; children: string }) {
  return (
    <span
      className={cn(
        'inline-flex items-center rounded-full px-2 py-0.5 text-[0.66rem] font-medium',
        PILL_TONE[active ? 'good' : 'muted']
      )}
    >
      {children}
    </span>
  )
}

import { useEffect, useState } from 'react'

import { Button } from '@/components/ui/button'
import { Switch } from '@/components/ui/switch'
import { getHermesConfigRecord, saveHermesConfig } from '@/hermes'
import { Bell, MessageCircle } from '@/lib/icons'
import { notify, notifyError } from '@/store/notifications'
import {
  type NotificationPrefs,
  prefsFromConfig,
  prefsToConfig,
  setNotificationPrefs
} from '@/store/notification-prefs'

import { AppearanceSettings } from './appearance-settings'
import { ConfigSettings } from './config-settings'
import { ErrorState, errorText, ListRow, LoadingState, SectionHeading, SettingsContent } from './primitives'
import type { SearchProps } from './types'

const ROWS: {
  key: keyof NotificationPrefs
  title: string
  description: string
  keywords: string
}[] = [
  {
    key: 'enabled',
    title: '桌面通知',
    description: '总开关。关闭后不再弹任何系统通知（应用内提示不受影响）。',
    keywords: '通知 总开关 桌面 系统'
  },
  {
    key: 'taskComplete',
    title: '回复完成通知',
    description: '窗口不在前台时，回复生成完毕弹系统通知。',
    keywords: '完成 回复 任务'
  },
  {
    key: 'error',
    title: '出错通知',
    description: '窗口不在前台且运行出错时弹系统通知；应用内错误提示始终显示。',
    keywords: '错误 出错 失败'
  },
  {
    key: 'sound',
    title: '通知提示音',
    description: '系统通知是否带提示音（取决于操作系统通知设置）。',
    keywords: '声音 提示音 静音'
  }
]

export function NotificationsSettings({
  query,
  onConfigSaved,
  importInputRef
}: SearchProps & {
  onConfigSaved?: () => void
  importInputRef?: React.RefObject<HTMLInputElement | null>
}) {
  const [prefs, setPrefs] = useState<NotificationPrefs | null>(null)
  const [loadError, setLoadError] = useState<string | null>(null)
  const [savingKey, setSavingKey] = useState<keyof NotificationPrefs | null>(null)
  const [reloadTick, setReloadTick] = useState(0)

  useEffect(() => {
    let cancelled = false

    getHermesConfigRecord()
      .then(config => {
        if (cancelled) return
        const next = prefsFromConfig(config.notifications)
        setPrefs(next)
        setNotificationPrefs(next)
        setLoadError(null)
      })
      .catch(err => {
        if (!cancelled) setLoadError(errorText(err))
      })

    return () => void (cancelled = true)
  }, [reloadTick])

  async function toggle(key: keyof NotificationPrefs, value: boolean) {
    if (!prefs) return
    const previous = prefs
    const next = { ...prefs, [key]: value }
    setPrefs(next)
    setSavingKey(key)

    try {
      const result = await saveHermesConfig({ notifications: prefsToConfig(next) })

      if (!result.ok) {
        throw new Error('后端拒绝了这次保存')
      }

      // 回读确认真落盘，再同步渲染层镜像。
      const saved = prefsFromConfig((await getHermesConfigRecord()).notifications)
      setPrefs(saved)
      setNotificationPrefs(saved)
      onConfigSaved?.()
    } catch (err) {
      setPrefs(previous)
      notifyError(err, '通知设置保存失败')
    } finally {
      setSavingKey(null)
    }
  }

  async function sendTest() {
    if (!prefs?.enabled) {
      notify({ kind: 'warning', title: '桌面通知已关闭', message: '先打开上面的「桌面通知」总开关再测试。' })
      return
    }

    try {
      const shown = await window.hermesDesktop?.notify({
        title: 'Hermes 测试通知',
        body: '能看到这条，说明系统通知可用。',
        silent: !prefs.sound
      })

      if (shown) {
        notify({ kind: 'success', title: '测试通知已发送', message: '请看系统通知区域。' })
      } else {
        notify({
          kind: 'warning',
          title: '系统通知不可用',
          message: '当前系统/桌面环境不支持通知，或通知权限被关闭。'
        })
      }
    } catch (err) {
      notifyError(err, '测试通知发送失败')
    }
  }

  if (loadError && !prefs) {
    return (
      <SettingsContent>
        <ErrorState message={loadError} onRetry={() => setReloadTick(t => t + 1)} title="通知设置加载失败" />
      </SettingsContent>
    )
  }

  if (!prefs) {
    return <LoadingState label="正在加载通知设置…" />
  }

  const q = query.trim()
  const rows = ROWS.filter(
    row => !q || row.title.includes(q) || row.description.includes(q) || row.keywords.includes(q)
  )

  return (
    <SettingsContent>
      <SectionHeading icon={Bell} title="通知" />
      <div className="divide-y divide-border/40">
        {rows.map(row => (
          <ListRow
            action={
              <div className="flex items-center justify-end gap-3">
                <span className="text-xs text-muted-foreground">{prefs[row.key] ? '开' : '关'}</span>
                <Switch
                  aria-label={row.title}
                  checked={prefs[row.key]}
                  disabled={savingKey !== null || (row.key !== 'enabled' && !prefs.enabled)}
                  onCheckedChange={value => void toggle(row.key, value)}
                />
              </div>
            }
            description={row.description}
            key={row.key}
            title={row.title}
          />
        ))}
        {rows.length === 0 && <div className="py-3 text-xs text-muted-foreground">没有匹配的通知设置。</div>}
      </div>

      <div className="mt-4 flex justify-end">
        <Button onClick={() => void sendTest()} size="sm" variant="outline">
          发送测试通知
        </Button>
      </div>

      <div className="mt-8">
        <AppearanceSettings embedded />
      </div>

      <div className="mt-8">
        <ConfigSettings
          activeSectionId="chat"
          embedded
          heading={{ icon: MessageCircle, title: '聊天显示' }}
          importInputRef={importInputRef}
          onConfigSaved={onConfigSaved}
          query={query}
        />
      </div>
    </SettingsContent>
  )
}

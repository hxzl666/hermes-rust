import { atom } from 'nanostores'

/**
 * 桌面通知开关（设置 → 通知）。真值存后端 config 的 notifications 段
 * （经 /api/config 持久化），这里是渲染层镜像：启动/配置刷新时由
 * useHermesConfig 灌入，设置页保存成功后同步更新，消息流据此决定
 * 是否弹系统通知。
 */
export interface NotificationPrefs {
  /** 总开关 */
  enabled: boolean
  /** 回复完成（窗口不在前台时） */
  taskComplete: boolean
  /** 出错（窗口不在前台时弹系统通知；应用内提示不受此开关影响） */
  error: boolean
  /** 系统通知提示音 */
  sound: boolean
}

export const DEFAULT_NOTIFICATION_PREFS: NotificationPrefs = {
  enabled: true,
  taskComplete: true,
  error: true,
  sound: false
}

export const $notificationPrefs = atom<NotificationPrefs>({ ...DEFAULT_NOTIFICATION_PREFS })

export function prefsFromConfig(raw: unknown): NotificationPrefs {
  const next = { ...DEFAULT_NOTIFICATION_PREFS }
  if (raw && typeof raw === 'object' && !Array.isArray(raw)) {
    const record = raw as Record<string, unknown>
    if (typeof record.enabled === 'boolean') next.enabled = record.enabled
    if (typeof record.task_complete === 'boolean') next.taskComplete = record.task_complete
    if (typeof record.error === 'boolean') next.error = record.error
    if (typeof record.sound === 'boolean') next.sound = record.sound
  }
  return next
}

export function prefsToConfig(prefs: NotificationPrefs): Record<string, boolean> {
  return {
    enabled: prefs.enabled,
    task_complete: prefs.taskComplete,
    error: prefs.error,
    sound: prefs.sound
  }
}

export function setNotificationPrefs(prefs: NotificationPrefs): void {
  $notificationPrefs.set({ ...prefs })
}

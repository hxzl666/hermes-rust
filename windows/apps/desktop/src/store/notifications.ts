import { atom } from 'nanostores'

export type NotificationKind = 'error' | 'warning' | 'info' | 'success'

export interface NotificationAction {
  label: string
  onClick: () => void
}

export interface AppNotification {
  id: string
  kind: NotificationKind
  title?: string
  message: string
  detail?: string
  action?: NotificationAction
  onDismiss?: () => void
  createdAt: number
}

interface NotificationInput {
  id?: string
  kind?: NotificationKind
  title?: string
  message: string
  detail?: string
  action?: NotificationAction
  onDismiss?: () => void
  durationMs?: number
}

let notificationCounter = 0
const timers = new Map<string, number>()

export const $notifications = atom<AppNotification[]>([])

function defaultDuration(kind: NotificationKind) {
  if (kind === 'error' || kind === 'warning') {
    return 0
  }

  return 5_000
}

function cleanErrorText(value: string) {
  return value.replace(/^Error:\s*/, '').trim()
}

const ERROR_SUMMARIES: { test: (msg: string) => boolean; summarize: (msg: string) => string }[] = [
  {
    test: msg => /incorrect api key provided/i.test(msg) || /['"]code['"]\s*:\s*['"]invalid_api_key['"]/i.test(msg),
    summarize: msg => {
      const status = msg.match(/(?:error code|status(?:Code)?)[^\d]*(\d{3})/i)?.[1]

      return `OpenAI 拒绝了该 API 密钥${status ? ` (${status} invalid_api_key)` : ''}.`
    }
  },
  {
    test: msg => /neither voice_tools_openai_key nor openai_api_key is set/i.test(msg),
    summarize: () => 'OpenAI TTS 需要 VOICE_TOOLS_OPENAI_KEY 或 OPENAI_API_KEY。'
  },
  {
    test: msg => /ELEVENLABS_API_KEY not set/i.test(msg) || /ElevenLabs STT API error \(HTTP 401\)/i.test(msg),
    summarize: msg =>
      /ELEVENLABS_API_KEY not set/i.test(msg)
        ? 'ElevenLabs STT 需要 ELEVENLABS_API_KEY。'
        : 'ElevenLabs 拒绝了该 API 密钥（401）。'
  },
  {
    test: msg => /method not allowed/i.test(msg),
    summarize: () => '桌面后端尚不支持该音频端点，请重启 Hermes 桌面版。'
  },
  {
    test: msg => /microphone permission/i.test(msg),
    summarize: () => '麦克风权限被拒绝。'
  }
]

function summarizeErrorMessage(message: string, fallback: string) {
  const rule = ERROR_SUMMARIES.find(r => r.test(message))

  if (rule) {
    return rule.summarize(message)
  }

  return message.length > 180 ? fallback : message || fallback
}

/** 从已解析的 JSON 对象里取人类可读的错误文本：error 字符串 /
 *  error.message / detail / message，依次尝试。 */
function errorTextFromRecord(record: Record<string, unknown>): string | null {
  const err = record.error

  if (typeof err === 'string' && err.trim()) {
    return err.trim()
  }

  if (err && typeof err === 'object' && !Array.isArray(err)) {
    const nested = errorTextFromRecord(err as Record<string, unknown>)

    if (nested) {
      return nested
    }
  }

  for (const key of ['detail', 'message']) {
    const value = record[key]

    if (typeof value === 'string' && value.trim()) {
      return value.trim()
    }
  }

  return null
}

function unescapeJsonString(value: string): string {
  try {
    return JSON.parse(`"${value}"`) as string
  } catch {
    return value
  }
}

/** 错误文本里常嵌着原始 JSON（如 `网关返回 400：{"error":{"message":"…"}}`）。
 *  先整段/截取 {...} 解析提取 error 字段；解析不了再正则兜底。
 *  提取不到返回 null，调用方绝不把原始 JSON 直接给用户看。 */
function extractErrorField(text: string): string | null {
  const candidates = [text]
  const start = text.indexOf('{')
  const end = text.lastIndexOf('}')

  if (start >= 0 && end > start) {
    candidates.push(text.slice(start, end + 1))
  }

  for (const candidate of candidates) {
    try {
      const parsed: unknown = JSON.parse(candidate)

      if (parsed && typeof parsed === 'object' && !Array.isArray(parsed)) {
        const found = errorTextFromRecord(parsed as Record<string, unknown>)

        if (found) {
          return found
        }
      }
    } catch {
      /* 不是完整 JSON，继续正则兜底 */
    }
  }

  const patterns = [
    /"error"\s*:\s*\{[^{}]*"message"\s*:\s*"((?:[^"\\]|\\.)*)"/,
    /"error"\s*:\s*"((?:[^"\\]|\\.)*)"/,
    /"detail"\s*:\s*"((?:[^"\\]|\\.)*)"/,
    /"message"\s*:\s*"((?:[^"\\]|\\.)*)"/
  ]

  for (const pattern of patterns) {
    const match = text.match(pattern)?.[1]

    if (match?.trim()) {
      return unescapeJsonString(match).trim()
    }
  }

  return null
}

export function readableError(error: unknown, fallback: string): { message: string; detail?: string } {
  if (error && typeof error === 'object' && !(error instanceof Error)) {
    const fromObject = errorTextFromRecord(error as Record<string, unknown>)

    if (fromObject) {
      const summary = summarizeErrorMessage(fromObject, fallback)

      return { message: summary, detail: fromObject === summary ? undefined : fromObject }
    }

    return { message: fallback }
  }

  const raw = error instanceof Error ? error.message : typeof error === 'string' ? error : fallback
  const unwrapped = raw.match(/Error invoking remote method '[^']+': Error: (.+)$/)?.[1] ?? raw
  const cleaned = cleanErrorText(unwrapped)
  const extracted = extractErrorField(cleaned)

  if (extracted) {
    const summary = summarizeErrorMessage(extracted, fallback)

    return { message: summary, detail: extracted === summary ? undefined : extracted }
  }

  // 没提取到字段且整段像 JSON：只给 fallback 摘要，不露原始 JSON。
  if (/^[[{]/.test(cleaned)) {
    const summary = summarizeErrorMessage(cleaned, fallback)

    return { message: summary === cleaned ? fallback : summary }
  }

  // 前缀 + 提取不到字段的 JSON 尾巴：只留前缀，不露原始 JSON。
  const jsonStart = cleaned.indexOf('{')

  if (jsonStart > 0) {
    const prefix = cleaned
      .slice(0, jsonStart)
      .replace(/[\s:：-]+$/, '')
      .trim()

    if (prefix) {
      return { message: summarizeErrorMessage(prefix, fallback) }
    }
  }

  const summary = summarizeErrorMessage(cleaned, fallback)

  return { message: summary, detail: cleaned === summary ? undefined : cleaned }
}

export function notify(input: NotificationInput): string {
  const kind = input.kind ?? 'info'
  const id = input.id ?? `${Date.now()}-${notificationCounter++}`

  const notification: AppNotification = {
    id,
    kind,
    title: input.title,
    message: input.message,
    detail: input.detail,
    action: input.action,
    onDismiss: input.onDismiss,
    createdAt: Date.now()
  }

  window.clearTimeout(timers.get(id))
  timers.delete(id)
  $notifications.set([notification, ...$notifications.get().filter(item => item.id !== id)].slice(0, 4))

  const duration = input.durationMs ?? defaultDuration(kind)

  if (duration > 0) {
    timers.set(
      id,
      window.setTimeout(() => dismissNotification(id), duration)
    )
  }

  return id
}

export function notifyError(error: unknown, fallback: string): string {
  const readable = readableError(error, fallback)

  return notify({
    kind: 'error',
    title: fallback,
    message: readable.message,
    detail: readable.detail
  })
}

export function dismissNotification(id: string) {
  window.clearTimeout(timers.get(id))
  timers.delete(id)
  const dismissed = $notifications.get().find(item => item.id === id)
  $notifications.set($notifications.get().filter(item => item.id !== id))
  dismissed?.onDismiss?.()
}

export function clearNotifications() {
  for (const timer of timers.values()) {
    window.clearTimeout(timer)
  }

  timers.clear()
  const all = $notifications.get()
  $notifications.set([])

  for (const item of all) {
    item.onDismiss?.()
  }
}

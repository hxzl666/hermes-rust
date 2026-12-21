import { atom } from 'nanostores'

/**
 * 可改绑的桌面快捷键（设置 → 键盘快捷键）。
 * 持久化在 localStorage，改绑后通过 $shortcuts 立即对全局监听与输入框生效。
 * ctrl 表示 Ctrl（Windows/Linux）或 Cmd（macOS），与既有 Cmd/Ctrl 写法一致。
 */
export interface ShortcutBinding {
  key: string
  ctrl: boolean
  alt: boolean
  shift: boolean
}

export type ShortcutAction = 'search' | 'newSession' | 'send'

export type ShortcutBindings = Record<ShortcutAction, ShortcutBinding>

export const SHORTCUT_ACTIONS: { id: ShortcutAction; label: string; description: string }[] = [
  {
    id: 'search',
    label: '搜索',
    description: '打开搜索（会话/视图/操作）；在设置里按下则聚焦顶部搜索框。输入框内 Ctrl+K 仍是发送排队消息。'
  },
  {
    id: 'newSession',
    label: '新建会话',
    description: '开始一段新对话草稿。无 Ctrl/Alt 的组合在输入框里不触发，避免打字误触。'
  },
  {
    id: 'send',
    label: '发送消息',
    description: '在输入框里发送当前消息。只能绑 Enter 的组合（如 Enter、Ctrl+Enter），其余 Enter 组合换行。'
  }
]

export const DEFAULT_SHORTCUTS: ShortcutBindings = {
  search: { key: 'k', ctrl: true, alt: false, shift: false },
  newSession: { key: 'n', ctrl: false, alt: false, shift: true },
  send: { key: 'enter', ctrl: false, alt: false, shift: false }
}

const STORAGE_KEY = 'hermes:desktop-shortcuts'

/** 与固定快捷键冲突时拒绝改绑，避免一个组合两个动作。 */
const FIXED_BINDINGS: { binding: ShortcutBinding; label: string }[] = [
  { binding: { key: 'b', ctrl: true, alt: false, shift: false }, label: '切换侧边栏' },
  { binding: { key: 'p', ctrl: true, alt: false, shift: false }, label: '聚焦设置搜索' },
  { binding: { key: 'w', ctrl: true, alt: false, shift: false }, label: '关闭预览标签' },
  { binding: { key: 'x', ctrl: false, alt: false, shift: true }, label: '切换深浅色' },
  { binding: { key: 'escape', ctrl: false, alt: false, shift: false }, label: '关闭弹窗' }
]

function normalizeKey(key: string): string {
  const k = key.toLowerCase()
  if (k === ' ') return 'space'
  if (k === 'esc') return 'escape'
  return k
}

export function bindingFromEvent(event: KeyboardEvent): ShortcutBinding | null {
  const key = normalizeKey(event.key)
  // 单独按修饰键不算组合。
  if (['control', 'meta', 'alt', 'shift'].includes(key)) return null
  return {
    key,
    ctrl: event.ctrlKey || event.metaKey,
    alt: event.altKey,
    shift: event.shiftKey
  }
}

export function matchesBinding(
  event: Pick<KeyboardEvent, 'key' | 'ctrlKey' | 'metaKey' | 'altKey' | 'shiftKey'>,
  binding: ShortcutBinding
): boolean {
  return (
    normalizeKey(event.key) === binding.key &&
    (event.ctrlKey || event.metaKey) === binding.ctrl &&
    event.altKey === binding.alt &&
    event.shiftKey === binding.shift
  )
}

export function sameBinding(a: ShortcutBinding, b: ShortcutBinding): boolean {
  return a.key === b.key && a.ctrl === b.ctrl && a.alt === b.alt && a.shift === b.shift
}

function isMac(): boolean {
  return typeof navigator !== 'undefined' && /mac/i.test(navigator.platform || navigator.userAgent)
}

export function formatBinding(binding: ShortcutBinding): string {
  const parts: string[] = []
  if (binding.ctrl) parts.push(isMac() ? '⌘' : 'Ctrl')
  if (binding.alt) parts.push(isMac() ? '⌥' : 'Alt')
  if (binding.shift) parts.push('Shift')
  const keyLabel =
    binding.key === 'enter'
      ? 'Enter'
      : binding.key === 'escape'
        ? 'Esc'
        : binding.key === 'space'
          ? '空格'
          : binding.key.length === 1
            ? binding.key.toUpperCase()
            : binding.key
  parts.push(keyLabel)
  return parts.join('+')
}

/** 返回错误文案；合法返回 null。 */
export function validateBinding(
  action: ShortcutAction,
  binding: ShortcutBinding,
  current: ShortcutBindings
): string | null {
  if (action === 'send') {
    if (binding.key !== 'enter') return '发送只能绑 Enter 的组合（如 Enter、Ctrl+Enter、Shift+Enter）。'
    if (binding.alt) return '发送组合不支持 Alt，请用 Enter / Ctrl+Enter / Shift+Enter。'
  } else {
    if (!binding.ctrl && !binding.alt && !binding.shift) {
      return '请带上 Ctrl、Alt 或 Shift，避免打字时误触。'
    }
    if (binding.key === 'enter' || binding.key === 'escape' || binding.key === 'tab') {
      return '这个键不能绑到该动作，请换一个组合。'
    }
  }
  for (const other of SHORTCUT_ACTIONS) {
    if (other.id !== action && sameBinding(binding, current[other.id])) {
      return `与「${other.label}」的快捷键冲突，请先改掉那边。`
    }
  }
  const fixed = FIXED_BINDINGS.find(f => sameBinding(binding, f.binding))
  if (fixed) return `与固定快捷键「${fixed.label}」冲突，不能占用。`
  // 输入框内 Ctrl+K 固定发送排队消息；搜索默认就是它（输入框外生效），
  // 但把新会话绑成 Ctrl+K 会在输入框里和排队发送打架，直接拒绝。
  if (action === 'newSession' && sameBinding(binding, { key: 'k', ctrl: true, alt: false, shift: false })) {
    return 'Ctrl+K 已用于搜索/发送排队消息，不能绑到新建会话。'
  }
  return null
}

function isBinding(value: unknown): value is ShortcutBinding {
  if (!value || typeof value !== 'object') return false
  const v = value as Record<string, unknown>
  return (
    typeof v.key === 'string' &&
    v.key.length > 0 &&
    typeof v.ctrl === 'boolean' &&
    typeof v.alt === 'boolean' &&
    typeof v.shift === 'boolean'
  )
}

function loadShortcuts(): ShortcutBindings {
  const merged: ShortcutBindings = structuredClone(DEFAULT_SHORTCUTS)
  try {
    const raw = window.localStorage.getItem(STORAGE_KEY)
    if (!raw) return merged
    const parsed = JSON.parse(raw) as Record<string, unknown>
    const candidates: ShortcutBindings = structuredClone(DEFAULT_SHORTCUTS)

    for (const { id } of SHORTCUT_ACTIONS) {
      const candidate = parsed[id]

      if (isBinding(candidate)) {
        candidates[id] = { ...candidate, key: normalizeKey(candidate.key) }
      }
    }

    for (const { id } of SHORTCUT_ACTIONS) {
      if (!validateBinding(id, candidates[id], candidates)) {
        merged[id] = candidates[id]
      }
    }
  } catch {
    // 存储不可用时用默认绑定。
  }
  return merged
}

export const $shortcuts = atom<ShortcutBindings>(
  typeof window === 'undefined' ? structuredClone(DEFAULT_SHORTCUTS) : loadShortcuts()
)

export function setShortcut(action: ShortcutAction, binding: ShortcutBinding): string | null {
  const current = $shortcuts.get()
  const error = validateBinding(action, binding, current)
  if (error) return error
  const next = { ...current, [action]: binding }
  $shortcuts.set(next)
  try {
    window.localStorage.setItem(STORAGE_KEY, JSON.stringify(next))
  } catch {
    return '已在本窗口生效，但写入本地存储失败，重启后会恢复默认。'
  }
  return null
}

export function resetShortcuts(): void {
  $shortcuts.set(structuredClone(DEFAULT_SHORTCUTS))
  try {
    window.localStorage.removeItem(STORAGE_KEY)
  } catch {
    // 忽略：内存里已恢复默认。
  }
}

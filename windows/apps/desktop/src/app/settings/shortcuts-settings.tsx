import { useStore } from '@nanostores/react'
import { useEffect, useState } from 'react'

import { Button } from '@/components/ui/button'
import { Keyboard } from '@/lib/icons'
import {
  $shortcuts,
  bindingFromEvent,
  DEFAULT_SHORTCUTS,
  formatBinding,
  resetShortcuts,
  setShortcut,
  SHORTCUT_ACTIONS,
  type ShortcutAction
} from '@/lib/shortcuts'
import { notify } from '@/store/notifications'

import { ListRow, Pill, SectionHeading, SettingsContent } from './primitives'
import type { SearchProps } from './types'

function fixedRows(sendLabel: string): { label: string; keys: string; description: string }[] {
  return [
    { label: '关闭弹窗', keys: 'Esc', description: '关闭设置、搜索等弹窗；补全菜单打开时先关菜单。' },
    { label: '聚焦设置搜索', keys: 'Ctrl+P', description: '在设置里聚焦顶部搜索框（搜索快捷键在设置内同样有效）。' },
    { label: '切换侧边栏', keys: 'Ctrl+B', description: '展开/收起会话侧边栏。' },
    { label: '切换深浅色', keys: 'Shift+X', description: '非输入状态下在浅色/深色之间切换。' },
    {
      label: '发送下一条排队消息',
      keys: 'Ctrl+K',
      description: '仅在输入框内有效；忙碌时把排队的下一条发出去。'
    },
    { label: '关闭预览标签', keys: 'Ctrl+W', description: '文件/网页预览打开时关闭当前预览标签。' },
    {
      label: '输入框换行',
      keys: sendLabel === 'Enter' ? 'Shift+Enter' : 'Enter',
      description: '在输入框里插入换行而不发送。'
    },
    { label: '引用与命令', keys: '@ / /', description: '输入框里 @ 引用文件等，/ 打开斜杠命令，↑/↓ 选择补全项。' },
    { label: '终端选中加入对话', keys: 'Ctrl+L', description: '终端里选中文本后加入输入框。' }
  ]
}

export function ShortcutsSettings({ query }: SearchProps) {
  const shortcuts = useStore($shortcuts)
  const [capturing, setCapturing] = useState<ShortcutAction | null>(null)

  useEffect(() => {
    if (!capturing) return

    const onKeyDown = (event: KeyboardEvent) => {
      event.preventDefault()
      event.stopPropagation()

      if (event.key === 'Escape') {
        setCapturing(null)
        return
      }

      const binding = bindingFromEvent(event)

      if (!binding) return

      const error = setShortcut(capturing, binding)
      const label = SHORTCUT_ACTIONS.find(a => a.id === capturing)?.label ?? capturing

      if (error) {
        notify({ kind: 'warning', title: `「${label}」改绑失败`, message: error })
      } else {
        notify({
          kind: 'success',
          title: `「${label}」已改绑`,
          message: `新快捷键 ${formatBinding(binding)}，立即生效并已保存。`
        })
        setCapturing(null)
      }
    }

    window.addEventListener('keydown', onKeyDown, { capture: true })

    return () => window.removeEventListener('keydown', onKeyDown, { capture: true })
  }, [capturing])

  const q = query.trim()
  const actions = SHORTCUT_ACTIONS.filter(
    action =>
      !q ||
      action.label.includes(q) ||
      action.description.includes(q) ||
      formatBinding(shortcuts[action.id]).toLowerCase().includes(q.toLowerCase())
  )
  const fixed = fixedRows(formatBinding(shortcuts.send)).filter(
    row =>
      !q || row.label.includes(q) || row.description.includes(q) || row.keys.toLowerCase().includes(q.toLowerCase())
  )
  const isDefault = SHORTCUT_ACTIONS.every(
    action => formatBinding(shortcuts[action.id]) === formatBinding(DEFAULT_SHORTCUTS[action.id])
  )

  return (
    <SettingsContent>
      <div className="flex flex-wrap items-center justify-between gap-3">
        <SectionHeading icon={Keyboard} title="可改绑快捷键" />
        <Button
          disabled={isDefault}
          onClick={() => {
            resetShortcuts()
            setCapturing(null)
            notify({
              kind: 'success',
              title: '快捷键已恢复默认',
              message: '搜索 Ctrl+K、新建会话 Shift+N、发送 Enter。'
            })
          }}
          size="sm"
          variant="outline"
        >
          恢复默认
        </Button>
      </div>
      <p className="mt-1 text-xs text-muted-foreground">
        点「改绑」后直接按下新组合（Esc 取消）。改绑立即生效并保存在本机；Ctrl 在 macOS 上对应 Cmd。
      </p>

      <div className="divide-y divide-border/40">
        {actions.map(action => (
          <ListRow
            action={
              <div className="flex items-center justify-end gap-2">
                <kbd className="rounded-md border border-border/70 bg-muted/40 px-2 py-1 font-mono text-xs">
                  {capturing === action.id ? '请按下新组合…' : formatBinding(shortcuts[action.id])}
                </kbd>
                <Button
                  onClick={() => setCapturing(capturing === action.id ? null : action.id)}
                  size="sm"
                  variant={capturing === action.id ? 'default' : 'outline'}
                >
                  {capturing === action.id ? '取消' : '改绑'}
                </Button>
              </div>
            }
            description={action.description}
            key={action.id}
            title={action.label}
          />
        ))}
        {actions.length === 0 && <div className="py-3 text-xs text-muted-foreground">没有匹配的可改绑快捷键。</div>}
      </div>

      <div className="mt-8">
        <SectionHeading icon={Keyboard} title="固定快捷键" />
        <div className="divide-y divide-border/40">
          {fixed.map(row => (
            <ListRow
              action={
                <kbd className="rounded-md border border-border/70 bg-muted/40 px-2 py-1 font-mono text-xs">
                  {row.keys}
                </kbd>
              }
              description={row.description}
              key={row.label}
              title={
                <span className="flex items-center gap-2">
                  {row.label}
                  <Pill>固定</Pill>
                </span>
              }
            />
          ))}
          {fixed.length === 0 && <div className="py-3 text-xs text-muted-foreground">没有匹配的固定快捷键。</div>}
        </div>
      </div>
    </SettingsContent>
  )
}

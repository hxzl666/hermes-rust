import { useStore } from '@nanostores/react'
import type { ReactNode } from 'react'

import { $shortcuts, formatBinding } from '@/lib/shortcuts'

import { COMPLETION_DRAWER_CLASS } from './completion-drawer'

const COMMON_COMMANDS: [string, string][] = [
  ['/help', '全部命令与快捷键'],
  ['/clear', '开始新会话'],
  ['/resume', '恢复之前的会话'],
  ['/details', '控制记录详情程度'],
  ['/copy', '复制选中内容或上一条助手消息'],
  ['/quit', '退出 Hermes']
]

export function HelpHint() {
  const shortcuts = useStore($shortcuts)
  const sendLabel = formatBinding(shortcuts.send)
  const hotkeys: [string, string][] = [
    ['@', '引用文件、文件夹、链接、Git'],
    ['/', '斜杠命令'],
    ['?', '本帮助（删掉 ? 关闭）'],
    [sendLabel, `发送 · ${sendLabel === 'Enter' ? 'Shift+Enter' : 'Enter'} 换行`],
    [formatBinding(shortcuts.search), '搜索（输入框外）'],
    ['Ctrl+K', '输入框内发送下一条排队消息'],
    ['Esc', '关闭弹窗 · 取消运行'],
    ['↑ / ↓', '选择补全项']
  ]

  return (
    <div className={COMPLETION_DRAWER_CLASS} data-slot="composer-completion-drawer" data-state="open" role="dialog">
      <Section title="常用命令">
        {COMMON_COMMANDS.map(([key, desc]) => (
          <Row description={desc} key={key} keyLabel={key} mono />
        ))}
      </Section>

      <Section title="快捷键">
        {hotkeys.map(([key, desc]) => (
          <Row description={desc} key={key} keyLabel={key} />
        ))}
      </Section>

      <p className="px-2.5 py-1 text-xs text-muted-foreground/80">
        <span className="font-mono text-foreground/80">/help</span> 打开完整面板 · 退格关闭
      </p>
    </div>
  )
}

function Section({ children, title }: { children: ReactNode; title: string }) {
  return (
    <div className="grid gap-0.5 pt-0.5">
      <p className="px-2.5 pb-0.5 pt-1 text-[0.65rem] font-medium uppercase tracking-wide text-muted-foreground/75">
        {title}
      </p>
      {children}
    </div>
  )
}

function Row({ description, keyLabel, mono = false }: { description: string; keyLabel: string; mono?: boolean }) {
  return (
    <div className="flex min-w-0 items-baseline gap-2 rounded-md px-2.5 py-1 text-xs">
      <span
        className={
          mono ? 'shrink-0 truncate font-mono font-medium text-foreground/85' : 'shrink-0 truncate text-foreground/85'
        }
      >
        {keyLabel}
      </span>
      <span className="min-w-0 truncate text-muted-foreground/80">{description}</span>
    </div>
  )
}

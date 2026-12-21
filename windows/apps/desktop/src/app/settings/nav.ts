import {
  Archive,
  BarChart3,
  Bell,
  Brain,
  Download,
  Globe,
  Info,
  Keyboard,
  KeyRound,
  Lock,
  MessageCircle,
  Mic,
  Monitor,
  Palette,
  Puzzle,
  Sparkles,
  Wrench,
  Zap,
  type IconComponent
} from '@/lib/icons'

import type { SettingsView } from './types'

export interface SettingsNavItem {
  id: SettingsView
  label: string
  icon: IconComponent
}

/**
 * 官方 Hermes v1.0.0+ 设置左栏顺序（21 个分区：20 个主项 + 1 个「关于」组，
 * 关于组展开后含 2 个子项，共 22 个可路由视图）。
 * 其中 9 个配置分区（config:model/chat/appearance/workspace/safety/browser/
 * memory/voice/advanced）对应 adapter CONFIG_SCHEMA 的 categories；passwords
 * 与 notifications 等为独立功能页（passwords 位于 browser 与 memory 之间，
 * 因此配置分区并非前 10 项连续排列）。「关于」在 UI 上展示为可展开组。
 */
export const SETTINGS_MAIN_NAV: readonly SettingsNavItem[] = [
  { id: 'config:model', label: '模型', icon: Sparkles },
  { id: 'config:chat', label: '对话', icon: MessageCircle },
  { id: 'config:appearance', label: '外观', icon: Palette },
  { id: 'config:workspace', label: '工作区', icon: Monitor },
  { id: 'config:safety', label: '安全', icon: Lock },
  { id: 'config:browser', label: 'Browser', icon: Globe },
  { id: 'passwords', label: '密码与登录', icon: KeyRound },
  { id: 'config:memory', label: '记忆与上下文', icon: Brain },
  { id: 'config:voice', label: '语音', icon: Mic },
  { id: 'config:advanced', label: '高级', icon: Wrench },
  { id: 'notifications', label: '通知', icon: Bell },
  { id: 'billing', label: '账单', icon: BarChart3 },
  { id: 'providers', label: '提供方', icon: Zap },
  { id: 'gateway', label: '网关', icon: Globe },
  { id: 'web-access', label: '网页访问', icon: Globe },
  { id: 'shortcuts', label: '键盘快捷键', icon: Keyboard },
  { id: 'tools-keys', label: '工具与密钥', icon: KeyRound },
  { id: 'sessions', label: '会话', icon: Archive },
  { id: 'backup', label: '备份与迁移', icon: Download },
  { id: 'plugins', label: '插件', icon: Puzzle }
]

export const SETTINGS_ABOUT_NAV: readonly SettingsNavItem[] = [
  { id: 'about-version', label: '版本与更新', icon: Download },
  { id: 'about-uninstall', label: '卸载', icon: Info }
]

/** 分区总数（关于组算 1 个分区，子项单独渲染）。 */
export const SETTINGS_SECTION_COUNT = SETTINGS_MAIN_NAV.length + 1

export const SETTINGS_ABOUT_LABEL = '关于'
export const SETTINGS_ABOUT_ICON = Info

export const SETTINGS_VIEWS: readonly SettingsView[] = [
  ...SETTINGS_MAIN_NAV.map(item => item.id),
  ...SETTINGS_ABOUT_NAV.map(item => item.id)
]

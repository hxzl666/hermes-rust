import type { Dispatch, SetStateAction } from 'react'

import type { HermesGateway } from '@/hermes'
import type { IconComponent } from '@/lib/icons'
import type { EnvVarInfo } from '@/types/hermes'

// 设置左栏 21 个分区（20 个主项 + 关于含 2 个子项）：与官方桌面版顺序一致。
export type SettingsView =
  | 'config:model'
  | 'config:chat'
  | 'config:appearance'
  | 'config:workspace'
  | 'config:safety'
  | 'config:browser'
  | 'passwords'
  | 'config:memory'
  | 'config:voice'
  | 'config:advanced'
  | 'notifications'
  | 'billing'
  | 'providers'
  | 'gateway'
  | 'web-access'
  | 'shortcuts'
  | 'tools-keys'
  | 'sessions'
  | 'backup'
  | 'plugins'
  | 'about-version'
  | 'about-uninstall'
export type SettingsQueryKey = SettingsView
export type EnvPatch = Partial<Pick<EnvVarInfo, 'is_set' | 'redacted_value'>>

export interface SettingsPageProps {
  gateway?: HermesGateway | null
  onClose: () => void
  onConfigSaved?: () => void
}

export interface SearchProps {
  query: string
}

export interface ProviderGroup {
  name: string
  priority: number
  entries: [string, EnvVarInfo][]
  hasAnySet: boolean
}

export interface DesktopConfigSection {
  id: string
  label: string
  icon: IconComponent
  keys: string[]
}

export interface EnvRowProps {
  varKey: string
  info: EnvVarInfo
  edits: Record<string, string>
  revealed: Record<string, string>
  saving: string | null
  setEdits: Dispatch<SetStateAction<Record<string, string>>>
  onSave: (key: string) => void
  onClear: (key: string) => void
  onReveal: (key: string) => void
  compact?: boolean
}

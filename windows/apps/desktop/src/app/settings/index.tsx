import { IconDownload, IconRefresh, IconUpload } from '@tabler/icons-react'
import { useStore } from '@nanostores/react'
import { type ChangeEvent, useEffect, useRef, useState } from 'react'

import { getHermesConfigDefaults, getHermesConfigRecord, saveHermesConfig } from '@/hermes'
import { triggerHaptic } from '@/lib/haptics'
import { ChevronDown, ChevronRight } from '@/lib/icons'
import { $shortcuts, formatBinding, matchesBinding } from '@/lib/shortcuts'
import { cn } from '@/lib/utils'
import { notify, notifyError } from '@/store/notifications'

import { useRouteEnumParam } from '../hooks/use-route-enum-param'
import { OverlayIconButton } from '../overlays/overlay-chrome'
import { OverlaySearchInput } from '../overlays/overlay-search-input'
import { OverlayMain, OverlayNavItem, OverlaySidebar, OverlaySplitLayout } from '../overlays/overlay-split-layout'
import { OverlayView } from '../overlays/overlay-view'

import { AboutSettings } from './about-settings'
import { AppearanceSettings } from './appearance-settings'
import { BackupSettings } from './backup-settings'
import { BillingSettings } from './billing-settings'
import { ConfigSettings } from './config-settings'
import { SEARCH_PLACEHOLDER, SECTIONS } from './constants'
import { GatewaySettings } from './gateway-settings'
import {
  SETTINGS_ABOUT_ICON,
  SETTINGS_ABOUT_LABEL,
  SETTINGS_ABOUT_NAV,
  SETTINGS_MAIN_NAV,
  SETTINGS_VIEWS
} from './nav'
import { NotificationsSettings } from './notifications-settings'
import { PasswordsSettings } from './passwords-settings'
import { PluginsSettings } from './plugins-settings'
import { ProvidersSettings } from './providers-settings'
import { SessionsSettings } from './sessions-settings'
import { ShortcutsSettings } from './shortcuts-settings'
import { SettingsContent } from './primitives'
import { ToolsKeysSettings } from './tools-keys-settings'
import type { SettingsPageProps, SettingsView as SettingsViewId } from './types'
import { WebAccessSettings } from './web-access-settings'

// 旧版 tab 参数兼容：keys/tools/mcp 合并到工具与密钥，about 落到版本与更新。
const LEGACY_VIEWS = ['keys', 'tools', 'mcp', 'about'] as const

function normalizeView(raw: string): SettingsViewId {
  if ((SETTINGS_VIEWS as readonly string[]).includes(raw)) return raw as SettingsViewId

  switch (raw) {
    case 'keys':
    case 'tools':
    case 'mcp':
      return 'tools-keys'
    case 'about':
      return 'about-version'
    default:
      return 'notifications'
  }
}

function viewLabel(view: SettingsViewId): string[] {
  const nav = SETTINGS_MAIN_NAV.find(item => item.id === view)

  if (nav) return [nav.label]

  const sub = SETTINGS_ABOUT_NAV.find(item => item.id === view)

  return sub ? [SETTINGS_ABOUT_LABEL, sub.label] : ['设置']
}

function emptyQueries(): Record<SettingsViewId, string> {
  return Object.fromEntries(SETTINGS_VIEWS.map(view => [view, ''])) as Record<SettingsViewId, string>
}

export function SettingsView({ gateway, onClose, onConfigSaved }: SettingsPageProps) {
  const [rawView, setRawView] = useRouteEnumParam(
    'tab',
    [...SETTINGS_VIEWS, ...LEGACY_VIEWS] as readonly string[],
    'notifications'
  )
  const activeView = normalizeView(rawView)
  const setActiveView = (view: SettingsViewId) => setRawView(view)
  const aboutActive = activeView === 'about-version' || activeView === 'about-uninstall'
  const [aboutExpanded, setAboutExpanded] = useState(aboutActive)
  const shortcuts = useStore($shortcuts)

  useEffect(() => {
    if (aboutActive) setAboutExpanded(true)
  }, [aboutActive])

  const [queries, setQueries] = useState<Record<SettingsViewId, string>>(emptyQueries)

  const searchInputRef = useRef<HTMLInputElement>(null)
  const importInputRef = useRef<HTMLInputElement | null>(null)
  const query = queries[activeView]
  const setQuery = (next: string) => setQueries(current => ({ ...current, [activeView]: next }))

  const exportConfig = async () => {
    try {
      const cfg = await getHermesConfigRecord()
      const blob = new Blob([JSON.stringify(cfg, null, 2)], { type: 'application/json' })
      const url = URL.createObjectURL(blob)
      const a = document.createElement('a')
      a.href = url
      a.download = 'hermes-config.json'
      a.click()
      URL.revokeObjectURL(url)
      triggerHaptic('success')
    } catch (err) {
      notifyError(err, '导出失败')
    }
  }

  const importConfig = (event: ChangeEvent<HTMLInputElement>) => {
    const file = event.target.files?.[0]
    event.target.value = ''

    if (!file) return

    const reader = new FileReader()

    reader.onload = () => {
      void (async () => {
        try {
          const parsed: unknown = JSON.parse(String(reader.result))

          if (!parsed || typeof parsed !== 'object' || Array.isArray(parsed)) {
            throw new Error('配置文件必须是 JSON 对象')
          }

          const result = await saveHermesConfig(parsed as Record<string, unknown>)

          if (!result.ok) {
            throw new Error('后端拒绝了这次导入')
          }

          triggerHaptic('success')
          notify({ kind: 'success', title: '配置已导入', message: '已保存，相关页面刷新后生效。' })
          onConfigSaved?.()
        } catch (err) {
          notifyError(err, '导入配置失败')
        }
      })()
    }

    reader.readAsText(file)
  }

  const resetConfig = async () => {
    if (!window.confirm('将所有设置恢复为 Hermes 默认值？（MCP 服务器配置会保留）')) {
      return
    }

    try {
      const [defaults, current] = await Promise.all([getHermesConfigDefaults(), getHermesConfigRecord()])
      const next: Record<string, unknown> = { ...defaults }

      if (current.mcp_servers && typeof current.mcp_servers === 'object') {
        next.mcp_servers = current.mcp_servers
      }

      const result = await saveHermesConfig(next)

      if (!result.ok) {
        throw new Error('后端拒绝了这次恢复')
      }

      triggerHaptic('success')
      notify({ kind: 'success', title: '已恢复默认设置', message: 'MCP 服务器配置已保留。' })
      onConfigSaved?.()
    } catch (err) {
      notifyError(err, '恢复默认失败')
    }
  }

  // 顶部搜索：搜索快捷键（默认 Ctrl+K）或 Ctrl+P 聚焦。改绑后立即跟随新组合。
  useEffect(() => {
    const onKeyDown = (event: KeyboardEvent) => {
      const isSearchBinding = matchesBinding(event, $shortcuts.get().search)
      const isAlias =
        (event.metaKey || event.ctrlKey) && !event.altKey && !event.shiftKey && event.key.toLowerCase() === 'p'

      if (isSearchBinding || isAlias) {
        event.preventDefault()
        searchInputRef.current?.focus()
        searchInputRef.current?.select()
      }
    }

    window.addEventListener('keydown', onKeyDown)

    return () => window.removeEventListener('keydown', onKeyDown)
  }, [])

  const breadcrumb = viewLabel(activeView)
  const configSection = activeView.startsWith('config:')
    ? (SECTIONS.find(section => section.id === activeView.slice('config:'.length)) ?? null)
    : null

  return (
    <OverlayView
      closeLabel="关闭设置"
      headerContent={
        <OverlaySearchInput
          containerClassName="w-[min(36rem,calc(100vw-32rem))] min-w-80"
          inputRef={searchInputRef}
          onChange={setQuery}
          placeholder={SEARCH_PLACEHOLDER[activeView] ?? '搜索设置…'}
          trailingAction={
            query ? undefined : (
              <kbd className="rounded-md border border-border/70 bg-muted/40 px-1.5 py-0.5 font-mono text-[0.65rem] text-muted-foreground">
                {formatBinding(shortcuts.search)}
              </kbd>
            )
          }
          value={query}
        />
      }
      onClose={onClose}
    >
      <OverlaySplitLayout>
        <OverlaySidebar>
          {SETTINGS_MAIN_NAV.map(item => (
            <OverlayNavItem
              active={activeView === item.id}
              icon={item.icon}
              key={item.id}
              label={item.label}
              onClick={() => setActiveView(item.id)}
              trailing={<ChevronRight className="size-3.5 shrink-0 text-muted-foreground/60" />}
            />
          ))}
          <OverlayNavItem
            active={aboutActive}
            icon={SETTINGS_ABOUT_ICON}
            label={SETTINGS_ABOUT_LABEL}
            onClick={() => {
              if (aboutActive) {
                setAboutExpanded(value => !value)
              } else {
                setAboutExpanded(true)
                setActiveView('about-version')
              }
            }}
            trailing={
              aboutExpanded ? (
                <ChevronDown className="size-3.5 shrink-0 text-muted-foreground/60" />
              ) : (
                <ChevronRight className="size-3.5 shrink-0 text-muted-foreground/60" />
              )
            }
          />
          {aboutExpanded &&
            SETTINGS_ABOUT_NAV.map(item => (
              <div className="pl-5" key={item.id}>
                <OverlayNavItem
                  active={activeView === item.id}
                  icon={item.icon}
                  label={item.label}
                  onClick={() => setActiveView(item.id)}
                />
              </div>
            ))}
          <div className="mt-auto flex items-center gap-1 pt-2">
            <OverlayIconButton onClick={() => void exportConfig()} title="导出配置">
              <IconDownload className="size-3.5" />
            </OverlayIconButton>
            <OverlayIconButton
              onClick={() => {
                triggerHaptic('open')
                importInputRef.current?.click()
              }}
              title="导入配置"
            >
              <IconUpload className="size-3.5" />
            </OverlayIconButton>
            <OverlayIconButton
              className="hover:text-destructive"
              onClick={() => {
                triggerHaptic('warning')
                void resetConfig()
              }}
              title="恢复默认设置"
            >
              <IconRefresh className="size-3.5" />
            </OverlayIconButton>
          </div>
          <input
            accept=".json,application/json"
            className="hidden"
            onChange={importConfig}
            ref={importInputRef}
            type="file"
          />
        </OverlaySidebar>

        <OverlayMain className="p-0">
          <div className="flex items-center gap-1.5 px-5 pt-3 text-xs text-muted-foreground">
            <span>设置</span>
            {breadcrumb.map((part, index) => (
              <span className="flex items-center gap-1.5" key={part}>
                <ChevronRight className="size-3" />
                <span className={cn(index === breadcrumb.length - 1 && 'font-medium text-foreground')}>{part}</span>
              </span>
            ))}
          </div>
          {configSection ? (
            activeView === 'config:appearance' ? (
              <SettingsContent>
                <AppearanceSettings embedded />
                <div className="mt-8">
                  <ConfigSettings
                    activeSectionId="appearance"
                    embedded
                    heading={{ icon: configSection.icon, title: '外观配置字段' }}
                    onConfigSaved={onConfigSaved}
                    query={query}
                  />
                </div>
              </SettingsContent>
            ) : (
              <ConfigSettings
                activeSectionId={configSection.id}
                heading={{ icon: configSection.icon, title: configSection.label }}
                onConfigSaved={onConfigSaved}
                query={query}
              />
            )
          ) : activeView === 'passwords' ? (
            <PasswordsSettings query={query} />
          ) : activeView === 'web-access' ? (
            <WebAccessSettings onConfigSaved={onConfigSaved} query={query} />
          ) : activeView === 'backup' ? (
            <BackupSettings onConfigSaved={onConfigSaved} query={query} />
          ) : activeView === 'notifications' ? (
            <NotificationsSettings onConfigSaved={onConfigSaved} query={query} />
          ) : activeView === 'billing' ? (
            <BillingSettings query={query} />
          ) : activeView === 'providers' ? (
            <ProvidersSettings onConfigSaved={onConfigSaved} onNavigate={setActiveView} query={query} />
          ) : activeView === 'gateway' ? (
            <SettingsContent>
              <GatewaySettings embedded />
            </SettingsContent>
          ) : activeView === 'shortcuts' ? (
            <ShortcutsSettings query={query} />
          ) : activeView === 'tools-keys' ? (
            <ToolsKeysSettings gateway={gateway} onConfigSaved={onConfigSaved} query={query} />
          ) : activeView === 'sessions' ? (
            <SessionsSettings onConfigSaved={onConfigSaved} query={query} />
          ) : activeView === 'plugins' ? (
            <PluginsSettings query={query} />
          ) : (
            <AboutSettings query={query} section={activeView === 'about-uninstall' ? 'uninstall' : 'version'} />
          )}
        </OverlayMain>
      </OverlaySplitLayout>
    </OverlayView>
  )
}

export { SettingsView as SettingsPage }

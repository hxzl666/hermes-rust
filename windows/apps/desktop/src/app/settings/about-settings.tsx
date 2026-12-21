import { useStore } from '@nanostores/react'
import { useState } from 'react'

import { Button } from '@/components/ui/button'
import { Download, ExternalLink, Info, RefreshCw, Sparkles, Trash2 } from '@/lib/icons'
import { notify, notifyError } from '@/store/notifications'
import { $desktopVersion } from '@/store/updates'

import desktopPackage from '../../../package.json'
import { ListRow, SectionHeading, SettingsContent } from './primitives'
import type { SearchProps } from './types'

const RELEASE_NOTES_URL = 'https://github.com/NousResearch/hermes-agent/releases'
const UNINSTALL_PATH_HINT = '%LOCALAPPDATA%\\Programs\\Hermes Reformed\\Uninstall Hermes Reformed.exe'
const USER_DATA_HINT = '%APPDATA%\\Hermes Reformed'

export function AboutSettings({ section, query }: SearchProps & { section: 'uninstall' | 'version' }) {
  const versionInfo = useStore($desktopVersion)
  const [showManualSteps, setShowManualSteps] = useState(false)
  const [migrating, setMigrating] = useState(false)
  const [migrationResult, setMigrationResult] = useState('')
  const q = query.trim()

  async function runManualMigration() {
    if (migrating) {
      return
    }

    setMigrating(true)
    setMigrationResult('')

    try {
      const result = await window.hermesDesktop?.migrateData?.()

      if (!result) {
        throw new Error('桌面桥不可用')
      }

      if (!result.ok) {
        const message = result.error || '迁移失败（未知原因）'
        setMigrationResult(`迁移失败：${message}`)
        notifyError(new Error(message), '数据迁移失败')

        return
      }

      const imported = result.importedSessions ?? 0
      const summary = result.alreadyMigrated
        ? '此前已迁移过，本次未重复导入。'
        : !result.sourceFound && imported === 0
          ? '未找到旧版 Hermes 数据目录，无可迁移内容（已检查）。'
          : `迁移完成：导入会话 ${imported} 个，复制文件 会话 ${result.sessions ?? 0} / 数据库 ${result.db ?? 0} / 记忆 ${result.memory ?? 0} / 配置 ${result.config ?? 0} / 技能 ${result.skills ?? 0}，跳过 ${result.skipped ?? 0}。重启或刷新会话列表后可见。`
      setMigrationResult(summary)
      notify({ kind: 'success', title: '数据迁移', message: summary })
    } catch (err) {
      setMigrationResult('迁移失败：桌面桥不可用或调用出错。')
      notifyError(err, '数据迁移失败')
    } finally {
      setMigrating(false)
    }
  }

  // 桌面端自身版本以 package.json 为准（当前 0.2.3），不拿后端/仓库版本冒充。
  const appVersion = desktopPackage.version

  async function copyText(text: string, label: string) {
    try {
      const ok = await window.hermesDesktop?.writeClipboard?.(text)

      if (ok === false) {
        throw new Error('剪贴板不可用')
      }

      notify({ kind: 'success', title: '已复制', message: `${label}：${text}` })
    } catch (err) {
      notifyError(err, '复制失败')
    }
  }

  if (section === 'uninstall') {
    const rows = [
      {
        title: '通过 Windows 设置卸载（推荐）',
        description: '打开 Windows「设置 → 应用 → 已安装的应用」，找到 Hermes，点「卸载」。NSIS 与 MSI 安装包都走这里。'
      },
      {
        title: '运行卸载程序',
        description: `NSIS 版卸载程序通常在 ${UNINSTALL_PATH_HINT}，双击运行即可；若改过安装目录，就在实际安装目录里找 Uninstall Hermes Reformed.exe。`
      },
      {
        title: '卸载前先退出 Hermes',
        description: '先完全退出应用（包括托盘/后台进程），再卸载，避免文件被占用导致卸载不干净。'
      },
      {
        title: '用户数据不会自动删除',
        description: `会话、配置与密钥保存在 ${USER_DATA_HINT}（含 reformed-adapter 状态）。卸载程序一般不动它；想彻底清理时，卸载后手动删除该文件夹。想保留记录重装后继续用，就别删。`
      }
    ].filter(row => !q || row.title.includes(q) || row.description.includes(q))

    return (
      <SettingsContent>
        <SectionHeading icon={Trash2} title="卸载 Hermes" />
        <div className="divide-y divide-border/40">
          {rows.map(row => (
            <ListRow description={row.description} key={row.title} title={row.title} />
          ))}
          {rows.length === 0 && <div className="py-3 text-xs text-muted-foreground">没有匹配的卸载说明。</div>}
        </div>

        <div className="mt-5 flex flex-wrap gap-2">
          <Button onClick={() => void copyText(UNINSTALL_PATH_HINT, '卸载程序路径')} size="sm" variant="outline">
            复制卸载程序路径
          </Button>
          <Button onClick={() => void copyText(USER_DATA_HINT, '用户数据目录')} size="sm" variant="outline">
            复制用户数据目录
          </Button>
        </div>
        <p className="mt-3 text-xs text-muted-foreground">应用内不直接执行卸载，避免误删；按上面任一方式即可完成。</p>
      </SettingsContent>
    )
  }

  const detailRows = [
    { title: '应用版本', description: `Hermes Reformed 桌面版 ${appVersion}` },
    ...(versionInfo?.electronVersion
      ? [
          {
            title: 'Electron',
            description: `Electron ${versionInfo.electronVersion} · Node ${versionInfo.nodeVersion} · ${versionInfo.platform}`
          }
        ]
      : []),
    ...(versionInfo?.hermesRoot ? [{ title: '安装/源码目录', description: versionInfo.hermesRoot }] : [])
  ].filter(row => !q || row.title.includes(q) || row.description.includes(q))

  return (
    <SettingsContent>
      <div className="flex flex-col items-center gap-3 pt-6 pb-2 text-center">
        <span className="flex size-16 items-center justify-center rounded-2xl bg-primary/10 text-primary">
          <Sparkles className="size-8" />
        </span>
        <div>
          <h2 className="text-lg font-semibold tracking-tight">Hermes Reformed</h2>
          <p className="mt-1 text-xs text-muted-foreground">版本 {appVersion}</p>
        </div>
      </div>

      <div className="mx-auto mt-4 w-full max-w-2xl">
        <SectionHeading icon={RefreshCw} title="更新" />
        <div className="rounded-xl border border-border/70 bg-muted/20 px-4 py-3 text-sm">
          <p className="font-medium">手动更新</p>
          <p className="mt-1 text-xs leading-5 text-muted-foreground">
            本版本不做应用内自动更新检查。需要新版时，下载新版安装包后直接覆盖安装即可，会话与配置会保留。
          </p>

          {showManualSteps && (
            <ol className="mt-3 list-decimal space-y-1 pl-5 text-xs leading-5 text-muted-foreground">
              <li>到发行说明页确认新版内容，拿到新版安装包（NSIS 或 MSI）。</li>
              <li>完全退出当前 Hermes。</li>
              <li>运行新版安装包，装到原目录覆盖安装；不要先卸载。</li>
              <li>重新打开 Hermes，在本页确认版本号已更新。</li>
            </ol>
          )}

          <div className="mt-3 flex flex-wrap items-center gap-2">
            <Button onClick={() => setShowManualSteps(value => !value)} size="sm" variant="outline">
              <Download className="size-3.5" />
              {showManualSteps ? '收起手动更新步骤' : '查看手动更新步骤'}
            </Button>
            <Button
              className="ml-auto text-xs text-muted-foreground hover:text-foreground"
              onClick={() => void window.hermesDesktop?.openExternal?.(RELEASE_NOTES_URL)}
              size="sm"
              variant="ghost"
            >
              <ExternalLink className="size-3" />
              发行说明
            </Button>
          </div>
        </div>

        <div className="mt-6">
          <SectionHeading icon={Download} title="数据迁移" />
          <div className="rounded-xl border border-border/70 bg-muted/20 px-4 py-3 text-sm">
            <p className="font-medium">导入旧版 Hermes 数据</p>
            <p className="mt-1 text-xs leading-5 text-muted-foreground">
              启动时会自动迁移一次；旧数据是后来才拷到本机的，或当时没迁成功，可在这里手动再跑一次。已导入的会话不会重复导入。
            </p>
            <div className="mt-3 flex flex-wrap items-center gap-2">
              <Button disabled={migrating} onClick={() => void runManualMigration()} size="sm" variant="outline">
                <RefreshCw className={migrating ? 'size-3.5 animate-spin' : 'size-3.5'} />
                {migrating ? '迁移中…' : '手动迁移旧数据'}
              </Button>
            </div>
            {migrationResult && (
              <p aria-live="polite" className="mt-3 text-xs leading-5 text-muted-foreground">
                {migrationResult}
              </p>
            )}
          </div>
        </div>

        <div className="mt-6">
          <SectionHeading icon={Info} title="版本信息" />
          <div className="divide-y divide-border/40">
            {detailRows.map(row => (
              <ListRow description={row.description} key={row.title} title={row.title} />
            ))}
            {detailRows.length === 0 && <div className="py-3 text-xs text-muted-foreground">没有匹配的版本信息。</div>}
          </div>
        </div>
      </div>
    </SettingsContent>
  )
}

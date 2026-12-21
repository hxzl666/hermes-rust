import { type ChangeEvent, useCallback, useEffect, useRef, useState } from 'react'

import { Button } from '@/components/ui/button'
import { exportBackup, getMigrationStatus, importBackup, type MigrationStatusResponse } from '@/hermes'
import { Download, Loader2, RefreshCw, Upload } from '@/lib/icons'
import { notify, notifyError } from '@/store/notifications'

import { ListRow, LoadingState, SectionHeading, SettingsContent } from './primitives'
import type { SearchProps } from './types'

const COUNT_LABELS: Record<string, string> = {
  sessions: '复制会话文件',
  db: '复制数据库文件',
  memory: '复制记忆文件',
  config: '复制配置文件',
  skills: '复制技能文件',
  skipped: '跳过文件',
  importedSessions: '导入会话',
  stateDbSessions: 'state.db 会话',
  stateDbMessages: 'state.db 消息',
  importedSkills: '导入技能',
  importedMemoryFiles: '记忆文件数',
  configImported: '配置已导入'
}

function formatTime(value: string | null): string {
  if (!value) return '—'
  const d = new Date(value)
  return Number.isNaN(d.getTime()) ? value : d.toLocaleString('zh-CN', { hour12: false })
}

/** 备份与迁移：JSON 备份导出/导入 + 重跑旧版 Hermes 迁移 + 迁移计数/状态。 */
export function BackupSettings({ query, onConfigSaved }: SearchProps & { onConfigSaved?: () => void }) {
  const [status, setStatus] = useState<MigrationStatusResponse | null>(null)
  const [loadError, setLoadError] = useState<string | null>(null)
  const [busy, setBusy] = useState<'export' | 'import' | 'migrate' | null>(null)
  const [resultText, setResultText] = useState('')
  const [migrating, setMigrating] = useState(false)
  const inputRef = useRef<HTMLInputElement | null>(null)

  const refresh = useCallback(async () => {
    try {
      const next = await getMigrationStatus()
      setStatus(next)
      setLoadError(null)
    } catch (err) {
      setLoadError(err instanceof Error ? err.message : String(err))
    }
  }, [])

  useEffect(() => {
    void refresh()
  }, [refresh])

  async function handleExport() {
    if (busy) return
    setBusy('export')
    try {
      const payload = await exportBackup()
      const blob = new Blob([JSON.stringify(payload, null, 2)], { type: 'application/json' })
      const url = URL.createObjectURL(blob)
      const a = document.createElement('a')
      a.href = url
      a.download = `hermes-reformed-backup-${new Date().toISOString().slice(0, 10)}.json`
      a.click()
      URL.revokeObjectURL(url)
      const sessionCount = Array.isArray((payload as unknown as { sessions?: unknown[] }).sessions)
        ? (payload as unknown as { sessions: unknown[] }).sessions.length
        : 0
      const text = `已导出备份：${sessionCount} 个会话 + 配置/技能/档案（不含环境变量密钥）。`
      setResultText(text)
      notify({ kind: 'success', title: '备份已导出', message: text })
    } catch (err) {
      notifyError(err, '导出备份失败')
    } finally {
      setBusy(null)
    }
  }

  function handleImportFile(event: ChangeEvent<HTMLInputElement>) {
    const file = event.target.files?.[0]
    event.target.value = ''
    if (!file) return
    const reader = new FileReader()
    reader.onload = () => {
      void (async () => {
        setBusy('import')
        try {
          const parsed: unknown = JSON.parse(String(reader.result))
          if (!parsed || typeof parsed !== 'object' || Array.isArray(parsed)) {
            throw new Error('备份文件必须是 JSON 对象')
          }
          const result = await importBackup(parsed)
          if (!result.ok) throw new Error(result.error || '后端拒绝了这次导入')
          const text = `已导入备份：新增会话 ${result.importedSessions ?? 0} 个，跳过重复 ${result.skippedSessions ?? 0} 个；配置${result.configImported ? '已恢复' : '未包含'}；技能新增 ${result.skillsAdded ?? 0} 个；定时任务新增 ${result.cronJobsAdded ?? 0} 个、覆盖 ${result.cronJobsOverwritten ?? 0} 个、跳过 ${result.cronJobsSkipped ?? 0} 个。`
          setResultText(text)
          notify({ kind: 'success', title: '备份已导入', message: text })
          onConfigSaved?.()
          await refresh()
        } catch (err) {
          notifyError(err, '导入备份失败')
        } finally {
          setBusy(null)
        }
      })()
    }
    reader.readAsText(file)
  }

  async function runMigration() {
    if (migrating) return
    setMigrating(true)
    setResultText('')
    try {
      const result = await window.hermesDesktop?.migrateData?.()
      if (!result) throw new Error('桌面桥不可用')
      if (!result.ok) throw new Error(result.error || '迁移失败（未知原因）')
      const imported = result.importedSessions ?? 0
      const text = result.alreadyMigrated
        ? '此前已迁移过，本次未重复导入。'
        : !result.sourceFound && imported === 0
          ? '未找到旧版 Hermes 数据目录，无可迁移内容（已检查）。'
          : `迁移完成：导入会话 ${imported} 个，复制文件 会话 ${result.sessions ?? 0} / 数据库 ${result.db ?? 0} / 记忆 ${result.memory ?? 0} / 配置 ${result.config ?? 0} / 技能 ${result.skills ?? 0}，跳过 ${result.skipped ?? 0}。`
      setResultText(text)
      notify({ kind: 'success', title: '数据迁移', message: text })
      onConfigSaved?.()
      await refresh()
    } catch (err) {
      setResultText('迁移失败：桌面桥不可用或调用出错。')
      notifyError(err, '数据迁移失败')
    } finally {
      setMigrating(false)
    }
  }

  if (!status && loadError) {
    return (
      <SettingsContent>
        <div className="py-3 text-xs text-destructive">迁移状态加载失败：{loadError}</div>
      </SettingsContent>
    )
  }

  if (!status) return <LoadingState label="正在加载备份与迁移状态…" />

  const q = query.trim().toLowerCase()
  const countRows = Object.entries(status.counts ?? {}).filter(
    ([key, value]) => !q || key.toLowerCase().includes(q) || (COUNT_LABELS[key] ?? '').toLowerCase().includes(q) || String(value).includes(q)
  )

  return (
    <SettingsContent>
      <SectionHeading icon={Download} title="备份与迁移" />
      <p className="mb-3 text-xs leading-5 text-muted-foreground">
        备份文件包含会话、配置、技能、自定义模型/收藏/MoA 预设与档案 SOUL；出于安全考虑<strong>不包含</strong>环境变量密钥（密钥仅本机加密保存）。导入时会按会话 ID 去重合并，不会覆盖已有会话。
      </p>

      <div className="divide-y divide-border/40">
        <ListRow
          action={
            <Button disabled={busy !== null} onClick={() => void handleExport()} size="sm" variant="outline">
              {busy === 'export' ? <Loader2 className="size-3.5 animate-spin" /> : <Download className="size-3.5" />}
              导出备份 JSON
            </Button>
          }
          description={`当前可导出的会话 ${status.sessions_total} 个、技能 ${status.skills_total} 个；状态文件 ${status.state_file}`}
          title="导出备份（state + sessions）"
        />
        <ListRow
          action={
            <Button
              disabled={busy !== null}
              onClick={() => {
                inputRef.current?.click()
              }}
              size="sm"
              variant="outline"
            >
              {busy === 'import' ? <Loader2 className="size-3.5 animate-spin" /> : <Upload className="size-3.5" />}
              导入备份 JSON
            </Button>
          }
          description="选择此前导出的 Hermes Reformed 备份文件；配置会合并恢复，会话按 ID 去重导入。"
          title="导入备份"
        />
        <ListRow
          action={
            <Button disabled={migrating || busy !== null} onClick={() => void runMigration()} size="sm" variant="outline">
              <RefreshCw className={migrating ? 'size-3.5 animate-spin' : 'size-3.5'} />
              {migrating ? '迁移中…' : '重跑旧版 Hermes 迁移'}
            </Button>
          }
          description="重新扫描旧版 Hermes 数据目录（sessions/state.db/config.yaml/skills/记忆），已导入的会话不会重复导入。"
          title="旧版 Hermes 数据迁移"
        />
      </div>
      <input accept=".json,application/json" className="hidden" onChange={handleImportFile} ref={inputRef} type="file" />
      {resultText && (
        <p aria-live="polite" className="mt-3 rounded-xl border border-border/70 bg-muted/20 px-3 py-2 text-xs leading-5">
          {resultText}
        </p>
      )}

      <div className="mt-8">
        <SectionHeading
          icon={RefreshCw}
          meta={status.has_marker ? '已迁移' : '无迁移记录'}
          title="迁移状态"
        />
        <div className="divide-y divide-border/40">
          <ListRow description={formatTime(status.last_migrated_at)} title="上次迁移时间" />
          <ListRow
            description={`适配层当前会话 ${status.sessions_total} 个 / 技能 ${status.skills_total} 个`}
            title="当前数据"
          />
          <ListRow description={status.data_dir} title="适配层数据目录" />
        </div>
        {countRows.length > 0 ? (
          <div className="mt-4">
            <div className="mb-1 text-xs font-medium text-muted-foreground">上次迁移计数</div>
            <div className="divide-y divide-border/40 rounded-xl border border-border/70">
              {countRows.map(([key, value]) => (
                <div className="flex items-center justify-between gap-3 px-3 py-2 text-xs" key={key}>
                  <span>{COUNT_LABELS[key] ?? key}</span>
                  <span className="font-mono text-muted-foreground">{typeof value === 'boolean' ? (value ? '是' : '否') : String(value)}</span>
                </div>
              ))}
            </div>
          </div>
        ) : (
          <p className="mt-3 text-xs text-muted-foreground">
            {q ? '没有匹配的迁移计数。' : '尚无迁移计数记录；可点击上方「重跑旧版 Hermes 迁移」检查旧数据。'}
          </p>
        )}
      </div>
    </SettingsContent>
  )
}

import { useEffect, useMemo, useState } from 'react'

import { Button } from '@/components/ui/button'
import { Switch } from '@/components/ui/switch'
import { getSkills, toggleSkill } from '@/hermes'
import { Puzzle, RefreshCw } from '@/lib/icons'
import { notify, notifyError } from '@/store/notifications'
import type { SkillInfo } from '@/types/hermes'

import { asText, includesQuery, prettyName } from './helpers'
import { ErrorState, errorText, ListRow, LoadingState, SectionHeading, SettingsContent } from './primitives'
import type { SearchProps } from './types'

export function PluginsSettings({ query }: SearchProps) {
  const [skills, setSkills] = useState<SkillInfo[] | null>(null)
  const [loadError, setLoadError] = useState<string | null>(null)
  const [savingName, setSavingName] = useState<string | null>(null)
  const [reloadTick, setReloadTick] = useState(0)

  useEffect(() => {
    let cancelled = false

    getSkills()
      .then(next => {
        if (cancelled) return
        setSkills(next)
        setLoadError(null)
      })
      .catch(err => {
        if (!cancelled) setLoadError(errorText(err))
      })

    return () => void (cancelled = true)
  }, [reloadTick])

  const groups = useMemo(() => {
    const q = query.trim().toLowerCase()
    const filtered = (skills ?? [])
      .filter(
        skill =>
          !q || includesQuery(skill.name, q) || includesQuery(skill.description, q) || includesQuery(skill.category, q)
      )
      .sort(
        (a, b) => asText(a.category).localeCompare(asText(b.category)) || asText(a.name).localeCompare(asText(b.name))
      )
    const map = new Map<string, SkillInfo[]>()

    for (const skill of filtered) {
      const category = asText(skill.category) || '其他'
      map.set(category, [...(map.get(category) ?? []), skill])
    }

    return [...map.entries()]
  }, [skills, query])

  async function toggle(skill: SkillInfo, enabled: boolean) {
    setSavingName(skill.name)

    try {
      const result = await toggleSkill(skill.name, enabled)

      if (!result.ok) {
        throw new Error('当前网关模式不支持启停技能')
      }

      setSkills(current => current?.map(s => (s.name === skill.name ? { ...s, enabled } : s)) ?? current)
      notify({
        kind: 'success',
        title: enabled ? '技能已启用' : '技能已停用',
        message: `${skill.name} 将对新会话生效。`
      })
    } catch (err) {
      // 不假成功：开关保持原状态，并把后端原话报出来。
      notifyError(err, `${enabled ? '启用' : '停用'} ${skill.name} 失败`)
    } finally {
      setSavingName(null)
    }
  }

  if (loadError && !skills) {
    return (
      <SettingsContent>
        <ErrorState message={loadError} onRetry={() => setReloadTick(t => t + 1)} title="插件技能加载失败" />
      </SettingsContent>
    )
  }

  if (!skills) {
    return <LoadingState label="正在加载插件技能…" />
  }

  return (
    <SettingsContent>
      <div className="flex flex-wrap items-center justify-between gap-3">
        <SectionHeading
          icon={Puzzle}
          meta={`共 ${skills.length} 个，已启用 ${skills.filter(s => s.enabled).length} 个`}
          title="插件技能"
        />
        <Button onClick={() => setReloadTick(t => t + 1)} size="sm" variant="ghost">
          <RefreshCw className="size-3.5" />
          刷新
        </Button>
      </div>
      {loadError && <p className="mt-1 text-xs text-destructive">刷新失败：{loadError}（下面是上一次数据）</p>}

      {skills.length === 0 ? (
        <div className="mt-4 rounded-xl border border-border/60 bg-muted/20 px-4 py-3 text-sm">
          <div className="font-medium">暂无插件技能</div>
          <p className="mt-1 text-xs leading-5 text-muted-foreground">
            当前没有导入或本地技能。可在「设置 → 关于 → 版本与更新」执行「手动迁移旧数据」导入旧版 Hermes 技能；也可把 SKILL.md 放到 Hermes 数据目录的技能文件夹后重新迁移。这不是加载失败。
          </p>
        </div>
      ) : groups.length === 0 ? (
        <div className="py-3 text-xs text-muted-foreground">没有匹配的技能。</div>
      ) : (
        groups.map(([category, list]) => (
          <div className="mt-4" key={category}>
            <div className="mb-1 text-[0.68rem] font-semibold tracking-[0.12em] text-muted-foreground uppercase">
              {prettyName(category)}
            </div>
            <div className="divide-y divide-border/40">
              {list.map(skill => (
                <ListRow
                  action={
                    <Switch
                      aria-label={`切换技能 ${skill.name}`}
                      checked={skill.enabled}
                      disabled={savingName === skill.name}
                      onCheckedChange={value => void toggle(skill, value)}
                    />
                  }
                  description={asText(skill.description)}
                  key={skill.name}
                  title={skill.name}
                />
              ))}
            </div>
          </div>
        ))
      )}
    </SettingsContent>
  )
}

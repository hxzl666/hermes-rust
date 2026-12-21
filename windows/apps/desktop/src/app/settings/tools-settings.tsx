import { useCallback, useEffect, useMemo, useState } from 'react'

import { Switch } from '@/components/ui/switch'
import { getSkills, getToolsets, toggleSkill, toggleToolset } from '@/hermes'
import { Brain, Wrench } from '@/lib/icons'
import { notify, notifyError } from '@/store/notifications'
import type { SkillInfo, ToolsetInfo } from '@/types/hermes'

import { asText, includesQuery, prettyName, toolNames } from './helpers'
import { ErrorState, errorText, ListRow, LoadingState, Pill, SectionHeading, SettingsContent } from './primitives'
import { ToolsetConfigPanel } from './toolset-config-panel'
import type { SearchProps } from './types'

export function ToolsSettings({
  query,
  embedded = false,
  showSkills = true
}: SearchProps & { embedded?: boolean; showSkills?: boolean }) {
  const [skills, setSkills] = useState<SkillInfo[] | null>(null)
  const [toolsets, setToolsets] = useState<ToolsetInfo[] | null>(null)
  const [loadError, setLoadError] = useState<string | null>(null)
  const [reloadTick, setReloadTick] = useState(0)
  const [savingSkill, setSavingSkill] = useState<string | null>(null)
  const [savingToolset, setSavingToolset] = useState<string | null>(null)
  const [expandedToolset, setExpandedToolset] = useState<string | null>(null)

  useEffect(() => {
    let cancelled = false
    setLoadError(null)
    Promise.all([showSkills ? getSkills() : Promise.resolve([] as SkillInfo[]), getToolsets()])
      .then(([s, t]) => {
        if (cancelled) {
          return
        }

        setSkills(s)
        setToolsets(t)
      })
      .catch(err => {
        if (!cancelled) {
          setLoadError(errorText(err))
        }
      })

    return () => void (cancelled = true)
  }, [reloadTick, showSkills])

  const refreshToolsets = useCallback(() => {
    getToolsets()
      .then(setToolsets)
      .catch(err => notifyError(err, '工具集刷新失败'))
  }, [])

  const filteredSkills = useMemo(() => {
    if (!skills) {
      return []
    }

    const q = query.trim().toLowerCase()

    return skills
      .filter(s => !q || includesQuery(s.name, q) || includesQuery(s.description, q) || includesQuery(s.category, q))
      .sort(
        (a, b) => asText(a.category).localeCompare(asText(b.category)) || asText(a.name).localeCompare(asText(b.name))
      )
  }, [query, skills])

  const filteredToolsets = useMemo(() => {
    if (!toolsets) {
      return []
    }

    const q = query.trim().toLowerCase()

    return toolsets
      .filter(t => {
        if (!q) {
          return true
        }

        return (
          includesQuery(t.name, q) ||
          includesQuery(t.label, q) ||
          includesQuery(t.description, q) ||
          toolNames(t).some(n => includesQuery(n, q))
        )
      })
      .sort((a, b) => asText(a.label || a.name).localeCompare(asText(b.label || b.name)))
  }, [query, toolsets])

  const skillGroups = useMemo(() => {
    const groups = new Map<string, SkillInfo[]>()

    for (const skill of filteredSkills) {
      const cat = asText(skill.category) || 'other'
      groups.set(cat, [...(groups.get(cat) ?? []), skill])
    }

    return Array.from(groups).sort(([a], [b]) => a.localeCompare(b))
  }, [filteredSkills])

  async function handleToggleSkill(skill: SkillInfo, enabled: boolean) {
    setSavingSkill(skill.name)

    try {
      const result = await toggleSkill(skill.name, enabled)

      if (!result.ok) {
        throw new Error('后端拒绝了这次切换')
      }

      setSkills(c => c?.map(s => (s.name === skill.name ? { ...s, enabled } : s)) ?? c)
      notify({
        kind: 'success',
        title: enabled ? '技能已启用' : '技能已停用',
        message: `${skill.name} 将对新会话生效。`
      })
    } catch (err) {
      notifyError(err, `更新 ${skill.name} 失败`)
    } finally {
      setSavingSkill(null)
    }
  }

  async function handleToggleToolset(toolset: ToolsetInfo, enabled: boolean) {
    setSavingToolset(toolset.name)

    try {
      const result = await toggleToolset(toolset.name, enabled)

      if (!result.ok) {
        throw new Error('后端拒绝了这次切换')
      }

      setToolsets(c => c?.map(t => (t.name === toolset.name ? { ...t, enabled, available: enabled } : t)) ?? c)
      notify({
        kind: 'success',
        title: enabled ? '工具集已启用' : '工具集已停用',
        message: `${asText(toolset.label || toolset.name)} 将对新会话生效。`
      })
    } catch (err) {
      notifyError(err, `更新 ${asText(toolset.label || toolset.name)} 失败`)
    } finally {
      setSavingToolset(null)
    }
  }

  if (loadError) {
    const errorBody = <ErrorState message={loadError} onRetry={() => setReloadTick(t => t + 1)} title="工具加载失败" />

    return embedded ? errorBody : <SettingsContent>{errorBody}</SettingsContent>
  }

  if (!skills || !toolsets) {
    return embedded ? (
      <div className="py-3 text-xs text-muted-foreground">正在加载工具…</div>
    ) : (
      <LoadingState label="正在加载技能与工具…" />
    )
  }

  const body = (
    <>
      {showSkills && (
        <div className="mb-6">
          <SectionHeading
            icon={Brain}
            meta={`已启用 ${filteredSkills.filter(s => s.enabled).length} 个`}
            title="技能"
          />
          {skillGroups.map(([category, list]) => (
            <div className="mt-4 first:mt-0" key={category}>
              <div className="mb-1 text-[0.68rem] font-semibold uppercase tracking-[0.12em] text-muted-foreground">
                {prettyName(category)}
              </div>
              <div className="divide-y divide-border/40">
                {list.map(skill => (
                  <ListRow
                    action={
                      <Switch
                        checked={skill.enabled}
                        disabled={savingSkill === skill.name}
                        onCheckedChange={c => void handleToggleSkill(skill, c)}
                      />
                    }
                    description={asText(skill.description)}
                    key={asText(skill.name)}
                    title={asText(skill.name)}
                  />
                ))}
              </div>
            </div>
          ))}
          {filteredSkills.length === 0 && <div className="py-2 text-xs text-muted-foreground">暂无技能。</div>}
        </div>
      )}

      <div className="mb-6">
        <SectionHeading
          icon={Wrench}
          meta={`已启用 ${filteredToolsets.filter(t => t.enabled).length} 个`}
          title="工具集"
        />
        {filteredToolsets.length === 0 && (
          <div className="py-2 text-xs text-muted-foreground">
            {query.trim() ? '没有匹配的工具集。' : '当前网关模式没有提供工具集。'}
          </div>
        )}
        <div className="divide-y divide-border/40">
          {filteredToolsets.map(toolset => {
            const tools = toolNames(toolset)
            const label = asText(toolset.label || toolset.name)
            const expanded = expandedToolset === toolset.name

            return (
              <ListRow
                action={
                  <div className="flex shrink-0 items-center gap-1.5">
                    <button
                      aria-expanded={expanded}
                      aria-label={`配置 ${label}`}
                      className="cursor-pointer rounded-full outline-none focus-visible:ring-2 focus-visible:ring-ring/50"
                      onClick={() => setExpandedToolset(c => (c === toolset.name ? null : toolset.name))}
                      type="button"
                    >
                      <Pill tone={toolset.configured ? 'primary' : 'muted'}>
                        {toolset.configured ? '已配置' : '需密钥'}
                      </Pill>
                    </button>
                    <Switch
                      aria-label={`切换 ${label} 工具集`}
                      checked={toolset.enabled}
                      disabled={savingToolset === toolset.name}
                      onCheckedChange={c => void handleToggleToolset(toolset, c)}
                    />
                  </div>
                }
                below={
                  <>
                    {tools.length > 0 && (
                      <div className="mt-3 flex flex-wrap gap-1">
                        {tools.slice(0, 10).map(t => (
                          <span
                            className="rounded-md bg-muted px-1.5 py-0.5 font-mono text-[0.64rem] text-muted-foreground"
                            key={t}
                          >
                            {t}
                          </span>
                        ))}
                        {tools.length > 10 && (
                          <span className="rounded-md bg-muted px-1.5 py-0.5 text-[0.64rem] text-muted-foreground">
                            +{tools.length - 10} 个
                          </span>
                        )}
                      </div>
                    )}
                    {expanded && <ToolsetConfigPanel onConfiguredChange={refreshToolsets} toolset={toolset.name} />}
                  </>
                }
                description={asText(toolset.description)}
                key={asText(toolset.name) || label}
                title={label}
              />
            )
          })}
        </div>
      </div>
    </>
  )

  return embedded ? <div>{body}</div> : <SettingsContent>{body}</SettingsContent>
}

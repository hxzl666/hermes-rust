import { useEffect, useMemo, useState } from 'react'

import { Button } from '@/components/ui/button'
import { getUsageAnalytics, type AnalyticsResponse } from '@/hermes'
import { BarChart3, RefreshCw } from '@/lib/icons'
import { cn } from '@/lib/utils'

import { ErrorState, errorText, LoadingState, SectionHeading, SettingsContent } from './primitives'
import type { SearchProps } from './types'

const PERIODS = [
  { days: 7, label: '近 7 天' },
  { days: 30, label: '近 30 天' },
  { days: 90, label: '近 90 天' }
] as const

function fmt(value: null | number | undefined): string {
  return typeof value === 'number' && Number.isFinite(value) ? value.toLocaleString('zh-CN') : '—'
}

function hitRate(cached: number, input: number): string {
  if (!input) return '—'
  const rate = Math.min(100, (cached / Math.max(input, cached)) * 100)
  return `${rate.toFixed(1)}%`
}

function StatCard({ label, value, hint }: { label: string; value: string; hint?: string }) {
  return (
    <div className="rounded-xl border border-(--ui-stroke-tertiary) bg-(--ui-bg-quinary) p-3">
      <div className="text-xs text-muted-foreground">{label}</div>
      <div className="mt-1 text-lg font-semibold tabular-nums">{value}</div>
      {hint && <div className="mt-0.5 text-xs text-muted-foreground">{hint}</div>}
    </div>
  )
}

export function BillingSettings({ query }: SearchProps) {
  const [days, setDays] = useState<number>(30)
  const [data, setData] = useState<AnalyticsResponse | null>(null)
  const [loadError, setLoadError] = useState<string | null>(null)
  const [reloadTick, setReloadTick] = useState(0)

  useEffect(() => {
    let cancelled = false

    getUsageAnalytics(days)
      .then(next => {
        if (cancelled) return
        setData(next)
        setLoadError(null)
      })
      .catch(err => {
        if (!cancelled) setLoadError(errorText(err))
      })

    return () => void (cancelled = true)
  }, [days, reloadTick])

  const models = useMemo(() => {
    const q = query.trim().toLowerCase()
    return [...(data?.by_model ?? [])]
      .filter(m => !q || m.model.toLowerCase().includes(q))
      .sort((a, b) => b.input_tokens + b.output_tokens - (a.input_tokens + a.output_tokens))
  }, [data, query])

  const daily = useMemo(() => [...(data?.daily ?? [])].sort((a, b) => b.day.localeCompare(a.day)), [data])
  const maxDaily = Math.max(1, ...daily.map(d => d.input_tokens + d.output_tokens))

  if (loadError && !data) {
    return (
      <SettingsContent>
        <ErrorState message={loadError} onRetry={() => setReloadTick(t => t + 1)} title="用量数据加载失败" />
      </SettingsContent>
    )
  }

  if (!data) {
    return <LoadingState label="正在加载用量统计…" />
  }

  const totals = data.totals
  const totalInput = totals.total_input ?? 0
  const totalCached = totals.total_cache_read ?? 0
  const cost = Math.max(totals.total_estimated_cost || 0, totals.total_actual_cost || 0)

  return (
    <SettingsContent>
      <div className="flex flex-wrap items-center justify-between gap-3">
        <SectionHeading icon={BarChart3} title="账单与用量" />
        <div className="flex items-center gap-1.5">
          {PERIODS.map(period => (
            <Button
              key={period.days}
              onClick={() => setDays(period.days)}
              size="sm"
              variant={days === period.days ? 'default' : 'outline'}
            >
              {period.label}
            </Button>
          ))}
          <Button onClick={() => setReloadTick(t => t + 1)} size="sm" title="刷新" variant="ghost">
            <RefreshCw className="size-3.5" />
            刷新
          </Button>
        </div>
      </div>
      <p className="mt-1 text-xs text-muted-foreground">
        数据来自本机记录的每轮请求用量（网关返回的 usage），按会话最后活跃时间归入周期。
      </p>
      {loadError && <p className="mt-2 text-xs text-destructive">刷新失败：{loadError}（下面是上一次数据）</p>}

      <div className="mt-4 grid gap-2 sm:grid-cols-2 lg:grid-cols-4">
        <StatCard hint={`缓存读取 ${fmt(totalCached)}`} label="输入 tokens" value={fmt(totals.total_input)} />
        <StatCard hint={`推理 ${fmt(totals.total_reasoning)}`} label="输出 tokens" value={fmt(totals.total_output)} />
        <StatCard
          hint={`${fmt(totalCached)} / ${fmt(totalInput)} 输入命中缓存`}
          label="缓存命中率"
          value={hitRate(totalCached, totalInput)}
        />
        <StatCard hint={`${fmt(totals.total_sessions)} 个会话`} label="API 调用" value={fmt(totals.total_api_calls)} />
      </div>

      <div className="mt-3 rounded-xl border border-(--ui-stroke-tertiary) bg-(--ui-bg-quinary) p-3 text-sm">
        <span className="text-muted-foreground">费用：</span>
        {cost > 0 ? (
          <span className="font-medium tabular-nums">${cost.toFixed(4)}</span>
        ) : (
          <span>网关未提供计价信息，无法计算金额；以上 token 用量为真实统计。</span>
        )}
      </div>

      <div className="mt-6">
        <SectionHeading icon={BarChart3} meta={`${models.length} 个模型`} title="按模型" />
        {models.length === 0 ? (
          <div className="py-2 text-xs text-muted-foreground">
            {query.trim() ? '没有匹配的模型。' : '该周期内还没有用量记录，发一条消息后再来看。'}
          </div>
        ) : (
          <div className="overflow-x-auto">
            <table className="w-full text-left text-xs tabular-nums">
              <thead>
                <tr className="text-muted-foreground">
                  <th className="py-1.5 pr-3 font-medium">模型</th>
                  <th className="py-1.5 pr-3 font-medium">输入</th>
                  <th className="py-1.5 pr-3 font-medium">输出</th>
                  <th className="py-1.5 pr-3 font-medium">缓存命中</th>
                  <th className="py-1.5 pr-3 font-medium">调用</th>
                  <th className="py-1.5 font-medium">会话</th>
                </tr>
              </thead>
              <tbody>
                {models.map(m => (
                  <tr className="border-t border-border/40" key={m.model}>
                    <td className="max-w-56 truncate py-1.5 pr-3 font-mono" title={m.model}>
                      {m.model}
                    </td>
                    <td className="py-1.5 pr-3">{fmt(m.input_tokens)}</td>
                    <td className="py-1.5 pr-3">{fmt(m.output_tokens)}</td>
                    <td className="py-1.5 pr-3">
                      {hitRate(m.cache_read_tokens ?? 0, m.input_tokens)}
                      <span className="text-muted-foreground">（{fmt(m.cache_read_tokens ?? 0)}）</span>
                    </td>
                    <td className="py-1.5 pr-3">{fmt(m.api_calls)}</td>
                    <td className="py-1.5">{fmt(m.sessions)}</td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        )}
      </div>

      <div className="mt-6">
        <SectionHeading icon={BarChart3} meta={`${daily.length} 天有记录`} title="按日" />
        {daily.length === 0 ? (
          <div className="py-2 text-xs text-muted-foreground">该周期内还没有用量记录。</div>
        ) : (
          <div className="grid gap-1.5">
            {daily.map(d => (
              <div className="grid grid-cols-[6.5rem_minmax(0,1fr)_auto] items-center gap-3 text-xs" key={d.day}>
                <span className="tabular-nums text-muted-foreground">{d.day}</span>
                <span className="h-2 overflow-hidden rounded-full bg-muted">
                  <span
                    className={cn('block h-full rounded-full bg-primary/70')}
                    style={{ width: `${Math.max(2, ((d.input_tokens + d.output_tokens) / maxDaily) * 100)}%` }}
                  />
                </span>
                <span className="tabular-nums text-muted-foreground">
                  入 {fmt(d.input_tokens)} · 出 {fmt(d.output_tokens)} · 缓存{' '}
                  {hitRate(d.cache_read_tokens, d.input_tokens)} · {fmt(d.api_calls)} 次调用
                </span>
              </div>
            ))}
          </div>
        )}
      </div>
    </SettingsContent>
  )
}

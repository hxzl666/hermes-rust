import { useEffect, useMemo, useState } from 'react'

import { Button } from '@/components/ui/button'
import { getGlobalModelOptions, setGlobalModel, type ModelOptionsResponse } from '@/hermes'
import { Check, Globe, KeyRound, Loader2, RefreshCw, Sparkles, Wrench } from '@/lib/icons'
import { notify, notifyError } from '@/store/notifications'

import { ConfigSettings } from './config-settings'
import { ErrorState, errorText, ListRow, LoadingState, Pill, SectionHeading, SettingsContent } from './primitives'
import type { SearchProps, SettingsView } from './types'

interface GatewayEntry {
  remoteUrl: string
  remoteTokenSet: boolean
  remoteTokenPreview: string | null
}

export function ProvidersSettings({
  query,
  onConfigSaved,
  onNavigate
}: SearchProps & {
  onConfigSaved?: () => void
  onNavigate: (view: SettingsView) => void
}) {
  const [options, setOptions] = useState<ModelOptionsResponse | null>(null)
  const [gatewayEntry, setGatewayEntry] = useState<GatewayEntry | null>(null)
  const [loadError, setLoadError] = useState<string | null>(null)
  const [savingModel, setSavingModel] = useState<string | null>(null)
  const [reloadTick, setReloadTick] = useState(0)

  useEffect(() => {
    let cancelled = false

    getGlobalModelOptions()
      .then(next => {
        if (cancelled) return
        setOptions(next)
        setLoadError(null)
      })
      .catch(err => {
        if (!cancelled) setLoadError(errorText(err))
      })

    window.hermesDesktop
      ?.getConnectionConfig?.()
      .then(config => {
        if (!cancelled) {
          setGatewayEntry({
            remoteUrl: config.remoteUrl,
            remoteTokenSet: config.remoteTokenSet,
            remoteTokenPreview: config.remoteTokenPreview
          })
        }
      })
      .catch(() => undefined)

    return () => void (cancelled = true)
  }, [reloadTick])

  const providers = useMemo(() => {
    const q = query.trim().toLowerCase()
    return (options?.providers ?? []).map(provider => ({
      ...provider,
      models: (provider.models ?? []).filter(model => !q || model.toLowerCase().includes(q))
    }))
  }, [options, query])

  async function chooseModel(providerSlug: string, model: string) {
    setSavingModel(model)

    try {
      const result = await setGlobalModel(providerSlug, model)

      if (!result.ok) {
        throw new Error('后端拒绝了这次切换')
      }

      setOptions(current => (current ? { ...current, model: result.model, provider: result.provider } : current))
      onConfigSaved?.()
      notify({ kind: 'success', title: '主模型已切换', message: `当前主模型：${result.model}` })
    } catch (err) {
      notifyError(err, `切换到 ${model} 失败`)
    } finally {
      setSavingModel(null)
    }
  }

  if (loadError && !options) {
    return (
      <SettingsContent>
        <ErrorState message={loadError} onRetry={() => setReloadTick(t => t + 1)} title="模型列表加载失败" />
      </SettingsContent>
    )
  }

  if (!options) {
    return <LoadingState label="正在加载模型列表…" />
  }

  const currentModel = options.model ?? ''

  return (
    <SettingsContent>
      <div className="flex flex-wrap items-center justify-between gap-3">
        <SectionHeading
          icon={Sparkles}
          meta={currentModel ? `当前主模型 ${currentModel}` : '尚未选择主模型'}
          title="提供方与模型"
        />
        <Button onClick={() => setReloadTick(t => t + 1)} size="sm" variant="ghost">
          <RefreshCw className="size-3.5" />
          刷新模型列表
        </Button>
      </div>
      {loadError && <p className="mt-1 text-xs text-destructive">刷新失败：{loadError}（下面是上一次数据）</p>}

      {providers.map(provider => (
        <div className="mt-4" key={provider.slug}>
          <div className="mb-1 flex flex-wrap items-center gap-2 text-sm font-medium">
            <span>{provider.name}</span>
            {provider.is_current && <Pill tone="primary">当前提供方</Pill>}
            <Pill>{provider.total_models ?? provider.models.length} 个模型</Pill>
          </div>
          {provider.warning && (
            <div className="mb-2 rounded-xl border border-destructive/30 bg-destructive/5 px-3 py-2 text-xs text-destructive">
              模型列表获取失败：{provider.warning}
              。请到「网关」页检查地址与令牌，保存并重连后再刷新。
            </div>
          )}
          {provider.models.length === 0 ? (
            <div className="py-2 text-xs text-muted-foreground">
              {query.trim() ? '没有匹配的模型。' : '网关没有返回模型。先到「网关」页填写地址并保存重连。'}
            </div>
          ) : (
            <div className="divide-y divide-border/40">
              {provider.models.map(model => {
                const isCurrent = model === currentModel && (options.provider ?? provider.slug) === provider.slug
                const unavailable = provider.unavailable_models?.includes(model)

                return (
                  <ListRow
                    action={
                      isCurrent ? (
                        <Pill tone="primary">
                          <Check className="size-3" />
                          主模型
                        </Pill>
                      ) : (
                        <Button
                          disabled={savingModel !== null || unavailable}
                          onClick={() => void chooseModel(provider.slug, model)}
                          size="sm"
                          variant="outline"
                        >
                          {savingModel === model && <Loader2 className="size-3.5 animate-spin" />}
                          {unavailable ? '当前套餐不可用' : '设为主模型'}
                        </Button>
                      )
                    }
                    key={model}
                    title={<span className="font-mono text-[0.8125rem]">{model}</span>}
                  />
                )
              })}
            </div>
          )}
        </div>
      ))}

      <div className="mt-8">
        <SectionHeading icon={Globe} title="连接入口" />
        <div className="divide-y divide-border/40">
          <ListRow
            action={
              <Button onClick={() => onNavigate('gateway')} size="sm" variant="outline">
                打开网关设置
              </Button>
            }
            description={
              gatewayEntry?.remoteUrl
                ? `当前网关地址：${gatewayEntry.remoteUrl}${gatewayEntry.remoteTokenSet ? `（令牌已保存 ${gatewayEntry.remoteTokenPreview ?? ''}）` : '（未保存令牌）'}`
                : '尚未配置网关地址，模型列表与聊天都依赖它。'
            }
            title="网关地址与令牌"
          />
          <ListRow
            action={
              <Button onClick={() => onNavigate('tools-keys')} size="sm" variant="outline">
                <KeyRound className="size-3.5" />
                打开工具与密钥
              </Button>
            }
            description="各服务商与工具的 API 密钥在「工具与密钥」页管理。"
            title="API 密钥"
          />
        </div>
      </div>

      <div className="mt-8">
        <ConfigSettings
          activeSectionId="model"
          embedded
          heading={{ icon: Sparkles, title: '模型参数' }}
          onConfigSaved={onConfigSaved}
          query={query}
        />
      </div>

      <div className="mt-8">
        <ConfigSettings
          activeSectionId="advanced"
          embedded
          heading={{ icon: Wrench, title: '智能体与推理' }}
          onConfigSaved={onConfigSaved}
          query={query}
        />
      </div>
    </SettingsContent>
  )
}

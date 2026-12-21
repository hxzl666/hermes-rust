import { useEffect, useMemo, useState } from 'react'

import { Button } from '@/components/ui/button'
import { Codicon } from '@/components/ui/codicon'
import { Input } from '@/components/ui/input'
import {
  deleteCustomModel,
  refreshModelOptions,
  saveCustomModel,
  setModelFavorite,
  setMoaPreset
} from '@/hermes'
import { Check, Pencil, Plus, RefreshCw, Trash2 } from '@/lib/icons'
import { MODEL_CHAIN } from '@/lib/model-picker-options'
import {
  deriveModelBadge,
  filterModelOptions,
  prettifyModelName,
  sortModelsFavoritesFirst
} from '@/lib/model-picker-ui'
import { cn } from '@/lib/utils'
import { notify, notifyError } from '@/store/notifications'

import type { ChatBarState, CustomModelOption, QuickModelOption } from './types'

const FALLBACK_PROVIDER = 'reformed'
const FALLBACK_PROVIDER_NAME = 'Reformed 网关'
const SEP = '\u0000'

function optionKey(option: { provider: string; model: string }) {
  return `${option.provider}${SEP}${option.model}`
}

export function ComposerModelPicker({
  disabled,
  modelState,
  onModelsChanged,
  onSelect
}: {
  disabled?: boolean
  modelState: ChatBarState['model']
  onModelsChanged?: () => void
  onSelect?: (selection: { model: string; persistGlobal: boolean; provider: string }) => void
}) {
  const currentModel = String(modelState.model || '').trim()
  const currentProvider = String(modelState.provider || '').trim()
  const [open, setOpen] = useState(false)
  const [search, setSearch] = useState('')
  const [favorites, setFavorites] = useState<string[]>(() => (Array.isArray(modelState.favorites) ? modelState.favorites : []))
  const [customModels, setCustomModels] = useState<CustomModelOption[]>(() =>
    Array.isArray(modelState.customModels) ? modelState.customModels : []
  )
  const [moaPreset, setMoaPresetState] = useState(() => modelState.moa?.preset ?? '')
  const [busy, setBusy] = useState(false)
  const [dialog, setDialog] = useState<'add' | 'edit' | null>(null)
  const [formId, setFormId] = useState('')
  const [formName, setFormName] = useState('')
  const [editNames, setEditNames] = useState<Record<string, string>>({})

  useEffect(() => {
    setFavorites(Array.isArray(modelState.favorites) ? modelState.favorites : [])
  }, [modelState.favorites])

  useEffect(() => {
    setCustomModels(Array.isArray(modelState.customModels) ? modelState.customModels : [])
  }, [modelState.customModels])

  useEffect(() => {
    setMoaPresetState(modelState.moa?.preset ?? '')
  }, [modelState.moa?.preset])

  const customById = useMemo(() => new Map(customModels.map(item => [item.id, item.name])), [customModels])

  const options = useMemo(() => {
    const quick: QuickModelOption[] = Array.isArray(modelState.quickModels) ? modelState.quickModels : []
    const fallback: QuickModelOption[] = MODEL_CHAIN.map(model => ({
      provider: FALLBACK_PROVIDER,
      providerName: modelState.providerName || FALLBACK_PROVIDER_NAME,
      model
    }))
    const base = quick.length ? quick : fallback
    const out: QuickModelOption[] = []
    const seen = new Set<string>()
    const push = (option: QuickModelOption) => {
      if (!option.model) return
      const key = optionKey(option)
      if (seen.has(key)) return
      seen.add(key)
      out.push(option)
    }
    if (currentModel) {
      push({
        provider: currentProvider || base[0]?.provider || FALLBACK_PROVIDER,
        providerName: base.find(o => o.provider === currentProvider)?.providerName || modelState.providerName || FALLBACK_PROVIDER_NAME,
        model: currentModel
      })
    }
    for (const option of base) push(option)
    for (const custom of customModels) {
      push({
        provider: currentProvider || FALLBACK_PROVIDER,
        providerName: modelState.providerName || FALLBACK_PROVIDER_NAME,
        model: custom.id
      })
    }
    if (!currentModel && out.length === 0) {
      for (const option of fallback) push(option)
    }
    return out
  }, [currentModel, currentProvider, customModels, modelState.providerName, modelState.quickModels])

  const rows = useMemo(() => {
    const withDisplay = options.map(option => ({
      ...option,
      displayName: customById.get(option.model) || prettifyModelName(option.model),
      badge: deriveModelBadge(option.model)
    }))
    const sorted = sortModelsFavoritesFirst(withDisplay, favorites)
    return filterModelOptions(sorted, search)
  }, [customById, favorites, options, search])

  const providerHeading = String(modelState.providerName || rows[0]?.providerName || FALLBACK_PROVIDER_NAME).toUpperCase()
  const moaPresets = modelState.moa?.presets ?? []

  async function toggleFavorite(model: string) {
    const nextFavorite = !favorites.includes(model)
    setFavorites(current => (nextFavorite ? [...current, model] : current.filter(item => item !== model)))
    try {
      const result = await setModelFavorite(model, nextFavorite)
      if (!result.ok) throw new Error(result.error || '收藏失败')
      setFavorites(result.favorites ?? (nextFavorite ? [...favorites, model] : favorites.filter(item => item !== model)))
      onModelsChanged?.()
    } catch (err) {
      setFavorites(current => (nextFavorite ? current.filter(item => item !== model) : [...current, model]))
      notifyError(err, '更新收藏失败')
    }
  }

  async function selectMoa(presetId: string) {
    const next = moaPreset === presetId ? '' : presetId
    const previous = moaPreset
    setMoaPresetState(next)
    try {
      const result = await setMoaPreset(next)
      if (!result.ok) throw new Error(result.error || 'MoA 预设保存失败')
      setMoaPresetState(result.moa?.preset ?? next)
      notify({ kind: 'success', title: 'MoA 预设', message: next ? `已启用 ${presetId}` : '已关闭 MoA 预设' })
      onModelsChanged?.()
    } catch (err) {
      setMoaPresetState(previous)
      notifyError(err, 'MoA 预设保存失败')
    }
  }

  async function refreshModels() {
    if (busy) return
    setBusy(true)
    try {
      const result = await refreshModelOptions()
      notify({
        kind: 'success',
        title: '模型列表已刷新',
        message: result.refresh_error ? `刷新型网关失败：${result.refresh_error}` : `共 ${result.providers?.[0]?.models?.length ?? 0} 个模型`
      })
      onModelsChanged?.()
    } catch (err) {
      notifyError(err, '刷新模型失败')
    } finally {
      setBusy(false)
    }
  }

  async function submitCustom() {
    const id = formId.trim()
    const name = formName.trim()
    if (!id) return
    setBusy(true)
    try {
      const result = await saveCustomModel(id, name)
      if (!result.ok) throw new Error(result.error || '保存自定义模型失败')
      setCustomModels(result.custom_models ?? [])
      setDialog(null)
      setFormId('')
      setFormName('')
      notify({ kind: 'success', title: '自定义模型已保存', message: id })
      onModelsChanged?.()
    } catch (err) {
      notifyError(err, '保存自定义模型失败')
    } finally {
      setBusy(false)
    }
  }

  async function removeCustom(id: string) {
    setBusy(true)
    try {
      const result = await deleteCustomModel(id)
      if (!result.ok) throw new Error(result.error || '删除自定义模型失败')
      setCustomModels(result.custom_models ?? [])
      if (Array.isArray(result.favorites)) setFavorites(result.favorites)
      notify({ kind: 'success', title: '自定义模型已删除', message: id })
      onModelsChanged?.()
    } catch (err) {
      notifyError(err, '删除自定义模型失败')
    } finally {
      setBusy(false)
    }
  }

  async function saveEdited(id: string) {
    const name = (editNames[id] ?? customById.get(id) ?? id).trim()
    setBusy(true)
    try {
      const result = await saveCustomModel(id, name)
      if (!result.ok) throw new Error(result.error || '保存自定义模型失败')
      setCustomModels(result.custom_models ?? [])
      notify({ kind: 'success', title: '自定义模型已更新', message: id })
      onModelsChanged?.()
    } catch (err) {
      notifyError(err, '保存自定义模型失败')
    } finally {
      setBusy(false)
    }
  }

  useEffect(() => {
    if (dialog === 'edit') {
      setEditNames(Object.fromEntries(customModels.map(item => [item.id, item.name])))
    }
  }, [customModels, dialog])

  const currentDisplay = customById.get(currentModel) || prettifyModelName(currentModel) || '选择模型'

  return (
    <div className="relative flex min-w-0 items-center" data-testid="composer-model-picker">
      <button
        aria-expanded={open}
        aria-haspopup="menu"
        aria-label="选择模型"
        className={cn(
          'flex h-(--composer-control-size) min-w-0 max-w-[13rem] cursor-pointer items-center gap-1 rounded-md border border-transparent px-1.5 text-(--ui-text-secondary) hover:border-(--ui-stroke-tertiary) hover:bg-(--chrome-action-hover) hover:text-foreground',
          (disabled || !onSelect) && 'cursor-not-allowed opacity-60'
        )}
        disabled={disabled || !onSelect}
        onClick={() => setOpen(value => !value)}
        title={currentModel ? `切换模型 · ${currentProvider ? `${currentProvider}：` : ''}${currentModel}` : '选择模型'}
        type="button"
      >
        <span className="min-w-0 truncate text-[0.72rem]">{currentDisplay}</span>
        <Codicon className="shrink-0 text-(--ui-text-tertiary)" name="chevron-down" size="0.75rem" />
      </button>

      {open && (
        <div
          aria-label="模型列表"
          className="absolute right-0 bottom-full z-50 mb-2 w-[19rem] max-w-[calc(100vw-2rem)] rounded-xl border border-(--ui-stroke-secondary) bg-(--ui-chat-bubble-background) shadow-md"
          role="menu"
        >
          <div className="border-b border-border/60 p-2">
            <Input
              aria-label="搜索模型"
              autoFocus
              className="h-8 border-0 bg-transparent px-1 text-[0.8125rem] shadow-none focus-visible:ring-0"
              onChange={event => setSearch(event.target.value)}
              placeholder="搜索模型"
              value={search}
            />
          </div>

          <div className="max-h-72 overflow-y-auto p-1.5">
            <div className="px-1.5 py-1 text-[0.65rem] font-semibold tracking-wide text-muted-foreground">{providerHeading}</div>
            {rows.length === 0 ? (
              <div className="px-2 py-3 text-xs text-muted-foreground">未找到模型。</div>
            ) : (
              rows.map(option => {
                const active =
                  option.model === currentModel && (!currentProvider || option.provider === currentProvider)
                const isFavorite = favorites.includes(option.model)
                return (
                  <div
                    className={cn(
                      'group flex items-center gap-1 rounded-lg px-1 py-1 transition hover:bg-(--chrome-action-hover)',
                      active && 'bg-primary/10'
                    )}
                    key={optionKey(option)}
                  >
                    <button
                      aria-label={isFavorite ? `取消收藏 ${option.model}` : `收藏 ${option.model}`}
                      aria-pressed={isFavorite}
                      className={cn(
                        'grid size-6 shrink-0 place-items-center rounded-md text-sm leading-none hover:bg-(--chrome-action-hover)',
                        isFavorite ? 'text-amber-500' : 'text-muted-foreground/70'
                      )}
                      onClick={() => void toggleFavorite(option.model)}
                      type="button"
                    >
                      {isFavorite ? '★' : '☆'}
                    </button>
                    <button
                      aria-label={`选择模型 ${option.model}`}
                      className="flex min-w-0 flex-1 items-center gap-1.5 rounded-md px-1 py-1 text-left"
                      onClick={() => {
                        onSelect?.({ provider: option.provider, model: option.model, persistGlobal: true })
                        setOpen(false)
                      }}
                      type="button"
                    >
                      <span className="min-w-0 flex-1 truncate text-[0.8125rem]">{option.displayName}</span>
                      {option.badge && (
                        <span className="shrink-0 rounded bg-muted px-1 py-0.5 text-[0.58rem] font-semibold tracking-wide text-muted-foreground">
                          {option.badge}
                        </span>
                      )}
                      {active && <Check className="size-3.5 shrink-0 text-primary" />}
                      <Codicon className="shrink-0 text-(--ui-text-tertiary)" name="chevron-right" size="0.75rem" />
                    </button>
                  </div>
                )
              })
            )}
          </div>

          {moaPresets.length > 0 && (
            <>
              <div className="mx-2 h-px bg-border/60" />
              <div className="p-1.5">
                <div className="px-1.5 py-1 text-[0.65rem] font-semibold tracking-wide text-muted-foreground">MOA PRESETS</div>
                {moaPresets.map(preset => {
                  const active = moaPreset === preset.id
                  return (
                    <button
                      aria-label={preset.label}
                      aria-pressed={active}
                      className={cn(
                        'flex w-full items-center justify-between gap-2 rounded-lg px-2 py-1.5 text-left text-[0.8125rem] hover:bg-(--chrome-action-hover)',
                        active && 'bg-primary/10'
                      )}
                      key={preset.id}
                      onClick={() => void selectMoa(preset.id)}
                      type="button"
                    >
                      <span className="truncate">{preset.label}</span>
                      {active && <Check className="size-3.5 shrink-0 text-primary" />}
                    </button>
                  )
                })}
              </div>
            </>
          )}

          <div className="mx-2 h-px bg-border/60" />
          <div className="grid gap-0.5 p-1.5">
            <button
              className="flex w-full items-center gap-2 rounded-lg px-2 py-1.5 text-left text-[0.8125rem] hover:bg-(--chrome-action-hover)"
              disabled={busy}
              onClick={() => void refreshModels()}
              type="button"
            >
              <RefreshCw className={cn('size-3.5 text-muted-foreground', busy && 'animate-spin')} />
              刷新模型
            </button>
            <button
              className="flex w-full items-center gap-2 rounded-lg px-2 py-1.5 text-left text-[0.8125rem] hover:bg-(--chrome-action-hover)"
              onClick={() => {
                setDialog('add')
                setOpen(false)
              }}
              type="button"
            >
              <Plus className="size-3.5 text-muted-foreground" />
              添加自定义模型...
            </button>
            <button
              className="flex w-full items-center gap-2 rounded-lg px-2 py-1.5 text-left text-[0.8125rem] hover:bg-(--chrome-action-hover)"
              onClick={() => {
                setDialog('edit')
                setOpen(false)
              }}
              type="button"
            >
              <Pencil className="size-3.5 text-muted-foreground" />
              编辑模型...
            </button>
          </div>
        </div>
      )}

      {dialog && (
        <div className="fixed inset-0 z-[130] grid place-items-center bg-black/20 p-4" role="presentation">
          <div
            aria-label={dialog === 'add' ? '添加自定义模型' : '编辑模型'}
            className="w-full max-w-md rounded-xl border border-(--ui-stroke-secondary) bg-(--ui-chat-bubble-background) p-4 shadow-md"
            role="dialog"
          >
            <div className="text-sm font-medium">{dialog === 'add' ? '添加自定义模型' : '编辑模型'}</div>
            {dialog === 'add' ? (
              <div className="mt-3 grid gap-2">
                <Input
                  aria-label="模型 ID"
                  className="h-8 font-mono text-xs"
                  onChange={event => setFormId(event.target.value)}
                  placeholder="模型 ID（如 my-model）"
                  value={formId}
                />
                <Input
                  aria-label="显示名称"
                  className="h-8 text-xs"
                  onChange={event => setFormName(event.target.value)}
                  placeholder="显示名称（可选）"
                  value={formName}
                />
                <div className="mt-1 flex justify-end gap-2">
                  <Button onClick={() => setDialog(null)} size="sm" variant="outline">
                    取消
                  </Button>
                  <Button disabled={!formId.trim() || busy} onClick={() => void submitCustom()} size="sm">
                    保存
                  </Button>
                </div>
              </div>
            ) : (
              <div className="mt-3 grid gap-3">
                <div className="grid gap-1.5">
                  <div className="text-xs font-medium text-muted-foreground">自定义模型</div>
                  {customModels.length === 0 ? (
                    <div className="text-xs text-muted-foreground">还没有自定义模型。</div>
                  ) : (
                    customModels.map(item => (
                      <div className="flex items-center gap-1.5" key={item.id}>
                        <span className="min-w-0 max-w-32 truncate font-mono text-[0.7rem] text-muted-foreground">{item.id}</span>
                        <Input
                          aria-label={`显示名称 ${item.id}`}
                          className="h-7 flex-1 text-xs"
                          onChange={event => setEditNames(current => ({ ...current, [item.id]: event.target.value }))}
                          value={editNames[item.id] ?? item.name}
                        />
                        <Button disabled={busy} onClick={() => void saveEdited(item.id)} size="xs" variant="outline">
                          保存
                        </Button>
                        <Button
                          aria-label={`删除 ${item.id}`}
                          disabled={busy}
                          onClick={() => void removeCustom(item.id)}
                          size="icon-xs"
                          variant="ghost"
                        >
                          <Trash2 className="size-3.5" />
                        </Button>
                      </div>
                    ))
                  )}
                </div>
                <div className="grid gap-1.5">
                  <div className="text-xs font-medium text-muted-foreground">收藏模型</div>
                  {favorites.length === 0 ? (
                    <div className="text-xs text-muted-foreground">还没有收藏模型，点模型行左侧星标收藏。</div>
                  ) : (
                    <div className="flex flex-wrap gap-1.5">
                      {favorites.map(model => (
                        <button
                          aria-label={`取消收藏 ${model}`}
                          className="flex items-center gap-1 rounded-full bg-muted px-2 py-0.5 text-[0.7rem] hover:bg-muted/70"
                          key={model}
                          onClick={() => void toggleFavorite(model)}
                          type="button"
                        >
                          ★ {model} ×
                        </button>
                      ))}
                    </div>
                  )}
                </div>
                <div className="flex justify-end">
                  <Button onClick={() => setDialog(null)} size="sm" variant="outline">
                    关闭
                  </Button>
                </div>
              </div>
            )}
          </div>
        </div>
      )}
    </div>
  )
}

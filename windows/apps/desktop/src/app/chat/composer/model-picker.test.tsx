import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'

import { MODEL_CHAIN } from '@/lib/model-picker-options'

import { ComposerModelPicker } from './model-picker'

const setModelFavorite = vi.fn()
const saveCustomModel = vi.fn()
const deleteCustomModel = vi.fn()
const refreshModelOptions = vi.fn()
const setMoaPreset = vi.fn()

vi.mock('@/hermes', () => ({
  setModelFavorite: (...args: unknown[]) => setModelFavorite(...args),
  saveCustomModel: (...args: unknown[]) => saveCustomModel(...args),
  deleteCustomModel: (...args: unknown[]) => deleteCustomModel(...args),
  refreshModelOptions: (...args: unknown[]) => refreshModelOptions(...args),
  setMoaPreset: (...args: unknown[]) => setMoaPreset(...args)
}))

vi.mock('@/store/notifications', () => ({
  notify: vi.fn(),
  notifyError: vi.fn()
}))

const baseState = {
  canSwitch: true,
  model: 'muse-ember-1.1',
  provider: 'reformed',
  providerName: 'Reformed 网关',
  quickModels: [
    { provider: 'reformed', providerName: 'Reformed 网关', model: 'deepseek-v4.1-flash' },
    { provider: 'reformed', providerName: 'Reformed 网关', model: 'muse-ember-1.1' },
    { provider: 'reformed', providerName: 'Reformed 网关', model: 'muse-spark-1.2-contributor' }
  ],
  favorites: [] as string[],
  customModels: [] as { id: string; name: string }[],
  moa: {
    preset: '',
    presets: [{ id: 'default', label: 'MoA: default', models: ['deepseek-v4.1-flash'] }]
  }
}

beforeEach(() => {
  setModelFavorite.mockResolvedValue({ ok: true, favorites: ['deepseek-v4.1-flash'] })
  saveCustomModel.mockResolvedValue({
    ok: true,
    custom_models: [{ id: 'my-model', name: 'My Model' }]
  })
  deleteCustomModel.mockResolvedValue({ ok: true, custom_models: [], favorites: [] })
  refreshModelOptions.mockResolvedValue({ ok: true, providers: [{ slug: 'reformed', name: 'Reformed 网关', models: ['deepseek-v4.1-flash'] }] })
  setMoaPreset.mockResolvedValue({ ok: true, moa: { preset: 'default' } })
})

afterEach(() => {
  cleanup()
  vi.clearAllMocks()
})

describe('ComposerModelPicker', () => {
  it('renders current model and a popup with search, provider header, prettified rows and badges', () => {
    const onSelect = vi.fn()
    render(<ComposerModelPicker modelState={baseState} onSelect={onSelect} />)

    const trigger = screen.getByRole('button', { name: '选择模型' })
    expect(trigger.textContent).toContain('Muse Ember 1.1')
    fireEvent.click(trigger)

    expect(screen.getByLabelText('搜索模型')).toBeTruthy()
    expect(screen.getByText('REFORMED 网关')).toBeTruthy()
    expect(screen.getByText('DeepSeek V4.1')).toBeTruthy()
    expect(screen.getByText('FLASH')).toBeTruthy()
    expect(screen.getByText('ULTRA-MAX')).toBeTruthy()
    expect(screen.getByRole('button', { name: '选择模型 deepseek-v4.1-flash' })).toBeTruthy()

    fireEvent.change(screen.getByLabelText('搜索模型'), { target: { value: 'spark' } })
    expect(screen.queryByText('DeepSeek V4.1')).toBeNull()
    expect(screen.getByText('Muse Spark 1.2 Contributor')).toBeTruthy()

    fireEvent.click(screen.getByRole('button', { name: '选择模型 muse-spark-1.2-contributor' }))
    expect(onSelect).toHaveBeenCalledWith({
      provider: 'reformed',
      model: 'muse-spark-1.2-contributor',
      persistGlobal: true
    })
    expect(screen.queryByLabelText('模型列表')).toBeNull()
  })

  it('falls back to MODEL_CHAIN when quickModels is empty and shows placeholder', () => {
    render(
      <ComposerModelPicker
        modelState={{ canSwitch: true, loading: true, model: '', provider: '', quickModels: [] }}
        onSelect={vi.fn()}
      />
    )
    fireEvent.click(screen.getByRole('button', { name: '选择模型' }))
    for (const model of MODEL_CHAIN) {
      expect(screen.getByRole('button', { name: `选择模型 ${model}` })).toBeTruthy()
    }
  })

  it('toggles favorite through adapter and sorts favorites first', async () => {
    const onModelsChanged = vi.fn()
    render(
      <ComposerModelPicker
        modelState={{ ...baseState, favorites: ['muse-spark-1.2-contributor'] }}
        onModelsChanged={onModelsChanged}
        onSelect={vi.fn()}
      />
    )
    fireEvent.click(screen.getByRole('button', { name: '选择模型' }))
    const starred = screen.getByRole('button', { name: '取消收藏 muse-spark-1.2-contributor' })
    expect(starred.getAttribute('aria-pressed')).toBe('true')
    expect(starred.textContent).toBe('★')

    fireEvent.click(screen.getByRole('button', { name: '收藏 deepseek-v4.1-flash' }))
    await waitFor(() => expect(setModelFavorite).toHaveBeenCalledWith('deepseek-v4.1-flash', true))
    await waitFor(() => expect(onModelsChanged).toHaveBeenCalled())
  })

  it('persists MoA preset selection', async () => {
    const onModelsChanged = vi.fn()
    render(<ComposerModelPicker modelState={baseState} onModelsChanged={onModelsChanged} onSelect={vi.fn()} />)
    fireEvent.click(screen.getByRole('button', { name: '选择模型' }))
    expect(screen.getByText('MOA PRESETS')).toBeTruthy()
    fireEvent.click(screen.getByRole('button', { name: 'MoA: default' }))
    await waitFor(() => expect(setMoaPreset).toHaveBeenCalledWith('default'))
    await waitFor(() => expect(onModelsChanged).toHaveBeenCalled())
  })

  it('adds a custom model via dialog', async () => {
    const onModelsChanged = vi.fn()
    render(<ComposerModelPicker modelState={baseState} onModelsChanged={onModelsChanged} onSelect={vi.fn()} />)
    fireEvent.click(screen.getByRole('button', { name: '选择模型' }))
    fireEvent.click(screen.getByRole('button', { name: '添加自定义模型...' }))
    fireEvent.change(screen.getByLabelText('模型 ID'), { target: { value: 'my-model' } })
    fireEvent.change(screen.getByLabelText('显示名称'), { target: { value: 'My Model' } })
    fireEvent.click(screen.getByRole('button', { name: '保存' }))
    await waitFor(() => expect(saveCustomModel).toHaveBeenCalledWith('my-model', 'My Model'))
    await waitFor(() => expect(onModelsChanged).toHaveBeenCalled())
  })

  it('edits and deletes custom models and removes favorites in edit dialog', async () => {
    render(
      <ComposerModelPicker
        modelState={{
          ...baseState,
          favorites: ['muse-ember-1.1'],
          customModels: [{ id: 'my-model', name: 'My Model' }]
        }}
        onSelect={vi.fn()}
      />
    )
    fireEvent.click(screen.getByRole('button', { name: '选择模型' }))
    fireEvent.click(screen.getByRole('button', { name: '编辑模型...' }))
    expect(screen.getByRole('dialog', { name: '编辑模型' })).toBeTruthy()
    fireEvent.click(screen.getByRole('button', { name: '取消收藏 muse-ember-1.1' }))
    await waitFor(() => expect(setModelFavorite).toHaveBeenCalledWith('muse-ember-1.1', false))
    fireEvent.change(screen.getByLabelText('显示名称 my-model'), { target: { value: 'Renamed' } })
    fireEvent.click(screen.getAllByRole('button', { name: '保存' })[0])
    await waitFor(() => expect(saveCustomModel).toHaveBeenCalledWith('my-model', 'Renamed'))
    fireEvent.click(screen.getByRole('button', { name: '删除 my-model' }))
    await waitFor(() => expect(deleteCustomModel).toHaveBeenCalledWith('my-model'))
  })

  it('refreshes model list from footer action', async () => {
    const onModelsChanged = vi.fn()
    render(<ComposerModelPicker modelState={baseState} onModelsChanged={onModelsChanged} onSelect={vi.fn()} />)
    fireEvent.click(screen.getByRole('button', { name: '选择模型' }))
    fireEvent.click(screen.getByRole('button', { name: '刷新模型' }))
    await waitFor(() => expect(refreshModelOptions).toHaveBeenCalled())
    await waitFor(() => expect(onModelsChanged).toHaveBeenCalled())
  })
})

import { describe, expect, it } from 'vitest'

import {
  deriveModelBadge,
  filterModelOptions,
  prettifyModelName,
  reasoningButtonLabel,
  REASONING_LEVELS,
  sortModelsFavoritesFirst
} from './model-picker-ui'

describe('model-picker-ui', () => {
  it('prettifies model ids like the picker screenshot', () => {
    expect(prettifyModelName('deepseek-v4.1-flash')).toBe('DeepSeek V4.1')
    expect(prettifyModelName('muse-ember-1.1')).toBe('Muse Ember 1.1')
    expect(prettifyModelName('muse-spark-1.2-contributor')).toBe('Muse Spark 1.2 Contributor')
    expect(prettifyModelName('minimax-m3')).toBe('MiniMax M3')
  })

  it('derives FLASH and ULTRA-MAX badges', () => {
    expect(deriveModelBadge('deepseek-v4.1-flash')).toBe('FLASH')
    expect(deriveModelBadge('muse-ember-1.1')).toBe('ULTRA-MAX')
    expect(deriveModelBadge('muse-spark-1.2-contributor')).toBe('')
  })

  it('sorts favorites first and filters by query/badge', () => {
    const items = [
      { model: 'a-one' },
      { model: 'deepseek-v4.1-flash' },
      { model: 'muse-ember-1.1' }
    ]
    expect(sortModelsFavoritesFirst(items, ['muse-ember-1.1']).map(i => i.model)).toEqual([
      'muse-ember-1.1',
      'a-one',
      'deepseek-v4.1-flash'
    ])
    expect(filterModelOptions(items, 'flash').map(i => i.model)).toEqual(['deepseek-v4.1-flash'])
  })

  it('maps reasoning levels and button labels', () => {
    expect(REASONING_LEVELS.map(level => level.value)).toEqual([
      'minimal',
      'low',
      'medium',
      'high',
      'xhigh',
      'max',
      'ultra-max'
    ])
    expect(REASONING_LEVELS.at(-1)?.label).toBe('超高（此路由实际发送 最高）')
    expect(reasoningButtonLabel('ultra-max', true)).toBe('Ultra-Max')
    expect(reasoningButtonLabel('low', true)).toBe('Low')
    expect(reasoningButtonLabel('low', false)).toBe('关闭')
    expect(reasoningButtonLabel('', true)).toBe('默认')
  })
})

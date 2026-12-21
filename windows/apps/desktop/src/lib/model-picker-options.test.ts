import { describe, expect, it } from 'vitest'

import { composerModelOptions, MODEL_CHAIN } from './model-picker-options'

describe('composerModelOptions', () => {
  it('uses gateway models when available and keeps current first', () => {
    const options = composerModelOptions(
      {
        provider: 'reformed',
        model: 'gateway-a',
        providers: [{ slug: 'reformed', name: 'Reformed 网关', models: ['gateway-a', 'gateway-b'] }]
      },
      'reformed',
      'gateway-b'
    )
    expect(options.map(o => o.model)).toEqual(['gateway-b', 'gateway-a'])
  })

  it('falls back to MODEL_CHAIN when options are loading or fail', () => {
    const loading = composerModelOptions(undefined, '', '')
    expect(loading.map(o => o.model)).toEqual([...MODEL_CHAIN])
    const failed = composerModelOptions(
      { providers: [{ slug: 'reformed', name: 'Reformed 网关', models: [], warning: '网关不可达' }] },
      'reformed',
      ''
    )
    expect(failed.map(o => o.model)).toEqual([...MODEL_CHAIN])
  })

  it('keeps an existing current model visible even when list is empty', () => {
    const options = composerModelOptions(undefined, 'reformed', 'custom-current')
    expect(options[0]).toMatchObject({ provider: 'reformed', model: 'custom-current' })
    expect(options.some(o => o.model === MODEL_CHAIN[0])).toBe(true)
  })
})

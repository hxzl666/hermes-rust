import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'

import { $updateApply, applyUpdates, resetUpdateApplyState } from './updates'

const desktopWindow = window as unknown as { hermesDesktop?: unknown }

function installApply(apply: () => Promise<unknown>) {
  desktopWindow.hermesDesktop = { updates: { apply } }
}

describe('applyUpdates', () => {
  beforeEach(() => resetUpdateApplyState())
  afterEach(() => {
    delete desktopWindow.hermesDesktop
    resetUpdateApplyState()
  })

  it('disabled 时复位 applying 并落到 error 态', async () => {
    installApply(vi.fn(async () => ({ ok: false, disabled: true, message: '自动更新已禁用' })))

    const result = await applyUpdates()

    expect(result.disabled).toBe(true)
    expect($updateApply.get().applying).toBe(false)
    expect($updateApply.get().stage).toBe('error')
    expect($updateApply.get().message).toBe('自动更新已禁用')
  })

  it('ok:false 时同样复位 applying', async () => {
    installApply(vi.fn(async () => ({ ok: false, error: 'nope', message: '更新失败原因' })))

    await applyUpdates()

    expect($updateApply.get().applying).toBe(false)
    expect($updateApply.get().stage).toBe('error')
    expect($updateApply.get().message).toBe('更新失败原因')
  })

  it('manual 仍落到 manual 态', async () => {
    installApply(vi.fn(async () => ({ ok: false, manual: true, command: 'hermes update' })))

    await applyUpdates()

    expect($updateApply.get().applying).toBe(false)
    expect($updateApply.get().stage).toBe('manual')
    expect($updateApply.get().command).toBe('hermes update')
  })
})

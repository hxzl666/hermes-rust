import { describe, expect, it } from 'vitest'

import {
  DEFAULT_SHORTCUTS,
  formatBinding,
  matchesBinding,
  setShortcut,
  validateBinding,
  $shortcuts,
  resetShortcuts
} from './shortcuts'

function keyEvent(init: Partial<KeyboardEvent>): KeyboardEvent {
  return {
    key: 'k',
    ctrlKey: false,
    metaKey: false,
    altKey: false,
    shiftKey: false,
    ...init
  } as KeyboardEvent
}

describe('shortcuts', () => {
  it('默认绑定：搜索 Ctrl+K、新建会话 Shift+N、发送 Enter', () => {
    expect(formatBinding(DEFAULT_SHORTCUTS.search)).toContain('K')
    expect(matchesBinding(keyEvent({ key: 'k', ctrlKey: true }), DEFAULT_SHORTCUTS.search)).toBe(true)
    expect(matchesBinding(keyEvent({ key: 'K', metaKey: true }), DEFAULT_SHORTCUTS.search)).toBe(true)
    expect(matchesBinding(keyEvent({ key: 'k' }), DEFAULT_SHORTCUTS.search)).toBe(false)
    expect(matchesBinding(keyEvent({ key: 'N', shiftKey: true }), DEFAULT_SHORTCUTS.newSession)).toBe(true)
    expect(matchesBinding(keyEvent({ key: 'Enter' }), DEFAULT_SHORTCUTS.send)).toBe(true)
    expect(matchesBinding(keyEvent({ key: 'Enter', shiftKey: true }), DEFAULT_SHORTCUTS.send)).toBe(false)
  })

  it('改绑校验：冲突与非法组合被拒', () => {
    const current = structuredClone(DEFAULT_SHORTCUTS)
    // 与新建会话冲突
    expect(validateBinding('search', { key: 'n', ctrl: false, alt: false, shift: true }, current)).toContain('冲突')
    // 与固定键冲突
    expect(validateBinding('search', { key: 'b', ctrl: true, alt: false, shift: false }, current)).toContain('固定')
    // 无修饰键
    expect(validateBinding('search', { key: 'j', ctrl: false, alt: false, shift: false }, current)).toContain('Ctrl')
    // 发送只能 Enter 组合
    expect(validateBinding('send', { key: 's', ctrl: true, alt: false, shift: false }, current)).toContain('Enter')
    expect(validateBinding('send', { key: 'enter', ctrl: true, alt: false, shift: false }, current)).toBeNull()
    expect(validateBinding('search', { key: 'j', ctrl: true, alt: false, shift: false }, current)).toBeNull()
  })

  it('setShortcut 立即生效并可恢复默认', () => {
    resetShortcuts()
    expect(setShortcut('search', { key: 'j', ctrl: true, alt: false, shift: false })).toBeNull()
    expect(matchesBinding(keyEvent({ key: 'j', ctrlKey: true }), $shortcuts.get().search)).toBe(true)
    expect(setShortcut('send', { key: 'enter', ctrl: true, alt: false, shift: false })).toBeNull()
    expect(matchesBinding(keyEvent({ key: 'Enter' }), $shortcuts.get().send)).toBe(false)
    expect(matchesBinding(keyEvent({ key: 'Enter', ctrlKey: true }), $shortcuts.get().send)).toBe(true)
    resetShortcuts()
    expect($shortcuts.get()).toEqual(DEFAULT_SHORTCUTS)
  })
})

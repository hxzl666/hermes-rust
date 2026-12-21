import { describe, expect, it } from 'vitest'

import { SECTIONS } from './constants'
import { SETTINGS_ABOUT_NAV, SETTINGS_MAIN_NAV, SETTINGS_SECTION_COUNT } from './nav'

describe('settings sidebar', () => {
  it('exposes all 21 official sections in exact order', () => {
    expect(SETTINGS_MAIN_NAV.map(item => item.label)).toEqual([
      '模型',
      '对话',
      '外观',
      '工作区',
      '安全',
      'Browser',
      '密码与登录',
      '记忆与上下文',
      '语音',
      '高级',
      '通知',
      '账单',
      '提供方',
      '网关',
      '网页访问',
      '键盘快捷键',
      '工具与密钥',
      '会话',
      '备份与迁移',
      '插件'
    ])
    expect(SETTINGS_ABOUT_NAV.map(item => item.label)).toEqual(['版本与更新', '卸载'])
    expect(SETTINGS_SECTION_COUNT).toBe(21)
  })

  it('every config section key belongs to SECTIONS', () => {
    const ids = SECTIONS.map(section => section.id)
    expect(ids).toEqual([
      'model',
      'chat',
      'appearance',
      'workspace',
      'safety',
      'browser',
      'memory',
      'voice',
      'advanced'
    ])
    const keys = SECTIONS.flatMap(section => section.keys)
    for (const key of [
      'display.skin',
      'browser.allow_private_urls',
      'browser.auto_local_for_private_urls',
      'browser.headless',
      'browser.user_agent'
    ]) {
      expect(keys).toContain(key)
    }
    // 每个配置分区在左栏都有一个对应入口
    for (const id of ids) expect(SETTINGS_MAIN_NAV.some(item => item.id === `config:${id}`)).toBe(true)
  })
})

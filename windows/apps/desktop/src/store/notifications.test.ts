import { describe, expect, it } from 'vitest'

import { readableError } from './notifications'

describe('readableError', () => {
  it('提取 JSON 字符串里的 error 字段', () => {
    expect(readableError(new Error('{"error":"网关没有模型 foo"}'), '失败')).toEqual({
      message: '网关没有模型 foo'
    })
  })

  it('提取嵌套 error.message', () => {
    expect(readableError(new Error('{"error":{"message":"渠道不可用","code":502}}'), '失败').message).toBe('渠道不可用')
  })

  it('前缀 + JSON 时只给提取的字段，不露原始 JSON', () => {
    const result = readableError(
      new Error('网关返回 400（模型 x）：{"error":{"message":"图片不被支持","type":"invalid"}}'),
      '发送失败'
    )

    expect(result.message).toBe('图片不被支持')
    expect(result.detail ?? '').not.toContain('{')
  })

  it('对象形错误提取 error 字段', () => {
    expect(readableError({ error: '会话不存在' }, '失败').message).toBe('会话不存在')
    expect(readableError({ error: { message: '令牌过期' } }, '失败').message).toBe('令牌过期')
    expect(readableError({ detail: '参数不合法' }, '失败').message).toBe('参数不合法')
  })

  it('提取不到字段的原始 JSON 只给 fallback', () => {
    const result = readableError(new Error('{"weird":[1,2,3],"blob":"xxxxxxxxxxxxxxxxxxxx"}'), '加载失败')

    expect(result.message).toBe('加载失败')
    expect(result.detail).toBeUndefined()
  })

  it('前缀 + 提取不到字段的 JSON 尾巴只留前缀', () => {
    const result = readableError(new Error('网关返回 500：{"weird":true}'), '发送失败')

    expect(result.message).toBe('网关返回 500')
    expect(result.detail).toBeUndefined()
  })

  it('普通文本原样保留，IPC 包装被剥掉', () => {
    expect(readableError(new Error('连不上网关'), '失败').message).toBe('连不上网关')
    expect(
      readableError(new Error('Error invoking remote method \'hermes:api\': Error: {"error":"未配置网关"}'), '失败')
        .message
    ).toBe('未配置网关')
  })

  it('转义字符正确还原', () => {
    expect(readableError(new Error('{"error":"他说\\"不行\\""}'), '失败').message).toBe('他说"不行"')
  })
})

import { cleanup, fireEvent, render, screen } from '@testing-library/react'
import { afterEach, describe, expect, it, vi } from 'vitest'

import { ComposerReasoningControl } from './reasoning-control'

afterEach(() => cleanup())

describe('ComposerReasoningControl', () => {
  it('shows Ultra-Max label and renders toggle plus all 7 levels in order', () => {
    const onChange = vi.fn()
    render(
      <ComposerReasoningControl
        onChange={onChange}
        reasoning={{ effort: 'ultra-max', showReasoning: true }}
      />
    )

    const trigger = screen.getByRole('button', { name: '推理强度' })
    expect(trigger.textContent).toContain('Ultra-Max')

    fireEvent.click(trigger)
    expect(screen.getByText('选项')).toBeTruthy()
    expect(screen.getByText('推理强度')).toBeTruthy()
    const toggle = screen.getByRole('switch', { name: '思考' })
    expect(toggle.getAttribute('aria-checked')).toBe('true')

    const labels = ['最小', '低', '中', '高', '极高', '最高', '超高（此路由实际发送 最高）']
    const items = screen.getAllByRole('menuitemradio')
    expect(items.map(item => item.getAttribute('aria-label'))).toEqual(labels)
    expect(items[6].getAttribute('aria-checked')).toBe('true')

    fireEvent.click(items[1])
    expect(onChange).toHaveBeenCalledWith({ effort: 'low' })

    fireEvent.click(toggle)
    expect(onChange).toHaveBeenCalledWith({ showReasoning: false })
  })

  it('shows 关闭 when thinking is off', () => {
    render(
      <ComposerReasoningControl
        onChange={vi.fn()}
        reasoning={{ effort: 'medium', showReasoning: false }}
      />
    )
    expect(screen.getByRole('button', { name: '推理强度' }).textContent).toContain('关闭')
  })
})

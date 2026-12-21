import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react'
import { afterEach, describe, expect, it, vi } from 'vitest'

import type { OnboardingContext } from '@/store/onboarding'

import { Picker } from './desktop-onboarding-overlay'

function installDesktopMock(overrides: Record<string, unknown> = {}) {
  const desktop = {
    getConnectionConfig: vi.fn(async () => ({ remoteUrl: '' })),
    testConnectionConfig: vi.fn(async () => ({ baseUrl: 'https://newapi.114514660.xyz', version: null })),
    applyConnectionConfig: vi.fn(async () => ({})),
    ...overrides
  }

  Object.defineProperty(window, 'hermesDesktop', { configurable: true, value: desktop })

  return desktop
}

afterEach(() => {
  cleanup()
  window.localStorage.clear()
})

describe('onboarding Picker（网关表单）', () => {
  it('预填网关地址，并显示 API 密钥与跳过', () => {
    installDesktopMock()
    const ctx: OnboardingContext = { requestGateway: async () => undefined as never }
    render(<Picker ctx={ctx} />)

    expect(screen.getByText('网关地址')).toBeTruthy()
    expect(screen.getByDisplayValue('https://newapi.114514660.xyz')).toBeTruthy()
    expect(screen.getByText('API 密钥')).toBeTruthy()

    const keyInput = screen.getByPlaceholderText('粘贴 API 密钥（网关令牌）') as HTMLInputElement
    expect(keyInput.type).toBe('password')
    expect(screen.getByRole('button', { name: '跳过' })).toBeTruthy()
    expect(screen.getByRole('button', { name: '测试连接' })).toBeTruthy()
    expect(screen.getByRole('button', { name: '保存并进入' })).toBeTruthy()
  })

  it('已有连接配置时预填已保存的网关地址', async () => {
    installDesktopMock({
      getConnectionConfig: vi.fn(async () => ({ remoteUrl: 'https://gw.example.com' }))
    })
    const ctx: OnboardingContext = { requestGateway: async () => undefined as never }
    render(<Picker ctx={ctx} />)

    await waitFor(() => expect(screen.getByDisplayValue('https://gw.example.com')).toBeTruthy())
  })

  it('点跳过直接完成，不保存配置', () => {
    const desktop = installDesktopMock()
    const onCompleted = vi.fn()
    const ctx: OnboardingContext = { onCompleted, requestGateway: async () => undefined as never }
    render(<Picker ctx={ctx} />)

    fireEvent.click(screen.getByRole('button', { name: '跳过' }))

    expect(onCompleted).toHaveBeenCalledTimes(1)
    expect(desktop.applyConnectionConfig).not.toHaveBeenCalled()
  })

  it('保存时把网关地址与 API 密钥交给 applyConnectionConfig', async () => {
    const desktop = installDesktopMock()
    const onCompleted = vi.fn()
    const ctx: OnboardingContext = { onCompleted, requestGateway: async () => undefined as never }
    render(<Picker ctx={ctx} />)

    fireEvent.change(screen.getByPlaceholderText('粘贴 API 密钥（网关令牌）'), {
      target: { value: 'sk-test' }
    })
    fireEvent.click(screen.getByRole('button', { name: '保存并进入' }))

    await waitFor(() => expect(onCompleted).toHaveBeenCalledTimes(1))
    expect(desktop.applyConnectionConfig).toHaveBeenCalledWith({
      mode: 'remote',
      remoteUrl: 'https://newapi.114514660.xyz',
      remoteToken: 'sk-test'
    })
  })
})

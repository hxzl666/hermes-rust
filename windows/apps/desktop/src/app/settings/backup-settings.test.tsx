import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'

const getMigrationStatus = vi.fn()
const exportBackup = vi.fn()
const importBackup = vi.fn()
const notify = vi.fn()
const notifyError = vi.fn()

vi.mock('@/hermes', () => ({
  exportBackup: () => exportBackup(),
  getMigrationStatus: () => getMigrationStatus(),
  importBackup: (backup: unknown) => importBackup(backup)
}))

vi.mock('@/store/notifications', () => ({
  notify: (...args: unknown[]) => notify(...args),
  notifyError: (...args: unknown[]) => notifyError(...args)
}))

class FakeFileReader {
  result: string | ArrayBuffer | null = null
  onload: (() => void) | null = null
  readAsText() {
    this.result = JSON.stringify({ format: 'hermes-reformed-backup', version: 1 })
    this.onload?.()
  }
}

beforeEach(() => {
  getMigrationStatus.mockResolvedValue({
    ok: true,
    has_marker: true,
    marker: {},
    counts: null,
    last_migrated_at: null,
    sessions_total: 2,
    skills_total: 1,
    state_file: '/tmp/state.json',
    data_dir: '/tmp',
    can_rerun: true
  })
  exportBackup.mockResolvedValue({ format: 'hermes-reformed-backup', version: 1, sessions: [] })
  importBackup.mockResolvedValue({
    ok: true,
    importedSessions: 2,
    skippedSessions: 1,
    configImported: true,
    skillsAdded: 1,
    cronJobsAdded: 1,
    cronJobsOverwritten: 2,
    cronJobsSkipped: 3
  })
  vi.stubGlobal('FileReader', FakeFileReader)
})

afterEach(() => {
  cleanup()
  vi.clearAllMocks()
  vi.unstubAllGlobals()
})

describe('BackupSettings import result message', () => {
  it('reports cronJobs overwritten/skipped counts in UI text and notification', async () => {
    const { BackupSettings } = await import('./backup-settings')
    const { container } = render(<BackupSettings query="" />)

    await screen.findByText(/当前可导出的会话 2 个/)
    const input = container.querySelector('input[type="file"]') as HTMLInputElement | null
    expect(input).toBeTruthy()
    const file = new File(['{}'], 'backup.json', { type: 'application/json' })
    Object.defineProperty(input, 'files', { configurable: true, value: [file] })
    fireEvent.change(input as HTMLInputElement)

    await waitFor(() => expect(importBackup).toHaveBeenCalledTimes(1))
    await waitFor(() =>
      expect(screen.getByText(/定时任务新增 1 个、覆盖 2 个、跳过 3 个/)).toBeTruthy()
    )
    expect(notify).toHaveBeenCalledWith(
      expect.objectContaining({
        kind: 'success',
        message: expect.stringMatching(/定时任务新增 1 个、覆盖 2 个、跳过 3 个/)
      })
    )
  })
})

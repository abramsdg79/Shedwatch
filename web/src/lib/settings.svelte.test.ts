import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'

vi.mock('./api', () => ({ api: { settings: vi.fn(async () => null) } }))
import { api } from './api'
import { settingsStore } from './settings.svelte'

const fetches = () => vi.mocked(api.settings).mock.calls.length

describe('settingsStore start/stop', () => {
  beforeEach(() => {
    vi.useFakeTimers()
    vi.mocked(api.settings).mockClear()
  })
  afterEach(() => {
    // leave the store idle for the next test
    vi.runOnlyPendingTimers()
    vi.useRealTimers()
  })

  it('fetches on start and polls every 60 s', () => {
    settingsStore.start()
    expect(fetches()).toBe(1)
    vi.advanceTimersByTime(60_000)
    expect(fetches()).toBe(2)
    settingsStore.stop()
    vi.advanceTimersByTime(0)
    vi.advanceTimersByTime(120_000)
    expect(fetches()).toBe(2)
  })

  it('a stop then start in the same tick (tab switch) neither refetches nor restarts the timer', () => {
    settingsStore.start()
    vi.advanceTimersByTime(30_000)
    settingsStore.stop()
    settingsStore.start()
    vi.advanceTimersByTime(0)
    expect(fetches()).toBe(1)
    // still on the original 60 s schedule: 30 s more, not 60
    vi.advanceTimersByTime(30_000)
    expect(fetches()).toBe(2)
    settingsStore.stop()
  })

  it('tears down one tick after the last stop', () => {
    settingsStore.start()
    settingsStore.stop()
    vi.advanceTimersByTime(0)
    vi.advanceTimersByTime(60_000)
    expect(fetches()).toBe(1)
    settingsStore.start()
    expect(fetches()).toBe(2)
    settingsStore.stop()
  })

  it('counts users: one stop of two keeps polling', () => {
    settingsStore.start()
    settingsStore.start()
    settingsStore.stop()
    vi.advanceTimersByTime(60_000)
    expect(fetches()).toBe(2)
    settingsStore.stop()
  })
})

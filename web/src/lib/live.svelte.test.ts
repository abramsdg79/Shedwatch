import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { live, startLive } from './live.svelte'
import { session } from './session.svelte'

/** Records each EventSource made; never connects. */
class FakeEventSource {
  static made: FakeEventSource[] = []
  readyState = 0
  constructor(public url: string) {
    FakeEventSource.made.push(this)
  }
  addEventListener() {}
  close() {}
}

const loggedOut = { setup_needed: false, locked: true, role: null } as const
const loggedIn = { setup_needed: false, locked: true, role: 'user' } as const

beforeEach(() => {
  vi.useFakeTimers()
  vi.stubGlobal('EventSource', FakeEventSource)
})
afterEach(() => {
  vi.useRealTimers()
  vi.unstubAllGlobals()
})

describe('startLive while logged out', () => {
  it('polls at the base delay, clears stale data, and reconnects at once after a login', () => {
    live.reading = { ts_ms: 1 } as never
    live.tick = { ts_ms: 1 } as never
    session.status = { ...loggedOut }
    startLive()
    expect(FakeEventSource.made).toHaveLength(0)
    expect(live.reading).toBeNull()
    expect(live.tick).toBeNull()
    // However long the login takes, the poll stays at 1 s (it does not back off).
    const wait = vi.spyOn(globalThis, 'setTimeout')
    vi.advanceTimersByTime(60_000)
    expect(FakeEventSource.made).toHaveLength(0)
    expect(wait).toHaveBeenCalled()
    expect(wait.mock.calls.every((c) => c[1] === 1000)).toBe(true)
    session.status = { ...loggedIn }
    // The dashboard calls startLive when it appears after the login.
    startLive()
    expect(FakeEventSource.made).toHaveLength(1)
    expect(FakeEventSource.made[0].url).toBe('/api/live')
    startLive()
    expect(FakeEventSource.made, 'safe to call again').toHaveLength(1)
  })
})

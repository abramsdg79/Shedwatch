import { describe, expect, it } from 'vitest'
import { applyTick, retryDelay, shouldRecreate } from './live.svelte'
import type { Tick } from './types'

describe('applyTick', () => {
  it('records tick, connected and receive time', () => {
    const tick: Tick = { ts_ms: 1, reading: null, comms: { ok: true, last_ok_ms: null, failing_since_ms: null, last_error: null } }
    expect(applyTick({ tick: null, connected: false, lastTickAt: null }, tick, 42)).toEqual({ tick, connected: true, lastTickAt: 42 })
  })
})

describe('reconnect', () => {
  it('backs off 1s, 2s, 5s then caps at 10s', () => {
    expect([0, 1, 2, 3, 4, 50].map(retryDelay)).toEqual([1000, 2000, 5000, 10000, 10000, 10000])
  })
  it('recreates a permanently closed source', () => {
    expect(shouldRecreate(2, 0)).toBe(true) // CLOSED
    expect(shouldRecreate(0, 3000)).toBe(false) // CONNECTING: the browser retries itself
    expect(shouldRecreate(1, 3000)).toBe(false) // OPEN and ticking
  })
  it('recreates a source that has gone silent (half-open connection)', () => {
    expect(shouldRecreate(1, 10_000)).toBe(false)
    expect(shouldRecreate(1, 10_001)).toBe(true)
    expect(shouldRecreate(0, 10_001)).toBe(true)
  })
})

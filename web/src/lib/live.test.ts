import { describe, expect, it } from 'vitest'
import { applyTick } from './live.svelte'
import type { Tick } from './types'

describe('applyTick', () => {
  it('records tick, connected and receive time', () => {
    const tick: Tick = { ts_ms: 1, reading: null, comms: { ok: true, last_ok_ms: null, failing_since_ms: null, last_error: null } }
    expect(applyTick({ tick: null, connected: false, lastTickAt: null }, tick, 42)).toEqual({ tick, connected: true, lastTickAt: 42 })
  })
})

import { describe, expect, it } from 'vitest'
import { applyTick, retryDelay, shouldRecreate } from './live.svelte'
import type { Reading, Tick } from './types'

const empty = { tick: null, connected: false, lastTickAt: null, reading: null, readingAt: null, drawBuf: [], dischargeBuf: [], gridDownAt: null }

describe('applyTick', () => {
  it('records tick, connected and receive time', () => {
    const tick: Tick = { ts_ms: 1, reading: null, comms: { ok: true, last_ok_ms: null, failing_since_ms: null, last_error: null } }
    expect(applyTick(empty, tick, 42)).toEqual({ tick, connected: true, lastTickAt: 42, reading: null, readingAt: null, drawBuf: [], dischargeBuf: [], gridDownAt: null })
  })
  it('keeps the last good reading through a failed poll', () => {
    const r = { ts_ms: 1 } as Reading
    const ok: Tick = { ts_ms: 1, reading: r, comms: { ok: true, last_ok_ms: 1, failing_since_ms: null, last_error: null } }
    const bad: Tick = { ts_ms: 2, reading: null, comms: { ok: false, last_ok_ms: 1, failing_since_ms: 2, last_error: 'timeout' } }
    const s = applyTick(applyTick(empty, ok, 100), bad, 1100)
    expect(s).toMatchObject({ tick: bad, lastTickAt: 1100, reading: r, readingAt: 100 })
  })
})

describe('runtime buffers', () => {
  const comms = { ok: true, last_ok_ms: 1, failing_since_ms: null, last_error: null }
  const tick = (o: Partial<Reading>): Tick => ({
    ts_ms: 1, comms,
    reading: { ts_ms: 1, load_power_w: 900, pv1_power_w: 200, pv2_power_w: 100, battery_power_w: 600, ...o } as Reading,
  })
  it('records max(0, load - pv) and max(0, battery_w) on each good tick', () => {
    let s = applyTick(empty, tick({}), 1000)
    s = applyTick(s, tick({ pv1_power_w: 2000, battery_power_w: -800 }), 2000)
    expect(s.drawBuf).toEqual([[1000, 600], [2000, 0]])
    expect(s.dischargeBuf).toEqual([[1000, 600], [2000, 0]])
  })
  it('skips failed polls and keeps only the last 5 minutes', () => {
    let s = applyTick(empty, tick({}), 0)
    s = applyTick(s, { ...tick({}), reading: null, comms: { ...comms, ok: false } }, 1000)
    expect(s.drawBuf).toHaveLength(1)
    s = applyTick(s, tick({ load_power_w: 1300 }), 300_001)
    expect(s.drawBuf).toEqual([[300_001, 1000]])
  })
})

describe('gridDownAt', () => {
  const comms = { ok: true, last_ok_ms: 1, failing_since_ms: null, last_error: null }
  const tick = (grid_connected: boolean): Tick => ({ ts_ms: 1, comms, reading: { ts_ms: 1, grid_connected } as Reading })
  it('is the receive time of the first tick seen with the grid down, cleared when it is back', () => {
    let s = applyTick(empty, tick(true), 1000)
    expect(s.gridDownAt).toBeNull()
    s = applyTick(s, tick(false), 2000)
    s = applyTick(s, { ...tick(false), reading: null, comms: { ...comms, ok: false } }, 3000)
    s = applyTick(s, tick(false), 4000)
    expect(s.gridDownAt).toBe(2000)
    s = applyTick(s, tick(true), 5000)
    expect(s.gridDownAt).toBeNull()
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

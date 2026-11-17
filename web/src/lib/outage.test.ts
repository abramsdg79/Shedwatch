import { describe, expect, it } from 'vitest'
import { commsState, downSince, hms } from './outage'
import type { CommsStatus, Event, EventKind, Tick } from './types'

const ev = (kind: EventKind, ts_ms: number): Event => ({ id: null, ts_ms, kind, message: '', data: null })

describe('downSince', () => {
  it('uses an open grid_lost event', () => expect(downSince([ev('grid_lost', 100)], 500)).toBe(100))
  it('ignores an outage already restored', () =>
    expect(downSince([ev('grid_lost', 100), ev('grid_restored', 200)], 500)).toBe(500))
  it('falls back to the first tick seen down', () => expect(downSince([], 500)).toBe(500))
  it('prefers the earlier of the two (event is logged after a debounce)', () =>
    expect(downSince([ev('grid_lost', 5100)], 100)).toBe(100))
  it('null when neither is known', () => expect(downSince([], null)).toBeNull())
  it('ignores an unclosed loss older than a tick seen with the grid up', () =>
    expect(downSince([ev('grid_lost', 100)], 900, 500)).toBe(900))
  it('keeps a loss newer than the last tick seen up', () =>
    expect(downSince([ev('grid_lost', 600)], 900, 500)).toBe(600))
})

describe('hms', () => {
  it('pads', () => expect(hms(65_000)).toBe('00:01:05'))
  it('hours beyond a day', () => expect(hms((26 * 3600 + 7) * 1000)).toBe('26:00:07'))
  it('never negative', () => expect(hms(-5000)).toBe('00:00:00'))
})

describe('commsState', () => {
  const comms: CommsStatus = { ok: true, last_ok_ms: 1000, failing_since_ms: null, last_error: null }
  const tick = (reading: Tick['reading'], c = comms): Tick => ({ ts_ms: 1000, reading, comms: c })
  const r = {} as Tick['reading']
  it('before any data', () => expect(commsState(null, null, null, 5000)).toEqual({ state: 'waiting', text: 'Connecting…' }))
  it('fresh data shows Live, with the age only as a tooltip', () =>
    expect(commsState(tick(r), 1000, 1000, 4000)).toEqual({ state: 'live', text: 'Live', title: 'Last reading 3s ago' }))
  it('a failed poll inside the grace period stays Live', () =>
    expect(commsState(tick(null, { ...comms, ok: false }), 4000, 1000, 4000).state).toBe('live'))
  it('stale: ticks still arriving, but no good reading since', () =>
    expect(commsState(tick(r, { ...comms, ok: false }), 13_000, 1000, 13_000)).toEqual({ state: 'stale', text: 'Data stale · last reading 12s ago' }))
  it('stale: stream dropped', () => expect(commsState(tick(r), 1000, 1000, 200_000).text).toBe('Data stale · last reading 3m ago'))
  it('inverter not answering since the page opened', () =>
    expect(commsState(tick(null, { ...comms, ok: false, last_ok_ms: 1000 }), 200_000, null, 200_000)).toEqual({ state: 'stale', text: 'Data stale · inverter last read 3m ago' }))
  it('inverter never answered', () =>
    expect(commsState(tick(null, { ...comms, ok: false, last_ok_ms: null }), 2000, null, 2000)).toEqual({ state: 'stale', text: 'No inverter reading yet' }))
})

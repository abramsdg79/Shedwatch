import { describe, expect, it } from 'vitest'
import { flows, isStale, outagePeriods } from './flow'
import type { Event, EventKind, Reading } from './types'

const reading = (o: Partial<Reading>): Reading => ({ pv1_power_w: 0, pv2_power_w: 0, battery_power_w: 0, grid_power_w: 0, load_power_w: 0, ...o }) as Reading
const ev = (kind: EventKind, ts_ms: number): Event => ({ id: null, ts_ms, kind, message: '', data: null })

describe('isStale', () => {
  it('fresh', () => expect(isStale(1000, 5000, true)).toBe(false))
  it('old', () => expect(isStale(1000, 7000, true)).toBe(true))
  it('null', () => expect(isStale(null, 7000, true)).toBe(true))
  it('no reading', () => expect(isStale(1000, 2000, false)).toBe(true))
})

describe('flows', () => {
  it('charging battery is out', () => expect(flows(reading({ battery_power_w: -1500 })).battery).toEqual({ dir: 'out', w: -1500 }))
  it('discharging battery is in', () => expect(flows(reading({ battery_power_w: 800 })).battery.dir).toBe('in'))
  it('import is in, export is out', () => {
    expect(flows(reading({ grid_power_w: 500 })).grid.dir).toBe('in')
    expect(flows(reading({ grid_power_w: -500 })).grid.dir).toBe('out')
  })
  it('10 W is idle', () => expect(flows(reading({ grid_power_w: 10 })).grid.dir).toBe('idle'))
  it('pv sums strings; load is out', () => {
    const f = flows(reading({ pv1_power_w: 300, pv2_power_w: 200, load_power_w: 400 }))
    expect(f.pv).toEqual({ dir: 'in', w: 500 })
    expect(f.load.dir).toBe('out')
  })
})

describe('outagePeriods', () => {
  it('closed pair', () => expect(outagePeriods([ev('grid_lost', 100), ev('grid_restored', 200)], 0, 1000)).toEqual([[100, 200]]))
  it('open-ended loss', () => expect(outagePeriods([ev('grid_lost', 100)], 0, 1000)).toEqual([[100, 1000]]))
  it('restore only', () => expect(outagePeriods([ev('grid_restored', 200)], 50, 1000)).toEqual([[50, 200]]))
  it('ignores other kinds', () => expect(outagePeriods([ev('soc_below', 100)], 0, 1000)).toEqual([]))
  it('multiple loss/restore pairs', () =>
    expect(
      outagePeriods([ev('grid_lost', 100), ev('grid_restored', 200), ev('grid_lost', 400), ev('grid_restored', 600), ev('grid_lost', 900)], 0, 1000),
    ).toEqual([[100, 200], [400, 600], [900, 1000]]))
  it('sorts unsorted input', () =>
    expect(
      outagePeriods([ev('grid_restored', 600), ev('grid_lost', 400), ev('grid_restored', 200), ev('grid_lost', 100)], 0, 1000),
    ).toEqual([[100, 200], [400, 600]]))
  it('a second restore after a closed pair adds no band', () =>
    expect(outagePeriods([ev('grid_lost', 100), ev('grid_restored', 200), ev('grid_restored', 300)], 0, 1000)).toEqual([[100, 200]]))
  it('consecutive restores at the start make one band from the range start', () =>
    expect(outagePeriods([ev('grid_restored', 200), ev('grid_restored', 300)], 50, 1000)).toEqual([[50, 200]]))
  it('a repeated loss keeps the first start', () =>
    expect(outagePeriods([ev('grid_lost', 100), ev('grid_lost', 150), ev('grid_restored', 200)], 0, 1000)).toEqual([[100, 200]]))
})

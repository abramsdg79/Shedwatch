import { describe, expect, it } from 'vitest'
import { appendReading, fromSamples, stepFor } from './series'
import type { Reading, Sample } from './types'

const sample = (ts: number, o: Partial<Sample> = {}): Sample => ({ ts, pv_w: 100, load_w: 200, grid_w: 50, soc: 60, battery_w: -800, ...o }) as Sample
const reading = (ts_ms: number, o: Partial<Reading> = {}): Reading =>
  ({ ts_ms, pv1_power_w: 300, pv2_power_w: 200, load_power_w: 400, grid_power_w: -100, battery_soc: 70, battery_power_w: 600, ...o }) as Reading

describe('stepFor', () => {
  it('raw samples are 30 s apart', () => expect(stepFor(3600)).toBe(30))
  it('matches server downsampling to 2000 points, rounded up to 30 s', () => {
    expect(stepFor(86_400)).toBe(60)
    expect(stepFor(30 * 86_400)).toBe(1320)
  })
})

describe('fromSamples', () => {
  it('maps the four series', () => {
    const s = fromSamples([sample(30), sample(60, { pv_w: 500, soc: 61 })], 30)
    expect(s.t).toEqual([30, 60])
    expect(s.pv).toEqual([100, 500])
    expect(s.load).toEqual([200, 200])
    expect(s.grid).toEqual([50, 50])
    expect(s.soc).toEqual([60, 61])
  })
  it('maps battery power, discharging positive', () => {
    const s = fromSamples([sample(30), sample(60, { battery_w: 1200 })], 30)
    expect(s.batt).toEqual([-800, 1200])
  })
  it('breaks lines across gaps longer than three steps', () => {
    const s = fromSamples([sample(30), sample(60), sample(600)], 30)
    expect(s.t).toEqual([30, 60, 330, 600])
    expect(s.pv).toEqual([100, 100, null, 100])
    expect(s.soc[2]).toBeNull()
    expect(s.batt[2]).toBeNull()
  })
})

describe('appendReading', () => {
  it('appends a live point in seconds with summed PV', () => {
    const s = fromSamples([sample(30)], 30)
    expect(appendReading(s, reading(31_000), 0)).toBe(true)
    expect(s.t).toEqual([30, 31])
    expect(s.pv).toEqual([100, 500])
    expect(s.load[1]).toBe(400)
    expect(s.grid[1]).toBe(-100)
    expect(s.soc[1]).toBe(70)
    expect(s.batt[1]).toBe(600)
  })
  it('ignores a point not newer than the last one', () => {
    const s = fromSamples([sample(30)], 30)
    expect(appendReading(s, reading(30_000), 0)).toBe(false)
    expect(appendReading(s, reading(29_500), 0)).toBe(false)
    expect(s.t).toEqual([30])
  })
  it('trims points older than the range start', () => {
    const s = fromSamples([sample(30), sample(60), sample(90)], 30)
    appendReading(s, reading(91_000), 60)
    expect(s.t).toEqual([60, 90, 91])
    expect(s.pv).toHaveLength(3)
    expect(s.soc).toHaveLength(3)
    expect(s.batt).toHaveLength(3)
  })
  it('breaks the line when live data resumes after a gap', () => {
    const s = fromSamples([sample(30)], 30)
    appendReading(s, reading(500_000), 0)
    expect(s.t).toEqual([30, 265, 500])
    expect(s.load).toEqual([200, null, 400])
  })
  it('works on an empty series', () => {
    const s = fromSamples([], 30)
    appendReading(s, reading(5_000), 0)
    expect(s.t).toEqual([5])
  })
})

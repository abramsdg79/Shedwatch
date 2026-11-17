import { describe, expect, it } from 'vitest'
import { stringFlags } from './solar'
import type { EnergyDay } from './types'

const day = (start: number, pv1: number, pv2: number) => ({ start, pv1_kwh: pv1, pv2_kwh: pv2 }) as EnergyDay

describe('stringFlags', () => {
  it('flags only the day off its own median', () => {
    const f = stringFlags([day(0, 10, 6), day(1, 10, 6), day(2, 10, 6), day(3, 10, 4)])
    expect(f).toHaveLength(1)
    expect(f[0].start).toBe(3)
    expect(f[0].ratio).toBeCloseTo(0.4)
    expect(f[0].median).toBeCloseTo(0.6)
    expect(f[0].offPct).toBeCloseTo(-33.3, 1)
  })
  it('skips days with under 0.5 kWh on PV1', () => {
    // day 2's ratio (0.25) would be flagged if it counted
    const f = stringFlags([day(0, 10, 6), day(1, 10, 6), day(2, 0.4, 0.1), day(3, 10, 6)])
    expect(f).toEqual([])
  })
  it('needs 3 usable days', () => {
    expect(stringFlags([day(0, 10, 6), day(1, 10, 2)])).toEqual([])
  })
  it('flags a day higher than usual', () => {
    const f = stringFlags([day(0, 10, 6), day(1, 10, 6), day(2, 10, 6), day(3, 10, 8)])
    expect(f.map((x) => Math.round(x.offPct))).toEqual([33])
  })
})

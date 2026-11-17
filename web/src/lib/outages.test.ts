import { describe, expect, it } from 'vitest'
import { byHour, outageSummary, wouldLast } from './outages'
import type { EnergyOutage } from './types'

/** local-time unix s */
const at = (y: number, mo: number, d: number, h: number, mi = 0) => new Date(y, mo - 1, d, h, mi).getTime() / 1000

function outage(start: number, minutes: number, kwh = 0): EnergyOutage {
  return {
    start,
    end: start + minutes * 60,
    minutes,
    soc_start: 80,
    soc_end: 60,
    kwh_from_battery: kwh,
    avg_load_w: 0,
    complete: true,
  }
}

describe('wouldLast', () => {
  const o = outage(0, 120, 3)
  it('lasts when the energy above the floor covers the outage', () => {
    // (60 − 20)% × 11 = 4.4 kWh ≥ 3
    expect(wouldLast(o, 60, 20, 11)).toEqual({ ok: true, shortMin: 0 })
  })
  it('gives the shortfall in minutes at the outage’s average draw', () => {
    // (40 − 20)% × 11 = 2.2 kWh < 3: short by 0.8 kWh at 3 kWh / 120 min
    const r = wouldLast(o, 40, 20, 11)
    expect(r.ok).toBe(false)
    expect(r.shortMin).toBeCloseTo((3 - 2.2) / (3 / 120), 6)
  })
  it('never counts below the floor as available', () => {
    const r = wouldLast(o, 10, 20, 11)
    expect(r.ok).toBe(false)
    expect(r.shortMin).toBeCloseTo(120, 6)
  })
})

describe('outageSummary', () => {
  it('counts, totals, longest and average', () => {
    expect(outageSummary([outage(0, 30), outage(10_000, 90)])).toEqual({
      count: 2,
      totalMin: 120,
      longestMin: 90,
      avgMin: 60,
    })
  })
  it('is all zero with no outages', () => {
    expect(outageSummary([])).toEqual({ count: 0, totalMin: 0, longestMin: 0, avgMin: 0 })
  })
})

describe('byHour', () => {
  it('splits each outage across the local hours it covers', () => {
    // 18:30 to 20:15 local
    const h = byHour([outage(at(2026, 11, 10, 18, 30), 105)])
    expect(h).toHaveLength(24)
    expect(h[18]).toBeCloseTo(30)
    expect(h[19]).toBeCloseTo(60)
    expect(h[20]).toBeCloseTo(15)
    expect(h.reduce((a, b) => a + b, 0)).toBeCloseTo(105)
  })
  it('wraps past midnight and adds outages together', () => {
    const h = byHour([outage(at(2026, 11, 10, 23, 30), 60), outage(at(2026, 11, 11, 23, 0), 30)])
    expect(h[23]).toBeCloseTo(60)
    expect(h[0]).toBeCloseTo(30)
  })
})

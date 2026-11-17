import { describe, expect, it } from 'vitest'
import { drawEfficiency, duration, hmm, meanSince, pushWindow, rollingMean, runtime } from './runtime'

const base = { soc: 87, floor: 20, capacityKwh: 11, efficiency: 0.92, drawW: 1400, now: 0 }

describe('runtime', () => {
  it('works out the energy above the floor and how long it lasts at a draw', () => {
    // 11 kWh, 87% → 20%, eff 0.92: 67% × 11 × 0.92 = 6.7804 kWh; at 1400 W → 290.6 min
    const r = runtime(base)
    expect(r.state).toBe('ok')
    expect(r.availableKwh).toBeCloseTo(6.7804, 3)
    expect(r.minutes).toBeCloseTo(290.6, 0)
    expect(r.until).toBe(Math.round(r.minutes! * 60_000))
  })
  it('counts until from now', () => {
    const r = runtime({ ...base, now: 1_000_000 })
    expect(r.until).toBe(1_000_000 + Math.round(r.minutes! * 60_000))
  })
  it('is at the floor (0 min, never negative) at or below the shutdown level', () => {
    const r = runtime({ ...base, soc: 20 })
    expect(r).toMatchObject({ state: 'at-floor', minutes: 0, availableKwh: 0 })
    expect(runtime({ ...base, soc: 15 }).availableKwh).toBe(0)
    expect(runtime({ ...base, soc: 15 }).minutes).toBe(0)
  })
  it('needs a capacity', () => {
    expect(runtime({ ...base, capacityKwh: null })).toMatchObject({ state: 'no-capacity', minutes: null, until: null })
  })
  it('treats under 20 W (or no reading) as no draw: solar is covering the home', () => {
    expect(runtime({ ...base, drawW: 10 })).toMatchObject({ state: 'solar', minutes: null, until: null })
    expect(runtime({ ...base, drawW: null }).state).toBe('solar')
    expect(runtime({ ...base, drawW: 10 }).availableKwh).toBeCloseTo(6.7804, 3)
  })
})

describe('rollingMean', () => {
  it('averages the samples inside the window', () => {
    expect(rollingMean([[0, 100], [60_000, 300]], 90_000, 300_000)).toBe(200)
  })
  it('is null with nothing in the window', () => {
    expect(rollingMean([[0, 100]], 400_000, 300_000)).toBeNull()
    expect(rollingMean([], 0, 300_000)).toBeNull()
  })
})

describe('meanSince (outage discharge)', () => {
  const buf: [number, number][] = [[0, 0], [60_000, 0], [120_000, 1200], [180_000, 1400]]
  it('averages only the samples since the grid went down', () => {
    expect(meanSince(buf, 200_000, 300_000, 120_000)).toBe(1300)
  })
  it('falls back to the whole window with no samples since then (or no start known)', () => {
    expect(meanSince(buf, 200_000, 300_000, 190_000)).toBe(650)
    expect(meanSince(buf, 200_000, 300_000, null)).toBe(650)
  })
})

describe('pushWindow', () => {
  it('appends and drops samples older than the window', () => {
    const b = pushWindow([[0, 1], [100_000, 2]], 350_000, 3, 300_000)
    expect(b).toEqual([[100_000, 2], [350_000, 3]])
  })
})

describe('formatting', () => {
  it('duration reads h and min', () => {
    expect(duration(290.6)).toBe('4 h 50 min') // rounded down: an estimate should not promise more
    expect(duration(45.2)).toBe('45 min')
    expect(duration(120)).toBe('2 h 0 min')
    expect(duration(0)).toBe('0 min')
  })
  it('hmm is an h:mm clock', () => {
    expect(hmm(42 * 60_000)).toBe('0:42')
    expect(hmm((2 * 60 + 5) * 60_000 + 59_000)).toBe('2:05')
  })
})

describe('drawEfficiency', () => {
  it('applies the efficiency to a load-side draw (the battery must also cover its losses)', () => {
    expect(drawEfficiency('load', 0.92)).toBe(0.92)
  })
  it('does not apply it again to a battery-side draw (battery_w already includes the losses)', () => {
    expect(drawEfficiency('battery', 0.92)).toBe(1)
  })
})

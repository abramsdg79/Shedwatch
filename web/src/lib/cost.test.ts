import { describe, expect, it } from 'vitest'
import { costView, fixedCharges, leadEdges, marginalRate, monthProjection, priceDays, tariffOn } from './cost'
import type { EnergyDay, Tariff } from './types'

const t: Tariff = {
  from: '2026-07-01',
  vat: 0.15,
  fixed_monthly: 210,
  fixed_daily: 0,
  blocks: [
    [350, 2.9046],
    [150, 3.3318],
    [0, 3.7964],
  ],
}
const midnight = (iso: string, plus = 0) => {
  const [y, m, day] = iso.split('-').map(Number)
  return new Date(y, m - 1, day + plus).getTime() / 1000
}
const d = (iso: string, kwh: number) => ({ start: midnight(iso), kwh })
const range = (iso: string, n: number) => Array.from({ length: n }, (_, i) => ({ start: midnight(iso, i) }))
const close = (v: number) => expect.closeTo(v, 6)

describe('tariffOn', () => {
  const later = { ...t, from: '2027-07-01' }
  it('picks the latest tariff from on or before the date', () => {
    expect(tariffOn([t, later], '2026-06-30')).toBeNull()
    expect(tariffOn([t, later], '2026-07-01')).toBe(t)
    expect(tariffOn([t, later], '2027-06-30')).toBe(t)
    expect(tariffOn([t, later], '2027-07-01')).toBe(later)
    expect(tariffOn([later, t], '2027-08-01')).toBe(later)
    expect(tariffOn([], '2027-08-01')).toBeNull()
  })
})

describe('priceDays', () => {
  it('carries the block position across days in a month', () => {
    expect(priceDays([d('2026-11-01', 200), d('2026-11-02', 200)], [t])).toEqual([
      close(200 * 2.9046 * 1.15),
      close((150 * 2.9046 + 50 * 3.3318) * 1.15),
    ])
  })
  it('resets the blocks at a month change', () => {
    expect(priceDays([d('2026-10-31', 400), d('2026-11-01', 10)], [t])[1]).toBeCloseTo(10 * 2.9046 * 1.15)
  })
  it('reaches the last block beyond 500 kWh', () => {
    expect(priceDays([d('2026-11-01', 600)], [t])[0]).toBeCloseTo((350 * 2.9046 + 150 * 3.3318 + 100 * 3.7964) * 1.15)
  })
  it('gives null before any tariff', () => {
    expect(priceDays([d('2026-06-30', 5)], [t])[0]).toBeNull()
  })
  it("uses each day's tariff when it changes mid-range", () => {
    const next: Tariff = { ...t, from: '2027-07-01', vat: 0, blocks: [[0, 4]] }
    const p = priceDays([d('2027-06-30', 10), d('2027-07-01', 10)], [t, next])
    expect(p[0]).toBeCloseTo(10 * 2.9046 * 1.15)
    expect(p[1]).toBeCloseTo(40)
  })
  it('counts kWh from days without a tariff towards the month', () => {
    const late: Tariff = { ...t, from: '2026-11-02' }
    const p = priceDays([d('2026-11-01', 350), d('2026-11-02', 10)], [late])
    expect(p[0]).toBeNull()
    expect(p[1]).toBeCloseTo(10 * 3.3318 * 1.15)
  })
})

describe('fixedCharges', () => {
  it('prorates the monthly charge by days in the month', () => {
    expect(fixedCharges(range('2026-11-01', 15), [t])).toBeCloseTo(105 * 1.15)
  })
  it('adds the daily charge and skips days without a tariff', () => {
    const daily: Tariff = { ...t, fixed_monthly: 0, fixed_daily: 2 }
    expect(fixedCharges(range('2026-06-29', 4), [daily])).toBeCloseTo(2 * 2 * 1.15)
  })
})

describe('marginalRate', () => {
  it('is the incl.-VAT rate of the block reached', () => {
    expect(marginalRate(0, t)).toBeCloseTo(2.9046 * 1.15)
    expect(marginalRate(400, t)).toBeCloseTo(3.3318 * 1.15)
    expect(marginalRate(350, t)).toBeCloseTo(3.3318 * 1.15)
    expect(marginalRate(900, t)).toBeCloseTo(3.7964 * 1.15)
  })
})

describe('monthProjection', () => {
  it('prices the daily mean times days in the month through the blocks', () => {
    // 15 kWh/day over 30 days = 450 kWh
    expect(monthProjection(150, 10, 30, t)).toBeCloseTo((350 * 2.9046 + 100 * 3.3318) * 1.15)
    expect(monthProjection(0, 0, 30, t)).toBeNull() // nothing elapsed yet: no projection, not R0
  })
})

describe('leadEdges', () => {
  it('runs from the 1st of the first month to the range start', () => {
    expect(leadEdges(midnight('2026-11-04'))).toEqual([
      midnight('2026-11-01'),
      midnight('2026-11-02'),
      midnight('2026-11-03'),
      midnight('2026-11-04'),
    ])
  })
  it('is empty when the range starts on the 1st', () => {
    expect(leadEdges(midnight('2026-11-01'))).toEqual([])
  })
})

describe('costView', () => {
  const day = (iso: string, imp: number, load: number, coverage = 1) =>
    ({ start: midnight(iso), end: midnight(iso, 1), coverage, totals: { import: imp, load } }) as EnergyDay
  const now = new Date(2026, 10, 5, 12).getTime() // 5 Nov, noon

  it('prices the range after walking the lead days, and saved is energy only', () => {
    const lead = [day('2026-11-01', 340, 340), day('2026-11-02', 0, 0)]
    const days = [day('2026-11-03', 20, 30), day('2026-11-04', 0, 10), day('2026-11-05', 0, 0, 0.5)]
    const v = costView(lead, days, [t], now)!
    expect(v.grid).toBeCloseTo((10 * 2.9046 + 10 * 3.3318) * 1.15)
    expect(v.without).toBeCloseTo((10 * 2.9046 + 30 * 3.3318) * 1.15)
    expect(v.saved).toBeCloseTo(20 * 3.3318 * 1.15)
    expect(v.fixed).toBeCloseTo(3 * 7 * 1.15)
    expect(v.unpriced).toBe(0)
    expect(v.month!.mtdKwh).toBe(360)
    expect(v.month!.elapsedDays).toBeCloseTo(4.5)
    // 360 kWh over 4.5 days since 1 Nov → 80/day × 30
    expect(v.month!.projection).toBeCloseTo(monthProjection(360, 4.5, 30, t)!)
    expect(v.month!.fixedMtd).toBeCloseTo(5 * 7 * 1.15)
    expect(v.month!.fixedMonth).toBeCloseTo(210 * 1.15)
    expect(v.marginal).toBeCloseTo(3.3318 * 1.15)
  })

  it('is null without a tariff', () => {
    expect(costView([], [day('2026-11-05', 1, 1)], [], now)).toBeNull()
  })

  it('counts days before the first tariff as unpriced', () => {
    const v = costView([], [day('2026-06-30', 5, 5), day('2026-07-01', 5, 5)], [t], new Date(2026, 6, 1, 12).getTime())!
    expect(v.unpriced).toBe(1)
    expect(v.grid).toBeCloseTo(5 * 2.9046 * 1.15)
  })

  it('projects from elapsed time since the first recorded day, not sampled slots', () => {
    // 4 Nov: half the slots sampled but the counter saw the whole day's 30 kWh
    const days = [day('2026-11-03', 0, 0, 0), day('2026-11-04', 30, 30, 0.5), day('2026-11-05', 10, 10, 0.25)]
    const v = costView([], days, [t], now)!
    expect(v.month!.elapsedDays).toBeCloseTo(1.5)
    expect(v.month!.projection).toBeCloseTo(monthProjection(40, 1.5, 30, t)!)
  })

  it('charges fixed only for days with data', () => {
    const days = [day('2026-11-03', 0, 0, 0), day('2026-11-04', 30, 30, 0.5), day('2026-11-05', 10, 10, 0.25)]
    const v = costView([day('2026-11-01', 0, 0, 0), day('2026-11-02', 5, 5, 1)], days, [t], now)!
    expect(v.fixed).toBeCloseTo(2 * 7 * 1.15)
    expect(v.fixedDays).toBe(2)
    expect(v.month!.fixedMtd).toBeCloseTo(3 * 7 * 1.15)
  })

  it('gives null money, not 0, when no day in the range is priced', () => {
    const v = costView([], [day('2026-06-29', 5, 5), day('2026-06-30', 5, 5)], [t], now)!
    expect(v.unpriced).toBe(2)
    expect([v.grid, v.without, v.saved]).toEqual([null, null, null])
  })

  it('has no month line when the range does not reach today', () => {
    const v = costView([], [day('2026-11-03', 1, 1)], [t], now)!
    expect(v.month).toBeNull()
  })
})

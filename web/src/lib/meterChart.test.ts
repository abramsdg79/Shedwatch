import { describe, expect, it } from 'vitest'
import {
  balanceColumns,
  chartWindow,
  diffText,
  entryLabel,
  forecastFan,
  gapAt,
  gapText,
  markers,
  labelledSteps,
  midAfter,
  showRange,
  ratioDomain,
  resetSteps,
  usageRows,
} from './meterChart'
import type { MeterCheck, MeterEntryView, MeterForecast, MeterInterval, MeterView } from './types'

const H = 3_600_000
const T0 = new Date(2026, 11, 1, 0, 0).getTime()

const check = (d: number, label: MeterCheck['label'] = 'match'): MeterCheck => ({
  expected_kwh: 160,
  actual_kwh: 160 + d,
  discrepancy_kwh: d,
  import_kwh: 10,
  label,
  gap: false,
})

const entry = (id: number, tsMs: number, over: Partial<MeterEntryView> = {}): MeterEntryView => ({
  id,
  ts_ms: tsMs,
  kind: 'reading',
  balance_kwh: 100,
  loaded_kwh: null,
  amount_rand: null,
  voucher_id: null,
  photo: null,
  note: null,
  label: null,
  created_ms: tsMs,
  role: 'open',
  check: null,
  ...over,
})

const forecast = (over: Partial<MeterForecast> = {}): MeterForecast => ({
  floor_kwh: 100,
  floor_default: true,
  typical_days: 5,
  pess_days: 3,
  typical_at_ms: T0 + 10 * H + 5 * 24 * H,
  pess_at_ms: T0 + 10 * H + 3 * 24 * H,
  ...over,
})

const view = (over: Partial<MeterView> = {}): MeterView => ({
  settings: { enabled: true, floor_kwh: null, warn_days: 7, remind_days: 3 },
  estimate: { ts_ms: T0 + 10 * H, mid: 150, low: 140, high: 155, stale_since_ms: null },
  rates: { typical_kwh_day: 10, worst_kwh_day: 13, days: 14 },
  forecast: forecast(),
  factor: { value: null, ratios: [], bypass: false, under: false },
  entries: [],
  intervals: [],
  series: [],
  gaps: [],
  vouchers: [],
  in_hand_kwh: 0,
  stage: 'quiet',
  last_anchor_ms: null,
  ...over,
})

describe('balanceColumns', () => {
  it('keeps mid solid outside gaps and dotted across them, joined at both ends', () => {
    const s: MeterView['series'] = [0, 1, 2, 3, 4].map((h) => [T0 + h * H, 200 - h, 195 - h])
    const gap = { from_s: (T0 + 1.5 * H) / 1000, to_s: (T0 + 2.5 * H) / 1000, filled_kwh: 1, worst_kwh: 2 }
    const c = balanceColumns(s, [gap])
    expect(c.x).toEqual(s.map((p) => p[0] / 1000))
    expect(c.mid).toEqual([200, 199, null, 197, 196])
    expect(c.dotted).toEqual([null, 199, 198, 197, null])
    expect(c.band).toEqual([200, 199, 198, 197, 196])
    expect(c.low).toEqual([195, 194, 193, 192, 191])
  })
  it('keeps both points of a reset step', () => {
    const s: MeterView['series'] = [
      [T0, 170, 170],
      [T0 + H, 160, 158],
      [T0 + H, 155, 155],
    ]
    expect(balanceColumns(s, []).mid).toEqual([170, 160, 155])
  })
})

describe('chartWindow', () => {
  const D = 24 * H
  const NOW = T0 + 10 * H
  it('extends to the forecast end, but at most a range length (7 days at least) past now', () => {
    const v = view() // typical_at = now + 5 d
    expect(chartWindow(NOW - 6 * D, NOW + D, NOW, v)).toEqual({ min: NOW - 6 * D, max: v.forecast!.typical_at_ms })
    const far = view({ forecast: forecast({ typical_at_ms: NOW + 45 * D, pess_at_ms: NOW + 40 * D }) })
    expect(chartWindow(NOW - 6 * D, NOW + D, NOW, far)).toEqual({ min: NOW - 6 * D, max: NOW + 7 * D })
    // a 30-day range may look 30 days ahead
    expect(chartWindow(NOW - 29 * D, NOW + D, NOW, far)).toEqual({ min: NOW - 29 * D, max: NOW + 30 * D })
  })
  it('ignores null ends and never shrinks the range', () => {
    const v = view({ forecast: forecast({ typical_days: null, typical_at_ms: null, pess_at_ms: T0 }) })
    expect(chartWindow(T0 - H, T0 + 24 * H, T0, v)).toEqual({ min: T0 - H, max: T0 + 24 * H })
    expect(chartWindow(T0 - H, T0 + H, T0, view({ forecast: null }))).toEqual({ min: T0 - H, max: T0 + H })
  })
})

describe('showRange', () => {
  const e = (mid: number, low: number, high: number) => ({ ts_ms: 0, mid, low, high, stale_since_ms: null })
  it('hides a range that rounds to the estimate itself', () => {
    expect(showRange(e(631, 631, 631))).toBe(false)
    expect(showRange(e(631, 630.6, 631.4))).toBe(false)
    expect(showRange(e(631, 630.4, 631))).toBe(true)
    expect(showRange(e(631, 631, 631.6))).toBe(true)
  })
})

describe('forecastFan', () => {
  it('runs mid to typical_at and low to pess_at, down to the floor', () => {
    const v = view()
    expect(forecastFan(v)).toEqual({
      mid: { t0: T0 + 10 * H, v0: 150, t1: v.forecast!.typical_at_ms, v1: 100 },
      low: { t0: T0 + 10 * H, v0: 140, t1: v.forecast!.pess_at_ms, v1: 100 },
    })
  })
  it('skips an end that is null or already reached', () => {
    const f = forecastFan(view({ forecast: forecast({ typical_days: null, typical_at_ms: null, pess_days: null, pess_at_ms: T0 + 10 * H }) }))
    expect(f).toEqual({ mid: null, low: null })
    expect(forecastFan(view({ estimate: null }))).toEqual({ mid: null, low: null })
  })
})

describe('midAfter', () => {
  const s: MeterView['series'] = [
    [T0, 200, 200],
    [T0 + H, 300, 300],
  ]
  it('is the first point after the time: the balance after a load', () => {
    expect(midAfter(s, T0 + H / 2)).toBe(300)
    expect(midAfter(s, T0 - 1)).toBe(200)
  })
  it('is null after the series', () => {
    expect(midAfter(s, T0 + H)).toBeNull()
    expect(midAfter([], T0)).toBeNull()
  })
})

describe('markers and labels', () => {
  it('uses the override, then the check, then match', () => {
    expect(entryLabel(entry(1, T0, { check: check(-9, 'discrepancy'), label: 'unrecorded_topup' }))).toBe('unrecorded_topup')
    expect(entryLabel(entry(1, T0, { check: check(-9, 'discrepancy') }))).toBe('discrepancy')
    expect(entryLabel(entry(1, T0))).toBeNull()
  })
  it('dots readings, diamonds top-ups, and puts a top-up without a balance on the line', () => {
    const v = view({
      series: [
        [T0, 200, 200],
        [T0 + 2 * H, 180, 180],
      ],
      entries: [
        entry(1, T0, { balance_kwh: 200 }),
        entry(2, T0 + H, { kind: 'topup', balance_kwh: null, loaded_kwh: 50 }),
        entry(3, T0 + 2 * H, { balance_kwh: 181, check: check(25, 'unrecorded_topup') }),
        entry(4, T0 + 9 * H, { kind: 'topup', balance_kwh: null, loaded_kwh: 50 }),
      ],
    })
    expect(markers(v)).toEqual([
      { tMs: T0, kwh: 200, shape: 'dot', tone: 'match' },
      { tMs: T0 + H, kwh: 180, shape: 'diamond', tone: 'match' },
      { tMs: T0 + 2 * H, kwh: 181, shape: 'dot', tone: 'unrecorded_topup' },
    ])
  })
})

describe('resetSteps', () => {
  const v = view({
    series: [
      [T0, 170, 170],
      [T0 + H, 160.2, 158],
      [T0 + H, 155, 155],
      [T0 + 2 * H, 150, 150],
      [T0 + 2 * H, 150.5, 150.5],
    ],
    entries: [
      entry(1, T0, { balance_kwh: 170 }),
      entry(2, T0 + H, { balance_kwh: 155, check: check(-5.2, 'discrepancy') }),
      entry(3, T0 + 2 * H, { balance_kwh: 150.5, check: check(0.5) }),
    ],
  })
  it('labels each duplicate-ts step with the check of the entry there', () => {
    expect(resetSteps(v)).toEqual([
      { tMs: T0 + H, from: 160.2, to: 155, discrepancy: -5.2, label: 'discrepancy' },
      { tMs: T0 + 2 * H, from: 150, to: 150.5, discrepancy: 0.5, label: 'match' },
    ])
  })
  it('labels only discrepancies and unrecorded top-ups, and nothing on a narrow chart', () => {
    expect(labelledSteps(resetSteps(v), 800).map((s) => s.tMs)).toEqual([T0 + H])
    expect(labelledSteps(resetSteps(v), 599)).toEqual([])
  })
})

describe('gaps', () => {
  const g = {
    from_s: new Date(2026, 11, 1, 23, 40).getTime() / 1000,
    to_s: new Date(2026, 11, 2, 6, 10).getTime() / 1000,
    filled_kwh: 3.14,
    worst_kwh: 6,
  }
  it('describes the gap', () => expect(gapText(g)).toBe('no data 23:40–06:10, filled from typical use (3.1 kWh)'))
  it('finds the gap under the cursor', () => {
    expect(gapAt([g], g.from_s + 60)).toBe(g)
    expect(gapAt([g], g.to_s + 60)).toBeNull()
  })
})

describe('usageRows', () => {
  const iv = (inverter: number, meter: number): MeterInterval => ({
    from_ms: T0,
    to_ms: T0 + 24 * H,
    inverter_kwh: inverter,
    meter_kwh: meter,
    loaded_kwh: 0,
    gap: false,
    label: 'match',
    to_entry: 2,
  })
  it('gives the difference, its % of the inverter and the ratio', () => {
    const [r] = usageRows([iv(20, 21)])
    expect(r.diff).toBeCloseTo(1)
    expect(r.pct).toBeCloseTo(5)
    expect(r.ratio).toBeCloseTo(1.05)
    expect(diffText(r)).toBe('+1.0 kWh (+5%)')
  })
  it('leaves out the % and ratio when the inverter counted (almost) nothing', () => {
    const [a, b] = usageRows([iv(0, 2), iv(0.5, 0.2)])
    expect(a.pct).toBeNull()
    expect(a.ratio).toBeNull()
    expect(diffText(a)).toBe('+2.0 kWh')
    expect(b.ratio).toBeNull()
    expect(b.pct).toBeNull()
    expect(diffText(b)).toBe('−0.3 kWh')
  })
})

describe('ratioDomain', () => {
  it('always shows the band, widens to the data and stays bounded', () => {
    expect(ratioDomain([])).toEqual({ min: 0.9, max: 1.1 })
    expect(ratioDomain([1.2, null, 0.8])).toEqual({ min: 0.8, max: 1.2 })
    expect(ratioDomain([5, 0.1])).toEqual({ min: 0.5, max: 2 })
  })
})

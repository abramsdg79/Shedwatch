import { describe, expect, it } from 'vitest'
import { dataQuality, dayEdges, inverterVerdict, median, plan, summarise } from './analysis'
import type { EnergyDay, EnergyNight, SystemSpec } from './types'

const day = (o: Partial<EnergyDay> = {}): EnergyDay => ({
  start: 0, end: 86_400, coverage: 1,
  totals: { pv: 4, load: 10, import: 6, export: 0, charge: 1, discharge: 1 },
  home_from_solar: 4, home_from_battery: 1, home_from_grid: 5,
  import_daylight: 2, import_dark: 4, peak_load_w: 2000, peak_load_ts: null, heavy_min: 0,
  peak_pv_w: 1500, soc_min: 90, soc_max: 100, daylight_min: 600, full_daylight_min: 100,
  outage_min: 0, outage_soc_drop: 0, load_hourly: Array(24).fill(null), import_hourly: Array(24).fill(null),
  pv1_kwh: 2, pv2_kwh: 2, throttled_kwh: null, ...o,
})

/** A night from 18:00 to 06:00 using `kwh` evenly. */
const night = (kwh: number, coverage = 1): EnergyNight => {
  const start = new Date(2026, 10, 16, 18).getTime() / 1000
  const end = start + 12 * 3600
  const curve: [number, number][] = Array.from({ length: 13 }, (_, h) => [start + h * 3600, (kwh * h) / 12])
  return { start, end, coverage, shortfall_kwh: kwh, need_kwh: kwh, avg_load_w: (kwh / 12) * 1000, soc_start: 100, import_kwh: 0, soc_min: null, curve }
}

const sys: SystemSpec = { inverter_w: 5000, battery_kwh: 10, pv_kwp: null, shutdown_soc: 20, efficiency: 1 }

describe('dayEdges', () => {
  const now = new Date(2026, 10, 17, 9, 30).getTime()
  it('7d ends with today', () => {
    const e = dayEdges({ key: '7d' }, now)
    expect(e).toHaveLength(8)
    expect(e[0]).toBe(new Date(2026, 10, 11).getTime() / 1000)
    expect(e[7]).toBe(new Date(2026, 10, 18).getTime() / 1000)
  })
  it('custom includes both dates', () => {
    const e = dayEdges({ key: 'custom', from: '2026-10-30', to: '2026-11-02' }, now)
    expect(e).toHaveLength(5)
    expect(e[0]).toBe(new Date(2026, 9, 30).getTime() / 1000)
  })
})

describe('summarise', () => {
  it('adds up days with data only', () => {
    const s = summarise([day(), day(), day({ coverage: 0 })])
    expect(s.totals.import).toBe(12)
    expect(s.average.import).toBe(6)
    expect(s.days).toBe(2)
    expect(s.selfSufficiency).toBeCloseTo(0.5)
    expect(s.importDark).toBe(8)
  })
  it('data quality counts full days', () => {
    expect(dataQuality([day(), day({ coverage: 0.4 }), day({ coverage: 0 })], 86_400)).toEqual({ withData: 2, full: 1, enough: false })
  })
  it('leaves out the day still in progress', () => {
    // 7d range: six finished full days, then today (so far) at 40%.
    const days = [...Array.from({ length: 6 }, (_, i) => day({ start: i * 86_400, end: (i + 1) * 86_400 })),
      day({ start: 6 * 86_400, end: 7 * 86_400, coverage: 0.4 })]
    expect(dataQuality(days, 6.5 * 86_400)).toEqual({ withData: 6, full: 6, enough: true })
  })
  it('a finished range shorter than a week is enough when every day is full', () => {
    const days = Array.from({ length: 3 }, (_, i) => day({ start: i * 86_400, end: (i + 1) * 86_400 }))
    expect(dataQuality(days, 10 * 86_400).enough).toBe(true)
    expect(dataQuality([...days.slice(0, 2), day({ start: 2 * 86_400, end: 3 * 86_400, coverage: 0.5 })], 10 * 86_400).enough).toBe(false)
  })
  it('a range of only today is not enough', () => {
    expect(dataQuality([day({ coverage: 0.5 })], 43_200).enough).toBe(false)
  })
  it('a long range still needs a week of full days', () => {
    const days = Array.from({ length: 30 }, (_, i) => day({ start: i * 86_400, end: (i + 1) * 86_400, coverage: i < 25 ? 0 : 1 }))
    expect(dataQuality(days, 30 * 86_400)).toEqual({ withData: 5, full: 5, enough: false })
  })
})

describe('median', () => {
  it('odd and even', () => {
    expect(median([3, 1, 2])).toBe(2)
    expect(median([4, 1, 2, 3])).toBe(2.5)
    expect(median([])).toBeNull()
  })
})

describe('plan', () => {
  const input = { capacityKwh: 10, shutdownSoc: 20, reserveHours: 0, startSoc: 100, efficiency: 1 }
  it('needs a share of the battery per night', () => {
    const p = plan([night(4), night(6)], input)
    expect(p.floor).toBe(20)
    expect(p.availableKwh).toBeCloseTo(8)
    expect(p.typicalPct).toBeCloseTo(50)
    expect(p.worstPct).toBeCloseTo(60)
    expect(p.worstStart).toBeCloseTo(80)
    expect(p.covered).toBe(2)
    expect(p.typicalFloorMin).toBeNull()
  })
  it('a long night hits the floor and the rest comes from the grid', () => {
    const p = plan([night(12)], input)
    const n = p.nights[0]
    expect(n.covered).toBe(false)
    expect(n.savedKwh).toBeCloseTo(8)
    expect(n.gridKwh).toBeCloseTo(4)
    // 8 of 12 kWh used after 8 h: 02:00, i.e. 26 h after the start day's midnight
    expect(p.typicalFloorMin).toBe(26 * 60)
    expect(p.worstStart).toBeCloseTo(140)
  })
  it('an outage reserve raises the floor', () => {
    // 1 kW average load, 2 h reserve, 10 kWh: 20%
    const p = plan([night(12)], { ...input, reserveHours: 2 })
    expect(p.reservePct).toBeCloseTo(20)
    expect(p.floor).toBe(40)
  })
  it('skips nights with gaps', () => {
    expect(plan([night(4, 0.5)], input).nights).toHaveLength(0)
  })
})

describe('inverterVerdict', () => {
  it('ok well under the rating', () => expect(inverterVerdict([day()], sys).tone).toBe('ok'))
  it('tight near it', () => expect(inverterVerdict([day({ peak_load_w: 4900 })], sys).tone).toBe('tight'))
})

import { describe, expect, it } from 'vitest'
import { batteryLine, hasDetails, inverterLine, solarLine, warrantyStatus } from './system'
import type { SystemInfo } from './types'

const now = new Date(2026, 10, 18, 9, 0).getTime()

describe('warrantyStatus', () => {
  it('gives years and months left', () => {
    expect(warrantyStatus('2031-05-01', now)).toEqual({ text: 'until 2031-05-01 · 4 y 5 m left', level: 'ok' })
  })
  it('is "soon" under six months', () => {
    expect(warrantyStatus('2027-03-01', now)).toEqual({ text: 'until 2027-03-01 · 3 m left', level: 'soon' })
  })
  it('counts days in the last month', () => {
    expect(warrantyStatus('2026-12-01', now)).toEqual({ text: 'until 2026-12-01 · 13 days left', level: 'soon' })
    expect(warrantyStatus('2026-11-18', now)).toEqual({ text: 'until 2026-11-18 · ends today', level: 'soon' })
  })
  it('is expired after the date', () => {
    expect(warrantyStatus('2026-11-01', now)).toEqual({ text: 'expired 2026-11-01', level: 'expired' })
  })
  it('is null without a valid date', () => {
    expect(warrantyStatus(null, now)).toBeNull()
    expect(warrantyStatus('soon', now)).toBeNull()
  })
})

describe('part lines', () => {
  it('describes an inverter', () => {
    expect(inverterLine({ make: 'Sunsynk', model: '5K-SG01LP1', rated_kw: 5, count: 1, installed: null, warranty_until: null })).toBe(
      'Sunsynk 5K-SG01LP1 · 5 kW',
    )
    expect(inverterLine({ make: null, model: null, rated_kw: 8, count: 2, installed: null, warranty_until: null })).toBe(
      '2 × Inverter · 8 kW each',
    )
  })
  it('describes batteries', () => {
    expect(batteryLine({ make: 'Hubble', model: 'AM-2', kwh: 5.5, count: 2, installed: null, warranty_until: null })).toBe(
      '2 × Hubble AM-2 · 5.5 kWh each',
    )
    expect(batteryLine({ make: 'Hubble', model: null, kwh: null, count: 1, installed: null, warranty_until: null })).toBe('Hubble')
  })
  it('describes a solar string', () => {
    expect(solarLine({ name: 'PV1', panels: 6, panel_w: 550, facing: 'North', installed: null, warranty_until: null }, 0)).toBe(
      'PV1: 6 × 550 W · North',
    )
    expect(solarLine({ name: null, panels: null, panel_w: null, facing: null, installed: null, warranty_until: null }, 1)).toBe('String 2')
  })
})

describe('hasDetails', () => {
  const base: SystemInfo = {
    name: 'x', inverter_w: 5000, battery_kwh: null, pv_kwp: null, shutdown_soc: 20, efficiency: 0.92,
    inverter: [], battery: [], solar: [],
  }
  it('is false with nothing described', () => {
    expect(hasDetails(base)).toBe(false)
  })
  it('is true with any part', () => {
    expect(hasDetails({ ...base, solar: [{ name: 'PV1', panels: null, panel_w: null, facing: null, installed: null, warranty_until: null }] })).toBe(true)
  })
})

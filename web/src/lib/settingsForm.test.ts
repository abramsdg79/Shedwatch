import { describe, expect, it } from 'vitest'
import { accessStatusText, blankBattery, numOrNull, parseThresholds, setLocation, tidyAlerts, tidySystem, tidyTariffs } from './settingsForm'
import type { AlertsSettings, SystemSettings } from './types'

describe('numOrNull', () => {
  it('turns blanks and junk into null', () => {
    expect(numOrNull(5)).toBe(5)
    expect(numOrNull('5.5')).toBe(5.5)
    expect(numOrNull('')).toBeNull()
    expect(numOrNull(null)).toBeNull()
    expect(numOrNull(undefined)).toBeNull()
    expect(numOrNull(Number.NaN)).toBeNull()
  })
})

describe('parseThresholds', () => {
  it('reads a comma list', () => {
    expect(parseThresholds('50, 20')).toEqual([50, 20])
    expect(parseThresholds(' 30 ')).toEqual([30])
    expect(parseThresholds('')).toEqual([])
  })
  it('rejects bad entries', () => {
    expect(parseThresholds('50, x')).toBeNull()
    expect(parseThresholds('0')).toBeNull()
    expect(parseThresholds('100')).toBeNull()
  })
})

describe('tidySystem', () => {
  it('blanks become null, counts default to 1, empty parts are dropped', () => {
    const s: SystemSettings = {
      name: '  Home ', inverter_w: null, battery_kwh: '' as unknown as null, pv_kwp: null, shutdown_soc: null, efficiency: null,
      location: null, latitude: null, longitude: null, location_label: null,
      inverter: [{ make: '', model: '5K', rated_kw: '5' as unknown as number, count: 0, installed: '', warranty_until: '2034-03-01' }],
      battery: [blankBattery()],
      solar: [],
    }
    expect(tidySystem(s)).toEqual({
      name: 'Home', inverter_w: null, battery_kwh: null, pv_kwp: null, shutdown_soc: null, efficiency: null,
      location: null, latitude: null, longitude: null, location_label: null,
      inverter: [{ make: null, model: '5K', rated_kw: 5, count: 1, installed: null, warranty_until: '2034-03-01' }],
      battery: [],
      solar: [],
    })
  })
})

describe('tidySystem location', () => {
  const base: SystemSettings = {
    name: null, inverter_w: null, battery_kwh: null, pv_kwp: null, shutdown_soc: null, efficiency: null,
    location: null, latitude: null, longitude: null, location_label: null,
    inverter: [], battery: [], solar: [],
  }
  it('round-trips the four fields', () => {
    const s = { ...base, location: 'Suburb, Province', latitude: -26.2, longitude: 28.04, location_label: 'Suburb, Province, Country' }
    const t = tidySystem(s)
    expect(t.location).toBe('Suburb, Province')
    expect(t.latitude).toBe(-26.2)
    expect(t.longitude).toBe(28.04)
    expect(t.location_label).toBe('Suburb, Province, Country')
  })
  it('blank strings become null', () => {
    const t = tidySystem({ ...base, location: '  ', latitude: '' as unknown as null, longitude: '' as unknown as null, location_label: '' })
    expect([t.location, t.latitude, t.longitude, t.location_label]).toEqual([null, null, null, null])
  })
  it('numeric strings become numbers', () => {
    const t = tidySystem({ ...base, latitude: '-26.2' as unknown as number, longitude: '28.04' as unknown as number })
    expect(t.latitude).toBe(-26.2)
    expect(t.longitude).toBe(28.04)
  })
})

describe('setLocation', () => {
  const looked = (): SystemSettings => ({
    name: null, inverter_w: null, battery_kwh: null, pv_kwp: null, shutdown_soc: null, efficiency: null,
    location: 'Suburb, Province', latitude: -26.5, longitude: 28.25, location_label: 'Suburb, Province, Country',
    inverter: [], battery: [], solar: [],
  })
  it('clearing the name clears the coordinates and label', () => {
    for (const blank of ['', '   ', null]) {
      const s = looked()
      setLocation(s, blank)
      expect([s.latitude, s.longitude, s.location_label]).toEqual([null, null, null])
      expect(s.location).toBe(blank)
    }
  })
  it('editing the name keeps them (the server looks the new one up)', () => {
    const s = looked()
    setLocation(s, 'Suburb, Prov')
    expect(s.location).toBe('Suburb, Prov')
    expect([s.latitude, s.longitude]).toEqual([-26.5, 28.25])
  })
})

describe('tidyAlerts', () => {
  it('keeps numbers numeric', () => {
    const a = { soc_thresholds: [50], outage_runtime_min: '45' } as unknown as AlertsSettings
    expect(tidyAlerts(a).outage_runtime_min).toBe(45)
  })
})

describe('tidyTariffs', () => {
  it('numbers the blocks and drops empty rows', () => {
    expect(
      tidyTariffs([{ from: '2026-07-01', vat: '0.15' as unknown as number, fixed_monthly: 210, fixed_daily: 0, blocks: [['350', '2.9'] as unknown as [number, number], [null, null] as unknown as [number, number]] }]),
    ).toEqual([{ from: '2026-07-01', vat: 0.15, fixed_monthly: 210, fixed_daily: 0, blocks: [[350, 2.9]] }])
  })
})

describe('accessStatusText', () => {
  it('says whether viewing needs a login', () => {
    expect(accessStatusText(false)).toBe('Dashboard is open to anyone who can reach it.')
    expect(accessStatusText(true)).toBe('Viewing needs a login.')
  })
})

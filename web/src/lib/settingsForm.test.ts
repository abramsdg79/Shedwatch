import { describe, expect, it } from 'vitest'
import { blankBattery, numOrNull, parseThresholds, tidyAlerts, tidySystem, tidyTariffs } from './settingsForm'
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
      inverter: [{ make: '', model: '5K', rated_kw: '5' as unknown as number, count: 0, installed: '', warranty_until: '2034-03-01' }],
      battery: [blankBattery()],
      solar: [],
    }
    expect(tidySystem(s)).toEqual({
      name: 'Home', inverter_w: null, battery_kwh: null, pv_kwp: null, shutdown_soc: null, efficiency: null,
      inverter: [{ make: null, model: '5K', rated_kw: 5, count: 1, installed: null, warranty_until: '2034-03-01' }],
      battery: [],
      solar: [],
    })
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

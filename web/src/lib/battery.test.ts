import { describe, expect, it } from 'vitest'
import { plan } from './analysis'
import { capacityState, planFor, resolveBattery } from './battery'
import type { EnergyAnalysis, EnergyNight } from './types'

const none = { inputCapacity: null, configKwh: null, estimateKwh: null, inputShutdown: null, registerShutdown: null, configShutdown: 20 }

describe('resolveBattery: capacity', () => {
  it('uses the planner input over config and estimate', () => {
    const r = resolveBattery({ ...none, inputCapacity: 8, configKwh: 10.6, estimateKwh: 9.9 })
    expect(r).toMatchObject({ capacityKwh: 8, capacitySource: 'input' })
  })
  it('uses config over the estimate', () => {
    const r = resolveBattery({ ...none, configKwh: 10.6, estimateKwh: 9.9 })
    expect(r).toMatchObject({ capacityKwh: 10.6, capacitySource: 'config' })
  })
  it('falls back to the estimate with no input and no config', () => {
    const r = resolveBattery({ ...none, estimateKwh: 9.9 })
    expect(r).toMatchObject({ capacityKwh: 9.9, capacitySource: 'estimate' })
  })
  it('is null when nothing is known', () => {
    expect(resolveBattery(none)).toMatchObject({ capacityKwh: null, capacitySource: null })
  })
  it('treats a zero config or estimate as unknown (as batteryKwh did)', () => {
    expect(resolveBattery({ ...none, configKwh: 0, estimateKwh: 9.9 })).toMatchObject({ capacityKwh: 9.9, capacitySource: 'estimate' })
    expect(resolveBattery({ ...none, configKwh: 0, estimateKwh: 0 })).toMatchObject({ capacityKwh: null, capacitySource: null })
  })
})

describe('resolveBattery: shutdown floor', () => {
  it('uses the input first', () => {
    expect(resolveBattery({ ...none, inputShutdown: 15, registerShutdown: 25, configShutdown: 20 })).toMatchObject({ floor: 15, floorSource: 'input' })
  })
  it('then the inverter register', () => {
    expect(resolveBattery({ ...none, registerShutdown: 25, configShutdown: 20 })).toMatchObject({ floor: 25, floorSource: 'inverter' })
  })
  it('then config', () => {
    expect(resolveBattery({ ...none, configShutdown: 20 })).toMatchObject({ floor: 20, floorSource: 'config' })
  })
  it('keeps a 0% input or register (0 is a real level)', () => {
    expect(resolveBattery({ ...none, inputShutdown: 0, registerShutdown: 25 })).toMatchObject({ floor: 0, floorSource: 'input' })
    expect(resolveBattery({ ...none, registerShutdown: 0 })).toMatchObject({ floor: 0, floorSource: 'inverter' })
  })
})

describe('planFor', () => {
  const night: EnergyNight = { start: 0, end: 36_000, coverage: 1, shortfall_kwh: 0, need_kwh: 4, avg_load_w: 400, soc_start: 100, import_kwh: 0, soc_min: null, curve: [] }
  const a = {
    days: [],
    nights: [night],
    capacity_estimate: null,
    outages: [],
    tariffs: [],
    system: { inverter_w: 5000, battery_kwh: 10, pv_kwp: null, shutdown_soc: 20, efficiency: 0.9 },
  } satisfies EnergyAnalysis
  const inputs = { reserve: 2, start: 100 }

  it('is null without an analysis or a capacity', () => {
    const r = resolveBattery({ ...none, configKwh: 10 })
    expect(planFor(null, r, inputs)).toBeNull()
    expect(planFor(a, resolveBattery(none), inputs)).toBeNull()
  })
  it('plans with the resolved capacity and floor', () => {
    const r = resolveBattery({ ...none, configKwh: 10, registerShutdown: 25 })
    expect(planFor(a, r, inputs)).toEqual(
      plan(a.nights, { capacityKwh: 10, shutdownSoc: 25, reserveHours: 2, startSoc: 100, efficiency: 0.9 }),
    )
  })
})

describe('capacityState', () => {
  it('is loading until the system is known', () => {
    expect(capacityState(false, null)).toBe('loading')
    expect(capacityState(false, 11)).toBe('loading')
  })
  it('is missing only once the system is known without a capacity', () => {
    expect(capacityState(true, null)).toBe('missing')
    expect(capacityState(true, 0)).toBe('missing')
    expect(capacityState(true, 11)).toBe('ok')
  })
})

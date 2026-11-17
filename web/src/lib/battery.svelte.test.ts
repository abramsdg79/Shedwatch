import { describe, expect, it, vi } from 'vitest'

vi.mock('./api', () => ({ api: { settings: vi.fn(async () => null) } }))
import { batteryStore } from './battery.svelte'
import type { EnergyAnalysis, SystemSpec } from './types'

const sys = (o: Partial<SystemSpec> = {}): SystemSpec => ({
  inverter_w: 5000, battery_kwh: null, pv_kwp: null, shutdown_soc: 20, efficiency: 0.92, ...o,
})
const a = (est: EnergyAnalysis['capacity_estimate'], s = sys()): EnergyAnalysis => ({ days: [], nights: [], capacity_estimate: est, outages: [], system: s, tariffs: [] })

describe('batteryStore.feed', () => {
  it('keeps the capacity estimate with the most evidence (largest drop), system from the latest feed', () => {
    batteryStore.feed(a({ kwh: 10.2, from_drop_pct: 60 })) // e.g. Battery tab, 30 days
    batteryStore.feed(a({ kwh: 9.1, from_drop_pct: 25 }, sys({ shutdown_soc: 15 }))) // Live, 7 days
    expect(batteryStore.resolved).toMatchObject({ capacityKwh: 10.2, capacitySource: 'estimate', floor: 15 })
    expect(batteryStore.system?.shutdown_soc).toBe(15)
    batteryStore.feed(a(null))
    expect(batteryStore.resolved.capacityKwh).toBe(10.2)
    batteryStore.feed(a({ kwh: 10.5, from_drop_pct: 80 }))
    expect(batteryStore.resolved.capacityKwh).toBe(10.5)
  })
})

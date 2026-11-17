import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import type { EnergyAnalysis, EnergyNight } from './types'

const night = (avg_load_w: number, coverage = 1) => ({ avg_load_w, coverage }) as EnergyNight
const analysis: EnergyAnalysis = {
  days: [],
  nights: [night(1000), night(1600), night(1500), night(9000, 0.2)],
  capacity_estimate: { kwh: 9.5, from_drop_pct: 40 },
  outages: [],
  tariffs: [],
  system: { inverter_w: 5000, battery_kwh: null, pv_kwp: null, shutdown_soc: 20, efficiency: 0.92 },
}
vi.mock('./api', () => ({ api: { energy: vi.fn(async () => analysis), settings: vi.fn(async () => null) } }))
import { api } from './api'
import { batteryStore } from './battery.svelte'
import { nightsStore } from './nights.svelte'

const fetches = () => vi.mocked(api.energy).mock.calls.length

describe('nightsStore (7-day typical night)', () => {
  beforeEach(() => {
    vi.useFakeTimers()
    vi.mocked(api.energy).mockClear()
  })
  afterEach(() => {
    vi.runOnlyPendingTimers()
    vi.useRealTimers()
  })

  it('fetches the last 7 days on start, every 10 min, and feeds the battery store', async () => {
    nightsStore.start()
    expect(fetches()).toBe(1)
    expect(vi.mocked(api.energy).mock.calls[0][0]).toHaveLength(8) // 7 days → 8 edges
    await vi.waitFor(() => expect(nightsStore.typicalW).toBe(1500)) // median of usable nights only
    expect(batteryStore.resolved.capacityKwh).toBe(9.5)
    vi.advanceTimersByTime(10 * 60_000)
    expect(fetches()).toBe(2)
    nightsStore.stop()
    vi.advanceTimersByTime(0)
    vi.advanceTimersByTime(20 * 60_000)
    expect(fetches()).toBe(2)
  })

  it('a stop then start in the same tick (tab switch) neither refetches nor restarts', async () => {
    nightsStore.start()
    expect(fetches()).toBe(1)
    nightsStore.stop()
    nightsStore.start()
    await vi.advanceTimersByTimeAsync(0)
    expect(fetches()).toBe(1)
    await vi.advanceTimersByTimeAsync(10 * 60_000)
    expect(fetches()).toBe(2)
    nightsStore.stop()
  })
})

import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import type { EnergyAnalysis, EnergyDay } from './types'

const day = (start: number) => ({ start, coverage: 1 }) as EnergyDay
const analysis = (days: EnergyDay[]): EnergyAnalysis => ({
  days,
  nights: [],
  capacity_estimate: null,
  outages: [],
  tariffs: [],
  system: { inverter_w: 5000, battery_kwh: null, pv_kwp: null, shutdown_soc: 20, efficiency: 0.92 },
})
vi.mock('./api', () => ({
  api: { energy: vi.fn(async (edges: number[]) => analysis(edges.slice(0, -1).map(day))), settings: vi.fn(async () => null) },
}))
import { api } from './api'
import { energyData } from './energyData.svelte'

const calls = () => vi.mocked(api.energy).mock.calls.map((c) => c[0] as number[])
const midnight = (y: number, m: number, d: number) => new Date(y, m - 1, d).getTime() / 1000

describe('energyData', () => {
  let stop: () => void
  beforeEach(() => {
    vi.useFakeTimers()
    vi.setSystemTime(new Date(2026, 10, 17, 12, 0)) // 17 Nov: last 7 days start 11 Nov
    vi.mocked(api.energy).mockClear()
    energyData.setRange({ key: '7d' })
    stop = energyData.use()
  })
  afterEach(async () => {
    stop()
    await vi.advanceTimersByTimeAsync(0)
    vi.useRealTimers()
  })

  it('fetches the range and its lead days (1st of the month to the range start)', async () => {
    await vi.waitFor(() => expect(energyData.data).not.toBeNull())
    expect(energyData.days[0].start).toBe(midnight(2026, 11, 11))
    expect(energyData.leadDays.map((d) => d.start)).toEqual(
      Array.from({ length: 10 }, (_, i) => midnight(2026, 11, 1 + i)),
    )
  })

  it('does not refetch unchanged lead days on a refresh', async () => {
    await vi.waitFor(() => expect(energyData.data).not.toBeNull())
    vi.mocked(api.energy).mockClear()
    await energyData.refresh()
    expect(calls()).toHaveLength(1) // the range only; the lead days come from the cache
    expect(energyData.leadDays).toHaveLength(10)
  })

  it('refetches lead days when their edges change', async () => {
    await vi.waitFor(() => expect(energyData.data).not.toBeNull())
    vi.mocked(api.energy).mockClear()
    energyData.setRange({ key: 'custom', from: '2026-11-05', to: '2026-11-08' })
    await vi.waitFor(() => expect(energyData.data).not.toBeNull())
    expect(calls()).toHaveLength(2)
    expect(energyData.leadDays).toHaveLength(4)
  })

  it('after a failed refresh for a new range, shows no data from the old range', async () => {
    await vi.waitFor(() => expect(energyData.data).not.toBeNull())
    vi.mocked(api.energy).mockRejectedValueOnce(new Error('down'))
    energyData.setRange({ key: '30d' })
    expect(energyData.data).toBeNull() // old 7-day data is not shown under "Last 30 days"
    await vi.waitFor(() => expect(energyData.failed).toBe(true))
    expect(energyData.data).toBeNull()
    expect(energyData.days).toEqual([])
    expect(energyData.leadDays).toEqual([])
    // back to the range the data was fetched for: it shows again
    vi.mocked(api.energy).mockRejectedValueOnce(new Error('down'))
    energyData.setRange({ key: '7d' })
    expect(energyData.data?.days).toHaveLength(7)
  })
})

import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import type { MeterView } from './types'

vi.mock('./meterApi', () => ({ meterApi: { meter: vi.fn() } }))
import { meterApi } from './meterApi'
import { meterStore } from './meter.svelte'

const v = (n: number) => ({ in_hand_kwh: n }) as MeterView

describe('meterStore', () => {
  beforeEach(() => {
    vi.useFakeTimers()
    vi.mocked(meterApi.meter).mockReset()
  })
  afterEach(() => vi.useRealTimers())

  it('loads on first use, refreshes every 5 min, and stops after the last user', async () => {
    let n = 0
    vi.mocked(meterApi.meter).mockImplementation(async () => v(++n))
    const a = meterStore.load()
    const b = meterStore.load()
    await vi.waitFor(() => expect(meterStore.view?.in_hand_kwh).toBe(1))
    expect(meterApi.meter).toHaveBeenCalledTimes(1)
    await vi.advanceTimersByTimeAsync(300_000)
    expect(meterStore.view?.in_hand_kwh).toBe(2)
    a()
    a() // a second call is a no-op
    await vi.advanceTimersByTimeAsync(300_000)
    expect(meterApi.meter).toHaveBeenCalledTimes(3)
    b()
    await vi.advanceTimersByTimeAsync(600_000)
    expect(meterApi.meter).toHaveBeenCalledTimes(3)
  })

  it('keeps the last view when a refresh fails', async () => {
    vi.mocked(meterApi.meter).mockResolvedValueOnce(v(7)).mockRejectedValueOnce(new Error('down'))
    vi.spyOn(console, 'warn').mockImplementation(() => {})
    const stop = meterStore.load()
    await vi.waitFor(() => expect(meterStore.view?.in_hand_kwh).toBe(7))
    await meterStore.reload()
    expect(meterStore.failed).toBe(true)
    expect(meterStore.view?.in_hand_kwh).toBe(7)
    stop()
  })
})

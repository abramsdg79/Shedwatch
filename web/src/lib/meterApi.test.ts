import { afterEach, describe, expect, it, vi } from 'vitest'
import { NO_ANSWER, meterApi } from './meterApi'
import type { NewMeterEntry } from './types'

afterEach(() => vi.unstubAllGlobals())

const entry: NewMeterEntry = {
  ts_ms: 1,
  kind: 'reading',
  balance_kwh: 79.04,
  loaded_kwh: null,
  amount_rand: null,
  voucher_id: null,
  photo: null,
  note: null,
}

/** A fetch that never answers until its signal fires, as a held-up network does. */
function stubHang() {
  const f = vi.fn(
    (_url: string, init: RequestInit) =>
      new Promise<Response>((_, reject) => {
        init.signal?.addEventListener('abort', () => reject(init.signal?.reason))
      }),
  )
  vi.stubGlobal('fetch', f)
  return f
}

describe('meterApi writes', () => {
  it('give up after a while with a message that the save may still land', async () => {
    vi.useFakeTimers()
    try {
      const f = stubHang()
      const p = meterApi.addEntry(entry)
      const seen = expect(p).rejects.toThrow(NO_ANSWER)
      await vi.advanceTimersByTimeAsync(20_000)
      await seen
      expect((f.mock.calls[0][1] as RequestInit).signal).toBeInstanceOf(AbortSignal)
    } finally {
      vi.useRealTimers()
    }
  })
  it('send every write and the photo upload with a time limit', async () => {
    const f = vi.fn(async () => new Response(JSON.stringify({ id: 1, name: 'a.jpg', ok: true }), { status: 200 }))
    vi.stubGlobal('fetch', f)
    await meterApi.addEntry(entry)
    await meterApi.addEntry(entry, true)
    await meterApi.editEntry(1, { ...entry, label: null })
    await meterApi.uploadPhoto(new Blob([new Uint8Array([0xff, 0xd8])], { type: 'image/jpeg' }))
    for (const call of f.mock.calls) expect((call as unknown as [string, RequestInit])[1].signal).toBeInstanceOf(AbortSignal)
  })
})

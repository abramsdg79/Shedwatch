import { ApiError, call } from './settingsApi'
import { unauthorized } from './session.svelte'
import type {
  MeterCheck,
  MeterEntry,
  MeterSettings,
  MeterView,
  NewMeterEntry,
  NewMeterVoucher,
} from './types'

/** Runs a call; a 401 (login lost) sends the user to the login, and the error still propagates. */
async function guarded<T>(p: Promise<T>): Promise<T> {
  try {
    return await p
  } catch (e) {
    if (e instanceof ApiError && e.status === 401) unauthorized()
    throw e
  }
}

/** The server rejects an empty token: send null. */
function voucherBody(v: NewMeterVoucher): NewMeterVoucher {
  return { ...v, token: v.token?.trim() ? v.token : null }
}

export type EditMeterEntry = NewMeterEntry & { label: MeterEntry['label'] }

const READ_TIMEOUT_MS = 15_000

export const meterApi = {
  meter: () => guarded(call<MeterView>('GET', '/api/meter', undefined, AbortSignal.timeout(READ_TIMEOUT_MS))),
  /** With `preview`, nothing is stored and `check` is returned instead of `id`. */
  addEntry: (e: NewMeterEntry, preview = false) =>
    guarded(call<{ id?: number; check?: MeterCheck | null }>('POST', '/api/meter/entries', preview ? { ...e, preview: true } : e)),
  editEntry: (id: number, e: EditMeterEntry) => guarded(call<{ ok: true }>('PUT', `/api/meter/entries/${id}`, e)),
  deleteEntry: (id: number) => guarded(call<{ ok: true }>('DELETE', `/api/meter/entries/${id}`)),
  addVoucher: (v: NewMeterVoucher) => guarded(call<{ id: number }>('POST', '/api/meter/vouchers', voucherBody(v))),
  editVoucher: (id: number, v: NewMeterVoucher) =>
    guarded(call<{ ok: true }>('PUT', `/api/meter/vouchers/${id}`, voucherBody(v))),
  deleteVoucher: (id: number) => guarded(call<{ ok: true }>('DELETE', `/api/meter/vouchers/${id}`)),
  /** Uploads a JPEG; resolves to the stored photo's name. */
  uploadPhoto: (blob: Blob) =>
    guarded(
      (async () => {
        const res = await fetch('/api/meter/photos', {
          method: 'POST',
          credentials: 'same-origin',
          headers: { 'Content-Type': 'image/jpeg', 'X-Shedwatch': '1' },
          body: blob,
        })
        const data = await res.json().catch(() => null)
        if (!res.ok) throw new ApiError((data as { error?: string } | null)?.error ?? `HTTP ${res.status}`, res.status, data)
        return (data as { name: string }).name
      })(),
    ),
  putSettings: (s: MeterSettings) => guarded(call<{ ok: true }>('PUT', '/api/meter/settings', s)),
}

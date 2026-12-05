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
/** A save gives up waiting after this; the server may still store it (a held-up network). */
const WRITE_TIMEOUT_MS = 20_000
/** A photo can take a while to send over a phone's connection. */
const PHOTO_TIMEOUT_MS = 60_000

export const NO_ANSWER =
  'No answer from Shedwatch yet. It may still save: check the Entries list before trying again.'

/** Runs `run` with a signal that aborts after `ms`; a timeout becomes NO_ANSWER. */
async function limited<T>(ms: number, run: (signal: AbortSignal) => Promise<T>): Promise<T> {
  const c = new AbortController()
  const timer = setTimeout(() => c.abort(new DOMException('no answer', 'TimeoutError')), ms)
  try {
    return await run(c.signal)
  } catch (e) {
    if (c.signal.aborted) throw new Error(NO_ANSWER)
    throw e
  } finally {
    clearTimeout(timer)
  }
}

/** A write with the write time limit. */
const write = <T>(method: string, url: string, body?: unknown) =>
  guarded(limited(WRITE_TIMEOUT_MS, (signal) => call<T>(method, url, body, signal)))

export const meterApi = {
  meter: () => guarded(call<MeterView>('GET', '/api/meter', undefined, AbortSignal.timeout(READ_TIMEOUT_MS))),
  /** With `preview`, nothing is stored and `check` is returned instead of `id`. */
  /** A repeat of a stored entry (sent again after the network held it up) is not stored twice:
   *  the reply carries the stored id and `duplicate`. */
  addEntry: (e: NewMeterEntry, preview = false) =>
    write<{ id?: number; duplicate?: boolean; check?: MeterCheck | null }>(
      'POST',
      '/api/meter/entries',
      preview ? { ...e, preview: true } : e,
    ),
  editEntry: (id: number, e: EditMeterEntry) => write<{ ok: true }>('PUT', `/api/meter/entries/${id}`, e),
  deleteEntry: (id: number) => write<{ ok: true }>('DELETE', `/api/meter/entries/${id}`),
  addVoucher: (v: NewMeterVoucher) => write<{ id: number; duplicate?: boolean }>('POST', '/api/meter/vouchers', voucherBody(v)),
  editVoucher: (id: number, v: NewMeterVoucher) => write<{ ok: true }>('PUT', `/api/meter/vouchers/${id}`, voucherBody(v)),
  deleteVoucher: (id: number) => write<{ ok: true }>('DELETE', `/api/meter/vouchers/${id}`),
  /** Uploads a JPEG; resolves to the stored photo's name. */
  uploadPhoto: (blob: Blob) =>
    guarded(
      limited(PHOTO_TIMEOUT_MS, async (signal) => {
        const res = await fetch('/api/meter/photos', {
          method: 'POST',
          credentials: 'same-origin',
          headers: { 'Content-Type': 'image/jpeg', 'X-Shedwatch': '1' },
          body: blob,
          signal,
        })
        const data = await res.json().catch(() => null)
        if (!res.ok) throw new ApiError((data as { error?: string } | null)?.error ?? `HTTP ${res.status}`, res.status, data)
        return (data as { name: string }).name
      }),
    ),
  putSettings: (s: MeterSettings) => write<{ ok: true }>('PUT', '/api/meter/settings', s),
}

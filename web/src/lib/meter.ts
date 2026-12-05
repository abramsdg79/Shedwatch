import type { MeterCheck, MeterFactor, MeterForecast, MeterSettings, MeterVoucherView, MeterView } from './types'

/** A photo's EXIF time older than this is not trusted (days). */
export const EXIF_MAX_AGE_DAYS = 7
/** Photos are downsized to this long edge (px). */
export const PHOTO_LONG_EDGE = 2400
/** A time this far ahead of the clock still counts as now (ms): phone and server clocks differ. */
const FUTURE_SLACK_MS = 5 * 60_000

/** The time to put on an entry: the photo's EXIF time if it is recent and not in the future,
 *  otherwise now, which the form makes the user confirm ('check'). */
export function photoTime(exif: Date | null, nowMs: number): { tsMs: number; source: 'photo' | 'check' } {
  const t = exif?.getTime()
  if (t !== undefined && Number.isFinite(t) && t <= nowMs + FUTURE_SLACK_MS && nowMs - t <= EXIF_MAX_AGE_DAYS * 86_400_000) {
    return { tsMs: t, source: 'photo' }
  }
  return { tsMs: nowMs, source: 'check' }
}

/** The size that fits `w`x`h` within `max` on the long edge; smaller sizes are kept. */
export function fitWithin(w: number, h: number, max = PHOTO_LONG_EDGE): { w: number; h: number } {
  const long = Math.max(w, h)
  if (long <= max) return { w, h }
  const k = max / long
  return { w: Math.max(1, Math.round(w * k)), h: Math.max(1, Math.round(h * k)) }
}

/** What to ask before saving, or null if the check is fine. */
export function saveWarning(kind: 'reading' | 'topup', check: MeterCheck | null): string | null {
  if (!check) return null
  const d = check.discrepancy_kwh
  if (check.label === 'unrecorded_topup') return `That's ${d.toFixed(1)} kWh above the estimate. Was there a top-up?`
  if (check.label === 'discrepancy') {
    return d < 0
      ? `That's ${Math.abs(d).toFixed(1)} kWh below the estimate. Check the number.`
      : `That's ${d.toFixed(1)} kWh above the estimate. Check the number.`
  }
  void kind
  return null
}

export function tileTone(view: MeterView): 'ok' | 'warn' | 'bad' | 'none' {
  if (!view.settings.enabled || !view.estimate) return 'none'
  switch (view.stage) {
    case 'quiet':
      return 'ok'
    case 'warned':
      return 'warn'
    default:
      return 'bad'
  }
}

/** How long until the floor, as a range: "5–8 days" (pessimistic rounded down to typical rounded up).
 *  A worst case under a day away is "under a day – 3 days" (or just "under a day"), not "below floor":
 *  that is only said once the worst case has reached the floor. */
export function daysText(f: MeterForecast): string {
  // A null day count is "never" (no use), or "already below" when its time is now rather than null.
  const nullBelow = (days: number | null, at: number | null) => days === null && at !== null
  if (nullBelow(f.pess_days, f.pess_at_ms) || nullBelow(f.typical_days, f.typical_at_ms)) return 'below floor'
  if (f.pess_days !== null && f.pess_days <= 0) return 'below floor'
  const lo = f.pess_days === null ? null : Math.floor(f.pess_days)
  const hi = f.typical_days === null ? null : Math.ceil(f.typical_days)
  if (lo === 0) return hi !== null && hi > 1 ? `under a day – ${hi} days` : 'under a day'
  if (lo === null && hi === null) return 'not expected to reach the floor'
  if (lo === null) return `more than ${hi} days`
  if (hi === null) return `more than ${lo} days`
  return lo === hi ? `${lo} ${lo === 1 ? 'day' : 'days'}` : `${lo}–${hi} days`
}

/** With no reading for longer than this, the panel asks for one (the server sends a daily notice). */
export const STALE_ANCHOR_DAYS = 30

/** The panel's prompt for a reading, or null. Only once there are entries (before that the panel
 *  says "Log a reading to start"): when there is no reading at all, none in `STALE_ANCHOR_DAYS`,
 *  or no estimate. */
export function readingPrompt(view: MeterView, nowMs: number): string | null {
  if (!view.entries.length) return null
  if (view.last_anchor_ms === null) return 'No meter reading yet — log one.'
  const age = nowMs - view.last_anchor_ms
  if (age <= STALE_ANCHOR_DAYS * 86_400_000 && view.estimate) return null
  const n = Math.max(0, Math.floor(age / 86_400_000))
  return `No meter reading for ${n} ${n === 1 ? 'day' : 'days'} — log one.`
}

/** The most a balance or a top-up may be (kWh), as the server checks it. */
export const ENTRY_KWH_MAX = 5000

/** The entry form's refusal of a balance or a top-up over `ENTRY_KWH_MAX`, or null. */
export function entryKwhError(balance: number | null, loaded: number | null): string | null {
  return [balance, loaded].some((x) => x !== null && x > ENTRY_KWH_MAX) ? "That's more than 5000 kWh — check the number." : null
}

/** A voucher token for display: a masked one as it came, a full one in groups of four. */
export function maskedOrFull(token: string | null): string {
  if (!token) return ''
  if (token.startsWith('•')) return token
  return token.replace(/[\s-]/g, '').replace(/(\d{4})(?=\d)/g, '$1 ')
}

/** The tariff check of a voucher: "vendor gave 8 kWh less than your tariff predicts · fits VAT included", or null. */
export function tariffText(v: MeterVoucherView): string | null {
  const parts: string[] = []
  const p = v.check.predicted_vat_added
  if (v.check.mismatch && v.kwh !== null && p !== null) {
    const n = Math.round(Math.abs(v.kwh - p))
    parts.push(`vendor gave ${n} kWh ${v.kwh < p ? 'less' : 'more'} than your tariff predicts`)
  }
  if (v.check.better_fit === 'vat_added') parts.push('fits VAT added')
  else if (v.check.better_fit === 'vat_included') parts.push('fits VAT included')
  return parts.length ? parts.join(' · ') : null
}

/** "last service charge on 3 Nov; days since: 32" (the voucher before this one that carried one), or null. */
export function serviceText(v: MeterVoucherView): string | null {
  const d = v.check.days_since_service
  if (d === null || !Number.isFinite(d)) return null
  const on = new Date(v.purchased_ms - d * 86_400_000).toLocaleDateString(undefined, { day: 'numeric', month: 'short' })
  return `last service charge on ${on}; days since: ${Math.round(d)}`
}

/** The notice under the usage chart when the meter and the inverter disagree, or null. */
export function factorNotice(f: MeterFactor): string | null {
  if (f.bypass && f.value !== null) {
    const pct = Math.round((f.value - 1) * 100)
    return `The meter falls about ${pct}% faster than the inverter measures. Something may be bypassing the inverter, or the meter over-reads.`
  }
  if (f.under) return 'The meter counts less than the inverter.'
  return null
}

/** A kWh value the owner typed (a reading or a top-up), as entered: up to 2 decimals, no
 *  trailing zeros. Estimates keep their own rounding. */
export function enteredKwh(v: number): string {
  return `${Number(v.toFixed(2))} kWh`
}

/** A stored number as the text a form field starts with: '' when there is none. */
export function numText(v: number | null | undefined): string {
  return v === null || v === undefined ? '' : String(v)
}

/** A typed number (a bound number, or text with "," or "." as the decimal mark): null when
 *  empty, undefined when it is not a number of 0 or more. */
export function numberField(v: number | string | null | undefined): number | null | undefined {
  if (v === null || v === undefined || (typeof v === 'string' && !v.trim())) return null
  if (typeof v === 'number') return Number.isFinite(v) && v >= 0 ? v : undefined
  // typed text: spaces between digit groups, then one decimal mark, "," or "."
  const s = v.replace(/\s/g, '')
  if (!/^\d*[.,]?\d*$/.test(s) || !/\d/.test(s)) return undefined
  return Number(s.replace(',', '.'))
}

/** The form's time after a photo is picked. A recent EXIF time is applied. Without one, a
 *  stored time (editing) or a time the user set is kept, never replaced by now; a fresh,
 *  untouched form takes now. Either way, a photo without a time is flagged 'check'. */
export function timeAfterPhoto(
  currentMs: number,
  userSet: boolean,
  editing: boolean,
  photo: { tsMs: number; source: 'photo' | 'check' },
): { tsMs: number; source: 'photo' | 'check' } {
  if (photo.source === 'photo') return photo
  return { tsMs: userSet || editing ? currentMs : photo.tsMs, source: 'check' }
}

/** The settings form checked as the server checks it (0 < remind < warn <= 30, floor empty or 0..=2000).
 *  An empty floor means the default and is sent as null. */
export function validMeterSettings(f: {
  enabled: boolean
  floor: number | string | null | undefined
  warn_days: number
  remind_days: number
}): { ok: true; settings: MeterSettings } | { ok: false; error: string } {
  const floor = numberField(f.floor)
  if (floor === undefined || (floor !== null && floor > 2000)) return { ok: false, error: 'Floor must be from 0 to 2000 kWh' }
  if (!(f.warn_days > 0 && f.warn_days <= 30)) return { ok: false, error: 'Warning days must be more than 0 and at most 30' }
  if (!(f.remind_days > 0)) return { ok: false, error: 'Reminder days must be more than 0' }
  if (!(f.remind_days < f.warn_days)) return { ok: false, error: 'Reminder days must be fewer than warning days' }
  return { ok: true, settings: { enabled: f.enabled, floor_kwh: floor, warn_days: f.warn_days, remind_days: f.remind_days } }
}

/** The floor used when none is set: the forecast's own if it is the default, else the server's rule
 *  (3 days of the worst use, rounded up to 5 kWh); null without a forecast or rates. */
export function defaultFloor(view: MeterView): number | null {
  if (view.forecast?.floor_default) return view.forecast.floor_kwh
  if (!view.rates) return null
  return Math.ceil((3 * view.rates.worst_kwh_day) / 5) * 5
}

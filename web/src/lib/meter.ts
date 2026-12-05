import type { MeterCheck, MeterForecast, MeterView } from './types'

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

/** How long until the floor, as a range: "5–8 days" (pessimistic rounded down to typical rounded up). */
export function daysText(f: MeterForecast): string {
  // A null day count is "never" (no use), or "already below" when its time is now rather than null.
  const nullBelow = (days: number | null, at: number | null) => days === null && at !== null
  if (nullBelow(f.pess_days, f.pess_at_ms) || nullBelow(f.typical_days, f.typical_at_ms)) return 'below floor'
  const lo = f.pess_days === null ? null : Math.floor(f.pess_days)
  const hi = f.typical_days === null ? null : Math.ceil(f.typical_days)
  if ((lo !== null && lo <= 0) || (hi !== null && hi <= 0)) return 'below floor'
  if (lo === null && hi === null) return 'not expected to reach the floor'
  if (lo === null) return `more than ${hi} days`
  if (hi === null) return `more than ${lo} days`
  return lo === hi ? `${lo} ${lo === 1 ? 'day' : 'days'}` : `${lo}–${hi} days`
}

/** A voucher token for display: a masked one as it came, a full one in groups of four. */
export function maskedOrFull(token: string | null): string {
  if (!token) return ''
  if (token.startsWith('•')) return token
  return token.replace(/[\s-]/g, '').replace(/(\d{4})(?=\d)/g, '$1 ')
}

export type RangeKey = 'today' | '24h' | '7d' | '30d' | 'custom'

export type Range = { key: Exclude<RangeKey, 'custom'> } | { key: 'custom'; fromMs: number; toMs: number }

export interface Bounds {
  fromMs: number
  toMs: number
}

const DAY = 86_400_000
const SPAN: Record<'24h' | '7d' | '30d', number> = { '24h': DAY, '7d': 7 * DAY, '30d': 30 * DAY }

/** Today runs from local midnight; 24h/7d/30d end at `now`; custom is fixed. */
export function rangeBounds(r: Range, now: number): Bounds {
  if (r.key === 'custom') return { fromMs: r.fromMs, toMs: r.toMs }
  if (r.key === 'today') {
    const d = new Date(now)
    d.setHours(0, 0, 0, 0)
    return { fromMs: d.getTime(), toMs: now }
  }
  return { fromMs: now - SPAN[r.key], toMs: now }
}

/** Ranges that end at now, so live ticks extend them. */
export function isLive(key: RangeKey): boolean {
  return key === 'today' || key === '24h'
}

const pad = (n: number) => String(n).padStart(2, '0')

/** Local time as a `datetime-local` input value (minute precision). */
export function toLocalInput(ms: number): string {
  const d = new Date(ms)
  return `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())}T${pad(d.getHours())}:${pad(d.getMinutes())}`
}

/** A `datetime-local` value as local-time ms, or null if empty or invalid. */
export function parseLocalInput(s: string): number | null {
  const m = /^(\d{4})-(\d{2})-(\d{2})T(\d{2}):(\d{2})/.exec(s)
  if (!m) return null
  const [y, mo, d, h, mi] = m.slice(1).map(Number)
  const ms = new Date(y, mo - 1, d, h, mi).getTime()
  return Number.isNaN(ms) ? null : ms
}

export type CustomCheck = { ok: true; fromMs: number; toMs: number } | { ok: false; error: string }

export function validateCustom(from: string, to: string): CustomCheck {
  const fromMs = parseLocalInput(from)
  const toMs = parseLocalInput(to)
  if (fromMs === null || toMs === null) return { ok: false, error: 'Pick a start and an end' }
  if (fromMs >= toMs) return { ok: false, error: 'Start must be before end' }
  return { ok: true, fromMs, toMs }
}

const PRESET_LABEL = { '24h': 'Last 24 hours', '7d': 'Last 7 days', '30d': 'Last 30 days' }

/** Human description of a range for headings. */
export function rangeLabel(r: Range, now: number): string {
  if (r.key === 'today') return new Date(now).toLocaleDateString(undefined, { weekday: 'long', day: 'numeric', month: 'long' })
  if (r.key !== 'custom') return PRESET_LABEL[r.key]
  const f = (ms: number) => new Date(ms).toLocaleString(undefined, { day: 'numeric', month: 'short', hour: '2-digit', minute: '2-digit', hourCycle: 'h23' })
  return `${f(r.fromMs)} – ${f(r.toMs)}`
}

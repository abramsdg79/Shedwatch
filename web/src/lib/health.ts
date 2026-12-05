/**
 * Inverter clock drift (seconds, inverter minus real). `clock` is the
 * inverter's "YYYY-MM-DDTHH:MM:SS" with no zone, read as the browser's local
 * time; `snapshotMs` is when the backend read it. NaN if `clock` can't be read.
 */
export function clockDrift(clock: string, snapshotMs: number): number {
  const m = /^(\d{4})-(\d{2})-(\d{2})T(\d{2}):(\d{2}):(\d{2})$/.exec(clock)
  if (!m) return NaN
  const [y, mo, d, h, mi, s] = m.slice(1).map(Number)
  const t = new Date(y, mo - 1, d, h, mi, s).getTime()
  return Math.round((t - snapshotMs) / 1000)
}

const DAYS = ['Sun', 'Mon', 'Tue', 'Wed', 'Thu', 'Fri', 'Sat']
const MONTHS = ['Jan', 'Feb', 'Mar', 'Apr', 'May', 'Jun', 'Jul', 'Aug', 'Sep', 'Oct', 'Nov', 'Dec']
const two = (n: number) => String(n).padStart(2, '0')
const dateText = (d: Date) => `${DAYS[d.getDay()]} ${d.getDate()} ${MONTHS[d.getMonth()]} ${d.getFullYear()}`
const timeText = (d: Date) => `${two(d.getHours())}:${two(d.getMinutes())}:${two(d.getSeconds())}`

/**
 * What the inverter's clock read and the real time it was read:
 * "it read Tue 17 Nov 2026, 14:42:05 at 14:51:35", with the real date too
 * when the two are on different days. The inverter's own figures are shown
 * as they are (no time zone applied). Null if `clock` can't be read.
 */
export function clockRead(clock: string, snapshotMs: number): string | null {
  const m = /^(\d{4})-(\d{2})-(\d{2})T(\d{2}):(\d{2}):(\d{2})$/.exec(clock)
  if (!m) return null
  const [y, mo, d, h, mi, s] = m.slice(1).map(Number)
  const inv = new Date(y, mo - 1, d)
  const real = new Date(snapshotMs)
  const at = dateText(real) === dateText(inv) ? timeText(real) : `${dateText(real)}, ${timeText(real)}`
  return `it read ${dateText(inv)}, ${two(h)}:${two(mi)}:${two(s)} at ${at}`
}

/** "9 min slow", "2 min fast", "2 h slow"; "on time" within ±60 s. */
export function driftText(s: number): string {
  if (Math.abs(s) <= 60) return 'on time'
  const way = s < 0 ? 'slow' : 'fast'
  const min = Math.round(Math.abs(s) / 60)
  if (min < 120) return `${min} min ${way}`
  return `${Math.round(min / 60)} h ${way}`
}

/**
 * Fault codes F01..F64 by bit number, as the backend's `Reading::fault_codes`.
 * No meaning is decoded: there is no published fault map we trust. Bits above
 * 2^53 can't be told apart in a JSON number, so treat those as approximate.
 */
export function faultCodes(bits: number): string[] {
  if (!Number.isFinite(bits) || bits <= 0) return []
  const b = BigInt(Math.trunc(bits))
  const out: string[] = []
  for (let i = 0n; i < 64n; i++) {
    if ((b >> i) & 1n) out.push(`F${String(Number(i) + 1).padStart(2, '0')}`)
  }
  return out
}

// Register 59 "Overall state" (kellerza/sunsynk single_phase.py).
const STATES: Record<number, string> = {
  0: 'Standby',
  1: 'Self-test',
  2: 'Normal',
  3: 'Alarm',
  4: 'Fault',
}

export function stateName(n: number): string {
  return n in STATES ? `${STATES[n]} (${n})` : `State ${n}`
}

/**
 * SVG polyline point lists for (x, y) pairs in a `w`×`h` box: x spans
 * `x0..x1`, y spans the values' own min (bottom) to max (top). A null value
 * or a step in x wider than `maxGap` starts a new segment, so gaps in the
 * data are not bridged with a straight line.
 */
export function sparkSegments(
  pts: [number, number | null][],
  x0: number,
  x1: number,
  w: number,
  h: number,
  maxGap = Infinity,
): string[] {
  const ys = pts.map((p) => p[1]).filter((v): v is number => v !== null && Number.isFinite(v))
  if (ys.length === 0) return []
  const lo = Math.min(...ys)
  const hi = Math.max(...ys)
  const sx = (x: number) => (x1 === x0 ? 0 : ((x - x0) / (x1 - x0)) * w)
  const sy = (y: number) => (hi === lo ? h / 2 : h - ((y - lo) / (hi - lo)) * h)
  const r = (v: number) => Math.round(v * 10) / 10
  const segs: string[][] = []
  let cur: string[] = []
  let lastX: number | null = null
  for (const [x, y] of pts) {
    if (y === null || !Number.isFinite(y)) {
      if (cur.length) segs.push(cur)
      cur = []
      lastX = null
      continue
    }
    if (lastX !== null && x - lastX > maxGap && cur.length) {
      segs.push(cur)
      cur = []
    }
    cur.push(`${r(sx(x))},${r(sy(y))}`)
    lastX = x
  }
  if (cur.length) segs.push(cur)
  return segs.map((s) => s.join(' '))
}

/** Fault bits as hex ("0x0" when none). */
export function faultHex(bits: number): string {
  return `0x${(Number.isFinite(bits) && bits > 0 ? BigInt(Math.trunc(bits)) : 0n).toString(16).toUpperCase()}`
}

/** Sags/swells listed by the backend at most (it sends one more to mean "more"). */
export const MAX_EVENTS = 200

/** A sag/swell count: "—" when no sample in the range has grid extremes, "200+" past the cap. */
export function eventCount(n: number, extremesSamples: number): string {
  if (extremesSamples <= 0) return '—'
  return n > MAX_EVENTS ? `${MAX_EVENTS}+` : String(n)
}

/** First ts with grid extremes when only part of the range has them, else null. */
export function extremesPartialSince(h: {
  connected_samples: number
  extremes_samples: number
  extremes_since: number | null
}): number | null {
  if (h.extremes_samples <= 0 || h.extremes_samples >= h.connected_samples) return null
  return h.extremes_since
}

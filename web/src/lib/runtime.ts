/** Backup runtime: how long the battery would carry the home from now. */

/** Below this, the home draws nothing from the battery (as `flow`'s idle threshold). */
const NO_DRAW_W = 20

/** The window for the live rolling means. */
export const WINDOW_MS = 5 * 60_000

export interface RuntimeInput {
  /** state of charge, % */
  soc: number
  /** shutdown SoC, % */
  floor: number
  /** usable capacity, kWh, null while unknown */
  capacityKwh: number | null
  /** round-trip (discharge) efficiency, 0..1 */
  efficiency: number
  /** the draw the battery would supply, W, null with no samples */
  drawW: number | null
  /** ms */
  now: number
}

export interface Runtime {
  /** kWh the home could get above the floor (after losses) */
  availableKwh: number
  minutes: number | null
  /** ms when the floor would be reached */
  until: number | null
  state: 'ok' | 'at-floor' | 'no-capacity' | 'solar'
}

/**
 * Energy available = (SoC − floor)/100 × capacity × efficiency, and how long
 * that lasts at `drawW`. An estimate: the draw and the capacity both move.
 */
export function runtime(i: RuntimeInput): Runtime {
  if (!i.capacityKwh) return { availableKwh: 0, minutes: null, until: null, state: 'no-capacity' }
  const availableKwh = (Math.max(0, i.soc - i.floor) / 100) * i.capacityKwh * i.efficiency
  if (availableKwh <= 0) return { availableKwh: 0, minutes: 0, until: i.now, state: 'at-floor' }
  if (i.drawW === null || i.drawW < NO_DRAW_W) return { availableKwh, minutes: null, until: null, state: 'solar' }
  const minutes = (availableKwh / (i.drawW / 1000)) * 60
  return { availableKwh, minutes, until: i.now + Math.round(minutes * 60_000), state: 'ok' }
}

/**
 * The efficiency to apply to a draw. A load-side draw (what the home uses)
 * takes more out of the battery than it gets, so the discharge efficiency
 * applies. A battery-side draw (`battery_w`, e.g. the measured discharge
 * during an outage) already includes those losses: applying it again would
 * count them twice, so it is 1.
 */
export function drawEfficiency(side: 'load' | 'battery', efficiency: number): number {
  return side === 'battery' ? 1 : efficiency
}

/** Mean of the `[ms, W]` samples in (now − window, now], or null if none. */
export function rollingMean(buf: [number, number][], now: number, windowMs: number): number | null {
  let sum = 0
  let n = 0
  for (const [t, w] of buf) {
    if (t > now - windowMs && t <= now) {
      sum += w
      n++
    }
  }
  return n ? sum / n : null
}

/**
 * The mean of the samples received since `sinceMs` (e.g. since the grid went
 * down, so idle or charging samples from before do not dilute the outage
 * discharge), within the window; the whole window's mean if there are none
 * yet or `sinceMs` is unknown.
 */
export function meanSince(buf: [number, number][], now: number, windowMs: number, sinceMs: number | null): number | null {
  if (sinceMs !== null) {
    const since = rollingMean(buf.filter(([t]) => t >= sinceMs), now, windowMs)
    if (since !== null) return since
  }
  return rollingMean(buf, now, windowMs)
}

/** `buf` plus `[t, w]`, without the samples at or before t − window. */
export function pushWindow(buf: [number, number][], t: number, w: number, windowMs: number): [number, number][] {
  const keep = buf.filter(([s]) => s > t - windowMs)
  keep.push([t, w])
  return keep
}

/** "4 h 50 min" / "45 min", rounded down so an estimate never promises more. */
export function duration(minutes: number): string {
  const m = Math.max(0, Math.floor(minutes))
  const h = Math.floor(m / 60)
  return h ? `${h} h ${m % 60} min` : `${m} min`
}

/** Elapsed time as h:mm. */
export function hmm(ms: number): string {
  const m = Math.max(0, Math.floor(ms / 60_000))
  return `${Math.floor(m / 60)}:${String(m % 60).padStart(2, '0')}`
}

/** Local clock time, HH:MM. */
export function clock(ms: number): string {
  return new Date(ms).toLocaleTimeString([], { hour: '2-digit', minute: '2-digit', hour12: false })
}

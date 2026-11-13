import { ago } from './format'
import { outagePeriods } from './flow'
import type { Event, Tick } from './types'

/**
 * Start of the current grid outage (server ms): the open `grid_lost` event or
 * the first tick seen with the grid down, whichever is earlier. The event is
 * only logged after a debounce, so a watching client usually sees the tick first.
 * An open loss at or before `lastSeenUpMs` (a tick that showed the grid up)
 * belongs to an earlier outage whose restore was never logged, so it is ignored.
 */
export function downSince(
  events: Event[],
  firstSeenDownMs: number | null,
  lastSeenUpMs: number | null = null,
): number | null {
  const last = outagePeriods(events, 0, Infinity).at(-1)
  const open = last && last[1] === Infinity ? last[0] : null
  const fromEvent = open !== null && (lastSeenUpMs === null || open > lastSeenUpMs) ? open : null
  const known = [fromEvent, firstSeenDownMs].filter((x): x is number => x !== null)
  return known.length ? Math.min(...known) : null
}

export function hms(ms: number): string {
  const s = Math.max(0, Math.floor(ms / 1000))
  const pad = (n: number) => String(n).padStart(2, '0')
  return `${pad(Math.floor(s / 3600))}:${pad(Math.floor((s % 3600) / 60))}:${pad(s % 60)}`
}

/** Freshness line for the status bar. */
export function updatedText(tick: Tick | null, lastTickAt: number | null, now: number): string {
  if (!tick || lastTickAt === null) return 'Waiting for data'
  if (!tick.reading) {
    const lastOk = tick.comms.last_ok_ms
    return lastOk === null ? 'No inverter reading yet' : `Inverter last read ${ago(now - lastOk)}`
  }
  return `Updated ${ago(now - lastTickAt)}`
}

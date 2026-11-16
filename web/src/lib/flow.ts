import type { Event, Reading } from './types'

export interface Flow {
  dir: 'in' | 'out' | 'idle'
  w: number
}

const IDLE_W = 20
const STALE_MS = 5000

function flow(w: number, positiveIn: boolean): Flow {
  if (Math.abs(w) < IDLE_W) return { dir: 'idle', w }
  return { dir: w > 0 === positiveIn ? 'in' : 'out', w }
}

/** Power flows relative to the inverter. */
export function flows(r: Reading): { pv: Flow; battery: Flow; grid: Flow; load: Flow } {
  const pvW = r.pv1_power_w + r.pv2_power_w
  return {
    pv: flow(pvW, true),
    battery: flow(r.battery_power_w, true),
    grid: flow(r.grid_power_w, true),
    load: Math.abs(r.load_power_w) < IDLE_W
      ? { dir: 'idle', w: r.load_power_w }
      : { dir: 'out', w: r.load_power_w },
  }
}

/**
 * Stale once no good reading has arrived for STALE_MS, whether the stream
 * dropped or the inverter stopped answering; shorter blips are ridden out.
 */
export function isStale(readingAt: number | null, now: number): boolean {
  return readingAt === null || now - readingAt > STALE_MS
}

/**
 * Grid outage intervals [startMs, endMs] within [fromMs, toMs]. A restore with
 * no loss before it means the outage began before the range, so it starts at
 * fromMs, but only when it is the first grid event; later unmatched restores
 * are duplicates and add nothing.
 */
export function outagePeriods(events: Event[], fromMs: number, toMs: number): [number, number][] {
  const sorted = events
    .filter((e) => e.kind === 'grid_lost' || e.kind === 'grid_restored')
    .sort((a, b) => a.ts_ms - b.ts_ms)
  const out: [number, number][] = []
  let start: number | null = null
  sorted.forEach((e, i) => {
    if (e.kind === 'grid_lost') {
      if (start === null) start = e.ts_ms
    } else if (start !== null) {
      out.push([start, e.ts_ms])
      start = null
    } else if (i === 0) {
      out.push([fromMs, e.ts_ms])
    }
  })
  if (start !== null) out.push([start, toMs])
  return out
}

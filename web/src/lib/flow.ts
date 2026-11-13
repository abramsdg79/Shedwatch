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

export function isStale(lastTickAt: number | null, now: number, readingOk: boolean): boolean {
  return lastTickAt === null || !readingOk || now - lastTickAt > STALE_MS
}

/** Grid outage intervals [startMs, endMs] within [fromMs, toMs]. */
export function outagePeriods(events: Event[], fromMs: number, toMs: number): [number, number][] {
  const sorted = events
    .filter((e) => e.kind === 'grid_lost' || e.kind === 'grid_restored')
    .sort((a, b) => a.ts_ms - b.ts_ms)
  const out: [number, number][] = []
  let start: number | null = null
  for (const e of sorted) {
    if (e.kind === 'grid_lost') {
      if (start === null) start = e.ts_ms
    } else if (start !== null) {
      out.push([start, e.ts_ms])
      start = null
    } else {
      out.push([fromMs, e.ts_ms])
    }
  }
  if (start !== null) out.push([start, toMs])
  return out
}

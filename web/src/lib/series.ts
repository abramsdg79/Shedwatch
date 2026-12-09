import { countersOf, type Counters } from './energy'
import type { Reading, Sample } from './types'

/** Chart columns: x in unix seconds; null breaks a line. */
export interface Series {
  t: number[]
  pv: (number | null)[]
  load: (number | null)[]
  grid: (number | null)[]
  soc: (number | null)[]
  /** battery power in W, positive when discharging */
  batt: (number | null)[]
  /** the inverter's daily kWh counters at each point (not plotted) */
  kwh: (Counters | null)[]
  /** spacing the server returns for this range, in seconds */
  step: number
}

const RAW_S = 30
const MAX_POINTS = 2000

/** Sample spacing the server returns for a span (mirrors its downsampling). */
export function stepFor(spanS: number, maxPoints = MAX_POINTS): number {
  if (Math.floor(spanS / RAW_S) + 1 <= maxPoints) return RAW_S
  return Math.ceil(Math.ceil((spanS + 1) / maxPoints) / RAW_S) * RAW_S
}

function push(
  s: Series,
  t: number,
  pv: number | null,
  load: number | null,
  grid: number | null,
  soc: number | null,
  batt: number | null,
  kwh: Counters | null,
) {
  const last = s.t.at(-1)
  // Missing data (backend down, inverter silent) shows as a break, not a straight line.
  if (last !== undefined && pv !== null && t - last > 3 * s.step) push(s, (last + t) / 2, null, null, null, null, null, null)
  s.t.push(t)
  s.pv.push(pv)
  s.load.push(load)
  s.grid.push(grid)
  s.soc.push(soc)
  s.batt.push(batt)
  s.kwh.push(kwh)
}

export function fromSamples(samples: Sample[], step: number): Series {
  const s: Series = { t: [], pv: [], load: [], grid: [], soc: [], batt: [], kwh: [], step }
  for (const x of samples) push(s, x.ts, x.pv_w, x.load_w, x.grid_w, x.soc, x.battery_w, countersOf(x))
  return s
}

/**
 * Add a live reading (1 s points) and drop points older than `minT` (seconds).
 * Returns false when the reading is not newer than the last point.
 */
export function appendReading(s: Series, r: Reading, minT: number): boolean {
  const t = r.ts_ms / 1000
  const last = s.t.at(-1)
  if (last !== undefined && t <= last) return false
  push(s, t, r.pv1_power_w + r.pv2_power_w, r.load_power_w, r.grid_power_w, r.battery_soc, r.battery_power_w, countersOf(r))
  let cut = 0
  while (cut < s.t.length && s.t[cut] < minT) cut++
  if (cut > 0) for (const col of [s.t, s.pv, s.load, s.grid, s.soc, s.batt, s.kwh]) col.splice(0, cut)
  return true
}

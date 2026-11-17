import type { EnergyOutage } from './types'

export interface OutageSummary {
  count: number
  totalMin: number
  longestMin: number
  avgMin: number
}

/** Count, total, longest and average length (minutes) of the outages. */
export function outageSummary(o: EnergyOutage[]): OutageSummary {
  const totalMin = o.reduce((a, x) => a + x.minutes, 0)
  return {
    count: o.length,
    totalMin,
    longestMin: o.reduce((a, x) => Math.max(a, x.minutes), 0),
    avgMin: o.length ? totalMin / o.length : 0,
  }
}

/**
 * Would a battery at `startSoc` have carried this outage? The energy above
 * the shutdown `floor` (both %) against what the battery actually gave
 * (`kwh_from_battery`, already measured output, so no efficiency factor).
 * When short, `shortMin` is how much earlier it would have shut down, at the
 * outage's average battery draw.
 */
export function wouldLast(
  o: EnergyOutage,
  startSoc: number,
  floor: number,
  capacityKwh: number,
): { ok: boolean; shortMin: number } {
  const available = (Math.max(0, startSoc - floor) / 100) * capacityKwh
  const need = o.kwh_from_battery
  if (available >= need || o.minutes <= 0) return { ok: true, shortMin: 0 }
  return { ok: false, shortMin: (need - available) / (need / o.minutes) }
}

/** Minutes of outage in each local hour of the day (24 entries). */
export function byHour(o: EnergyOutage[]): number[] {
  const h = new Array<number>(24).fill(0)
  for (const x of o) {
    let t = x.start * 1000
    const end = x.end * 1000
    while (t < end) {
      const d = new Date(t)
      const next = new Date(t)
      next.setMinutes(60, 0, 0) // the next local hour, across DST too
      const stop = Math.min(next.getTime(), end)
      h[d.getHours()] += (stop - t) / 60_000
      t = stop
    }
  }
  return h
}

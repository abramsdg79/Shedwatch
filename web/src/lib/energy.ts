import type { Reading, Sample } from './types'

/** The inverter's daily energy counters (kWh, reset at the inverter's midnight). */
export interface Counters {
  pv: number
  load: number
  import: number
  export: number
  charge: number
  discharge: number
}

export const COUNTER_KEYS = ['pv', 'load', 'import', 'export', 'charge', 'discharge'] as const

export function countersOf(x: Sample | Reading): Counters {
  return {
    pv: x.day_pv_kwh,
    load: x.day_load_kwh,
    import: x.day_grid_import_kwh,
    export: x.day_grid_export_kwh,
    charge: x.day_battery_charge_kwh,
    discharge: x.day_battery_discharge_kwh,
  }
}

/**
 * Energy over [fromT, toT] (seconds) from the inverter's daily counters:
 * the sum of each counter's rises between consecutive points. A drop is the
 * daily reset, so the new value (energy since the reset) is counted instead.
 * Null when the window holds fewer than two points with counters.
 */
export function energyTotals(t: number[], kwh: (Counters | null)[], fromT: number, toT: number): Counters | null {
  const sum: Counters = { pv: 0, load: 0, import: 0, export: 0, charge: 0, discharge: 0 }
  const prev: Partial<Counters> = {}
  let points = 0
  for (let i = 0; i < t.length; i++) {
    const k = kwh[i]
    if (!k || t[i] < fromT || t[i] > toT) continue
    points++
    for (const key of COUNTER_KEYS) {
      const v = k[key]
      if (!Number.isFinite(v)) continue
      const p = prev[key]
      if (p !== undefined) sum[key] += v >= p ? v - p : v
      prev[key] = v
    }
  }
  return points >= 2 ? sum : null
}

import { flows, type Flow } from './flow'
import { power } from './format'
import type { Reading } from './types'

function part(name: string, f: Flow, inWord: string, outWord: string): string {
  return f.dir === 'idle' ? `${name} idle` : `${name} ${f.dir === 'in' ? inWord : outWord} ${power(f.w)}`
}

/**
 * Text equivalent of the power-flow diagram for screen readers, including
 * the node details (PV split, SoC and voltage, grid V/Hz).
 */
export function flowSummary(r: Reading | null): string {
  if (!r) return 'No live reading'
  const f = flows(r)
  const solar = `Solar ${power(f.pv.w)}${f.pv.dir === 'idle' ? '' : ' in'} (PV1 ${power(r.pv1_power_w)}, PV2 ${power(r.pv2_power_w)})`
  const battery = `${part('battery', f.battery, 'discharging', 'charging')} at ${Math.round(r.battery_soc)}%, ${r.battery_voltage.toFixed(1)} V`
  const grid = r.grid_connected
    ? `${part('grid', f.grid, 'importing', 'exporting')} at ${r.grid_voltage.toFixed(0)} V, ${r.grid_frequency.toFixed(2)} Hz`
    : 'grid down'
  return [solar, battery, grid, `home using ${power(f.load.w)}`].join('; ')
}

import { flows, type Flow } from './flow'
import { power } from './format'
import type { Reading } from './types'

function part(name: string, f: Flow, inWord: string, outWord: string): string {
  return f.dir === 'idle' ? `${name} idle` : `${name} ${f.dir === 'in' ? inWord : outWord} ${power(f.w)}`
}

/** One-line text equivalent of the power-flow diagram, for screen readers. */
export function flowSummary(r: Reading | null): string {
  if (!r) return 'No live reading'
  const f = flows(r)
  const solar = f.pv.dir === 'idle' ? `Solar ${power(f.pv.w)}` : `Solar ${power(f.pv.w)} in`
  const grid = r.grid_connected ? part('grid', f.grid, 'importing', 'exporting') : 'grid down'
  return [solar, part('battery', f.battery, 'discharging', 'charging'), grid, `home using ${power(f.load.w)}`].join(', ')
}

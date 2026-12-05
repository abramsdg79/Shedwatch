import type { MeterEntryView, MeterGap, MeterInterval, MeterLabel, MeterView } from './types'

/** Columns for the balance chart (uPlot): x in seconds, one row per series point. */
export interface BalanceColumns {
  x: number[]
  /** mid outside gaps (solid). */
  mid: (number | null)[]
  /** mid across gaps (dotted), with the points either side so it joins the solid line. */
  dotted: (number | null)[]
  /** mid everywhere: the top of the low–mid band. */
  band: (number | null)[]
  low: (number | null)[]
}

const inGap = (tS: number, gaps: MeterGap[]) => gaps.some((g) => tS > g.from_s && tS < g.to_s)

/** Splits `series` ([ts_ms, mid, low], duplicate ts = a reset step) into chart columns. */
export function balanceColumns(series: MeterView['series'], gaps: MeterGap[]): BalanceColumns {
  const x = series.map((p) => p[0] / 1000)
  const inside = x.map((t) => inGap(t, gaps))
  const mid = series.map((p, i) => (inside[i] ? null : p[1]))
  const dotted = series.map((p, i) => (inside[i] || inside[i - 1] || inside[i + 1] ? p[1] : null))
  return { x, mid, dotted, band: series.map((p) => p[1]), low: series.map((p) => p[2]) }
}

/** The chart's x window (ms): the energy range, extended to the forecast's end. */
export function chartWindow(fromMs: number, toMs: number, view: MeterView): { min: number; max: number } {
  const f = view.forecast
  const ends = [toMs, f?.typical_at_ms, f?.pess_at_ms].filter((v): v is number => typeof v === 'number' && Number.isFinite(v))
  return { min: fromMs, max: Math.max(...ends) }
}

export interface FanEdge {
  t0: number
  v0: number
  t1: number
  v1: number
}

/** The forecast fan from now: along mid to typical_at and along low to pess_at, each down to the floor.
 *  An end that is null (never reached) or not after now is left out. */
export function forecastFan(view: MeterView): { mid: FanEdge | null; low: FanEdge | null } {
  const e = view.estimate
  const f = view.forecast
  if (!e || !f) return { mid: null, low: null }
  const edge = (v0: number, at: number | null): FanEdge | null =>
    at !== null && Number.isFinite(at) && at > e.ts_ms && Number.isFinite(v0) ? { t0: e.ts_ms, v0, t1: at, v1: f.floor_kwh } : null
  return { mid: edge(e.mid, f.typical_at_ms), low: edge(e.low, f.pess_at_ms) }
}

/** The label an entry's check shows: an Admin override first, else the automatic one. */
export function entryLabel(e: MeterEntryView): MeterLabel | null {
  return e.label ?? e.check?.label ?? null
}

export interface Marker {
  tMs: number
  kwh: number
  shape: 'dot' | 'diamond'
  tone: MeterLabel
}

/** mid at `tMs`, linear between series points (the later point at a duplicate ts). */
export function midAt(series: MeterView['series'], tMs: number): number | null {
  if (!series.length || tMs < series[0][0] || tMs > series[series.length - 1][0]) return null
  for (let i = series.length - 1; i >= 0; i--) {
    const [t, v] = series[i]
    if (t === tMs) return v
    if (t < tMs) {
      const [t1, v1] = series[i + 1]
      return v + ((v1 - v) * (tMs - t)) / (t1 - t)
    }
  }
  return null
}

/** Readings as dots and top-ups as diamonds; a top-up without a balance sits on the line. */
export function markers(view: MeterView): Marker[] {
  const out: Marker[] = []
  for (const e of view.entries) {
    const kwh = e.balance_kwh ?? (e.kind === 'topup' ? midAt(view.series, e.ts_ms) : null)
    if (kwh === null || !Number.isFinite(kwh)) continue
    out.push({ tMs: e.ts_ms, kwh, shape: e.kind === 'topup' ? 'diamond' : 'dot', tone: entryLabel(e) ?? 'match' })
  }
  return out
}

export interface ResetStep {
  tMs: number
  from: number
  to: number
  /** The check's discrepancy, or null when the entry has no check (the first anchor). */
  discrepancy: number | null
}

/** The vertical steps in `series` (two points at one ts), with the check of the entry there. */
export function resetSteps(view: MeterView): ResetStep[] {
  const out: ResetStep[] = []
  const s = view.series
  for (let i = 1; i < s.length; i++) {
    if (s[i][0] !== s[i - 1][0]) continue
    const e = view.entries.find((x) => x.ts_ms === s[i][0] && x.balance_kwh !== null && x.check)
    out.push({ tMs: s[i][0], from: s[i - 1][1], to: s[i][1], discrepancy: e?.check?.discrepancy_kwh ?? null })
  }
  return out
}

/** "+5.2 kWh" or "−5.2 kWh". */
export function signedKwh(d: number): string {
  return `${d < 0 ? '−' : '+'}${Math.abs(d).toFixed(1)} kWh`
}

const hhmm = (ms: number) => {
  const d = new Date(ms)
  return `${String(d.getHours()).padStart(2, '0')}:${String(d.getMinutes()).padStart(2, '0')}`
}

export function gapAt(gaps: MeterGap[], tS: number): MeterGap | null {
  return gaps.find((g) => tS >= g.from_s && tS <= g.to_s) ?? null
}

export function gapText(g: MeterGap): string {
  return `no data ${hhmm(g.from_s * 1000)}–${hhmm(g.to_s * 1000)}, filled from typical use (${g.filled_kwh.toFixed(1)} kWh)`
}

export interface UsageRow {
  interval: MeterInterval
  /** meter − inverter (kWh). */
  diff: number
  /** diff as a % of the inverter's import, null when it counted under 1 kWh (too small to compare). */
  pct: number | null
  /** meter ÷ inverter, null when the inverter counted under 1 kWh (too small to compare). */
  ratio: number | null
}

/** Below this inverter import (kWh) an interval is too small for a % or a ratio. */
const MIN_COMPARE_KWH = 1

export function usageRows(intervals: MeterInterval[]): UsageRow[] {
  return intervals.map((iv) => {
    const diff = iv.meter_kwh - iv.inverter_kwh
    const comparable = iv.inverter_kwh >= MIN_COMPARE_KWH
    return {
      interval: iv,
      diff,
      pct: comparable ? (diff / iv.inverter_kwh) * 100 : null,
      ratio: comparable ? iv.meter_kwh / iv.inverter_kwh : null,
    }
  })
}

/** "+0.8 kWh (+4%)", or without the % when there is none. */
export function diffText(r: UsageRow): string {
  const d = `${r.diff < 0 ? '−' : '+'}${Math.abs(r.diff).toFixed(1)} kWh`
  if (r.pct === null) return d
  return `${d} (${r.pct < 0 ? '−' : '+'}${Math.abs(Math.round(r.pct))}%)`
}

/** The ratio axis: always shows the 0.95–1.05 band, widens to the data, never past 0.5–2. */
export function ratioDomain(ratios: (number | null)[]): { min: number; max: number } {
  const vs = ratios.filter((r): r is number => r !== null && Number.isFinite(r))
  const min = Math.max(0.5, Math.min(0.9, ...vs))
  const max = Math.min(2, Math.max(1.1, ...vs))
  return { min, max }
}

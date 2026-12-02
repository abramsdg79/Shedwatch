import type { AlertsSettings, BatteryPart, InverterPart, SolarPart, SystemSettings, Tariff } from './types'

/** A number from a form field; blank, null or not a number gives null. */
export function numOrNull(v: unknown): number | null {
  if (v === null || v === undefined || v === '') return null
  const n = typeof v === 'number' ? v : Number(v)
  return Number.isFinite(n) ? n : null
}

const str = (v: string | null | undefined): string | null => (v && v.trim() ? v.trim() : null)

/** "50, 20" → [50, 20]; null if any entry is not a whole number in 1..99. */
export function parseThresholds(text: string): number[] | null {
  const parts = text.split(',').map((p) => p.trim()).filter(Boolean)
  const nums = parts.map(Number)
  return nums.every((n) => Number.isInteger(n) && n >= 1 && n <= 99) ? nums : null
}

export const blankInverter = (): InverterPart => ({ make: null, model: null, rated_kw: null, count: 1, installed: null, warranty_until: null })
export const blankBattery = (): BatteryPart => ({ make: null, model: null, kwh: null, count: 1, installed: null, warranty_until: null })
export const blankSolar = (): SolarPart => ({ name: null, panels: null, panel_w: null, facing: null, installed: null, warranty_until: null })

const count = (v: unknown) => Math.max(1, Math.round(numOrNull(v) ?? 1))
const dates = (p: { installed: string | null; warranty_until: string | null }) => ({
  installed: str(p.installed),
  warranty_until: str(p.warranty_until),
})
const isEmpty = (o: object) =>
  Object.entries(o).every(([k, v]) => k === 'count' || v === null)

/** Sets the Location field. Clearing it also clears the coordinates and the
 * found label, so the save turns the forecast off rather than keeping the
 * looked-up place. */
export function setLocation(s: SystemSettings, location: string | null): void {
  s.location = location
  if (!location || !location.trim()) {
    s.latitude = null
    s.longitude = null
    s.location_label = null
  }
}

/** The System form as the server expects it: blanks are null, empty parts dropped. */
export function tidySystem(s: SystemSettings): SystemSettings {
  const inverter = s.inverter
    .map((v) => ({ make: str(v.make), model: str(v.model), rated_kw: numOrNull(v.rated_kw), count: count(v.count), ...dates(v) }))
    .filter((v) => !isEmpty(v))
  const battery = s.battery
    .map((b) => ({ make: str(b.make), model: str(b.model), kwh: numOrNull(b.kwh), count: count(b.count), ...dates(b) }))
    .filter((b) => !isEmpty(b))
  const solar = s.solar
    .map((p) => {
      const panels = numOrNull(p.panels)
      return { name: str(p.name), panels: panels === null ? null : Math.round(panels), panel_w: numOrNull(p.panel_w), facing: str(p.facing), ...dates(p) }
    })
    .filter((p) => !isEmpty(p))
  return {
    name: str(s.name),
    location: str(s.location),
    latitude: numOrNull(s.latitude),
    longitude: numOrNull(s.longitude),
    location_label: str(s.location_label),
    inverter_w: numOrNull(s.inverter_w),
    battery_kwh: numOrNull(s.battery_kwh),
    pv_kwp: numOrNull(s.pv_kwp),
    shutdown_soc: numOrNull(s.shutdown_soc),
    efficiency: numOrNull(s.efficiency),
    inverter,
    battery,
    solar,
  }
}

/** Number fields back to numbers (form inputs can hand back strings). */
export function tidyAlerts(a: AlertsSettings): AlertsSettings {
  const n = (v: unknown, d: number) => numOrNull(v) ?? d
  return {
    ...a,
    grid_debounce_s: n(a.grid_debounce_s, 5),
    soc_hysteresis: n(a.soc_hysteresis, 5),
    comms_lost_after_s: n(a.comms_lost_after_s, 60),
    outage_runtime_min: n(a.outage_runtime_min, 60),
  }
}

export function tidyTariffs(ts: Tariff[]): Tariff[] {
  return ts.map((t) => ({
    from: t.from,
    vat: numOrNull(t.vat) ?? 0,
    fixed_monthly: numOrNull(t.fixed_monthly) ?? 0,
    fixed_daily: numOrNull(t.fixed_daily) ?? 0,
    blocks: t.blocks
      .map(([size, price]) => [numOrNull(size), numOrNull(price)] as const)
      .filter(([, price]) => price !== null)
      .map(([size, price]) => [size ?? 0, price as number] as [number, number]),
  }))
}

/** The Access section's status line. */
export function accessStatusText(locked: boolean): string {
  return locked ? 'Viewing needs a login.' : 'Dashboard is open to anyone who can reach it.'
}

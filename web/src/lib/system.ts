import type { BatteryPart, InverterPart, SolarPart, SystemInfo } from './types'

export type WarrantyLevel = 'ok' | 'soon' | 'expired'

/** Under this many months left, a warranty shows as ending soon. */
const SOON_MONTHS = 6

function parseDay(s: string | null): Date | null {
  const m = s?.match(/^(\d{4})-(\d{2})-(\d{2})$/)
  if (!m) return null
  const d = new Date(Number(m[1]), Number(m[2]) - 1, Number(m[3]))
  return d.getMonth() === Number(m[2]) - 1 ? d : null
}

/** "until 2031-05-01 · 4 y 5 m left", or "expired …"; null without a valid date. */
export function warrantyStatus(until: string | null, now: number): { text: string; level: WarrantyLevel } | null {
  const end = parseDay(until)
  if (!end) return null
  const t = new Date(now)
  const today = new Date(t.getFullYear(), t.getMonth(), t.getDate())
  if (end < today) return { text: `expired ${until}`, level: 'expired' }
  let months = (end.getFullYear() - today.getFullYear()) * 12 + end.getMonth() - today.getMonth()
  if (end.getDate() < today.getDate()) months -= 1
  let left: string
  if (months < 1) {
    const days = Math.round((end.getTime() - today.getTime()) / 86_400_000)
    left = days === 0 ? 'ends today' : `${days} day${days === 1 ? '' : 's'} left`
  } else {
    const y = Math.floor(months / 12)
    const m = months % 12
    left = [y ? `${y} y` : '', m ? `${m} m` : ''].filter(Boolean).join(' ') + ' left'
  }
  return { text: `until ${until} · ${left}`, level: months < SOON_MONTHS ? 'soon' : 'ok' }
}

const label = (make: string | null, model: string | null, fallback: string) =>
  [make, model].filter((x) => x && x.trim()).join(' ') || fallback

const count = (n: number) => (n > 1 ? `${n} × ` : '')
const each = (n: number) => (n > 1 ? ' each' : '')

export function inverterLine(v: InverterPart): string {
  const size = v.rated_kw ? ` · ${v.rated_kw} kW${each(v.count)}` : ''
  return `${count(v.count)}${label(v.make, v.model, 'Inverter')}${size}`
}

export function batteryLine(b: BatteryPart): string {
  const size = b.kwh ? ` · ${b.kwh} kWh${each(b.count)}` : ''
  return `${count(b.count)}${label(b.make, b.model, 'Battery')}${size}`
}

export function solarLine(p: SolarPart, i: number): string {
  const name = p.name?.trim() || `String ${i + 1}`
  const panels = p.panels && p.panel_w ? `${p.panels} × ${p.panel_w} W` : p.panels ? `${p.panels} panels` : ''
  const rest = [panels, p.facing?.trim()].filter(Boolean).join(' · ')
  return rest ? `${name}: ${rest}` : name
}

/** Whether any inverter, battery or solar string is described. */
export function hasDetails(s: SystemInfo): boolean {
  return s.inverter.length + s.battery.length + s.solar.length > 0
}

import { AUX_PORT, LOAD_LIMIT } from './tou'
import type { EnergyDay, EnergyNight, InverterSettings } from './types'

/** First register of the settings block (`raw[0]`). */
const FIRST_REG = 217

const onOff = (v: boolean) => (v ? 'on' : 'off')
const pct = (v: number) => `${v}%`
const amps = (v: number) => `${v} A`
const watts = (v: number) => `${v} W`
const volts = (v: number) => `${v.toFixed(2)} V`
/** "Zero export (Limited to home)" → "Zero export" */
const loadLimit = (v: number) => (LOAD_LIMIT[v] ?? `Mode ${v}`).replace(/ \(.*\)$/, '')
const auxPort = (v: number) => AUX_PORT[v] ?? `Mode ${v}`
const priority = (v: boolean) => (v ? 'Load first' : 'Battery first')

type Field = {
  [K in keyof InverterSettings]: InverterSettings[K] extends number | boolean
    ? { key: K; reg: number; label: string; show: (v: InverterSettings[K]) => string }
    : never
}[keyof InverterSettings]

/**
 * Named fields and the register each comes from. Boolean fields are bit 0
 * of their register: when the register changes but the bit does not, the
 * register is listed raw instead.
 */
const FIELDS: Field[] = [
  { key: 'battery_shutdown_soc', reg: 217, label: 'Shutdown SoC', show: pct },
  { key: 'battery_restart_soc', reg: 218, label: 'Restart SoC', show: pct },
  { key: 'battery_low_soc', reg: 219, label: 'Low battery SoC', show: pct },
  { key: 'grid_charge_current_a', reg: 230, label: 'Grid charge current', show: amps },
  { key: 'grid_charge_enabled', reg: 232, label: 'Grid charge', show: onOff },
  { key: 'aux_port', reg: 235, label: 'Aux port', show: auxPort },
  { key: 'priority_load', reg: 243, label: 'Priority', show: priority },
  { key: 'load_limit', reg: 244, label: 'Load limit', show: loadLimit },
  { key: 'max_sell_w', reg: 245, label: 'Max sell power', show: watts },
  { key: 'solar_export', reg: 247, label: 'Solar export', show: onOff },
  { key: 'use_timer', reg: 248, label: 'Use timer', show: onOff },
]

/** Slot registers: 250–255 time, 256–261 power, 262–267 voltage, 268–273 SoC, 274–279 flags. */
const SLOT_REGS = { first: 250, last: 279 }

/**
 * What changed from `a` to `b`, one line each: named fields by name, slots
 * by number (labelled with `b`'s times), and any other register by number.
 */
export function diffSettings(a: InverterSettings, b: InverterSettings): string[] {
  const out: string[] = []
  const covered = new Set<number>()

  for (const f of FIELDS) {
    const x = a[f.key]
    const y = b[f.key]
    if (x !== y) {
      // the `Field` union pairs each key with its own `show`
      const show = f.show as (v: number | boolean) => string
      out.push(`${f.label} ${show(x)} → ${show(y)}`)
      covered.add(f.reg)
    } else if (typeof x === 'number') {
      covered.add(f.reg) // the whole register is the value
    }
  }

  const n = Math.min(a.slots.length, b.slots.length)
  for (let i = 0; i < n; i++) {
    const s = a.slots[i]
    const t = b.slots[i]
    const name = `Slot ${i + 1}`
    const label = `${name} (${t.start}–${t.end})`
    if (s.start !== t.start) out.push(`${name} start ${s.start} → ${t.start}`)
    if (s.power_w !== t.power_w) out.push(`${label} power ${watts(s.power_w)} → ${watts(t.power_w)}`)
    if (volts(s.voltage) !== volts(t.voltage)) out.push(`${label} voltage ${volts(s.voltage)} → ${volts(t.voltage)}`)
    if (s.soc !== t.soc) out.push(`${label} SoC ${pct(s.soc)} → ${pct(t.soc)}`)
    if (s.grid_charge !== t.grid_charge) out.push(`${label} grid charge ${onOff(s.grid_charge)} → ${onOff(t.grid_charge)}`)
    if (s.gen_charge !== t.gen_charge)
      out.push(`${label} generator charge ${onOff(s.gen_charge)} → ${onOff(t.gen_charge)}`)
    if ((s.raw_flags & ~3) !== (t.raw_flags & ~3)) out.push(`${label} flags ${s.raw_flags} → ${t.raw_flags}`)
  }
  for (let r = SLOT_REGS.first; r <= SLOT_REGS.last; r++) covered.add(r)

  const len = Math.min(a.raw.length, b.raw.length)
  for (let i = 0; i < len; i++) {
    const reg = FIRST_REG + i
    if (!covered.has(reg) && a.raw[i] !== b.raw[i]) out.push(`Register ${reg}: ${a.raw[i]} → ${b.raw[i]}`)
  }
  return out
}

export interface NightFigures {
  /** lowest SoC of the morning day (approx.) */
  socMin: number | null
  /** grid import in the dark on the days the night spans (approx.) */
  gridKwh: number
}

/** Approximate figures for one night, from the per-day totals. */
function figures(n: EnergyNight, days: EnergyDay[]): NightFigures {
  const spanned = days.filter((d) => d.start < n.end && d.end > n.start)
  const morning = days.find((d) => d.start <= n.end && n.end < d.end)
  return {
    socMin: morning?.soc_min ?? null,
    gridKwh: spanned.reduce((a, d) => a + d.import_dark, 0),
  }
}

/** Nights averaged for the "before" figures. */
const BEFORE_NIGHTS = 7

/**
 * The first night that starts after a change at `changeMs`, with its
 * approximate lowest SoC and grid import, next to the average of up to 7
 * nights that had ended by the change. Null when no night has started since.
 */
export function nightAfter(
  changeMs: number,
  nights: EnergyNight[],
  days: EnergyDay[],
): ({ night: EnergyNight; before: NightFigures | null } & NightFigures) | null {
  const sorted = [...nights].sort((x, y) => x.start - y.start)
  const night = sorted.find((n) => n.start * 1000 > changeMs)
  if (!night) return null
  const prior = sorted.filter((n) => n.end * 1000 <= changeMs).slice(-BEFORE_NIGHTS).map((n) => figures(n, days))
  let before: NightFigures | null = null
  if (prior.length) {
    const socs = prior.map((p) => p.socMin).filter((v): v is number => v !== null)
    before = {
      socMin: socs.length ? socs.reduce((a, v) => a + v, 0) / socs.length : null,
      gridKwh: prior.reduce((a, p) => a + p.gridKwh, 0) / prior.length,
    }
  }
  return { night, ...figures(night, days), before }
}

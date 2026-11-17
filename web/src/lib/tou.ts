import type { InverterSettings, TouSlot } from './types'

export const LOAD_LIMIT: Record<number, string> = {
  0: 'Allow export (Selling first)',
  1: 'Essentials (Limited to load)',
  2: 'Zero export (Limited to home)',
}
export const AUX_PORT: Record<number, string> = { 0: 'Disabled', 1: 'Smart load', 2: 'Generator' }

/** "HH:MM" as minutes after midnight. */
export function minutes(hhmm: string): number {
  const [h, m] = hhmm.split(':').map(Number)
  return h * 60 + m
}

/** Does the slot [start, end) contain minute `m`? Slots may wrap past midnight. */
export function slotContains(s: TouSlot, m: number): boolean {
  const a = minutes(s.start)
  const b = minutes(s.end)
  if (a === b) return true // one slot covering the whole day
  return a < b ? m >= a && m < b : m >= a || m < b
}

/** Index of the slot in force at minute `m` (after midnight). */
export function activeSlot(slots: TouSlot[], m: number): number | null {
  const i = slots.findIndex((s) => slotContains(s, m))
  return i < 0 ? null : i
}

/** Slot length in minutes. */
export function slotLength(s: TouSlot): number {
  const d = (minutes(s.end) - minutes(s.start) + 1440) % 1440
  return d === 0 ? 1440 : d
}

/** Does the slot overlap the overnight window [from, to) (minutes, `to` may be past midnight)? */
function overlaps(s: TouSlot, from: number, to: number): boolean {
  const len = (to - from + 1440) % 1440 || 1440
  for (let k = 0; k < len; k += 5) if (slotContains(s, (from + k) % 1440)) return true
  return false
}

export interface NightSettings {
  /** slots in force between evening and morning */
  slots: TouSlot[]
  /** lowest SoC any of them lets the battery reach */
  floor: number
  gridCharge: boolean
}

/** What the inverter is set to do overnight, between two "HH:MM" times. */
export function nightSettings(s: InverterSettings, evening: string, morning: string): NightSettings | null {
  if (!s.use_timer) return null
  const slots = s.slots.filter((x) => overlaps(x, minutes(evening), minutes(morning)))
  if (!slots.length) return null
  return {
    slots,
    floor: Math.min(...slots.map((x) => x.soc)),
    gridCharge: slots.some((x) => x.grid_charge),
  }
}

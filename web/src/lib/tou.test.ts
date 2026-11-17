import { describe, expect, it } from 'vitest'
import { activeSlot, nightSettings, slotContains, slotLength } from './tou'
import type { InverterSettings, TouSlot } from './types'

const slot = (start: string, end: string, soc = 100, grid = false): TouSlot => ({
  start, end, power_w: 5000, soc, voltage: 49, grid_charge: grid, gen_charge: false, raw_flags: grid ? 1 : 0,
})

const slots = [
  slot('00:00', '05:00', 40, false),
  slot('05:00', '09:00', 60, true),
  slot('09:00', '13:00'),
  slot('13:00', '17:00'),
  slot('17:00', '21:00', 50),
  slot('21:00', '00:00', 40),
]
const settings = (o: Partial<InverterSettings> = {}): InverterSettings => ({
  battery_shutdown_soc: 20, battery_restart_soc: 50, battery_low_soc: 35, grid_charge_enabled: true,
  grid_charge_current_a: 40, aux_port: 0, priority_load: false, load_limit: 2, max_sell_w: 5000,
  solar_export: false, use_timer: true, slots, raw: [], ...o,
})

describe('slots', () => {
  it('contains, wrapping past midnight', () => {
    const s = slot('22:00', '02:00')
    expect(slotContains(s, 23 * 60)).toBe(true)
    expect(slotContains(s, 60)).toBe(true)
    expect(slotContains(s, 2 * 60)).toBe(false)
    expect(slotLength(s)).toBe(240)
  })
  it('active slot', () => {
    expect(activeSlot(slots, 6 * 60)).toBe(1)
    expect(activeSlot(slots, 23 * 60 + 59)).toBe(5)
    expect(activeSlot(slots, 0)).toBe(0)
  })
})

describe('nightSettings', () => {
  it('lowest SoC and grid charge across the night', () => {
    const n = nightSettings(settings(), '17:30', '06:00')!
    expect(n.slots.map((s) => s.start)).toEqual(['00:00', '05:00', '17:00', '21:00'])
    expect(n.floor).toBe(40)
    expect(n.gridCharge).toBe(true)
  })
  it('none when the timer is off', () => expect(nightSettings(settings({ use_timer: false }), '17:00', '06:00')).toBeNull())
})

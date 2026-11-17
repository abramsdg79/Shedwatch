import { describe, expect, it } from 'vitest'
import { diffSettings, nightAfter } from './settingsDiff'
import type { EnergyDay, EnergyNight, InverterSettings, TouSlot } from './types'

const hhmm = (v: number) => `${String(Math.floor(v / 100)).padStart(2, '0')}:${String(v % 100).padStart(2, '0')}`

/** Decode a 64-register block (217..=280) the way settings.rs does. */
function decode(b: number[]): InverterSettings {
  const r = (reg: number) => b[reg - 217]
  const slots: TouSlot[] = [0, 1, 2, 3, 4, 5].map((i) => ({
    start: hhmm(r(250 + i)),
    end: hhmm(r(250 + ((i + 1) % 6))),
    power_w: r(256 + i),
    soc: r(268 + i),
    voltage: r(262 + i) * 0.01,
    grid_charge: (r(274 + i) & 1) !== 0,
    gen_charge: (r(274 + i) & 2) !== 0,
    raw_flags: r(274 + i),
  }))
  return {
    battery_shutdown_soc: r(217),
    battery_restart_soc: r(218),
    battery_low_soc: r(219),
    grid_charge_enabled: (r(232) & 1) !== 0,
    grid_charge_current_a: r(230),
    aux_port: r(235),
    priority_load: (r(243) & 1) !== 0,
    load_limit: r(244),
    max_sell_w: r(245),
    solar_export: (r(247) & 1) !== 0,
    use_timer: (r(248) & 1) !== 0,
    slots,
    raw: [...b],
  }
}

/** settings::simulated(), with `edits` as [register, value]. */
function block(edits: [number, number][] = []): InverterSettings {
  const b = new Array<number>(64).fill(0)
  const set = (reg: number, v: number) => (b[reg - 217] = v)
  set(217, 20)
  set(218, 50)
  set(219, 35)
  set(230, 40)
  set(232, 1)
  set(244, 2)
  set(245, 5000)
  set(248, 1)
  const times = [0, 500, 900, 1300, 1700, 2100]
  const flags = [1, 1, 0, 0, 1, 1]
  for (let i = 0; i < 6; i++) {
    set(250 + i, times[i])
    set(256 + i, 5000)
    set(262 + i, 4900)
    set(268 + i, 100)
    set(274 + i, flags[i])
  }
  for (const [reg, v] of edits) set(reg, v)
  return decode(b)
}

describe('diffSettings', () => {
  const base = block()
  it('slot SoC', () =>
    expect(diffSettings(base, block([[273, 60]]))).toEqual(['Slot 6 (21:00–00:00) SoC 100% → 60%']))
  it('slot grid charge', () =>
    expect(diffSettings(base, block([[275, 0]]))).toEqual(['Slot 2 (05:00–09:00) grid charge on → off']))
  it('use timer', () => expect(diffSettings(base, block([[248, 0]]))).toEqual(['Use timer on → off']))
  it('shutdown SoC', () => expect(diffSettings(base, block([[217, 25]]))).toEqual(['Shutdown SoC 20% → 25%']))
  it('slot start time', () =>
    expect(diffSettings(base, block([[252, 1000]]))).toEqual(['Slot 3 start 09:00 → 10:00']))
  it('undecoded register by index', () =>
    expect(diffSettings(base, block([[236, 1]]))).toEqual(['Register 236: 0 → 1']))
  it('identical settings', () => expect(diffSettings(base, block())).toEqual([]))
  it('named fields are not also listed as registers', () =>
    expect(
      diffSettings(
        base,
        block([
          [230, 50],
          [244, 1],
          [261, 4000],
        ]),
      ),
    ).toEqual([
      'Grid charge current 40 A → 50 A',
      'Load limit Zero export → Essentials',
      'Slot 6 (21:00–00:00) power 5000 W → 4000 W',
    ]))
  it('a flag register changing outside the decoded bit shows as a register', () =>
    expect(diffSettings(base, block([[248, 3]]))).toEqual(['Register 248: 1 → 3']))
})

const H = 3600
const DAY = 86_400
const day = (i: number, importDark: number, socMin: number | null): EnergyDay =>
  ({ start: i * DAY, end: (i + 1) * DAY, import_dark: importDark, soc_min: socMin }) as EnergyDay
/** Night from 16:30 on day i to 07:30 on day i + 1. */
const night = (i: number): EnergyNight => ({ start: i * DAY + 16.5 * H, end: (i + 1) * DAY + 7.5 * H }) as EnergyNight

describe('nightAfter', () => {
  const days = [day(0, 1, 40), day(1, 2, 30), day(2, 3, 20), day(3, 4, 50)]
  const nights = [night(0), night(1), night(2)]

  it('picks the night starting after a 20:00 change', () => {
    const r = nightAfter((1 * DAY + 20 * H) * 1000, nights, days)
    expect(r?.night).toBe(nights[2])
    // days 2 and 3 (approx.), SoC low of the morning day (day 3)
    expect(r?.gridKwh).toBe(7)
    expect(r?.socMin).toBe(50)
    // only night 0 had ended by then (night 1 was under way): days 0 and 1, SoC low of day 1
    expect(r?.before).toEqual({ socMin: 30, gridKwh: 3 })
  })

  it('null when no night has started since', () => expect(nightAfter((2 * DAY + 20 * H) * 1000, nights, days)).toBeNull())

  it('no before figures without an earlier night', () => {
    const r = nightAfter(10 * H * 1000, nights, days)
    expect(r?.night).toBe(nights[0])
    expect(r?.before).toBeNull()
  })

  it('averages at most 7 earlier nights', () => {
    const ds = Array.from({ length: 12 }, (_, i) => day(i, i < 3 ? 100 : 1, i < 3 ? 0 : 50))
    const ns = Array.from({ length: 11 }, (_, i) => night(i))
    const r = nightAfter((10 * DAY + 12 * H) * 1000, ns, ds)
    expect(r?.night).toBe(ns[10])
    // nights 3..9: days 3..10, all 1 kWh and 50%
    expect(r?.before).toEqual({ socMin: 50, gridKwh: 2 })
  })
})

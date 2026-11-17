import { isoDate } from './analysis'
import type { EnergyDay, Tariff } from './types'

/** The tariff in force on a local date: the latest with `from` ≤ date. */
export function tariffOn(tariffs: Tariff[], isoDay: string): Tariff | null {
  let best: Tariff | null = null
  for (const t of tariffs) if (t.from <= isoDay && (best === null || t.from > best.from)) best = t
  return best
}

/** Energy cost (excl. VAT) of `kwh` taken after `used` kWh this month. */
function throughBlocks(used: number, kwh: number, t: Tariff): number {
  let cost = 0
  let floor = 0
  for (let i = 0; i < t.blocks.length && kwh > 0; i++) {
    const [size, price] = t.blocks[i]
    const last = i === t.blocks.length - 1
    const ceil = last ? Infinity : floor + size
    const take = Math.min(kwh, Math.max(0, ceil - Math.max(used, floor)))
    if (take > 0) {
      cost += take * price
      kwh -= take
      used += take
    }
    floor = ceil
  }
  return cost
}

const monthKey = (unixS: number) => {
  const d = new Date(unixS * 1000)
  return d.getFullYear() * 12 + d.getMonth()
}

export function daysInMonth(unixS: number): number {
  const d = new Date(unixS * 1000)
  return new Date(d.getFullYear(), d.getMonth() + 1, 0).getDate()
}

/**
 * Energy cost incl. VAT per day. Days must be in date order and include every
 * earlier day of their month that is in the input: the block position carries
 * across days and resets at each local month change. A day with no tariff in
 * force gives null (its kWh still count towards the month's blocks).
 */
export function priceDays(days: { start: number; kwh: number }[], tariffs: Tariff[]): (number | null)[] {
  let month = NaN
  let used = 0
  return days.map(({ start, kwh }) => {
    const m = monthKey(start)
    if (m !== month) {
      month = m
      used = 0
    }
    const t = tariffOn(tariffs, isoDate(start * 1000))
    const kw = Math.max(0, kwh)
    const cost = t ? throughBlocks(used, kw, t) * (1 + t.vat) : null
    used += kw
    return cost
  })
}

/** Fixed charges incl. VAT: daily × days, monthly prorated by days of the month. */
export function fixedCharges(days: { start: number }[], tariffs: Tariff[]): number {
  let sum = 0
  for (const { start } of days) {
    const t = tariffOn(tariffs, isoDate(start * 1000))
    if (t) sum += (t.fixed_daily + t.fixed_monthly / daysInMonth(start)) * (1 + t.vat)
  }
  return sum
}

/**
 * Energy cost incl. VAT of the month-to-date daily mean × days in the month;
 * null when no time has elapsed yet (no mean to project from).
 */
export function monthProjection(mtdKwh: number, daysElapsed: number, daysInMonth: number, t: Tariff): number | null {
  if (daysElapsed <= 0) return null
  return throughBlocks(0, (mtdKwh / daysElapsed) * daysInMonth, t) * (1 + t.vat)
}

/** The incl.-VAT rate of the block the next kWh falls in. */
export function marginalRate(monthKwhSoFar: number, t: Tariff): number {
  let ceil = 0
  for (let i = 0; i < t.blocks.length - 1; i++) {
    ceil += t.blocks[i][0]
    if (monthKwhSoFar < ceil) return t.blocks[i][1] * (1 + t.vat)
  }
  return t.blocks[t.blocks.length - 1][1] * (1 + t.vat)
}

/** Local-midnight edges from the 1st of `start`'s month up to `start`; empty when it is the 1st. */
export function leadEdges(start: number): number[] {
  const s = new Date(start * 1000)
  const n = s.getDate() - 1
  if (n <= 0) return []
  return Array.from({ length: n + 1 }, (_, i) => new Date(s.getFullYear(), s.getMonth(), 1 + i).getTime() / 1000)
}

export interface CostView {
  /** grid import over the range, energy incl. VAT (priced days only); null if no day is priced */
  grid: number | null
  /** the home's load priced the same way: without solar and battery */
  without: number | null
  /** without − grid; fixed charges are the same either way so not counted */
  saved: number | null
  /** fixed charges incl. VAT for the days with data in the range */
  fixed: number
  /** days with data in the range (what `fixed` covers) */
  fixedDays: number
  /** in-range days before the first tariff (not priced) */
  unpriced: number
  /** month to date, when the range reaches today */
  month: {
    mtdKwh: number
    /** days from the start of the month's first day with data until now */
    elapsedDays: number
    mtd: number
    /** fixed charges for the month's days with data */
    fixedMtd: number
    /** null when no time has elapsed this month yet */
    projection: number | null
    /** the whole month's fixed charges */
    fixedMonth: number
  } | null
  /** incl.-VAT rate of the block reached so far in the latest month */
  marginal: number | null
}

/**
 * Cost of the range in `days`, walking `lead` (the earlier days of the first
 * month) first so the blocks start in the right place. Null with no tariff.
 */
export function costView(lead: EnergyDay[], days: EnergyDay[], tariffs: Tariff[], nowMs: number): CostView | null {
  if (!tariffs.length || !days.length) return null
  const all = [...lead, ...days]
  const sum = (xs: (number | null)[]) => xs.reduce<number>((a, x) => a + (x ?? 0), 0)
  const priced = (key: 'import' | 'load') =>
    priceDays(all.map((d) => ({ start: d.start, kwh: d.totals[key] })), tariffs).slice(lead.length)
  const gridDays = priced('import')
  const unpriced = gridDays.filter((x) => x === null).length
  const anyPriced = unpriced < days.length
  const grid = anyPriced ? sum(gridDays) : null
  const without = anyPriced ? sum(priced('load')) : null
  const withData = (ds: EnergyDay[]) => ds.filter((d) => d.coverage > 0)

  const lastDay = days[days.length - 1]
  const lastMonth = monthKey(lastDay.start)
  const monthDays = all.filter((d) => monthKey(d.start) === lastMonth)
  const mtdKwh = monthDays.reduce((a, d) => a + Math.max(0, d.totals.import), 0)
  const nowT = tariffOn(tariffs, isoDate(lastDay.start * 1000))
  const marginal = nowT ? marginalRate(mtdKwh, nowT) : null

  let month: CostView['month'] = null
  const reachesToday = nowMs >= lastDay.start * 1000 && nowMs < lastDay.end * 1000
  if (reachesToday && nowT) {
    // counters include gaps between samples, so divide by elapsed time, not sampled slots
    const first = monthDays.find((d) => d.coverage > 0)
    const elapsed = first ? Math.max(0, nowMs - first.start * 1000) / 86_400_000 : 0
    const mtd = sum(priceDays(monthDays.map((d) => ({ start: d.start, kwh: d.totals.import })), tariffs))
    month = {
      mtdKwh,
      elapsedDays: elapsed,
      mtd,
      fixedMtd: fixedCharges(withData(monthDays), tariffs),
      projection: monthProjection(mtdKwh, elapsed, daysInMonth(lastDay.start), nowT),
      fixedMonth: (nowT.fixed_monthly + nowT.fixed_daily * daysInMonth(lastDay.start)) * (1 + nowT.vat),
    }
  }

  return {
    grid,
    without,
    saved: grid !== null && without !== null ? without - grid : null,
    fixed: fixedCharges(withData(days), tariffs),
    fixedDays: withData(days).length,
    unpriced,
    month,
    marginal,
  }
}

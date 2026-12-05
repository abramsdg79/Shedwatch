import type { EnergyAnalysis, EnergyCounters, EnergyDay, EnergyNight, SystemSpec } from './types'

export type Metric = keyof EnergyCounters
/** What the Energy panel's chart shows. */
export type View = Metric | 'balance'

export const METRICS: { key: Metric; label: string; colour: string }[] = [
  { key: 'pv', label: 'Solar', colour: 'var(--pv)' },
  { key: 'load', label: 'Home', colour: 'var(--load)' },
  { key: 'import', label: 'Grid import', colour: 'var(--grid)' },
  { key: 'export', label: 'Grid export', colour: 'var(--grid)' },
  { key: 'charge', label: 'Battery charged', colour: 'var(--batt)' },
  { key: 'discharge', label: 'Battery discharged', colour: 'var(--batt)' },
]

/** A day counts as full above this coverage. */
export const FULL_DAY = 0.9
/** Fewer full days than this and the figures carry a warning. */
export const ENOUGH_DAYS = 7
/** A night counts towards the planner above this coverage. */
const NIGHT_COVERAGE = 0.8

export type EnergyRange = { key: '7d' | '30d' } | { key: 'custom'; from: string; to: string }

const pad = (n: number) => String(n).padStart(2, '0')

/** Local date as YYYY-MM-DD. */
export function isoDate(ms: number): string {
  const d = new Date(ms)
  return `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())}`
}

/**
 * Local midnights in unix seconds: n days need n + 1 edges. 7d/30d end with
 * today (so far); custom runs from one date to another, both included.
 */
export function dayEdges(r: EnergyRange, now: number): number[] {
  let first: Date
  let n: number
  if (r.key === 'custom') {
    const [fy, fm, fd] = r.from.split('-').map(Number)
    const [ty, tm, td] = r.to.split('-').map(Number)
    first = new Date(fy, fm - 1, fd)
    const last = new Date(ty, tm - 1, td)
    n = Math.round((last.getTime() - first.getTime()) / 86_400_000) + 1
  } else {
    n = r.key === '7d' ? 7 : 30
    const today = new Date(now)
    first = new Date(today.getFullYear(), today.getMonth(), today.getDate() - (n - 1))
  }
  // Built from the calendar date each time, so DST changes do not drift the edges.
  return Array.from({ length: Math.max(n, 0) + 1 }, (_, i) =>
    new Date(first.getFullYear(), first.getMonth(), first.getDate() + i).getTime() / 1000,
  )
}

/**
 * Finished days with any data, and how many of them are full. The day still
 * in progress (`end` after `now`, unix seconds) is left out: it cannot be full
 * yet, so counting it would keep the 7d range (six days plus today) short of
 * ENOUGH_DAYS all day. Enough is ENOUGH_DAYS full days, or every finished day
 * when the range holds fewer.
 */
export function dataQuality(days: EnergyDay[], now: number): { withData: number; full: number; enough: boolean } {
  const ended = days.filter((d) => d.end <= now)
  const withData = ended.filter((d) => d.coverage > 0).length
  const full = ended.filter((d) => d.coverage >= FULL_DAY).length
  return { withData, full, enough: ended.length > 0 && full >= Math.min(ENOUGH_DAYS, ended.length) }
}

export interface Summary {
  totals: EnergyCounters
  /** per day with data */
  average: EnergyCounters
  days: number
  /** share of the home's use not taken from the grid (0..1), null without use */
  selfSufficiency: number | null
  importDaylight: number
  importDark: number
}

export function summarise(days: EnergyDay[]): Summary {
  const zero = (): EnergyCounters => ({ pv: 0, load: 0, import: 0, export: 0, charge: 0, discharge: 0 })
  const totals = zero()
  let home = 0
  let fromGrid = 0
  let importDaylight = 0
  let importDark = 0
  const live = days.filter((d) => d.coverage > 0)
  for (const d of live) {
    for (const k of Object.keys(totals) as Metric[]) totals[k] += d.totals[k]
    home += d.home_from_solar + d.home_from_battery + d.home_from_grid
    fromGrid += d.home_from_grid
    importDaylight += d.import_daylight
    importDark += d.import_dark
  }
  const average = zero()
  for (const k of Object.keys(totals) as Metric[]) average[k] = live.length ? totals[k] / live.length : 0
  return {
    totals,
    average,
    days: live.length,
    selfSufficiency: home > 0 ? 1 - fromGrid / home : null,
    importDaylight,
    importDark,
  }
}

/** Usable battery kWh: the config value, else the estimate, else null. */
export function batteryKwh(a: EnergyAnalysis): { kwh: number; source: 'config' | 'estimate' } | null {
  if (a.system.battery_kwh) return { kwh: a.system.battery_kwh, source: 'config' }
  if (a.capacity_estimate) return { kwh: a.capacity_estimate.kwh, source: 'estimate' }
  return null
}

// ---- night planner ----------------------------------------------------------

export interface PlanInput {
  capacityKwh: number
  shutdownSoc: number
  /** hours of grid outage at the average night load to keep in reserve */
  reserveHours: number
  /** SoC at the evening crossover */
  startSoc: number
  efficiency: number
}

export interface NightPlan {
  night: EnergyNight
  /** battery % the night needs */
  needPct: number
  /** SoC needed at the evening crossover to reach morning without going below the floor */
  startNeeded: number
  covered: boolean
  /** unix s the battery would reach the floor, null if it lasts */
  floorAt: number | null
  /** home kWh moved off the grid */
  savedKwh: number
  /** home kWh still from the grid */
  gridKwh: number
}

export interface Plan {
  /** lowest SoC to discharge to overnight: shutdown + outage reserve */
  floor: number
  reservePct: number
  /** battery kWh available between start and floor */
  availableKwh: number
  nights: NightPlan[]
  covered: number
  /** median and worst night, in battery % */
  typicalPct: number | null
  worstPct: number | null
  /** SoC needed at the evening crossover for the typical / worst night */
  typicalStart: number | null
  worstStart: number | null
  avgSavedKwh: number | null
  /** typical (median) time the floor is reached, as minutes after midnight, null if most nights last */
  typicalFloorMin: number | null
}

export function median(xs: number[]): number | null {
  if (!xs.length) return null
  const s = [...xs].sort((a, b) => a - b)
  const m = s.length >> 1
  return s.length % 2 ? s[m] : (s[m - 1] + s[m]) / 2
}

export function usableNights(nights: EnergyNight[]): EnergyNight[] {
  return nights.filter((n) => n.coverage >= NIGHT_COVERAGE)
}

/** Minutes after local midnight, counting past midnight as the next day (e.g. 01:00 → 1500). */
function nightMinutes(ts: number, nightStart: number): number {
  const d = new Date(ts * 1000)
  const start = new Date(nightStart * 1000)
  const sameDay = d.toDateString() === start.toDateString()
  return d.getHours() * 60 + d.getMinutes() + (sameDay ? 0 : 1440)
}

export function plan(nights: EnergyNight[], p: PlanInput): Plan {
  const ns = usableNights(nights)
  const cap = p.capacityKwh
  const avgLoadKw = ns.length ? ns.reduce((a, n) => a + n.avg_load_w, 0) / ns.length / 1000 : 0
  const reservePct = cap > 0 ? ((p.reserveHours * avgLoadKw) / p.efficiency / cap) * 100 : 0
  const floor = Math.min(p.startSoc, Math.ceil(p.shutdownSoc + reservePct))
  const availableKwh = Math.max(0, ((p.startSoc - floor) / 100) * cap)

  const out = ns.map((night): NightPlan => {
    const needPct = cap > 0 ? (night.need_kwh / cap) * 100 : Infinity
    const covered = night.need_kwh <= availableKwh
    const hit = covered ? undefined : night.curve.find(([, k]) => k >= availableKwh)
    const used = Math.min(night.need_kwh, availableKwh)
    return {
      night,
      needPct,
      startNeeded: floor + needPct,
      covered,
      floorAt: hit ? hit[0] : null,
      savedKwh: used * p.efficiency,
      gridKwh: (night.need_kwh - used) * p.efficiency,
    }
  })
  const pcts = out.map((x) => x.needPct)
  const typicalPct = median(pcts)
  const worstPct = pcts.length ? Math.max(...pcts) : null
  const floorMins = out.filter((x) => x.floorAt !== null).map((x) => nightMinutes(x.floorAt!, x.night.start))
  return {
    floor,
    reservePct,
    availableKwh,
    nights: out,
    covered: out.filter((x) => x.covered).length,
    typicalPct,
    worstPct,
    typicalStart: typicalPct === null ? null : floor + typicalPct,
    worstStart: worstPct === null ? null : floor + worstPct,
    avgSavedKwh: out.length ? out.reduce((a, x) => a + x.savedKwh, 0) / out.length : null,
    typicalFloorMin: floorMins.length * 2 > out.length ? median(floorMins) : null,
  }
}

// ---- sizing -------------------------------------------------------------------

export type Tone = 'ok' | 'watch' | 'tight' | 'unknown'

export interface Verdict {
  tone: Tone
  headline: string
  detail: string[]
}

const f1 = (x: number) => x.toFixed(1)
const pct = (x: number) => `${Math.round(x)}%`

export function inverterVerdict(days: EnergyDay[], sys: SystemSpec): Verdict {
  const live = days.filter((d) => d.coverage > 0)
  if (!live.length) return { tone: 'unknown', headline: 'No data yet', detail: [] }
  const peak = Math.max(...live.map((d) => d.peak_load_w))
  const heavy = live.reduce((a, d) => a + d.heavy_min, 0)
  const share = (peak / sys.inverter_w) * 100
  const heavyPerDay = heavy / live.length
  const tone: Tone = share >= 95 || heavyPerDay >= 30 ? 'tight' : share >= 75 || heavyPerDay >= 5 ? 'watch' : 'ok'
  const headline =
    tone === 'ok'
      ? 'Comfortably big enough'
      : tone === 'watch'
        ? 'Big enough, with peaks getting close'
        : 'Running near its limit: consider a bigger inverter or a second one in parallel'
  return {
    tone,
    headline,
    detail: [
      `Highest home draw ${f1(peak / 1000)} kW, ${pct(share)} of the ${f1(sys.inverter_w / 1000)} kW rating`,
      `${Math.round(heavyPerDay)} min a day above 80% of the rating`,
      'Peaks are 30 s averages; a kettle or pump starting can surge higher for a moment',
    ],
  }
}

export function batteryVerdict(p: Plan | null, capacity: number | null, days: EnergyDay[]): Verdict {
  const outageMin = days.reduce((a, d) => a + d.outage_min, 0)
  const worstDrop = Math.max(0, ...days.map((d) => d.outage_soc_drop))
  const outage =
    outageMin > 0
      ? `Grid outages: ${Math.round(outageMin)} min in this range; ${worstDrop > 0 ? `the battery dropped at most ${worstDrop}% in one` : 'no noticeable battery drop'}`
      : 'No grid outages in this range'
  if (!p || capacity === null)
    return {
      tone: 'unknown',
      headline: 'Set the battery size to judge this',
      detail: ['Add battery_kwh under [system] in config.toml, or enter it in the night planner on the Battery tab', outage],
    }
  if (p.typicalPct === null) return { tone: 'unknown', headline: 'No complete night yet', detail: [outage] }
  const usable = 100 - p.floor
  const tone: Tone = p.typicalPct <= usable * 0.8 ? 'ok' : p.typicalPct <= usable ? 'watch' : 'tight'
  const short = ((p.typicalPct - usable) / 100) * capacity
  return {
    tone,
    headline:
      tone === 'tight'
        ? `Too small to carry a typical night: it would take about ${f1(short)} kWh more`
        : tone === 'watch'
          ? 'Just carries a typical night, with little to spare'
          : 'Carries a typical night with room to spare',
    detail: [
      `A typical night needs ${pct(p.typicalPct)} of the battery (${f1((p.typicalPct / 100) * capacity)} kWh); ${pct(usable)} is usable above your ${p.floor}% floor`,
      `Lasts to morning on ${p.covered} of ${p.nights.length} night${p.nights.length === 1 ? '' : 's'}`,
      outage,
    ],
  }
}

export function solarVerdict(days: EnergyDay[], s: Summary): Verdict {
  const live = days.filter((d) => d.coverage > 0)
  if (!live.length) return { tone: 'unknown', headline: 'No data yet', detail: [] }
  const daylight = live.reduce((a, d) => a + d.daylight_min, 0)
  const full = live.reduce((a, d) => a + d.full_daylight_min, 0)
  const fullShare = daylight > 0 ? full / daylight : 0
  const solarShare = s.totals.load > 0 ? s.totals.pv / s.totals.load : 0
  const dayImport = s.importDaylight / live.length
  let tone: Tone
  let headline: string
  if (fullShare >= 0.5 && dayImport < 1) {
    tone = 'ok'
    headline = 'More panels would mostly go to waste for now: the battery is already full for most of the day'
  } else if (fullShare >= 0.5) {
    tone = 'watch'
    headline = 'Solar is throttled while the battery is full, yet the grid still tops up in daylight: use the battery more first, then judge'
  } else if (dayImport >= 2) {
    tone = 'tight'
    headline = 'More panels would help: the grid covers a lot in daylight'
  } else {
    tone = 'watch'
    headline = 'Roughly matched to daytime use'
  }
  return {
    tone,
    headline,
    detail: [
      `Solar made ${pct(solarShare * 100)} of what the home used`,
      `Battery full for ${pct(fullShare * 100)} of daylight; with zero export, solar is held back then`,
      `Grid import in daylight ${f1(dayImport)} kWh a day, after dark ${f1(s.importDark / live.length)} kWh`,
    ],
  }
}

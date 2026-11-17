import { dayEdges, type EnergyRange } from './analysis'
import { api } from './api'
import { batteryStore } from './battery.svelte'
import { leadEdges } from './cost'
import type { EnergyAnalysis, EnergyDay } from './types'

const KEY = 'sunsynk.range'

function loadRange(): EnergyRange {
  try {
    const v = JSON.parse(localStorage.getItem(KEY) ?? 'null')
    if (v?.key === '7d' || v?.key === '30d') return { key: v.key }
    if (v?.key === 'custom' && typeof v.from === 'string' && typeof v.to === 'string' && v.from <= v.to)
      return { key: 'custom', from: v.from, to: v.to }
  } catch {
    /* storage unavailable or bad JSON */
  }
  return { key: '7d' }
}

/** "Last 7 days", "Last 30 days" or "3 Nov – 16 Nov". */
export function rangeText(r: EnergyRange): string {
  if (r.key !== 'custom') return r.key === '7d' ? 'Last 7 days' : 'Last 30 days'
  const d = (iso: string) => {
    const [y, m, day] = iso.split('-').map(Number)
    return new Date(y, m - 1, day).toLocaleDateString(undefined, { day: 'numeric', month: 'short' })
  }
  return `${d(r.from)} – ${d(r.to)}`
}

function sameRange(a: EnergyRange, b: EnergyRange): boolean {
  if (a.key !== 'custom' || b.key !== 'custom') return a.key === b.key
  return a.from === b.from && a.to === b.to
}

/**
 * The `/api/energy` analysis for the chosen range, shared by the Energy and
 * Battery tabs (one fetch for both). Views call `use()` when mounted and the
 * returned cleanup when unmounted; it fetches only while one is mounted, and
 * refreshes every 5 min (today's bar grows) unless the range is custom. The
 * teardown after the last cleanup waits one tick, so switching between the
 * two tabs keeps the data without a refetch.
 *
 * Cost pricing needs the days from the 1st of the range's first month (the
 * block position carries across a month), so a range starting mid-month also
 * fetches those lead days, as a separate request: `data` (and everything read
 * from it) stays exactly the selected range, so lead days never shift the
 * nights, outages, capacity estimate or solar envelope. Only cost reads
 * `leadDays`. Lead days are all in the past, so they are fetched again only
 * when their edges change (a new range start).
 */
class EnergyData {
  range = $state.raw<EnergyRange>(loadRange())
  /**
   * The last analysis fetched, tagged with the range it was fetched for. Read
   * through `data`, which hides it while the range is different (a refresh
   * for a new range still loading or failed), so no panel shows one range's
   * figures under another range's label.
   */
  #fetched = $state.raw<{ range: EnergyRange; analysis: EnergyAnalysis; lead: EnergyDay[] } | null>(null)
  loading = $state(true)
  failed = $state(false)

  /** The analysis for the current range, or null while it is not loaded. */
  get data(): EnergyAnalysis | null {
    const f = this.#fetched
    return f && sameRange(f.range, this.range) ? f.analysis : null
  }

  /** In-range days (never lead days). */
  get days(): EnergyDay[] {
    return this.data?.days ?? []
  }

  /** Days of the range's first month before the range (empty if it starts on the 1st). */
  get leadDays(): EnergyDay[] {
    const f = this.#fetched
    return f && sameRange(f.range, this.range) ? f.lead : []
  }

  #token = 0
  #users = 0
  #timer: ReturnType<typeof setInterval> | null = null
  #teardown: ReturnType<typeof setTimeout> | null = null
  /** Lead days are all in the past, so they are kept until their edges change. */
  #leadCache: { key: string; days: EnergyDay[] } | null = null

  refresh = async () => {
    const my = ++this.#token
    const range = this.range
    this.loading = true
    try {
      const edges = dayEdges(range, Date.now())
      const lead = edges.length ? leadEdges(edges[0]) : []
      const leadKey = lead.join(',')
      const cached = this.#leadCache?.key === leadKey ? this.#leadCache.days : null
      const [a, l] = await Promise.all([
        api.energy(edges),
        cached ?? (lead.length ? api.energy(lead).then((r) => r.days) : []),
      ])
      if (my !== this.#token) return
      this.#leadCache = { key: leadKey, days: l }
      this.#fetched = { range, analysis: a, lead: l }
      this.failed = false
      batteryStore.feed(a)
    } catch (err) {
      if (my !== this.#token) return
      console.warn('could not load energy analysis', err)
      this.failed = true
    } finally {
      if (my === this.#token) this.loading = false
    }
  }

  setRange(r: EnergyRange) {
    this.range = r
    try {
      localStorage.setItem(KEY, JSON.stringify(r))
    } catch {
      /* storage unavailable */
    }
    if (this.#users > 0) this.refresh()
  }

  use(): () => void {
    if (this.#users++ === 0) {
      if (this.#teardown !== null) {
        clearTimeout(this.#teardown)
        this.#teardown = null
      } else {
        this.refresh()
        this.#timer = setInterval(() => {
          if (this.range.key !== 'custom') this.refresh()
        }, 300_000)
      }
    }
    let done = false
    return () => {
      if (done) return
      done = true
      if (--this.#users > 0) return
      this.#teardown = setTimeout(() => {
        this.#teardown = null
        if (this.#timer !== null) clearInterval(this.#timer)
        this.#timer = null
        this.#token++ // drop a fetch still in flight
        this.loading = false
      }, 0)
    }
  }
}

export const energyData = new EnergyData()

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
 * `leadDays`.
 */
class EnergyData {
  range = $state.raw<EnergyRange>(loadRange())
  data = $state.raw<EnergyAnalysis | null>(null)
  /** Days of the range's first month before the range (empty if it starts on the 1st). */
  leadDays = $state.raw<EnergyDay[]>([])
  loading = $state(true)
  failed = $state(false)

  /** In-range days (never lead days). */
  get days(): EnergyDay[] {
    return this.data?.days ?? []
  }

  #token = 0
  #users = 0
  #timer: ReturnType<typeof setInterval> | null = null
  #teardown: ReturnType<typeof setTimeout> | null = null

  refresh = async () => {
    const my = ++this.#token
    this.loading = true
    try {
      const edges = dayEdges(this.range, Date.now())
      const lead = edges.length ? leadEdges(edges[0]) : []
      const [a, l] = await Promise.all([api.energy(edges), lead.length ? api.energy(lead) : null])
      if (my !== this.#token) return
      this.data = a
      this.leadDays = l?.days ?? []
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

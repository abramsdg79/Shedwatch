import { dayEdges, median, usableNights } from './analysis'
import { api } from './api'
import { batteryStore } from './battery.svelte'
import { coalesce } from './coalesce'

/**
 * The runtime card's "typical night": the median night load (avg_load_w) of
 * the usable nights over the last 7 days, from its own `/api/energy` fetch
 * (not the Energy/Battery range), refreshed every 10 min while a view uses
 * it, so Live and Battery show the same figure. Each analysis is also fed to
 * `batteryStore` (config and a capacity estimate). Ref-counted `start()` /
 * `stop()` with a one-tick teardown, as `settingsStore`.
 */
class NightsStore {
  /** W, null until loaded or with no usable night */
  typicalW = $state<number | null>(null)

  #users = 0
  #timer: ReturnType<typeof setInterval> | null = null
  #teardown: ReturnType<typeof setTimeout> | null = null

  load = coalesce(async () => {
    try {
      const a = await api.energy(dayEdges({ key: '7d' }, Date.now()))
      batteryStore.feed(a)
      this.typicalW = median(usableNights(a.nights).map((n) => n.avg_load_w))
    } catch (err) {
      console.warn('could not load the 7-day analysis for the runtime card', err)
    }
  })

  start() {
    if (this.#users++ > 0) return
    if (this.#teardown !== null) {
      clearTimeout(this.#teardown)
      this.#teardown = null
      return
    }
    this.load()
    this.#timer = setInterval(this.load, 10 * 60_000)
  }

  stop() {
    if (this.#users === 0 || --this.#users > 0) return
    this.#teardown = setTimeout(() => {
      this.#teardown = null
      if (this.#timer !== null) clearInterval(this.#timer)
      this.#timer = null
    }, 0)
  }
}

export const nightsStore = new NightsStore()

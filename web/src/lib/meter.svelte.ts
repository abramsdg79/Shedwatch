import { meterApi } from './meterApi'
import type { MeterView } from './types'

const REFRESH_MS = 300_000

/**
 * `GET /api/meter`, shared by the Energy panel and the Live tile. Views call
 * `load()` when mounted and the returned cleanup when unmounted; it fetches
 * while one is mounted and refreshes every 5 min, like `energyData`.
 * `reload()` fetches now (after a save).
 */
class MeterStore {
  view = $state.raw<MeterView | null>(null)
  failed = $state(false)

  #token = 0
  #users = 0
  #timer: ReturnType<typeof setInterval> | null = null

  reload = async () => {
    const my = ++this.#token
    try {
      const v = await meterApi.meter()
      if (my !== this.#token) return
      this.view = v
      this.failed = false
    } catch (err) {
      if (my !== this.#token) return
      console.warn('could not load the meter', err)
      this.failed = true
    }
  }

  load(): () => void {
    if (this.#users++ === 0) {
      void this.reload()
      this.#timer = setInterval(() => void this.reload(), REFRESH_MS)
    }
    let done = false
    return () => {
      if (done) return
      done = true
      if (--this.#users > 0) return
      if (this.#timer !== null) clearInterval(this.#timer)
      this.#timer = null
      this.#token++ // drop a fetch still in flight
    }
  }
}

export const meterStore = new MeterStore()

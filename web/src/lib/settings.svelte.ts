import { api } from './api'
import type { SettingsSnapshot } from './types'

/**
 * The inverter's settings (read by the backend once a minute), polled every
 * 60 s while at least one view that needs them is mounted. Views call
 * `start()` when mounted and `stop()` when unmounted; the count keeps one
 * poll however many are mounted.
 */
class SettingsStore {
  snapshot = $state.raw<SettingsSnapshot | null>(null)
  /** the first fetch has not finished */
  loading = $state(true)

  #users = 0
  #timer: ReturnType<typeof setInterval> | null = null

  load = async () => {
    try {
      this.snapshot = (await api.settings()) ?? this.snapshot
    } catch (err) {
      console.warn('could not load inverter settings', err)
    } finally {
      this.loading = false
    }
  }

  start() {
    if (this.#users++ > 0) return
    this.load()
    this.#timer = setInterval(this.load, 60_000)
  }

  stop() {
    if (this.#users === 0 || --this.#users > 0) return
    if (this.#timer !== null) clearInterval(this.#timer)
    this.#timer = null
  }
}

export const settingsStore = new SettingsStore()

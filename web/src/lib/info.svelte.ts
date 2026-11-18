import { api } from './api'
import type { Info } from './types'

/** GET /api/info, loaded once: the app name and the described system. */
class InfoStore {
  #info = $state.raw<Info | null>(null)
  #started = false

  get info(): Info | null {
    return this.#info
  }

  load() {
    if (this.#started) return
    this.#started = true
    api
      .info()
      .then((i) => (this.#info = i))
      .catch((e) => {
        this.#started = false
        console.warn('could not load /api/info', e)
      })
  }
}

export const infoStore = new InfoStore()

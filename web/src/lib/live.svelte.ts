import type { Tick } from './types'

export interface LiveState {
  tick: Tick | null
  connected: boolean
  lastTickAt: number | null
}

/** Pure state update for an incoming tick; `now` is the receive time in ms. */
export function applyTick(state: LiveState, tick: Tick, now: number): LiveState {
  return { tick, connected: true, lastTickAt: now }
}

export const live = $state<LiveState>({ tick: null, connected: false, lastTickAt: null })

function start() {
  if (typeof EventSource === 'undefined') return
  const es = new EventSource('/api/live')
  es.addEventListener('tick', (ev) => {
    try {
      Object.assign(live, applyTick(live, JSON.parse((ev as MessageEvent).data), Date.now()))
    } catch {
      // ignore malformed payloads
    }
  })
  es.addEventListener('open', () => {
    live.connected = true
  })
  es.addEventListener('error', () => {
    live.connected = false
  })
}

start()

import { canView, loadSession, session } from './session.svelte'
import { pushWindow, WINDOW_MS } from './runtime'
import type { Reading, Tick } from './types'

export interface LiveState {
  tick: Tick | null
  connected: boolean
  lastTickAt: number | null
  /** Last good reading, kept through failed polls so the UI rides out blips. */
  reading: Reading | null
  /** Receive time of `reading`. */
  readingAt: number | null
  /** last 5 min of `[receive ms, max(0, load − pv)]`: what the battery would supply if the grid failed now */
  drawBuf: [number, number][]
  /** last 5 min of `[receive ms, max(0, battery_w)]`: the actual battery discharge */
  dischargeBuf: [number, number][]
  /** receive time of the first good tick seen with the grid down; null while it is up (or unknown) */
  gridDownAt: number | null
}

/** Pure state update for an incoming tick; `now` is the receive time in ms. */
export function applyTick(state: LiveState, tick: Tick, now: number): LiveState {
  const r = tick.comms.ok ? tick.reading : null
  return {
    tick,
    connected: true,
    lastTickAt: now,
    reading: r ?? state.reading,
    readingAt: r ? now : state.readingAt,
    drawBuf: r
      ? pushWindow(state.drawBuf, now, Math.max(0, r.load_power_w - r.pv1_power_w - r.pv2_power_w), WINDOW_MS)
      : state.drawBuf,
    dischargeBuf: r ? pushWindow(state.dischargeBuf, now, Math.max(0, r.battery_power_w), WINDOW_MS) : state.dischargeBuf,
    gridDownAt: r ? (r.grid_connected ? null : (state.gridDownAt ?? now)) : state.gridDownAt,
  }
}

const RETRY_MS = [1000, 2000, 5000, 10000]

/** Delay before reconnect attempt `attempt` (0-based), capped at 10 s. */
export function retryDelay(attempt: number): number {
  return RETRY_MS[Math.min(attempt, RETRY_MS.length - 1)]
}

/** Ticks arrive at 1 Hz, so this much silence means the stream is dead. */
const SILENCE_MS = 10_000

/**
 * A non-SSE response (e.g. a 502 while the server restarts) leaves the
 * EventSource CLOSED for good. A connection can also hang half-open with no
 * error at all (the dev proxy does this when the backend dies; so can a
 * dropped network). Either way we must build a new one. While CONNECTING
 * the browser retries on its own, so that alone is not a reason.
 */
export function shouldRecreate(readyState: number, silentMs: number): boolean {
  return readyState === 2 /* EventSource.CLOSED */ || silentMs > SILENCE_MS
}

const EMPTY: LiveState = {
  tick: null,
  connected: false,
  lastTickAt: null,
  reading: null,
  readingAt: null,
  drawBuf: [],
  dischargeBuf: [],
  gridDownAt: null,
}

export const live = $state<LiveState>({ ...EMPTY })

let attempt = 0
let started = false
/** The pending poll while logged out, so a login can cut it short. */
let loginWait: ReturnType<typeof setTimeout> | null = null

/** Opens the live stream; safe to call again. Called again after a login, it reconnects at once. */
export function startLive() {
  if (!started) {
    started = true
    start()
  } else if (loginWait !== null && canView(session.status)) {
    clearTimeout(loginWait)
    loginWait = null
    start()
  }
}

function start() {
  loginWait = null
  if (typeof EventSource === 'undefined') return
  // A logged-out viewer reconnects once the session says they may view
  // (polled at the base delay; a login calls startLive to skip the wait).
  // What was shown before the logout is not kept.
  if (!canView(session.status)) {
    attempt = 0
    if (live.tick !== null || live.reading !== null) Object.assign(live, { ...EMPTY, drawBuf: [], dischargeBuf: [] })
    loginWait = setTimeout(start, retryDelay(attempt))
    return
  }
  const es = new EventSource('/api/live')
  let heardAt = Date.now()
  let done = false

  const check = () => {
    if (done || !shouldRecreate(es.readyState, Date.now() - heardAt)) return
    done = true
    clearInterval(watchdog)
    es.close()
    live.connected = false
    void loadSession()
    setTimeout(start, retryDelay(attempt++))
  }
  const watchdog = setInterval(check, 2000)

  es.addEventListener('tick', (ev) => {
    heardAt = Date.now()
    try {
      Object.assign(live, applyTick(live, JSON.parse((ev as MessageEvent).data), heardAt))
    } catch {
      // ignore malformed payloads
    }
  })
  es.addEventListener('open', () => {
    live.connected = true
    attempt = 0
  })
  es.addEventListener('error', () => {
    live.connected = false
    check()
  })
}


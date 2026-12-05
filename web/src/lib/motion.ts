import type { Flow } from './flow'

/** Spacing between flow dots along a line, in SVG units. */
export const DOT_PERIOD = 12

const MIN_W = 20
const FULL_W = 5000
const MIN_SPEED = 18
const MAX_SPEED = 90
/** Slow drift for a connected grid with only a trickle flowing. */
export const TRICKLE_SPEED = 6

/** 0..1 magnitude of a flow, square-rooted so small loads still read as moving. */
function level(f: Flow): number {
  const frac = (Math.abs(f.w) - MIN_W) / (FULL_W - MIN_W)
  return Math.sqrt(Math.min(1, Math.max(0, frac)))
}

/** Dot speed in SVG units per second. */
export function flowSpeed(f: Flow): number {
  return f.dir === 'idle' ? 0 : MIN_SPEED + (MAX_SPEED - MIN_SPEED) * level(f)
}

/** Line thickness in SVG units. */
export function flowWidth(f: Flow): number {
  return f.dir === 'idle' ? 2 : 3 + 2.5 * level(f)
}

/**
 * New stroke-dashoffset after `dtMs`. Lines are drawn node → inverter, so
 * 'in' moves dots forward along the path (offset decreases), 'out' backward.
 */
export function advance(offset: number, f: Flow, dtMs: number, speed = flowSpeed(f)): number {
  if (f.dir === 'idle') return offset
  const step = (speed * dtMs) / 1000
  const next = f.dir === 'in' ? offset - step : offset + step
  return ((next % DOT_PERIOD) + DOT_PERIOD) % DOT_PERIOD
}

/** The flow animation's frame rate: dots don't need the display's 120 Hz, and 30 divides
 *  60 and 120 evenly, so frames stay evenly spaced. */
export const FPS = 30
const FRAME_MS = 1000 / FPS
/** Slack for display frames landing a little early (half a 120 Hz frame). */
const FRAME_SLACK_MS = 4

/** Whether to draw at time `t` (ms), given the last drawn frame at `last`. */
export function frameDue(t: number, last: number): boolean {
  return t - last >= FRAME_MS - FRAME_SLACK_MS
}

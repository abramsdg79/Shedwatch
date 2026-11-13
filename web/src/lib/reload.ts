export interface FlushState {
  /** a history request is in flight */
  loading: boolean
  /** live points were appended since the last render */
  dirty: boolean
  /** consecutive failed history loads */
  failures: number
  lastFailureAt: number | null
  now: number
  /** Today has moved past midnight since the history was loaded */
  rollover: boolean
  /** too many live points held in memory */
  overCap: boolean
}

/** Retry delay after `failures` consecutive failures: 5 s, doubling, capped at 30 s. */
export function backoffMs(failures: number): number {
  return Math.min(5000 * 2 ** Math.max(0, failures - 1), 30_000)
}

/**
 * What the once-a-second live flush should do. A load in flight is never
 * restarted, and a failed refetch is retried only after its backoff; until
 * then the chart keeps rendering the points it has.
 */
export function nextStep(s: FlushState): 'idle' | 'render' | 'reload' {
  if (!s.dirty || s.loading) return 'idle'
  if (!s.rollover && !s.overCap) return 'render'
  const waiting = s.lastFailureAt !== null && s.now - s.lastFailureAt < backoffMs(s.failures)
  return waiting ? 'render' : 'reload'
}

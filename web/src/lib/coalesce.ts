/**
 * Wrap an async job so at most one run is in flight. Calls made meanwhile
 * fold into a single follow-up run, which reads the newest state when it starts.
 */
export function coalesce(job: () => Promise<void>): () => Promise<void> {
  let running: Promise<void> | null = null
  let again: Promise<void> | null = null
  const start = (): Promise<void> => {
    running = job().finally(() => (running = null))
    return running
  }
  return () => {
    if (!running) return start()
    again ??= running.catch(() => {}).then(() => {
      again = null
      return start()
    })
    return again
  }
}

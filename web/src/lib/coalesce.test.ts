import { describe, expect, it } from 'vitest'
import { coalesce } from './coalesce'

function deferred() {
  let resolve!: () => void
  const promise = new Promise<void>((r) => (resolve = r))
  return { promise, resolve }
}

describe('coalesce', () => {
  it('runs once when idle', async () => {
    let n = 0
    const run = coalesce(async () => void n++)
    await run()
    expect(n).toBe(1)
  })
  it('folds calls made in flight into one follow-up run', async () => {
    const gates = [deferred(), deferred()]
    let n = 0
    const run = coalesce(() => gates[n++].promise)
    const first = run()
    run()
    run()
    const last = run()
    expect(n).toBe(1)
    gates[0].resolve()
    await first
    await Promise.resolve()
    expect(n).toBe(2)
    gates[1].resolve()
    await last
    expect(n).toBe(2)
  })
  it('keeps working after a failure', async () => {
    let n = 0
    const run = coalesce(async () => {
      n++
      throw new Error('boom')
    })
    await expect(run()).rejects.toThrow('boom')
    await expect(run()).rejects.toThrow('boom')
    expect(n).toBe(2)
  })
})

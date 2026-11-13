import { describe, expect, it } from 'vitest'
import { backoffMs, nextStep, type FlushState } from './reload'

const base: FlushState = { loading: false, dirty: true, failures: 0, lastFailureAt: null, now: 100_000, rollover: false, overCap: false }

describe('backoffMs', () => {
  it('doubles from 5 s and caps at 30 s', () => {
    expect([1, 2, 3, 4, 5].map(backoffMs)).toEqual([5000, 10_000, 20_000, 30_000, 30_000])
  })
})

describe('nextStep', () => {
  it('nothing new: idle', () => expect(nextStep({ ...base, dirty: false, overCap: true })).toBe('idle'))
  it('new live points: render', () => expect(nextStep(base)).toBe('render'))
  it('a load in flight is never restarted', () => {
    expect(nextStep({ ...base, loading: true, overCap: true })).toBe('idle')
    expect(nextStep({ ...base, loading: true, rollover: true })).toBe('idle')
  })
  it('refetches on midnight rollover or too many points', () => {
    expect(nextStep({ ...base, rollover: true })).toBe('reload')
    expect(nextStep({ ...base, overCap: true })).toBe('reload')
  })
  it('after a failure, keeps rendering until the backoff has passed', () => {
    const failed = { ...base, overCap: true, failures: 2, lastFailureAt: 100_000 }
    expect(nextStep({ ...failed, now: 109_999 })).toBe('render')
    expect(nextStep({ ...failed, now: 110_000 })).toBe('reload')
  })
})

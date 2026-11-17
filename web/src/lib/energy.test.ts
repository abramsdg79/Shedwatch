import { describe, expect, it } from 'vitest'
import { energyTotals, type Counters } from './energy'

const c = (pv: number, rest: Partial<Counters> = {}): Counters => ({
  pv,
  load: pv * 2,
  import: 0,
  export: 0,
  charge: 0,
  discharge: 0,
  ...rest,
})

describe('energyTotals', () => {
  it('is null with fewer than two counter points', () => {
    expect(energyTotals([], [], 0, 100)).toBeNull()
    expect(energyTotals([10], [c(1)], 0, 100)).toBeNull()
  })

  it('sums the rise of each counter across the window', () => {
    const t = energyTotals([0, 10, 20], [c(1), c(1.5), c(3.2, { import: 0.4 })], 0, 100)!
    expect(t.pv).toBeCloseTo(2.2)
    expect(t.load).toBeCloseTo(4.4)
    expect(t.import).toBeCloseTo(0.4)
  })

  it('carries on across a midnight reset', () => {
    // 10.0 by midnight, reset, then 0.6 into the next day
    const t = energyTotals([0, 10, 20, 30], [c(8), c(10), c(0.2), c(0.6)], 0, 100)!
    expect(t.pv).toBeCloseTo(2 + 0.2 + 0.4)
  })

  it('only counts points inside the window', () => {
    const t = energyTotals([0, 10, 20, 30], [c(1), c(2), c(4), c(9)], 5, 25)!
    expect(t.pv).toBeCloseTo(2)
  })

  it('skips gap markers', () => {
    const t = energyTotals([0, 10, 20], [c(1), null, c(3)], 0, 100)!
    expect(t.pv).toBeCloseTo(2)
  })

  it('ignores non-numeric counters', () => {
    const bad = { ...c(5), pv: NaN }
    const t = energyTotals([0, 10, 20], [c(1), bad, c(3)], 0, 100)!
    expect(t.pv).toBeCloseTo(2)
  })
})

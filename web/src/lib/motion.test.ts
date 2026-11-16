import { describe, expect, it } from 'vitest'
import { DOT_PERIOD, advance, flowSpeed, flowWidth } from './motion'

describe('flowSpeed', () => {
  it('idle does not move', () => expect(flowSpeed({ dir: 'idle', w: 5 })).toBe(0))
  it('grows with magnitude, sign-independent', () => {
    const lo = flowSpeed({ dir: 'in', w: 100 })
    const hi = flowSpeed({ dir: 'out', w: -3000 })
    expect(lo).toBeGreaterThan(0)
    expect(hi).toBeGreaterThan(lo)
  })
  it('is clamped at both ends', () => {
    expect(flowSpeed({ dir: 'in', w: 20 })).toBe(18)
    expect(flowSpeed({ dir: 'in', w: 5000 })).toBe(90)
    expect(flowSpeed({ dir: 'in', w: 50000 })).toBe(90)
  })
})

describe('flowWidth', () => {
  it('idle is thin, big flows are thicker but clamped', () => {
    expect(flowWidth({ dir: 'idle', w: 0 })).toBe(2)
    expect(flowWidth({ dir: 'in', w: 20 })).toBe(3)
    expect(flowWidth({ dir: 'in', w: 5000 })).toBe(5.5)
    expect(flowWidth({ dir: 'in', w: 9000 })).toBe(5.5)
  })
})

describe('advance', () => {
  it('in moves dots forward along the path (offset decreases)', () => {
    expect(advance(10, { dir: 'in', w: 5000 }, 100)).toBeCloseTo(1)
  })
  it('out moves dots backward', () => {
    expect(advance(0, { dir: 'out', w: 5000 }, 100)).toBeCloseTo(9)
  })
  it('stays within one dot period', () => {
    const o = advance(0, { dir: 'in', w: 5000 }, 1000)
    expect(o).toBeGreaterThanOrEqual(0)
    expect(o).toBeLessThan(DOT_PERIOD)
  })
  it('idle holds still', () => expect(advance(4, { dir: 'idle', w: 0 }, 1000)).toBe(4))
  it('speed override sets the pace', () => expect(advance(10, { dir: 'in', w: 0 }, 1000, 6)).toBe(4))
})

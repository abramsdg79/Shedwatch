import { describe, expect, it } from 'vitest'
import { colour, typicalRow } from './heatmap'
import type { EnergyDay } from './types'

const day = (h: (number | null)[]) => ({ load_hourly: h }) as EnergyDay
const pad = (a: (number | null)[]) => [...a, ...Array(22).fill(null)]

describe('typicalRow', () => {
  it('takes the median per hour of non-null values', () => {
    const r = typicalRow([day(pad([100, null])), day(pad([300, 200]))])
    expect(r.slice(0, 2)).toEqual([200, 200])
    expect(r[2]).toBeNull()
  })
  it('median of an odd count', () => {
    expect(typicalRow([day(pad([1])), day(pad([9])), day(pad([4]))])[0]).toBe(4)
  })
})

describe('colour', () => {
  it('steps up with load', () => {
    expect(colour(0, 1000)).not.toBe(colour(1000, 1000))
    expect(colour(1000, 1000)).toContain('var(--load)')
  })
})

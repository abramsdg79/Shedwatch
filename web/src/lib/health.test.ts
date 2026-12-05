import { describe, expect, it } from 'vitest'
import { clockDrift, clockRead, eventCount, extremesPartialSince, driftText, faultCodes, sparkSegments, stateName } from './health'

describe('clockDrift', () => {
  it('reads the clock as local time, inverter minus real', () => {
    const real = new Date(2026, 10, 17, 14, 51, 35).getTime()
    expect(clockDrift('2026-11-17T14:42:05', real)).toBe(-570)
    expect(clockDrift('2026-11-17T14:53:35', real)).toBe(120)
  })
  it('is NaN for a string it cannot read', () => {
    expect(clockDrift('nonsense', 0)).toBeNaN()
  })
})

describe('driftText', () => {
  it('rounds to minutes and says which way', () => {
    expect(driftText(-570)).toBe('10 min slow')
    expect(driftText(-540)).toBe('9 min slow')
    expect(driftText(120)).toBe('2 min fast')
  })
  it('is on time within ±60 s', () => {
    expect(driftText(30)).toBe('on time')
    expect(driftText(-60)).toBe('on time')
    expect(driftText(60)).toBe('on time')
  })
  it('uses hours for large drift', () => {
    expect(driftText(-2 * 3600)).toBe('2 h slow')
  })
})

describe('clockRead', () => {
  it("gives the inverter's full date and time, and the real time it was read", () => {
    const real = new Date(2026, 10, 17, 14, 51, 35).getTime()
    expect(clockRead('2026-11-17T14:42:05', real)).toBe('it read Tue 17 Nov 2026, 14:42:05 at 14:51:35')
  })
  it('gives the real date too when the inverter is on another day', () => {
    const real = new Date(2026, 10, 17, 0, 5, 0).getTime()
    expect(clockRead('2026-11-16T23:50:00', real)).toBe('it read Mon 16 Nov 2026, 23:50:00 at Tue 17 Nov 2026, 00:05:00')
  })
  it('is null for a string it cannot read', () => {
    expect(clockRead('nonsense', 0)).toBeNull()
  })
})

describe('faultCodes', () => {
  it('names bits F01..F64 like the backend', () => {
    expect(faultCodes(0)).toEqual([])
    expect(faultCodes(5)).toEqual(['F01', 'F03'])
    expect(faultCodes(2 ** 40)).toEqual(['F41'])
  })
})

describe('stateName', () => {
  it('names the known states and keeps the number', () => {
    expect(stateName(2)).toBe('Normal (2)')
    expect(stateName(9)).toBe('State 9')
  })
})

describe('sparkSegments', () => {
  it('scales into the box and breaks at nulls', () => {
    const segs = sparkSegments(
      [
        [0, 10],
        [25, 20],
        [50, null],
        [75, 10],
        [100, 20],
      ],
      0,
      100,
      100,
      20,
    )
    expect(segs).toEqual(['0,20 25,0', '75,20 100,0'])
  })
  it('breaks at a gap wider than maxGap', () => {
    const segs = sparkSegments(
      [
        [0, 1],
        [10, 2],
        [60, 3],
      ],
      0,
      60,
      60,
      10,
      30,
    )
    expect(segs).toEqual(['0,10 10,5', '60,0'])
  })
  it('is empty with no values', () => {
    expect(sparkSegments([[0, null]], 0, 1, 100, 20)).toEqual([])
  })
})

describe('eventCount', () => {
  it('is a dash with no extremes recorded', () => {
    expect(eventCount(0, 0)).toBe('—')
  })
  it('counts, and says 200+ only past 200', () => {
    expect(eventCount(0, 10)).toBe('0')
    expect(eventCount(200, 10)).toBe('200')
    expect(eventCount(201, 10)).toBe('200+')
  })
})

describe('extremesPartialSince', () => {
  const h = (connected: number, extremes: number, since: number | null) => ({
    connected_samples: connected,
    extremes_samples: extremes,
    extremes_since: since,
  })
  it('is the first ts when only some samples have extremes', () => {
    expect(extremesPartialSince(h(10, 4, 1234))).toBe(1234)
  })
  it('is null when all or none have them', () => {
    expect(extremesPartialSince(h(10, 10, 5))).toBeNull()
    expect(extremesPartialSince(h(10, 0, null))).toBeNull()
  })
})

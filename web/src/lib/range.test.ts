import { describe, expect, it } from 'vitest'
import { isLive, parseLocalInput, rangeBounds, rangeLabel, toLocalInput, validateCustom } from './range'

const H = 3_600_000
const now = new Date(2026, 10, 13, 18, 20, 5).getTime() // local time

describe('rangeBounds', () => {
  it('today runs from local midnight to now', () =>
    expect(rangeBounds({ key: 'today' }, now)).toEqual({ fromMs: new Date(2026, 10, 13).getTime(), toMs: now }))
  it('24h, 7d and 30d are relative to now', () => {
    expect(rangeBounds({ key: '24h' }, now)).toEqual({ fromMs: now - 24 * H, toMs: now })
    expect(rangeBounds({ key: '7d' }, now)).toEqual({ fromMs: now - 7 * 24 * H, toMs: now })
    expect(rangeBounds({ key: '30d' }, now)).toEqual({ fromMs: now - 30 * 24 * H, toMs: now })
  })
  it('custom uses its own bounds', () =>
    expect(rangeBounds({ key: 'custom', fromMs: 1000, toMs: 5000 }, now)).toEqual({ fromMs: 1000, toMs: 5000 }))
})

describe('isLive', () => {
  it('only today and 24h follow the live stream', () => {
    expect(isLive('today')).toBe(true)
    expect(isLive('24h')).toBe(true)
    expect(isLive('7d')).toBe(false)
    expect(isLive('custom')).toBe(false)
  })
})

describe('datetime-local values', () => {
  it('round-trips local time', () => {
    const ms = new Date(2026, 0, 5, 7, 9).getTime()
    expect(toLocalInput(ms)).toBe('2026-01-05T07:09')
    expect(parseLocalInput('2026-01-05T07:09')).toBe(ms)
  })
  it('rejects empty or junk input', () => {
    expect(parseLocalInput('')).toBeNull()
    expect(parseLocalInput('nope')).toBeNull()
  })
})

describe('validateCustom', () => {
  it('accepts from < to', () =>
    expect(validateCustom('2026-11-12T08:00', '2026-11-13T08:00')).toEqual({
      ok: true,
      fromMs: new Date(2026, 10, 12, 8).getTime(),
      toMs: new Date(2026, 10, 13, 8).getTime(),
    }))
  it('rejects from >= to', () => {
    expect(validateCustom('2026-11-13T08:00', '2026-11-13T08:00')).toEqual({ ok: false, error: 'Start must be before end' })
    expect(validateCustom('2026-11-14T08:00', '2026-11-13T08:00').ok).toBe(false)
  })
  it('requires both dates', () =>
    expect(validateCustom('', '2026-11-13T08:00')).toEqual({ ok: false, error: 'Pick a start and an end' }))
})

describe('rangeLabel', () => {
  it('names the preset ranges', () => {
    expect(rangeLabel({ key: '24h' }, now)).toBe('Last 24 hours')
    expect(rangeLabel({ key: '7d' }, now)).toBe('Last 7 days')
    expect(rangeLabel({ key: '30d' }, now)).toBe('Last 30 days')
    expect(rangeLabel({ key: 'today' }, now)).toBe(new Date(now).toLocaleDateString(undefined, { weekday: 'long', day: 'numeric', month: 'long' }))
  })
  it('custom shows both ends', () => expect(rangeLabel({ key: 'custom', fromMs: 0, toMs: now }, now)).toContain('–'))
})

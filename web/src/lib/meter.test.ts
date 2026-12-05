import { describe, expect, it } from 'vitest'
import { daysText, fitWithin, maskedOrFull, photoTime, saveWarning, tileTone } from './meter'
import type { MeterCheck, MeterForecast, MeterStage, MeterView } from './types'

const NOW = new Date(2026, 11, 5, 18, 0).getTime()
const H = 3_600_000

describe('photoTime', () => {
  it('uses a recent EXIF time', () => {
    expect(photoTime(new Date(NOW - H), NOW)).toEqual({ tsMs: NOW - H, source: 'photo' })
  })
  it('falls back to now for an old, missing or future time', () => {
    expect(photoTime(new Date(NOW - 8 * 24 * H), NOW)).toEqual({ tsMs: NOW, source: 'check' })
    expect(photoTime(null, NOW)).toEqual({ tsMs: NOW, source: 'check' })
    expect(photoTime(new Date(NOW + H), NOW)).toEqual({ tsMs: NOW, source: 'check' })
    expect(photoTime(new Date(NaN), NOW)).toEqual({ tsMs: NOW, source: 'check' })
  })
  it('allows a little clock skew into the future', () => {
    expect(photoTime(new Date(NOW + 4 * 60_000), NOW).source).toBe('photo')
    expect(photoTime(new Date(NOW + 6 * 60_000), NOW).source).toBe('check')
  })
})

describe('fitWithin', () => {
  it('shrinks the long edge to the limit', () => {
    expect(fitWithin(4000, 3000)).toEqual({ w: 2400, h: 1800 })
    expect(fitWithin(1080, 6000)).toEqual({ w: 432, h: 2400 })
  })
  it('keeps a small image', () => expect(fitWithin(800, 600)).toEqual({ w: 800, h: 600 }))
})

const check = (label: MeterCheck['label'], d: number): MeterCheck => ({
  expected_kwh: 100,
  actual_kwh: 100 + d,
  discrepancy_kwh: d,
  import_kwh: 5,
  label,
  gap: false,
})

describe('saveWarning', () => {
  it('asks about a top-up', () =>
    expect(saveWarning('reading', check('unrecorded_topup', 12.34))).toBe("That's 12.3 kWh above the estimate. Was there a top-up?"))
  it('asks to check a discrepancy either way', () => {
    expect(saveWarning('reading', check('discrepancy', -4.26))).toBe("That's 4.3 kWh below the estimate. Check the number.")
    expect(saveWarning('topup', check('discrepancy', 3))).toBe("That's 3.0 kWh above the estimate. Check the number.")
  })
  it('is quiet for a match or no check', () => {
    expect(saveWarning('reading', check('match', 0.4))).toBeNull()
    expect(saveWarning('reading', null)).toBeNull()
  })
})

const fc = (o: Partial<MeterForecast>): MeterForecast => ({
  floor_kwh: 20,
  floor_default: true,
  typical_days: 7.2,
  pess_days: 5.3,
  typical_at_ms: 1,
  pess_at_ms: 1,
  ...o,
})

describe('daysText', () => {
  it('gives a range, pessimistic rounded down and typical up', () => expect(daysText(fc({}))).toBe('5–8 days'))
  it('collapses an equal range', () => expect(daysText(fc({ pess_days: 5, typical_days: 5 }))).toBe('5 days'))
  it('says below floor when either end is 0 or less', () => {
    expect(daysText(fc({ pess_days: 0.6 }))).toBe('below floor')
    expect(daysText(fc({ pess_days: -2, typical_days: -1 }))).toBe('below floor')
    // already below with no use: null days but a time of now
    expect(daysText(fc({ pess_days: null, typical_days: null }))).toBe('below floor')
  })
  it('handles days that are far away (null) without NaN or Infinity', () => {
    const far = { pess_days: null, typical_days: null, pess_at_ms: null, typical_at_ms: null }
    expect(daysText(fc(far))).toBe('not expected to reach the floor')
    expect(daysText(fc({ ...far, pess_days: 5.3 }))).toBe('more than 5 days')
    expect(daysText(fc({ ...far, typical_days: 7.2 }))).toBe('more than 8 days')
  })
})

const view = (stage: MeterStage, estimate = true, enabled = true): MeterView =>
  ({
    settings: { enabled, floor_kwh: null, warn_days: 7, remind_days: 3 },
    estimate: estimate ? { ts_ms: 1, mid: 1, low: 1, high: 1, stale_since_ms: null } : null,
    stage,
  }) as MeterView

describe('tileTone', () => {
  it('follows the stage', () => {
    expect(tileTone(view('quiet'))).toBe('ok')
    expect(tileTone(view('warned'))).toBe('warn')
    expect(tileTone(view('reminding'))).toBe('bad')
    expect(tileTone(view('below_floor'))).toBe('bad')
  })
  it('is none without an estimate or when off', () => {
    expect(tileTone(view('quiet', false))).toBe('none')
    expect(tileTone(view('warned', true, false))).toBe('none')
  })
})

describe('maskedOrFull', () => {
  it('keeps a masked token and groups a full one', () => {
    expect(maskedOrFull('•••• 1234')).toBe('•••• 1234')
    expect(maskedOrFull('11112222333344445555')).toBe('1111 2222 3333 4444 5555')
    expect(maskedOrFull(null)).toBe('')
  })
})

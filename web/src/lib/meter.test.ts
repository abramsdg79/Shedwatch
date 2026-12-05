import { describe, expect, it } from 'vitest'
import { daysText, entryKwhError, readingPrompt, factorNotice, fitWithin, maskedOrFull, numberField, numText, enteredKwh, timeAfterPhoto, photoTime, saveWarning, serviceText, tariffText, tileTone, validMeterSettings, defaultFloor } from './meter'
import type { MeterCheck, MeterForecast, MeterStage, MeterVoucherView, MeterView, VoucherCheck } from './types'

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
  it('says under a day when the worst case is less than a day away, not below the floor', () => {
    expect(daysText(fc({ pess_days: 0.6 }))).toBe('under a day – 8 days')
    expect(daysText(fc({ pess_days: 0.6, typical_days: 0.9 }))).toBe('under a day')
    expect(daysText(fc({ pess_days: 0.6, typical_days: 1 }))).toBe('under a day')
    expect(daysText(fc({ pess_days: 0.6, typical_days: null, typical_at_ms: null }))).toBe('under a day')
  })
  it('says below floor when the worst case is 0 or less', () => {
    expect(daysText(fc({ pess_days: 0 }))).toBe('below floor')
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

const DAY = 24 * H

describe('readingPrompt', () => {
  const v = (o: Partial<MeterView>): MeterView =>
    ({ entries: [{}], estimate: { ts_ms: 1, mid: 1, low: 1, high: 1, stale_since_ms: null }, last_anchor_ms: NOW - DAY, ...o }) as MeterView
  it('is null with no entries, or a recent reading and an estimate', () => {
    expect(readingPrompt(v({ entries: [], last_anchor_ms: null, estimate: null }), NOW)).toBeNull()
    expect(readingPrompt(v({}), NOW)).toBeNull()
    expect(readingPrompt(v({ last_anchor_ms: NOW - 30 * DAY }), NOW)).toBeNull()
  })
  it('asks for a reading when the last one is over 30 days old', () => {
    expect(readingPrompt(v({ last_anchor_ms: NOW - 31 * DAY - H }), NOW)).toBe('No meter reading for 31 days — log one.')
    expect(readingPrompt(v({ last_anchor_ms: NOW - 130 * DAY, estimate: null }), NOW)).toBe('No meter reading for 130 days — log one.')
  })
  it('asks for a reading when there is none, or no estimate', () => {
    expect(readingPrompt(v({ last_anchor_ms: null, estimate: null }), NOW)).toBe('No meter reading yet — log one.')
    expect(readingPrompt(v({ last_anchor_ms: NOW - DAY - H, estimate: null }), NOW)).toBe('No meter reading for 1 day — log one.')
  })
})

describe('entryKwhError', () => {
  it('refuses more than 5000 kWh, as the server does', () => {
    expect(entryKwhError(5000, null)).toBeNull()
    expect(entryKwhError(null, 5000)).toBeNull()
    expect(entryKwhError(5000.5, null)).toBe("That's more than 5000 kWh — check the number.")
    expect(entryKwhError(10, 6000)).toBe("That's more than 5000 kWh — check the number.")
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

const voucher = (kwh: number | null, c: Partial<VoucherCheck>): MeterVoucherView =>
  ({
    purchased_ms: NOW,
    kwh,
    check: {
      usual_service: null,
      double_service: false,
      days_since_service: null,
      predicted_vat_added: null,
      predicted_vat_included: null,
      mismatch: false,
      better_fit: null,
      ...c,
    },
  }) as MeterVoucherView

describe('tariffText', () => {
  it('says how far the vendor is off the VAT-added prediction, and which reading fits', () => {
    expect(tariffText(voucher(362, { predicted_vat_added: 370.4, mismatch: true, better_fit: 'vat_included' }))).toBe(
      'vendor gave 8 kWh less than your tariff predicts · fits VAT included',
    )
    expect(tariffText(voucher(380, { predicted_vat_added: 360, mismatch: true, better_fit: 'vat_added' }))).toBe(
      'vendor gave 20 kWh more than your tariff predicts · fits VAT added',
    )
  })
  it('shows only the fit without a mismatch, and nothing without a check', () => {
    expect(tariffText(voucher(370, { predicted_vat_added: 370, better_fit: 'vat_added' }))).toBe('fits VAT added')
    expect(tariffText(voucher(null, {}))).toBeNull()
  })
})

describe('serviceText', () => {
  it('dates the previous service charge from the days since', () => {
    expect(serviceText(voucher(1, { days_since_service: 32.4 }))).toBe(
      `last service charge on ${new Date(2026, 10, 3, 8, 24).toLocaleDateString(undefined, { day: 'numeric', month: 'short' })}; days since: 32`,
    )
    expect(serviceText(voucher(1, {}))).toBeNull()
  })
})

describe('factorNotice', () => {
  const f = { ratios: [], bypass: false, under: false }
  it('explains a bypass with the percentage', () => {
    expect(factorNotice({ ...f, value: 1.083, bypass: true })).toBe(
      'The meter falls about 8% faster than the inverter measures. Something may be bypassing the inverter, or the meter over-reads.',
    )
  })
  it('notes an under-count, and is quiet otherwise', () => {
    expect(factorNotice({ ...f, value: 0.9, under: true })).toBe('The meter counts less than the inverter.')
    expect(factorNotice({ ...f, value: 1.01 })).toBeNull()
  })
})

describe('enteredKwh', () => {
  it('shows a number as entered, to at most 2 decimals', () => {
    expect(enteredKwh(79.04)).toBe('79.04 kWh')
    expect(enteredKwh(79.5)).toBe('79.5 kWh')
    expect(enteredKwh(80)).toBe('80 kWh')
    expect(enteredKwh(12.345)).toBe('12.35 kWh')
  })
})

describe('numText', () => {
  it('starts a field empty, or with the stored number', () => {
    expect(numText(null)).toBe('')
    expect(numText(undefined)).toBe('')
    expect(numText(79.04)).toBe('79.04')
    expect(numText(0)).toBe('0')
  })
})

describe('numberField', () => {
  it('takes a bound number or a string, empty as null and bad values as undefined', () => {
    expect(numberField(170)).toBe(170)
    expect(numberField('12.5')).toBe(12.5)
    expect(numberField(null)).toBeNull()
    expect(numberField(undefined)).toBeNull()
    expect(numberField('  ')).toBeNull()
    expect(numberField(-1)).toBeUndefined()
    expect(numberField('abc')).toBeUndefined()
    expect(numberField(NaN)).toBeUndefined()
  })
  it('takes a comma or a point as the decimal mark', () => {
    expect(numberField('79,04')).toBe(79.04)
    expect(numberField('79.04')).toBe(79.04)
    expect(numberField(' 79,04 ')).toBe(79.04)
    expect(numberField('1 500,50')).toBe(1500.5)
    expect(numberField(',5')).toBe(0.5)
    expect(numberField('80')).toBe(80)
  })
  it('refuses a number it cannot read one way only', () => {
    expect(numberField('1,234.5')).toBeUndefined()
    expect(numberField('1.234,5')).toBeUndefined()
    expect(numberField('1,2,3')).toBeUndefined()
    expect(numberField('79,04kWh')).toBeUndefined()
    expect(numberField('-5')).toBeUndefined()
    expect(numberField('1e3')).toBeUndefined()
  })
})

describe('timeAfterPhoto', () => {
  const typed = NOW - 3 * 24 * H
  const exif = { tsMs: NOW - H, source: 'photo' as const }
  const check = { tsMs: NOW, source: 'check' as const }
  it("applies a photo's recent EXIF time, also when editing or after typing", () => {
    expect(timeAfterPhoto(NOW - 2 * H, false, false, exif)).toEqual({ tsMs: NOW - H, source: 'photo' })
    expect(timeAfterPhoto(typed, true, true, exif)).toEqual({ tsMs: NOW - H, source: 'photo' })
  })
  it('keeps the stored time when editing, for a photo without one', () => {
    expect(timeAfterPhoto(typed, false, true, check)).toEqual({ tsMs: typed, source: 'check' })
  })
  it('keeps a time the user typed, for a photo without one', () => {
    expect(timeAfterPhoto(typed, true, false, check)).toEqual({ tsMs: typed, source: 'check' })
  })
  it('keeps now on a fresh form and flags it', () => {
    expect(timeAfterPhoto(NOW - 60_000, false, false, check)).toEqual({ tsMs: NOW, source: 'check' })
  })
})

describe('validMeterSettings', () => {
  const ok = { enabled: true, floor: '' as number | string | null, warn_days: 7, remind_days: 3 }
  it('turns an empty floor into null', () => {
    expect(validMeterSettings(ok)).toEqual({ ok: true, settings: { enabled: true, floor_kwh: null, warn_days: 7, remind_days: 3 } })
    expect(validMeterSettings({ ...ok, floor: null })).toMatchObject({ ok: true, settings: { floor_kwh: null } })
  })
  it('keeps a floor from 0 to 2000', () => {
    expect(validMeterSettings({ ...ok, floor: 25 })).toMatchObject({ ok: true, settings: { floor_kwh: 25 } })
    expect(validMeterSettings({ ...ok, floor: 0 })).toMatchObject({ ok: true, settings: { floor_kwh: 0 } })
    expect(validMeterSettings({ ...ok, floor: 2000 })).toMatchObject({ ok: true })
    expect(validMeterSettings({ ...ok, floor: 2001 })).toEqual({ ok: false, error: 'Floor must be from 0 to 2000 kWh' })
    expect(validMeterSettings({ ...ok, floor: -1 })).toMatchObject({ ok: false })
  })
  it('wants the reminder before the warning', () => {
    const msg = 'Reminder days must be fewer than warning days'
    expect(validMeterSettings({ ...ok, remind_days: 8 })).toEqual({ ok: false, error: msg })
    expect(validMeterSettings({ ...ok, remind_days: 7 })).toEqual({ ok: false, error: msg })
  })
  it('wants days above 0 and warning days at most 30', () => {
    expect(validMeterSettings({ ...ok, remind_days: 0 })).toMatchObject({ ok: false })
    expect(validMeterSettings({ ...ok, warn_days: 31 })).toEqual({ ok: false, error: 'Warning days must be more than 0 and at most 30' })
    expect(validMeterSettings({ ...ok, warn_days: 30 })).toMatchObject({ ok: true })
    expect(validMeterSettings({ ...ok, warn_days: Number.NaN })).toMatchObject({ ok: false })
  })
})

describe('defaultFloor', () => {
  const v = (forecast: unknown, rates: unknown) => ({ forecast, rates }) as unknown as MeterView
  it('prefers the forecast floor when it is the default', () => {
    expect(defaultFloor(v({ floor_default: true, floor_kwh: 15 }, { worst_kwh_day: 9 }))).toBe(15)
  })
  it('falls back to 3 days of the worst use, rounded up to 5', () => {
    expect(defaultFloor(v({ floor_default: false, floor_kwh: 40 }, { worst_kwh_day: 4.1 }))).toBe(15)
    expect(defaultFloor(v(null, { worst_kwh_day: 5 }))).toBe(15)
  })
  it('is null with nothing to go on', () => expect(defaultFloor(v(null, null))).toBeNull())
})

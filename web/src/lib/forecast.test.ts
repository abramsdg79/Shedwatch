import { describe, expect, it, vi, afterEach } from 'vitest'
import { fetchForecast, forecastLines, forToday, localDate, type Forecast } from './forecast'

const base: Forecast = {
  for_date: '2026-11-26',
  code: 2,
  condition: 'Partly cloudy',
  emoji: '⛅',
  temp_min: 14.2,
  temp_max: 26.6,
  rain_pct: 20,
  solar_kwh: 18.4,
  calibrated: true,
}

describe('forecastLines', () => {
  it('formats the weather line', () => {
    expect(forecastLines(base).weather).toBe('⛅ Partly cloudy · 14–27 °C · rain 20%')
  })
  it('omits rain when null', () => {
    expect(forecastLines({ ...base, rain_pct: null }).weather).toBe('⛅ Partly cloudy · 14–27 °C')
  })
  it('never prints -0', () => {
    const w = forecastLines({ ...base, temp_min: -0.3, temp_max: 0.2 }).weather
    expect(w).toContain('0–0 °C')
    expect(w).not.toContain('-0')
  })
  it('labels solar est. vs rough est.', () => {
    expect(forecastLines(base).solar).toBe('Solar today ≈ 18 kWh (est.)')
    expect(forecastLines({ ...base, calibrated: false }).solar).toBe('Solar today ≈ 18 kWh (rough est.)')
  })
  it('solar is null when unknown', () => {
    expect(forecastLines({ ...base, solar_kwh: null }).solar).toBeNull()
  })
  it('formats kWh', () => {
    expect(forecastLines({ ...base, solar_kwh: 6.25 }).solar).toBe('Solar today ≈ 6.3 kWh (est.)')
    expect(forecastLines({ ...base, solar_kwh: 9.96 }).solar).toBe('Solar today ≈ 10 kWh (est.)')
    expect(forecastLines({ ...base, solar_kwh: 10.5 }).solar).toBe('Solar today ≈ 11 kWh (est.)')
  })
})

describe('fetchForecast', () => {
  afterEach(() => vi.unstubAllGlobals())
  it('returns the parsed body', async () => {
    vi.stubGlobal('fetch', vi.fn(async () => new Response(JSON.stringify(base))))
    expect(await fetchForecast()).toEqual(base)
  })
  it('returns null for JSON null', async () => {
    vi.stubGlobal('fetch', vi.fn(async () => new Response('null')))
    expect(await fetchForecast()).toBeNull()
  })
  it('throws on HTTP error so callers keep the last value', async () => {
    vi.stubGlobal('fetch', vi.fn(async () => new Response('x', { status: 500 })))
    await expect(fetchForecast()).rejects.toThrow()
  })
})

describe('forToday', () => {
  const at = (y: number, m: number, d: number, h: number) => new Date(y, m - 1, d, h).getTime()
  it('formats the local date', () => {
    expect(localDate(at(2026, 11, 26, 0))).toBe('2026-11-26')
    expect(localDate(at(2026, 1, 5, 23))).toBe('2026-01-05')
  })
  it('keeps a forecast for the local today', () => {
    expect(forToday(base, at(2026, 11, 26, 7))).toBe(base)
    expect(forToday(base, at(2026, 11, 26, 23))).toBe(base)
  })
  it('hides one for another day', () => {
    expect(forToday(base, at(2026, 11, 27, 0))).toBeNull()
    expect(forToday(base, at(2026, 11, 25, 23))).toBeNull()
  })
  it('passes null through', () => {
    expect(forToday(null, at(2026, 11, 26, 7))).toBeNull()
  })
})

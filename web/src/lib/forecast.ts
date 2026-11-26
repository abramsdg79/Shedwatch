export type Forecast = {
  for_date: string
  code: number
  condition: string
  emoji: string
  temp_min: number
  temp_max: number
  rain_pct: number | null
  solar_kwh: number | null
  calibrated: boolean
}

/** Round half away from zero; never returns -0. */
function round(x: number, dp = 0): number {
  const k = 10 ** dp
  return (Math.sign(x) * Math.round(Math.abs(x) * k)) / k + 0
}

function solarKwh(x: number): string {
  const whole = round(x, 1) >= 10
  return String(whole ? round(x) : round(x, 1).toFixed(1))
}

export function forecastLines(f: Forecast): { weather: string; solar: string | null } {
  const rain = f.rain_pct === null ? '' : ` · rain ${f.rain_pct}%`
  const weather = `${f.emoji} ${f.condition} · ${round(f.temp_min)}–${round(f.temp_max)} °C${rain}`
  const solar =
    f.solar_kwh === null
      ? null
      : `Solar today ≈ ${solarKwh(f.solar_kwh)} kWh (${f.calibrated ? 'est.' : 'rough est.'})`
  return { weather, solar }
}

/** Poll quickly until a forecast is shown (the server's first refresh after
 * a restart), then slowly: it is held server-side. */
export const FORECAST_POLL_WAITING_MS = 60_000
export const FORECAST_POLL_SHOWN_MS = 15 * 60_000

/** The browser's local date of `ms` as YYYY-MM-DD. */
export function localDate(ms: number): string {
  const d = new Date(ms)
  const p = (n: number) => String(n).padStart(2, '0')
  return `${d.getFullYear()}-${p(d.getMonth() + 1)}-${p(d.getDate())}`
}

/** The forecast only if it is for the browser's local day of `nowMs`. */
export function forToday(f: Forecast | null, nowMs: number): Forecast | null {
  return f && f.for_date === localDate(nowMs) ? f : null
}

/** Today's forecast, or null when none is held. Throws on failure. */
export async function fetchForecast(): Promise<Forecast | null> {
  const res = await fetch('/api/forecast')
  if (!res.ok) throw new Error(`/api/forecast: HTTP ${res.status}`)
  return (await res.json()) as Forecast | null
}

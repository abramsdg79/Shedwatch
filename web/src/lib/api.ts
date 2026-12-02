import { unauthorized } from './session.svelte'
import type { EnergyAnalysis, Event, Health, Info, Sample, SettingsSnapshot, Tick } from './types'

async function getJson<T>(url: string): Promise<T> {
  const res = await fetch(url)
  if (res.status === 401) unauthorized()
  if (!res.ok) throw new Error(`${url}: HTTP ${res.status}`)
  return (await res.json()) as T
}

export const api = {
  latest: () => getJson<Tick | null>('/api/latest'),
  /** from/to in unix seconds */
  history: (from: number, to: number, maxPoints?: number) =>
    getJson<Sample[]>(
      `/api/history?from=${from}&to=${to}` + (maxPoints ? `&max_points=${maxPoints}` : ''),
    ),
  /** fromMs/toMs in unix milliseconds */
  events: (fromMs: number, toMs: number) =>
    getJson<Event[]>(`/api/events?from=${fromMs}&to=${toMs}`),
  /** edges: unix seconds of local midnights; day i is [edges[i], edges[i+1]) */
  settings: () => getJson<SettingsSnapshot | null>('/api/settings'),
  /** Settings changes in fromMs..=toMs (unix ms), oldest first, led by the row before fromMs (the baseline). */
  settingsHistory: (fromMs: number, toMs: number) =>
    getJson<SettingsSnapshot[]>(`/api/settings/history?from=${fromMs}&to=${toMs}`),
  /** from/to in unix seconds */
  health: (from: number, to: number) => getJson<Health>(`/api/health?from=${from}&to=${to}`),
  info: () => getJson<Info>('/api/info'),
  energy: (edges: number[]) => getJson<EnergyAnalysis>(`/api/energy?edges=${edges.join(',')}`),
}

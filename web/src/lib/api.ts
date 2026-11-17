import type { EnergyAnalysis, Event, Sample, SettingsSnapshot, Tick } from './types'

async function getJson<T>(url: string): Promise<T> {
  const res = await fetch(url)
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
  energy: (edges: number[]) => getJson<EnergyAnalysis>(`/api/energy?edges=${edges.join(',')}`),
}

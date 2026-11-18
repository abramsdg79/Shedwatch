import { METRICS, type View } from './analysis'

export type Tab = 'live' | 'energy' | 'battery' | 'inverter' | 'settings'
export const TABS: { key: Tab; label: string }[] = [
  { key: 'live', label: 'Live' },
  { key: 'energy', label: 'Energy' },
  { key: 'battery', label: 'Battery' },
  { key: 'inverter', label: 'Inverter' },
  { key: 'settings', label: 'Settings' },
]

export interface Route {
  tab: Tab
  /** the Energy chart's metric; 'balance' unless the hash names one */
  metric: View
}

/** `#energy/import` → { tab: 'energy', metric: 'import' }; unknown parts fall back to Live / balance. */
export function parseHash(hash: string): Route {
  const [t, m] = hash.replace(/^#/, '').split('/')
  const tab = TABS.find((x) => x.key === t)?.key ?? 'live'
  const metric = METRICS.find((x) => x.key === m)?.key ?? 'balance'
  return { tab, metric }
}

/** The hash for a route; the metric is left out when it is the default. */
export function formatHash(r: Route): string {
  return r.metric === 'balance' ? `#${r.tab}` : `#${r.tab}/${r.metric}`
}

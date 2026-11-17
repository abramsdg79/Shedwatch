import { formatHash, parseHash, type Route } from './route'

/** The current tab and Energy metric, kept in sync with `location.hash`. */
export const route = $state<Route>(parseHash(location.hash))

window.addEventListener('hashchange', () => {
  const r = parseHash(location.hash)
  route.tab = r.tab
  route.metric = r.metric
})

/**
 * Navigate (adds a history entry, so Back works). A new tab without a
 * metric resets the metric to the default.
 */
export function go(r: Partial<Route>) {
  const next: Route = {
    tab: r.tab ?? route.tab,
    metric: r.metric ?? (r.tab !== undefined && r.tab !== route.tab ? 'balance' : route.metric),
  }
  const hash = formatHash(next)
  if (hash !== location.hash) location.hash = hash
  // set now too, so the UI does not wait for hashchange
  route.tab = next.tab
  route.metric = next.metric
}

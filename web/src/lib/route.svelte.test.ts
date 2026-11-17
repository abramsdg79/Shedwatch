import { beforeEach, describe, expect, it, vi } from 'vitest'

// a minimal browser: location.hash, history and hashchange
const loc = { hash: '#energy' }
const history = {
  pushState: vi.fn((_s: unknown, _t: string, url: string) => (loc.hash = url)),
  replaceState: vi.fn((_s: unknown, _t: string, url: string) => (loc.hash = url)),
}
vi.stubGlobal('location', loc)
vi.stubGlobal('history', history)
vi.stubGlobal('window', { addEventListener: vi.fn() })

const { go, route } = await import('./route.svelte')

describe('go', () => {
  beforeEach(() => {
    loc.hash = '#energy'
    route.tab = 'energy'
    route.metric = 'balance'
    history.pushState.mockClear()
    history.replaceState.mockClear()
  })

  it('pushes a history entry for a tab change (sets location.hash)', () => {
    go({ tab: 'battery' })
    expect(loc.hash).toBe('#battery')
    expect(history.replaceState).not.toHaveBeenCalled()
    expect(route).toEqual({ tab: 'battery', metric: 'balance' })
  })

  it('replaces the entry when only the metric changes', () => {
    go({ metric: 'import' })
    expect(history.replaceState).toHaveBeenCalledWith(null, '', '#energy/import')
    expect(history.pushState).not.toHaveBeenCalled()
    expect(route).toEqual({ tab: 'energy', metric: 'import' })
  })

  it('does nothing to history when nothing changes', () => {
    go({ tab: 'energy' })
    expect(loc.hash).toBe('#energy')
    expect(history.pushState).not.toHaveBeenCalled()
    expect(history.replaceState).not.toHaveBeenCalled()
  })
})

import { describe, expect, it } from 'vitest'
import { formatHash, parseHash } from './route'

describe('parseHash', () => {
  it('defaults to the Live tab and the balance view', () => {
    expect(parseHash('')).toEqual({ tab: 'live', metric: 'balance' })
    expect(parseHash('#')).toEqual({ tab: 'live', metric: 'balance' })
  })
  it('reads the tab', () => {
    expect(parseHash('#energy')).toEqual({ tab: 'energy', metric: 'balance' })
    expect(parseHash('#battery')).toEqual({ tab: 'battery', metric: 'balance' })
    expect(parseHash('#inverter')).toEqual({ tab: 'inverter', metric: 'balance' })
    expect(parseHash('#settings')).toEqual({ tab: 'settings', metric: 'balance' })
  })
  it('reads a metric', () => {
    expect(parseHash('#energy/import')).toEqual({ tab: 'energy', metric: 'import' })
    expect(parseHash('#energy/balance')).toEqual({ tab: 'energy', metric: 'balance' })
  })
  it('falls back on unknown parts', () => {
    expect(parseHash('#energy/bogus')).toEqual({ tab: 'energy', metric: 'balance' })
    expect(parseHash('#foo')).toEqual({ tab: 'live', metric: 'balance' })
    expect(parseHash('#constructor')).toEqual({ tab: 'live', metric: 'balance' })
  })
})

describe('formatHash', () => {
  it('writes the tab and a non-default metric', () => {
    expect(formatHash({ tab: 'energy', metric: 'pv' })).toBe('#energy/pv')
    expect(formatHash({ tab: 'battery', metric: 'balance' })).toBe('#battery')
  })
  it('round-trips', () => {
    for (const h of ['#live', '#energy', '#energy/discharge', '#inverter']) expect(formatHash(parseHash(h))).toBe(h)
  })
})

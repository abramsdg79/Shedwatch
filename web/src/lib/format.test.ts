import { describe, expect, it } from 'vitest'
import { ago, kwh, power } from './format'

describe('format', () => {
  it('power', () => {
    expect(power(870)).toBe('870 W')
    expect(power(3840)).toBe('3.84 kW')
    expect(power(-1920)).toBe('1.92 kW')
  })
  it('kwh', () => expect(kwh(18.4)).toBe('18.4 kWh'))
  it('ago', () => {
    expect(ago(4000)).toBe('4s ago')
    expect(ago(125000)).toBe('2m ago')
  })
})

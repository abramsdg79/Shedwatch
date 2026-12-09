import { describe, expect, it } from 'vitest'
import { ago, axisPower, batteryPower, kwh, power } from './format'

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
  it('axisPower uses kW from 1000 W', () => {
    expect(axisPower([0, 500, 1000])).toEqual(['0', '500 W', '1 kW'])
    expect(axisPower([-2000, 0, 2500])).toEqual(['−2 kW', '0', '2.5 kW'])
    expect(axisPower([0, 200, 400])).toEqual(['0', '200 W', '400 W'])
  })
})

describe('batteryPower', () => {
  it('discharging', () => expect(batteryPower(1200)).toBe('1.20 kW discharging'))
  it('charging', () => expect(batteryPower(-800)).toBe('800 W charging'))
  it('idle under 20 W either way', () => {
    expect(batteryPower(5)).toBe('idle')
    expect(batteryPower(-19)).toBe('idle')
  })
})

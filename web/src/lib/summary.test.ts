import { describe, expect, it } from 'vitest'
import { flowSummary } from './summary'
import type { Reading } from './types'

const r = (o: Partial<Reading>): Reading =>
  ({ pv1_power_w: 200, pv2_power_w: 207, battery_power_w: 893, grid_power_w: 200, load_power_w: 1500, grid_connected: true, ...o }) as Reading

describe('flowSummary', () => {
  it('describes every flow', () =>
    expect(flowSummary(r({}))).toBe('Solar 407 W in, battery discharging 893 W, grid importing 200 W, home using 1.50 kW'))
  it('charging, exporting', () =>
    expect(flowSummary(r({ battery_power_w: -1200, grid_power_w: -300 }))).toBe(
      'Solar 407 W in, battery charging 1.20 kW, grid exporting 300 W, home using 1.50 kW',
    ))
  it('idle and grid down', () =>
    expect(flowSummary(r({ pv1_power_w: 0, pv2_power_w: 0, battery_power_w: 5, grid_connected: false, grid_power_w: 0 }))).toBe(
      'Solar 0 W, battery idle, grid down, home using 1.50 kW',
    ))
  it('no reading', () => expect(flowSummary(null)).toBe('No live reading'))
})

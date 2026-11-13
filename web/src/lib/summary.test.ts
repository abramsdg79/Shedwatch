import { describe, expect, it } from 'vitest'
import { flowSummary } from './summary'
import type { Reading } from './types'

const r = (o: Partial<Reading>): Reading =>
  ({
    pv1_power_w: 200, pv2_power_w: 207, battery_power_w: 893, battery_soc: 58, battery_voltage: 50.71,
    grid_power_w: 200, grid_connected: true, grid_voltage: 230.4, grid_frequency: 50, load_power_w: 1500, ...o,
  }) as Reading

describe('flowSummary', () => {
  it('describes every flow with its detail', () =>
    expect(flowSummary(r({}))).toBe(
      'Solar 407 W in (PV1 200 W, PV2 207 W); battery discharging 893 W at 58%, 50.7 V; grid importing 200 W at 230 V, 50.00 Hz; home using 1.50 kW',
    ))
  it('charging, exporting', () =>
    expect(flowSummary(r({ battery_power_w: -1200, grid_power_w: -300 }))).toBe(
      'Solar 407 W in (PV1 200 W, PV2 207 W); battery charging 1.20 kW at 58%, 50.7 V; grid exporting 300 W at 230 V, 50.00 Hz; home using 1.50 kW',
    ))
  it('idle and grid down', () =>
    expect(flowSummary(r({ pv1_power_w: 0, pv2_power_w: 0, battery_power_w: 5, grid_connected: false, grid_power_w: 0 }))).toBe(
      'Solar 0 W (PV1 0 W, PV2 0 W); battery idle at 58%, 50.7 V; grid down; home using 1.50 kW',
    ))
  it('no reading', () => expect(flowSummary(null)).toBe('No live reading'))
})

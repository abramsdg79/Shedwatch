import { plan, type Plan } from './analysis'
import type { EnergyAnalysis } from './types'

/**
 * The one set of battery assumptions shared by the Live and Battery tabs
 * (runtime, outage "would it have lasted", night planner), so they never
 * show two different capacities or floors.
 */
export interface BatteryInputs {
  /** the planner's what-if capacity, if the user typed one */
  inputCapacity: number | null
  /** `[system] battery_kwh` */
  configKwh: number | null
  /** estimated from discharge data (`capacity_estimate.kwh`) */
  estimateKwh: number | null
  /** the planner's what-if shutdown level, if the user typed one */
  inputShutdown: number | null
  /** the inverter's shutdown SoC (register 217), when read */
  registerShutdown: number | null
  /** `[system] shutdown_soc` */
  configShutdown: number
}

export interface ResolvedBattery {
  capacityKwh: number | null
  capacitySource: 'input' | 'config' | 'estimate' | null
  /** shutdown SoC, % */
  floor: number
  floorSource: 'input' | 'inverter' | 'config'
}

/**
 * Capacity: the input, else config, else the estimate (a zero config or
 * estimate counts as unknown). Floor: the input, else register 217, else
 * config (0% is a real level).
 */
export function resolveBattery(i: BatteryInputs): ResolvedBattery {
  const [capacityKwh, capacitySource]: [number | null, ResolvedBattery['capacitySource']] =
    i.inputCapacity !== null
      ? [i.inputCapacity, 'input']
      : i.configKwh
        ? [i.configKwh, 'config']
        : i.estimateKwh
          ? [i.estimateKwh, 'estimate']
          : [null, null]
  const [floor, floorSource]: [number, ResolvedBattery['floorSource']] =
    i.inputShutdown !== null
      ? [i.inputShutdown, 'input']
      : i.registerShutdown !== null
        ? [i.registerShutdown, 'inverter']
        : [i.configShutdown, 'config']
  return { capacityKwh, capacitySource, floor, floorSource }
}

/**
 * The night plan for an analysis under the shared assumptions, or null
 * while the capacity is unknown. The planner and the Energy tab's battery
 * verdict both use this, so they agree.
 */
export function planFor(
  a: EnergyAnalysis | null,
  r: ResolvedBattery,
  inputs: { reserve: number; start: number },
): Plan | null {
  if (!a || !r.capacityKwh) return null
  return plan(a.nights, {
    capacityKwh: r.capacityKwh,
    shutdownSoc: r.floor,
    reserveHours: inputs.reserve,
    startSoc: inputs.start,
    efficiency: a.system.efficiency,
  })
}

/** Whether runtime can be shown: 'loading' until the system settings have
 *  arrived (so "set the battery size" doesn't flash while loading). */
export function capacityState(systemKnown: boolean, capacityKwh: number | null): 'loading' | 'missing' | 'ok' {
  if (!systemKnown) return 'loading'
  return capacityKwh ? 'ok' : 'missing'
}

import { resolveBattery, type ResolvedBattery } from './battery'
import { settingsStore } from './settings.svelte'
import type { EnergyAnalysis, SystemSpec } from './types'

const KEY = 'sunsynk.planner'

/** The night planner's what-if inputs, kept in this browser. */
export interface PlannerInputs {
  /** usable kWh, overriding config / estimate */
  capacity: number | null
  /** shutdown %, overriding the inverter / config */
  shutdown: number | null
  /** hours of outage at the night load to keep in reserve */
  reserve: number
  /** SoC at the evening crossover */
  start: number
}
const DEFAULTS: PlannerInputs = { capacity: null, shutdown: null, reserve: 2, start: 100 }

function loadInputs(): PlannerInputs {
  try {
    const v = JSON.parse(localStorage.getItem(KEY) ?? 'null')
    if (v && typeof v === 'object') return { ...DEFAULTS, ...v }
  } catch {
    /* storage unavailable */
  }
  return { ...DEFAULTS }
}

/**
 * The shared battery assumptions: the planner's inputs, plus `resolved`
 * capacity and shutdown floor (see `resolveBattery`) from the inputs, the
 * latest analysis fed in, and the inverter's settings. Whoever loads an
 * `/api/energy` analysis calls `feed()`. The settings come from
 * `settingsStore`; views that need the register-217 floor start it.
 */
class BatteryStore {
  inputs = $state<PlannerInputs>(loadInputs())

  #system = $state.raw<SystemSpec | null>(null)
  #estimate = $state.raw<number | null>(null)

  /** the last analysis's system spec (config.toml), when one has been fed */
  get system(): SystemSpec | null {
    return this.#system
  }

  resolved: ResolvedBattery = $derived(
    resolveBattery({
      inputCapacity: this.inputs.capacity,
      configKwh: this.#system?.battery_kwh ?? null,
      estimateKwh: this.#estimate,
      inputShutdown: this.inputs.shutdown,
      registerShutdown: settingsStore.snapshot?.settings.battery_shutdown_soc ?? null,
      configShutdown: this.#system?.shutdown_soc ?? 20,
    }),
  )

  feed(a: EnergyAnalysis) {
    this.#system = a.system
    this.#estimate = a.capacity_estimate?.kwh ?? null
  }

  /** change some inputs and remember them */
  set(patch: Partial<PlannerInputs>) {
    Object.assign(this.inputs, patch)
    try {
      localStorage.setItem(KEY, JSON.stringify(this.inputs))
    } catch {
      /* storage unavailable */
    }
  }
}

export const batteryStore = new BatteryStore()

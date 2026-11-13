// Mirrors the Rust backend JSON shapes (snake_case).

export interface Reading {
  ts_ms: number
  inverter_state: number
  grid_connected: boolean
  grid_voltage: number
  grid_frequency: number
  grid_power_w: number
  inverter_voltage: number
  inverter_power_w: number
  load_power_w: number
  pv1_voltage: number
  pv1_current: number
  pv1_power_w: number
  pv2_voltage: number
  pv2_current: number
  pv2_power_w: number
  battery_soc: number
  battery_voltage: number
  battery_current_a: number
  battery_power_w: number
  battery_temp_c: number
  dc_temp_c: number
  radiator_temp_c: number
  fault_bits: number
  day_pv_kwh: number
  day_load_kwh: number
  day_grid_import_kwh: number
  day_grid_export_kwh: number
  day_battery_charge_kwh: number
  day_battery_discharge_kwh: number
}

export interface CommsStatus {
  ok: boolean
  last_ok_ms: number | null
  failing_since_ms: number | null
  last_error: string | null
}

export interface Tick {
  ts_ms: number
  reading: Reading | null
  comms: CommsStatus
}

export interface Sample {
  ts: number
  n: number
  pv1_w: number
  pv2_w: number
  pv_w: number
  load_w: number
  grid_w: number
  battery_w: number
  inverter_w: number
  soc: number
  battery_v: number
  battery_temp_c: number
  grid_v: number
  grid_hz: number
  grid_connected: boolean
  inverter_state: number
  dc_temp_c: number
  radiator_temp_c: number
  fault_bits: number
  day_pv_kwh: number
  day_load_kwh: number
  day_grid_import_kwh: number
  day_grid_export_kwh: number
  day_battery_charge_kwh: number
  day_battery_discharge_kwh: number
}

export type EventKind =
  | 'grid_lost'
  | 'grid_restored'
  | 'soc_below'
  | 'soc_above'
  | 'fault_set'
  | 'fault_cleared'
  | 'comms_lost'
  | 'comms_restored'

export interface Event {
  id: number | null
  ts_ms: number
  kind: EventKind
  message: string
  data: unknown
}

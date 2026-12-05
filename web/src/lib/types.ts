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
  /** Grid extremes while connected; null for samples before schema 2 or with no grid. */
  grid_v_min: number | null
  grid_v_max: number | null
  grid_hz_min: number | null
  grid_hz_max: number | null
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
  | 'runtime_low'
  | 'backup_short'
  | 'daily_summary'
  | 'meter_low'
  | 'meter_reminder'
  | 'meter_below_floor'
  | 'meter_ok'

export interface Event {
  id: number | null
  ts_ms: number
  kind: EventKind
  message: string
  data: unknown
}

// GET /api/energy (kWh unless noted)
export interface EnergyCounters {
  pv: number
  load: number
  import: number
  export: number
  charge: number
  discharge: number
}

export interface EnergyDay {
  start: number
  end: number
  coverage: number
  totals: EnergyCounters
  home_from_solar: number
  home_from_battery: number
  home_from_grid: number
  import_daylight: number
  import_dark: number
  peak_load_w: number
  peak_load_ts: number | null
  heavy_min: number
  peak_pv_w: number
  soc_min: number | null
  soc_max: number | null
  daylight_min: number
  full_daylight_min: number
  outage_min: number
  outage_soc_drop: number
  /** mean home load (W) per hour of the day, null where there is too little data */
  load_hourly: (number | null)[]
  /** mean grid import (W, exports count as zero) per hour of the day, null where there is too little data */
  import_hourly: (number | null)[]
  /** solar per string, integrated from the samples (kWh) */
  pv1_kwh: number
  pv2_kwh: number
  /** rough upper bound on solar lost while full with zero export (kWh); null under 50% coverage */
  throttled_kwh: number | null
}

export interface EnergyNight {
  start: number
  end: number
  coverage: number
  shortfall_kwh: number
  need_kwh: number
  avg_load_w: number
  soc_start: number | null
  /** grid import over the night (kWh) */
  import_kwh: number
  /** lowest SoC over the night */
  soc_min: number | null
  /** [unix s, cumulative battery kWh] */
  curve: [number, number][]
}

/** A grid outage in the range (runs < 2 min apart merged). */
export interface EnergyOutage {
  /** unix s: first disconnected sample less one 30 s slot */
  start: number
  /** unix s: last disconnected sample */
  end: number
  minutes: number
  soc_start: number | null
  soc_end: number | null
  /** battery discharge while the grid was down */
  kwh_from_battery: number
  avg_load_w: number
  /** false if it touches the range edge or a data gap (a lower bound) */
  complete: boolean
}

export interface SystemSpec {
  inverter_w: number
  battery_kwh: number | null
  pv_kwp: number | null
  shutdown_soc: number
  efficiency: number
}

/** One inverter as described in `[[system.inverter]]` (dates "YYYY-MM-DD"). */
export interface InverterPart {
  make: string | null
  model: string | null
  rated_kw: number | null
  count: number
  installed: string | null
  warranty_until: string | null
}

export interface BatteryPart {
  make: string | null
  model: string | null
  /** one unit, as labelled */
  kwh: number | null
  count: number
  installed: string | null
  warranty_until: string | null
}

export interface SolarPart {
  name: string | null
  panels: number | null
  panel_w: number | null
  facing: string | null
  installed: string | null
  warranty_until: string | null
}

/** The resolved `[system]`: totals worked out, plus what is installed. */
export interface SystemInfo extends SystemSpec {
  name: string
  inverter: InverterPart[]
  battery: BatteryPart[]
  solar: SolarPart[]
}

/** `[system]` as entered (Settings): totals null = worked out from the parts. */
export interface SystemSettings {
  name: string | null
  location: string | null
  latitude: number | null
  longitude: number | null
  location_label: string | null
  inverter_w: number | null
  battery_kwh: number | null
  pv_kwp: number | null
  shutdown_soc: number | null
  efficiency: number | null
  inverter: InverterPart[]
  battery: BatteryPart[]
  solar: SolarPart[]
}

export interface AlertsSettings {
  grid_debounce_s: number
  soc_thresholds: number[]
  soc_hysteresis: number
  soc_notify_recovery: boolean
  faults: boolean
  comms_lost_after_s: number
  outage_runtime: boolean
  outage_runtime_min: number
  evening_check: boolean
  evening_check_at: string
  daily_summary: boolean
  daily_summary_at: string
}

export type SettingsSource = 'file' | 'app' | 'env'
export type SettingsSection = 'system' | 'discord' | 'alerts' | 'tariff'

// GET /api/config (needs the Settings login); never includes the webhook
export interface ConfigResponse {
  system: SystemSettings
  alerts: AlertsSettings
  tariff: Tariff[]
  discord: { configured: boolean; source: SettingsSource }
  sources: Record<SettingsSection, SettingsSource>
  file_only: {
    serial_port: string
    baud: number
    slave_id: number
    poll_interval_ms: number
    store_every_s: number
    http_bind: string
    storage_path: string
  }
}

// GET /api/info
export interface Info {
  name: string
  version: string
  /** when this monitor process started (changes on restart) */
  started_ms: number
  system: SystemInfo
}

/** A prepaid block tariff from `[[tariff]]` in config.toml; amounts exclude VAT. */
export interface Tariff {
  /** local date (YYYY-MM-DD) it applies from */
  from: string
  /** added to every amount, e.g. 0.15 */
  vat: number
  /** R per month, prorated by days */
  fixed_monthly: number
  /** R per day */
  fixed_daily: number
  /** per calendar month: [kWh in this block, R/kWh]; the last block's size is ignored */
  blocks: [number, number][]
}

export interface EnergyAnalysis {
  days: EnergyDay[]
  nights: EnergyNight[]
  capacity_estimate: { kwh: number; from_drop_pct: number } | null
  outages: EnergyOutage[]
  system: SystemSpec
  /** sorted by `from`; empty when none is configured */
  tariffs: Tariff[]
}

// GET /api/settings: the inverter's battery and System Mode settings (read-only)
export interface TouSlot {
  /** "HH:MM" */
  start: string
  end: string
  power_w: number
  soc: number
  voltage: number
  grid_charge: boolean
  gen_charge: boolean
  raw_flags: number
}

export interface InverterSettings {
  battery_shutdown_soc: number
  battery_restart_soc: number
  battery_low_soc: number
  grid_charge_enabled: boolean
  grid_charge_current_a: number
  aux_port: number
  priority_load: boolean
  load_limit: number
  max_sell_w: number
  solar_export: boolean
  use_timer: boolean
  slots: TouSlot[]
  raw: number[]
}

// GET /api/settings/history returns SettingsSnapshot[] (oldest first)
export interface SettingsSnapshot {
  ts_ms: number
  settings: InverterSettings
  /** The inverter's own clock at ts_ms, "YYYY-MM-DDTHH:MM:SS" (its local time); null if unread, and always null in history rows. */
  clock: string | null
}

export interface MinMax {
  min: number
  max: number
}

// GET /api/health?from=&to= (unix s). A field is null when no sample has it.
export interface Health {
  battery_v: MinMax | null
  battery_temp_c: MinMax | null
  dc_temp_c: MinMax | null
  radiator_temp_c: MinMax | null
  /** grid-connected samples only */
  grid_v: MinMax | null
  grid_hz: MinMax | null
  /** [sample ts (unix s), grid_v_min] below 207 V, oldest first: the most recent 201 at most (201 = more than 200) */
  sags: [number, number][]
  /** [sample ts (unix s), grid_v_max] above 253 V, as sags */
  swells: [number, number][]
  /** OR of every sample's fault bits in the range */
  fault_bits: number
  /** grid-connected samples in the range */
  connected_samples: number
  /** of those, samples with grid extremes (recorded after migration 2); sags/swells are seen only in these */
  extremes_samples: number
  /** first sample (unix s) in the range with grid extremes */
  extremes_since: number | null
}

// GET /api/meter: mirrors the Rust serde output (src/meter/*). Times are ms.
export type MeterLabel = 'match' | 'discrepancy' | 'unrecorded_topup'
export type MeterStage = 'quiet' | 'warned' | 'reminding' | 'below_floor'
export type MeterEntryKind = 'topup' | 'reading'

export interface MeterSettings {
  enabled: boolean
  /** null means the default floor. */
  floor_kwh: number | null
  warn_days: number
  remind_days: number
}

export interface MeterCheck {
  expected_kwh: number
  actual_kwh: number
  /** actual - expected. */
  discrepancy_kwh: number
  import_kwh: number
  label: MeterLabel
  gap: boolean
}

export interface MeterEntry {
  id: number
  ts_ms: number
  kind: MeterEntryKind
  balance_kwh: number | null
  loaded_kwh: number | null
  amount_rand: number | null
  voucher_id: number | null
  photo: string | null
  note: string | null
  /** Only an Admin override. */
  label: 'discrepancy' | 'unrecorded_topup' | null
  created_ms: number
  role: 'admin' | 'user' | 'open'
}

/** An entry with the check of its reading against the one before. */
export interface MeterEntryView extends MeterEntry {
  check: MeterCheck | null
}

export interface MeterVoucher {
  id: number
  purchased_ms: number
  vendor: string | null
  amount_rand: number | null
  kwh: number | null
  service_rand: number | null
  other_rand: number | null
  /** Masked ("•••• 1234") unless the session is Admin. */
  token: string | null
  photo: string | null
  note: string | null
  created_ms: number
  role: 'admin' | 'user' | 'open'
}

export interface VoucherCheck {
  usual_service: number | null
  double_service: boolean
  days_since_service: number | null
  predicted_vat_added: number | null
  predicted_vat_included: number | null
  mismatch: boolean
  better_fit: string | null
}

export interface MeterVoucherView extends MeterVoucher {
  /** The entry that loaded it, if any. */
  loaded_entry: number | null
  check: VoucherCheck
}

export interface MeterEstimate {
  ts_ms: number
  mid: number
  low: number
  high: number
  stale_since_ms: number | null
}

export interface MeterRates {
  typical_kwh_day: number
  worst_kwh_day: number
  days: number
}

/** The days and times are null when the floor is not reached (or already is: then the times are now). */
export interface MeterForecast {
  floor_kwh: number
  floor_default: boolean
  typical_days: number | null
  pess_days: number | null
  typical_at_ms: number | null
  pess_at_ms: number | null
}

export interface MeterFactor {
  value: number | null
  ratios: number[]
  bypass: boolean
  under: boolean
}

export interface MeterInterval {
  from_ms: number
  to_ms: number
  inverter_kwh: number
  meter_kwh: number
  loaded_kwh: number
  gap: boolean
  label: MeterLabel
  to_entry: number
}

export interface MeterGap {
  from_s: number
  to_s: number
  filled_kwh: number
  worst_kwh: number
}

export interface MeterView {
  settings: MeterSettings
  estimate: MeterEstimate | null
  rates: MeterRates | null
  forecast: MeterForecast | null
  factor: MeterFactor
  entries: MeterEntryView[]
  intervals: MeterInterval[]
  /** [ts_ms, mid, low] */
  series: [number, number, number][]
  gaps: MeterGap[]
  vouchers: MeterVoucherView[]
  in_hand_kwh: number
  stage: MeterStage
  /** The latest entry with a balance (ms), over all entries; null without one. */
  last_anchor_ms: number | null
}

export interface NewMeterEntry {
  ts_ms: number
  kind: MeterEntryKind
  balance_kwh: number | null
  loaded_kwh: number | null
  amount_rand: number | null
  voucher_id: number | null
  photo: string | null
  note: string | null
}

export interface NewMeterVoucher {
  purchased_ms: number
  vendor: string | null
  amount_rand: number | null
  kwh: number | null
  service_rand: number | null
  other_rand: number | null
  /** null, never "": the server rejects an empty token. */
  token: string | null
  photo: string | null
  note: string | null
}

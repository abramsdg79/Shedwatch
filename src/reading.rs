use serde::Serialize;

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Reading {
    pub ts_ms: i64,
    pub inverter_state: u16,
    pub grid_connected: bool,
    pub grid_voltage: f32,
    pub grid_frequency: f32,
    pub grid_power_w: i32,
    pub inverter_voltage: f32,
    pub inverter_power_w: i32,
    pub load_power_w: i32,
    pub pv1_voltage: f32,
    pub pv1_current: f32,
    pub pv1_power_w: i32,
    pub pv2_voltage: f32,
    pub pv2_current: f32,
    pub pv2_power_w: i32,
    pub battery_soc: u8,
    pub battery_voltage: f32,
    pub battery_current_a: f32,
    pub battery_power_w: i32,
    pub battery_temp_c: f32,
    pub dc_temp_c: f32,
    pub radiator_temp_c: f32,
    pub fault_bits: u64,
    pub day_pv_kwh: f32,
    pub day_load_kwh: f32,
    pub day_grid_import_kwh: f32,
    pub day_grid_export_kwh: f32,
    pub day_battery_charge_kwh: f32,
    pub day_battery_discharge_kwh: f32,
}

impl Reading {
    /// Total PV power across both strings.
    pub fn pv_power_w(&self) -> i32 {
        self.pv1_power_w + self.pv2_power_w
    }

    /// Active fault codes, ascending by bit, formatted as `F01`..`F64`.
    pub fn fault_codes(&self) -> Vec<String> {
        (0..64)
            .filter(|b| self.fault_bits >> b & 1 == 1)
            .map(|b| format!("F{:02}", b + 1))
            .collect()
    }
}

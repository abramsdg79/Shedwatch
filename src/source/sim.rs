use std::time::Instant;

use crate::reading::Reading;

const CYCLE_S: f64 = 1200.0;

/// Deterministic simulated inverter on a 20-minute cycle.
pub struct SimSource {
    start: Instant,
}

impl SimSource {
    pub fn new() -> Self {
        Self { start: Instant::now() }
    }

    pub fn read(&self) -> Reading {
        let ts_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as i64)
            .unwrap_or(0);
        Self::reading_at(self.start.elapsed().as_secs_f64(), ts_ms)
    }

    /// Pure function of seconds since sim start.
    pub fn reading_at(t_s: f64, ts_ms: i64) -> Reading {
        let c = t_s % CYCLE_S;
        let grid_connected = !(300.0..480.0).contains(&c);
        let soc = if c <= 600.0 {
            60.0 - 20.0 * c / 600.0
        } else {
            40.0 + 20.0 * (c - 600.0) / 600.0
        };
        let pv = (3000.0 * (std::f64::consts::PI * c / CYCLE_S).sin()) as i32;
        let load = if (700.0..720.0).contains(&c) { 4000 } else { 1500 };
        let grid = if grid_connected { 200 } else { 0 };
        let battery = load - pv - grid;
        let battery_voltage = 46.0 + soc as f32 / 100.0 * 8.0;
        Reading {
            ts_ms,
            inverter_state: 2,
            grid_connected,
            grid_voltage: if grid_connected { 230.0 } else { 0.0 },
            grid_frequency: if grid_connected { 50.0 } else { 0.0 },
            grid_power_w: grid,
            inverter_voltage: 230.0,
            inverter_power_w: load,
            load_power_w: load,
            pv1_voltage: 250.0,
            pv1_current: (pv / 2) as f32 / 250.0,
            pv1_power_w: pv / 2,
            pv2_voltage: 250.0,
            pv2_current: (pv - pv / 2) as f32 / 250.0,
            pv2_power_w: pv - pv / 2,
            battery_soc: soc.round() as u8,
            battery_voltage,
            battery_current_a: battery as f32 / battery_voltage,
            battery_power_w: battery,
            battery_temp_c: 25.0,
            dc_temp_c: 35.0,
            radiator_temp_c: 40.0,
            fault_bits: 0,
            day_pv_kwh: 10.0,
            day_load_kwh: 12.0,
            day_grid_import_kwh: 4.0,
            day_grid_export_kwh: 0.5,
            day_battery_charge_kwh: 3.0,
            day_battery_discharge_kwh: 2.5,
        }
    }
}

impl Default for SimSource {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sim_grid_outage_window() {
        assert!(SimSource::reading_at(299.0, 0).grid_connected);
        assert!(!SimSource::reading_at(300.0, 0).grid_connected);
        assert!(SimSource::reading_at(480.0, 0).grid_connected);
    }

    #[test]
    fn sim_soc_crosses_50_down_and_up() {
        assert!(SimSource::reading_at(200.0, 0).battery_soc > 50);
        assert!(SimSource::reading_at(400.0, 0).battery_soc <= 50);
        assert!(SimSource::reading_at(1100.0, 0).battery_soc >= 55);
    }

    #[test]
    fn sim_readings_are_plausible() {
        for t in (0..1200).step_by(7) {
            let r = SimSource::reading_at(t as f64, 0);
            assert!(r.battery_soc >= 1 && r.battery_soc <= 100);
            assert!((30.0..=70.0).contains(&r.battery_voltage));
        }
    }
}

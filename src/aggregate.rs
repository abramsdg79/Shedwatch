use serde::Serialize;

use crate::reading::Reading;

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Sample {
    pub ts: i64,
    pub n: u32,
    pub pv1_w: f32,
    pub pv2_w: f32,
    pub pv_w: f32,
    pub load_w: f32,
    pub grid_w: f32,
    pub battery_w: f32,
    pub inverter_w: f32,
    pub soc: u8,
    pub battery_v: f32,
    pub battery_temp_c: f32,
    pub grid_v: f32,
    pub grid_hz: f32,
    pub grid_connected: bool,
    pub inverter_state: u16,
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

/// Running sums for the currently open window.
struct Window {
    end_s: i64,
    n: u32,
    pv1: f64,
    pv2: f64,
    load: f64,
    grid: f64,
    battery: f64,
    inverter: f64,
    latest: Reading,
}

impl Window {
    fn new(end_s: i64, r: &Reading) -> Self {
        let mut w = Window {
            end_s,
            n: 0,
            pv1: 0.0,
            pv2: 0.0,
            load: 0.0,
            grid: 0.0,
            battery: 0.0,
            inverter: 0.0,
            latest: r.clone(),
        };
        w.add(r);
        w
    }

    fn add(&mut self, r: &Reading) {
        self.n += 1;
        self.pv1 += f64::from(r.pv1_power_w);
        self.pv2 += f64::from(r.pv2_power_w);
        self.load += f64::from(r.load_power_w);
        self.grid += f64::from(r.grid_power_w);
        self.battery += f64::from(r.battery_power_w);
        self.inverter += f64::from(r.inverter_power_w);
        self.latest = r.clone();
    }

    fn finish(self) -> Sample {
        let n = f64::from(self.n);
        let avg = |s: f64| (s / n) as f32;
        let r = &self.latest;
        Sample {
            ts: self.end_s,
            n: self.n,
            pv1_w: avg(self.pv1),
            pv2_w: avg(self.pv2),
            pv_w: avg(self.pv1 + self.pv2),
            load_w: avg(self.load),
            grid_w: avg(self.grid),
            battery_w: avg(self.battery),
            inverter_w: avg(self.inverter),
            soc: r.battery_soc,
            battery_v: r.battery_voltage,
            battery_temp_c: r.battery_temp_c,
            grid_v: r.grid_voltage,
            grid_hz: r.grid_frequency,
            grid_connected: r.grid_connected,
            inverter_state: r.inverter_state,
            dc_temp_c: r.dc_temp_c,
            radiator_temp_c: r.radiator_temp_c,
            fault_bits: r.fault_bits,
            day_pv_kwh: r.day_pv_kwh,
            day_load_kwh: r.day_load_kwh,
            day_grid_import_kwh: r.day_grid_import_kwh,
            day_grid_export_kwh: r.day_grid_export_kwh,
            day_battery_charge_kwh: r.day_battery_charge_kwh,
            day_battery_discharge_kwh: r.day_battery_discharge_kwh,
        }
    }
}

/// Averages readings into wall-clock-aligned windows of `window_s` seconds.
pub struct Aggregator {
    window_s: i64,
    open: Option<Window>,
}

impl Aggregator {
    pub fn new(window_s: u32) -> Self {
        assert!(window_s > 0, "window_s must be positive");
        Aggregator {
            window_s: i64::from(window_s),
            open: None,
        }
    }

    /// Adds a reading. If it belongs to a different window than the open one
    /// (later or earlier), the open window is closed and returned.
    pub fn push(&mut self, r: &Reading) -> Option<Sample> {
        let ts_s = r.ts_ms.div_euclid(1000);
        let end_s = (ts_s.div_euclid(self.window_s) + 1) * self.window_s;
        match &mut self.open {
            Some(w) if w.end_s == end_s => {
                w.add(r);
                None
            }
            slot => {
                let closed = slot.take().map(Window::finish);
                *slot = Some(Window::new(end_s, r));
                closed
            }
        }
    }

    /// Closes and returns the open window, if any (used on shutdown so the
    /// last partial window is not lost).
    pub fn flush(&mut self) -> Option<Sample> {
        self.open.take().map(Window::finish)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::source::sim::SimSource;

    fn reading(ts_s: i64, load: i32, soc: u8) -> Reading {
        let mut r = SimSource::reading_at(ts_s as f64, ts_s * 1000);
        r.load_power_w = load;
        r.battery_soc = soc;
        r
    }

    #[test]
    fn averages_power_over_window() {
        let mut a = Aggregator::new(30);
        for t in 0..30 {
            let load = if t == 10 { 4000 } else { 1000 };
            assert!(a.push(&reading(t, load, 50)).is_none());
        }
        let s = a.push(&reading(30, 1000, 50)).expect("window closes");
        assert_eq!(s.ts, 30);
        assert_eq!(s.n, 30);
        assert_eq!(s.load_w, 1100.0);
    }

    #[test]
    fn latest_values_are_last_in_window() {
        let mut a = Aggregator::new(30);
        a.push(&reading(0, 1000, 60));
        a.push(&reading(29, 1000, 59));
        let s = a.push(&reading(30, 1000, 58)).unwrap();
        assert_eq!(s.soc, 59);
    }

    #[test]
    fn empty_windows_are_skipped() {
        let mut a = Aggregator::new(30);
        assert!(a.push(&reading(5, 1000, 50)).is_none());
        let s = a.push(&reading(95, 1000, 50)).unwrap();
        assert_eq!(s.ts, 30);
        assert_eq!(s.n, 1);
        assert!(a.push(&reading(96, 1000, 50)).is_none());
    }

    #[test]
    fn flush_returns_open_window_once() {
        let mut a = Aggregator::new(30);
        assert!(a.flush().is_none());
        a.push(&reading(3, 1000, 50));
        a.push(&reading(4, 2000, 50));
        let s = a.flush().expect("open window");
        assert_eq!((s.ts, s.n, s.load_w), (30, 2, 1500.0));
        assert!(a.flush().is_none());
        assert!(a.push(&reading(5, 1000, 50)).is_none());
    }

    #[test]
    fn clock_going_backwards_closes_window() {
        let mut a = Aggregator::new(30);
        assert!(a.push(&reading(40, 1000, 50)).is_none());
        let s = a.push(&reading(10, 1000, 50)).unwrap();
        assert_eq!(s.ts, 60);
        let s = a.push(&reading(31, 1000, 50)).unwrap();
        assert_eq!(s.ts, 30);
    }
}

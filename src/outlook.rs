//! Today's outlook: a solar factor calibrated from the system's own history
//! against forecast radiation, today's expected solar, a refill estimate, and
//! the morning summary's text and data. Pure: no I/O.

use std::collections::{HashMap, HashSet};

use chrono::{Local, NaiveDate, Offset, TimeZone};
use serde_json::json;

use crate::alerts::local_hhmm;
use crate::energy::Day;

/// Hours dimmer than this (Wh/m²) don't count towards calibration.
pub const MIN_RAD_WH: f64 = 50.0;
/// Calibration needs at least this many counting hours...
pub const MIN_HOURS: usize = 20;
/// ...spread over at least this many days.
pub const MIN_DAYS: usize = 3;
/// Performance ratio for the rule-of-thumb fallback (`pv_kwp` × radiation × PR).
pub const RULE_OF_THUMB_PR: f64 = 0.75;
/// Days of history behind the typical hourly load.
pub const TYPICAL_DAYS: usize = 7;

/// Today's weather from the forecast.
#[derive(Clone, Debug, PartialEq)]
pub struct TodayWeather {
    pub date: NaiveDate,
    /// WMO weather code.
    pub code: u8,
    pub temp_min: f64,
    pub temp_max: f64,
    pub rain_pct: Option<u8>,
}

/// Hourly radiation: (hour END unix s, mean W/m² over the preceding hour == Wh/m²).
pub type Radiation = [(i64, f64)];

#[derive(Clone, Debug, PartialEq)]
pub struct Calibration {
    /// kWh of solar per Wh/m² of radiation; None without enough history.
    pub factor: Option<f64>,
    /// Hours that counted.
    pub hours: usize,
    /// Distinct days those hours came from.
    pub days: usize,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Refill {
    Full,
    /// Expected full time, unix ms, rounded to the nearest half hour.
    FullBy(i64),
    /// SoC expected by the end of the walk (sunset), rounded to 5, max 95.
    Reaches(u8),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Outlook {
    pub weather: TodayWeather,
    pub solar_kwh: Option<f64>,
    pub calibrated: bool,
    pub soc: Option<u8>,
    pub refill: Option<Refill>,
}

/// WMO weather code → (short text, emoji).
pub fn condition(code: u8) -> (&'static str, &'static str) {
    match code {
        0 => ("Clear", "☀️"),
        1 => ("Mostly clear", "🌤️"),
        2 => ("Partly cloudy", "⛅"),
        3 => ("Overcast", "☁️"),
        45 | 48 => ("Fog", "🌫️"),
        51..=57 => ("Drizzle", "🌦️"),
        61..=67 => ("Rain", "🌧️"),
        71..=77 => ("Snow", "🌨️"),
        80..=82 => ("Showers", "🌦️"),
        85 | 86 => ("Snow showers", "🌨️"),
        95..=99 => ("Thunderstorm", "⛈️"),
        _ => ("Unknown", "🌡️"),
    }
}

/// Calibrate kWh per Wh/m² on the hours before the battery was full (once
/// full with zero export, recorded solar understates the sun).
pub fn calibrate(days: &[Day], rad: &Radiation) -> Calibration {
    let by_end: HashMap<i64, f64> = rad.iter().copied().collect();
    let (mut kwh, mut wh_m2, mut hours) = (0.0, 0.0, 0);
    let mut counted_days = HashSet::new();
    for d in days {
        for (h, pv) in d.pv_hourly.iter().enumerate() {
            let Some(pv) = pv else { continue };
            if d.full_hourly.get(h).copied().unwrap_or(true) {
                continue;
            }
            let Some(&r) = by_end.get(&(d.start + (h as i64 + 1) * 3600)) else { continue };
            if r < MIN_RAD_WH {
                continue;
            }
            kwh += pv / 1000.0;
            wh_m2 += r;
            hours += 1;
            counted_days.insert(d.start);
        }
    }
    let days = counted_days.len();
    let factor = (hours >= MIN_HOURS && days >= MIN_DAYS && wh_m2 > 0.0).then(|| kwh / wh_m2);
    Calibration { factor, hours, days }
}

/// The factor to use: calibrated, else the rough `pv_kwp` rule of thumb.
pub fn solar_factor(cal: &Calibration, pv_kwp: Option<f64>) -> Option<(f64, bool)> {
    match (cal.factor, pv_kwp) {
        (Some(f), _) => Some((f, true)),
        (None, Some(kwp)) => Some((kwp * RULE_OF_THUMB_PR / 1000.0, false)),
        (None, None) => None,
    }
}

/// Σ Wh/m² of the hours whose END is in `(from_s, to_s]`.
pub fn radiation_between(rad: &Radiation, from_s: i64, to_s: i64) -> f64 {
    rad.iter().filter(|(end, _)| *end > from_s && *end <= to_s).map(|(_, r)| r).sum()
}

/// Like `radiation_between`, but None when no hour ends in the window, so a
/// forecast without radiation for the day is not read as a sunless one.
pub fn day_radiation(rad: &Radiation, from_s: i64, to_s: i64) -> Option<f64> {
    rad.iter().any(|(end, _)| *end > from_s && *end <= to_s).then(|| radiation_between(rad, from_s, to_s))
}

fn median(mut v: Vec<f64>) -> Option<f64> {
    if v.is_empty() {
        return None;
    }
    v.sort_by(f64::total_cmp);
    let n = v.len();
    Some(if n % 2 == 1 { v[n / 2] } else { (v[n / 2 - 1] + v[n / 2]) / 2.0 })
}

/// Typical home load (W) per hour of the day: the median over the last
/// `TYPICAL_DAYS` days. Hours with no data take the median of the known
/// hours; with no data at all, every hour is 0 W. Always 24 `Some`s.
pub fn typical_load(days: &[Day]) -> Vec<Option<f64>> {
    let recent = &days[days.len().saturating_sub(TYPICAL_DAYS)..];
    let per_hour: Vec<Option<f64>> = (0..24)
        .map(|h| median(recent.iter().filter_map(|d| d.load_hourly.get(h).copied().flatten()).collect()))
        .collect();
    let fill = median(per_hour.iter().flatten().copied().collect()).unwrap_or(0.0);
    per_hour.into_iter().map(|v| Some(v.unwrap_or(fill))).collect()
}

/// Round unix s to the nearest half hour of local wall-clock time.
fn round_half_hour_local(t: i64) -> i64 {
    let off = local_offset(t);
    (t + off + 900).div_euclid(1800) * 1800 - off
}

/// Round unix s up to the next local half hour (unchanged if already on one).
fn ceil_half_hour_local(t: i64) -> i64 {
    let off = local_offset(t);
    (t + off + 1799).div_euclid(1800) * 1800 - off
}

fn local_offset(t: i64) -> i64 {
    Local.timestamp_opt(t, 0).single().map_or(0, |d| i64::from(d.offset().fix().local_minus_utc()))
}

/// SoC expected at sunset: `pct` rounded to 5, at least `soc` rounded down
/// to 5 (never shown below now), at most 95 unless that floor is higher.
fn reaches(soc: u8, pct: f64) -> Refill {
    let floor = soc / 5 * 5;
    let n = ((pct / 5.0).round() * 5.0).clamp(0.0, 95.0) as u8;
    Refill::Reaches(n.max(floor))
}

/// Walk today's hours from `now_s` to `day_end_s`, putting the solar surplus
/// over the typical load into the battery. `load` is W per hour slot from
/// `day_start_s`; radiation is keyed by hour end.
///
/// Callers should give no refill verdict (pass no capacity) when the capacity
/// is unknown. Defensively, a capacity that is <= 0 or not finite gives
/// `Reaches` at the current SoC (rounded to 5).
#[allow(clippy::too_many_arguments)]
pub fn refill(
    now_s: i64,
    soc: u8,
    capacity_kwh: f64,
    factor: f64,
    rad: &Radiation,
    day_end_s: i64,
    load: &[Option<f64>],
    day_start_s: i64,
) -> Refill {
    if soc >= 99 {
        return Refill::Full;
    }
    if !(capacity_kwh.is_finite() && capacity_kwh > 0.0) {
        return reaches(soc, f64::from(soc));
    }
    let need = f64::from(100 - soc) / 100.0 * capacity_kwh;
    let by_end: HashMap<i64, f64> = rad.iter().copied().collect();
    let mut charged = 0.0;
    let mut t = now_s;
    while t < day_end_s {
        let slot = (t - day_start_s).div_euclid(3600);
        let hour_end = (day_start_s + (slot + 1) * 3600).min(day_end_s);
        let fraction = (hour_end - t) as f64 / 3600.0;
        let r = by_end.get(&(day_start_s + (slot + 1) * 3600)).copied().unwrap_or(0.0);
        let load_w = usize::try_from(slot)
            .ok()
            .and_then(|i| load.get(i).copied().flatten())
            .unwrap_or(0.0);
        let surplus = (factor * r * fraction - load_w / 1000.0 * fraction).max(0.0);
        if surplus > 0.0 && charged + surplus >= need {
            let at = t as f64 + (need - charged) / surplus * (hour_end - t) as f64;
            let at = round_half_hour_local(at.round() as i64).max(ceil_half_hour_local(now_s));
            return Refill::FullBy(at * 1000);
        }
        charged += surplus;
        t = hour_end;
    }
    let pct = f64::from(soc) + charged / capacity_kwh * 100.0;
    reaches(soc, pct)
}

/// `≥ 10` → whole number, else one decimal.
pub fn fmt_kwh(k: f64) -> String {
    // Round half away from zero (`{:.1}` alone would give 6.25 → "6.2").
    let tenths = (k * 10.0).round() / 10.0;
    if tenths >= 10.0 { format!("{:.0}", tenths.round()) } else { format!("{tenths:.1}") }
}

/// The morning summary's forecast lines.
pub fn morning_text(o: Option<&Outlook>) -> String {
    let Some(o) = o else { return "Today: forecast unavailable".to_string() };
    let w = &o.weather;
    let mut weather = format!(
        "Today: {} · {:.0}–{:.0} °C",
        condition(w.code).0,
        // `+ 0.0` turns -0.0 into 0.0 so the line never shows "-0".
        w.temp_min.round() + 0.0,
        w.temp_max.round() + 0.0
    );
    if let Some(p) = w.rain_pct {
        weather.push_str(&format!(" · rain {p}%"));
    }
    let mut lines = vec![weather];
    if let Some(kwh) = o.solar_kwh {
        let k = fmt_kwh(kwh);
        lines.push(match (o.soc, &o.refill) {
            (_, Some(Refill::Full)) => format!("Solar ≈ {k} kWh · battery full"),
            (Some(s), Some(Refill::FullBy(ms))) => {
                format!("Solar ≈ {k} kWh · battery {s}% → should be full by about {}", local_hhmm(*ms))
            }
            (Some(s), Some(Refill::Reaches(n))) => {
                format!("Solar ≈ {k} kWh · battery {s}% → unlikely to fill (≈ {n}% by sunset)")
            }
            _ => format!("Solar ≈ {k} kWh"),
        });
        lines.push(
            if o.calibrated {
                "(estimate from a weather forecast; actual sun may differ)"
            } else {
                "(rough estimate from a weather forecast, not yet calibrated to your system; actual sun may differ)"
            }
            .to_string(),
        );
    }
    lines.join("\n")
}

/// The summary event's `forecast` data. Never carries the location.
pub fn morning_data(o: Option<&Outlook>) -> serde_json::Value {
    let Some(o) = o else { return serde_json::Value::Null };
    let w = &o.weather;
    let full_at_ms = match o.refill {
        Some(Refill::FullBy(ms)) => Some(ms),
        _ => None,
    };
    let soc_by_sunset = match o.refill {
        Some(Refill::Reaches(n)) => Some(n),
        _ => None,
    };
    json!({
        "date": w.date.format("%Y-%m-%d").to_string(),
        "code": w.code,
        "condition": condition(w.code).0,
        "temp_min": w.temp_min,
        "temp_max": w.temp_max,
        "rain_pct": w.rain_pct,
        "solar_kwh": o.solar_kwh,
        "calibrated": o.calibrated,
        "soc": o.soc,
        "full_at_ms": full_at_ms,
        "soc_by_sunset": soc_by_sunset,
        "battery_full": matches!(o.refill, Some(Refill::Full)),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{Local, NaiveDate, TimeZone};

    fn local_s(d: (i32, u32, u32), h: u32, m: u32) -> i64 {
        let dt = NaiveDate::from_ymd_opt(d.0, d.1, d.2).unwrap().and_hms_opt(h, m, 0).unwrap();
        Local.from_local_datetime(&dt).earliest().unwrap().timestamp()
    }

    const D0: (i32, u32, u32) = (2026, 11, 20);

    fn day_start(i: u32) -> i64 {
        local_s((D0.0, D0.1, D0.2 + i), 0, 0)
    }

    fn blank_day(i: u32) -> Day {
        let start = day_start(i);
        Day {
            start,
            end: start + 86_400,
            pv_hourly: vec![None; 24],
            full_hourly: vec![false; 24],
            load_hourly: vec![None; 24],
            import_hourly: vec![None; 24],
            ..Default::default()
        }
    }

    fn approx(a: f64, b: f64) -> bool {
        (a - b).abs() < 1e-9
    }

    #[test]
    fn calibrate_counts_only_hours_before_full() {
        let mut days = Vec::new();
        let mut rad = Vec::new();
        for i in 0..4 {
            let mut d = blank_day(i);
            for h in 7..13 {
                d.pv_hourly[h] = Some(2000.0);
                rad.push((d.start + (h as i64 + 1) * 3600, 500.0));
            }
            for h in 13..16 {
                d.pv_hourly[h] = Some(500.0);
                d.full_hourly[h] = true;
                rad.push((d.start + (h as i64 + 1) * 3600, 900.0));
            }
            days.push(d);
        }
        let c = calibrate(&days, &rad);
        assert!(approx(c.factor.unwrap(), 0.004), "{:?}", c.factor);
        assert_eq!(c.hours, 24);
        assert_eq!(c.days, 4);
    }

    fn good_days(n: u32, hours: usize) -> (Vec<Day>, Vec<(i64, f64)>) {
        let mut days = Vec::new();
        let mut rad = Vec::new();
        for i in 0..n {
            let mut d = blank_day(i);
            for h in 6..6 + hours {
                d.pv_hourly[h] = Some(2000.0);
                rad.push((d.start + (h as i64 + 1) * 3600, 500.0));
            }
            days.push(d);
        }
        (days, rad)
    }

    #[test]
    fn calibrate_needs_enough_hours_and_days() {
        let (days, rad) = good_days(2, 12);
        let c = calibrate(&days, &rad);
        assert_eq!(c.factor, None);
        assert_eq!((c.hours, c.days), (24, 2));
        let (days, rad) = good_days(5, 3);
        let c = calibrate(&days, &rad);
        assert_eq!(c.factor, None);
        assert_eq!((c.hours, c.days), (15, 5));
    }

    #[test]
    fn calibrate_skips_dim_hours() {
        let (mut days, mut rad) = good_days(4, 6);
        for d in &mut days {
            d.pv_hourly[5] = Some(1000.0);
            rad.push((d.start + 6 * 3600, 40.0));
        }
        let c = calibrate(&days, &rad);
        assert_eq!(c.hours, 24);
        assert!(approx(c.factor.unwrap(), 0.004));
    }

    #[test]
    fn solar_factor_falls_back_then_none() {
        let cal = Calibration { factor: Some(0.004), hours: 30, days: 5 };
        assert_eq!(solar_factor(&cal, Some(4.0)), Some((0.004, true)));
        let un = Calibration { factor: None, hours: 3, days: 1 };
        let (f, c) = solar_factor(&un, Some(4.0)).unwrap();
        assert!(approx(f, 0.003));
        assert!(!c);
        assert_eq!(solar_factor(&un, None), None);
    }

    #[test]
    fn radiation_between_uses_hour_end() {
        let rad = [
            (local_s(D0, 7, 0), 100.0),
            (local_s(D0, 8, 0), 200.0),
            (local_s(D0, 9, 0), 400.0),
        ];
        assert_eq!(radiation_between(&rad, local_s(D0, 7, 0), local_s(D0, 8, 0)), 200.0);
        assert_eq!(radiation_between(&rad, local_s(D0, 6, 0), local_s(D0, 9, 0)), 700.0);
        assert_eq!(radiation_between(&rad, local_s(D0, 8, 0), local_s(D0, 8, 30)), 0.0);
        assert_eq!(day_radiation(&rad, local_s(D0, 6, 0), local_s(D0, 9, 0)), Some(700.0));
        assert_eq!(day_radiation(&rad, local_s(D0, 9, 0), local_s(D0, 12, 0)), None);
    }

    #[test]
    fn typical_load_median_and_fill() {
        // 9 days; only the last 7 count. The first two would skew hour 0.
        let mut days: Vec<Day> = (0..9).map(blank_day).collect();
        days[0].load_hourly[0] = Some(9000.0);
        days[1].load_hourly[0] = Some(9000.0);
        for (i, v) in [100.0, 300.0, 200.0].into_iter().enumerate() {
            days[2 + i].load_hourly[0] = Some(v);
        }
        for (i, v) in [400.0, 600.0].into_iter().enumerate() {
            days[5 + i].load_hourly[1] = Some(v);
        }
        let t = typical_load(&days);
        assert_eq!(t.len(), 24);
        assert_eq!(t[0], Some(200.0));
        assert_eq!(t[1], Some(500.0));
        // Unknown hours take the median of the known ones (200, 500).
        assert_eq!(t[2], Some(350.0));
        assert_eq!(t[23], Some(350.0));
        // Nothing at all: zero load everywhere.
        let none = typical_load(&[blank_day(0)]);
        assert_eq!(none, vec![Some(0.0); 24]);
        assert_eq!(typical_load(&[]), vec![Some(0.0); 24]);
    }

    fn rad_from_8(vals: &[f64]) -> Vec<(i64, f64)> {
        vals.iter()
            .enumerate()
            .map(|(i, v)| (local_s(D0, 9 + i as u32, 0), *v))
            .collect()
    }

    #[test]
    fn refill_full_by_rounds_to_half_hour() {
        let load = vec![Some(0.0); 24];
        let start = local_s(D0, 0, 0);
        let end = start + 86_400;
        // 1 kWh/h for 08–11 (3 kWh), then 1 kWh left in the 11–12 hour.
        let fill_12 = 1.0 / 0.2 / 0.004; // 1 kWh in 12 min
        let rad = rad_from_8(&[250.0, 250.0, 250.0, fill_12, 250.0]);
        let r = refill(local_s(D0, 8, 0), 60, 10.0, 0.004, &rad, end, &load, start);
        assert_eq!(r, Refill::FullBy(local_s(D0, 11, 0) * 1000));
        let fill_17 = 1.0 / (17.0 / 60.0) / 0.004; // 1 kWh in 17 min
        let rad = rad_from_8(&[250.0, 250.0, 250.0, fill_17, 250.0]);
        let r = refill(local_s(D0, 8, 0), 60, 10.0, 0.004, &rad, end, &load, start);
        assert_eq!(r, Refill::FullBy(local_s(D0, 11, 30) * 1000));
    }

    #[test]
    fn refill_prorates_partial_hour_and_subtracts_load() {
        let start = local_s(D0, 0, 0);
        let end = start + 86_400;
        // 08:30 start: half of the 08–09 hour (2 kWh/h solar − 1 kWh/h load).
        let load = vec![Some(1000.0); 24];
        let rad = rad_from_8(&[750.0, 750.0, 750.0]); // 3 kWh/h solar
        // need 4 kWh: 08:30–09:00 → 1, 09–10 → 2, then 1 more by 10:30.
        let r = refill(local_s(D0, 8, 30), 60, 10.0, 0.004, &rad, end, &load, start);
        assert_eq!(r, Refill::FullBy(local_s(D0, 10, 30) * 1000));
    }

    #[test]
    fn refill_reaches_capped_and_rounded() {
        let load = vec![Some(0.0); 24];
        let start = local_s(D0, 0, 0);
        let end = local_s(D0, 19, 0);
        // 2.1 kWh of 10 kWh: 50 + 21 = 71 → 70.
        let rad = rad_from_8(&[525.0]); // 2.1 kWh
        let r = refill(local_s(D0, 8, 0), 50, 10.0, 0.004, &rad, end, &load, start);
        assert_eq!(r, Refill::Reaches(70));
        // 50 + 48 = 98 → 100 by rounding, capped at 95.
        let rad = rad_from_8(&[1200.0]); // 4.8 kWh
        let r = refill(local_s(D0, 8, 0), 50, 10.0, 0.004, &rad, end, &load, start);
        assert_eq!(r, Refill::Reaches(95));
    }

    #[test]
    fn refill_already_full() {
        let load = vec![Some(0.0); 24];
        let start = local_s(D0, 0, 0);
        let r = refill(local_s(D0, 8, 0), 99, 10.0, 0.004, &[], start + 86_400, &load, start);
        assert_eq!(r, Refill::Full);
    }

    #[test]
    fn refill_zero_capacity_reports_current_soc() {
        let load = vec![Some(0.0); 24];
        let start = local_s(D0, 0, 0);
        let rad = rad_from_8(&[1000.0, 1000.0]);
        for cap in [0.0, -1.0, f64::NAN, f64::INFINITY] {
            let r = refill(local_s(D0, 8, 0), 62, cap, 0.004, &rad, start + 86_400, &load, start);
            assert_eq!(r, Refill::Reaches(60), "cap {cap}");
        }
        let r = refill(local_s(D0, 8, 0), 98, 0.0, 0.004, &rad, start + 86_400, &load, start);
        assert_eq!(r, Refill::Reaches(95));
    }

    #[test]
    fn refill_full_by_never_before_now() {
        let load = vec![Some(0.0); 24];
        let start = local_s(D0, 0, 0);
        // From 11:05, 1 kWh at 12 kWh/h fills in 5 min → 11:10, which would round to 11:00.
        let rad = vec![(local_s(D0, 12, 0), 12.0 / 0.004)];
        let r = refill(local_s(D0, 11, 5), 90, 10.0, 0.004, &rad, start + 86_400, &load, start);
        assert_eq!(r, Refill::FullBy(local_s(D0, 11, 30) * 1000));
    }

    #[test]
    fn refill_reaches_not_below_current_soc() {
        let load = vec![Some(0.0); 24];
        let start = local_s(D0, 0, 0);
        let end = local_s(D0, 19, 0);
        // No sun: 97% and 98% give 95 (the cap and the floor of SoC to 5), 61% gives 60.
        assert_eq!(refill(local_s(D0, 8, 0), 97, 10.0, 0.004, &[], end, &load, start), Refill::Reaches(95));
        assert_eq!(refill(local_s(D0, 8, 0), 98, 10.0, 0.004, &[], end, &load, start), Refill::Reaches(95));
        assert_eq!(refill(local_s(D0, 8, 0), 61, 10.0, 0.004, &[], end, &load, start), Refill::Reaches(60));
        // 62% + 0.5% → 62.5 rounds to 65 (round half up), never below 60.
        let rad = rad_from_8(&[12.5]);
        assert_eq!(refill(local_s(D0, 8, 0), 62, 10.0, 0.004, &rad, end, &load, start), Refill::Reaches(65));
    }

    #[test]
    fn morning_text_no_negative_zero() {
        let mut o = outlook(None, false, None, None);
        // -0.4 rounds to -0.0, which `{:.0}` prints as "-0".
        o.weather = TodayWeather { temp_min: -0.4, temp_max: -0.2, rain_pct: None, ..weather(None) };
        assert_eq!(morning_text(Some(&o)), "Today: Partly cloudy · 0–0 °C");
        o.weather.temp_max = 0.0;
        assert_eq!(morning_text(Some(&o)), "Today: Partly cloudy · 0–0 °C");
        o.weather.temp_min = -1.6;
        assert_eq!(morning_text(Some(&o)), "Today: Partly cloudy · -2–0 °C");
    }

    fn weather(rain: Option<u8>) -> TodayWeather {
        TodayWeather {
            date: NaiveDate::from_ymd_opt(2026, 11, 26).unwrap(),
            code: 2,
            temp_min: 13.6,
            temp_max: 27.4,
            rain_pct: rain,
        }
    }

    fn outlook(solar: Option<f64>, calibrated: bool, soc: Option<u8>, refill: Option<Refill>) -> Outlook {
        Outlook { weather: weather(Some(20)), solar_kwh: solar, calibrated, soc, refill }
    }

    #[test]
    fn morning_text_variants() {
        let full_by = Refill::FullBy(local_s((2026, 11, 26), 11, 30) * 1000);
        assert_eq!(
            morning_text(Some(&outlook(Some(18.4), true, Some(62), Some(full_by)))),
            "Today: Partly cloudy · 14–27 °C · rain 20%\n\
             Solar ≈ 18 kWh · battery 62% → should be full by about 11:30\n\
             (estimate from a weather forecast; actual sun may differ)"
        );
        assert_eq!(
            morning_text(Some(&outlook(Some(6.25), false, Some(40), Some(Refill::Reaches(70))))),
            "Today: Partly cloudy · 14–27 °C · rain 20%\n\
             Solar ≈ 6.3 kWh · battery 40% → unlikely to fill (≈ 70% by sunset)\n\
             (rough estimate from a weather forecast, not yet calibrated to your system; actual sun may differ)"
        );
        assert_eq!(
            morning_text(Some(&outlook(Some(12.0), true, Some(99), Some(Refill::Full)))),
            "Today: Partly cloudy · 14–27 °C · rain 20%\n\
             Solar ≈ 12 kWh · battery full\n\
             (estimate from a weather forecast; actual sun may differ)"
        );
        assert_eq!(
            morning_text(Some(&outlook(Some(9.0), true, None, None))),
            "Today: Partly cloudy · 14–27 °C · rain 20%\n\
             Solar ≈ 9.0 kWh\n\
             (estimate from a weather forecast; actual sun may differ)"
        );
        assert_eq!(
            morning_text(Some(&outlook(None, false, Some(50), None))),
            "Today: Partly cloudy · 14–27 °C · rain 20%"
        );
        assert_eq!(morning_text(None), "Today: forecast unavailable");
        let mut o = outlook(None, false, None, None);
        o.weather = weather(None);
        assert_eq!(morning_text(Some(&o)), "Today: Partly cloudy · 14–27 °C");
        assert_eq!(fmt_kwh(18.4), "18");
        assert_eq!(fmt_kwh(6.25), "6.3");
        assert_eq!(fmt_kwh(9.96), "10");
    }

    #[test]
    fn condition_table() {
        assert_eq!(condition(0), ("Clear", "☀️"));
        assert_eq!(condition(2), ("Partly cloudy", "⛅"));
        assert_eq!(condition(48), ("Fog", "🌫️"));
        assert_eq!(condition(63), ("Rain", "🌧️"));
        assert_eq!(condition(81), ("Showers", "🌦️"));
        assert_eq!(condition(99), ("Thunderstorm", "⛈️"));
        assert_eq!(condition(4), ("Unknown", "🌡️"));
    }

    #[test]
    fn morning_data_has_no_location_keys() {
        assert_eq!(morning_data(None), serde_json::Value::Null);
        let at = local_s((2026, 11, 26), 11, 30) * 1000;
        let v = morning_data(Some(&outlook(Some(18.4), true, Some(62), Some(Refill::FullBy(at)))));
        let obj = v.as_object().unwrap();
        for k in ["location", "latitude", "longitude", "lat", "lon", "place"] {
            assert!(!obj.contains_key(k), "{k}");
        }
        assert_eq!(v["date"], "2026-11-26");
        assert_eq!(v["condition"], "Partly cloudy");
        assert_eq!(v["rain_pct"], 20);
        assert_eq!(v["solar_kwh"], 18.4);
        assert_eq!(v["calibrated"], true);
        assert_eq!(v["soc"], 62);
        assert_eq!(v["full_at_ms"], at);
        assert_eq!(v["soc_by_sunset"], serde_json::Value::Null);
        assert_eq!(v["battery_full"], false);
        let v = morning_data(Some(&outlook(Some(5.0), false, Some(40), Some(Refill::Reaches(70)))));
        assert_eq!(v["soc_by_sunset"], 70);
        assert_eq!(v["full_at_ms"], serde_json::Value::Null);
    }
}

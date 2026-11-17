//! Scheduled reports: when they are due, local day edges, and the evening
//! backup check. Pure functions; the scheduler does the I/O.

use chrono::{Duration, Local, NaiveDate, NaiveDateTime, NaiveTime, TimeZone, Timelike};
use serde_json::{Value, json};

use crate::alerts::local_hhmm;
use crate::energy::Night;

/// A scheduled report is not sent more than this late.
pub const LATE_LIMIT: Duration = Duration::minutes(30);

/// Nights with less sample coverage than this are not used.
const MIN_NIGHT_COVERAGE: f64 = 0.8;

/// Unix-second edges of `n_days` local days starting at `day` (n_days + 1 edges).
pub fn local_midnights(day: NaiveDate, n_days: usize) -> Vec<i64> {
    day.iter_days()
        .take(n_days + 1)
        .map(|d| local_ts(d.and_time(NaiveTime::MIN)))
        .collect()
}

/// Unix seconds of a local wall-clock time (the earlier one if ambiguous; a
/// time skipped by a DST jump is moved forward an hour).
fn local_ts(t: NaiveDateTime) -> i64 {
    Local
        .from_local_datetime(&t)
        .earliest()
        .or_else(|| Local.from_local_datetime(&(t + Duration::hours(1))).earliest())
        .map_or_else(|| t.and_utc().timestamp(), |d| d.timestamp())
}

/// Whether a report set for `at` should be sent at `now` (local), given the
/// local day it was last sent.
pub fn due(now: NaiveDateTime, at: NaiveTime, last_sent_day: Option<NaiveDate>) -> bool {
    let late = now.time().signed_duration_since(at);
    late >= Duration::zero() && late < LATE_LIMIT && last_sent_day != Some(now.date())
}

fn median(v: &mut [f64]) -> Option<f64> {
    if v.is_empty() {
        return None;
    }
    v.sort_by(f64::total_cmp);
    let m = v.len() / 2;
    Some(if v.len().is_multiple_of(2) { (v[m - 1] + v[m]) / 2.0 } else { v[m] })
}

/// The evening backup check: `Some((message, data))` when the battery at
/// `soc` could not carry a typical night's load to sunrise.
pub fn evening_check(
    soc: u8,
    floor: u8,
    capacity_kwh: f64,
    efficiency: f64,
    nights: &[Night],
    now_ms: i64,
) -> Option<(String, Value)> {
    let usable: Vec<&Night> = nights.iter().filter(|n| n.coverage >= MIN_NIGHT_COVERAGE).collect();
    let load_w = median(&mut usable.iter().map(|n| n.avg_load_w).collect::<Vec<_>>())?;
    // Morning crossover as local seconds after midnight (nights end before noon).
    let sunrise_tod = median(
        &mut usable
            .iter()
            .filter_map(|n| Local.timestamp_opt(n.end, 0).single())
            .map(|t| f64::from(t.time().num_seconds_from_midnight()))
            .collect::<Vec<_>>(),
    )?;
    let now = Local.timestamp_millis_opt(now_ms).single()?;
    let tod = NaiveTime::from_num_seconds_from_midnight_opt(sunrise_tod.round() as u32 % 86_400, 0)?;
    let mut sunrise_s = local_ts(now.date_naive().and_time(tod));
    if sunrise_s * 1000 <= now_ms {
        sunrise_s = local_ts(now.date_naive().succ_opt()?.and_time(tod));
    }
    let sunrise_ms = sunrise_s * 1000;
    let sunrise = local_hhmm(sunrise_ms);

    let (minutes, until_ms, text) = if soc <= floor {
        let text = format!(
            "If the grid fails tonight, the battery is at its shutdown level ({soc}%) and cannot carry the home; sunrise ≈ {sunrise}."
        );
        (0, now_ms, text)
    } else {
        if load_w <= 0.0 {
            return None;
        }
        let available_kwh = f64::from(soc - floor) / 100.0 * capacity_kwh * efficiency;
        let minutes_f = available_kwh / (load_w / 1000.0) * 60.0;
        let until_ms = now_ms + (minutes_f * 60_000.0).round() as i64;
        if until_ms >= sunrise_ms {
            return None;
        }
        let minutes = minutes_f.floor() as i64;
        let text = format!(
            "If the grid fails tonight, battery lasts ≈ {} h {} min at typical load (until about {}); sunrise ≈ {sunrise}.",
            minutes / 60,
            minutes % 60,
            local_hhmm(until_ms)
        );
        (minutes, until_ms, text)
    };
    Some((
        "🌙 Backup short tonight".to_string(),
        json!({
            "soc": soc,
            "minutes": minutes,
            "until_ms": until_ms,
            "sunrise_ms": sunrise_ms,
            "text": text,
        }),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dt(d: (i32, u32, u32), h: u32, m: u32) -> NaiveDateTime {
        NaiveDate::from_ymd_opt(d.0, d.1, d.2).unwrap().and_hms_opt(h, m, 0).unwrap()
    }

    fn local_s(d: (i32, u32, u32), h: u32, m: u32) -> i64 {
        Local.from_local_datetime(&dt(d, h, m)).earliest().unwrap().timestamp()
    }

    fn night(end_s: i64, avg_load_w: f64, coverage: f64) -> Night {
        Night {
            start: end_s - 11 * 3600,
            end: end_s,
            coverage,
            shortfall_kwh: 0.0,
            need_kwh: 0.0,
            avg_load_w,
            soc_start: None,
            import_kwh: 0.0,
            soc_min: None,
            curve: vec![],
        }
    }

    /// Seven nights ending at 05:20 local on Nov 10..=16, at `load_w`.
    fn week(load_w: f64) -> Vec<Night> {
        (10..=16).map(|d| night(local_s((2026, 11, d), 5, 20), load_w, 0.95)).collect()
    }

    fn nine_pm() -> i64 {
        local_s((2026, 11, 16), 21, 0) * 1000
    }

    #[test]
    fn due_window() {
        let at = NaiveTime::from_hms_opt(21, 0, 0).unwrap();
        let today = NaiveDate::from_ymd_opt(2026, 11, 17).unwrap();
        let d = (2026, 11, 17);
        assert!(!due(dt(d, 20, 59), at, None), "before the time");
        assert!(due(dt(d, 21, 0), at, None), "at the time");
        assert!(due(dt(d, 21, 29), at, None), "29 min late");
        assert!(!due(dt(d, 21, 31), at, None), "31 min late");
        assert!(!due(dt(d, 21, 5), at, Some(today)), "already sent today");
        assert!(due(dt(d, 21, 5), at, today.pred_opt()), "sent yesterday");
    }

    #[test]
    fn due_near_midnight_does_not_wrap() {
        let at = NaiveTime::from_hms_opt(23, 45, 0).unwrap();
        assert!(due(dt((2026, 11, 17), 23, 50), at, None));
        assert!(!due(dt((2026, 11, 18), 0, 5), at, None));
        assert!(!due(dt((2026, 11, 17), 12, 0), at, None));
    }

    #[test]
    fn local_midnights_are_ascending_local_days() {
        let day = NaiveDate::from_ymd_opt(2026, 11, 10).unwrap();
        let e = local_midnights(day, 8);
        assert_eq!(e.len(), 9);
        assert_eq!(e[0], local_s((2026, 11, 10), 0, 0));
        for (i, w) in e.windows(2).enumerate() {
            // SAST has no DST: every local day is 86 400 s.
            assert_eq!(w[1] - w[0], 86_400, "day {i}");
        }
        for &t in &e {
            let l = Local.timestamp_opt(t, 0).unwrap();
            assert_eq!(l.format("%H:%M:%S").to_string(), "00:00:00");
        }
        assert_eq!(local_midnights(day, 0), vec![e[0]]);
    }

    #[test]
    fn evening_check_silent_when_battery_reaches_sunrise() {
        // 0.8 × 11 × 0.92 = 8.1 kWh at 400 W ≈ 20 h: well past 05:20.
        assert_eq!(evening_check(100, 20, 11.0, 0.92, &week(400.0), nine_pm()), None);
    }

    #[test]
    fn evening_check_fires_when_short() {
        // 0.2 × 11 × 0.92 = 2.024 kWh at 1550 W ≈ 1.306 h (78 min): 22:18 < 05:20.
        let (msg, data) = evening_check(40, 20, 11.0, 0.92, &week(1550.0), nine_pm()).expect("fires");
        assert_eq!(msg, "🌙 Backup short tonight");
        assert_eq!(data["soc"], 40);
        assert_eq!(data["minutes"], 78);
        let until = data["until_ms"].as_i64().unwrap();
        let expect_until = nine_pm() + (2.024 / 1.55 * 3_600_000.0) as i64;
        assert!((until - expect_until).abs() < 1000, "{until} vs {expect_until}");
        assert_eq!(data["sunrise_ms"], local_s((2026, 11, 17), 5, 20) * 1000);
        assert_eq!(
            data["text"],
            "If the grid fails tonight, battery lasts ≈ 1 h 18 min at typical load (until about 22:18); sunrise ≈ 05:20."
        );
    }

    #[test]
    fn evening_check_uses_medians_and_ignores_poor_nights() {
        // Loads 300 and 2000 (twice) with one poor-coverage 50 W night: median 2000 W.
        let mut nights = vec![
            night(local_s((2026, 11, 13), 5, 10), 300.0, 0.9),
            night(local_s((2026, 11, 14), 5, 30), 2000.0, 0.9),
            night(local_s((2026, 11, 15), 5, 20), 2000.0, 0.9),
            night(local_s((2026, 11, 16), 4, 0), 50.0, 0.5),
        ];
        let (_, data) = evening_check(60, 20, 10.0, 1.0, &nights, nine_pm()).expect("fires");
        // 0.4 × 10 = 4 kWh at 2 kW = 2 h.
        assert_eq!(data["minutes"], 120);
        assert_eq!(data["sunrise_ms"], local_s((2026, 11, 17), 5, 20) * 1000);
        nights.truncate(2);
        // Even count: median of 300 and 2000 W is 1150 W; ends 05:10, 05:30 -> 05:20.
        let (_, data) = evening_check(60, 20, 10.0, 1.0, &nights, nine_pm()).expect("fires");
        assert_eq!(data["minutes"], (4.0 / 1.15 * 60.0) as i64);
        assert_eq!(data["sunrise_ms"], local_s((2026, 11, 17), 5, 20) * 1000);
    }

    #[test]
    fn evening_check_sunrise_is_next_morning_after_now() {
        // Checked just after midnight, sunrise is later the same day.
        let now = local_s((2026, 11, 17), 0, 30) * 1000;
        let (_, data) = evening_check(40, 20, 11.0, 0.92, &week(1550.0), now).expect("fires");
        assert_eq!(data["sunrise_ms"], local_s((2026, 11, 17), 5, 20) * 1000);
    }

    #[test]
    fn evening_check_silent_without_usable_nights() {
        assert_eq!(evening_check(40, 20, 11.0, 0.92, &[], nine_pm()), None);
        let poor: Vec<Night> = week(1550.0).into_iter().map(|n| Night { coverage: 0.79, ..n }).collect();
        assert_eq!(evening_check(40, 20, 11.0, 0.92, &poor, nine_pm()), None);
    }

    #[test]
    fn evening_check_at_floor_fires_with_shutdown_level() {
        for soc in [20, 15] {
            let (msg, data) = evening_check(soc, 20, 11.0, 0.92, &week(400.0), nine_pm()).expect("fires");
            assert_eq!(msg, "🌙 Backup short tonight");
            assert_eq!(data["minutes"], 0);
            assert_eq!(data["until_ms"], nine_pm());
            let text = data["text"].as_str().unwrap();
            assert!(text.contains("battery is at its shutdown level"), "{text}");
            assert!(text.contains("sunrise ≈ 05:20"), "{text}");
        }
    }
}

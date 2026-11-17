//! Scheduled reports: when they are due, local day edges, and the evening
//! backup check. Pure functions; the scheduler does the I/O.

use chrono::{Duration, Local, NaiveDate, NaiveDateTime, NaiveTime, TimeZone, Timelike};
use serde_json::{Value, json};

use crate::alerts::{approx_minutes, format_duration, local_hhmm};
use crate::energy::{Day, Night, Outage};

/// A scheduled report is not sent more than this late.
pub const LATE_LIMIT: Duration = Duration::minutes(30);

/// Nights with less sample coverage than this are not used.
pub(crate) const MIN_NIGHT_COVERAGE: f64 = 0.8;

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
            "If the grid fails tonight, battery lasts {} at typical load (until about {}); sunrise ≈ {sunrise}.",
            approx_minutes(minutes),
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

/// A day with less sample coverage than this is marked partial in the summary.
pub const FULL_DAY_COVERAGE: f64 = 0.9;

/// The daily summary for `date`: energy totals, cost and saving (energy incl.
/// VAT, when a tariff is set), lowest SoC and the outages that started that day.
pub fn daily_summary(
    day: &Day,
    grid_cost: Option<f64>,
    without_cost: Option<f64>,
    outages: &[Outage],
    date: NaiveDate,
) -> (String, Value) {
    let outage_s: i64 = outages.iter().map(|o| (o.minutes * 60.0).round() as i64).sum();
    let saved = grid_cost.zip(without_cost).map(|(g, w)| w - g);
    let no_data = day.coverage <= 0.0;
    let text = if no_data {
        "No data recorded for this day.".to_string()
    } else {
        let t = &day.totals;
        let mut lines = vec![
            format!("Solar {:.1} kWh", t.pv),
            format!("Home {:.1} kWh", t.load),
            format!("Grid {:.1} kWh in · {:.1} kWh out", t.import, t.export),
        ];
        if let Some(g) = grid_cost {
            lines.push(match saved {
                Some(s) => format!("Cost R {g:.2} (saved R {s:.2})"),
                None => format!("Cost R {g:.2}"),
            });
        }
        if let Some(soc) = day.soc_min {
            lines.push(format!("Lowest SoC {soc}%"));
        }
        lines.push(if outages.is_empty() {
            "Outages: none".to_string()
        } else {
            format!("Outages: {} · {}", outages.len(), format_duration(outage_s))
        });
        if day.coverage < FULL_DAY_COVERAGE {
            lines.push(format!("(partial day: {:.0}% of readings)", (day.coverage * 100.0).floor()));
        }
        lines.join("\n")
    };
    (
        format!("☀️ Daily summary · {}", date.format("%a %-d %b")),
        json!({
            "date": date.format("%Y-%m-%d").to_string(),
            "coverage": day.coverage,
            "solar_kwh": day.totals.pv,
            "home_kwh": day.totals.load,
            "import_kwh": day.totals.import,
            "export_kwh": day.totals.export,
            "cost": if no_data { None } else { grid_cost },
            "saved": if no_data { None } else { saved },
            "soc_min": day.soc_min,
            "outages": outages.len(),
            "outage_s": outage_s,
            "text": text,
        }),
    )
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

    fn summary_day(coverage: f64) -> Day {
        let start = local_s((2026, 11, 16), 0, 0);
        Day {
            start,
            end: start + 86_400,
            coverage,
            totals: crate::energy::Counters {
                pv: 18.44,
                load: 14.2,
                import: 3.06,
                export: 0.5,
                charge: 6.0,
                discharge: 5.0,
            },
            soc_min: Some(31),
            ..Default::default()
        }
    }

    fn outage(start: i64, minutes: f64) -> Outage {
        Outage {
            start,
            end: start + (minutes * 60.0) as i64,
            minutes,
            soc_start: None,
            soc_end: None,
            kwh_from_battery: 0.0,
            avg_load_w: 0.0,
            complete: true,
        }
    }

    fn nov16() -> NaiveDate {
        NaiveDate::from_ymd_opt(2026, 11, 16).unwrap()
    }

    #[test]
    fn daily_summary_full_day() {
        let s = local_s((2026, 11, 16), 8, 0);
        let outs = [outage(s, 72.0), outage(s + 7200, 18.0)];
        let (msg, data) = daily_summary(&summary_day(0.99), Some(10.35), Some(47.41), &outs, nov16());
        assert_eq!(msg, "☀️ Daily summary · Mon 16 Nov");
        assert_eq!(
            data["text"],
            "Solar 18.4 kWh\n\
             Home 14.2 kWh\n\
             Grid 3.1 kWh in · 0.5 kWh out\n\
             Cost R 10.35 (saved R 37.06)\n\
             Lowest SoC 31%\n\
             Outages: 2 · 1h 30m"
        );
        assert_eq!(data["date"], "2026-11-16");
        assert_eq!(data["outages"], 2);
        assert_eq!(data["outage_s"], 5400);
        assert!((data["cost"].as_f64().unwrap() - 10.35).abs() < 1e-9);
        assert!((data["saved"].as_f64().unwrap() - 37.06).abs() < 1e-9);
    }

    #[test]
    fn daily_summary_partial_day_without_tariff() {
        let (msg, data) = daily_summary(&summary_day(0.853), None, None, &[], nov16());
        assert_eq!(msg, "☀️ Daily summary · Mon 16 Nov");
        assert_eq!(
            data["text"],
            "Solar 18.4 kWh\n\
             Home 14.2 kWh\n\
             Grid 3.1 kWh in · 0.5 kWh out\n\
             Lowest SoC 31%\n\
             Outages: none\n\
             (partial day: 85% of readings)"
        );
        assert_eq!(data["cost"], Value::Null);
        assert_eq!(data["saved"], Value::Null);
    }

    #[test]
    fn daily_summary_no_tariff_full_day_has_no_cost_line() {
        let (_, data) = daily_summary(&summary_day(1.0), None, None, &[], nov16());
        let text = data["text"].as_str().unwrap();
        assert!(!text.contains("Cost"), "{text}");
        assert!(!text.contains("partial"), "{text}");
    }

    #[test]
    fn daily_summary_no_data() {
        let day = Day { coverage: 0.0, ..summary_day(0.0) };
        let (msg, data) = daily_summary(&day, Some(0.0), Some(0.0), &[], nov16());
        assert_eq!(msg, "☀️ Daily summary · Mon 16 Nov");
        assert_eq!(data["text"], "No data recorded for this day.");
        assert_eq!(data["cost"], Value::Null);
        assert_eq!(data["saved"], Value::Null);
    }

    #[test]
    fn evening_check_short_under_an_hour() {
        // 0.1 × 10 = 1 kWh at 2 kW = 30 min.
        let (_, data) = evening_check(30, 20, 10.0, 1.0, &week(2000.0), nine_pm()).expect("fires");
        assert_eq!(data["minutes"], 30);
        let text = data["text"].as_str().unwrap();
        assert!(text.starts_with("If the grid fails tonight, battery lasts ≈ 30 min at typical load"), "{text}");
    }
}

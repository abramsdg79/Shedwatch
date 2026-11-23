//! The summary sent when the grid comes back: built from the stored 30 s
//! samples covering the outage. Pure functions; the alert task does the I/O.

use chrono::{Local, TimeZone};
use serde_json::{Value, json};

use crate::aggregate::Sample;
use crate::alerts::{format_duration, local_hhmm};
use crate::discord::format_power;
use crate::energy::SLOT_S;
use crate::event::Event;

/// What the home drew and from where during one outage.
#[derive(Debug, Clone, PartialEq)]
pub struct OutageSummary {
    pub soc_start: Option<u8>,
    pub soc_end: u8,
    pub load_avg_w: f64,
    pub load_max_w: f64,
    pub load_min_w: f64,
    pub load_kwh: f64,
    pub battery_kwh: f64,
    pub solar_kwh: f64,
    /// Solar made beyond the home's use (went to the battery).
    pub surplus_kwh: f64,
    /// Share of the outage's 30 s windows with a stored sample (0..1).
    pub coverage: f64,
}

/// Below this share of the home's use, a source is left out of the mix.
const MIX_MIN_SHARE: f64 = 0.02;
/// Solar surplus above this (kWh) is mentioned.
const SURPLUS_MIN_KWH: f64 = 0.05;
/// Coverage under this adds a partial-data note: samples are missing (the
/// monitor was down), and the kWh only count the readings there are.
const MIN_COVERAGE: f64 = 0.95;

fn kwh(w: f64) -> f64 {
    w * SLOT_S as f64 / 3_600_000.0
}

/// Summarises the outage `start_ms..end_ms` from `samples` (sorted by ts,
/// including some before the start). A sample covers `(ts - 30, ts]`, so the
/// disconnected samples with `start < ts <= end + 30` belong to it. `None`
/// when there are none.
pub fn summarise(samples: &[Sample], start_ms: i64, end_ms: i64) -> Option<OutageSummary> {
    let (start_s, end_s) = (start_ms.div_euclid(1000), end_ms.div_euclid(1000));
    let down: Vec<&Sample> = samples
        .iter()
        .filter(|s| !s.grid_connected && s.ts > start_s && s.ts <= end_s + SLOT_S)
        .collect();
    let last = *down.last()?;
    let soc_start = samples.iter().rev().find(|s| s.ts <= start_s).or(down.first().copied()).map(|s| s.soc);
    let loads: Vec<f64> = down.iter().map(|s| f64::from(s.load_w).max(0.0)).collect();
    let (mut solar, mut surplus) = (0.0, 0.0);
    for (s, &load) in down.iter().zip(&loads) {
        let pv = f64::from(s.pv_w).max(0.0);
        solar += kwh(pv.min(load));
        surplus += kwh((pv - load).max(0.0));
    }
    let load_kwh: f64 = loads.iter().map(|&w| kwh(w)).sum();
    Some(OutageSummary {
        soc_start,
        soc_end: last.soc,
        load_avg_w: loads.iter().sum::<f64>() / loads.len() as f64,
        load_max_w: loads.iter().copied().fold(f64::MIN, f64::max),
        load_min_w: loads.iter().copied().fold(f64::MAX, f64::min),
        load_kwh,
        battery_kwh: (load_kwh - solar).max(0.0),
        solar_kwh: solar,
        surplus_kwh: surplus,
        coverage: coverage(samples, start_s, end_s),
    })
}

/// Share of the 30 s windows during `start_s..end_s` with a stored sample of
/// any grid state, so it only drops for real gaps (the monitor down or
/// restarting). Windows end on multiples of `SLOT_S`; the one holding the
/// restore ends after `end_s` and may not be stored yet, so it counts only
/// when it is there.
fn coverage(samples: &[Sample], start_s: i64, end_s: i64) -> f64 {
    let in_range = |lo: i64, hi: i64| samples.iter().filter(|s| s.ts > lo && s.ts <= hi).count();
    let tail = in_range(end_s, end_s + SLOT_S).min(1);
    let expected = (end_s.div_euclid(SLOT_S) - start_s.div_euclid(SLOT_S)) as usize + tail;
    let present = in_range(start_s, end_s) + tail;
    if expected == 0 { 1.0 } else { (present as f64 / expected as f64).min(1.0) }
}

fn local(ts_ms: i64) -> Option<chrono::DateTime<Local>> {
    Local.timestamp_millis_opt(ts_ms).single()
}

/// The summary as Discord / event-log text, one fact per line.
pub fn summary_text(s: &OutageSummary, start_ms: i64, end_ms: i64) -> String {
    let (a, b) = (local(start_ms), local(end_ms));
    let span = match (a, b) {
        (Some(a), Some(b)) if a.date_naive() != b.date_naive() => {
            format!("{} → {}", a.format("%-d %b %H:%M"), b.format("%-d %b %H:%M"))
        }
        _ => format!("{} → {}", local_hhmm(start_ms), local_hhmm(end_ms)),
    };
    let soc_start = s.soc_start.map_or_else(|| "—".to_string(), |v| v.to_string());
    let mut lines = vec![
        format!("🕒 {span} ({})", format_duration((end_ms - start_ms) / 1000)),
        format!("🔋 Battery {soc_start}% → {}%", s.soc_end),
        format!(
            "🏠 Home avg {} · peak {} · low {} · {:.2} kWh",
            format_power(s.load_avg_w),
            format_power(s.load_max_w),
            format_power(s.load_min_w),
            s.load_kwh
        ),
    ];
    if s.load_kwh > 0.0 {
        let solar_share = s.solar_kwh / s.load_kwh;
        lines.push(if solar_share < MIX_MIN_SHARE {
            format!("⚡ Battery only ({:.2} kWh)", s.battery_kwh)
        } else if 1.0 - solar_share < MIX_MIN_SHARE {
            format!("⚡ Solar only ({:.2} kWh)", s.solar_kwh)
        } else {
            let bp = ((1.0 - solar_share) * 100.0).round() as i64;
            format!("⚡ Battery {bp}% ({:.2} kWh) · Solar {}% ({:.2} kWh)", s.battery_kwh, 100 - bp, s.solar_kwh)
        });
    }
    if s.surplus_kwh > SURPLUS_MIN_KWH {
        lines.push(format!("☀️ Solar surplus {:.2} kWh (to the battery)", s.surplus_kwh));
    }
    if s.coverage < MIN_COVERAGE {
        lines.push(format!("(partial data: {:.0}% of readings)", (s.coverage * 100.0).floor()));
    }
    lines.join("\n")
}

/// For a restart notice, keep the notice's first line (dated, and saying when
/// the time is unknown); if the restore time is unknown the summary covers only
/// the recorded part, so mark the battery line.
fn restart_text(data: &Value, summary: String) -> String {
    let Some(base) = data["text"].as_str().and_then(|t| t.lines().next()).filter(|_| data["restart"] == true) else {
        return summary;
    };
    // The notice's first line is dated against the restart day.
    let mut lines: Vec<String> = summary.lines().map(String::from).collect();
    lines[0] = base.to_string();
    if data["end_known"] == false
        && let Some(l) = lines.iter_mut().find(|l| l.starts_with("🔋"))
    {
        l.push_str(" (last reading before the monitor went offline)");
    }
    lines.join("\n")
}

/// Adds the outage summary (numbers and `text`) to a `grid_restored` event's
/// data. Leaves it unchanged without `start_ms`/`end_ms` or outage samples.
pub fn enrich_restored(e: &mut Event, samples: &[Sample]) {
    let (Some(start_ms), Some(end_ms)) = (e.data["start_ms"].as_i64(), e.data["end_ms"].as_i64()) else {
        return;
    };
    let Some(s) = summarise(samples, start_ms, end_ms) else { return };
    let fields = json!({
        "soc_start": s.soc_start,
        "soc_end": s.soc_end,
        "load_avg_w": s.load_avg_w,
        "load_max_w": s.load_max_w,
        "load_min_w": s.load_min_w,
        "load_kwh": s.load_kwh,
        "battery_kwh": s.battery_kwh,
        "solar_kwh": s.solar_kwh,
        "surplus_kwh": s.surplus_kwh,
        "coverage": s.coverage,
        "text": restart_text(&e.data, summary_text(&s, start_ms, end_ms)),
    });
    if let (Some(d), Value::Object(m)) = (e.data.as_object_mut(), fields) {
        d.extend(m);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::event::EventKind;

    const START_S: i64 = 1_000_000_000;
    const START_MS: i64 = START_S * 1000;

    fn s(ts: i64, grid: bool, load: f32, pv: f32, soc: u8) -> Sample {
        Sample {
            ts,
            n: 30,
            pv1_w: pv,
            pv2_w: 0.0,
            pv_w: pv,
            load_w: load,
            grid_w: 0.0,
            battery_w: 0.0,
            inverter_w: 0.0,
            soc,
            battery_v: 0.0,
            battery_temp_c: 0.0,
            grid_v: 0.0,
            grid_hz: 0.0,
            grid_connected: grid,
            inverter_state: 0,
            dc_temp_c: 0.0,
            radiator_temp_c: 0.0,
            fault_bits: 0,
            day_pv_kwh: 0.0,
            day_load_kwh: 0.0,
            day_grid_import_kwh: 0.0,
            day_grid_export_kwh: 0.0,
            day_battery_charge_kwh: 0.0,
            day_battery_discharge_kwh: 0.0,
            grid_v_min: None,
            grid_v_max: None,
            grid_hz_min: None,
            grid_hz_max: None,
        }
    }

    /// Up sample at the start (SoC 81), `loads.len()` down samples, then an up
    /// sample after the end; the outage ends at the last down sample.
    fn outage(loads: &[(f32, f32)]) -> (Vec<Sample>, i64) {
        let mut v = vec![s(START_S, true, 900.0, 0.0, 81)];
        let socs = [80u8, 70, 60, 42];
        for (i, &(load, pv)) in loads.iter().enumerate() {
            v.push(s(START_S + 30 * (i as i64 + 1), false, load, pv, socs[i.min(3)]));
        }
        let end_s = START_S + 30 * loads.len() as i64;
        v.push(s(end_s + 30, true, 900.0, 0.0, 42));
        (v, end_s * 1000)
    }

    fn line(text: &str, prefix: &str) -> Option<String> {
        text.lines().find(|l| l.starts_with(prefix)).map(String::from)
    }

    #[test]
    fn summarise_battery_only() {
        let (v, end_ms) = outage(&[(1000.0, 0.0), (2000.0, 0.0), (500.0, 0.0), (500.0, 0.0)]);
        let o = summarise(&v, START_MS, end_ms).unwrap();
        assert_eq!(o.soc_start, Some(81));
        assert_eq!(o.soc_end, 42);
        assert_eq!(o.load_max_w, 2000.0);
        assert_eq!(o.load_min_w, 500.0);
        assert_eq!(o.load_avg_w, 1000.0);
        assert!((o.load_kwh - 4000.0 * 30.0 / 3_600_000.0).abs() < 1e-9);
        assert_eq!(o.solar_kwh, 0.0);
        assert_eq!(o.coverage, 1.0);
        let t = summary_text(&o, START_MS, end_ms);
        assert_eq!(line(&t, "⚡").as_deref(), Some("⚡ Battery only (0.03 kWh)"), "{t}");
        assert_eq!(
            line(&t, "🏠").as_deref(),
            Some("🏠 Home avg 1.00 kW · peak 2.00 kW · low 500 W · 0.03 kWh"),
            "{t}"
        );
    }

    #[test]
    fn summarise_mixed() {
        let (v, end_ms) = outage(&[(1000.0, 250.0); 4]);
        let t = summary_text(&summarise(&v, START_MS, end_ms).unwrap(), START_MS, end_ms);
        let mix = line(&t, "⚡").unwrap();
        assert!(mix.starts_with("⚡ Battery 75% (") && mix.contains(" · Solar 25% ("), "{mix}");
    }

    #[test]
    fn solar_exceeding_load_is_solar_only_with_surplus() {
        let (v, end_ms) = outage(&[(500.0, 3000.0); 4]);
        let o = summarise(&v, START_MS, end_ms).unwrap();
        assert_eq!(o.battery_kwh, 0.0);
        let t = summary_text(&o, START_MS, end_ms);
        assert!(line(&t, "⚡").unwrap().starts_with("⚡ Solar only ("), "{t}");
        assert_eq!(line(&t, "☀️").as_deref(), Some("☀️ Solar surplus 0.08 kWh (to the battery)"), "{t}");
    }

    #[test]
    fn small_surplus_is_not_mentioned() {
        let (v, end_ms) = outage(&[(500.0, 1500.0); 4]);
        let t = summary_text(&summarise(&v, START_MS, end_ms).unwrap(), START_MS, end_ms);
        assert!(line(&t, "☀️").is_none(), "{t}");
    }

    /// A window boundary (`START_S` itself is 10 s past one).
    const B: i64 = START_S + 20;

    #[test]
    fn short_outage_is_not_partial() {
        // Out B+5 → B+75: down samples at B+30 and B+60, and the window
        // holding the restore (B+90) already reads connected.
        let v = vec![
            s(B, true, 900.0, 0.0, 99),
            s(B + 30, false, 960.0, 0.0, 99),
            s(B + 60, false, 970.0, 0.0, 99),
            s(B + 90, true, 900.0, 0.0, 99),
        ];
        let (start_ms, end_ms) = ((B + 5) * 1000, (B + 75) * 1000);
        let o = summarise(&v, start_ms, end_ms).unwrap();
        assert_eq!(o.coverage, 1.0);
        assert!(!summary_text(&o, start_ms, end_ms).contains("partial"));
        // Released before the restore's window is stored: still complete.
        let o = summarise(&v[..3], start_ms, end_ms).unwrap();
        assert_eq!(o.coverage, 1.0);
    }

    #[test]
    fn monitor_gap_marks_partial() {
        // Out B+5 → B+305 but the monitor stored nothing from B+60 to the restore.
        let v = vec![
            s(B, true, 900.0, 0.0, 99),
            s(B + 30, false, 1000.0, 0.0, 99),
            s(B + 60, false, 1000.0, 0.0, 98),
            s(B + 330, true, 900.0, 0.0, 90),
        ];
        let (start_ms, end_ms) = ((B + 5) * 1000, (B + 305) * 1000);
        let o = summarise(&v, start_ms, end_ms).unwrap();
        // Windows B+30..=B+300 (10) plus the restore's: 3 of 11 stored.
        assert!((o.coverage - 3.0 / 11.0).abs() < 1e-9, "{}", o.coverage);
        let t = summary_text(&o, start_ms, end_ms);
        assert_eq!(t.lines().last(), Some("(partial data: 27% of readings)"), "{t}");
    }

    #[test]
    fn one_missing_window_in_a_long_outage_is_not_noted() {
        // 1 of 60 windows missing (98%) stays under the note's threshold.
        let mut v = vec![s(B, true, 900.0, 0.0, 99)];
        v.extend((1..=60).filter(|&i| i != 30).map(|i| s(B + 30 * i, false, 1000.0, 0.0, 90)));
        v.push(s(B + 30 * 61, true, 900.0, 0.0, 80));
        let (start_ms, end_ms) = ((B + 5) * 1000, (B + 30 * 60 + 5) * 1000);
        let t = summary_text(&summarise(&v, start_ms, end_ms).unwrap(), start_ms, end_ms);
        assert!(!t.contains("partial"), "{t}");
    }

    #[test]
    fn zero_load_has_no_mix_line() {
        let (v, end_ms) = outage(&[(0.0, 0.0); 4]);
        let t = summary_text(&summarise(&v, START_MS, end_ms).unwrap(), START_MS, end_ms);
        assert!(line(&t, "⚡").is_none(), "{t}");
    }

    fn restored(end_ms: i64) -> Event {
        Event {
            id: None,
            ts_ms: end_ms + 5000,
            kind: EventKind::GridRestored,
            message: "✅ Grid restored after 2m".into(),
            data: json!({ "outage_s": (end_ms - START_MS) / 1000, "start_ms": START_MS, "end_ms": end_ms }),
        }
    }

    #[test]
    fn no_down_samples_is_none_and_event_unchanged() {
        let v = vec![s(START_S, true, 900.0, 0.0, 81), s(START_S + 30, true, 900.0, 0.0, 81)];
        let end_ms = START_MS + 5000;
        assert!(summarise(&v, START_MS, end_ms).is_none());
        let mut e = restored(end_ms);
        let before = e.clone();
        enrich_restored(&mut e, &v);
        assert_eq!(e, before);
    }

    #[test]
    fn text_first_lines() {
        let (v, end_ms) = outage(&[(1000.0, 0.0), (2000.0, 0.0), (500.0, 0.0), (500.0, 0.0)]);
        let t = summary_text(&summarise(&v, START_MS, end_ms).unwrap(), START_MS, end_ms);
        let mut lines = t.lines();
        assert_eq!(lines.next().unwrap(), format!("🕒 {} → {} (2m)", local_hhmm(START_MS), local_hhmm(end_ms)));
        assert_eq!(lines.next().unwrap(), "🔋 Battery 81% → 42%");
    }

    #[test]
    fn across_midnight_shows_dates() {
        let start = Local.with_ymd_and_hms(2026, 11, 16, 23, 50, 0).unwrap().timestamp();
        let end = Local.with_ymd_and_hms(2026, 11, 17, 0, 20, 0).unwrap().timestamp();
        let v = vec![s(start, true, 900.0, 0.0, 81), s(start + 30, false, 900.0, 0.0, 80)];
        let o = summarise(&v, start * 1000, end * 1000).unwrap();
        let first = summary_text(&o, start * 1000, end * 1000).lines().next().unwrap().to_string();
        assert_eq!(first, "🕒 16 Nov 23:50 → 17 Nov 00:20 (30m)");
    }

    fn restart_restored(end_ms: i64, base: &str) -> Event {
        let mut e = restored(end_ms);
        e.data["restart"] = json!(true);
        e.data["end_known"] = json!(false);
        e.data["text"] = json!(base);
        e
    }

    #[test]
    fn restart_unknown_end_swaps_first_line() {
        let (v, end_ms) = outage(&[(1000.0, 0.0); 4]);
        let base = "🕒 Out since 18:02 · back by 21:40 (monitor offline 19:15–21:40, exact time unknown)";
        let mut e = restart_restored(end_ms, base);
        enrich_restored(&mut e, &v);
        let t = e.data["text"].as_str().unwrap();
        let mut lines = t.lines();
        assert_eq!(lines.next(), Some(base));
        assert_eq!(lines.next(), Some("🔋 Battery 81% → 42% (last reading before the monitor went offline)"));
        assert!(t.contains("🏠 Home avg"), "{t}");
    }

    #[test]
    fn restart_restore_without_samples_keeps_base_text() {
        let base = "🕒 Out since 18:02 · back by 21:40 (exact time unknown)";
        let mut e = restart_restored(START_MS + 120_000, base);
        enrich_restored(&mut e, &[]);
        assert_eq!(e.data["text"], base);
    }

    #[test]
    fn restart_known_end_uses_the_normal_summary() {
        let (v, end_ms) = outage(&[(1000.0, 0.0); 4]);
        let mut e = restart_restored(end_ms, "🕒 Out 18:02 → 18:04 (2m)");
        e.data["end_known"] = json!(true);
        enrich_restored(&mut e, &v);
        let t = e.data["text"].as_str().unwrap();
        assert_eq!(t.lines().nth(1), Some("🔋 Battery 81% → 42%"), "{t}");
    }

    #[test]
    fn restart_known_end_keeps_dated_first_line() {
        let (v, end_ms) = outage(&[(1000.0, 0.0); 4]);
        let base = "🕒 Out 15 Nov 18:00 → 15 Nov 18:02 (2m)";
        let mut e = restart_restored(end_ms, base);
        e.data["end_known"] = json!(true);
        enrich_restored(&mut e, &v);
        assert_eq!(e.data["text"].as_str().unwrap().lines().next(), Some(base));
    }

    #[test]
    fn enrich_fills_data() {
        let (v, end_ms) = outage(&[(1000.0, 0.0); 4]);
        let mut e = restored(end_ms);
        enrich_restored(&mut e, &v);
        assert_eq!(e.data["soc_start"], 81);
        assert_eq!(e.data["soc_end"], 42);
        assert_eq!(e.data["outage_s"], 120);
        assert!(e.data["text"].as_str().unwrap().starts_with("🕒"));
        assert!(e.data["load_kwh"].is_number());
    }
}

//! The meter estimate: the meter-to-inverter factor, import rates, the
//! balance estimate now and over time, and when it reaches the floor.
//!
//! The estimate is never optimistic: import is scaled by `Factor::scale`
//! (never below 1) and gaps widen only the low side.

use chrono::{DateTime, Local, Timelike};
use serde::{Serialize, Serializer};

use crate::aggregate::Sample;
use crate::energy::Day;
use crate::meter::ledger::{Interval, Ledger, Profile, used_between};
use crate::meter::{
    BYPASS_COUNT, BYPASS_RATIO, Entry, EntryKind, FACTOR_MIN_IMPORT_KWH, FACTOR_PAIRS, FLOOR_DAYS,
    FLOOR_ROUND_KWH, GAP_S, Label, MIN_HISTORY_DAYS, MeterSettings, TYPICAL_DAYS, UNDER_RATIO,
    WORST_DAYS,
};
use crate::reports::local_midnights;

const DAY_MS: f64 = 86_400_000.0;

/// How the meter's count compares with the inverter's import.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Factor {
    /// Import-weighted mean of meter kWh / inverter kWh; `None` without usable intervals.
    pub value: Option<f64>,
    /// The ratio of each interval used, oldest first.
    pub ratios: Vec<f64>,
    /// Enough intervals counted well above the inverter (likely load bypassing it).
    pub bypass: bool,
    /// The meter counts noticeably less than the inverter.
    pub under: bool,
}

impl Factor {
    /// What import is multiplied by: the factor, but never below 1.
    pub fn scale(&self) -> f64 {
        self.value.unwrap_or(1.0).max(1.0)
    }
}

/// The factor over the last `FACTOR_PAIRS` intervals that are not unrecorded
/// top-ups, have no gap and imported at least `FACTOR_MIN_IMPORT_KWH`.
pub fn factor(intervals: &[Interval]) -> Factor {
    let usable: Vec<&Interval> = intervals
        .iter()
        .filter(|i| i.label != Label::UnrecordedTopup && !i.gap && i.inverter_kwh >= FACTOR_MIN_IMPORT_KWH)
        .collect();
    let last = &usable[usable.len().saturating_sub(FACTOR_PAIRS)..];
    let ratios: Vec<f64> = last.iter().map(|i| i.meter_kwh / i.inverter_kwh).collect();
    let import: f64 = last.iter().map(|i| i.inverter_kwh).sum();
    let value = (!last.is_empty()).then(|| last.iter().map(|i| i.meter_kwh).sum::<f64>() / import);
    Factor {
        bypass: ratios.iter().filter(|&&r| r > BYPASS_RATIO).count() >= BYPASS_COUNT,
        under: value.is_some_and(|v| v < UNDER_RATIO),
        value,
        ratios,
    }
}

/// Daily rates (kWh), already multiplied by the scale they were asked for.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Rates {
    pub typical_kwh_day: f64,
    pub worst_kwh_day: f64,
    /// Full days the rates came from (all days given, for the fallback).
    pub days: usize,
}

/// Typical: mean import of the last `TYPICAL_DAYS` full days; worst: the
/// highest load of the last `WORST_DAYS`, but never below typical. A full day has ended before today's
/// local midnight and has at least half its samples. With fewer than
/// `MIN_HISTORY_DAYS` full days both are the typical daily load instead.
pub fn rates(days: &[Day], scale: f64) -> Option<Rates> {
    let today = local_midnights(Local::now().date_naive(), 0)[0];
    let full: Vec<&Day> = days.iter().filter(|d| d.end <= today && d.coverage >= 0.5).collect();
    if full.len() < MIN_HISTORY_DAYS {
        let kwh = crate::outlook::typical_load(days).iter().flatten().sum::<f64>() / 1000.0;
        let r = Rates { typical_kwh_day: kwh * scale, worst_kwh_day: kwh * scale, days: days.len() };
        return (kwh > 0.0).then_some(r);
    }
    let typical = &full[full.len().saturating_sub(TYPICAL_DAYS)..];
    let worst = &full[full.len().saturating_sub(WORST_DAYS)..];
    let mean = typical.iter().map(|d| d.totals.import).sum::<f64>() / typical.len() as f64;
    // Import can exceed the load (charging from the grid): the worst case is
    // never below the typical rate.
    let max = worst.iter().map(|d| d.totals.load).fold(mean, f64::max);
    Some(Rates { typical_kwh_day: mean * scale, worst_kwh_day: max * scale, days: full.len() })
}

fn local(ts: i64) -> DateTime<Local> {
    DateTime::from_timestamp(ts, 0).unwrap_or_default().with_timezone(&Local)
}

/// The gap-fill profile: mean hourly import by local clock hour over the
/// last `TYPICAL_DAYS` days, and `worst_kwh_day` spread evenly.
pub fn profile(days: &[Day], worst_kwh_day: f64) -> Profile {
    let mut sum = [0.0; 24];
    let mut n = [0u32; 24];
    for d in &days[days.len().saturating_sub(TYPICAL_DAYS)..] {
        for (i, w) in d.import_hourly.iter().enumerate() {
            if let Some(w) = w {
                let h = local(d.start + i as i64 * 3600).hour() as usize;
                sum[h] += w;
                n[h] += 1;
            }
        }
    }
    let typical_w = std::array::from_fn(|h| if n[h] > 0 { sum[h] / n[h] as f64 } else { 0.0 });
    Profile { typical_w, worst_w: worst_kwh_day * 1000.0 / 24.0 }
}

/// `FLOOR_DAYS` of worst-case use, rounded up to `FLOOR_ROUND_KWH`.
pub fn default_floor(worst_kwh_day: f64) -> f64 {
    (FLOOR_DAYS * worst_kwh_day / FLOOR_ROUND_KWH).ceil() * FLOOR_ROUND_KWH
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Estimate {
    pub ts_ms: i64,
    /// Balance with import scaled by the factor, gaps filled typically.
    pub mid: f64,
    /// `mid` with every gap at the worst-case rate.
    pub low: f64,
    /// Balance with raw import (factor 1).
    pub high: f64,
    /// The last sample's time, when it is more than `GAP_S` old.
    pub stale_since_ms: Option<i64>,
}

fn secs(ms: i64) -> i64 {
    ms.div_euclid(1000)
}

/// The balance now, from the latest anchor. `None` without an anchor.
pub fn estimate(l: &Ledger, samples: &[Sample], p: &Profile, scale: f64, now_ms: i64) -> Option<Estimate> {
    let (anchor_ms, bal) = l.anchor?;
    let u = used_between(samples, secs(anchor_ms), secs(now_ms), p);
    let start = bal + l.loaded_since_anchor;
    let mid = start - u.kwh * scale;
    let stale_since_ms = samples.last().filter(|s| secs(now_ms) - s.ts > GAP_S).map(|s| s.ts * 1000);
    Some(Estimate { ts_ms: now_ms, mid, low: mid - u.widen_kwh * scale, high: start - u.kwh, stale_since_ms })
}

/// Import from `from_s` to successive later times, in time linear in the
/// samples. Splitting `used_between` at a sample's own time is exact (no gap
/// straddles it), so the stretch up to the last sample is summed once.
struct Running<'a> {
    samples: &'a [Sample],
    p: &'a Profile,
    /// Where `kwh` and `widen` reach: `from_s` or a sample's time.
    upto_s: i64,
    kwh: f64,
    widen: f64,
}

impl<'a> Running<'a> {
    fn new(samples: &'a [Sample], p: &'a Profile, from_s: i64) -> Self {
        Running { samples, p, upto_s: from_s, kwh: 0.0, widen: 0.0 }
    }

    /// `(kwh, widen_kwh)` of `used_between(from_s, t_s)`; `t_s` never decreases.
    fn to(&mut self, t_s: i64) -> (f64, f64) {
        let k = self.samples.partition_point(|s| s.ts <= t_s);
        if let Some(last) = k.checked_sub(1).map(|i| self.samples[i].ts)
            && last > self.upto_s
        {
            let u = used_between(self.samples, self.upto_s, last, self.p);
            self.kwh += u.kwh;
            self.widen += u.widen_kwh;
            self.upto_s = last;
        }
        let tail = used_between(self.samples, self.upto_s, t_s, self.p);
        (self.kwh + tail.kwh, self.widen + tail.widen_kwh)
    }
}

/// The next top of a local hour strictly after `t`.
fn next_hour(t: i64) -> i64 {
    let l = local(t);
    t - (l.minute() * 60 + l.second()) as i64 + 3600
}

/// `[ts_ms, mid, low]` from the first anchor to now: hourly on the local
/// hour, two points at each anchor (the estimate just before it, then its
/// balance) and a last point at now.
pub fn series(
    l: &Ledger,
    entries: &[Entry],
    samples: &[Sample],
    p: &Profile,
    scale: f64,
    now_ms: i64,
) -> Vec<[f64; 3]> {
    if l.anchor.is_none() {
        return Vec::new();
    }
    let mut sorted: Vec<&Entry> = entries.iter().collect();
    sorted.sort_by_key(|e| (e.ts_ms, e.id));

    let mut out = Vec::new();
    // The current anchor `(ts_ms, balance)` and top-ups without a balance since it.
    let mut anchor: Option<(i64, f64)> = None;
    let mut loaded: Vec<(i64, f64)> = Vec::new();
    let point = |run: &mut Running, t_ms: i64, start: f64| {
        let (kwh, widen) = run.to(secs(t_ms));
        let mid = start - kwh * scale;
        [t_ms as f64, mid, mid - widen * scale]
    };
    // Hourly points in `(from_ms, to_ms)`, then one at `to_ms` itself.
    let segment = |out: &mut Vec<[f64; 3]>, (from_ms, bal): (i64, f64), loaded: &[(i64, f64)], to_ms: i64| {
        let mut run = Running::new(samples, p, secs(from_ms));
        let mut t = next_hour(secs(from_ms));
        while t * 1000 < to_ms {
            let since: f64 = loaded.iter().filter(|&&(ts, _)| ts <= t * 1000).map(|&(_, k)| k).sum();
            out.push(point(&mut run, t * 1000, bal + since));
            t = next_hour(t);
        }
        let all: f64 = loaded.iter().map(|&(_, k)| k).sum();
        out.push(point(&mut run, to_ms, bal + all));
    };

    for e in sorted {
        let own_loaded = match e.kind {
            EntryKind::Topup => e.loaded_kwh.unwrap_or(0.0),
            EntryKind::Reading => 0.0,
        };
        let Some(balance) = e.balance_kwh else {
            loaded.push((e.ts_ms, own_loaded));
            continue;
        };
        if let Some(a) = anchor {
            segment(&mut out, a, &loaded, e.ts_ms);
        }
        out.push([e.ts_ms as f64, balance, balance]);
        anchor = Some((e.ts_ms, balance));
        loaded.clear();
    }
    if let Some(a) = anchor
        && now_ms > a.0
    {
        segment(&mut out, a, &loaded, now_ms);
    }
    out
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Forecast {
    pub floor_kwh: f64,
    /// The floor is the default (no floor set).
    pub floor_default: bool,
    /// Days until `mid` reaches the floor at the typical rate (negative: below it).
    /// Infinite without use; serialized as `null` then.
    #[serde(serialize_with = "finite_or_null")]
    pub typical_days: f64,
    /// Days until `low` reaches the floor at the worst rate (negative: below it).
    #[serde(serialize_with = "finite_or_null")]
    pub pess_days: f64,
    /// `i64::MAX` when never reached; serialized as `null` then.
    #[serde(serialize_with = "ms_or_null")]
    pub typical_at_ms: i64,
    #[serde(serialize_with = "ms_or_null")]
    pub pess_at_ms: i64,
}

fn finite_or_null<S: Serializer>(v: &f64, s: S) -> Result<S::Ok, S::Error> {
    if v.is_finite() { s.serialize_f64(*v) } else { s.serialize_none() }
}

fn ms_or_null<S: Serializer>(v: &i64, s: S) -> Result<S::Ok, S::Error> {
    if *v == i64::MAX { s.serialize_none() } else { s.serialize_i64(*v) }
}

/// Days from `bal` down to `floor` at `rate` per day. Without any use the
/// floor is never reached (or already passed).
fn days_to(bal: f64, floor: f64, rate: f64) -> f64 {
    if rate > 0.0 {
        (bal - floor) / rate
    } else if bal >= floor {
        f64::INFINITY
    } else {
        f64::NEG_INFINITY
    }
}

/// When the estimate reaches the floor, typically and pessimistically.
pub fn forecast(e: &Estimate, r: &Rates, s: &MeterSettings) -> Forecast {
    let floor_kwh = s.floor_kwh.unwrap_or_else(|| default_floor(r.worst_kwh_day));
    let typical_days = days_to(e.mid, floor_kwh, r.typical_kwh_day);
    let pess_days = days_to(e.low, floor_kwh, r.worst_kwh_day);
    // `as` saturates, so an infinite wait is i64::MAX.
    let at = |d: f64| e.ts_ms.saturating_add((d.max(0.0) * DAY_MS) as i64);
    Forecast {
        floor_kwh,
        floor_default: s.floor_kwh.is_none(),
        typical_days,
        pess_days,
        typical_at_ms: at(typical_days),
        pess_at_ms: at(pess_days),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::aggregate::Sample;
    use crate::energy::{Counters, Day};
    use crate::meter::ledger::{Interval, Profile, build};
    use crate::meter::{Entry, EntryKind, Label, MeterSettings};
    use chrono::{Local, NaiveDate, TimeZone};

    const EPS: f64 = 1e-6;

    /// Unix seconds of a local wall-clock time in January 2026 (no DST change anywhere).
    fn at(day: u32, h: u32, m: u32, s: u32) -> i64 {
        let t = NaiveDate::from_ymd_opt(2026, 1, day).unwrap().and_hms_opt(h, m, s).unwrap();
        Local.from_local_datetime(&t).earliest().unwrap().timestamp()
    }

    fn sample(ts: i64, counter: f32) -> Sample {
        Sample {
            ts, n: 30, pv1_w: 0.0, pv2_w: 0.0, pv_w: 0.0, load_w: 0.0, grid_w: 0.0,
            battery_w: 0.0, inverter_w: 0.0, soc: 50, battery_v: 52.0, battery_temp_c: 25.0,
            grid_v: 230.0, grid_hz: 50.0, grid_connected: true, inverter_state: 2,
            dc_temp_c: 30.0, radiator_temp_c: 30.0, fault_bits: 0, day_pv_kwh: 0.0,
            day_load_kwh: 0.0, day_grid_import_kwh: counter, day_grid_export_kwh: 0.0,
            day_battery_charge_kwh: 0.0, day_battery_discharge_kwh: 0.0,
            grid_v_min: None, grid_v_max: None, grid_hz_min: None, grid_hz_max: None,
        }
    }

    /// 30 s samples from `from` to `to` (both included), the counter rising
    /// linearly from `c0` to `c1`.
    fn ramp(from: i64, to: i64, c0: f32, c1: f32) -> Vec<Sample> {
        let n = (to - from) / 30;
        (0..=n)
            .map(|k| sample(from + k * 30, (c0 as f64 + (c1 - c0) as f64 * k as f64 / n as f64) as f32))
            .collect()
    }

    fn flat(typical: f64, worst: f64) -> Profile {
        Profile { typical_w: [typical; 24], worst_w: worst }
    }

    fn reading(id: i64, ts_s: i64, balance: f64) -> Entry {
        Entry {
            id, ts_ms: ts_s * 1000, kind: EntryKind::Reading, balance_kwh: Some(balance),
            loaded_kwh: None, amount_rand: None, voucher_id: None, photo: None, note: None,
            label: None, created_ms: ts_s * 1000, role: "admin".into(),
        }
    }

    fn interval(inverter: f64, meter: f64) -> Interval {
        Interval {
            from_ms: 0, to_ms: 1, inverter_kwh: inverter, meter_kwh: meter, loaded_kwh: 0.0,
            gap: false, label: Label::Match, to_entry: 1,
        }
    }

    /// A full day `n` days before the 20th of January 2026.
    fn day(back: i64, load: f64, import: f64) -> Day {
        let start = at(20, 0, 0, 0) - back * 86_400;
        Day {
            start,
            end: start + 86_400,
            coverage: 1.0,
            totals: Counters { load, import, ..Default::default() },
            load_hourly: vec![Some(load * 1000.0 / 24.0); 24],
            ..Default::default()
        }
    }

    fn estimate_at(mid: f64, low: f64) -> Estimate {
        Estimate { ts_ms: 1_000_000, mid, low, high: mid, stale_since_ms: None }
    }

    #[test]
    fn factor_weighted_and_bypass() {
        let v: Vec<Interval> =
            [1.10, 1.08, 1.06, 1.00, 0.98].iter().map(|r| interval(40.0, 40.0 * r)).collect();
        let f = factor(&v);
        assert!(f.bypass && !f.under, "{f:?}");
        assert!((f.value.unwrap() - 1.044).abs() < EPS, "{f:?}");
        assert_eq!(f.ratios.len(), 5);
        assert!((f.scale() - 1.044).abs() < EPS);
    }

    #[test]
    fn factor_is_import_weighted_over_last_pairs() {
        // The oldest of six (ratio 2.0) is dropped: 246 metered over 240 imported.
        let v = vec![
            interval(40.0, 80.0),
            interval(30.0, 36.0),
            interval(90.0, 90.0),
            interval(40.0, 40.0),
            interval(40.0, 40.0),
            interval(40.0, 40.0),
        ];
        let f = factor(&v);
        assert_eq!(f.ratios.len(), 5);
        assert!((f.value.unwrap() - 246.0 / 240.0).abs() < EPS, "{f:?}");
        assert!(!f.bypass);
    }

    #[test]
    fn unrecorded_topup_excluded_from_factor() {
        let mut odd = interval(40.0, 120.0);
        odd.label = Label::UnrecordedTopup;
        let f = factor(&[interval(40.0, 40.0), odd]);
        assert_eq!(f.ratios, vec![1.0]);
        assert!((f.value.unwrap() - 1.0).abs() < EPS);
    }

    #[test]
    fn small_or_gap_intervals_ignored() {
        let mut g = interval(40.0, 44.0);
        g.gap = true;
        let f = factor(&[interval(10.0, 12.0), g]);
        assert_eq!(f.value, None);
        assert!(f.ratios.is_empty() && !f.bypass && !f.under);
        assert_eq!(f.scale(), 1.0);
    }

    #[test]
    fn under_when_meter_counts_less() {
        let f = factor(&[interval(40.0, 36.0)]);
        assert!(f.under && !f.bypass, "{f:?}");
    }

    #[test]
    fn rates_from_days() {
        let mut v: Vec<Day> = (1..=30).rev().map(|b| day(b, 30.0, 10.0)).collect();
        v[5].totals.load = 36.0;
        for d in v.iter_mut().rev().take(14) {
            d.totals.import = 24.0;
        }
        let r = rates(&v, 1.0).unwrap();
        assert!((r.typical_kwh_day - 24.0).abs() < EPS, "{r:?}");
        assert!((r.worst_kwh_day - 36.0).abs() < EPS, "{r:?}");
        assert_eq!(r.days, 30);
        let r = rates(&v, 1.1).unwrap();
        assert!((r.typical_kwh_day - 26.4).abs() < EPS && (r.worst_kwh_day - 39.6).abs() < EPS);
    }

    #[test]
    fn worst_rate_never_below_typical() {
        // Import above the home load (charging the battery from the grid):
        // the worst case is at least the typical rate.
        let v: Vec<Day> = (1..=10).rev().map(|b| day(b, 10.0, 25.0)).collect();
        let r = rates(&v, 1.2).unwrap();
        assert!((r.typical_kwh_day - 30.0).abs() < EPS, "{r:?}");
        assert!((r.worst_kwh_day - 30.0).abs() < EPS, "{r:?}");
    }

    #[test]
    fn low_never_above_mid_with_night_import() {
        // A gap over hours whose typical import beats the flat worst rate.
        let mut p = flat(0.0, 1000.0);
        p.typical_w[22] = 3000.0;
        p.typical_w[23] = 3000.0;
        let v = vec![sample(at(16, 22, 0, 0), 9.0), sample(at(17, 6, 0, 0), 1.5)];
        let l = build(&[reading(1, at(16, 21, 59, 0), 170.0)], &v, &p);
        let e = estimate(&l, &v, &p, 1.0, at(17, 6, 0, 0) * 1000).unwrap();
        assert!(e.low <= e.mid, "{e:?}");
    }

    #[test]
    fn rates_skip_thin_and_unfinished_days() {
        let mut v: Vec<Day> = (1..=5).rev().map(|b| day(b, 30.0, 20.0)).collect();
        let mut thin = day(0, 90.0, 90.0);
        thin.coverage = 0.4;
        v.insert(2, thin);
        // Today: not finished, so not a full day.
        let start = crate::reports::local_midnights(Local::now().date_naive(), 0)[0];
        v.push(Day { start, end: start + 86_400, coverage: 1.0, totals: Counters { load: 99.0, import: 99.0, ..Default::default() }, ..Default::default() });
        let r = rates(&v, 1.0).unwrap();
        assert_eq!(r.days, 5);
        assert!((r.typical_kwh_day - 20.0).abs() < EPS && (r.worst_kwh_day - 30.0).abs() < EPS, "{r:?}");
    }

    #[test]
    fn rates_fallback_under_three_days() {
        let v = vec![day(2, 24.0, 5.0), day(1, 48.0, 5.0)];
        let want: f64 = crate::outlook::typical_load(&v).iter().flatten().sum::<f64>() / 1000.0;
        assert!(want > 0.0);
        let r = rates(&v, 1.0).unwrap();
        assert!((r.typical_kwh_day - want).abs() < EPS && (r.worst_kwh_day - want).abs() < EPS, "{r:?}");
        assert_eq!(r.days, 2);
        assert_eq!(rates(&[], 1.0), None);
    }

    #[test]
    fn profile_means_by_local_hour() {
        let mut a = day(2, 0.0, 0.0);
        let mut b = day(1, 0.0, 0.0);
        a.import_hourly = (0..24).map(|h| Some(h as f64 * 100.0)).collect();
        b.import_hourly = (0..24).map(|h| if h == 3 { None } else { Some(h as f64 * 100.0 + 50.0) }).collect();
        let p = profile(&[a, b], 36.0);
        assert!((p.typical_w[0] - 25.0).abs() < EPS, "{p:?}");
        assert!((p.typical_w[3] - 300.0).abs() < EPS, "{p:?}");
        assert!((p.typical_w[23] - 2325.0).abs() < EPS, "{p:?}");
        assert!((p.worst_w - 1500.0).abs() < EPS);
        assert_eq!(profile(&[], 24.0).typical_w, [0.0; 24]);
    }

    #[test]
    fn default_floor_rounds_up() {
        assert_eq!(default_floor(35.0), 105.0);
        assert_eq!(default_floor(35.1), 110.0);
    }

    #[test]
    fn scale_never_below_one() {
        let f = factor(&[interval(40.0, 36.0)]);
        assert!((f.value.unwrap() - 0.9).abs() < EPS);
        let (t0, t1) = (at(16, 1, 0, 0), at(16, 21, 0, 0));
        let v = ramp(t0, t1, 0.0, 20.0);
        let p = flat(1000.0, 2000.0);
        let l = build(&[reading(1, t0, 170.0)], &v, &p);
        let e = estimate(&l, &v, &p, f.scale(), t1 * 1000).unwrap();
        assert!((e.mid - 150.0).abs() < EPS && (e.low - 150.0).abs() < EPS, "{e:?}");
        assert_eq!(e.stale_since_ms, None);
    }

    #[test]
    fn estimate_scales_and_widens_low_only() {
        // 20 kWh counted, then 3 h with no samples: 3 kWh typical, 6 kWh worst.
        let (t0, t1) = (at(16, 1, 0, 0), at(16, 9, 0, 0));
        let v = ramp(t0, t1, 0.0, 20.0);
        let p = flat(1000.0, 2000.0);
        let mut topup = reading(2, at(16, 10, 0, 0), 0.0);
        topup.kind = EntryKind::Topup;
        topup.balance_kwh = None;
        topup.loaded_kwh = Some(50.0);
        let l = build(&[reading(1, t0, 170.0), topup], &v, &p);
        let now = at(16, 12, 0, 0);
        let e = estimate(&l, &v, &p, 1.1, now * 1000).unwrap();
        assert_eq!(e.ts_ms, now * 1000);
        assert!((e.high - (220.0 - 23.0)).abs() < 1e-4, "{e:?}");
        assert!((e.mid - (220.0 - 23.0 * 1.1)).abs() < 1e-4, "{e:?}");
        assert!((e.low - (e.mid - 3.0 * 1.1)).abs() < 1e-4, "{e:?}");
        assert_eq!(e.stale_since_ms, Some(t1 * 1000));
        assert_eq!(estimate(&build(&[], &v, &p), &v, &p, 1.0, now * 1000), None);
    }

    #[test]
    fn forecast_owner_numbers() {
        let r = Rates { typical_kwh_day: 24.0, worst_kwh_day: 35.0, days: 30 };
        let e = estimate_at(300.0, 290.0);
        let f = forecast(&e, &r, &MeterSettings::default());
        assert!(f.floor_default && (f.floor_kwh - 105.0).abs() < EPS, "{f:?}");
        assert!((f.typical_days - 8.125).abs() < EPS, "{f:?}");
        assert!((f.pess_days - 185.0 / 35.0).abs() < EPS, "{f:?}");
        assert_eq!(f.typical_at_ms, e.ts_ms + (8.125 * 86_400_000.0) as i64);
        assert_eq!(f.pess_at_ms, e.ts_ms + (185.0 / 35.0 * 86_400_000.0) as i64);
    }

    #[test]
    fn forecast_set_floor_and_below_floor() {
        let r = Rates { typical_kwh_day: 24.0, worst_kwh_day: 35.0, days: 30 };
        let s = MeterSettings { floor_kwh: Some(50.0), ..Default::default() };
        let e = estimate_at(40.0, 30.0);
        let f = forecast(&e, &r, &s);
        assert!(!f.floor_default && f.floor_kwh == 50.0);
        assert!(f.typical_days < 0.0 && f.pess_days < 0.0, "{f:?}");
        assert_eq!((f.typical_at_ms, f.pess_at_ms), (e.ts_ms, e.ts_ms));
    }

    #[test]
    fn forecast_without_import_never_reaches_floor() {
        let r = Rates { typical_kwh_day: 0.0, worst_kwh_day: 35.0, days: 30 };
        let f = forecast(&estimate_at(300.0, 290.0), &r, &MeterSettings::default());
        assert_eq!(f.typical_days, f64::INFINITY);
        assert_eq!(f.typical_at_ms, i64::MAX);
    }

    #[test]
    fn series_has_reset_jump() {
        let (t0, t1) = (at(16, 1, 0, 0), at(16, 21, 0, 0));
        let v = ramp(t0, t1, 0.0, 20.0);
        let p = flat(1000.0, 2000.0);
        let e = [reading(1, t0, 170.0), reading(2, t1, 140.0)];
        let l = build(&e, &v, &p);
        let now = at(16, 22, 30, 0);
        let s = series(&l, &e, &v, &p, 1.0, now * 1000);
        let t1ms = (t1 * 1000) as f64;
        let i = s.iter().position(|q| q[0] == t1ms).expect("a point at t1");
        assert!((s[i][1] - 150.0).abs() < 1e-4, "{:?}", s[i]);
        assert_eq!(s[i + 1], [t1ms, 140.0, 140.0]);
        // Starts at the first anchor, hourly in between, ends at now.
        assert_eq!(s[0], [(t0 * 1000) as f64, 170.0, 170.0]);
        assert_eq!(s[1][0], (at(16, 2, 0, 0) * 1000) as f64);
        assert!((s[1][1] - 169.0).abs() < 1e-4, "{:?}", s[1]);
        assert_eq!(i, 20);
        let last = s.last().unwrap();
        let est = estimate(&l, &v, &p, 1.0, now * 1000).unwrap();
        assert_eq!(*last, [(now * 1000) as f64, est.mid, est.low]);
        assert_eq!(s[s.len() - 2][0], (at(16, 22, 0, 0) * 1000) as f64);
    }

    #[test]
    fn series_matches_estimate_through_gaps() {
        // Samples with a same-day gap and a midnight gap; every hourly point
        // must equal a single estimate from the anchor.
        let p = flat(800.0, 2000.0);
        let mut v = ramp(at(16, 6, 0, 0), at(16, 9, 0, 0), 0.0, 3.0);
        v.extend(ramp(at(16, 13, 10, 0), at(16, 20, 0, 0), 7.0, 12.0));
        v.extend(ramp(at(17, 5, 0, 0), at(17, 8, 0, 0), 2.0, 4.0));
        let e = [reading(1, at(16, 7, 30, 0), 200.0)];
        let l = build(&e, &v, &p);
        let now = at(17, 11, 0, 0);
        let s = series(&l, &e, &v, &p, 1.2, now * 1000);
        assert!(s.len() > 20);
        for q in &s[1..] {
            let est = estimate(&l, &v, &p, 1.2, q[0] as i64).unwrap();
            assert!((q[1] - est.mid).abs() < 1e-6 && (q[2] - est.low).abs() < 1e-6, "{q:?} {est:?}");
        }
    }
}

//! The meter ledger: grid import between times (with gap fill), and the
//! check of every anchor (an entry with a balance) against the previous one.

use chrono::{DateTime, Local, NaiveDate, Timelike};
use serde::Serialize;

use crate::aggregate::Sample;
use crate::meter::{Entry, EntryKind, GAP_S, Label, TOL_FRAC, TOL_KWH, TOPUP_FRAC, TOPUP_KWH};
use crate::reports::local_midnights;

/// Import rates used to fill gaps.
#[derive(Clone, Debug, PartialEq)]
pub struct Profile {
    /// Mean import (W) per local clock hour.
    pub typical_w: [f64; 24],
    /// Worst-case import (W): worst daily load kWh × 1000 / 24. A gap fill
    /// uses the typical rate instead in any hour where that is higher.
    pub worst_w: f64,
}

/// A stretch without samples (longer than `GAP_S`), in unix seconds.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Gap {
    pub from_s: i64,
    pub to_s: i64,
    /// Import added from the typical profile for the time the counter lost.
    pub filled_kwh: f64,
    /// Import at the worst-case rate over the same lost time.
    pub worst_kwh: f64,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Usage {
    /// Import, gap fills included.
    pub kwh: f64,
    /// How much more the gaps could have used: Σ (`worst_kwh` − `filled_kwh`),
    /// plus any fill taken back from a gap that straddles `from_s`.
    pub widen_kwh: f64,
    pub gaps: Vec<Gap>,
}

/// One anchor checked against the previous anchor (raw import, factor 1).
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Check {
    pub expected_kwh: f64,
    pub actual_kwh: f64,
    /// `actual_kwh − expected_kwh`.
    pub discrepancy_kwh: f64,
    pub import_kwh: f64,
    pub label: Label,
    /// The interval contained a gap.
    pub gap: bool,
}

/// The stretch between two consecutive anchors.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Interval {
    pub from_ms: i64,
    pub to_ms: i64,
    /// Import the inverter counted (gap fills included).
    pub inverter_kwh: f64,
    /// What the meter says was used: previous balance + loaded − balance.
    pub meter_kwh: f64,
    /// Everything loaded in the interval, the closing top-up's own load included.
    pub loaded_kwh: f64,
    pub gap: bool,
    pub label: Label,
    /// Id of the entry that closes the interval.
    pub to_entry: i64,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Ledger {
    /// Keyed by entry id; one per anchor after the first.
    pub checks: Vec<(i64, Check)>,
    pub intervals: Vec<Interval>,
    /// The latest anchor: `(ts_ms, balance)`; a top-up's balance is the one after loading.
    pub anchor: Option<(i64, f64)>,
    /// kWh of top-ups without a balance after the anchor.
    pub loaded_since_anchor: f64,
    /// Gaps from the first anchor up to the last sample.
    pub gaps: Vec<Gap>,
}

fn local(ts: i64) -> DateTime<Local> {
    DateTime::from_timestamp(ts, 0).unwrap_or_default().with_timezone(&Local)
}

/// Unix seconds of the local midnight starting `day`.
fn midnight(day: NaiveDate) -> i64 {
    local_midnights(day, 0)[0]
}

/// A gap over `[from, to)` whose whole time is filled from the profile:
/// the typical rate of each local clock hour (partial hours pro-rated), and
/// the worst-case rate, or the typical one where that is higher (import can
/// bunch up at night above the worst day's load spread flat), so the worst
/// case is never below the typical fill.
fn filled(from: i64, to: i64, p: &Profile) -> Gap {
    let (mut kwh, mut worst) = (0.0, 0.0);
    let mut t = from;
    while t < to {
        let l = local(t);
        let next = (t - (l.minute() * 60 + l.second()) as i64 + 3600).min(to);
        let typical_w = p.typical_w[l.hour() as usize];
        let kwh_per_w = (next - t) as f64 / 3_600_000.0;
        kwh += typical_w * kwh_per_w;
        worst += p.worst_w.max(typical_w) * kwh_per_w;
        t = next;
    }
    Gap { from_s: from, to_s: to, filled_kwh: kwh, worst_kwh: worst }
}

/// Grid import in `(from_s, to_s]` from the inverter's daily import counter.
///
/// `samples` are in ts order; the last one at or before `from_s` is the
/// baseline. A gap within one local date loses nothing (the counter kept
/// counting). A gap across local dates loses the import from the last sample
/// to the local midnight, which is filled from `p`; so is a stretch with no
/// sample at all (before the first sample with no baseline, or after the last
/// one until `to_s`). Fills never reach before `from_s`. When a gap straddles
/// `from_s`, what an earlier call ending at `from_s` filled for the same time
/// is taken off the counter's rise and added to `widen_kwh` instead.
pub fn used_between(samples: &[Sample], from_s: i64, to_s: i64, p: &Profile) -> Usage {
    let start = samples.partition_point(|s| s.ts <= from_s);
    let end = samples.partition_point(|s| s.ts <= to_s).max(start);
    let mut u = Usage::default();
    let add = |u: &mut Usage, g: Gap| {
        u.kwh += g.filled_kwh;
        u.widen_kwh += g.worst_kwh - g.filled_kwh;
        u.gaps.push(g);
    };
    let mut prev = start.checked_sub(1).map(|i| &samples[i]);
    for b in &samples[start..end] {
        match prev {
            None if b.ts - from_s > GAP_S => add(&mut u, filled(from_s, b.ts, p)),
            None => {}
            Some(a) => {
                let (before, now) = (a.day_grid_import_kwh as f64, b.day_grid_import_kwh as f64);
                let rise = if now >= before { now - before } else { now };
                if b.ts - a.ts <= GAP_S {
                    u.kwh += rise;
                    prev = Some(b);
                    continue;
                }
                let gap_from = a.ts.max(from_s);
                let b_midnight = midnight(local(b.ts).date_naive());
                let same_date = local(a.ts).date_naive() == local(b.ts).date_naive();
                // The counter restarted at b's midnight: it holds only what came after.
                let counted = if same_date { rise } else { now };
                // A call ending at `from_s` (the interval before) filled
                // `[a.ts, from_s)` as an open gap. The part of that the
                // counter also holds is taken back so the two intervals don't
                // both count it; it stays on the low side, as the counter may
                // hold all of it.
                let overlap_from = a.ts.max(b_midnight);
                let credit = if from_s - a.ts > GAP_S && from_s > overlap_from {
                    filled(overlap_from, from_s, p).filled_kwh.min(counted)
                } else {
                    0.0
                };
                u.kwh += counted - credit;
                u.widen_kwh += credit;
                let lost_to = if same_date { gap_from } else { b_midnight.max(gap_from) };
                add(&mut u, Gap { to_s: b.ts, ..filled(gap_from, lost_to, p) });
            }
        }
        prev = Some(b);
    }
    match prev {
        Some(last) if to_s > from_s && to_s - last.ts > GAP_S => add(&mut u, filled(last.ts.max(from_s), to_s, p)),
        Some(_) => {}
        None if to_s > from_s => add(&mut u, filled(from_s, to_s, p)),
        None => {}
    }
    u
}

fn label(d: f64, import: f64, admin: Option<Label>) -> Label {
    match admin {
        Some(Label::UnrecordedTopup) if d < 0.0 => {}
        Some(l) => return l,
        None => {}
    }
    if d > TOPUP_KWH.max(TOPUP_FRAC * import) {
        Label::UnrecordedTopup
    } else if d.abs() <= TOL_KWH.max(TOL_FRAC * import) {
        Label::Match
    } else {
        Label::Discrepancy
    }
}

/// Checks every anchor (an entry with a balance) against the one before it.
pub fn build(entries: &[Entry], samples: &[Sample], p: &Profile) -> Ledger {
    let mut sorted: Vec<&Entry> = entries.iter().collect();
    sorted.sort_by_key(|e| (e.ts_ms, e.id));
    let secs = |ms: i64| ms.div_euclid(1000);

    let mut l = Ledger::default();
    let mut pending = 0.0; // top-ups without a balance since the anchor
    for e in sorted {
        let own_loaded = match e.kind {
            EntryKind::Topup => e.loaded_kwh.unwrap_or(0.0),
            EntryKind::Reading => 0.0,
        };
        let Some(balance) = e.balance_kwh else {
            pending += own_loaded;
            continue;
        };
        if let Some((from_ms, prev)) = l.anchor {
            let u = used_between(samples, secs(from_ms), secs(e.ts_ms), p);
            let expected = prev + pending - u.kwh;
            let actual = balance - own_loaded;
            let d = actual - expected;
            let label = label(d, u.kwh, e.label);
            let gap = !u.gaps.is_empty();
            l.checks.push((
                e.id,
                Check { expected_kwh: expected, actual_kwh: actual, discrepancy_kwh: d, import_kwh: u.kwh, label, gap },
            ));
            l.intervals.push(Interval {
                from_ms,
                to_ms: e.ts_ms,
                inverter_kwh: u.kwh,
                meter_kwh: prev + pending - actual,
                loaded_kwh: pending + own_loaded,
                gap,
                label,
                to_entry: e.id,
            });
            l.gaps.extend(u.gaps);
        }
        l.anchor = Some((e.ts_ms, balance));
        pending = 0.0;
    }
    l.loaded_since_anchor = pending;
    if let (Some((from_ms, _)), Some(last)) = (l.anchor, samples.last())
        && last.ts > secs(from_ms)
    {
        l.gaps.extend(used_between(samples, secs(from_ms), last.ts, p).gaps);
    }
    l
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::meter::{Entry, EntryKind, Label};
    use chrono::{Local, NaiveDate, TimeZone};

    const EPS: f64 = 1e-6;

    /// Unix seconds of a local wall-clock time. January 2026 has no DST
    /// change in either hemisphere, so the hour counts below hold anywhere.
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

    /// Samples exactly at the given `(ts_s, counter)` points.
    fn points(p: &[(i64, f32)]) -> Vec<Sample> {
        p.iter().map(|&(ts, c)| sample(ts, c)).collect()
    }

    /// 30 s samples from `from` to `to` (both included), the counter rising
    /// linearly from `c0` to `c1`.
    fn ramp(from: i64, to: i64, c0: f32, c1: f32) -> Vec<Sample> {
        let n = (to - from) / 30;
        (0..=n)
            .map(|k| {
                let f = k as f64 / n as f64;
                sample(from + k * 30, (c0 as f64 + (c1 - c0) as f64 * f) as f32)
            })
            .collect()
    }

    fn flat(typical: f64, worst: f64) -> Profile {
        Profile { typical_w: [typical; 24], worst_w: worst }
    }

    #[test]
    fn counter_rises_and_daily_reset() {
        let mut v = ramp(at(16, 0, 0, 0), at(16, 23, 59, 30), 0.0, 5.0);
        v.extend(ramp(at(17, 0, 0, 30), at(17, 6, 0, 0), 0.2, 3.0));
        let u = used_between(&v, at(16, 0, 0, 0), at(17, 6, 0, 0), &flat(1000.0, 2000.0));
        assert!((u.kwh - 8.0).abs() < EPS, "{}", u.kwh);
        assert_eq!(u.widen_kwh, 0.0);
        assert!(u.gaps.is_empty());
    }

    #[test]
    fn same_day_gap_needs_no_fill() {
        let v = points(&[(at(16, 10, 0, 0), 2.0), (at(16, 14, 0, 0), 6.0)]);
        let u = used_between(&v, at(16, 10, 0, 0), at(16, 14, 0, 0), &flat(1000.0, 2000.0));
        assert!((u.kwh - 4.0).abs() < EPS, "{}", u.kwh);
        assert_eq!(u.gaps.len(), 1);
        assert_eq!(u.gaps[0].filled_kwh, 0.0);
        assert_eq!((u.gaps[0].from_s, u.gaps[0].to_s), (at(16, 10, 0, 0), at(16, 14, 0, 0)));
        assert_eq!(u.widen_kwh, 0.0);
    }

    #[test]
    fn midnight_gap_fills_to_midnight() {
        let v = points(&[(at(16, 22, 0, 0), 9.0), (at(17, 6, 0, 0), 1.5)]);
        let u = used_between(&v, at(16, 22, 0, 0), at(17, 6, 0, 0), &flat(1000.0, 2000.0));
        assert!((u.kwh - (1.5 + 2.0)).abs() < EPS, "{}", u.kwh);
        assert!((u.widen_kwh - 2.0).abs() < EPS, "{}", u.widen_kwh);
        assert_eq!(u.gaps.len(), 1);
        let g = &u.gaps[0];
        assert_eq!((g.from_s, g.to_s), (at(16, 22, 0, 0), at(17, 6, 0, 0)));
        assert!((g.filled_kwh - 2.0).abs() < EPS && (g.worst_kwh - 4.0).abs() < EPS, "{g:?}");
    }

    #[test]
    fn multi_day_gap_fills_every_lost_hour() {
        // 2026-01-16 is a Friday; Monday is the 19th.
        let v = points(&[(at(16, 22, 0, 0), 9.0), (at(19, 8, 0, 0), 4.0)]);
        let u = used_between(&v, at(16, 22, 0, 0), at(19, 8, 0, 0), &flat(1000.0, 2000.0));
        assert!((u.kwh - (4.0 + 50.0)).abs() < EPS, "{}", u.kwh);
        assert!((u.widen_kwh - 50.0).abs() < EPS, "{}", u.widen_kwh);
    }

    #[test]
    fn fill_prorates_by_local_hour() {
        // Lost span 22:30–00:00: half of hour 22 at 2200 W, all of hour 23 at 2300 W.
        let mut p = flat(0.0, 2400.0);
        for (h, w) in p.typical_w.iter_mut().enumerate() {
            *w = h as f64 * 100.0;
        }
        let v = points(&[(at(16, 22, 30, 0), 9.0), (at(17, 1, 0, 0), 0.5)]);
        let u = used_between(&v, at(16, 22, 30, 0), at(17, 1, 0, 0), &p);
        assert!((u.gaps[0].filled_kwh - 3.4).abs() < EPS, "{:?}", u.gaps);
        assert!((u.gaps[0].worst_kwh - 3.6).abs() < EPS, "{:?}", u.gaps);
        assert!((u.kwh - 3.9).abs() < EPS, "{}", u.kwh);
        assert!((u.widen_kwh - 0.2).abs() < EPS, "{}", u.widen_kwh);
    }

    #[test]
    fn worst_fill_is_never_below_typical() {
        // Typical import at night (3000 W at 22:00 and 23:00) above the
        // worst daily load spread flat (1000 W): the worst case must not be
        // lower than the typical fill, so the low side never rises above mid.
        let mut p = flat(0.0, 1000.0);
        p.typical_w[22] = 3000.0;
        p.typical_w[23] = 3000.0;
        let v = points(&[(at(16, 22, 0, 0), 9.0), (at(17, 6, 0, 0), 1.5)]);
        let u = used_between(&v, at(16, 22, 0, 0), at(17, 6, 0, 0), &p);
        let g = &u.gaps[0];
        assert!((g.filled_kwh - 6.0).abs() < EPS && (g.worst_kwh - 6.0).abs() < EPS, "{g:?}");
        assert!(u.widen_kwh >= 0.0, "{u:?}");
        // A mixed hour: the worst rate where it is higher, typical where that is.
        p.typical_w[21] = 500.0;
        let g = filled(at(16, 21, 0, 0), at(16, 23, 0, 0), &p);
        assert!((g.filled_kwh - 3.5).abs() < EPS && (g.worst_kwh - 4.0).abs() < EPS, "{g:?}");
    }

    #[test]
    fn open_gap_until_now() {
        let v = ramp(at(16, 9, 0, 0), at(16, 10, 0, 0), 1.0, 2.0);
        let u = used_between(&v, at(16, 9, 0, 0), at(16, 13, 0, 0), &flat(1000.0, 2000.0));
        assert_eq!(u.gaps.len(), 1);
        let g = &u.gaps[0];
        assert_eq!((g.from_s, g.to_s), (at(16, 10, 0, 0), at(16, 13, 0, 0)));
        assert!((g.filled_kwh - 3.0).abs() < EPS && (g.worst_kwh - 6.0).abs() < EPS, "{g:?}");
        assert!((u.kwh - 4.0).abs() < EPS, "{}", u.kwh);
        assert!((u.widen_kwh - 3.0).abs() < EPS, "{}", u.widen_kwh);
    }

    #[test]
    fn no_samples_is_one_open_gap() {
        let u = used_between(&[], at(16, 9, 0, 0), at(16, 11, 0, 0), &flat(1000.0, 2000.0));
        assert_eq!(u.gaps.len(), 1);
        assert_eq!((u.gaps[0].from_s, u.gaps[0].to_s), (at(16, 9, 0, 0), at(16, 11, 0, 0)));
        assert!((u.kwh - 2.0).abs() < EPS && (u.widen_kwh - 2.0).abs() < EPS, "{u:?}");
    }

    #[test]
    fn samples_outside_range_ignored() {
        // A sample before the baseline and after `to_s` add nothing.
        let mut v = points(&[(at(16, 8, 0, 0), 0.0)]);
        v.extend(ramp(at(16, 9, 0, 0), at(16, 10, 0, 0), 1.0, 2.0));
        v.extend(points(&[(at(16, 10, 0, 30), 7.0)]));
        let u = used_between(&v, at(16, 9, 0, 0), at(16, 10, 0, 0), &flat(1000.0, 2000.0));
        assert!((u.kwh - 1.0).abs() < EPS && u.gaps.is_empty(), "{u:?}");
    }

    #[test]
    fn anchor_inside_gap_not_double_counted() {
        // Samples stop at 10:00 (2.0) and resume at 14:00 (6.0); an anchor at 12:00.
        let p = flat(1000.0, 2000.0);
        let mut v = ramp(at(16, 9, 0, 0), at(16, 10, 0, 0), 1.0, 2.0);
        v.extend(points(&[(at(16, 14, 0, 0), 6.0)]));
        // Interval k: 1.0 counted + 2.0 filled for 10:00–12:00.
        let k = used_between(&v, at(16, 9, 0, 0), at(16, 12, 0, 0), &p);
        assert!((k.kwh - 3.0).abs() < EPS, "{k:?}");
        // Interval k+1: the 4.0 rise less the 2.0 interval k filled.
        let k1 = used_between(&v, at(16, 12, 0, 0), at(16, 14, 0, 0), &p);
        assert!((k1.kwh - 2.0).abs() < EPS, "{k1:?}");
        // 10:00–14:00 over both: the real 4.0 rise, nothing extra.
        assert!(((k.kwh - 1.0) + k1.kwh - 4.0).abs() < EPS);
        // The low side still allows for the whole rise after the anchor.
        assert!((k1.widen_kwh - 2.0).abs() < EPS, "{k1:?}");
        assert_eq!((k1.gaps[0].from_s, k1.gaps[0].to_s), (at(16, 12, 0, 0), at(16, 14, 0, 0)));
    }

    #[test]
    fn anchor_inside_midnight_gap_not_double_counted() {
        // Samples stop at 22:00 (9.0) and resume at 06:00 (3.0 since midnight).
        let p = flat(1000.0, 2000.0);
        let v = points(&[(at(16, 22, 0, 0), 9.0), (at(17, 6, 0, 0), 3.0)]);
        // Whole stretch with no anchor: 2.0 filled to midnight + 3.0 counted.
        let whole = used_between(&v, at(16, 22, 0, 0), at(17, 6, 0, 0), &p).kwh;
        assert!((whole - 5.0).abs() < EPS, "{whole}");
        // Anchor at 02:00, after b's midnight: k fills 22:00–02:00 (4.0);
        // k+1 takes the 00:00–02:00 fill (2.0) off the counter's 3.0.
        let k = used_between(&v, at(16, 22, 0, 0), at(17, 2, 0, 0), &p);
        let k1 = used_between(&v, at(17, 2, 0, 0), at(17, 6, 0, 0), &p);
        assert!((k.kwh - 4.0).abs() < EPS && (k1.kwh - 1.0).abs() < EPS, "{k:?} {k1:?}");
        assert!((k1.widen_kwh - 2.0).abs() < EPS, "{k1:?}");
        // Anchor at 23:00, before b's midnight: k fills 22:00–23:00 (1.0);
        // k+1 fills 23:00–00:00 (1.0) and counts 3.0, taking nothing back.
        let k = used_between(&v, at(16, 22, 0, 0), at(16, 23, 0, 0), &p);
        let k1 = used_between(&v, at(16, 23, 0, 0), at(17, 6, 0, 0), &p);
        assert!((k.kwh - 1.0).abs() < EPS && (k1.kwh - 4.0).abs() < EPS, "{k:?} {k1:?}");
    }

    #[test]
    fn same_ts_anchors_have_no_gap() {
        // The last sample is long before both anchors, which share a ts.
        let v = points(&[(at(16, 8, 0, 0), 1.0)]);
        let u = used_between(&v, at(16, 12, 0, 0), at(16, 12, 0, 0), &flat(1000.0, 2000.0));
        assert!(u.gaps.is_empty() && u.kwh == 0.0, "{u:?}");
        let t = at(16, 12, 0, 0);
        let l = build(&[reading(1, t, 170.0), reading(2, t, 170.0)], &v, &flat(1000.0, 2000.0));
        assert!(!only_check(&l).gap);
    }

    // ---- checks ----

    fn entry(id: i64, ts_s: i64, kind: EntryKind, balance: Option<f64>, loaded: Option<f64>) -> Entry {
        Entry {
            id, ts_ms: ts_s * 1000, kind, balance_kwh: balance, loaded_kwh: loaded,
            amount_rand: None, voucher_id: None, photo: None, note: None, label: None,
            created_ms: ts_s * 1000, role: "admin".into(),
        }
    }

    fn reading(id: i64, ts_s: i64, balance: f64) -> Entry {
        entry(id, ts_s, EntryKind::Reading, Some(balance), None)
    }

    /// 40 kWh imported between 01:00 and 21:00, no gaps.
    fn forty() -> (i64, i64, Vec<Sample>) {
        let (t0, t1) = (at(16, 1, 0, 0), at(16, 21, 0, 0));
        (t0, t1, ramp(t0, t1, 0.0, 40.0))
    }

    fn only_check(l: &Ledger) -> &Check {
        assert_eq!(l.checks.len(), 1, "{:?}", l.checks);
        &l.checks[0].1
    }

    #[test]
    fn reading_matches_within_tolerance() {
        let (t0, t1, v) = forty();
        let l = build(&[reading(1, t0, 170.0), reading(2, t1, 131.5)], &v, &flat(1000.0, 2000.0));
        assert_eq!(l.checks[0].0, 2);
        let c = only_check(&l);
        assert_eq!(c.label, Label::Match);
        assert!((c.import_kwh - 40.0).abs() < EPS, "{c:?}");
        assert!((c.expected_kwh - 130.0).abs() < EPS, "{c:?}");
        assert!((c.actual_kwh - 131.5).abs() < EPS, "{c:?}");
        assert!((c.discrepancy_kwh - 1.5).abs() < EPS, "{c:?}");
        assert!(!c.gap);
        assert_eq!(l.anchor, Some((t1 * 1000, 131.5)));
        assert_eq!(l.loaded_since_anchor, 0.0);
        let i = &l.intervals[0];
        assert_eq!((i.from_ms, i.to_ms, i.to_entry, i.label), (t0 * 1000, t1 * 1000, 2, Label::Match));
        assert!((i.inverter_kwh - 40.0).abs() < EPS && (i.meter_kwh - 38.5).abs() < EPS, "{i:?}");
    }

    #[test]
    fn reading_below_is_discrepancy() {
        let (t0, t1, v) = forty();
        let l = build(&[reading(1, t0, 170.0), reading(2, t1, 125.0)], &v, &flat(1000.0, 2000.0));
        let c = only_check(&l);
        assert_eq!(c.label, Label::Discrepancy);
        assert!((c.discrepancy_kwh + 5.0).abs() < EPS, "{c:?}");
    }

    #[test]
    fn reading_far_above_is_unrecorded_topup() {
        let (t0, t1, v) = forty();
        let l = build(&[reading(1, t0, 170.0), reading(2, t1, 300.0)], &v, &flat(1000.0, 2000.0));
        assert_eq!(only_check(&l).label, Label::UnrecordedTopup);
    }

    #[test]
    fn topup_balance_is_checked() {
        let (t0, t1, v) = forty();
        let e = [reading(1, t0, 170.0), entry(2, t1, EntryKind::Topup, Some(230.0), Some(100.0))];
        let l = build(&e, &v, &flat(1000.0, 2000.0));
        let c = only_check(&l);
        assert!((c.actual_kwh - 130.0).abs() < EPS, "{c:?}");
        assert_eq!(c.label, Label::Match);
        // The anchor is the balance shown after loading.
        assert_eq!(l.anchor, Some((t1 * 1000, 230.0)));
        let i = &l.intervals[0];
        assert!((i.loaded_kwh - 100.0).abs() < EPS && (i.meter_kwh - 40.0).abs() < EPS, "{i:?}");
    }

    #[test]
    fn topup_without_balance_adds() {
        let (t0, t1, v) = forty();
        let e = [
            reading(1, t0, 170.0),
            entry(2, at(16, 12, 0, 0), EntryKind::Topup, None, Some(100.0)),
            reading(3, t1, 230.0),
        ];
        let l = build(&e, &v, &flat(1000.0, 2000.0));
        let c = only_check(&l);
        assert_eq!(l.checks[0].0, 3);
        assert!((c.expected_kwh - 230.0).abs() < EPS, "{c:?}");
        assert_eq!(c.label, Label::Match);
        let i = &l.intervals[0];
        assert!((i.loaded_kwh - 100.0).abs() < EPS && (i.meter_kwh - 40.0).abs() < EPS, "{i:?}");
    }

    #[test]
    fn topup_after_anchor_is_loaded_since() {
        let (t0, t1, v) = forty();
        let e = [
            entry(2, t1, EntryKind::Topup, None, Some(50.0)),
            reading(1, t0, 170.0),
        ];
        let l = build(&e, &v, &flat(1000.0, 2000.0));
        assert!(l.checks.is_empty() && l.intervals.is_empty());
        assert_eq!(l.anchor, Some((t0 * 1000, 170.0)));
        assert_eq!(l.loaded_since_anchor, 50.0);
    }

    #[test]
    fn override_unrecorded_ignored_below() {
        let (t0, t1, v) = forty();
        let mut r = reading(2, t1, 125.0);
        r.label = Some(Label::UnrecordedTopup);
        let l = build(&[reading(1, t0, 170.0), r], &v, &flat(1000.0, 2000.0));
        assert_eq!(only_check(&l).label, Label::Discrepancy);
    }

    #[test]
    fn override_applies_otherwise() {
        let (t0, t1, v) = forty();
        let mut r = reading(2, t1, 145.0); // d = +15: automatic would be UnrecordedTopup
        r.label = Some(Label::Discrepancy);
        let l = build(&[reading(1, t0, 170.0), r.clone()], &v, &flat(1000.0, 2000.0));
        assert_eq!(only_check(&l).label, Label::Discrepancy);
        r.label = Some(Label::UnrecordedTopup);
        r.balance_kwh = Some(131.0); // d = +1: automatic would be Match
        let l = build(&[reading(1, t0, 170.0), r], &v, &flat(1000.0, 2000.0));
        assert_eq!(only_check(&l).label, Label::UnrecordedTopup);
    }

    #[test]
    fn gap_marks_check_and_collects_gaps() {
        let (t0, t1) = (at(16, 1, 0, 0), at(16, 21, 0, 0));
        let v = points(&[(t0, 0.0), (at(16, 12, 0, 0), 20.0), (t1, 40.0), (at(16, 22, 0, 0), 41.0)]);
        let l = build(&[reading(1, t0, 170.0), reading(2, t1, 130.0)], &v, &flat(1000.0, 2000.0));
        let c = only_check(&l);
        assert!(c.gap && l.intervals[0].gap);
        assert_eq!(c.label, Label::Match);
        // Two gaps in the interval, one more after the anchor up to the last sample.
        assert_eq!(l.gaps.len(), 3, "{:?}", l.gaps);
    }
}

//! Daily and overnight energy analysis from the raw 30 s samples, for the
//! Energy panel (sizing and the night battery planner).
//!
//! Days are given by the caller as edges (unix s of local midnights), so the
//! browser owns the time zone like the rest of the UI.

use serde::Serialize;

use crate::aggregate::Sample;
use crate::config::{SystemConfig, Tariff};

/// Each stored sample covers this many seconds.
pub const SLOT_S: i64 = 30;
/// An hour needs at least half its 30 s slots to get a mean.
const HOUR_MIN_SAMPLES: u32 = 60;
/// Solar above this counts as daylight.
const DAYLIGHT_W: f64 = 50.0;
/// Solar at or above this share of the home's draw counts as covering it. With
/// zero export the inverter throttles solar down to the load, so "covering"
/// shows as roughly equal, not strictly greater.
const COVERS: f64 = 0.9;
/// SoC at or above this counts as full.
const FULL_SOC: u8 = 99;
/// Battery discharge above this counts towards the capacity estimate.
const DISCHARGE_W: f64 = 20.0;
/// Capacity is estimated only once the battery has dropped at least this much.
const MIN_DROP_PCT: f64 = 10.0;
/// A discharge run counts towards the estimate only with at least this net
/// drop; SoC is whole percent and flickers (100, 99, 100) near full, so short
/// runs overstate the drop.
const MIN_RUN_DROP: u8 = 5;
/// Night curve resolution.
const CURVE_STEP_S: i64 = 900;
/// Noon, as an offset from a day's start (ignores DST; close enough for a cap).
const NOON_S: i64 = 12 * 3600;
/// Home power above this share of the inverter rating counts as heavy.
const HEAVY_SHARE: f64 = 0.8;
/// Outage runs separated by less than this are one outage.
const OUTAGE_MERGE_S: i64 = 120;
/// Time slot of the best-day solar envelope.
const ENVELOPE_S: i64 = 900;
/// Grid power under this (either way) counts as no export.
const NO_EXPORT_W: f64 = 50.0;
/// A day needs this coverage for a throttled estimate.
const THROTTLED_MIN_COVERAGE: f64 = 0.5;

fn kwh(w: f64) -> f64 {
    w * SLOT_S as f64 / 3_600_000.0
}

#[derive(Serialize, Default, Debug, Clone, PartialEq)]
pub struct Counters {
    pub pv: f64,
    pub load: f64,
    pub import: f64,
    pub export: f64,
    pub charge: f64,
    pub discharge: f64,
}

#[derive(Serialize, Default, Debug, Clone, PartialEq)]
pub struct Day {
    pub start: i64,
    pub end: i64,
    /// Share of 30 s slots with a sample (0..1).
    pub coverage: f64,
    /// From the inverter's daily counters.
    pub totals: Counters,
    /// The home's use split by source (solar first, then battery, then grid).
    pub home_from_solar: f64,
    pub home_from_battery: f64,
    pub home_from_grid: f64,
    pub import_daylight: f64,
    pub import_dark: f64,
    pub peak_load_w: f64,
    pub peak_load_ts: Option<i64>,
    /// Minutes the home drew more than 80% of the inverter rating.
    pub heavy_min: f64,
    pub peak_pv_w: f64,
    pub soc_min: Option<u8>,
    pub soc_max: Option<u8>,
    pub daylight_min: f64,
    /// Minutes in daylight with the battery full (solar likely throttled).
    pub full_daylight_min: f64,
    pub outage_min: f64,
    /// Largest SoC drop across one outage that day.
    pub outage_soc_drop: u8,
    /// Mean home load (W) per hour slot `[start + h*3600, +3600)`; None under 50% coverage.
    pub load_hourly: Vec<Option<f64>>,
    /// Mean solar (W) per hour slot, same rule as `load_hourly`.
    pub pv_hourly: Vec<Option<f64>>,
    /// Mean grid import (W, exports count as zero) per hour slot, same rule as `load_hourly`.
    pub import_hourly: Vec<Option<f64>>,
    /// Per hour slot: any sample had the battery full (SoC >= FULL_SOC).
    pub full_hourly: Vec<bool>,
    /// Solar per string, integrated from the samples.
    pub pv1_kwh: f64,
    pub pv2_kwh: f64,
    /// Rough upper bound on solar lost while full with zero export: the
    /// per-15-min best over the range less what was made. None under 50% coverage.
    pub throttled_kwh: Option<f64>,
}

#[derive(Serialize, Debug, Clone, PartialEq)]
pub struct Night {
    /// Evening crossover: the last time solar covered the home.
    pub start: i64,
    /// Morning crossover (first time solar covers the home), capped at noon.
    pub end: i64,
    pub coverage: f64,
    /// The home's draw solar did not cover over the night (kWh).
    pub shortfall_kwh: f64,
    /// Shortfall grossed up for inverter and battery losses: what the battery would supply.
    pub need_kwh: f64,
    pub avg_load_w: f64,
    pub soc_start: Option<u8>,
    /// Grid import over the night (kWh; export not netted off).
    pub import_kwh: f64,
    /// Lowest SoC over the night.
    pub soc_min: Option<u8>,
    /// Cumulative battery need: [unix s, kWh], every 15 min.
    pub curve: Vec<(i64, f64)>,
}

#[derive(Serialize, Debug, Clone, PartialEq)]
pub struct CapacityEstimate {
    /// Usable kWh per 100% of SoC.
    pub kwh: f64,
    /// Total SoC drop the estimate is based on.
    pub from_drop_pct: f64,
}

/// A run of `grid_connected = false` samples (runs less than 2 min apart merged).
#[derive(Serialize, Debug, Clone, PartialEq)]
pub struct Outage {
    /// Ts of the first disconnected sample less one slot (when it began).
    pub start: i64,
    /// Ts of the last disconnected sample.
    pub end: i64,
    pub minutes: f64,
    /// SoC of the sample before the outage.
    pub soc_start: Option<u8>,
    pub soc_end: Option<u8>,
    /// Battery discharge while disconnected.
    pub kwh_from_battery: f64,
    pub avg_load_w: f64,
    /// False if it touches the range edge or a data gap, so its length is a
    /// lower bound.
    pub complete: bool,
}

#[derive(Serialize, Debug, Clone, PartialEq)]
pub struct Analysis {
    pub days: Vec<Day>,
    pub nights: Vec<Night>,
    pub capacity_estimate: Option<CapacityEstimate>,
    pub outages: Vec<Outage>,
    pub system: SystemConfig,
    /// Prepaid tariffs from config, sorted by `from`; priced in the browser.
    pub tariffs: Vec<Tariff>,
}

/// `samples` sorted by ts, covering `edges[0] - SLOT_S ..= edges.last() - 1`
/// (one sample before the first day lets its counters start from there).
pub fn analyse(samples: &[Sample], edges: &[i64], system: &SystemConfig) -> Analysis {
    let n_days = edges.len().saturating_sub(1);
    let mut days: Vec<Day> = (0..n_days)
        .map(|i| Day { start: edges[i], end: edges[i + 1], ..Default::default() })
        .collect();
    // Per hour: (load sum, solar sum, sample count, battery full, grid import sum).
    let mut hourly = vec![[(0.0f64, 0.0f64, 0u32, false, 0.0f64); 24]; n_days];
    // Index range of each day's samples.
    let mut ranges = vec![(0usize, 0usize); n_days];
    let day_of = |ts: i64| -> Option<usize> {
        if n_days == 0 || ts < edges[0] || ts >= edges[n_days] {
            return None;
        }
        Some(edges.partition_point(|&e| e <= ts) - 1)
    };

    // Best solar per 15 min slot of the day over the whole range.
    let longest = (0..n_days).map(|i| edges[i + 1] - edges[i]).max().unwrap_or(0);
    let mut envelope = vec![0.0f64; (longest / ENVELOPE_S + 1) as usize];
    for s in samples {
        if let Some(di) = day_of(s.ts) {
            let e = &mut envelope[((s.ts - edges[di]) / ENVELOPE_S) as usize];
            *e = e.max(s.pv_w as f64);
        }
    }
    let mut throttled = vec![0.0f64; n_days];

    let heavy_w = system.inverter_w * HEAVY_SHARE;
    let mut prev: Option<&Sample> = None;
    let mut outage_start_soc: Option<u8> = None;
    // Index ranges (first, last) of in-range disconnected runs.
    let mut down_runs: Vec<(usize, usize)> = Vec::new();
    let mut cap_drop = 0.0f64;
    let mut cap_kwh = 0.0f64;
    // Current discharge run: SoC at its start, energy so far, SoC now.
    let mut run: Option<(u8, f64, u8)> = None;
    let mut end_run = |run: &mut Option<(u8, f64, u8)>| {
        if let Some((start, e, last)) = run.take() {
            let drop = start.saturating_sub(last);
            if drop >= MIN_RUN_DROP {
                cap_drop += f64::from(drop);
                cap_kwh += e;
            }
        }
    };

    for (idx, s) in samples.iter().enumerate() {
        let Some(di) = day_of(s.ts) else {
            prev = Some(s);
            continue;
        };
        let r = &mut ranges[di];
        if r.1 == 0 {
            *r = (idx, idx + 1);
        } else {
            r.1 = idx + 1;
        }
        let d = &mut days[di];
        let (pv, load, grid, batt) = (s.pv_w as f64, s.load_w as f64, s.grid_w as f64, s.battery_w as f64);
        d.coverage += 1.0;
        let h = ((s.ts - d.start) / 3600) as usize;
        if h < 24 {
            let c = &mut hourly[di][h];
            c.0 += s.load_w as f64;
            c.1 += pv.max(0.0);
            c.2 += 1;
            c.3 |= s.soc >= FULL_SOC;
            c.4 += grid.max(0.0);
        }

        // Counters: rises since the previous sample; a drop is the daily reset.
        if let Some(p) = prev {
            let rise = |now: f32, before: f32| {
                let (now, before) = (now as f64, before as f64);
                if now >= before { now - before } else { now }
            };
            d.totals.pv += rise(s.day_pv_kwh, p.day_pv_kwh);
            d.totals.load += rise(s.day_load_kwh, p.day_load_kwh);
            d.totals.import += rise(s.day_grid_import_kwh, p.day_grid_import_kwh);
            d.totals.export += rise(s.day_grid_export_kwh, p.day_grid_export_kwh);
            d.totals.charge += rise(s.day_battery_charge_kwh, p.day_battery_charge_kwh);
            d.totals.discharge += rise(s.day_battery_discharge_kwh, p.day_battery_discharge_kwh);
        }

        // Home by source.
        let load = load.max(0.0);
        let from_solar = pv.max(0.0).min(load);
        let from_batt = batt.max(0.0).min(load - from_solar);
        d.home_from_solar += kwh(from_solar);
        d.home_from_battery += kwh(from_batt);
        d.home_from_grid += kwh((load - from_solar - from_batt).max(0.0));

        let daylight = pv >= DAYLIGHT_W;
        if grid > 0.0 {
            if daylight { d.import_daylight += kwh(grid) } else { d.import_dark += kwh(grid) }
        }
        if load > d.peak_load_w {
            d.peak_load_w = load;
            d.peak_load_ts = Some(s.ts);
        }
        if load > heavy_w {
            d.heavy_min += SLOT_S as f64 / 60.0;
        }
        d.peak_pv_w = d.peak_pv_w.max(pv);
        d.soc_min = Some(d.soc_min.map_or(s.soc, |m| m.min(s.soc)));
        d.soc_max = Some(d.soc_max.map_or(s.soc, |m| m.max(s.soc)));
        if daylight {
            d.daylight_min += SLOT_S as f64 / 60.0;
        }
        if daylight && s.soc >= FULL_SOC {
            d.full_daylight_min += SLOT_S as f64 / 60.0;
            if grid.abs() < NO_EXPORT_W {
                let best = envelope[((s.ts - d.start) / ENVELOPE_S) as usize];
                throttled[di] += kwh((best - pv).max(0.0));
            }
        }
        d.pv1_kwh += kwh((s.pv1_w as f64).max(0.0));
        d.pv2_kwh += kwh((s.pv2_w as f64).max(0.0));
        if s.grid_connected {
            outage_start_soc = None;
        } else {
            d.outage_min += SLOT_S as f64 / 60.0;
            match down_runs.last_mut() {
                Some(r) if r.1 + 1 == idx => r.1 = idx,
                _ => down_runs.push((idx, idx)),
            }
            let start = *outage_start_soc.get_or_insert(prev.map_or(s.soc, |p| p.soc));
            d.outage_soc_drop = d.outage_soc_drop.max(start.saturating_sub(s.soc));
        }

        // Capacity: discharge energy against SoC drop, per discharge run.
        let contiguous = prev.is_some_and(|p| s.ts - p.ts <= 2 * SLOT_S);
        if batt > DISCHARGE_W && contiguous {
            let start = prev.map_or(s.soc, |p| p.soc);
            let r = run.get_or_insert((start, 0.0, s.soc));
            r.1 += kwh(batt);
            r.2 = s.soc;
        } else {
            end_run(&mut run);
        }
        prev = Some(s);
    }

    end_run(&mut run);

    for ((d, hs), t) in days.iter_mut().zip(&hourly).zip(throttled) {
        let mean = |pick: fn(&(f64, f64, u32, bool, f64)) -> f64| -> Vec<Option<f64>> {
            hs.iter().map(|c| (c.2 >= HOUR_MIN_SAMPLES).then(|| pick(c) / f64::from(c.2))).collect()
        };
        d.load_hourly = mean(|c| c.0);
        d.pv_hourly = mean(|c| c.1);
        d.import_hourly = mean(|c| c.4);
        d.full_hourly = hs.iter().map(|c| c.3).collect();
        let slots = ((d.end - d.start) / SLOT_S).max(1) as f64;
        d.coverage = (d.coverage / slots).min(1.0);
        d.throttled_kwh = (d.coverage >= THROTTLED_MIN_COVERAGE).then_some(t);
    }

    let nights = (0..n_days.saturating_sub(1))
        .filter_map(|i| night(samples, ranges[i], ranges[i + 1], edges[i], edges[i + 1], system))
        .collect();

    let capacity_estimate = (cap_drop >= MIN_DROP_PCT)
        .then(|| CapacityEstimate { kwh: cap_kwh / cap_drop * 100.0, from_drop_pct: cap_drop });

    let outages = outages(samples, &down_runs, edges.last().copied().unwrap_or(0));

    Analysis { days, nights, capacity_estimate, outages, system: system.clone(), tariffs: Vec::new() }
}

/// Merges disconnected runs less than `OUTAGE_MERGE_S` apart into outages.
fn outages(samples: &[Sample], runs: &[(usize, usize)], range_end: i64) -> Vec<Outage> {
    let mut merged: Vec<(usize, usize)> = Vec::new();
    for &(a, b) in runs {
        match merged.last_mut() {
            Some(m) if samples[a].ts - SLOT_S - samples[m.1].ts < OUTAGE_MERGE_S => m.1 = b,
            _ => merged.push((a, b)),
        }
    }
    let close = |i: usize, j: usize| samples[j].ts - samples[i].ts <= 2 * SLOT_S;
    merged
        .into_iter()
        .map(|(a, b)| {
            let before = a.checked_sub(1).map(|i| &samples[i]);
            let after = samples.get(b + 1).filter(|s| s.ts < range_end);
            let complete = before.is_some_and(|p| p.grid_connected && close(a - 1, a))
                && after.is_some_and(|_| close(b, b + 1))
                && (a..b).all(|i| close(i, i + 1));
            let down: Vec<&Sample> = samples[a..=b].iter().filter(|s| !s.grid_connected).collect();
            let start = samples[a].ts - SLOT_S;
            let end = samples[b].ts;
            Outage {
                start,
                end,
                minutes: (end - start) as f64 / 60.0,
                soc_start: before.map(|p| p.soc),
                soc_end: Some(samples[b].soc),
                kwh_from_battery: down.iter().map(|s| kwh((s.battery_w as f64).max(0.0))).sum(),
                avg_load_w: down.iter().map(|s| (s.load_w as f64).max(0.0)).sum::<f64>() / down.len() as f64,
                complete,
            }
        })
        .collect()
}

fn covers(s: &Sample) -> bool {
    let pv = s.pv_w as f64;
    pv >= DAYLIGHT_W && pv >= COVERS * s.load_w as f64
}

/// The night after day `a` (samples `ra`) into day `b` (samples `rb`).
fn night(
    samples: &[Sample],
    ra: (usize, usize),
    rb: (usize, usize),
    a_start: i64,
    b_start: i64,
    system: &SystemConfig,
) -> Option<Night> {
    if ra.0 == ra.1 || rb.0 == rb.1 {
        return None;
    }
    // Last time solar covered the home that afternoon, else the last daylight.
    let pm: Vec<&Sample> = samples[ra.0..ra.1].iter().filter(|s| s.ts >= a_start + NOON_S).collect();
    let start_sample = pm
        .iter()
        .rev()
        .find(|s| covers(s))
        .or_else(|| pm.iter().rev().find(|s| s.pv_w as f64 >= DAYLIGHT_W))?;
    let start = start_sample.ts;

    let cap = b_start + NOON_S;
    let morning = &samples[rb.0..rb.1];
    let end = morning
        .iter()
        .find(|s| s.ts < cap && covers(s))
        .map_or(cap.min(morning.last()?.ts), |s| s.ts);

    let window: Vec<&Sample> = samples[ra.0..rb.1].iter().filter(|s| s.ts > start && s.ts < end).collect();
    let mut shortfall = 0.0;
    let mut load_sum = 0.0;
    let mut import = 0.0;
    let mut curve = vec![(start, 0.0)];
    for s in &window {
        shortfall += kwh((s.load_w as f64 - s.pv_w.max(0.0) as f64).max(0.0));
        import += kwh(s.grid_w.max(0.0) as f64);
        load_sum += s.load_w.max(0.0) as f64;
        if s.ts - curve.last().map_or(start, |c| c.0) >= CURVE_STEP_S {
            curve.push((s.ts, shortfall / system.efficiency));
        }
    }
    let need = shortfall / system.efficiency;
    if curve.last().is_some_and(|c| c.0 != end) {
        curve.push((end, need));
    }
    let slots = ((end - start) / SLOT_S).max(1) as f64;
    Some(Night {
        start,
        end,
        coverage: (window.len() as f64 / slots).min(1.0),
        shortfall_kwh: shortfall,
        need_kwh: need,
        avg_load_w: if window.is_empty() { 0.0 } else { load_sum / window.len() as f64 },
        soc_start: Some(start_sample.soc),
        import_kwh: import,
        soc_min: window.iter().map(|s| s.soc).min(),
        curve,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const DAY: i64 = 86_400;

    fn sys() -> SystemConfig {
        SystemConfig { efficiency: 1.0, ..SystemConfig::default() }
    }

    /// A sample at `ts` with the given powers; counters zero.
    fn s(ts: i64, pv: f32, load: f32, grid: f32, batt: f32, soc: u8) -> Sample {
        Sample {
            ts, n: 30, pv1_w: pv, pv2_w: 0.0, pv_w: pv, load_w: load, grid_w: grid,
            battery_w: batt, inverter_w: 0.0, soc, battery_v: 52.0, battery_temp_c: 25.0,
            grid_v: 230.0, grid_hz: 50.0, grid_connected: true, inverter_state: 2,
            dc_temp_c: 30.0, radiator_temp_c: 30.0, fault_bits: 0, day_pv_kwh: 0.0,
            day_load_kwh: 0.0, day_grid_import_kwh: 0.0, day_grid_export_kwh: 0.0,
            day_battery_charge_kwh: 0.0, day_battery_discharge_kwh: 0.0,
            grid_v_min: None, grid_v_max: None, grid_hz_min: None, grid_hz_max: None,
        }
    }

    /// Full days of 30 s samples from `f(ts)`.
    fn days(n: i64, f: impl Fn(i64) -> Sample) -> Vec<Sample> {
        (0..n * DAY / SLOT_S).map(|k| f(k * SLOT_S)).collect()
    }

    #[test]
    fn pv_strings_integrated() {
        // 1 h of 600 W on PV1 and 400 W on PV2
        let v: Vec<Sample> = (0..120)
            .map(|k| {
                let mut x = s(k * SLOT_S, 1000.0, 300.0, 0.0, 0.0, 90);
                (x.pv1_w, x.pv2_w) = (600.0, 400.0);
                x
            })
            .collect();
        let d = &analyse(&v, &[0, DAY], &sys()).days[0];
        assert!((d.pv1_kwh - 0.6).abs() < 1e-9, "{}", d.pv1_kwh);
        assert!((d.pv2_kwh - 0.4).abs() < 1e-9, "{}", d.pv2_kwh);
    }

    #[test]
    fn throttled_against_best_day_envelope() {
        // 10:00-10:15: day 1 makes 3000 W at SoC 80; day 2 makes 1000 W full with no export.
        let slot = 10 * 3600..10 * 3600 + 900;
        let v = days(2, |ts| {
            let day2 = ts >= DAY;
            let pv = if slot.contains(&(ts % DAY)) { if day2 { 1000.0 } else { 3000.0 } } else { 0.0 };
            s(ts, pv, 300.0, 0.0, 0.0, if day2 { 100 } else { 80 })
        });
        let a = analyse(&v, &[0, DAY, 2 * DAY], &sys());
        assert_eq!(a.days[0].throttled_kwh, Some(0.0));
        let t = a.days[1].throttled_kwh.unwrap();
        assert!((t - 0.5).abs() < 1e-9, "{t}");
        // too little data that day: no estimate
        let a = analyse(&v[..100], &[0, DAY], &sys());
        assert_eq!(a.days[0].throttled_kwh, None);
    }

    #[test]
    fn throttled_needs_no_export() {
        let slot = 10 * 3600..10 * 3600 + 900;
        let v = days(2, |ts| {
            let day2 = ts >= DAY;
            let pv = if slot.contains(&(ts % DAY)) { if day2 { 1000.0 } else { 3000.0 } } else { 0.0 };
            s(ts, pv, 300.0, if day2 { -600.0 } else { 0.0 }, 0.0, if day2 { 100 } else { 80 })
        });
        assert_eq!(analyse(&v, &[0, DAY, 2 * DAY], &sys()).days[1].throttled_kwh, Some(0.0));
    }

    #[test]
    fn load_hourly_means_and_gaps() {
        let mut v: Vec<Sample> = (0..120).map(|k| s(k * SLOT_S, 0.0, 500.0, 0.0, 0.0, 90)).collect();
        v.extend((0..30).map(|k| s(3600 + k * SLOT_S, 0.0, 900.0, 0.0, 0.0, 90)));
        let a = analyse(&v, &[0, DAY], &sys());
        let h = &a.days[0].load_hourly;
        assert_eq!(h.len(), 24);
        assert_eq!(h[0], Some(500.0));
        assert_eq!(h[1], None);
        assert_eq!(h[2], None);
    }

    #[test]
    fn pv_hourly_and_full_hourly() {
        let h = 3600;
        let mut v: Vec<Sample> = (0..120).map(|k| s(9 * h + k * SLOT_S, 1200.0, 500.0, 0.0, 0.0, 80)).collect();
        v.extend((0..120).map(|k| s(10 * h + k * SLOT_S, 2000.0, 500.0, 0.0, 0.0, if k == 5 { 100 } else { 80 })));
        v.push(s(11 * h, 900.0, 500.0, 0.0, 0.0, 80));
        let d = &analyse(&v, &[0, DAY], &sys()).days[0];
        assert_eq!(d.pv_hourly[9], Some(1200.0));
        assert_eq!(d.pv_hourly[10], Some(2000.0));
        assert_eq!(d.pv_hourly[11], None);
        assert!(!d.full_hourly[9] && d.full_hourly[10]);
        assert_eq!((d.pv_hourly.len(), d.full_hourly.len()), (24, 24));
    }

    #[test]
    fn import_hourly_means_positive_grid() {
        let h = 3600;
        let mut v: Vec<Sample> = (0..120).map(|k| s(2 * h + k * SLOT_S, 0.0, 500.0, 1000.0, 0.0, 80)).collect();
        v.extend((0..120).map(|k| s(3 * h + k * SLOT_S, 0.0, 500.0, -500.0, 0.0, 80)));
        v.extend((0..48).map(|k| s(5 * h + k * SLOT_S, 0.0, 500.0, 1000.0, 0.0, 80)));
        let d = &analyse(&v, &[0, DAY], &sys()).days[0];
        assert_eq!(d.import_hourly.len(), 24);
        assert_eq!(d.import_hourly[2], Some(1000.0));
        assert_eq!(d.import_hourly[3], Some(0.0));
        assert_eq!(d.import_hourly[5], None);
    }

    #[test]
    fn counters_carry_over_reset_and_split_by_day() {
        let mut v = Vec::new();
        for (ts, pv) in [(-30, 9.0), (0, 9.5), (100, 0.2), (200, 1.0), (DAY + 10, 0.1), (DAY + 50, 0.4)] {
            let mut x = s(ts, 0.0, 0.0, 0.0, 0.0, 100);
            x.day_pv_kwh = pv;
            v.push(x);
        }
        let a = analyse(&v, &[0, DAY, 2 * DAY], &sys());
        assert!((a.days[0].totals.pv - (0.5 + 0.2 + 0.8)).abs() < 1e-6, "{}", a.days[0].totals.pv);
        assert!((a.days[1].totals.pv - (0.1 + 0.3)).abs() < 1e-6, "{}", a.days[1].totals.pv);
    }

    #[test]
    fn home_split_by_source() {
        // 1 h of: 600 W home, 400 W solar, 100 W battery, 100 W grid
        let v: Vec<Sample> = (0..120).map(|k| s(k * SLOT_S, 400.0, 600.0, 100.0, 100.0, 90)).collect();
        let d = &analyse(&v, &[0, DAY], &sys()).days[0];
        assert!((d.home_from_solar - 0.4).abs() < 1e-9);
        assert!((d.home_from_battery - 0.1).abs() < 1e-9);
        assert!((d.home_from_grid - 0.1).abs() < 1e-9);
        assert!((d.import_daylight - 0.1).abs() < 1e-9);
        assert!((d.coverage - 120.0 / 2880.0).abs() < 1e-9);
    }

    #[test]
    fn peaks_heavy_minutes_and_full_battery_in_daylight() {
        let v = vec![s(0, 1000.0, 4500.0, 0.0, 0.0, 100), s(30, 1000.0, 3000.0, 0.0, 0.0, 100), s(60, 0.0, 500.0, 0.0, 0.0, 80)];
        let d = &analyse(&v, &[0, DAY], &sys()).days[0];
        assert_eq!(d.peak_load_w, 4500.0);
        assert_eq!(d.peak_load_ts, Some(0));
        assert_eq!(d.heavy_min, 0.5);
        assert_eq!(d.full_daylight_min, 1.0);
        assert_eq!(d.daylight_min, 1.0);
        assert_eq!((d.soc_min, d.soc_max), (Some(80), Some(100)));
    }

    #[test]
    fn outage_minutes_and_soc_drop() {
        let mut v: Vec<Sample> = (0..5).map(|k| s(k * SLOT_S, 0.0, 500.0, 0.0, 500.0, 90 - k as u8)).collect();
        for x in &mut v[1..4] {
            x.grid_connected = false;
        }
        let d = &analyse(&v, &[0, DAY], &sys()).days[0];
        assert_eq!(d.outage_min, 1.5);
        assert_eq!(d.outage_soc_drop, 3); // 90 before, 87 at the end
    }

    /// Sun from 06:00 to 18:00 (1000 W at noon), 400 W home all day.
    fn sunny(ts: i64) -> Sample {
        let h = (ts % DAY) as f64 / 3600.0;
        let pv = if (6.0..18.0).contains(&h) { 1000.0 * (std::f64::consts::PI * (h - 6.0) / 12.0).sin() } else { 0.0 };
        s(ts, pv as f32, 400.0, 0.0, 0.0, 100)
    }

    #[test]
    fn night_runs_between_crossovers() {
        let v = days(2, sunny);
        let a = analyse(&v, &[0, DAY, 2 * DAY], &sys());
        assert_eq!(a.nights.len(), 1);
        let n = &a.nights[0];
        // 1000 sin(x) >= 360 W from about 07:28 to 16:32
        let hour = |t: i64| (t % DAY) as f64 / 3600.0;
        assert!((16.4..16.7).contains(&hour(n.start)), "{}", hour(n.start));
        assert!(n.end > DAY && (7.3..7.6).contains(&hour(n.end)), "{}", hour(n.end));
        // roughly 15 h at up to 400 W, less the solar at the edges
        assert!((4.5..6.0).contains(&n.need_kwh), "{}", n.need_kwh);
        assert!(n.coverage > 0.99);
        assert_eq!(n.curve.first().unwrap().1, 0.0);
        assert!((n.curve.last().unwrap().1 - n.need_kwh).abs() < 1e-9);
        assert!(n.curve.windows(2).all(|w| w[1].0 - w[0].0 <= CURVE_STEP_S + SLOT_S));
    }

    #[test]
    fn night_import_and_soc_min_cover_only_the_night() {
        let hour = |ts: i64| (ts % DAY) as f64 / 3600.0;
        let v = days(2, |ts| {
            let mut x = sunny(ts);
            let h = hour(ts);
            if h >= 20.0 || h < 4.0 {
                x.grid_w = 200.0; // 8 h at 200 W overnight
            }
            if (12.0..13.0).contains(&h) {
                x.grid_w = 1000.0; // midday import: outside the night
                x.soc = 10; // midday low: outside the night
            }
            if ts == DAY + 3 * 3600 {
                x.soc = 40;
            }
            if (1.0..2.0).contains(&h) {
                x.grid_w = -500.0; // export does not count
            }
            x
        });
        let n = &analyse(&v, &[0, DAY, 2 * DAY], &sys()).nights[0];
        assert!((n.import_kwh - 1.4).abs() < 1e-9, "{}", n.import_kwh);
        assert_eq!(n.soc_min, Some(40));
    }

    #[test]
    fn night_need_includes_losses() {
        let v = days(2, sunny);
        let lossy = SystemConfig { efficiency: 0.8, ..SystemConfig::default() };
        let n = &analyse(&v, &[0, DAY, 2 * DAY], &lossy).nights[0];
        assert!((n.need_kwh - n.shortfall_kwh / 0.8).abs() < 1e-9);
    }

    #[test]
    fn no_night_without_data_on_both_sides() {
        let v: Vec<Sample> = days(1, sunny);
        assert!(analyse(&v, &[0, DAY, 2 * DAY], &sys()).nights.is_empty());
    }

    #[test]
    fn capacity_from_discharge_runs() {
        // 1 kW out for 1 h (1 kWh) while SoC falls 10 points: 10 kWh per 100%
        let v: Vec<Sample> = (0..=120).map(|k| s(k * SLOT_S, 0.0, 1000.0, 0.0, 1000.0, (100 - k / 12) as u8)).collect();
        let c = analyse(&v, &[0, DAY], &sys()).capacity_estimate.unwrap();
        assert!((c.kwh - 10.0).abs() < 0.2, "{}", c.kwh);
        assert_eq!(c.from_drop_pct, 10.0);
    }

    #[test]
    fn capacity_ignores_flicker_near_full() {
        // many short runs that flick 100 -> 99
        let mut v = Vec::new();
        for k in 0..200 {
            let (soc, batt) = if k % 2 == 0 { (100, 0.0) } else { (99, 200.0) };
            v.push(s(k * SLOT_S, 0.0, 200.0, 0.0, batt, soc));
        }
        assert!(analyse(&v, &[0, DAY], &sys()).capacity_estimate.is_none());
    }

    #[test]
    fn no_capacity_estimate_from_a_small_drop() {
        let v: Vec<Sample> = (0..=24).map(|k| s(k * SLOT_S, 0.0, 1000.0, 0.0, 1000.0, (100 - k / 12) as u8)).collect();
        assert!(analyse(&v, &[0, DAY], &sys()).capacity_estimate.is_none());
    }

    /// Samples `k * SLOT_S` for k in `ks`, disconnected where `down(k)`.
    fn grid(ks: std::ops::Range<i64>, down: impl Fn(i64) -> bool) -> Vec<Sample> {
        ks.map(|k| {
            let mut x = s(k * SLOT_S, 0.0, 500.0, 0.0, 500.0, 90);
            x.grid_connected = !down(k);
            x
        })
        .collect()
    }

    #[test]
    fn outage_spanning_midnight_is_one() {
        let mut v = days(2, |ts| s(ts, 0.0, 500.0, 0.0, 0.0, 90));
        for x in &mut v {
            if (DAY - 1800..DAY + 1800).contains(&x.ts) {
                x.grid_connected = false;
            }
        }
        let a = analyse(&v, &[0, DAY, 2 * DAY], &sys());
        assert_eq!(a.outages.len(), 1);
        let o = &a.outages[0];
        assert!((o.minutes - 60.0).abs() < 1.0, "{}", o.minutes);
        assert_eq!((o.start, o.end), (DAY - 1800 - SLOT_S, DAY + 1800 - SLOT_S));
        assert!(o.complete);
    }

    #[test]
    fn outage_merges_short_reconnects() {
        // down 10..20, up 20..23 (90 s between the runs), down 23..30
        let v = grid(0..100, |k| (10..20).contains(&k) || (23..30).contains(&k));
        let a = analyse(&v, &[0, DAY], &sys());
        assert_eq!(a.outages.len(), 1);
        assert!(a.outages[0].complete);
        // up for 3 min between the runs
        let v = grid(0..100, |k| (10..20).contains(&k) || (26..30).contains(&k));
        assert_eq!(analyse(&v, &[0, DAY], &sys()).outages.len(), 2);
    }

    #[test]
    fn outage_at_range_edge_or_gap_incomplete() {
        // still down at the last sample
        let v = grid(0..100, |k| k >= 90);
        let a = analyse(&v, &[0, DAY], &sys());
        assert_eq!(a.outages.len(), 1);
        assert!(!a.outages[0].complete);
        // a 5 min hole in the data inside the outage
        let v: Vec<Sample> = grid(0..100, |k| (10..30).contains(&k)).into_iter().filter(|x| !(15 * SLOT_S..25 * SLOT_S).contains(&x.ts)).collect();
        let a = analyse(&v, &[0, DAY], &sys());
        assert_eq!(a.outages.len(), 1);
        assert!(!a.outages[0].complete);
        // already down at the start of the range
        let v = grid(0..100, |k| k < 10);
        assert!(!analyse(&v, &[0, DAY], &sys()).outages[0].complete);
    }

    #[test]
    fn outage_energy_and_soc() {
        let mut v = vec![s(0, 0.0, 800.0, 800.0, 0.0, 95)];
        for k in 1..=120 {
            let mut x = s(k * SLOT_S, 0.0, 1000.0, 0.0, 1000.0, (95 - k / 12) as u8);
            x.grid_connected = false;
            v.push(x);
        }
        v.push(s(121 * SLOT_S, 0.0, 800.0, 800.0, 0.0, 85));
        let o = &analyse(&v, &[0, DAY], &sys()).outages[0];
        assert!((o.kwh_from_battery - 1.0).abs() < 1e-6, "{}", o.kwh_from_battery);
        assert_eq!((o.soc_start, o.soc_end), (Some(95), Some(85)));
        assert!((o.avg_load_w - 1000.0).abs() < 1e-6);
        assert!((o.minutes - 60.0).abs() < 1e-6);
        assert!(o.complete);
    }
}

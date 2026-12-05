//! The running meter service: loads entries, vouchers and samples from the
//! store and ties the pure meter modules together into one view and the
//! alert step.

use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::{Mutex, MutexGuard, PoisonError};

use anyhow::anyhow;
use chrono::{Days, Local, NaiveTime, TimeZone};
use serde::Serialize;

use crate::aggregate::Sample;
use crate::config::{SystemConfig, Tariff};
use crate::energy::{Day, SLOT_S, analyse};
use crate::event::Event;
use crate::meter::alerts::{self, AlertInput, NO_FORECAST_TEXT, notice, step};
use crate::meter::forecast::{self, Estimate, Factor, Forecast, Rates};
use crate::meter::ledger::{self, Check, Gap, Interval, Ledger, Profile};
use crate::meter::vouchers::{self, VoucherCheck};
use crate::meter::{Entry, GAP_S, MeterSettings, NewEntry, STALE_ANCHOR_DAYS, Stage, Voucher, WORST_DAYS};
use crate::reports::local_midnights;
use crate::store::Store;

/// How long the analysed days and the factor are reused (ms).
const CACHE_MS: i64 = 3_600_000;
/// Intervals ending within this long before now are kept in the view (ms).
const KEEP_MS: i64 = 90 * 86_400_000;
/// How far back the ledger, samples and series ever reach (ms). Entries older
/// than this are left out of `core`, so an old anchor can never make it walk
/// hours, samples or gap fills over years.
const REACH_MS: i64 = 120 * DAY_MS;
const DAY_MS: i64 = 86_400_000;

#[derive(Clone, Debug, Serialize)]
pub struct EntryView {
    #[serde(flatten)]
    pub entry: Entry,
    pub check: Option<Check>,
}

/// A voucher with its full token: the web layer masks it for non-Admins.
#[derive(Clone, Debug, Serialize)]
pub struct VoucherView {
    #[serde(flatten)]
    pub voucher: Voucher,
    /// The entry that loaded it, if any.
    pub loaded_entry: Option<i64>,
    pub check: VoucherCheck,
}

#[derive(Clone, Debug, Serialize)]
pub struct MeterView {
    pub settings: MeterSettings,
    pub estimate: Option<Estimate>,
    pub rates: Option<Rates>,
    pub forecast: Option<Forecast>,
    pub factor: Factor,
    pub entries: Vec<EntryView>,
    pub intervals: Vec<Interval>,
    /// `[ts_ms, mid, low]`.
    pub series: Vec<[f64; 3]>,
    pub gaps: Vec<Gap>,
    pub vouchers: Vec<VoucherView>,
    /// kWh on vouchers bought but not yet loaded (not in the balance).
    pub in_hand_kwh: f64,
    pub stage: Stage,
    /// The latest entry with a balance, over all entries (even out of reach).
    pub last_anchor_ms: Option<i64>,
}

/// How much of the history `core` works over.
#[derive(Clone, Copy, PartialEq)]
enum Span {
    /// From the first anchor that still matters: every kept interval and
    /// check. Refreshes the factor cache.
    Full,
    /// As `Full`, but leaves the factor cache alone (entries not stored).
    Preview,
    /// From the latest anchor only: enough for the estimate. The factor
    /// comes from the cache (computed over `Full` when it is stale).
    Latest,
}

/// Everything derived from the entries, samples and days.
struct Core {
    /// The entries the ledger was built on.
    kept: Vec<Entry>,
    samples: Vec<Sample>,
    profile: Profile,
    ledger: Ledger,
    factor: Factor,
    scale: f64,
    rates: Option<Rates>,
    estimate: Option<Estimate>,
    forecast: Option<Forecast>,
}

pub struct MeterService {
    store: Store,
    tariffs: Vec<Tariff>,
    system: SystemConfig,
    /// `(computed at ms, days)`.
    cache: Mutex<Option<(i64, Vec<Day>)>>,
    /// `(computed at ms, entries fingerprint, factor)`.
    factor_cache: Mutex<Option<(i64, u64, Factor)>>,
}

/// Changes whenever anything about the entries the ledger uses changes.
fn fingerprint(entries: &[Entry]) -> u64 {
    let mut h = DefaultHasher::new();
    for e in entries {
        e.id.hash(&mut h);
        e.ts_ms.hash(&mut h);
        (e.kind as u8).hash(&mut h);
        e.balance_kwh.map(f64::to_bits).hash(&mut h);
        e.loaded_kwh.map(f64::to_bits).hash(&mut h);
        e.voucher_id.hash(&mut h);
        e.label.map(|l| l as u8).hash(&mut h);
    }
    h.finish()
}

/// The entries from `from` on (by `(ts_ms, id)`).
fn kept_from(entries: &[Entry], from: Option<&Entry>) -> Vec<Entry> {
    match from {
        Some(a) => entries.iter().filter(|e| (e.ts_ms, e.id) >= (a.ts_ms, a.id)).cloned().collect(),
        None => Vec::new(),
    }
}

fn secs(ms: i64) -> i64 {
    ms.div_euclid(1000)
}

/// The anchor before the oldest interval kept in the view: the latest anchor
/// at or before `KEEP_MS` ago, else the first anchor. `entries` are sorted.
fn first_anchor(entries: &[Entry], now_ms: i64) -> Option<&Entry> {
    let mut anchors = entries.iter().filter(|e| e.balance_kwh.is_some());
    let cutoff = now_ms - KEEP_MS;
    anchors.clone().rfind(|e| e.ts_ms <= cutoff).or_else(|| anchors.next())
}

/// Only a cache: a panic while it was held leaves nothing half-written that
/// matters, so a poisoned lock is used as it is rather than failing for good.
fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The time of the latest entry with a balance, over all entries.
fn last_anchor_ms(entries: &[Entry]) -> Option<i64> {
    entries.iter().filter(|e| e.balance_kwh.is_some()).map(|e| e.ts_ms).max()
}

/// What keeps the meter from being checked fully, as the daily notice to
/// send: no reading yet, or the latest over `STALE_ANCHOR_DAYS` old. `None`
/// without entries (the meter was never used).
fn stale_reading(entries: &[Entry], now_ms: i64) -> Option<String> {
    if entries.is_empty() {
        return None;
    }
    match last_anchor_ms(entries) {
        None => Some(alerts::no_reading_text(None)),
        Some(t) if now_ms - t > STALE_ANCHOR_DAYS * DAY_MS => Some(alerts::no_reading_text(Some((now_ms - t) / DAY_MS))),
        Some(_) => None,
    }
}

fn in_hand_kwh(vouchers: &[Voucher], entries: &[Entry]) -> f64 {
    vouchers::in_hand(vouchers, entries).iter().filter_map(|v| v.kwh).sum()
}

impl MeterService {
    pub fn new(store: Store, tariffs: Vec<Tariff>, system: SystemConfig) -> MeterService {
        MeterService { store, tariffs, system, cache: Mutex::new(None), factor_cache: Mutex::new(None) }
    }

    /// The analysed last `WORST_DAYS + 1` local days (today included), reused for an hour.
    fn days(&self, now_ms: i64) -> anyhow::Result<Vec<Day>> {
        if let Some((t, days)) = lock(&self.cache).as_ref()
            && (0..CACHE_MS).contains(&(now_ms - t))
        {
            return Ok(days.clone());
        }
        // Worked out without the lock held, so a failure here can't poison it.
        let today = Local
            .timestamp_millis_opt(now_ms)
            .single()
            .ok_or_else(|| anyhow!("invalid time {now_ms}"))?
            .date_naive();
        let n = WORST_DAYS + 1;
        let edges = local_midnights(today - Days::new(WORST_DAYS as u64), n);
        let samples = self.store.history(edges[0] - SLOT_S, edges[n] - 1, usize::MAX)?;
        // `analyse` gives the days oldest first, as `rates` and `profile` expect.
        let days = analyse(&samples, &edges, &self.system).days;
        *lock(&self.cache) = Some((now_ms, days.clone()));
        Ok(days)
    }

    /// Builds the ledger over the kept entries, loading the samples it needs.
    fn ledger(
        &self,
        entries: &[Entry],
        from: Option<&Entry>,
        p: &Profile,
        now_ms: i64,
    ) -> anyhow::Result<(Vec<Entry>, Vec<Sample>, Ledger)> {
        let kept = kept_from(entries, from);
        let samples = match from {
            // `used_between` needs a sample at or before the anchor.
            Some(a) => self.store.history(secs(a.ts_ms) - GAP_S, secs(now_ms), usize::MAX)?,
            None => Vec::new(),
        };
        let ledger = ledger::build(&kept, &samples, p);
        Ok((kept, samples, ledger))
    }

    /// The cached factor, if it is for these entries and under an hour old.
    fn cached_factor(&self, fp: u64, now_ms: i64) -> Option<Factor> {
        lock(&self.factor_cache)
            .as_ref()
            .filter(|(t, f, _)| *f == fp && (0..CACHE_MS).contains(&(now_ms - t)))
            .map(|(_, _, factor)| factor.clone())
    }

    fn store_factor(&self, fp: u64, factor: &Factor, now_ms: i64) {
        *lock(&self.factor_cache) = Some((now_ms, fp, factor.clone()));
    }

    /// The ledger, factor, rates, estimate and forecast for `entries` (sorted).
    ///
    /// Only entries from `REACH_MS` before now on are used: every look-back
    /// (sample loading, ledger, gap fills, series) starts at an anchor within
    /// reach, the oldest one that still matters. With no anchor within reach
    /// there is no estimate (it would be stale anyway) rather than one built
    /// over a span the samples no longer cover.
    fn core(&self, entries: &[Entry], settings: &MeterSettings, span: Span, now_ms: i64) -> anyhow::Result<Core> {
        let reach: Vec<Entry> = entries.iter().filter(|e| e.ts_ms >= now_ms - REACH_MS).cloned().collect();
        let entries = &reach[..];
        let days = self.days(now_ms)?;
        // The ledger and gap fills use unscaled rates; the factor ignores gap
        // intervals, so it does not depend on them.
        let worst = forecast::rates(&days, 1.0).map_or(0.0, |r| r.worst_kwh_day);
        let profile = forecast::profile(&days, worst);

        let fp = fingerprint(entries);
        let full = |this: &Self| this.ledger(entries, first_anchor(entries, now_ms), &profile, now_ms);
        let (kept, samples, ledger, factor) = match span {
            Span::Full | Span::Preview => {
                let (kept, samples, ledger) = full(self)?;
                let factor = forecast::factor(&ledger.intervals);
                if span == Span::Full {
                    self.store_factor(fp, &factor, now_ms);
                }
                (kept, samples, ledger, factor)
            }
            Span::Latest => {
                let factor = match self.cached_factor(fp, now_ms) {
                    Some(f) => f,
                    None => {
                        let f = forecast::factor(&full(self)?.2.intervals);
                        self.store_factor(fp, &f, now_ms);
                        f
                    }
                };
                let latest = entries.iter().rfind(|e| e.balance_kwh.is_some());
                let (kept, samples, ledger) = self.ledger(entries, latest, &profile, now_ms)?;
                (kept, samples, ledger, factor)
            }
        };
        let scale = factor.scale();
        let rates = forecast::rates(&days, scale);
        let estimate = forecast::estimate(&ledger, &samples, &profile, scale, now_ms);
        let forecast = estimate.as_ref().zip(rates.as_ref()).map(|(e, r)| forecast::forecast(e, r, settings));
        Ok(Core { kept, samples, profile, ledger, factor, scale, rates, estimate, forecast })
    }

    pub fn view(&self, now_ms: i64) -> anyhow::Result<MeterView> {
        let settings = self.store.meter_settings()?;
        let entries = self.store.meter_entries()?;
        let all_vouchers = self.store.meter_vouchers()?;
        let c = self.core(&entries, &settings, Span::Full, now_ms)?;
        let series = forecast::series(&c.ledger, &c.kept, &c.samples, &c.profile, c.scale, now_ms);

        let in_hand_kwh = in_hand_kwh(&all_vouchers, &entries);
        let last_anchor_ms = last_anchor_ms(&entries);
        // Vouchers come sorted by purchase: the ones before each are the earlier ones.
        let vouchers = all_vouchers
            .iter()
            .enumerate()
            .map(|(i, v)| VoucherView {
                voucher: v.clone(),
                loaded_entry: entries.iter().find(|e| e.voucher_id == Some(v.id)).map(|e| e.id),
                check: vouchers::check(v, &all_vouchers[..i], &self.tariffs),
            })
            .collect();
        let checks = &c.ledger.checks;
        let entries = entries
            .into_iter()
            .map(|entry| {
                let check = checks.iter().find(|(id, _)| *id == entry.id).map(|(_, ch)| ch.clone());
                EntryView { entry, check }
            })
            .collect();
        Ok(MeterView {
            settings,
            estimate: c.estimate,
            rates: c.rates,
            forecast: c.forecast,
            factor: c.factor,
            entries,
            intervals: c.ledger.intervals,
            series,
            gaps: c.ledger.gaps,
            vouchers,
            in_hand_kwh,
            stage: self.store.meter_alert_state()?.stage,
            last_anchor_ms,
        })
    }

    /// The check this entry would get, without storing it.
    pub fn preview(&self, e: &NewEntry, now_ms: i64) -> anyhow::Result<Option<Check>> {
        let settings = self.store.meter_settings()?;
        let mut entries = self.store.meter_entries()?;
        // The largest id: stored next, it sorts after entries at the same time.
        let id = entries.iter().map(|x| x.id).max().unwrap_or(0) + 1;
        entries.push(Entry {
            id,
            ts_ms: e.ts_ms,
            kind: e.kind,
            balance_kwh: e.balance_kwh,
            loaded_kwh: e.loaded_kwh,
            amount_rand: e.amount_rand,
            voucher_id: e.voucher_id,
            photo: e.photo.clone(),
            note: e.note.clone(),
            label: None,
            created_ms: now_ms,
            role: String::new(),
        });
        entries.sort_by_key(|x| (x.ts_ms, x.id));
        let c = self.core(&entries, &settings, Span::Preview, now_ms)?;
        Ok(c.ledger.checks.into_iter().find(|(i, _)| *i == id).map(|(_, ch)| ch))
    }

    /// Advances the stored alert state and returns the event to send, if any.
    ///
    /// Without an estimate (no anchor within reach) the stage is held as it
    /// is (R11). An estimate without a forecast (no use to forecast from) is
    /// still checked against a set floor. Whatever keeps the meter from being
    /// checked fully (no recent reading; no forecast and no floor set) is said
    /// in a daily notice when no alert went out, recording only the day sent.
    pub fn alert_tick(&self, now_ms: i64, summary_at: NaiveTime) -> anyhow::Result<Option<Event>> {
        let settings = self.store.meter_settings()?;
        let entries = self.store.meter_entries()?;
        let prev = self.store.meter_alert_state()?;
        let input = |estimate, forecast, in_hand_kwh| AlertInput {
            estimate,
            forecast,
            settings: &settings,
            latest_entry: entries.iter().map(|e| e.id).max(),
            in_hand_kwh,
            now_ms,
            summary_at,
        };
        let (next, event) = if !settings.enabled {
            // Turned off: `step` resets the state.
            step(&prev, &input(None, None, 0.0))
        } else {
            // Only the samples since the latest anchor; the factor is cached.
            let c = self.core(&entries, &settings, Span::Latest, now_ms)?;
            let mut missing = stale_reading(&entries, now_ms);
            let (next, event) = match (&c.estimate, &c.forecast, settings.floor_kwh) {
                (Some(e), Some(f), _) => {
                    let in_hand = in_hand_kwh(&self.store.meter_vouchers()?, &entries);
                    step(&prev, &input(Some(e), Some(f), in_hand))
                }
                // No use to forecast from, but below a set floor is still sent.
                // With no use the waits are infinite (or already past), which
                // is never a clear while below the floor.
                (Some(e), None, Some(floor)) if e.low <= floor => {
                    let none = forecast::Rates { typical_kwh_day: 0.0, worst_kwh_day: 0.0, days: 0 };
                    let f = forecast::forecast(e, &none, &settings);
                    let in_hand = in_hand_kwh(&self.store.meter_vouchers()?, &entries);
                    step(&prev, &input(Some(e), Some(&f), in_hand))
                }
                (Some(_), None, None) => {
                    missing = missing.or_else(|| Some(NO_FORECAST_TEXT.to_string()));
                    (prev.clone(), None)
                }
                // Nothing to go on: the stage is held as it is.
                _ => (prev.clone(), None),
            };
            match (event, missing) {
                (None, Some(text)) => match notice(&next, &text, now_ms, summary_at) {
                    Some((next, ev)) => (next, Some(ev)),
                    None => (next, None),
                },
                (event, _) => (next, event),
            }
        };
        if next != prev {
            self.store.put_meter_alert_state(&next)?;
        }
        Ok(event)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::aggregate::Sample;
    use crate::meter::forecast::Forecast;
    use crate::meter::{AlertState, EntryKind, MeterSettings, NewEntry, NewVoucher, Stage};
    use chrono::{Local, NaiveDate, NaiveTime, TimeZone};

    /// Unix seconds of a local wall-clock time on 10 January 2026.
    fn at(h: u32, m: u32) -> i64 {
        let t = NaiveDate::from_ymd_opt(2026, 1, 10).unwrap().and_hms_opt(h, m, 0).unwrap();
        Local.from_local_datetime(&t).earliest().unwrap().timestamp()
    }

    fn sample(ts: i64, import_kwh: f64) -> Sample {
        Sample {
            ts,
            n: 1,
            pv1_w: 0.0,
            pv2_w: 0.0,
            pv_w: 0.0,
            load_w: 500.0,
            grid_w: 500.0,
            battery_w: 0.0,
            inverter_w: 500.0,
            soc: 80,
            battery_v: 52.0,
            battery_temp_c: 25.0,
            grid_v: 230.0,
            grid_hz: 50.0,
            grid_connected: true,
            inverter_state: 2,
            dc_temp_c: 40.0,
            radiator_temp_c: 35.0,
            fault_bits: 0,
            day_pv_kwh: 0.0,
            day_load_kwh: 0.0,
            day_grid_import_kwh: import_kwh as f32,
            day_grid_export_kwh: 0.0,
            day_battery_charge_kwh: 0.0,
            day_battery_discharge_kwh: 0.0,
            grid_v_min: None,
            grid_v_max: None,
            grid_hz_min: None,
            grid_hz_max: None,
        }
    }

    fn tmp() -> (tempfile::TempDir, Store, MeterService) {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("db.sqlite")).unwrap();
        let svc = MeterService::new(store.clone(), Vec::new(), SystemConfig::default());
        (dir, store, svc)
    }

    /// Samples every 30 s from 05:00 to 07:00 (500 W load); the import
    /// counter rises 10 kWh from 05:30 to 07:00.
    fn fill(store: &Store) {
        let (from, anchor, to) = (at(5, 0), at(5, 30), at(7, 0));
        let mut t = from;
        while t <= to {
            store.insert_sample(&sample(t, 5.0 + (t - anchor) as f64 * 10.0 / 5400.0)).unwrap();
            t += 30;
        }
    }

    fn reading(ts_s: i64, balance: f64) -> NewEntry {
        NewEntry {
            ts_ms: ts_s * 1000,
            kind: EntryKind::Reading,
            balance_kwh: Some(balance),
            loaded_kwh: None,
            amount_rand: None,
            voucher_id: None,
            photo: None,
            note: None,
        }
    }

    fn voucher(kwh: f64) -> NewVoucher {
        NewVoucher {
            purchased_ms: at(6, 0) * 1000,
            vendor: None,
            amount_rand: None,
            kwh: Some(kwh),
            service_rand: None,
            other_rand: None,
            token: Some("11112222333344445555".into()),
            photo: None,
            note: None,
        }
    }

    fn now() -> i64 {
        at(7, 0) * 1000
    }

    #[test]
    fn view_empty_store() {
        let (_d, _store, svc) = tmp();
        let v = svc.view(now()).unwrap();
        assert_eq!(v.estimate, None);
        assert_eq!(v.forecast, None);
        assert_eq!(v.stage, Stage::Quiet);
        assert!(v.entries.is_empty() && v.intervals.is_empty() && v.series.is_empty());
        assert!(v.gaps.is_empty() && v.vouchers.is_empty());
        assert_eq!(v.in_hand_kwh, 0.0);
    }

    #[test]
    fn an_ancient_anchor_is_out_of_reach() {
        let (_d, store, svc) = tmp();
        fill(&store);
        store.add_meter_entry(&reading(0, 170.0), "admin", 0).unwrap();
        store.add_meter_entry(&reading(3_600, 160.0), "admin", 0).unwrap();
        let started = std::time::Instant::now();
        let v = svc.view(now()).unwrap();
        assert_eq!(svc.alert_tick(now(), NaiveTime::from_hms_opt(18, 0, 0).unwrap()).unwrap(), None);
        assert!(started.elapsed() < std::time::Duration::from_secs(2), "{:?}", started.elapsed());
        assert_eq!(v.estimate, None);
        assert!(v.series.is_empty() && v.intervals.is_empty());
        // Still listed.
        assert_eq!(v.entries.len(), 2);
    }

    #[test]
    fn the_oldest_anchor_within_reach_is_used() {
        let (_d, store, svc) = tmp();
        fill(&store);
        store.add_meter_entry(&reading(0, 999.0), "admin", 0).unwrap();
        store.add_meter_entry(&reading(at(5, 30), 170.0), "admin", 0).unwrap();
        let started = std::time::Instant::now();
        let v = svc.view(now()).unwrap();
        assert!(started.elapsed() < std::time::Duration::from_secs(2), "{:?}", started.elapsed());
        let e = v.estimate.expect("estimate");
        assert!((e.mid - 160.0).abs() < 1e-3, "{e:?}");
        assert!(v.series.iter().all(|p| p[0] >= (at(5, 30) * 1000) as f64), "{:?}", v.series.first());
        // The ancient anchor is not checked against.
        assert_eq!(v.entries[1].check, None);
    }

    #[test]
    fn view_estimates_from_anchor() {
        let (_d, store, svc) = tmp();
        fill(&store);
        store.add_meter_entry(&reading(at(5, 30), 170.0), "admin", 0).unwrap();
        let v = svc.view(now()).unwrap();
        let e = v.estimate.expect("estimate");
        assert!((e.mid - 160.0).abs() < 1e-3, "{e:?}");
        assert!(!v.series.is_empty());
        assert_eq!(v.entries.len(), 1);
        assert_eq!(v.entries[0].check, None);
        // A rate from the 500 W load: 12 kWh a day.
        let r = v.rates.expect("rates");
        assert!((r.typical_kwh_day - 12.0).abs() < 1e-6, "{r:?}");
        assert!(v.forecast.is_some());
    }

    #[test]
    fn in_hand_not_in_balance() {
        let (_d, store, svc) = tmp();
        fill(&store);
        store.add_meter_entry(&reading(at(5, 30), 170.0), "admin", 0).unwrap();
        let before = svc.view(now()).unwrap().estimate.unwrap().mid;
        let id = store.add_meter_voucher(&voucher(370.0), "user", 0).unwrap();
        let v = svc.view(now()).unwrap();
        assert_eq!(v.in_hand_kwh, 370.0);
        assert_eq!(v.estimate.unwrap().mid, before);
        assert_eq!(v.vouchers.len(), 1);
        assert_eq!(v.vouchers[0].voucher.id, id);
        assert_eq!(v.vouchers[0].loaded_entry, None);
        // The service returns the full token; the web layer masks it.
        assert_eq!(v.vouchers[0].voucher.token.as_deref(), Some("11112222333344445555"));
    }

    #[test]
    fn loaded_voucher_names_its_entry() {
        let (_d, store, svc) = tmp();
        let vid = store.add_meter_voucher(&voucher(50.0), "user", 0).unwrap();
        let mut e = reading(at(6, 30), 220.0);
        e.kind = EntryKind::Topup;
        e.loaded_kwh = Some(50.0);
        e.voucher_id = Some(vid);
        let eid = store.add_meter_entry(&e, "user", 0).unwrap();
        let v = svc.view(now()).unwrap();
        assert_eq!(v.vouchers[0].loaded_entry, Some(eid));
        assert_eq!(v.in_hand_kwh, 0.0);
    }

    #[test]
    fn preview_matches_saved_check() {
        let (_d, store, svc) = tmp();
        fill(&store);
        store.add_meter_entry(&reading(at(5, 30), 170.0), "admin", 0).unwrap();
        let e = reading(at(6, 45), 158.0);
        let preview = svc.preview(&e, now()).unwrap().expect("a check");
        let id = store.add_meter_entry(&e, "user", 0).unwrap();
        let v = svc.view(now()).unwrap();
        let saved = v.entries.iter().find(|x| x.entry.id == id).unwrap().check.clone();
        assert_eq!(Some(preview), saved);
    }

    #[test]
    fn preview_without_balance_has_no_check() {
        let (_d, store, svc) = tmp();
        fill(&store);
        store.add_meter_entry(&reading(at(5, 30), 170.0), "admin", 0).unwrap();
        let mut e = reading(at(6, 45), 0.0);
        e.kind = EntryKind::Topup;
        e.balance_kwh = None;
        e.loaded_kwh = Some(20.0);
        assert_eq!(svc.preview(&e, now()).unwrap(), None);
    }

    fn summary_at() -> NaiveTime {
        NaiveTime::from_hms_opt(7, 0, 0).unwrap()
    }

    #[test]
    fn alert_tick_persists_state() {
        let (_d, store, svc) = tmp();
        fill(&store);
        // 160 kWh left, a floor of 100 and 12 kWh a day: 5 days, so warned.
        store.put_meter_settings(&MeterSettings { floor_kwh: Some(100.0), ..Default::default() }).unwrap();
        let id = store.add_meter_entry(&reading(at(5, 30), 170.0), "admin", 0).unwrap();
        let ev = svc.alert_tick(now(), summary_at()).unwrap().expect("an event");
        assert_eq!(ev.kind, crate::event::EventKind::MeterLow);
        let s = store.meter_alert_state().unwrap();
        assert_eq!(s.sent, Stage::Warned);
        assert_eq!(s.stage, Stage::Warned);
        assert_eq!(s.armed_entry, Some(id));
        assert_eq!(svc.view(now()).unwrap().stage, Stage::Warned);
        // Already sent today: nothing more.
        assert!(svc.alert_tick(now() + 60_000, summary_at()).unwrap().is_none());
    }

    #[test]
    fn alert_tick_keeps_state_without_forecast() {
        let (_d, store, svc) = tmp();
        // An anchor but no samples: an estimate, but no rates, so no forecast.
        store.add_meter_entry(&reading(at(5, 30), 170.0), "admin", 0).unwrap();
        let held = AlertState {
            stage: Stage::Reminding,
            sent: Stage::Reminding,
            last_sent_day: NaiveDate::from_ymd_opt(2026, 1, 9),
            armed_entry: Some(1),
        };
        store.put_meter_alert_state(&held).unwrap();
        let v = svc.view(now()).unwrap();
        assert!(v.estimate.is_some() && v.forecast.is_none());
        // No floor set: a daily notice that it can't forecast, and only the
        // day it was sent is saved.
        let ev = svc.alert_tick(now(), summary_at()).unwrap().expect("a notice");
        assert_eq!(ev.kind, crate::event::EventKind::MeterReminder);
        assert_eq!(ev.data["text"], crate::meter::alerts::NO_FORECAST_TEXT);
        let day = NaiveDate::from_ymd_opt(2026, 1, 10);
        assert_eq!(store.meter_alert_state().unwrap(), AlertState { last_sent_day: day, ..held.clone() });
        assert!(svc.alert_tick(now() + 60_000, summary_at()).unwrap().is_none());
        // Before the summary time nothing changes.
        store.put_meter_alert_state(&held).unwrap();
        assert!(svc.alert_tick(now(), NaiveTime::from_hms_opt(18, 0, 0).unwrap()).unwrap().is_none());
        assert_eq!(store.meter_alert_state().unwrap(), held);

        // Turned off: the state resets and is saved.
        store.put_meter_settings(&MeterSettings { enabled: false, ..Default::default() }).unwrap();
        assert!(svc.alert_tick(now(), summary_at()).unwrap().is_none());
        assert_eq!(store.meter_alert_state().unwrap(), AlertState::default());
    }

    #[test]
    fn below_a_set_floor_without_forecast_is_sent() {
        let (_d, store, svc) = tmp();
        // No samples: an estimate of 170 kWh, but no rates to forecast from.
        let id = store.add_meter_entry(&reading(at(5, 30), 170.0), "admin", 0).unwrap();
        store.put_meter_settings(&MeterSettings { floor_kwh: Some(100.0), ..Default::default() }).unwrap();
        // Above the floor: nothing, and the state is left alone.
        assert!(svc.alert_tick(now(), summary_at()).unwrap().is_none());
        assert_eq!(store.meter_alert_state().unwrap(), AlertState::default());
        // Below it: sent at once, even before the summary time.
        store.put_meter_settings(&MeterSettings { floor_kwh: Some(200.0), ..Default::default() }).unwrap();
        let early = NaiveTime::from_hms_opt(18, 0, 0).unwrap();
        let ev = svc.alert_tick(now(), early).unwrap().expect("below the floor");
        assert_eq!(ev.kind, crate::event::EventKind::MeterBelowFloor);
        assert_eq!(ev.data["text"], "Prepaid meter below the 200 kWh floor: about 170 kWh left. Top up now.");
        let s = store.meter_alert_state().unwrap();
        assert_eq!((s.stage, s.sent, s.armed_entry), (Stage::BelowFloor, Stage::BelowFloor, Some(id)));
        assert!(svc.alert_tick(now() + 60_000, early).unwrap().is_none());
    }

    #[test]
    fn no_recent_reading_sends_a_daily_notice() {
        let (_d, store, svc) = tmp();
        // No entries: nothing to say.
        assert!(svc.alert_tick(now(), summary_at()).unwrap().is_none());
        // Only a top-up without a balance: no reading yet.
        let mut t = reading(at(5, 0), 0.0);
        t.kind = EntryKind::Topup;
        t.balance_kwh = None;
        t.loaded_kwh = Some(50.0);
        store.add_meter_entry(&t, "admin", 0).unwrap();
        let ev = svc.alert_tick(now(), summary_at()).unwrap().expect("a notice");
        assert_eq!(ev.kind, crate::event::EventKind::MeterReminder);
        assert_eq!(ev.data["text"], crate::meter::alerts::no_reading_text(None));
        assert!(svc.alert_tick(now() + 60_000, summary_at()).unwrap().is_none());
    }

    #[test]
    fn an_anchor_out_of_reach_sends_a_notice_and_keeps_the_stage() {
        let (_d, store, svc) = tmp();
        let old = now() - 130 * 86_400_000;
        store.add_meter_entry(&reading(old / 1000, 170.0), "admin", 0).unwrap();
        let held = AlertState {
            stage: Stage::Reminding,
            sent: Stage::Reminding,
            last_sent_day: NaiveDate::from_ymd_opt(2026, 1, 9),
            armed_entry: Some(1),
        };
        store.put_meter_alert_state(&held).unwrap();
        assert_eq!(svc.view(now()).unwrap().estimate, None);
        assert_eq!(svc.view(now()).unwrap().last_anchor_ms, Some(old));
        // Before the summary time: nothing, nothing saved.
        assert!(svc.alert_tick(now(), NaiveTime::from_hms_opt(18, 0, 0).unwrap()).unwrap().is_none());
        assert_eq!(store.meter_alert_state().unwrap(), held);
        let ev = svc.alert_tick(now(), summary_at()).unwrap().expect("a notice");
        assert_eq!(ev.kind, crate::event::EventKind::MeterReminder);
        assert_eq!(
            ev.data["text"],
            "No meter reading for 130 days — log one so Shedwatch can keep warning you before the floor."
        );
        // R11: the stage and what was sent are kept; only the day is saved.
        let day = NaiveDate::from_ymd_opt(2026, 1, 10);
        assert_eq!(store.meter_alert_state().unwrap(), AlertState { last_sent_day: day, ..held.clone() });
        assert!(svc.alert_tick(now() + 60_000, summary_at()).unwrap().is_none());
        // Turned off: no notice.
        store.put_meter_settings(&MeterSettings { enabled: false, ..Default::default() }).unwrap();
        store.put_meter_alert_state(&held).unwrap();
        assert!(svc.alert_tick(now(), summary_at()).unwrap().is_none());
    }

    #[test]
    fn a_stale_anchor_within_reach_also_sends_the_notice() {
        let (_d, store, svc) = tmp();
        let old = now() - 40 * 86_400_000;
        store.add_meter_entry(&reading(old / 1000, 170.0), "admin", 0).unwrap();
        store.put_meter_settings(&MeterSettings { floor_kwh: Some(100.0), ..Default::default() }).unwrap();
        let v = svc.view(now()).unwrap();
        assert!(v.estimate.is_some());
        assert_eq!(v.last_anchor_ms, Some(old));
        let ev = svc.alert_tick(now(), summary_at()).unwrap().expect("a notice");
        assert_eq!(ev.data["text"], crate::meter::alerts::no_reading_text(Some(40)));
        // A fresh reading: no notice.
        let (_d, store, svc) = tmp();
        store.add_meter_entry(&reading(at(5, 30), 170.0), "admin", 0).unwrap();
        store.put_meter_settings(&MeterSettings { floor_kwh: Some(100.0), ..Default::default() }).unwrap();
        assert!(svc.alert_tick(now(), summary_at()).unwrap().is_none());
    }

    #[test]
    fn a_poisoned_cache_does_not_silence_the_meter() {
        let (_d, store, svc) = tmp();
        fill(&store);
        store.add_meter_entry(&reading(at(5, 30), 170.0), "admin", 0).unwrap();
        std::thread::scope(|s| {
            let r = s
                .spawn(|| {
                    let _a = svc.cache.lock().unwrap();
                    let _b = svc.factor_cache.lock().unwrap();
                    panic!("poison the caches");
                })
                .join();
            assert!(r.is_err());
        });
        assert!(svc.cache.is_poisoned() && svc.factor_cache.is_poisoned());
        assert!(svc.view(now()).unwrap().estimate.is_some());
        svc.alert_tick(now(), summary_at()).unwrap();
    }

    fn cached(svc: &MeterService) -> (i64, u64, Option<f64>) {
        let c = svc.factor_cache.lock().unwrap();
        let (t, fp, f) = c.as_ref().expect("a cached factor");
        (*t, *fp, f.value)
    }

    #[test]
    fn alert_tick_uses_cached_factor() {
        let (_d, store, svc) = tmp();
        // 20 kWh an hour from 05:00 to 07:00: 30 kWh between the two readings.
        let mut t = at(5, 0);
        while t <= at(7, 0) {
            store.insert_sample(&sample(t, 50.0 + (t - at(5, 0)) as f64 * 20.0 / 3600.0)).unwrap();
            t += 30;
        }
        store.add_meter_entry(&reading(at(5, 0), 200.0), "admin", 0).unwrap();
        let id = store.add_meter_entry(&reading(at(6, 30), 167.0), "admin", 0).unwrap();

        // The tick computes the factor over the full ledger once: 33 / 30.
        svc.alert_tick(now(), summary_at()).unwrap();
        let (t0, fp0, f0) = cached(&svc);
        assert_eq!(t0, now());
        assert!((f0.unwrap() - 1.1).abs() < 1e-3, "{f0:?}");
        assert_eq!(svc.view(now()).unwrap().factor.value, f0);

        // The next tick reuses it.
        svc.alert_tick(now() + 60_000, summary_at()).unwrap();
        assert_eq!(cached(&svc).0, now(), "the view stored it at now(); not recomputed");

        // Editing an entry invalidates it.
        store.edit_meter_entry(id, &reading(at(6, 30), 170.0), None).unwrap();
        svc.alert_tick(now() + 120_000, summary_at()).unwrap();
        let (t1, fp1, f1) = cached(&svc);
        assert_eq!(t1, now() + 120_000);
        assert_ne!(fp1, fp0);
        assert!((f1.unwrap() - 1.0).abs() < 1e-3, "{f1:?}");

        // And it expires after an hour.
        svc.alert_tick(now() + 120_000 + CACHE_MS, summary_at()).unwrap();
        assert_eq!(cached(&svc).0, now() + 120_000 + CACHE_MS);
    }

    #[test]
    fn tick_estimate_matches_view() {
        let (_d, store, svc) = tmp();
        fill(&store);
        store.add_meter_entry(&reading(at(5, 0), 175.0), "admin", 0).unwrap();
        store.add_meter_entry(&reading(at(5, 30), 170.0), "admin", 0).unwrap();
        let entries = store.meter_entries().unwrap();
        let settings = store.meter_settings().unwrap();
        let full = svc.core(&entries, &settings, Span::Full, now()).unwrap();
        let latest = svc.core(&entries, &settings, Span::Latest, now()).unwrap();
        assert_eq!(latest.estimate, full.estimate);
        assert_eq!(latest.forecast, full.forecast);
        // Only the samples since the latest anchor (less `GAP_S`) were loaded.
        assert!(latest.samples[0].ts >= at(5, 30) - GAP_S);
        assert!(full.samples[0].ts < at(5, 30) - GAP_S);
    }

    #[test]
    fn view_serializes_without_non_finite_numbers() {
        let (_d, store, svc) = tmp();
        fill(&store);
        store.add_meter_entry(&reading(at(5, 30), 170.0), "admin", 0).unwrap();
        let mut v = svc.view(now()).unwrap();
        v.forecast = Some(Forecast {
            floor_kwh: 40.0,
            floor_default: true,
            typical_days: f64::INFINITY,
            pess_days: f64::NEG_INFINITY,
            typical_at_ms: i64::MAX,
            pess_at_ms: now(),
        });
        let json = serde_json::to_string(&v).unwrap();
        assert!(!json.contains("inf") && !json.contains("NaN"), "{json}");
        let val: serde_json::Value = serde_json::from_str(&json).unwrap();
        let f = &val["forecast"];
        assert!(f["typical_days"].is_null() && f["pess_days"].is_null() && f["typical_at_ms"].is_null());
        assert_eq!(f["pess_at_ms"], now());
        assert_eq!(val["stage"], "quiet");
        assert!((val["estimate"]["mid"].as_f64().unwrap() - 160.0).abs() < 1e-3);
        // Entries are flattened, with their check alongside.
        assert_eq!(val["entries"][0]["kind"], "reading");
        assert!(val["entries"][0].get("check").is_some());
    }
}

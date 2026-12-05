//! Runs the scheduled alerts: once a minute it checks whether a report is
//! due and, if so, analyses recent stored data and stores and sends the event.
//! The daily summary covers yesterday. It also keeps the battery capacity
//! estimate up to date for the alert task. With a location configured, the
//! summary ends with today's forecast and refill estimate.

use std::sync::Arc;
use std::time::Duration;

use chrono::{Datelike, Local, NaiveDate, NaiveTime, TimeZone};
use tokio::sync::watch;

use crate::alerts::battery_params;
use crate::clock::now_ms;
use crate::config::{Config, SystemConfig, Tariff, parse_hhmm};
use crate::cost::price_days;
use crate::discord::DiscordHandle;
use crate::energy::{Analysis, analyse};
use crate::event::{Event, EventKind};
use crate::forecast::{ForecastService, Held};
use crate::meter::alerts::summary_line;
use crate::meter::service::MeterService;
use crate::outlook::{Outlook, day_radiation, morning_data, morning_text, refill, solar_factor, typical_load};
use crate::poller::SettingsSnapshot;
use crate::reports::{MIN_NIGHT_COVERAGE, daily_summary, due, evening_check, local_midnights};
use crate::store::Store;

const WAKE: Duration = Duration::from_secs(60);
/// Days of history analysed for the typical night and the capacity estimate.
const ANALYSIS_DAYS: usize = 8;
/// The latest stored sample must be this recent to give the SoC.
const MAX_SAMPLE_AGE_S: i64 = 10 * 60;
/// One stored slot (s); the analysis takes one sample before the first edge.
const SLOT_S: i64 = 30;
/// The morning forecast is refreshed first if older than this (ms).
const MORNING_MAX_AGE_MS: i64 = 1_800_000;
/// The whole morning forecast step gives up after this; the summary goes without.
const MORNING_TIMEOUT: Duration = Duration::from_secs(20);

/// Analyses the last `ANALYSIS_DAYS` local days up to `now_ms`.
fn analyse_recent(store: &Store, system: &SystemConfig, now_ms: i64) -> anyhow::Result<Analysis> {
    let today = Local
        .timestamp_millis_opt(now_ms)
        .single()
        .ok_or_else(|| anyhow::anyhow!("invalid time {now_ms}"))?
        .date_naive();
    let first = today - chrono::Days::new(ANALYSIS_DAYS as u64 - 1);
    let edges = local_midnights(first, ANALYSIS_DAYS);
    let samples = store.history(edges[0] - SLOT_S, edges[ANALYSIS_DAYS] - 1, usize::MAX)?;
    Ok(analyse(&samples, &edges, system))
}

/// Smallest believable battery capacity estimate (kWh); less counts as unknown.
pub const MIN_ESTIMATE_KWH: f64 = 1.0;

fn believable_kwh(k: f64) -> Option<f64> {
    (k >= MIN_ESTIMATE_KWH).then_some(k)
}

/// The capacity estimate in kWh; below `MIN_ESTIMATE_KWH` counts as unknown.
fn estimate_kwh(a: &Analysis) -> Option<f64> {
    a.capacity_estimate.as_ref().and_then(|c| believable_kwh(c.kwh))
}

/// SoC and grid state of the latest stored sample, if it is recent enough.
fn latest_state(store: &Store, now_ms: i64) -> anyhow::Result<Option<(u8, bool)>> {
    let now_s = now_ms.div_euclid(1000);
    Ok(store.history(now_s - MAX_SAMPLE_AGE_S, now_s, usize::MAX)?.last().map(|s| (s.soc, s.grid_connected)))
}

/// Outcome of one evening run.
#[derive(Debug, Default)]
struct Evening {
    capacity_estimate: Option<f64>,
    event: Option<Event>,
    /// Why no event was produced, for the log.
    note: Option<String>,
    /// Not done for the day: try again next minute while still due.
    retry: bool,
}

/// The evening analysis and backup check, without I/O beyond the store.
fn evening(
    store: &Store,
    system: &SystemConfig,
    shutdown_soc_reg: Option<u16>,
    check: bool,
    now_ms: i64,
) -> anyhow::Result<Evening> {
    let a = analyse_recent(store, system, now_ms)?;
    let est = estimate_kwh(&a);
    let mut out = Evening { capacity_estimate: est, ..Default::default() };
    if !check {
        return Ok(out);
    }
    let p = battery_params(system, shutdown_soc_reg, est);
    let Some(capacity) = p.capacity_kwh else {
        out.note = Some("battery capacity unknown; staying silent".into());
        return Ok(out);
    };
    let Some((soc, grid_connected)) = latest_state(store, now_ms)? else {
        out.note = Some("no sample in the last 10 min; retrying".into());
        out.retry = true;
        return Ok(out);
    };
    if !grid_connected {
        out.note = Some("grid down; runtime alert covers it".into());
        return Ok(out);
    }
    match evening_check(soc, p.floor, capacity, p.efficiency, &a.nights, now_ms) {
        Some((message, data)) => {
            out.event = Some(Event { id: None, ts_ms: now_ms, kind: EventKind::BackupShort, message, data });
        }
        None => {
            let usable = a.nights.iter().filter(|n| n.coverage >= MIN_NIGHT_COVERAGE).count();
            out.note = Some(if usable == 0 {
                "no usable nights in the last week; silent".into()
            } else {
                format!("battery at {soc}% reaches sunrise ({usable} nights); silent")
            });
        }
    }
    Ok(out)
}

/// The daily summary event for the local day before `now_ms`. Analyses from
/// the 1st of that day's month so the tariff blocks start in the right place.
/// With the meter enabled and an estimate to give, a meter line follows.
fn summary(
    store: &Store,
    system: &SystemConfig,
    tariffs: &[Tariff],
    meter: &MeterService,
    now_ms: i64,
) -> anyhow::Result<Event> {
    let today = local_day(now_ms).ok_or_else(|| anyhow::anyhow!("invalid time {now_ms}"))?;
    let yesterday = today.pred_opt().ok_or_else(|| anyhow::anyhow!("no day before {today}"))?;
    let first = yesterday.with_day(1).expect("day 1 exists");
    let n_days = (today - first).num_days() as usize;
    let edges = local_midnights(first, n_days);
    let samples = store.history(edges[0] - SLOT_S, edges[n_days] - 1, usize::MAX)?;
    let a = analyse(&samples, &edges, system);
    let dates: Vec<NaiveDate> = first.iter_days().take(n_days).collect();
    let priced = |kwh: fn(&crate::energy::Day) -> f64| {
        let days: Vec<(NaiveDate, f64)> = dates.iter().zip(&a.days).map(|(&d, day)| (d, kwh(day))).collect();
        price_days(&days, tariffs).last().copied().flatten()
    };
    let grid = priced(|d| d.totals.import);
    let without = priced(|d| d.totals.load);
    let day = a.days.last().ok_or_else(|| anyhow::anyhow!("no day analysed"))?;
    let outages: Vec<_> = a.outages.iter().filter(|o| o.start >= day.start && o.start < day.end).cloned().collect();
    let (message, mut data) = daily_summary(day, grid, without, &outages, yesterday);
    if let Some(line) = meter_line(meter, now_ms) {
        let text = format!("{}\n{line}", data["text"].as_str().unwrap_or(""));
        data["text"] = serde_json::Value::String(text);
    }
    Ok(Event { id: None, ts_ms: now_ms, kind: EventKind::DailySummary, message, data })
}

/// The meter line for the summary; a meter failure only drops the line.
fn meter_line(meter: &MeterService, now_ms: i64) -> Option<String> {
    match meter.view(now_ms) {
        Ok(v) if v.settings.enabled => summary_line(v.estimate.as_ref(), v.forecast.as_ref()),
        Ok(_) => None,
        Err(e) => {
            tracing::error!("scheduler: meter estimate for the summary failed: {e:#}");
            None
        }
    }
}

/// Today's outlook from a held forecast, the battery capacity (kWh), the
/// latest SoC and the typical hourly load. A refill estimate needs the SoC,
/// the capacity and a solar factor.
fn build_outlook(
    h: &Held,
    pv_kwp: Option<f64>,
    soc: Option<u8>,
    capacity_kwh: Option<f64>,
    load: &[Option<f64>],
    now_ms: i64,
) -> Outlook {
    let edges = local_midnights(h.raw.today.date, 1);
    let (day_start, day_end) = (edges[0], edges[1]);
    let rad = &h.raw.radiation;
    let factor = solar_factor(&h.calibration, pv_kwp);
    let solar_kwh = factor.zip(day_radiation(rad, day_start, day_end)).map(|((f, _), r)| f * r);
    let refill = match (soc, capacity_kwh, factor.filter(|_| solar_kwh.is_some())) {
        (Some(soc), Some(cap), Some((f, _))) => {
            Some(refill(now_ms.div_euclid(1000), soc, cap, f, rad, day_end, load, day_start))
        }
        _ => None,
    };
    Outlook {
        weather: h.raw.today.clone(),
        solar_kwh,
        calibrated: factor.is_some_and(|(_, c)| c),
        soc,
        refill,
    }
}

/// Today's outlook for the morning summary: the forecast refreshed if older
/// than 30 min, plus the battery state from the store. None when no forecast
/// is available or the whole step takes longer than `MORNING_TIMEOUT`. If the
/// battery state can't be read the weather and solar still go out, without SoC.
async fn morning_outlook(
    store: &Store,
    system: &SystemConfig,
    forecast: &ForecastService,
    now_ms: i64,
) -> Option<Outlook> {
    let step = async {
        let h = forecast.fresh(now_ms, MORNING_MAX_AGE_MS).await?;
        let (st, sys) = (store.clone(), system.clone());
        let (capacity, load, soc) = blocking("morning outlook", move || {
            let a = analyse_recent(&st, &sys, now_ms)?;
            let capacity = sys.battery_kwh.or_else(|| estimate_kwh(&a));
            let soc = latest_state(&st, now_ms)?.map(|(soc, _)| soc);
            Ok((capacity, typical_load(&a.days), soc))
        })
        .await
        // `blocking` has logged the error (it never carries the location).
        .unwrap_or_else(|| (system.battery_kwh, Vec::new(), None));
        Some(build_outlook(&h, system.pv_kwp, soc, capacity, &load, now_ms))
    };
    match tokio::time::timeout(MORNING_TIMEOUT, step).await {
        Ok(o) => o,
        Err(_) => {
            tracing::warn!("scheduler: morning forecast timed out; summary sent without it");
            None
        }
    }
}

/// Appends the forecast lines to the summary text and puts the forecast in its data.
fn add_forecast(text_and_data: &mut (String, serde_json::Value), o: Option<&Outlook>) {
    let (text, data) = text_and_data;
    text.push_str("\n\n");
    text.push_str(&morning_text(o));
    data["text"] = serde_json::Value::String(text.clone());
    data["forecast"] = morning_data(o);
}

/// The summary event with today's forecast added, only when a location is configured.
async fn with_forecast(
    mut event: Event,
    store: &Store,
    system: &SystemConfig,
    forecast: &ForecastService,
    now_ms: i64,
) -> Event {
    if !forecast.configured() {
        return event;
    }
    let o = morning_outlook(store, system, forecast, now_ms).await;
    let text = event.data["text"].as_str().unwrap_or("").to_string();
    let mut td = (text, std::mem::take(&mut event.data));
    add_forecast(&mut td, o.as_ref());
    event.data = td.1;
    event
}

fn local_day(ts_ms: i64) -> Option<NaiveDate> {
    Local.timestamp_millis_opt(ts_ms).single().map(|d| d.date_naive())
}

async fn blocking<T: Send + 'static>(
    what: &str,
    f: impl FnOnce() -> anyhow::Result<T> + Send + 'static,
) -> Option<T> {
    match tokio::task::spawn_blocking(f).await {
        Ok(Ok(v)) => Some(v),
        Ok(Err(e)) => {
            tracing::error!("scheduler: {what} failed: {e:#}");
            None
        }
        Err(e) => {
            tracing::error!("scheduler: {what} task failed: {e}");
            None
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub async fn run(
    store: Store,
    discord: DiscordHandle,
    settings: watch::Receiver<Option<SettingsSnapshot>>,
    cfg: Config,
    est_tx: watch::Sender<Option<f64>>,
    forecast: Arc<ForecastService>,
    meter: Arc<MeterService>,
    mut stop: watch::Receiver<bool>,
) {
    let system = cfg.system.clone();
    // Validated at load; the fallback only covers configs built in code.
    let evening_at = parse_hhmm(&cfg.alerts.evening_check_at).unwrap_or(NaiveTime::from_hms_opt(21, 0, 0).unwrap());
    let summary_at = parse_hhmm(&cfg.alerts.daily_summary_at).unwrap_or(NaiveTime::from_hms_opt(7, 0, 0).unwrap());
    let send_est = |est: Option<f64>| {
        est_tx.send_if_modified(|cur| {
            let changed = *cur != est;
            *cur = est;
            changed
        });
    };

    let st = store.clone();
    let mut last_evening: Option<NaiveDate> =
        blocking("reading last backup check", move || st.last_event_ms(EventKind::BackupShort))
            .await
            .flatten()
            .and_then(local_day);
    let st = store.clone();
    let mut last_summary: Option<NaiveDate> =
        blocking("reading last daily summary", move || st.last_event_ms(EventKind::DailySummary))
            .await
            .flatten()
            .and_then(local_day);

    // The capacity estimate once at start.
    let (st, sys) = (store.clone(), system.clone());
    if let Some(a) = blocking("start-up analysis", move || analyse_recent(&st, &sys, now_ms())).await {
        let est = estimate_kwh(&a);
        tracing::info!("scheduler: capacity estimate {}", est.map_or("unknown".into(), |k| format!("{k:.1} kWh")));
        send_est(est);
    }

    let mut tick = tokio::time::interval(WAKE);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            _ = tick.tick() => {}
            _ = stop.changed() => break,
        }
        let now = now_ms();
        let Some(local_now) = Local.timestamp_millis_opt(now).single() else { continue };
        let local_now = local_now.naive_local();
        let m = meter.clone();
        if let Some(Some(event)) = blocking("meter alerts", move || m.alert_tick(now, summary_at)).await {
            tracing::info!("scheduler: meter: {}", event.message);
            let (st, e) = (store.clone(), event.clone());
            blocking("storing meter event", move || st.insert_event(&e)).await;
            discord.notify(event);
        }
        if due(local_now, evening_at, last_evening) {
            let reg = settings.borrow().as_ref().map(|s| s.settings.battery_shutdown_soc);
            let (st, sys, check) = (store.clone(), system.clone(), cfg.alerts.evening_check);
            let Some(ev) = blocking("evening check", move || evening(&st, &sys, reg, check, now)).await else {
                continue; // retried next minute while still due
            };
            send_est(ev.capacity_estimate);
            if !ev.retry {
                last_evening = Some(local_now.date());
            }
            if let Some(event) = ev.event {
                tracing::info!("scheduler: evening check: {}", event.data["text"].as_str().unwrap_or(""));
                let (st, e) = (store.clone(), event.clone());
                blocking("storing backup check event", move || st.insert_event(&e)).await;
                discord.notify(event);
            } else if check {
                tracing::info!("scheduler: evening check: {}", ev.note.as_deref().unwrap_or("silent"));
            }
        }
        if cfg.alerts.daily_summary && due(local_now, summary_at, last_summary) {
            let (st, sys, tariffs, m) = (store.clone(), system.clone(), cfg.tariff.clone(), meter.clone());
            let Some(event) = blocking("daily summary", move || summary(&st, &sys, &tariffs, &m, now)).await else {
                continue; // retried next minute while still due
            };
            last_summary = Some(local_now.date());
            let event = with_forecast(event, &store, &system, &forecast, now).await;
            tracing::info!("scheduler: daily summary: {}", event.data["text"].as_str().unwrap_or("").replace('\n', "; "));
            let (st, e) = (store.clone(), event.clone());
            blocking("storing daily summary event", move || st.insert_event(&e)).await;
            discord.notify(event);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::aggregate::Sample;

    fn sample(ts: i64, soc: u8) -> Sample {
        Sample {
            ts,
            n: 1,
            pv1_w: 0.0,
            pv2_w: 0.0,
            pv_w: 0.0,
            load_w: 500.0,
            grid_w: 0.0,
            battery_w: 500.0,
            inverter_w: 500.0,
            soc,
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

    fn tmp() -> (tempfile::TempDir, Store) {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("db.sqlite")).unwrap();
        (dir, store)
    }

    #[test]
    fn latest_state_needs_a_recent_sample() {
        let (_d, store) = tmp();
        let now_s = 1_000_000;
        assert_eq!(latest_state(&store, now_s * 1000).unwrap(), None);
        store.insert_sample(&sample(now_s - 11 * 60, 70)).unwrap();
        assert_eq!(latest_state(&store, now_s * 1000).unwrap(), None);
        store.insert_sample(&sample(now_s - 5 * 60, 60)).unwrap();
        store.insert_sample(&sample(now_s - 60, 55)).unwrap();
        assert_eq!(latest_state(&store, now_s * 1000).unwrap(), Some((55, true)));
    }

    #[test]
    fn tiny_capacity_estimate_is_unknown() {
        assert_eq!(believable_kwh(0.04), None);
        assert_eq!(believable_kwh(0.0), None);
        assert_eq!(believable_kwh(1.0), Some(1.0));
    }

    #[test]
    fn evening_without_history_is_silent() {
        let (_d, store) = tmp();
        let sys = SystemConfig { battery_kwh: Some(11.0), ..SystemConfig::default() };
        let now = now_ms();
        store.insert_sample(&sample(now / 1000 - 30, 40)).unwrap();
        let ev = evening(&store, &sys, Some(20), true, now).unwrap();
        assert!(ev.event.is_none());
        assert_eq!(ev.capacity_estimate, None);
        assert!(ev.note.unwrap().contains("no usable nights"));
        // Unknown capacity is reported, not guessed.
        let ev = evening(&store, &SystemConfig::default(), None, true, now).unwrap();
        assert!(ev.note.unwrap().contains("capacity unknown"));
    }

    #[test]
    fn evening_without_recent_sample_retries() {
        let (_d, store) = tmp();
        let sys = SystemConfig { battery_kwh: Some(11.0), ..SystemConfig::default() };
        let now = now_ms();
        store.insert_sample(&sample(now / 1000 - 11 * 60, 40)).unwrap();
        let ev = evening(&store, &sys, Some(20), true, now).unwrap();
        assert!(ev.event.is_none());
        assert!(ev.retry, "{ev:?}");
        // A recent sample: done for the day.
        store.insert_sample(&sample(now / 1000 - 30, 40)).unwrap();
        let ev = evening(&store, &sys, Some(20), true, now).unwrap();
        assert!(!ev.retry, "{ev:?}");
    }

    #[test]
    fn evening_skipped_while_grid_down() {
        let (_d, store) = tmp();
        let sys = SystemConfig { battery_kwh: Some(11.0), ..SystemConfig::default() };
        let now = now_ms();
        let mut s = sample(now / 1000 - 30, 25);
        s.grid_connected = false;
        store.insert_sample(&s).unwrap();
        let ev = evening(&store, &sys, Some(20), true, now).unwrap();
        assert!(ev.event.is_none());
        assert!(!ev.retry);
        assert_eq!(ev.note.as_deref(), Some("grid down; runtime alert covers it"));
    }

    #[tokio::test]
    async fn run_sends_estimate_at_start_and_stops() {
        let (_d, store) = tmp();
        let (est_tx, est_rx) = watch::channel(Some(1.0));
        let (_set_tx, set_rx) = watch::channel(None);
        let (stop_tx, stop_rx) = watch::channel(false);
        let discord = crate::discord::DiscordNotifier::spawn(None);
        let forecast = forecast_svc(&store, None);
        let m = meter(&store);
        let task = tokio::spawn(run(store, discord, set_rx, Config::default(), est_tx, forecast, m, stop_rx));
        tokio::time::timeout(Duration::from_secs(5), async {
            while est_rx.borrow().is_some() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("start-up estimate (none: empty store) sent");
        let _ = stop_tx.send(true);
        tokio::time::timeout(Duration::from_secs(5), task).await.unwrap().unwrap();
    }

    #[test]
    fn summary_of_yesterday_without_data() {
        let (_d, store) = tmp();
        let now = now_ms();
        let ev = summary(&store, &SystemConfig::default(), &[], &meter(&store), now).unwrap();
        assert_eq!(ev.kind, EventKind::DailySummary);
        assert_eq!(ev.ts_ms, now);
        let yesterday = local_day(now).unwrap().pred_opt().unwrap();
        assert_eq!(ev.data["date"], yesterday.format("%Y-%m-%d").to_string());
        assert_eq!(ev.data["text"], "No data recorded for this day.");
    }

    #[test]
    fn summary_prices_yesterday_after_earlier_days_of_the_month() {
        let (_d, store) = tmp();
        // Noon on 3 Nov: yesterday is 2 Nov; 1 Nov's import sets the block position.
        let noon = Local.from_local_datetime(&NaiveDate::from_ymd_opt(2026, 11, 3).unwrap().and_hms_opt(12, 0, 0).unwrap());
        let now = noon.earliest().unwrap().timestamp_millis();
        let edges = local_midnights(NaiveDate::from_ymd_opt(2026, 11, 1).unwrap(), 2);
        // Daily import counters: 340 kWh on 1 Nov, then 20 kWh on 2 Nov (reset at midnight).
        let put = |ts: i64, import: f32, connected: bool| {
            let mut s = sample(ts, 50);
            s.day_grid_import_kwh = import;
            s.day_load_kwh = import;
            s.grid_connected = connected;
            store.insert_sample(&s).unwrap();
        };
        put(edges[0] - SLOT_S, 0.0, true);
        put(edges[0] + 3600, 0.0, true);
        put(edges[1] - 60, 340.0, true);
        put(edges[1] + 60, 0.0, true);
        put(edges[1] + 3600, 10.0, false);
        put(edges[1] + 3630, 10.0, true);
        put(edges[2] - 60, 20.0, true);
        let t = Tariff {
            from: NaiveDate::from_ymd_opt(2026, 7, 1).unwrap(),
            vat: 0.15,
            fixed_monthly: 0.0,
            fixed_daily: 0.0,
            blocks: vec![(350.0, 2.9046), (150.0, 3.3318), (0.0, 3.7964)],
        };
        let ev = summary(&store, &SystemConfig::default(), &[t], &meter(&store), now).unwrap();
        assert_eq!(ev.data["date"], "2026-11-02");
        let cost = ev.data["cost"].as_f64().expect("priced");
        let expect = (10.0 * 2.9046 + 10.0 * 3.3318) * 1.15;
        assert!((cost - expect).abs() < 1e-6, "{cost} vs {expect}");
        assert_eq!(ev.data["outages"], 1, "{}", ev.data);
    }

    fn meter(store: &Store) -> Arc<MeterService> {
        Arc::new(MeterService::new(store.clone(), Vec::new(), SystemConfig::default()))
    }

    #[test]
    fn summary_includes_meter_line() {
        let (_d, store) = tmp();
        let now = now_ms();
        let now_s = now / 1000;
        // Two hours of 500 W load (12 kWh a day) and a reading of 150 kWh.
        let mut t = now_s - 7200;
        while t <= now_s {
            store.insert_sample(&sample(t, 60)).unwrap();
            t += SLOT_S;
        }
        let reading = crate::meter::NewEntry {
            ts_ms: (now_s - 3600) * 1000,
            kind: crate::meter::EntryKind::Reading,
            balance_kwh: Some(150.0),
            loaded_kwh: None,
            amount_rand: None,
            voucher_id: None,
            photo: None,
            note: None,
        };
        store.add_meter_entry(&reading, "admin", now).unwrap();
        let ev = summary(&store, &SystemConfig::default(), &[], &meter(&store), now).unwrap();
        let text = ev.data["text"].as_str().unwrap();
        assert!(text.contains("\nPrepaid meter: ~"), "{text}");

        // Turned off: no line.
        store.put_meter_settings(&crate::meter::MeterSettings { enabled: false, ..Default::default() }).unwrap();
        let ev = summary(&store, &SystemConfig::default(), &[], &meter(&store), now).unwrap();
        assert!(!ev.data["text"].as_str().unwrap().contains("Prepaid meter"));
    }

    fn forecast_svc(store: &Store, location: Option<crate::config::Location>) -> Arc<ForecastService> {
        let client = crate::forecast::Client::with_bases("http://127.0.0.1:9", "http://127.0.0.1:9");
        ForecastService::new(client, location, store.clone(), SystemConfig::default())
    }

    fn coords() -> Option<crate::config::Location> {
        Some(crate::config::Location { name: None, coords: Some((-26.5, 28.25)) })
    }

    #[tokio::test]
    async fn summary_includes_unavailable_when_offline() {
        let (_d, store) = tmp();
        let svc = forecast_svc(&store, coords());
        let now = now_ms();
        let sys = SystemConfig::default();
        let o = tokio::time::timeout(Duration::from_secs(25), morning_outlook(&store, &sys, &svc, now))
            .await
            .expect("bounded");
        assert!(o.is_none());
        let ev = summary(&store, &sys, &[], &meter(&store), now).unwrap();
        let ev = with_forecast(ev, &store, &sys, &svc, now).await;
        let text = ev.data["text"].as_str().unwrap();
        assert!(text.ends_with("\n\nToday: forecast unavailable"), "{text}");
        assert!(ev.data["forecast"].is_null(), "{}", ev.data);
        assert!(ev.data.get("forecast").is_some());
    }

    #[tokio::test]
    async fn summary_unchanged_without_location() {
        let (_d, store) = tmp();
        let svc = forecast_svc(&store, None);
        let now = now_ms();
        let sys = SystemConfig::default();
        let plain = summary(&store, &sys, &[], &meter(&store), now).unwrap();
        let ev = with_forecast(plain.clone(), &store, &sys, &svc, now).await;
        assert_eq!(ev.message, plain.message);
        assert_eq!(ev.data, plain.data);
        assert!(!ev.data["text"].as_str().unwrap().contains("Today:"));
        assert!(ev.data.get("forecast").is_none());
    }

    fn held_today(now: i64, radiation: bool) -> crate::forecast::Held {
        let date = local_day(now).unwrap();
        let start = local_midnights(date, 1)[0];
        let rad = if radiation {
            (1..=24).map(|h| (start + h * 3600, if (8..=16).contains(&h) { 600.0 } else { 0.0 })).collect()
        } else {
            // Only yesterday's last hour: nothing for today.
            vec![(start, 500.0)]
        };
        crate::forecast::Held {
            raw: crate::forecast::RawForecast {
                fetched_ms: now,
                today: crate::outlook::TodayWeather { date, code: 0, temp_min: 12.0, temp_max: 26.0, rain_pct: Some(10) },
                radiation: rad,
            },
            calibration: crate::outlook::Calibration { factor: Some(0.004), hours: 40, days: 5 },
        }
    }

    #[test]
    fn outlook_without_battery_state_keeps_solar() {
        let now = now_ms();
        let o = build_outlook(&held_today(now, true), None, None, None, &[], now);
        assert_eq!(o.soc, None);
        assert!(o.refill.is_none());
        assert!((o.solar_kwh.unwrap() - 21.6).abs() < 1e-9, "{o:?}");
        let text = morning_text(Some(&o));
        assert!(text.contains("Solar ≈ 22 kWh"), "{text}");
        assert!(!text.contains("battery"), "{text}");
    }

    #[test]
    fn outlook_without_radiation_for_today_has_no_solar() {
        let now = now_ms();
        let o = build_outlook(&held_today(now, false), None, Some(50), Some(10.0), &[], now);
        assert_eq!(o.solar_kwh, None);
        assert!(o.refill.is_none());
        let text = morning_text(Some(&o));
        assert!(!text.contains("Solar"), "{text}");
    }

    #[tokio::test]
    async fn summary_includes_outlook_when_held() {
        let (_d, store) = tmp();
        let svc = forecast_svc(&store, coords());
        let now = now_ms();
        svc.set_held_for_test(held_today(now, true));
        store.insert_sample(&sample(now / 1000 - 30, 60)).unwrap();
        let sys = SystemConfig { battery_kwh: Some(10.0), ..SystemConfig::default() };
        let o = morning_outlook(&store, &sys, &svc, now).await.expect("outlook");
        assert_eq!(o.soc, Some(60));
        assert!(o.calibrated);
        assert!(o.refill.is_some());
        // 9 hours × 600 Wh/m² × 0.004 kWh per Wh/m².
        assert!((o.solar_kwh.unwrap() - 21.6).abs() < 1e-9, "{o:?}");
        let ev = summary(&store, &sys, &[], &meter(&store), now).unwrap();
        let ev = with_forecast(ev, &store, &sys, &svc, now).await;
        let text = ev.data["text"].as_str().unwrap();
        assert!(text.contains("\n\nToday: Clear"), "{text}");
        assert!(text.contains("Solar ≈ 22 kWh"), "{text}");
        assert!(text.ends_with("(estimate from a weather forecast; actual sun may differ)"), "{text}");
        assert_eq!(ev.data["forecast"]["soc"], 60);
        assert_eq!(ev.data["forecast"]["calibrated"], true);
    }
}

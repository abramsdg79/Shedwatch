//! Wires the components together into a running monitor.

use std::future::Future;
use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use anyhow::Context;
use tokio::sync::{broadcast, mpsc, oneshot, watch};
use tokio::task::JoinHandle;

use crate::aggregate::{Aggregator, Sample};
use crate::alerts::{AlertEngine, BatteryParams, Startup, battery_params};
use crate::clock::now_ms;
use crate::config::{Config, SystemConfig};
use crate::discord::{DiscordHandle, DiscordNotifier};
use crate::event::{Event, EventKind};
use tokio::time::Instant;
use crate::poller::{Hub, SettingsSnapshot, Tick, run_poller};
use crate::source::Source;
use crate::store::Store;
use crate::web::{AppState, router};

/// How long the HTTP server may take to drain after shutdown is requested.
/// Long-lived SSE connections never finish on their own, so this bounds them.
const HTTP_DRAIN: Duration = Duration::from_secs(5);

/// How long the Discord worker may take to flush queued events at shutdown.
const DISCORD_FLUSH: Duration = Duration::from_secs(3);

pub struct RunningApp {
    addr: SocketAddr,
    stopping: Arc<AtomicBool>,
    poller_abort: tokio::task::AbortHandle,
    failures: mpsc::UnboundedReceiver<String>,
    stop: watch::Sender<bool>,
    http_stop: oneshot::Sender<()>,
    http: JoinHandle<()>,
    poller: JoinHandle<()>,
    aggregator: JoinHandle<()>,
    alerts: JoinHandle<()>,
    settings_log: JoinHandle<()>,
    scheduler: JoinHandle<()>,
    /// Not a core task: the app runs on without a forecast.
    forecast_task: JoinHandle<()>,
    /// Not a core task either: the app runs on without the ESP32 devices.
    device_task: JoinHandle<()>,
    /// The web app asks for a restart after settings are saved.
    restart_rx: Option<mpsc::UnboundedReceiver<()>>,
}

impl RunningApp {
    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    /// Resolves with a description when a core task (poller, aggregator,
    /// alerts, settings log or scheduler) ends or panics while the app is not shutting down.
    async fn failed(&mut self) -> String {
        match self.failures.recv().await {
            Some(msg) => msg,
            None => std::future::pending().await,
        }
    }

    /// Stops everything: poller aborted, HTTP drained (bounded), aggregator
    /// flushed and stored, alert and scheduler tasks finished. Task panics are logged.
    pub async fn shutdown(self) {
        self.stopping.store(true, Ordering::SeqCst);
        self.poller_abort.abort();
        let _ = self.http_stop.send(());
        let mut http = self.http;
        if tokio::time::timeout(HTTP_DRAIN, &mut http).await.is_err() {
            tracing::warn!(
                "http: graceful drain exceeded {HTTP_DRAIN:?} (open SSE connections?); stopping the server anyway"
            );
            http.abort();
        }
        let _ = self.stop.send(true);
        // The supervisors log any panic of the task they watch.
        let _ = self.poller.await;
        let _ = self.aggregator.await;
        let _ = self.alerts.await;
        let _ = self.settings_log.await;
        let _ = self.scheduler.await;
        if let Err(e) = self.forecast_task.await {
            tracing::error!("forecast task failed: {e}");
        }
        if let Err(e) = self.device_task.await {
            tracing::error!("device task failed: {e}");
        }
        tracing::info!("shutdown complete");
    }
}

fn log_config(cfg: &Config) {
    tracing::info!(
        port = %cfg.serial.port,
        interval_ms = cfg.poll.interval_ms,
        store_every_s = cfg.poll.store_every_s,
        db = %cfg.storage.path.display(),
        bind = %cfg.http.bind,
        "starting"
    );
    // Never log the webhook URL itself: it embeds a secret token.
    tracing::info!(
        "discord: {}",
        if cfg.discord.webhook_url.is_some() { "configured" } else { "disabled" }
    );
}

/// Watches a core task. If it ends or panics while the app is not stopping,
/// logs an error and reports it on `fail`. Panics are always logged.
fn supervise(
    name: &'static str,
    task: JoinHandle<()>,
    stopping: Arc<AtomicBool>,
    fail: mpsc::UnboundedSender<String>,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        let msg = match task.await {
            Ok(()) if stopping.load(Ordering::SeqCst) => return,
            Ok(()) => format!("{name} task exited unexpectedly"),
            Err(e) if e.is_cancelled() && stopping.load(Ordering::SeqCst) => return,
            Err(e) if e.is_panic() => format!("{name} task panicked: {e}"),
            Err(e) => format!("{name} task failed: {e}"),
        };
        tracing::error!("{msg}");
        let _ = fail.send(msg);
    })
}

async fn store_sample(store: &Store, sample: Sample) {
    let store = store.clone();
    match tokio::task::spawn_blocking(move || store.insert_sample(&sample)).await {
        Ok(Ok(())) => {}
        Ok(Err(e)) => tracing::error!("store: insert sample failed: {e:#}"),
        Err(e) => tracing::error!("store: insert sample task failed: {e}"),
    }
}

async fn aggregator_task(
    mut rx: broadcast::Receiver<Tick>,
    mut stop: watch::Receiver<bool>,
    window_s: u32,
    store: Store,
) {
    let mut agg = Aggregator::new(window_s);
    loop {
        let tick = tokio::select! {
            r = rx.recv() => r,
            _ = stop.changed() => break,
        };
        match tick {
            Ok(t) => {
                if let Some(reading) = t.reading
                    && let Some(s) = agg.push(&reading)
                {
                    store_sample(&store, s).await;
                }
            }
            Err(broadcast::error::RecvError::Lagged(n)) => {
                tracing::warn!("aggregator lagged; skipped {n} ticks");
            }
            Err(broadcast::error::RecvError::Closed) => break,
        }
    }
    // Drain ticks already buffered, then store the last partial window.
    while let Ok(t) = rx.try_recv() {
        if let Some(s) = t.reading.and_then(|r| agg.push(&r)) {
            store_sample(&store, s).await;
        }
    }
    if let Some(s) = agg.flush() {
        store_sample(&store, s).await;
    }
}

/// Inputs that change the battery parameters while running.
struct BatteryInputs {
    system: SystemConfig,
    settings: watch::Receiver<Option<SettingsSnapshot>>,
    capacity_est: watch::Receiver<Option<f64>>,
}

impl BatteryInputs {
    fn current(&mut self) -> BatteryParams {
        let reg = self.settings.borrow_and_update().as_ref().map(|s| s.settings.battery_shutdown_soc);
        let est = *self.capacity_est.borrow_and_update();
        battery_params(&self.system, reg, est)
    }
}

async fn alert_task(
    mut rx: broadcast::Receiver<Tick>,
    mut stop: watch::Receiver<bool>,
    mut engine: AlertEngine,
    mut battery: BatteryInputs,
    store: Store,
    discord: DiscordHandle,
) {
    engine.set_battery(battery.current());
    let mut held = Held::default();
    // A closed watch channel would make `changed()` return at once forever.
    let (mut settings_open, mut est_open) = (true, true);
    loop {
        let next_due = held.next_due();
        let tick = tokio::select! {
            r = rx.recv() => r,
            _ = stop.changed() => break,
            _ = tokio::time::sleep_until(next_due.unwrap_or_else(Instant::now)), if next_due.is_some() => {
                for e in held.take_due(Instant::now()) {
                    release(e, &store, &discord).await;
                }
                continue;
            }
            r = battery.settings.changed(), if settings_open => {
                match r {
                    Ok(()) => engine.set_battery(battery.current()),
                    Err(_) => settings_open = false,
                }
                continue;
            }
            r = battery.capacity_est.changed(), if est_open => {
                match r {
                    Ok(()) => engine.set_battery(battery.current()),
                    Err(_) => est_open = false,
                }
                continue;
            }
        };
        match tick {
            Ok(t) => handle_tick(&mut engine, &t, &mut held, &store, &discord).await,
            Err(broadcast::error::RecvError::Lagged(n)) => {
                tracing::warn!("alerts lagged; skipped {n} ticks");
            }
            Err(broadcast::error::RecvError::Closed) => break,
        }
    }
    while let Ok(t) = rx.try_recv() {
        handle_tick(&mut engine, &t, &mut held, &store, &discord).await;
    }
    // Stopping: send held restores now, with whatever samples are stored.
    for e in held.take_all() {
        release(e, &store, &discord).await;
    }
    discord.close(DISCORD_FLUSH).await;
}

async fn handle_tick(engine: &mut AlertEngine, t: &Tick, held: &mut Held, store: &Store, discord: &DiscordHandle) {
    for event in engine.on_tick(t) {
        if event.kind == EventKind::GridRestored {
            held.push(Instant::now() + RESTORE_HOLD, event);
        } else {
            // Keep the order: a held restore goes out before anything after it
            // (e.g. the grid dropping again), so Discord's newest message is right.
            for e in held.take_all() {
                release(e, store, discord).await;
            }
            emit(store, discord, event).await;
        }
    }
}

/// Summarises a held `grid_restored`, then stores and sends it.
async fn release(e: Event, store: &Store, discord: &DiscordHandle) {
    release_with(e, store, discord, summarise_restored).await;
}

async fn release_with(e: Event, store: &Store, discord: &DiscordHandle, summarise: fn(&Store, &mut Event)) {
    let st = store.clone();
    let plain = e.clone();
    let mut e = e;
    let e = match tokio::task::spawn_blocking(move || {
        summarise(&st, &mut e);
        e
    })
    .await
    {
        Ok(e) => e,
        Err(err) => {
            // Still tell people the grid is back, just without the summary.
            tracing::error!("outage summary failed; sending the restore without it: {err}");
            plain
        }
    };
    emit(store, discord, e).await;
}

/// Stores an event and queues it for Discord.
async fn emit(store: &Store, discord: &DiscordHandle, event: Event) {
    let st = store.clone();
    let ev = event.clone();
    match tokio::task::spawn_blocking(move || st.insert_event(&ev)).await {
        Ok(Ok(_)) => {}
        Ok(Err(e)) => tracing::error!("store: insert event failed: {e:#}"),
        Err(e) => tracing::error!("store: insert event task failed: {e}"),
    }
    discord.notify(event);
}

/// A `grid_restored` is held this long before it is summarised, stored and
/// sent, so the aggregator has stored the outage's last samples.
const RESTORE_HOLD: Duration = Duration::from_secs(60);

/// Events waiting for their due time.
#[derive(Default)]
struct Held {
    items: Vec<(Instant, Event)>,
}

impl Held {
    fn push(&mut self, due: Instant, e: Event) {
        self.items.push((due, e));
    }

    fn next_due(&self) -> Option<Instant> {
        self.items.iter().map(|(t, _)| *t).min()
    }

    fn take_due(&mut self, now: Instant) -> Vec<Event> {
        let (due, rest) = std::mem::take(&mut self.items).into_iter().partition(|(t, _)| *t <= now);
        self.items = rest;
        due.into_iter().map(|(_, e)| e).collect::<Vec<_>>()
    }

    fn take_all(&mut self) -> Vec<Event> {
        std::mem::take(&mut self.items).into_iter().map(|(_, e)| e).collect()
    }
}

/// Adds the outage summary from the stored samples to a `grid_restored`.
fn summarise_restored(store: &Store, e: &mut Event) {
    let (Some(start_ms), Some(end_ms)) = (e.data["start_ms"].as_i64(), e.data["end_ms"].as_i64()) else {
        return;
    };
    let (start_s, end_s) = (start_ms.div_euclid(1000), end_ms.div_euclid(1000));
    match store.history(start_s - 60, end_s + 30, usize::MAX) {
        Ok(samples) => crate::outage_summary::enrich_restored(e, &samples),
        Err(e) => tracing::warn!("store: could not read outage samples: {e:#}"),
    }
}

/// Start-up state from the store: the open outage's real start (if any, and
/// within 7 days), whether a `runtime_low` was already stored during it, and the
/// facts for the restart notice (last sample, a restore seen in the samples).
fn open_outage_state(store: &Store, now_ms: i64) -> (Option<i64>, bool, Startup) {
    let last_sample_ms = match store.last_sample() {
        Ok(s) => s.map(|s| s.ts * 1000),
        Err(e) => {
            tracing::warn!("store: could not read the last sample: {e:#}");
            None
        }
    };
    let mut startup = Startup { last_sample_ms, restored_at_ms: None, closed_start_ms: None };
    let open = match store.open_outage() {
        Ok(v) => v,
        Err(e) => {
            tracing::warn!("store: could not read open outage: {e:#}");
            return (None, false, startup);
        }
    };
    let Some((ts, data)) = open else { return (None, false, startup) };
    // A restart notice re-announces an outage; its real start is in the data.
    let start = data["start_ms"].as_i64().unwrap_or(ts);
    if start < now_ms - OPEN_OUTAGE_MAX_AGE_MS {
        tracing::info!(start_ms = start, "ignoring an open outage older than 7 days");
        return (None, false, startup);
    }
    startup.restored_at_ms = match store.grid_back_sample_after(start.div_euclid(1000)) {
        // The sample's window began 30 s before its ts; the grid came back in it.
        Ok(t) => t.map(|t| ((t - SLOT_S) * 1000).max(start)),
        Err(e) => {
            tracing::warn!("store: could not look for the restore in samples: {e:#}");
            None
        }
    };
    if startup.restored_at_ms.is_some() {
        // The samples show it ended: report the restore, but do not carry it
        // on (the grid may have gone down again while the monitor was offline).
        startup.closed_start_ms = Some(start);
        return (None, false, startup);
    }
    let fired = match store.last_event_ms(EventKind::RuntimeLow) {
        Ok(last) => last.is_some_and(|t| t >= start),
        Err(e) => {
            tracing::warn!("store: could not read last runtime alert: {e:#}");
            false
        }
    };
    (Some(start), fired, startup)
}

/// An outage open longer than this at start-up is not carried on or announced.
const OPEN_OUTAGE_MAX_AGE_MS: i64 = 7 * 86_400_000;
/// One stored sample's window (s).
const SLOT_S: i64 = crate::energy::SLOT_S;

/// Starts all tasks and the HTTP server; returns once the listener is bound.
pub async fn start(cfg: Config) -> anyhow::Result<RunningApp> {
    let store = Store::open(&cfg.storage.path).context("opening database")?;
    // Next to the database (as the firmware folder), never in its backups; 0700.
    let meter_photos = cfg.storage.path.parent().unwrap_or(std::path::Path::new("")).join("meter-photos");
    crate::meter::photos::ensure_dir(&meter_photos).context("creating the meter photo folder")?;
    let swept = crate::meter::photos::sweep(
        &meter_photos,
        crate::meter::photos::UNATTACHED_MAX_AGE,
        std::time::SystemTime::now(),
        |n| store.meter_photo_referenced(n),
    );
    if let Err(e) = swept {
        tracing::warn!("removing unattached meter photos failed: {e:#}");
    }
    // Sections saved in the app replace those of the file; the env webhook wins.
    let mut cfg = cfg;
    let rows = store.get_overrides().unwrap_or_else(|e| {
        tracing::warn!("store: could not read settings saved in the app: {e:#}");
        Vec::new()
    });
    let sources = crate::overrides::apply(
        &mut cfg,
        &rows,
        crate::config::env_var("SHEDWATCH_DISCORD_WEBHOOK", "SUNSYNK_DISCORD_WEBHOOK"),
    );
    // An invalid section of the file is fine only if the app replaced it.
    for (section, err) in &cfg.section_errors {
        let replaced = match section.as_str() {
            "system" => sources.system,
            "alerts" => sources.alerts,
            _ => sources.tariff,
        } == crate::overrides::Source::App;
        if replaced {
            tracing::warn!("config file [{section}] is invalid ({err}); using the settings saved in the app");
        } else {
            anyhow::bail!("{err}");
        }
    }
    log_config(&cfg);
    tracing::info!(?sources, "settings sources");
    let source = Source::from_config_lenient(&cfg.serial);
    let discord = DiscordNotifier::spawn(cfg.discord.webhook_url.clone());
    let (hub, writer) = Hub::new();
    let (stop, stop_rx) = watch::channel(false);

    // Subscribe before the poller starts so no tick is missed.
    let agg_rx = hub.tx.subscribe();
    let alert_rx = hub.tx.subscribe();

    let listener = tokio::net::TcpListener::bind(&cfg.http.bind)
        .await
        .with_context(|| format!("binding {}", cfg.http.bind))?;
    let addr = listener.local_addr()?;

    let stopping = Arc::new(AtomicBool::new(false));
    let (fail_tx, failures) = mpsc::unbounded_channel();
    let sup = |name, task| supervise(name, task, stopping.clone(), fail_tx.clone());

    let aggregator = tokio::spawn(aggregator_task(
        agg_rx,
        stop_rx.clone(),
        cfg.poll.store_every_s,
        store.clone(),
    ));
    let (open_outage, runtime_fired, startup) = open_outage_state(&store, now_ms());
    let settings_log = tokio::spawn(crate::settings_log::run(
        hub.settings.clone(),
        store.clone(),
        stop_rx.clone(),
    ));
    // Its own task, so a slow or failing forecast never holds anything up.
    let forecast = crate::forecast::ForecastService::new(
        crate::forecast::Client::new(),
        cfg.system.location.clone(),
        store.clone(),
        cfg.system.clone(),
    );
    let forecast_task = tokio::spawn(forecast.clone().run(stop_rx.clone()));
    // Its own task too. Cancels what it is sending when stopped.
    let firmware_dir = cfg.storage.path.parent().unwrap_or(std::path::Path::new("")).join("firmware");
    let devices =
        crate::device::manager::DeviceManager::new(store.clone(), crate::device::files::FirmwareFiles::new(firmware_dir));
    let device_task = tokio::spawn(devices.clone().run(stop_rx.clone()));
    // The scheduler runs the meter alerts; the web handlers read the view.
    let meter = Arc::new(crate::meter::service::MeterService::new(
        store.clone(),
        cfg.tariff.clone(),
        cfg.system.clone(),
    ));
    // The scheduler sends the capacity estimate; the alert task uses it.
    let (capacity_est, capacity_est_rx) = watch::channel::<Option<f64>>(None);
    let scheduler = tokio::spawn(crate::scheduler::run(
        store.clone(),
        discord.clone(),
        hub.settings.clone(),
        cfg.clone(),
        capacity_est,
        forecast.clone(),
        meter.clone(),
        stop_rx.clone(),
    ));
    let alerts = tokio::spawn(alert_task(
        alert_rx,
        stop_rx,
        AlertEngine::new(cfg.alerts.clone())
            .with_open_outage(open_outage)
            .with_runtime_fired(runtime_fired)
            .with_startup(startup),
        BatteryInputs {
            system: cfg.system.clone(),
            settings: hub.settings.clone(),
            capacity_est: capacity_est_rx,
        },
        store.clone(),
        discord,
    ));
    let poller = tokio::spawn(run_poller(
        source,
        Duration::from_millis(cfg.poll.interval_ms),
        writer,
        now_ms,
    ));
    let poller_abort = poller.abort_handle();
    let (aggregator, alerts, poller, settings_log, scheduler) = (
        sup("aggregator", aggregator),
        sup("alerts", alerts),
        sup("poller", poller),
        sup("settings_log", settings_log),
        sup("scheduler", scheduler),
    );

    let (restart_tx, restart_rx) = mpsc::unbounded_channel();
    let app = router(AppState {
        hub_tx: hub.tx,
        latest: hub.latest,
        settings: hub.settings,
        store,
        system: cfg.system.clone(),
        tariffs: cfg.tariff.clone(),
        config: Arc::new(crate::web::ConfigState { effective: cfg.clone(), sources }),
        limiter: Default::default(),
        setup_code: Default::default(),
        hash_permits: Arc::new(tokio::sync::Semaphore::new(1)),
        restart: restart_tx,
        forecast,
        devices,
        meter,
        meter_photos,
    });
    let (http_stop, http_stop_rx) = oneshot::channel::<()>();
    let http = tokio::spawn(async move {
        let served = axum::serve(listener, app.into_make_service_with_connect_info::<SocketAddr>()).with_graceful_shutdown(async {
            let _ = http_stop_rx.await;
        });
        if let Err(e) = served.await {
            tracing::error!("http server error: {e}");
        }
    });
    tracing::info!("listening on http://{addr}");

    Ok(RunningApp {
        addr,
        stopping,
        poller_abort,
        failures,
        stop,
        http_stop,
        http,
        poller,
        aggregator,
        alerts,
        settings_log,
        scheduler,
        forecast_task,
        device_task,
        restart_rx: Some(restart_rx),
    })
}

/// Runs until `shutdown` completes, then stops cleanly. If a core task dies
/// first, the rest is shut down and an error is returned (so the process exits
/// non-zero and the service manager restarts it).
pub async fn run(cfg: Config, shutdown: impl Future<Output = ()>) -> anyhow::Result<()> {
    run_app(start(cfg).await?, shutdown).await
}

async fn run_app(mut app: RunningApp, shutdown: impl Future<Output = ()>) -> anyhow::Result<()> {
    let mut restart_rx = app.restart_rx.take().expect("run_app takes the restart receiver once");
    let outcome = tokio::select! {
        _ = shutdown => {
            tracing::info!("shutdown requested");
            Ok(())
        }
        msg = app.failed() => Err(anyhow::anyhow!(msg)),
        Some(()) = restart_rx.recv() => {
            // Exit cleanly; the service manager starts the monitor again
            // (systemd Restart=always), which loads the saved settings.
            tracing::info!("restarting to apply the settings saved in the app");
            Ok(())
        }
    };
    app.shutdown().await;
    outcome
}

/// Resolves on Ctrl-C or SIGTERM.
pub async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    #[cfg(unix)]
    let term = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut s) => {
                s.recv().await;
            }
            Err(_) => std::future::pending::<()>().await,
        }
    };
    #[cfg(not(unix))]
    let term = std::future::pending::<()>();
    tokio::select! { _ = ctrl_c => {}, _ = term => {} }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: i64 = 1_800_000_000_000;

    fn put(store: &Store, ts_ms: i64, kind: EventKind, data: serde_json::Value) {
        store.insert_event(&Event { id: None, ts_ms, kind, message: "m".into(), data }).unwrap();
    }

    fn up_sample(ts: i64, grid: bool) -> Sample {
        let mut agg = Aggregator::new(30);
        let mut r = crate::source::sim::SimSource::reading_at(0.0, (ts - 1) * 1000);
        r.grid_connected = grid;
        agg.push(&r);
        let mut s = agg.flush().unwrap();
        s.ts = ts;
        s
    }

    #[test]
    fn open_outage_state_seeds_runtime_fired() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("t.db")).unwrap();
        let t = NOW - 100_000;
        assert_eq!(open_outage_state(&store, NOW), (None, false, Startup::default()));
        assert_eq!(open_outage_state(&store, NOW).2.closed_start_ms, None);
        // A runtime alert from an earlier outage does not count.
        put(&store, t + 1_000, EventKind::GridLost, serde_json::json!({}));
        put(&store, t + 2_000, EventKind::RuntimeLow, serde_json::json!({}));
        put(&store, t + 3_000, EventKind::GridRestored, serde_json::json!({}));
        put(&store, t + 10_000, EventKind::GridLost, serde_json::json!({}));
        assert_eq!(open_outage_state(&store, NOW).0, Some(t + 10_000));
        assert!(!open_outage_state(&store, NOW).1);
        put(&store, t + 20_000, EventKind::RuntimeLow, serde_json::json!({}));
        assert!(open_outage_state(&store, NOW).1);
    }

    #[test]
    fn open_outage_uses_data_start_ms() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("t.db")).unwrap();
        put(&store, NOW - 50_000, EventKind::GridLost, serde_json::json!({}));
        put(&store, NOW - 10_000, EventKind::GridLost, serde_json::json!({"restart": true, "start_ms": NOW - 49_000}));
        assert_eq!(open_outage_state(&store, NOW).0, Some(NOW - 49_000));
    }

    #[test]
    fn open_outage_state_ignores_week_old() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("t.db")).unwrap();
        put(&store, NOW - 8 * 86_400_000, EventKind::GridLost, serde_json::json!({}));
        assert_eq!(open_outage_state(&store, NOW).0, None);
    }

    #[test]
    fn open_outage_state_finds_restore_in_samples() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("t.db")).unwrap();
        let start_s = NOW / 1000 - 600;
        put(&store, start_s * 1000, EventKind::GridLost, serde_json::json!({}));
        store.insert_sample(&up_sample(start_s + 30, false)).unwrap();
        store.insert_sample(&up_sample(start_s + 60, false)).unwrap();
        store.insert_sample(&up_sample(start_s + 90, true)).unwrap();
        store.insert_sample(&up_sample(start_s + 120, true)).unwrap();
        put(&store, start_s * 1000 + 5_000, EventKind::RuntimeLow, serde_json::json!({}));
        let (open, fired, st) = open_outage_state(&store, NOW);
        // Closed by the samples: not carried on, and its runtime alert does not count.
        assert_eq!(open, None);
        assert!(!fired);
        assert_eq!(st.closed_start_ms, Some(start_s * 1000));
        assert_eq!(st.restored_at_ms, Some((start_s + 60) * 1000));
        assert_eq!(st.last_sample_ms, Some((start_s + 120) * 1000));
    }

    #[test]
    fn restore_time_ignores_a_blip() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("t.db")).unwrap();
        let start_s = NOW / 1000 - 600;
        put(&store, start_s * 1000, EventKind::GridLost, serde_json::json!({}));
        for (i, g) in [false, true, false, false].into_iter().enumerate() {
            store.insert_sample(&up_sample(start_s + 30 * (i as i64 + 1), g)).unwrap();
        }
        let (open, _, st) = open_outage_state(&store, NOW);
        assert_eq!(st.restored_at_ms, None, "a blip is not the restore");
        assert_eq!(open, Some(start_s * 1000));
        store.insert_sample(&up_sample(start_s + 150, true)).unwrap();
        let (_, _, st) = open_outage_state(&store, NOW);
        assert_eq!(st.restored_at_ms, Some((start_s + 120) * 1000));
    }

    fn restored(start_ms: i64, end_ms: i64) -> Event {
        Event {
            id: None,
            ts_ms: end_ms + 5000,
            kind: EventKind::GridRestored,
            message: "m".into(),
            data: serde_json::json!({ "outage_s": (end_ms - start_ms) / 1000, "start_ms": start_ms, "end_ms": end_ms }),
        }
    }

    #[tokio::test]
    async fn restore_is_sent_even_if_the_summary_fails() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("t.db")).unwrap();
        let discord = DiscordNotifier::spawn(None);
        release_with(restored(1_000, 2_000), &store, &discord, |_, _| panic!("summary bug")).await;
        let evs = store.events(0, i64::MAX).unwrap();
        assert_eq!(evs.len(), 1, "the plain restore is still stored and sent");
        assert_eq!(evs[0].kind, EventKind::GridRestored);
    }

    #[test]
    fn held_releases_in_due_order_and_take_all_drains() {
        let now = Instant::now();
        let mut h = Held::default();
        assert_eq!(h.next_due(), None);
        h.push(now + Duration::from_secs(60), restored(1, 2));
        h.push(now + Duration::from_secs(30), restored(3, 4));
        assert_eq!(h.next_due(), Some(now + Duration::from_secs(30)));
        assert!(h.take_due(now).is_empty());
        let due = h.take_due(now + Duration::from_secs(30));
        assert_eq!(due.len(), 1);
        assert_eq!(due[0].data["start_ms"], 3);
        assert_eq!(h.next_due(), Some(now + Duration::from_secs(60)));
        assert_eq!(h.take_all().len(), 1);
        assert_eq!(h.next_due(), None);
    }

    #[test]
    fn summarise_restored_fills_text_from_store() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("t.db")).unwrap();
        let start_s = 1_000_000_020;
        let (start_ms, end_ms) = (start_s * 1000, (start_s + 90) * 1000);
        let mut e = restored(start_ms, end_ms);
        let before = e.clone();
        summarise_restored(&store, &mut e);
        assert_eq!(e, before, "no samples: unchanged");

        // One reading per 30 s window: up, three down, up.
        let mut agg = Aggregator::new(30);
        for (i, grid) in [true, false, false, false, true, true].into_iter().enumerate() {
            let ts_ms = (start_s - 10 + 30 * i as i64) * 1000;
            let mut r = crate::source::sim::SimSource::reading_at(0.0, ts_ms);
            r.grid_connected = grid;
            r.load_power_w = 800;
            r.battery_soc = 70 - i as u8;
            if let Some(s) = agg.push(&r) {
                store.insert_sample(&s).unwrap();
            }
        }
        summarise_restored(&store, &mut e);
        assert_eq!(e.data["soc_start"], 70);
        assert_eq!(e.data["soc_end"], 67);
        assert!(e.data["text"].as_str().unwrap().contains("🏠 Home avg 800 W"), "{}", e.data["text"]);
    }

    #[tokio::test]
    async fn held_restore_is_released_before_a_new_grid_lost() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("t.db")).unwrap();
        let discord = DiscordNotifier::spawn(None);
        let mut engine = AlertEngine::new(crate::config::AlertsConfig::default());
        let mut held = Held::default();
        held.push(Instant::now() + RESTORE_HOLD, restored(1_000, 2_000));
        let t0 = 1_000_000_000_000i64;
        for i in 0..30 {
            let ts_ms = t0 + i * 1000;
            let mut r = crate::source::sim::SimSource::reading_at(0.0, ts_ms);
            r.grid_connected = i < 10;
            let t = Tick {
                ts_ms,
                reading: Some(r),
                comms: crate::poller::CommsStatus { ok: true, last_ok_ms: None, failing_since_ms: None, last_error: None },
            };
            handle_tick(&mut engine, &t, &mut held, &store, &discord).await;
        }
        assert_eq!(held.next_due(), None, "restore still held after a new grid_lost");
        let kinds: Vec<EventKind> = store.events(0, i64::MAX).unwrap().iter().map(|e| e.kind).collect();
        assert_eq!(kinds, vec![EventKind::GridRestored, EventKind::GridLost]);
    }

    fn sim_cfg(dir: &std::path::Path) -> Config {
        let mut cfg = Config::default();
        cfg.serial.port = "simulate".into();
        cfg.poll.interval_ms = 50;
        cfg.storage.path = dir.join("t.db");
        cfg.http.bind = "127.0.0.1:0".into();
        cfg
    }

    #[tokio::test]
    async fn run_errors_when_core_task_dies() {
        let dir = tempfile::tempdir().unwrap();
        let app = start(sim_cfg(dir.path())).await.unwrap();
        // Simulates the poller dying while the app is running.
        app.poller_abort.abort();
        let r = tokio::time::timeout(
            Duration::from_secs(10),
            run_app(app, std::future::pending()),
        )
        .await
        .expect("run_app returns");
        let err = r.expect_err("early task exit is an error");
        assert!(err.to_string().contains("poller"), "{err}");
    }

    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    /// Answers nonce and status requests as a device on trial does, and passes on
    /// the connection of any other.
    async fn device_on_trial(
        device: tokio::net::TcpListener,
        token: String,
        other: mpsc::Sender<tokio::net::TcpStream>,
    ) {
        let token = crate::device::proto::Token::parse(&token).unwrap();
        let nonce = "0".repeat(64);
        let status = r#"{"device_id":"02005e10a1c4","version":"0.1.0","build_id":"aa","git":"a","slot":"ota_0","state":"trial","trial_remaining_s":500,"dry_run_ok":false,"update":{"build_id":"","result":"none"},"uptime_s":1,"reset_reason":"poweron","rssi":-61,"heap_free":100000}"#;
        while let Ok((mut c, _)) = device.accept().await {
            let mut req = Vec::new();
            while !req.windows(4).any(|w| w == b"\r\n\r\n") {
                let mut b = [0u8; 1024];
                match c.read(&mut b).await {
                    Ok(n) if n > 0 => req.extend_from_slice(&b[..n]),
                    _ => break,
                }
            }
            let text = String::from_utf8_lossy(&req).into_owned();
            let (body, mac) = if text.starts_with("GET /api/v1/nonce ") {
                (format!(r#"{{"nonce":"{nonce}"}}"#), String::new())
            } else if text.starts_with("GET /api/v1/status ") {
                let auth = text.lines().find_map(|l| l.strip_prefix("x-sw-auth: ")).unwrap_or("");
                let mac = crate::device::proto::response_mac(&token, &nonce, auth, 200, status.as_bytes());
                (status.to_string(), format!("X-SW-Auth: {mac}\r\n"))
            } else {
                let _ = other.send(c).await;
                continue;
            };
            let head = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n{mac}Connection: close\r\n\r\n", body.len());
            let _ = c.write_all((head + &body).as_bytes()).await;
        }
    }

    #[tokio::test]
    async fn polls_devices_and_stops_at_shutdown_with_a_request_in_flight() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = sim_cfg(dir.path());
        // A device on trial that never answers its dry run, which is given 130 s
        // (a status request would end by itself after 5 s).
        let device = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let token = format!("sw1_{}", "ab".repeat(32));
        let address = device.local_addr().unwrap().to_string();
        Store::open(&cfg.storage.path).unwrap().add_device("Shed", &address, &token, None, 1).unwrap();
        let (dry_run, mut in_dry_run) = mpsc::channel(8);
        tokio::spawn(device_on_trial(device, token, dry_run));
        let app = start(cfg).await.unwrap();
        let wait = Duration::from_secs(30);
        let mut conn = tokio::time::timeout(wait, in_dry_run.recv()).await.unwrap().unwrap();
        tokio::time::timeout(wait, app.shutdown()).await.expect("shutdown doesn't wait for the device");
        // And the request itself has ended, not just the wait for it.
        tokio::time::timeout(wait, async {
            let mut b = [0u8; 4096];
            while matches!(conn.read(&mut b).await, Ok(n) if n > 0) {}
        })
        .await
        .expect("the request was cancelled");
    }

    #[tokio::test]
    async fn run_ok_on_requested_shutdown() {
        let dir = tempfile::tempdir().unwrap();
        let app = start(sim_cfg(dir.path())).await.unwrap();
        run_app(app, std::future::ready(())).await.unwrap();
    }
}

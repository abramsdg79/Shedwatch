//! Wires the components together into a running monitor.

use std::future::Future;
use std::net::SocketAddr;
use std::time::Duration;

use anyhow::Context;
use tokio::sync::{broadcast, oneshot, watch};
use tokio::task::JoinHandle;

use crate::aggregate::{Aggregator, Sample};
use crate::alerts::AlertEngine;
use crate::clock::now_ms;
use crate::config::Config;
use crate::discord::{DiscordHandle, DiscordNotifier};
use crate::poller::{Hub, Tick, run_poller};
use crate::source::Source;
use crate::store::Store;
use crate::web::{AppState, router};

/// How long the HTTP server may take to drain after shutdown is requested.
/// Long-lived SSE connections never finish on their own, so this bounds them.
const HTTP_DRAIN: Duration = Duration::from_secs(5);

pub struct RunningApp {
    addr: SocketAddr,
    stop: watch::Sender<bool>,
    http_stop: oneshot::Sender<()>,
    http: JoinHandle<()>,
    poller: JoinHandle<()>,
    aggregator: JoinHandle<()>,
    alerts: JoinHandle<()>,
}

impl RunningApp {
    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    /// Stops everything: poller aborted, HTTP drained (bounded), aggregator
    /// flushed and stored, alert task finished.
    pub async fn shutdown(self) {
        self.poller.abort();
        let _ = self.http_stop.send(());
        let mut http = self.http;
        if tokio::time::timeout(HTTP_DRAIN, &mut http).await.is_err() {
            tracing::warn!("http: open connections did not close in {HTTP_DRAIN:?}; dropping them");
            http.abort();
        }
        let _ = self.stop.send(true);
        let _ = self.aggregator.await;
        let _ = self.alerts.await;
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
                if let Some(reading) = t.reading {
                    if let Some(s) = agg.push(&reading) {
                        store_sample(&store, s).await;
                    }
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

async fn alert_task(
    mut rx: broadcast::Receiver<Tick>,
    mut stop: watch::Receiver<bool>,
    mut engine: AlertEngine,
    store: Store,
    discord: DiscordHandle,
) {
    loop {
        let tick = tokio::select! {
            r = rx.recv() => r,
            _ = stop.changed() => break,
        };
        match tick {
            Ok(t) => {
                for event in engine.on_tick(&t) {
                    let st = store.clone();
                    let ev = event.clone();
                    match tokio::task::spawn_blocking(move || st.insert_event(&ev)).await {
                        Ok(Ok(_)) => {}
                        Ok(Err(e)) => tracing::error!("store: insert event failed: {e:#}"),
                        Err(e) => tracing::error!("store: insert event task failed: {e}"),
                    }
                    discord.notify(event);
                }
            }
            Err(broadcast::error::RecvError::Lagged(n)) => {
                tracing::warn!("alerts lagged; skipped {n} ticks");
            }
            Err(broadcast::error::RecvError::Closed) => break,
        }
    }
}

/// Starts all tasks and the HTTP server; returns once the listener is bound.
pub async fn start(cfg: Config) -> anyhow::Result<RunningApp> {
    log_config(&cfg);
    let store = Store::open(&cfg.storage.path).context("opening database")?;
    let source = Source::from_config(&cfg.serial).context("building source")?;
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

    let aggregator = tokio::spawn(aggregator_task(
        agg_rx,
        stop_rx.clone(),
        cfg.poll.store_every_s,
        store.clone(),
    ));
    let alerts = tokio::spawn(alert_task(
        alert_rx,
        stop_rx,
        AlertEngine::new(cfg.alerts.clone()),
        store.clone(),
        discord,
    ));
    let poller = tokio::spawn(run_poller(
        source,
        Duration::from_millis(cfg.poll.interval_ms),
        writer,
        now_ms,
    ));

    let app = router(AppState { hub_tx: hub.tx, latest: hub.latest, store });
    let (http_stop, http_stop_rx) = oneshot::channel::<()>();
    let http = tokio::spawn(async move {
        let served = axum::serve(listener, app).with_graceful_shutdown(async {
            let _ = http_stop_rx.await;
        });
        if let Err(e) = served.await {
            tracing::error!("http server error: {e}");
        }
    });
    tracing::info!("listening on http://{addr}");

    Ok(RunningApp { addr, stop, http_stop, http, poller, aggregator, alerts })
}

/// Runs until `shutdown` completes, then stops cleanly.
pub async fn run(cfg: Config, shutdown: impl Future<Output = ()>) -> anyhow::Result<()> {
    let app = start(cfg).await?;
    shutdown.await;
    tracing::info!("shutdown requested");
    app.shutdown().await;
    Ok(())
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

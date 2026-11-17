use std::time::Duration;

use serde::Serialize;
use tokio::sync::{broadcast, watch};
use tokio::time::{Instant, MissedTickBehavior};

use crate::reading::Reading;
use crate::settings::Settings;
use crate::source::Source;

#[derive(Clone, Debug, Serialize)]
pub struct CommsStatus {
    pub ok: bool,
    pub last_ok_ms: Option<i64>,
    pub failing_since_ms: Option<i64>,
    pub last_error: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct Tick {
    pub ts_ms: i64,
    pub reading: Option<Reading>,
    pub comms: CommsStatus,
}

/// The inverter's settings as last read.
#[derive(Clone, Debug, Serialize)]
pub struct SettingsSnapshot {
    pub ts_ms: i64,
    pub settings: Settings,
    /// The inverter's own clock at `ts_ms`, "%Y-%m-%dT%H:%M:%S" in its local
    /// time; `None` if it could not be read. Kept out of `settings.raw` so the
    /// settings log never sees it tick.
    pub clock: Option<String>,
}

/// Format of `SettingsSnapshot.clock`.
pub const CLOCK_FORMAT: &str = "%Y-%m-%dT%H:%M:%S";

pub struct Hub {
    pub tx: broadcast::Sender<Tick>,
    pub latest: watch::Receiver<Option<Tick>>,
    pub settings: watch::Receiver<Option<SettingsSnapshot>>,
}

pub struct HubWriter {
    pub tx: broadcast::Sender<Tick>,
    pub latest: watch::Sender<Option<Tick>>,
    pub settings: watch::Sender<Option<SettingsSnapshot>>,
}

impl Hub {
    pub fn new() -> (Hub, HubWriter) {
        let (tx, _) = broadcast::channel(64);
        let (latest_tx, latest_rx) = watch::channel(None);
        let (settings_tx, settings_rx) = watch::channel(None);
        (
            Hub { tx: tx.clone(), latest: latest_rx, settings: settings_rx },
            HubWriter { tx, latest: latest_tx, settings: settings_tx },
        )
    }
}

/// Settings change rarely; read them this often (after a good reading).
const SETTINGS_EVERY: Duration = Duration::from_secs(60);
/// After a failed settings read, wait this long before trying again.
const SETTINGS_RETRY: Duration = Duration::from_secs(300);

const BACKOFF: [Duration; 3] = [
    Duration::from_secs(1),
    Duration::from_secs(2),
    Duration::from_secs(5),
];

/// Polls forever, emitting one Tick per interval. After every failed read the
/// source is reconnected (a timed-out RTU context may deliver stale frames).
/// The failing Tick is emitted first, so reconnect cost never delays it. If
/// reconnecting fails it is retried on later ticks with backoff, anchored to
/// the tick instant; the backoff resets after a successful read.
pub async fn run_poller(
    mut source: Source,
    interval: Duration,
    writer: HubWriter,
    now_ms: impl Fn() -> i64,
) {
    let mut ticker = tokio::time::interval(interval);
    ticker.set_missed_tick_behavior(MissedTickBehavior::Skip);

    let mut last_ok_ms: Option<i64> = None;
    let mut failing_since_ms: Option<i64> = None;
    let mut disconnected = false;
    let mut next_attempt = Instant::now();
    let mut reconnect_failures = 0usize;
    let mut last_read_err = String::new();
    let mut last_reconnect_err: Option<String> = None;
    let mut next_settings = Instant::now();

    loop {
        let tick_at = ticker.tick().await;
        let ts_ms = now_ms();

        let mut need_reconnect = false;
        let result: anyhow::Result<Reading> = if disconnected {
            need_reconnect = tick_at >= next_attempt;
            Err(anyhow::anyhow!("port disconnected"))
        } else {
            let r = source.read().await;
            if let Err(e) = &r {
                last_read_err = format!("{e:#}");
                need_reconnect = true;
            }
            r
        };

        let tick = match result {
            Ok(reading) => {
                last_ok_ms = Some(ts_ms);
                failing_since_ms = None;
                reconnect_failures = 0;
                last_reconnect_err = None;
                Tick {
                    ts_ms,
                    reading: Some(reading),
                    comms: CommsStatus {
                        ok: true,
                        last_ok_ms,
                        failing_since_ms: None,
                        last_error: None,
                    },
                }
            }
            Err(_) => {
                failing_since_ms.get_or_insert(ts_ms);
                let last_error = match &last_reconnect_err {
                    Some(r) => format!("read: {last_read_err}; reconnect: {r}"),
                    None => format!("read: {last_read_err}"),
                };
                Tick {
                    ts_ms,
                    reading: None,
                    comms: CommsStatus {
                        ok: false,
                        last_ok_ms,
                        failing_since_ms,
                        last_error: Some(last_error),
                    },
                }
            }
        };

        let read_ok = tick.reading.is_some();
        writer.latest.send_replace(Some(tick.clone()));
        let _ = writer.tx.send(tick);

        // Settings ride along after a good reading, once a minute. A failure
        // only delays the next try; the bus is reset as after a failed read.
        if read_ok && !need_reconnect && Instant::now() >= next_settings {
            match source.read_settings().await {
                Ok(Some(s)) => {
                    let ts_ms = now_ms();
                    // Right after the settings; a failure only hides the clock.
                    let clock = match source.read_clock().await {
                        Ok(c) => c.map(|t| t.format(CLOCK_FORMAT).to_string()),
                        Err(e) => {
                            tracing::warn!("reading inverter clock: {e:#}");
                            None
                        }
                    };
                    writer.settings.send_replace(Some(SettingsSnapshot { ts_ms, settings: s, clock }));
                    next_settings = Instant::now() + SETTINGS_EVERY;
                }
                Ok(None) => next_settings = Instant::now() + SETTINGS_RETRY,
                Err(e) => {
                    tracing::warn!("reading inverter settings: {e:#}");
                    next_settings = Instant::now() + SETTINGS_RETRY;
                    need_reconnect = true;
                }
            }
        }

        if need_reconnect {
            match source.reconnect().await {
                Ok(()) => {
                    disconnected = false;
                    last_reconnect_err = None;
                }
                Err(e) => {
                    disconnected = true;
                    last_reconnect_err = Some(format!("{e:#}"));
                    let delay = BACKOFF[reconnect_failures.min(BACKOFF.len() - 1)];
                    reconnect_failures += 1;
                    next_attempt = tick_at + delay;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::source::SimSource;
    use std::collections::VecDeque;
    use std::sync::{Arc, Mutex};

    fn ok() -> anyhow::Result<Reading> {
        Ok(SimSource::reading_at(0.0, 0))
    }
    fn err() -> anyhow::Result<Reading> {
        Err(anyhow::anyhow!("boom"))
    }

    struct Run {
        ticks: Vec<Tick>,
        /// Reconnect attempt times, in ms since start.
        attempts: Vec<u128>,
    }

    async fn run(
        script: Vec<anyhow::Result<Reading>>,
        reconnect_results: Vec<anyhow::Result<()>>,
        n: usize,
    ) -> Run {
        let reconnects = Arc::new(Mutex::new(Vec::new()));
        let source = Source::Scripted {
            queue: VecDeque::from(script),
            reconnect_results: VecDeque::from(reconnect_results),
            reconnects: reconnects.clone(),
        };
        let (hub, writer) = Hub::new();
        let mut rx = hub.tx.subscribe();
        let start = Instant::now();
        let handle = tokio::spawn(run_poller(
            source,
            Duration::from_secs(1),
            writer,
            move || start.elapsed().as_millis() as i64,
        ));
        let mut ticks = Vec::new();
        for _ in 0..n {
            ticks.push(rx.recv().await.unwrap());
        }
        handle.abort();
        let attempts = reconnects
            .lock()
            .unwrap()
            .iter()
            .map(|i| i.duration_since(start).as_millis())
            .collect();
        Run { ticks, attempts }
    }

    async fn collect(script: Vec<anyhow::Result<Reading>>, n: usize) -> (Vec<Tick>, usize) {
        let r = run(script, vec![], n).await;
        (r.ticks, r.attempts.len())
    }

    fn rerr() -> anyhow::Result<()> {
        Err(anyhow::anyhow!("no such device"))
    }

    #[tokio::test(start_paused = true)]
    async fn emits_one_tick_per_attempt() {
        let (ticks, _) = collect(vec![ok(), ok(), ok()], 3).await;
        assert_eq!(ticks.len(), 3);
        assert!(ticks.iter().all(|t| t.comms.ok && t.reading.is_some()));
    }

    #[tokio::test(start_paused = true)]
    async fn failure_sets_failing_since_and_success_clears_it() {
        let (t, _) = collect(vec![ok(), err(), err(), ok()], 4).await;
        assert_eq!(t[1].comms.failing_since_ms, Some(t[1].ts_ms));
        assert_eq!(t[2].comms.failing_since_ms, Some(t[1].ts_ms));
        assert!(!t[1].comms.ok && t[1].reading.is_none());
        assert!(t[3].comms.ok && t[3].comms.failing_since_ms.is_none());
        assert_eq!(t[0].comms.last_ok_ms, Some(t[0].ts_ms));
        assert_eq!(t[1].comms.last_ok_ms, Some(t[0].ts_ms));
        assert_eq!(t[2].comms.last_ok_ms, Some(t[0].ts_ms));
        assert_eq!(t[3].comms.last_ok_ms, Some(t[3].ts_ms));
    }

    #[tokio::test(start_paused = true)]
    async fn replug_recovers() {
        let mut script = vec![ok()];
        script.extend((0..5).map(|_| err()));
        script.push(ok());
        let (t, _) = collect(script, 7).await;
        assert!(t[1..6].iter().all(|t| !t.comms.ok));
        assert!(t[6].comms.ok && t[6].comms.failing_since_ms.is_none());
    }

    #[tokio::test(start_paused = true)]
    async fn reconnects_after_each_failure() {
        let (_, reconnects) = collect(vec![ok(), err(), err(), ok(), err()], 5).await;
        assert_eq!(reconnects, 3);
    }

    #[tokio::test(start_paused = true)]
    async fn reconnect_backoff_schedule() {
        let r = run(vec![err()], (0..10).map(|_| rerr()).collect(), 14).await;
        // Failed read at 0, then +1 s, +2 s, +5 s, +5 s after each failure;
        // never an attempt before next_at.
        assert_eq!(r.attempts[..5], [0, 1000, 3000, 8000, 13000]);
    }

    #[tokio::test(start_paused = true)]
    async fn backoff_resets_after_recovery() {
        let r = run(
            vec![err(), ok(), err()],
            vec![rerr(), Ok(()), rerr(), Ok(())],
            6,
        )
        .await;
        // fail at 0 (retry +1 s, recovers), read ok at 2, fail at 3, retry at +1 s again.
        assert_eq!(r.attempts[..4], [0, 1000, 3000, 4000]);
        assert!(r.ticks[2].comms.ok);
    }

    #[tokio::test(start_paused = true)]
    async fn failing_since_pinned_during_reconnect_failures() {
        let r = run(vec![ok(), err()], (0..20).map(|_| rerr()).collect(), 8).await;
        let first = r.ticks[1].ts_ms;
        assert!(
            r.ticks[1..]
                .iter()
                .all(|t| !t.comms.ok && t.comms.failing_since_ms == Some(first))
        );
        assert_eq!(r.ticks[1].comms.last_ok_ms, Some(r.ticks[0].ts_ms));
    }

    #[tokio::test(start_paused = true)]
    async fn failing_ticks_keep_flowing_while_disconnected() {
        let r = run(vec![err()], (0..20).map(|_| rerr()).collect(), 10).await;
        let gaps: Vec<i64> = r.ticks.windows(2).map(|w| w[1].ts_ms - w[0].ts_ms).collect();
        assert!(gaps.iter().all(|g| *g == 1000), "{gaps:?}");
        let last = r.ticks[9].comms.last_error.as_deref().unwrap();
        assert!(last.contains("read: boom") && last.contains("reconnect: no such device"), "{last}");
    }
}

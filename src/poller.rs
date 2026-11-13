use std::time::Duration;

use serde::Serialize;
use tokio::sync::{broadcast, watch};
use tokio::time::{Instant, MissedTickBehavior};

use crate::reading::Reading;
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

pub struct Hub {
    pub tx: broadcast::Sender<Tick>,
    pub latest: watch::Receiver<Option<Tick>>,
}

pub struct HubWriter {
    pub tx: broadcast::Sender<Tick>,
    pub latest: watch::Sender<Option<Tick>>,
}

impl Hub {
    pub fn new() -> (Hub, HubWriter) {
        let (tx, _) = broadcast::channel(64);
        let (latest_tx, latest_rx) = watch::channel(None);
        (
            Hub { tx: tx.clone(), latest: latest_rx },
            HubWriter { tx, latest: latest_tx },
        )
    }
}

const BACKOFF: [Duration; 3] = [
    Duration::from_secs(1),
    Duration::from_secs(2),
    Duration::from_secs(5),
];

/// Polls forever, emitting one Tick per interval. After every failed read the
/// source is reconnected (a timed-out RTU context may deliver stale frames);
/// if reconnecting fails it is retried on later ticks with backoff.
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
    // Some(next allowed attempt, backoff index) while the port is disconnected.
    let mut disconnected: Option<(Instant, usize)> = None;

    loop {
        ticker.tick().await;
        let ts_ms = now_ms();

        let result: anyhow::Result<Reading> = match disconnected {
            Some((next_at, idx)) => {
                if Instant::now() >= next_at {
                    match source.reconnect().await {
                        Ok(()) => {
                            disconnected = None;
                            source.read().await
                        }
                        Err(e) => {
                            let idx = (idx + 1).min(BACKOFF.len() - 1);
                            disconnected = Some((Instant::now() + BACKOFF[idx], idx));
                            Err(e)
                        }
                    }
                } else {
                    Err(anyhow::anyhow!("serial port disconnected, retrying"))
                }
            }
            None => source.read().await,
        };

        let tick = match result {
            Ok(reading) => {
                last_ok_ms = Some(ts_ms);
                failing_since_ms = None;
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
            Err(e) => {
                failing_since_ms.get_or_insert(ts_ms);
                if disconnected.is_none() && source.reconnect().await.is_err() {
                    disconnected = Some((Instant::now() + BACKOFF[0], 0));
                }
                Tick {
                    ts_ms,
                    reading: None,
                    comms: CommsStatus {
                        ok: false,
                        last_ok_ms,
                        failing_since_ms,
                        last_error: Some(format!("{e:#}")),
                    },
                }
            }
        };

        writer.latest.send_replace(Some(tick.clone()));
        let _ = writer.tx.send(tick);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::source::SimSource;
    use std::collections::VecDeque;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn ok() -> anyhow::Result<Reading> {
        Ok(SimSource::reading_at(0.0, 0))
    }
    fn err() -> anyhow::Result<Reading> {
        Err(anyhow::anyhow!("boom"))
    }

    async fn collect(script: Vec<anyhow::Result<Reading>>, n: usize) -> (Vec<Tick>, usize) {
        let reconnects = Arc::new(AtomicUsize::new(0));
        let source = Source::Scripted {
            queue: VecDeque::from(script),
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
        (ticks, reconnects.load(Ordering::SeqCst))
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
}

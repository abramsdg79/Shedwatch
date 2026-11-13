use std::time::Duration;

use chrono::DateTime;
use serde_json::{Value, json};
use tokio::sync::mpsc;

use crate::event::{Event, EventKind};

const RED: u32 = 0xE74C3C;
const GREEN: u32 = 0x2ECC71;
const AMBER: u32 = 0xF39C12;
const MAX_RETRY_AFTER: Duration = Duration::from_secs(60);

/// Build the Discord webhook body for an event.
pub fn embed_for(e: &Event) -> Value {
    let color = match e.kind {
        EventKind::GridLost | EventKind::FaultSet | EventKind::CommsLost => RED,
        EventKind::GridRestored
        | EventKind::FaultCleared
        | EventKind::CommsRestored
        | EventKind::SocAbove => GREEN,
        EventKind::SocBelow => AMBER,
    };
    let timestamp = DateTime::from_timestamp_millis(e.ts_ms)
        .map(|t| t.to_rfc3339_opts(chrono::SecondsFormat::Secs, true))
        .unwrap_or_default();
    json!({"embeds": [{
        "title": e.message,
        "description": e.data.to_string(),
        "color": color,
        "timestamp": timestamp,
    }]})
}

#[derive(Clone)]
pub struct DiscordHandle {
    tx: Option<mpsc::Sender<Event>>,
    worker: Option<std::sync::Arc<std::sync::Mutex<Option<tokio::task::JoinHandle<()>>>>>,
}

impl DiscordHandle {
    /// Drops this handle's sender and waits up to `timeout` for the worker to
    /// send what is queued. Only effective when this is the last handle.
    pub async fn close(self, timeout: Duration) {
        let Self { tx, worker } = self;
        drop(tx);
        let handle = worker.and_then(|w| w.lock().ok().and_then(|mut g| g.take()));
        if let Some(h) = handle {
            if tokio::time::timeout(timeout, h).await.is_err() {
                tracing::warn!("discord: queued notifications not sent within {timeout:?}; giving up");
            }
        }
    }

    /// Non-blocking; drops the event (with a warning) if there is no webhook or the queue is full.
    pub fn notify(&self, e: Event) {
        match &self.tx {
            None => tracing::warn!("discord webhook not configured; dropping notification"),
            Some(tx) => {
                if tx.try_send(e).is_err() {
                    tracing::warn!("discord queue full or closed; dropping notification");
                }
            }
        }
    }
}

pub struct DiscordNotifier;

impl DiscordNotifier {
    pub fn spawn(webhook_url: Option<String>) -> DiscordHandle {
        Self::spawn_with_backoff(
            webhook_url,
            vec![
                Duration::from_secs(2),
                Duration::from_secs(4),
                Duration::from_secs(8),
            ],
        )
    }

    /// `backoff[i]` is the wait before attempt `i + 2`; attempts = `backoff.len() + 1`.
    pub(crate) fn spawn_with_backoff(
        webhook_url: Option<String>,
        backoff: Vec<Duration>,
    ) -> DiscordHandle {
        let Some(url) = webhook_url else {
            return DiscordHandle { tx: None, worker: None };
        };
        let (tx, mut rx) = mpsc::channel::<Event>(100);
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(10))
            .build()
            .expect("reqwest client");
        let worker = tokio::spawn(async move {
            while let Some(e) = rx.recv().await {
                send_with_retry(&client, &url, &embed_for(&e), &backoff).await;
            }
        });
        DiscordHandle {
            tx: Some(tx),
            worker: Some(std::sync::Arc::new(std::sync::Mutex::new(Some(worker)))),
        }
    }
}

async fn send_with_retry(client: &reqwest::Client, url: &str, body: &Value, backoff: &[Duration]) {
    let attempts = backoff.len() + 1;
    for attempt in 0..attempts {
        let mut wait = backoff.get(attempt).copied();
        match client.post(url).json(body).send().await {
            Ok(resp) if resp.status().is_success() => return,
            Ok(resp) if resp.status().as_u16() == 429 => {
                let retry_after = resp
                    .json::<Value>()
                    .await
                    .ok()
                    .and_then(|v| v["retry_after"].as_f64())
                    .filter(|s| s.is_finite() && *s >= 0.0);
                if let Some(s) = retry_after {
                    wait = Some(Duration::from_secs_f64(s).min(MAX_RETRY_AFTER));
                }
                tracing::warn!(attempt = attempt + 1, "discord webhook rate limited");
            }
            Ok(resp) => {
                tracing::warn!(attempt = attempt + 1, status = %resp.status(), "discord webhook failed");
            }
            Err(err) => {
                // Strip the URL: it contains the webhook secret.
                tracing::warn!(attempt = attempt + 1, error = %err.without_url(), "discord webhook request error");
            }
        }
        if attempt + 1 < attempts {
            if let Some(w) = wait {
                tokio::time::sleep(w).await;
            }
        }
    }
    tracing::error!("discord webhook: giving up after {attempts} attempts");
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;
    use wiremock::matchers::method;
    use wiremock::{Mock, MockServer, ResponseTemplate};

    fn ev(kind: EventKind, msg: &str) -> Event {
        Event { id: None, ts_ms: 1_700_000_000_000, kind, message: msg.into(), data: json!({}) }
    }

    #[test]
    fn embed_colours_and_title() {
        let v = embed_for(&ev(EventKind::GridLost, "⚡ Grid lost"));
        assert_eq!(v["embeds"][0]["color"], 15158332);
        assert_eq!(v["embeds"][0]["title"], "⚡ Grid lost");
        assert_eq!(v["embeds"][0]["timestamp"], "2023-11-14T22:13:20Z");
        let v = embed_for(&ev(EventKind::SocBelow, "low"));
        assert_eq!(v["embeds"][0]["color"], 15965202);
        let v = embed_for(&ev(EventKind::CommsRestored, "ok"));
        assert_eq!(v["embeds"][0]["color"], 0x2ECC71);
    }

    #[tokio::test]
    async fn retries_then_succeeds() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(500))
            .up_to_n_times(1)
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(204))
            .expect(1)
            .mount(&server)
            .await;
        let h = DiscordNotifier::spawn_with_backoff(
            Some(server.uri()),
            vec![Duration::from_millis(10); 3],
        );
        h.notify(ev(EventKind::GridLost, "x"));
        for _ in 0..200 {
            if server.received_requests().await.unwrap().len() >= 2 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(server.received_requests().await.unwrap().len(), 2);
    }

    #[tokio::test]
    async fn notify_never_blocks_when_endpoint_dead() {
        let h = DiscordNotifier::spawn(Some("http://127.0.0.1:9/".into()));
        let t = Instant::now();
        for _ in 0..200 {
            h.notify(ev(EventKind::GridLost, "x"));
        }
        assert!(t.elapsed() < Duration::from_millis(50), "took {:?}", t.elapsed());
    }
}

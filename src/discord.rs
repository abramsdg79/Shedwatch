use std::time::Duration;

use chrono::DateTime;
use serde_json::{Value, json};
use tokio::sync::mpsc;

use crate::event::{Event, EventKind};

const RED: u32 = 0xE74C3C;
const GREEN: u32 = 0x2ECC71;
const AMBER: u32 = 0xF39C12;
const BLUE: u32 = 0x3498DB;
const MAX_RETRY_AFTER: Duration = Duration::from_secs(60);

const MAX_TITLE_CHARS: usize = 256;

/// Power like the UI: "870 W" below 1 kW, else "1.23 kW".
pub(crate) fn format_power(w: f64) -> String {
    if w.abs() < 1000.0 {
        format!("{} W", w.round() as i64)
    } else {
        format!("{:.2} kW", w / 1000.0)
    }
}

fn truncate_title(s: &str) -> String {
    if s.chars().count() <= MAX_TITLE_CHARS {
        return s.to_string();
    }
    let mut t: String = s.chars().take(MAX_TITLE_CHARS - 1).collect();
    t.push('…');
    t
}

fn description_for(e: &Event) -> Option<String> {
    let d = &e.data;
    match e.kind {
        EventKind::CommsLost => {
            let since_ms = d["since_ms"].as_i64()?;
            Some(format!("No reading since <t:{}:T>", since_ms / 1000))
        }
        EventKind::FaultSet => {
            let strs = |v: &Value| -> Option<Vec<String>> {
                v.as_array()
                    .map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect())
            };
            let all = strs(&d["all"])?;
            if all.is_empty() || Some(&all) == strs(&d["codes"]).as_ref() {
                return None;
            }
            Some(format!("Active: {}", all.join(", ")))
        }
        EventKind::GridLost => {
            if let Some(t) = d["text"].as_str() {
                return Some(t.to_string());
            }
            let soc = d["soc"].as_u64()?;
            let load = d["load_w"].as_f64()?;
            Some(format!("Battery {soc}% · home {}", format_power(load)))
        }
        EventKind::GridRestored | EventKind::RuntimeLow | EventKind::BackupShort | EventKind::DailySummary => {
            d["text"].as_str().map(String::from)
        }
        _ => None,
    }
}

/// Build the Discord webhook body for an event.
pub fn embed_for(e: &Event) -> Value {
    let color = match e.kind {
        EventKind::GridLost
        | EventKind::FaultSet
        | EventKind::CommsLost
        | EventKind::RuntimeLow => RED,
        EventKind::GridRestored
        | EventKind::FaultCleared
        | EventKind::CommsRestored
        | EventKind::SocAbove => GREEN,
        EventKind::SocBelow | EventKind::BackupShort => AMBER,
        EventKind::DailySummary => BLUE,
    };
    let mut embed = json!({
        "title": truncate_title(&e.message),
        "color": color,
    });
    if let Some(d) = description_for(e) {
        embed["description"] = json!(d);
    }
    if let Some(t) = DateTime::from_timestamp_millis(e.ts_ms) {
        embed["timestamp"] = json!(t.to_rfc3339_opts(chrono::SecondsFormat::Secs, true));
    }
    json!({"embeds": [embed]})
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
        if let Some(mut h) = handle {
            if tokio::time::timeout(timeout, &mut h).await.is_err() {
                h.abort();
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

/// Retry policy for one event: exponential backoff from `initial`, each wait
/// capped at `cap`, until `budget` total time has been spent.
#[derive(Clone, Copy, Debug)]
pub(crate) struct RetryPolicy {
    pub initial: Duration,
    pub cap: Duration,
    pub budget: Duration,
}

impl RetryPolicy {
    const PRODUCTION: RetryPolicy = RetryPolicy {
        initial: Duration::from_secs(2),
        cap: MAX_RETRY_AFTER,
        budget: Duration::from_secs(600),
    };

    fn backoff(&self, attempt: u32) -> Duration {
        self.initial
            .checked_mul(1u32.checked_shl(attempt).unwrap_or(u32::MAX))
            .unwrap_or(self.cap)
            .min(self.cap)
    }
}

impl DiscordNotifier {
    /// One POST with no queue or retry. A non-2xx status is an error carrying
    /// the status and body. The URL (a secret) never appears in the error.
    pub async fn send_once(webhook_url: &str, e: &Event) -> anyhow::Result<()> {
        let client = reqwest::Client::builder().timeout(Duration::from_secs(10)).build()?;
        let resp = client
            .post(webhook_url)
            .json(&embed_for(e))
            .send()
            .await
            .map_err(|err| anyhow::anyhow!("request failed: {}", err.without_url()))?;
        let status = resp.status();
        if status.is_success() {
            return Ok(());
        }
        let body = resp.text().await.unwrap_or_default();
        anyhow::bail!("discord webhook returned {status}: {body}")
    }

    /// Like `send_once`, but the error is only the HTTP status or "could not
    /// connect": never the reply body, which for a URL that isn't Discord
    /// could be some other service's page (used by the Settings test button).
    pub async fn send_test(webhook_url: &str, e: &Event) -> Result<(), String> {
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(10))
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|_| "could not send".to_string())?;
        match client.post(webhook_url).json(&embed_for(e)).send().await {
            Ok(r) if r.status().is_success() => Ok(()),
            Ok(r) => Err(format!("it answered HTTP {}", r.status().as_u16())),
            Err(_) => Err("could not connect to it".to_string()),
        }
    }

    pub fn spawn(webhook_url: Option<String>) -> DiscordHandle {
        Self::spawn_with_policy(webhook_url, RetryPolicy::PRODUCTION)
    }

    pub(crate) fn spawn_with_policy(webhook_url: Option<String>, policy: RetryPolicy) -> DiscordHandle {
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
                send_with_retry(&client, &url, &embed_for(&e), policy).await;
            }
        });
        DiscordHandle {
            tx: Some(tx),
            worker: Some(std::sync::Arc::new(std::sync::Mutex::new(Some(worker)))),
        }
    }
}

async fn send_with_retry(client: &reqwest::Client, url: &str, body: &Value, policy: RetryPolicy) {
    let started = tokio::time::Instant::now();
    let mut attempt: u32 = 0;
    loop {
        let mut wait = policy.backoff(attempt);
        attempt += 1;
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
                    wait = Duration::try_from_secs_f64(s).unwrap_or(policy.cap).min(policy.cap);
                }
                tracing::warn!(attempt, "discord webhook rate limited");
            }
            Ok(resp) if resp.status().is_client_error() => {
                tracing::error!(status = %resp.status(), "discord webhook rejected the notification; not retrying");
                return;
            }
            Ok(resp) => {
                tracing::warn!(attempt, status = %resp.status(), "discord webhook failed");
            }
            Err(err) => {
                // Strip the URL: it contains the webhook secret.
                tracing::warn!(attempt, error = %err.without_url(), "discord webhook request error");
            }
        }
        if started.elapsed() + wait > policy.budget {
            tracing::error!(attempt, "discord webhook: giving up, retry budget {:?} spent", policy.budget);
            return;
        }
        tokio::time::sleep(wait).await;
    }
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
    fn new_kinds_colour_and_text_description() {
        for (k, c) in [
            (EventKind::RuntimeLow, 0xE74C3Cu32),
            (EventKind::BackupShort, 0xF39C12),
            (EventKind::DailySummary, 0x3498DB),
            (EventKind::GridRestored, 0x2ECC71),
        ] {
            let v = embed_for(&ev_data(k, "t", json!({"text": "hello"})));
            assert_eq!(v["embeds"][0]["color"], c, "{k:?}");
            assert_eq!(v["embeds"][0]["description"], "hello", "{k:?}");
        }
    }

    #[tokio::test]
    async fn send_once_ok_and_error_status() {
        let server = MockServer::start().await;
        Mock::given(method("POST")).respond_with(ResponseTemplate::new(204)).up_to_n_times(1).mount(&server).await;
        Mock::given(method("POST")).respond_with(ResponseTemplate::new(400).set_body_string("bad hook")).mount(&server).await;
        let e = ev(EventKind::GridRestored, "x");
        DiscordNotifier::send_once(&server.uri(), &e).await.unwrap();
        let err = DiscordNotifier::send_once(&server.uri(), &e).await.unwrap_err().to_string();
        assert!(err.contains("400") && err.contains("bad hook"), "{err}");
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

    fn fast(budget_ms: u64) -> RetryPolicy {
        RetryPolicy {
            initial: Duration::from_millis(5),
            cap: Duration::from_millis(20),
            budget: Duration::from_millis(budget_ms),
        }
    }

    async fn wait_for_requests(server: &MockServer, n: usize) {
        for _ in 0..300 {
            if server.received_requests().await.unwrap().len() >= n {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        tokio::time::sleep(Duration::from_millis(150)).await;
    }

    #[tokio::test]
    async fn retries_5xx_then_succeeds() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(500))
            .up_to_n_times(2)
            .mount(&server)
            .await;
        Mock::given(method("POST")).respond_with(ResponseTemplate::new(204)).mount(&server).await;
        let h = DiscordNotifier::spawn_with_policy(Some(server.uri()), fast(5000));
        h.notify(ev(EventKind::GridLost, "x"));
        wait_for_requests(&server, 3).await;
        assert_eq!(server.received_requests().await.unwrap().len(), 3);
    }

    #[tokio::test]
    async fn other_4xx_is_not_retried() {
        let server = MockServer::start().await;
        Mock::given(method("POST")).respond_with(ResponseTemplate::new(404)).mount(&server).await;
        let h = DiscordNotifier::spawn_with_policy(Some(server.uri()), fast(5000));
        h.notify(ev(EventKind::GridLost, "x"));
        wait_for_requests(&server, 2).await;
        assert_eq!(server.received_requests().await.unwrap().len(), 1);
    }

    #[tokio::test]
    async fn rate_limit_429_is_retried() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(429).set_body_json(json!({"retry_after": 0.01})))
            .up_to_n_times(1)
            .mount(&server)
            .await;
        Mock::given(method("POST")).respond_with(ResponseTemplate::new(204)).mount(&server).await;
        let h = DiscordNotifier::spawn_with_policy(Some(server.uri()), fast(5000));
        h.notify(ev(EventKind::GridLost, "x"));
        wait_for_requests(&server, 2).await;
        assert_eq!(server.received_requests().await.unwrap().len(), 2);
    }

    #[tokio::test]
    async fn gives_up_when_budget_spent() {
        let server = MockServer::start().await;
        Mock::given(method("POST")).respond_with(ResponseTemplate::new(503)).mount(&server).await;
        let h = DiscordNotifier::spawn_with_policy(Some(server.uri()), fast(100));
        h.notify(ev(EventKind::GridLost, "x"));
        tokio::time::sleep(Duration::from_millis(600)).await;
        let n = server.received_requests().await.unwrap().len();
        assert!((2..=25).contains(&n), "requests: {n}");
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert_eq!(server.received_requests().await.unwrap().len(), n, "kept retrying past budget");
    }

    #[tokio::test]
    async fn close_returns_within_timeout_mid_retry() {
        let server = MockServer::start().await;
        Mock::given(method("POST")).respond_with(ResponseTemplate::new(500)).mount(&server).await;
        let policy = RetryPolicy {
            initial: Duration::from_secs(30),
            cap: Duration::from_secs(60),
            budget: Duration::from_secs(600),
        };
        let h = DiscordNotifier::spawn_with_policy(Some(server.uri()), policy);
        h.notify(ev(EventKind::GridLost, "x"));
        wait_for_requests(&server, 1).await;
        let t = Instant::now();
        h.close(Duration::from_millis(200)).await;
        assert!(t.elapsed() < Duration::from_secs(2), "took {:?}", t.elapsed());
    }

    #[test]
    fn backoff_doubles_and_caps() {
        let p = RetryPolicy::PRODUCTION;
        let w: Vec<u64> = (0..8).map(|a| p.backoff(a).as_secs()).collect();
        assert_eq!(w, vec![2, 4, 8, 16, 32, 60, 60, 60]);
        assert_eq!(p.backoff(200), Duration::from_secs(60));
        assert_eq!(p.budget, Duration::from_secs(600));
    }

    fn ev_data(kind: EventKind, msg: &str, data: Value) -> Event {
        Event { id: None, ts_ms: 1_700_000_000_000, kind, message: msg.into(), data }
    }

    #[test]
    fn description_omitted_by_default() {
        for (k, d) in [
            (EventKind::GridRestored, json!({"outage_s": 8880})),
            (EventKind::SocBelow, json!({"soc": 20})),
            (EventKind::GridLost, json!({})),
        ] {
            let v = embed_for(&ev_data(k, "t", d));
            assert!(v["embeds"][0].get("description").is_none(), "{k:?}");
        }
    }

    #[test]
    fn comms_lost_description_uses_discord_timestamp() {
        let v = embed_for(&ev_data(EventKind::CommsLost, "t", json!({"since_ms": 1_700_000_123_456i64})));
        assert_eq!(v["embeds"][0]["description"], "No reading since <t:1700000123:T>");
    }

    #[test]
    fn fault_set_description_lists_active_when_different() {
        let v = embed_for(&ev_data(EventKind::FaultSet, "t", json!({"codes": ["F17"], "all": ["F02", "F17"]})));
        assert_eq!(v["embeds"][0]["description"], "Active: F02, F17");
        let v = embed_for(&ev_data(EventKind::FaultSet, "t", json!({"codes": ["F02"], "all": ["F02"]})));
        assert!(v["embeds"][0].get("description").is_none());
    }

    #[test]
    fn grid_lost_description_and_power_format() {
        let v = embed_for(&ev_data(EventKind::GridLost, "t", json!({"soc": 81, "load_w": 870})));
        assert_eq!(v["embeds"][0]["description"], "Battery 81% · home 870 W");
        let v = embed_for(&ev_data(EventKind::GridLost, "t", json!({"soc": 5, "load_w": 1234})));
        assert_eq!(v["embeds"][0]["description"], "Battery 5% · home 1.23 kW");
    }

    #[test]
    fn grid_lost_prefers_text() {
        let v = embed_for(&ev_data(EventKind::GridLost, "t", json!({"soc": 81, "load_w": 870, "text": "Grid still down"})));
        assert_eq!(v["embeds"][0]["description"], "Grid still down");
    }

    #[test]
    fn long_title_truncated_char_safely() {
        let long = "⚡".repeat(300);
        let v = embed_for(&ev(EventKind::GridLost, &long));
        let t = v["embeds"][0]["title"].as_str().unwrap();
        assert_eq!(t.chars().count(), 256);
        assert!(t.ends_with('…'));
        let exact = "a".repeat(256);
        assert_eq!(embed_for(&ev(EventKind::GridLost, &exact))["embeds"][0]["title"], exact.as_str());
    }

    #[test]
    fn bad_timestamp_is_omitted() {
        let mut e = ev(EventKind::GridLost, "x");
        e.ts_ms = i64::MAX;
        assert!(embed_for(&e)["embeds"][0].get("timestamp").is_none());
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

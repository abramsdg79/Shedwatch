use std::collections::VecDeque;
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
        EventKind::GridRestored
        | EventKind::RuntimeLow
        | EventKind::BackupShort
        | EventKind::DailySummary
        | EventKind::MeterLow
        | EventKind::MeterReminder
        | EventKind::MeterBelowFloor
        | EventKind::MeterOk => {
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
        | EventKind::RuntimeLow
        | EventKind::MeterBelowFloor => RED,
        EventKind::GridRestored
        | EventKind::FaultCleared
        | EventKind::CommsRestored
        | EventKind::SocAbove
        | EventKind::MeterOk => GREEN,
        EventKind::SocBelow | EventKind::BackupShort | EventKind::MeterLow | EventKind::MeterReminder => AMBER,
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
        if let Some(mut h) = handle
            && tokio::time::timeout(timeout, &mut h).await.is_err()
        {
            h.abort();
            tracing::warn!("discord: queued notifications not sent within {timeout:?}; giving up");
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

/// When Discord can't be reached, alerts wait in a backlog and are retried
/// with backoff: from `initial`, doubling, each wait capped at `cap` for the
/// first `slow_after` of a failure streak, then every `slow_interval`. An
/// alert still unsent after `max_age` is dropped; the backlog holds at most
/// `max_backlog` alerts (the oldest is dropped first). Alerts sent more than
/// `late_after` after they were queued get a "sent late" footer.
#[derive(Clone, Copy, Debug)]
pub(crate) struct RetryPolicy {
    pub initial: Duration,
    pub cap: Duration,
    pub slow_after: Duration,
    pub slow_interval: Duration,
    pub max_age: Duration,
    pub max_backlog: usize,
    pub late_after: Duration,
}

impl RetryPolicy {
    const PRODUCTION: RetryPolicy = RetryPolicy {
        initial: Duration::from_secs(2),
        cap: MAX_RETRY_AFTER,
        slow_after: Duration::from_secs(600),
        slow_interval: Duration::from_secs(300),
        max_age: Duration::from_secs(12 * 3600),
        max_backlog: 200,
        late_after: Duration::from_secs(120),
    };

    fn backoff(&self, attempt: u32) -> Duration {
        self.initial
            .checked_mul(1u32.checked_shl(attempt).unwrap_or(u32::MAX))
            .unwrap_or(self.cap)
            .min(self.cap)
    }

    /// Wait before the next try, given how many tries in a row have failed
    /// and how long ago the streak began.
    fn wait_after(&self, failures: u32, failing_for: Duration) -> Duration {
        if failing_for >= self.slow_after {
            self.slow_interval
        } else {
            self.backoff(failures.saturating_sub(1))
        }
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
        let (tx, rx) = mpsc::channel::<Event>(100);
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(10))
            .build()
            .expect("reqwest client");
        let worker = tokio::spawn(run_worker(client, url, rx, policy));
        DiscordHandle {
            tx: Some(tx),
            worker: Some(std::sync::Arc::new(std::sync::Mutex::new(Some(worker)))),
        }
    }
}

struct Queued {
    event: Event,
    queued_at: tokio::time::Instant,
}

enum Outcome {
    Sent,
    Rejected,
    /// Try again later; Discord may say how long to wait.
    Retry(Option<Duration>),
}

fn push_capped(backlog: &mut VecDeque<Queued>, e: Event, policy: &RetryPolicy) {
    if backlog.len() >= policy.max_backlog {
        backlog.pop_front();
        tracing::warn!("discord backlog full; dropped the oldest unsent notification");
    }
    backlog.push_back(Queued { event: e, queued_at: tokio::time::Instant::now() });
}

/// Body for one queued alert, with a footer when it is going out late.
fn body_for(q: &Queued, policy: &RetryPolicy) -> Value {
    let mut body = embed_for(&q.event);
    if q.queued_at.elapsed() >= policy.late_after {
        body["embeds"][0]["footer"] = json!({"text": "Sent late: Discord could not be reached at the time"});
    }
    body
}

/// Sends queued alerts in order. While the oldest one can't be sent, newer
/// ones wait behind it so the channel stays in time order.
async fn run_worker(client: reqwest::Client, url: String, mut rx: mpsc::Receiver<Event>, policy: RetryPolicy) {
    let mut backlog: VecDeque<Queued> = VecDeque::new();
    let mut closed = false;
    let mut failures: u32 = 0;
    let mut failing_since: Option<tokio::time::Instant> = None;
    loop {
        if backlog.is_empty() {
            if closed {
                return;
            }
            match rx.recv().await {
                Some(e) => push_capped(&mut backlog, e, &policy),
                None => return,
            }
        }
        while let Ok(e) = rx.try_recv() {
            push_capped(&mut backlog, e, &policy);
        }
        while backlog.front().is_some_and(|q| q.queued_at.elapsed() > policy.max_age) {
            backlog.pop_front();
            tracing::error!("discord: dropped a notification unsent after {:?}", policy.max_age);
        }
        let Some(head) = backlog.front() else { continue };
        let body = body_for(head, &policy);
        let wait = match try_send(&client, &url, &body).await {
            Outcome::Sent | Outcome::Rejected => {
                backlog.pop_front();
                if failures > 0 {
                    tracing::info!(after_failures = failures, waiting = backlog.len(), "discord webhook reachable again");
                }
                failures = 0;
                failing_since = None;
                continue;
            }
            Outcome::Retry(retry_after) => {
                failures += 1;
                let since = *failing_since.get_or_insert_with(tokio::time::Instant::now);
                let wait = retry_after.unwrap_or_else(|| policy.wait_after(failures, since.elapsed()));
                tracing::warn!(attempt = failures, waiting = backlog.len(), "discord: will retry in {wait:?}");
                wait
            }
        };
        // Keep taking new alerts while waiting, so the channel never fills.
        let sleep = tokio::time::sleep(wait);
        tokio::pin!(sleep);
        loop {
            tokio::select! {
                _ = &mut sleep => break,
                msg = rx.recv(), if !closed => match msg {
                    Some(e) => push_capped(&mut backlog, e, &policy),
                    None => closed = true,
                },
            }
        }
    }
}

async fn try_send(client: &reqwest::Client, url: &str, body: &Value) -> Outcome {
    match client.post(url).json(body).send().await {
        Ok(resp) if resp.status().is_success() => Outcome::Sent,
        Ok(resp) if resp.status().as_u16() == 429 => {
            let retry_after = resp
                .json::<Value>()
                .await
                .ok()
                .and_then(|v| v["retry_after"].as_f64())
                .filter(|s| s.is_finite() && *s >= 0.0)
                .map(|s| Duration::try_from_secs_f64(s).unwrap_or(MAX_RETRY_AFTER).min(MAX_RETRY_AFTER));
            tracing::warn!("discord webhook rate limited");
            Outcome::Retry(retry_after)
        }
        Ok(resp) if resp.status().is_client_error() => {
            tracing::error!(status = %resp.status(), "discord webhook rejected the notification; not retrying");
            Outcome::Rejected
        }
        Ok(resp) => {
            tracing::warn!(status = %resp.status(), "discord webhook failed");
            Outcome::Retry(None)
        }
        Err(err) => {
            // Strip the URL: it contains the webhook secret.
            tracing::warn!(error = %err.without_url(), "discord webhook request error");
            Outcome::Retry(None)
        }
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
            (EventKind::MeterLow, 0xF39C12),
            (EventKind::MeterReminder, 0xF39C12),
            (EventKind::MeterBelowFloor, 0xE74C3C),
            (EventKind::MeterOk, 0x2ECC71),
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

    fn fast(max_age_ms: u64) -> RetryPolicy {
        RetryPolicy {
            initial: Duration::from_millis(5),
            cap: Duration::from_millis(20),
            slow_after: Duration::from_secs(600),
            slow_interval: Duration::from_millis(20),
            max_age: Duration::from_millis(max_age_ms),
            max_backlog: 200,
            late_after: Duration::from_secs(600),
        }
    }

    fn titles(reqs: &[wiremock::Request]) -> Vec<String> {
        reqs.iter()
            .map(|r| {
                let v: Value = serde_json::from_slice(&r.body).unwrap();
                v["embeds"][0]["title"].as_str().unwrap().to_string()
            })
            .collect()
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
    async fn gives_up_when_too_old() {
        let server = MockServer::start().await;
        Mock::given(method("POST")).respond_with(ResponseTemplate::new(503)).mount(&server).await;
        let h = DiscordNotifier::spawn_with_policy(Some(server.uri()), fast(100));
        h.notify(ev(EventKind::GridLost, "x"));
        tokio::time::sleep(Duration::from_millis(600)).await;
        let n = server.received_requests().await.unwrap().len();
        assert!((2..=25).contains(&n), "requests: {n}");
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert_eq!(server.received_requests().await.unwrap().len(), n, "kept retrying past max_age");
    }

    #[tokio::test]
    async fn backlog_holds_alerts_through_outage_and_sends_in_order() {
        let server = MockServer::start().await;
        Mock::given(method("POST")).respond_with(ResponseTemplate::new(503)).up_to_n_times(6).mount(&server).await;
        Mock::given(method("POST")).respond_with(ResponseTemplate::new(204)).mount(&server).await;
        let mut p = fast(60_000);
        p.late_after = Duration::from_millis(30);
        let h = DiscordNotifier::spawn_with_policy(Some(server.uri()), p);
        h.notify(ev(EventKind::BackupShort, "a"));
        h.notify(ev(EventKind::DailySummary, "b"));
        h.notify(ev(EventKind::GridLost, "c"));
        wait_for_requests(&server, 9).await;
        let reqs = server.received_requests().await.unwrap();
        let all = titles(&reqs);
        // 6 failed tries are all for the oldest alert, then the three go out in order.
        assert_eq!(all.len(), 9, "{all:?}");
        assert!(all[..7].iter().all(|t| t == "a"), "{all:?}");
        assert_eq!(&all[7..], ["b", "c"]);
        let late: Value = serde_json::from_slice(&reqs[6].body).unwrap();
        assert!(late["embeds"][0]["footer"]["text"].as_str().unwrap().contains("late"));
    }

    #[tokio::test]
    async fn alerts_sent_on_time_have_no_footer() {
        let server = MockServer::start().await;
        Mock::given(method("POST")).respond_with(ResponseTemplate::new(204)).mount(&server).await;
        let h = DiscordNotifier::spawn_with_policy(Some(server.uri()), fast(5000));
        h.notify(ev(EventKind::GridLost, "x"));
        wait_for_requests(&server, 1).await;
        let reqs = server.received_requests().await.unwrap();
        let v: Value = serde_json::from_slice(&reqs[0].body).unwrap();
        assert!(v["embeds"][0].get("footer").is_none());
    }

    #[tokio::test]
    async fn rejected_alert_does_not_block_the_next() {
        let server = MockServer::start().await;
        Mock::given(method("POST")).respond_with(ResponseTemplate::new(400)).up_to_n_times(1).mount(&server).await;
        Mock::given(method("POST")).respond_with(ResponseTemplate::new(204)).mount(&server).await;
        let h = DiscordNotifier::spawn_with_policy(Some(server.uri()), fast(5000));
        h.notify(ev(EventKind::GridLost, "bad"));
        h.notify(ev(EventKind::GridRestored, "good"));
        wait_for_requests(&server, 2).await;
        assert_eq!(titles(&server.received_requests().await.unwrap()), ["bad", "good"]);
    }

    #[tokio::test]
    async fn full_backlog_drops_oldest() {
        let server = MockServer::start().await;
        Mock::given(method("POST")).respond_with(ResponseTemplate::new(503)).up_to_n_times(1).mount(&server).await;
        Mock::given(method("POST")).respond_with(ResponseTemplate::new(204)).mount(&server).await;
        let mut p = fast(60_000);
        p.max_backlog = 2;
        p.initial = Duration::from_millis(200);
        p.cap = Duration::from_millis(200);
        let h = DiscordNotifier::spawn_with_policy(Some(server.uri()), p);
        h.notify(ev(EventKind::GridLost, "1"));
        wait_for_requests(&server, 1).await; // "1" failed; worker is waiting
        h.notify(ev(EventKind::GridLost, "2"));
        h.notify(ev(EventKind::GridLost, "3"));
        h.notify(ev(EventKind::GridLost, "4"));
        wait_for_requests(&server, 3).await;
        // Backlog of 2: "1" and then "2" were pushed out by newer alerts.
        assert_eq!(titles(&server.received_requests().await.unwrap()), ["1", "3", "4"]);
    }

    #[test]
    fn slows_down_after_a_long_streak() {
        let p = RetryPolicy::PRODUCTION;
        assert_eq!(p.wait_after(1, Duration::ZERO), Duration::from_secs(2));
        assert_eq!(p.wait_after(3, Duration::from_secs(10)), Duration::from_secs(8));
        assert_eq!(p.wait_after(12, Duration::from_secs(599)), Duration::from_secs(60));
        assert_eq!(p.wait_after(13, Duration::from_secs(600)), Duration::from_secs(300));
        assert_eq!(p.max_age, Duration::from_secs(12 * 3600));
    }

    #[tokio::test]
    async fn close_returns_within_timeout_mid_retry() {
        let server = MockServer::start().await;
        Mock::given(method("POST")).respond_with(ResponseTemplate::new(500)).mount(&server).await;
        let policy = RetryPolicy {
            initial: Duration::from_secs(30),
            ..RetryPolicy::PRODUCTION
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

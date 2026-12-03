//! HTTP client for the ESP32 device. Every request after the nonce fetch is
//! authenticated, and every reply is checked before anything in it is believed.
//!
//! Trust rules, in the order they are applied to a reply:
//! - 401 is never signed. One 401 is retried once with a fresh nonce and cnonce;
//!   a second is [`DeviceError::Unauthorized`].
//! - A signature covers the request it answers, which holds this client's own
//!   random cnonce. So a reply recorded earlier, or given to another request, is
//!   not a valid one, even from a responder that also chose the nonce.
//! - A 2xx must carry a valid `X-SW-Auth`, else [`DeviceError::NotGenuine`].
//! - A non-2xx with a valid MAC is the device's own refusal:
//!   [`DeviceError::Device`] with its error code (length- and charset-limited).
//! - A non-2xx with a wrong MAC is [`DeviceError::NotGenuine`].
//! - A non-2xx with no MAC (the device sends these for malformed headers, an
//!   internal fault, or ESP-IDF's plain 408; or something else answered) is
//!   untrusted: it is [`DeviceError::BadResponse`] and its body is never read
//!   for meaning.

use std::net::Ipv6Addr;
use std::time::Duration;

use reqwest::Method;
use serde::Deserialize;

use super::proto::{DeviceStatus, Token, is_hex64, new_cnonce, request_mac, sha256_hex, verify_response};

/// The most of any reply that is read: 64 KiB.
const MAX_BODY: usize = 64 * 1024;

/// The time limits. `PRODUCTION` is what `DeviceClient::new` uses; tests inject
/// short ones.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Timeouts {
    /// Each request that is not an upload (nonce and status).
    request: Duration,
    /// An upload or dry-run request.
    upload: Duration,
    /// The whole of `status()`: nonce fetch, 401 retry and all.
    status_total: Duration,
}

impl Timeouts {
    const PRODUCTION: Timeouts = Timeouts {
        request: Duration::from_secs(5),
        upload: Duration::from_secs(130),
        status_total: Duration::from_secs(5),
    };
}
/// The firmware slot size; a dry run sends exactly this many bytes.
const SLOT_SIZE: usize = 0x18_0000;
const STATUS_PATH: &str = "/api/v1/status";
const NONCE_PATH: &str = "/api/v1/nonce";
const FIRMWARE_PATH: &str = "/api/v1/firmware";
const DRY_RUN_PATH: &str = "/api/v1/firmware?dry_run=1";

/// Why a call failed.
///
/// For [`DeviceClient::upload`], only [`Unauthorized`](Self::Unauthorized) and
/// [`Device`](Self::Device) mean the device definitely refused the image (see
/// [`is_definite_refusal`](Self::is_definite_refusal)). Everything else
/// (`Unreachable`, `BadResponse`, `NotGenuine`) means the outcome is unknown:
/// the device may be restarting into the new image.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum DeviceError {
    /// The address isn't `host` or `host:port`.
    #[error("not a valid device address")]
    Address,
    /// No connection, a timeout, or the connection broke while reading.
    #[error("the device could not be reached")]
    Unreachable,
    /// The device refused the token (two 401s in a row).
    #[error("the device did not accept the token")]
    Unauthorized,
    /// A reply that should have been signed wasn't, or was signed with another key.
    #[error("the reply was not signed by the device")]
    NotGenuine,
    /// A signed refusal from the device, with its error code (such as
    /// `on_trial`), or `unknown` if the code wasn't a short `[a-z0-9_]` word.
    /// Only a signed reply produces this.
    #[error("the device refused: {0}")]
    Device(String),
    /// An unsigned non-2xx other than 401, a redirect, an oversized or
    /// unparseable reply. Nothing in it is trusted.
    #[error("the device sent an unusable reply")]
    BadResponse,
    /// Not sent: the device manager is sending this device something else. The
    /// client itself never returns it.
    #[error("the device is busy with an update")]
    Busy,
}

impl DeviceError {
    /// True for a signed refusal, or a 401 (which the device sends before
    /// looking at any body). A 401 is unsigned, so it could be forged: this
    /// only picks the message to show. The outcome of an upload is always
    /// settled by a later `status()`, never by this.
    pub fn is_definite_refusal(&self) -> bool {
        matches!(self, DeviceError::Unauthorized | DeviceError::Device(_))
    }
}

/// `host` or `host:port` only: an IPv4 address, a hostname, or a bracketed
/// IPv6 address. No scheme, userinfo, path, query or fragment. Returns the
/// address as given.
pub fn parse_address(s: &str) -> Option<String> {
    let port = if let Some(rest) = s.strip_prefix('[') {
        let (inner, after) = rest.split_once(']')?;
        inner.parse::<Ipv6Addr>().ok()?;
        if after.is_empty() { None } else { Some(after.strip_prefix(':')?) }
    } else {
        let (host, port) = match s.split_once(':') {
            Some((h, p)) => (h, Some(p)),
            None => (s, None),
        };
        if !hostname_ok(host) {
            return None;
        }
        port
    };
    if let Some(p) = port {
        let digits = !p.is_empty() && p.len() <= 5 && p.bytes().all(|c| c.is_ascii_digit());
        if !digits || p.parse::<u16>().ok()? == 0 {
            return None;
        }
    }
    Some(s.to_string())
}

fn hostname_ok(h: &str) -> bool {
    !h.is_empty()
        && h.len() <= 253
        && h.split('.').all(|l| {
            !l.is_empty()
                && l.len() <= 63
                && !l.starts_with('-')
                && !l.ends_with('-')
                && l.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-')
        })
}

pub struct DeviceClient {
    base: String,
    http: reqwest::Client,
    token: Token,
    timeouts: Timeouts,
}

// The token is deliberately not shown.
impl std::fmt::Debug for DeviceClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DeviceClient").field("base", &self.base).finish_non_exhaustive()
    }
}

#[derive(Deserialize)]
struct NonceReply {
    nonce: String,
}

#[derive(Deserialize)]
struct ErrorReply {
    error: String,
}

#[derive(Deserialize)]
struct UploadReply {
    build_id: String,
}

#[derive(Deserialize)]
struct DryRunReply {
    dry_run: bool,
}

/// The device's error code, if it is a short `[a-z0-9_]` word.
fn error_code(body: &[u8]) -> String {
    match serde_json::from_slice::<ErrorReply>(body) {
        Ok(e) if (1..=32).contains(&e.error.len()) && e.error.bytes().all(|c| matches!(c, b'a'..=b'z' | b'0'..=b'9' | b'_')) => e.error,
        _ => "unknown".to_string(),
    }
}

/// Reads at most [`MAX_BODY`] bytes, in chunks.
async fn read_capped(mut resp: reqwest::Response) -> Result<Vec<u8>, DeviceError> {
    if resp.content_length().is_some_and(|n| n > MAX_BODY as u64) {
        return Err(DeviceError::BadResponse);
    }
    let mut out = Vec::new();
    while let Some(chunk) = resp.chunk().await.map_err(|_| DeviceError::Unreachable)? {
        if out.len() + chunk.len() > MAX_BODY {
            return Err(DeviceError::BadResponse);
        }
        out.extend_from_slice(&chunk);
    }
    Ok(out)
}

impl DeviceClient {
    pub fn new(address: &str, token: Token) -> Result<Self, DeviceError> {
        let address = parse_address(address).ok_or(DeviceError::Address)?;
        let http = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .no_proxy()
            // The device closes after each request, so a pooled connection would be dead.
            .pool_max_idle_per_host(0)
            .build()
            .map_err(|_| DeviceError::Address)?;
        Ok(DeviceClient { base: format!("http://{address}"), http, token, timeouts: Timeouts::PRODUCTION })
    }

    pub async fn status(&self) -> Result<DeviceStatus, DeviceError> {
        // One 5 s limit on the whole call, so a 401 retry can't stretch it.
        let body = tokio::time::timeout(self.timeouts.status_total, self.signed(Method::GET, STATUS_PATH, &[], self.timeouts.request))
            .await
            .map_err(|_| DeviceError::Unreachable)??;
        serde_json::from_slice(&body).map_err(|_| DeviceError::BadResponse)
    }

    /// Sends the image and returns the new build id. See [`DeviceError`] for
    /// which failures leave the outcome unknown.
    pub async fn upload(&self, image: Vec<u8>) -> Result<String, DeviceError> {
        let body = self.signed(Method::POST, FIRMWARE_PATH, &image, self.timeouts.upload).await?;
        let r: UploadReply = serde_json::from_slice(&body).map_err(|_| DeviceError::BadResponse)?;
        if !is_hex64(&r.build_id) {
            return Err(DeviceError::BadResponse);
        }
        Ok(r.build_id)
    }

    /// Sends a slot-sized zero image for the device to hash and discard.
    pub async fn dry_run(&self) -> Result<(), DeviceError> {
        let body = self.signed(Method::POST, DRY_RUN_PATH, &vec![0u8; SLOT_SIZE], self.timeouts.upload).await?;
        match serde_json::from_slice::<DryRunReply>(&body) {
            Ok(DryRunReply { dry_run: true }) => Ok(()),
            _ => Err(DeviceError::BadResponse),
        }
    }

    /// As given to `new`, which takes no more than a host and port.
    fn address(&self) -> &str {
        self.base.trim_start_matches("http://")
    }

    async fn nonce(&self) -> Result<String, DeviceError> {
        let resp = self
            .http
            .get(format!("{}{NONCE_PATH}", self.base))
            .timeout(self.timeouts.request)
            .send()
            .await
            .map_err(|_| DeviceError::Unreachable)?;
        if resp.status().as_u16() != 200 {
            return Err(DeviceError::BadResponse);
        }
        let body = read_capped(resp).await?;
        let n: NonceReply = serde_json::from_slice(&body).map_err(|_| DeviceError::BadResponse)?;
        if !is_hex64(&n.nonce) {
            return Err(DeviceError::BadResponse);
        }
        Ok(n.nonce)
    }

    /// An authenticated request; returns the body of a verified 2xx. The body
    /// is hashed first and the nonce fetched right before sending, because the
    /// device serves one request at a time and a nonce lasts 60 s.
    async fn signed(&self, method: Method, path: &str, body: &[u8], timeout: Duration) -> Result<Vec<u8>, DeviceError> {
        let body_sha = sha256_hex(body);
        for attempt in 0..2 {
            let nonce = self.nonce().await?;
            let cnonce = new_cnonce();
            let mac = request_mac(&self.token, method.as_str(), path, &nonce, &cnonce, body.len(), &body_sha);
            let mut req = self
                .http
                .request(method.clone(), format!("{}{path}", self.base))
                .timeout(timeout)
                .header("X-SW-Nonce", &nonce)
                .header("X-SW-CNonce", &cnonce)
                .header("X-SW-Body-SHA256", &body_sha)
                .header("X-SW-Auth", &mac);
            if method == Method::POST {
                req = req.header("Content-Type", "application/octet-stream").body(body.to_vec());
            }
            let resp = req.send().await.map_err(|_| DeviceError::Unreachable)?;
            let status = resp.status().as_u16();
            if status == 401 {
                if attempt == 0 {
                    tracing::warn!(address = self.address(), path, "the device answered 401; trying once more with a fresh nonce");
                    continue;
                }
                return Err(DeviceError::Unauthorized);
            }
            let given = resp
                .headers()
                .get("x-sw-auth")
                .map(|v| v.to_str().unwrap_or("").to_string());
            let reply = read_capped(resp).await?;
            let success = (200..300).contains(&status);
            return match given {
                Some(m) if verify_response(&self.token, &nonce, &mac, status, &reply, &m) => {
                    if success { Ok(reply) } else { Err(DeviceError::Device(error_code(&reply))) }
                }
                Some(_) => Err(DeviceError::NotGenuine),
                None if success => Err(DeviceError::NotGenuine),
                None => Err(DeviceError::BadResponse),
            };
        }
        Err(DeviceError::Unauthorized) // not reached: the second 401 returns above
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::device::proto::{request_mac, response_mac, sha256_hex};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, Request, Respond, ResponseTemplate};

    const TOKEN: &str = "sw1_030a11181f262d343b424950575e656c737a81888f969da4abb2b9c0c7ced5dc";
    const OTHER: &str = "sw1_fffefdfcfbfaf9f8f7f6f5f4f3f2f1f0efeeedecebeae9e8e7e6e5e4e3e2e1e0";
    const NONCE: &str = "0000000000001f40a1b2c3d4e5f6071800112233445566778899aabbccddeeff";
    const STATUS: &str = r#"{"device_id":"02005e10a1c4","version":"0.1.0","build_id":"aa","git":"abc1234","slot":"ota_0","state":"confirmed","trial_remaining_s":0,"dry_run_ok":true,"update":{"build_id":"","result":"none"},"uptime_s":1,"reset_reason":"poweron","rssi":-61,"heap_free":100000}"#;

    #[derive(Clone, Copy, PartialEq)]
    enum Sign {
        Good,
        Missing,
        WrongToken,
    }

    /// A device: checks the request MAC (401 if wrong), then answers.
    struct Dev {
        status: u16,
        body: String,
        sign: Sign,
        authed: Arc<AtomicUsize>,
    }

    fn dev(status: u16, body: &str, sign: Sign) -> Dev {
        Dev { status, body: body.to_string(), sign, authed: Arc::new(AtomicUsize::new(0)) }
    }

    impl Respond for Dev {
        fn respond(&self, req: &Request) -> ResponseTemplate {
            let h = |n: &str| req.headers.get(n).map(|v| v.to_str().unwrap().to_string()).unwrap_or_default();
            let t = Token::parse(TOKEN).unwrap();
            let p = match req.url.query() {
                Some(q) => format!("{}?{q}", req.url.path()),
                None => req.url.path().to_string(),
            };
            let (nonce, cnonce, auth) = (h("x-sw-nonce"), h("x-sw-cnonce"), h("x-sw-auth"));
            let sha = sha256_hex(&req.body);
            assert_eq!(h("x-sw-body-sha256"), sha);
            if cnonce.len() != 32 || !cnonce.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
                return ResponseTemplate::new(400).set_body_string(r#"{"error":"bad_request"}"#);
            }
            if request_mac(&t, req.method.as_str(), &p, &nonce, &cnonce, req.body.len(), &sha) != auth {
                return ResponseTemplate::new(401).set_body_string(r#"{"error":"unauthorized"}"#);
            }
            self.authed.fetch_add(1, Ordering::SeqCst);
            let mut r = ResponseTemplate::new(self.status).set_body_string(self.body.clone());
            let key = if self.sign == Sign::WrongToken { OTHER } else { TOKEN };
            if self.sign != Sign::Missing {
                let mac = response_mac(&Token::parse(key).unwrap(), &nonce, &auth, self.status, self.body.as_bytes());
                r = r.insert_header("X-SW-Auth", mac.as_str());
            }
            r
        }
    }

    async fn nonce_mock(s: &MockServer) {
        Mock::given(method("GET"))
            .and(path("/api/v1/nonce"))
            .respond_with(ResponseTemplate::new(200).set_body_string(format!(r#"{{"nonce":"{NONCE}"}}"#)))
            .mount(s)
            .await;
    }

    fn client(s: &MockServer) -> DeviceClient {
        DeviceClient::new(&s.address().to_string(), Token::parse(TOKEN).unwrap()).unwrap()
    }

    async fn serve(m: &str, p: &str, d: Dev) -> MockServer {
        let s = MockServer::start().await;
        nonce_mock(&s).await;
        Mock::given(method(m)).and(path(p)).respond_with(d).mount(&s).await;
        s
    }

    async fn count(s: &MockServer, p: &str) -> usize {
        s.received_requests().await.unwrap().iter().filter(|r| r.url.path() == p).count()
    }

    #[test]
    fn address_accepts_host_ip_ipv6_and_port() {
        for ok in ["192.168.1.7", "192.168.1.7:80", "shed.local", "shed-1.local:8080", "[::1]", "[fe80::1]:8080", "a"] {
            assert_eq!(parse_address(ok).as_deref(), Some(ok), "{ok}");
        }
    }

    #[test]
    fn address_rejects_scheme_path_userinfo_and_query() {
        for bad in [
            "", "http://1.2.3.4", "1.2.3.4/", "1.2.3.4/x", "u@1.2.3.4", "u:p@1.2.3.4", "1.2.3.4?x=1", "1.2.3.4#f",
            "1.2.3.4:", "1.2.3.4:0", "1.2.3.4:65536", "1.2.3.4:80:80", "::1", "[::1", "[::1]x", "[::1]:", "[1.2.3.4]",
            " 1.2.3.4", "1.2.3.4 ", "a b", "-a.com", "a..com", ".a", "a.", "sh_ed", "sh\u{e9}d", "1.2.3.4\\x",
            &"a".repeat(254),
        ] {
            assert_eq!(parse_address(bad), None, "{bad:?}");
        }
        assert!(DeviceClient::new("http://x", Token::parse(TOKEN).unwrap()).is_err());
    }

    #[tokio::test]
    async fn status_ok() {
        let s = serve("GET", "/api/v1/status", dev(200, STATUS, Sign::Good)).await;
        let st = client(&s).status().await.unwrap();
        assert_eq!(st.device_id, "02005e10a1c4");
        assert!(st.dry_run_ok);
    }

    #[tokio::test]
    async fn forged_response_is_not_genuine() {
        let s = serve("GET", "/api/v1/status", dev(200, STATUS, Sign::WrongToken)).await;
        assert!(matches!(client(&s).status().await, Err(DeviceError::NotGenuine)));
    }

    #[tokio::test]
    async fn missing_mac_is_not_genuine() {
        let s = serve("GET", "/api/v1/status", dev(200, STATUS, Sign::Missing)).await;
        assert!(matches!(client(&s).status().await, Err(DeviceError::NotGenuine)));
    }

    #[tokio::test]
    async fn redirect_not_followed() {
        let s = MockServer::start().await;
        nonce_mock(&s).await;
        Mock::given(path("/api/v1/status"))
            .respond_with(ResponseTemplate::new(302).insert_header("Location", "/elsewhere"))
            .mount(&s)
            .await;
        Mock::given(path("/elsewhere")).respond_with(ResponseTemplate::new(200).set_body_string(STATUS)).mount(&s).await;
        assert!(matches!(client(&s).status().await, Err(DeviceError::BadResponse)));
        assert_eq!(count(&s, "/elsewhere").await, 0);
    }

    /// A valid status whose JSON is exactly `n` bytes.
    fn status_of_len(n: usize) -> String {
        let body = STATUS.replacen(r#""git":"abc1234""#, &format!(r#""git":"{}""#, "x".repeat(n - STATUS.len() + 7)), 1);
        assert_eq!(body.len(), n);
        body
    }

    #[tokio::test]
    async fn body_cap_is_exactly_64k() {
        let s = serve("GET", "/api/v1/status", dev(200, &status_of_len(65_536), Sign::Good)).await;
        client(&s).status().await.unwrap();
        for n in [65_537, 70_000] {
            // Valid and correctly signed, so only the cap can reject it.
            let s = serve("GET", "/api/v1/status", dev(200, &status_of_len(n), Sign::Good)).await;
            assert!(matches!(client(&s).status().await, Err(DeviceError::BadResponse)), "{n}");
        }
    }

    /// A one-shot-per-connection server that sends no Content-Length, so the
    /// reply ends when the connection closes and only the chunk loop can cap it.
    fn raw_device(status_body: String) -> String {
        use std::io::{Read, Write};
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap().to_string();
        std::thread::spawn(move || {
            for conn in l.incoming() {
                let Ok(mut c) = conn else { return };
                let mut req = Vec::new();
                let mut b = [0u8; 1024];
                while !req.windows(4).any(|w| w == b"\r\n\r\n") {
                    match c.read(&mut b) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => req.extend_from_slice(&b[..n]),
                    }
                }
                let text = String::from_utf8_lossy(&req).to_string();
                let out = if text.starts_with("GET /api/v1/nonce") {
                    let j = format!(r#"{{"nonce":"{NONCE}"}}"#);
                    format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{j}", j.len())
                } else {
                    let auth = text.lines().find_map(|l| l.strip_prefix("x-sw-auth: ")).unwrap_or("");
                    let mac = response_mac(&Token::parse(TOKEN).unwrap(), NONCE, auth, 200, status_body.as_bytes());
                    format!("HTTP/1.1 200 OK\r\nX-SW-Auth: {mac}\r\nConnection: close\r\n\r\n{status_body}")
                };
                let _ = c.write_all(out.as_bytes());
            }
        });
        addr
    }

    #[tokio::test]
    async fn body_cap_applies_without_content_length() {
        let addr = raw_device(status_of_len(65_536));
        let c = DeviceClient::new(&addr, Token::parse(TOKEN).unwrap()).unwrap();
        c.status().await.unwrap();
        let addr = raw_device(status_of_len(65_537));
        let c = DeviceClient::new(&addr, Token::parse(TOKEN).unwrap()).unwrap();
        assert!(matches!(c.status().await, Err(DeviceError::BadResponse)));
    }

    /// Adds a delay to a device's replies.
    struct Delayed(Dev, Duration);

    impl Respond for Delayed {
        fn respond(&self, req: &Request) -> ResponseTemplate {
            self.0.respond(req).set_delay(self.1)
        }
    }

    fn timed(s: &MockServer, request_ms: u64, upload_ms: u64, total_ms: u64) -> DeviceClient {
        let mut c = client(s);
        c.timeouts = Timeouts {
            request: Duration::from_millis(request_ms),
            upload: Duration::from_millis(upload_ms),
            status_total: Duration::from_millis(total_ms),
        };
        c
    }

    #[test]
    fn production_timeouts_are_5s_and_130s() {
        let c = DeviceClient::new("127.0.0.1", Token::parse(TOKEN).unwrap()).unwrap();
        assert_eq!(
            c.timeouts,
            Timeouts {
                request: Duration::from_secs(5),
                upload: Duration::from_secs(130),
                status_total: Duration::from_secs(5)
            }
        );
    }

    #[tokio::test]
    async fn status_uses_the_short_timeout() {
        let s = MockServer::start().await;
        nonce_mock(&s).await;
        Mock::given(path("/api/v1/status")).respond_with(Delayed(dev(200, STATUS, Sign::Good), Duration::from_secs(60))).mount(&s).await;
        // The upload limit and the total are long, so only the request limit can stop it.
        let c = timed(&s, 1_000, 300_000, 300_000);
        let start = std::time::Instant::now();
        assert!(matches!(c.status().await, Err(DeviceError::Unreachable)));
        let took = start.elapsed();
        assert!(took >= Duration::from_millis(900) && took < Duration::from_secs(30), "{took:?}");
        assert_eq!(count(&s, "/api/v1/nonce").await, 1);
        assert_eq!(count(&s, "/api/v1/status").await, 1);
    }

    #[tokio::test]
    async fn upload_and_dry_run_use_the_long_timeout() {
        let id = "ab".repeat(32);
        let s = MockServer::start().await;
        nonce_mock(&s).await;
        let slow = Duration::from_millis(700);
        Mock::given(path("/api/v1/status")).respond_with(Delayed(dev(200, STATUS, Sign::Good), slow)).mount(&s).await;
        Mock::given(method("POST"))
            .and(path("/api/v1/firmware"))
            .respond_with(Delayed(dev(200, &format!(r#"{{"build_id":"{id}"}}"#), Sign::Good), slow))
            .up_to_n_times(1)
            .mount(&s)
            .await;
        Mock::given(method("POST"))
            .and(path("/api/v1/firmware"))
            .respond_with(Delayed(dev(200, r#"{"dry_run":true}"#, Sign::Good), slow))
            .mount(&s)
            .await;
        let c = timed(&s, 300, 5_000, 5_000);
        assert!(matches!(c.status().await, Err(DeviceError::Unreachable)), "the same delay stops status");
        assert_eq!(c.upload(b"x".to_vec()).await.unwrap(), id);
        c.dry_run().await.unwrap();
    }

    #[tokio::test]
    async fn status_is_bounded_as_a_whole_including_a_401_retry() {
        let d = Duration::from_millis(400);
        // Four requests of at least 400 ms each, every one well inside its own 60 s
        // limit: more than the 1.2 s limit, though neither attempt alone is. The
        // last reply of the third case comes so late that the limit must cut it off.
        let late = Duration::from_secs(60);
        for (total_ms, last, ok) in [(300_000, d, true), (1_200, d, false), (1_200, late, false)] {
            let s = MockServer::start().await;
            Mock::given(path("/api/v1/nonce"))
                .respond_with(ResponseTemplate::new(200).set_body_string(format!(r#"{{"nonce":"{NONCE}"}}"#)).set_delay(d))
                .mount(&s)
                .await;
            let unauthorized = ResponseTemplate::new(401).set_body_string(r#"{"error":"unauthorized"}"#).set_delay(d);
            Mock::given(path("/api/v1/status")).respond_with(unauthorized).up_to_n_times(1).mount(&s).await;
            Mock::given(path("/api/v1/status")).respond_with(Delayed(dev(200, STATUS, Sign::Good), last)).mount(&s).await;
            let start = std::time::Instant::now();
            let r = timed(&s, 60_000, 300_000, total_ms).status().await;
            if ok {
                r.unwrap();
            } else {
                assert!(matches!(r, Err(DeviceError::Unreachable)), "{r:?}");
                assert!(start.elapsed() < Duration::from_secs(30), "{:?}", start.elapsed());
            }
        }
    }

    #[tokio::test]
    async fn dry_run_sends_slot_sized_body() {
        let s = serve("POST", "/api/v1/firmware", dev(200, r#"{"dry_run":true}"#, Sign::Good)).await;
        client(&s).dry_run().await.unwrap();
        let reqs = s.received_requests().await.unwrap();
        let r = reqs.iter().find(|r| r.url.path() == "/api/v1/firmware").unwrap();
        assert_eq!(r.url.query(), Some("dry_run=1"));
        assert_eq!(r.body.len(), 1_572_864);
        assert!(r.body.iter().all(|b| *b == 0));
    }

    #[tokio::test]
    async fn dry_run_wrong_reply_body_is_bad_response() {
        let s = serve("POST", "/api/v1/firmware", dev(200, r#"{"dry_run":false}"#, Sign::Good)).await;
        assert!(matches!(client(&s).dry_run().await, Err(DeviceError::BadResponse)));
    }

    #[tokio::test]
    async fn upload_returns_build_id() {
        let id = "ab".repeat(32);
        let s = serve("POST", "/api/v1/firmware", dev(200, &format!(r#"{{"build_id":"{id}"}}"#), Sign::Good)).await;
        assert_eq!(client(&s).upload(b"image".to_vec()).await.unwrap(), id);
        let reqs = s.received_requests().await.unwrap();
        let r = reqs.iter().find(|r| r.url.path() == "/api/v1/firmware").unwrap();
        assert_eq!(r.url.query(), None);
        assert_eq!(r.body, b"image");
    }

    #[tokio::test]
    async fn upload_with_bad_build_id_is_bad_response() {
        let s = serve("POST", "/api/v1/firmware", dev(200, r#"{"build_id":"nope"}"#, Sign::Good)).await;
        assert!(matches!(client(&s).upload(b"image".to_vec()).await, Err(DeviceError::BadResponse)));
    }

    #[tokio::test]
    async fn device_error_code_passed_through() {
        let s = serve("POST", "/api/v1/firmware", dev(409, r#"{"error":"on_trial"}"#, Sign::Good)).await;
        let e = client(&s).upload(b"x".to_vec()).await.unwrap_err();
        assert!(matches!(&e, DeviceError::Device(c) if c == "on_trial"), "{e:?}");
        assert!(e.is_definite_refusal());
    }

    #[tokio::test]
    async fn signed_error_with_odd_body_gets_unknown_code() {
        for body in ["", "not json", r#"{"error":"Has Spaces"}"#, &format!(r#"{{"error":"{}"}}"#, "a".repeat(100))] {
            let s = serve("GET", "/api/v1/status", dev(500, body, Sign::Good)).await;
            let e = client(&s).status().await.unwrap_err();
            assert!(matches!(&e, DeviceError::Device(c) if c == "unknown"), "{body}: {e:?}");
        }
    }

    #[tokio::test]
    async fn error_with_wrong_mac_is_not_genuine() {
        let s = serve("GET", "/api/v1/status", dev(409, r#"{"error":"busy"}"#, Sign::WrongToken)).await;
        assert!(matches!(client(&s).status().await, Err(DeviceError::NotGenuine)));
    }

    #[tokio::test]
    async fn unsigned_error_is_untrusted_bad_response() {
        for code in [500u16, 400, 408, 409] {
            let s = serve("GET", "/api/v1/status", dev(code, r#"{"error":"on_trial"}"#, Sign::Missing)).await;
            let e = client(&s).status().await.unwrap_err();
            assert!(matches!(e, DeviceError::BadResponse), "{code}: {e:?}");
            assert!(!e.is_definite_refusal());
        }
    }

    /// Hands out a different nonce each time.
    struct CountingNonces(AtomicUsize);

    impl Respond for CountingNonces {
        fn respond(&self, _: &Request) -> ResponseTemplate {
            let n = self.0.fetch_add(1, Ordering::SeqCst) + 1;
            ResponseTemplate::new(200).set_body_string(format!(r#"{{"nonce":"{n:064x}"}}"#))
        }
    }

    #[tokio::test]
    async fn one_401_is_retried_with_a_fresh_nonce_and_cnonce() {
        let s = MockServer::start().await;
        Mock::given(path("/api/v1/nonce")).respond_with(CountingNonces(AtomicUsize::new(0))).mount(&s).await;
        Mock::given(path("/api/v1/status"))
            .respond_with(ResponseTemplate::new(401).set_body_string(r#"{"error":"unauthorized"}"#))
            .up_to_n_times(1)
            .mount(&s)
            .await;
        Mock::given(path("/api/v1/status")).respond_with(dev(200, STATUS, Sign::Good)).mount(&s).await;
        client(&s).status().await.unwrap();
        let reqs = s.received_requests().await.unwrap();
        let tries: Vec<_> = reqs.iter().filter(|r| r.url.path() == "/api/v1/status").collect();
        assert_eq!(tries.len(), 2);
        assert_eq!(count(&s, "/api/v1/nonce").await, 2);
        let h = |r: &Request, n: &str| r.headers.get(n).unwrap().to_str().unwrap().to_string();
        assert_ne!(h(tries[0], "x-sw-nonce"), h(tries[1], "x-sw-nonce"));
        assert_ne!(h(tries[0], "x-sw-cnonce"), h(tries[1], "x-sw-cnonce"));
        let t = Token::parse(TOKEN).unwrap();
        for r in tries {
            let sha = sha256_hex(&r.body);
            let mac = request_mac(&t, "GET", "/api/v1/status", &h(r, "x-sw-nonce"), &h(r, "x-sw-cnonce"), 0, &sha);
            assert_eq!(h(r, "x-sw-auth"), mac, "each MAC covers its own nonce and cnonce");
        }
    }

    /// Keeps the replies it passes on.
    struct Recorder(Dev, Arc<std::sync::Mutex<Vec<ResponseTemplate>>>);

    impl Respond for Recorder {
        fn respond(&self, req: &Request) -> ResponseTemplate {
            let r = self.0.respond(req);
            self.1.lock().unwrap().push(r.clone());
            r
        }
    }

    const STATUS_AND_BUILD: &str = r#"{"device_id":"02005e10a1c4","version":"0.1.0","build_id":"0101010101010101010101010101010101010101010101010101010101010101","git":"abc1234","slot":"ota_0","state":"confirmed","trial_remaining_s":0,"dry_run_ok":true,"dry_run":true,"update":{"build_id":"","result":"none"},"uptime_s":1,"reset_reason":"poweron","rssi":-61,"heap_free":100000}"#;

    /// A genuine reply of the device to a status request, and one to an upload.
    /// Both bodies would do for either (and for a dry run).
    async fn recorded() -> [ResponseTemplate; 2] {
        let seen: Arc<std::sync::Mutex<Vec<ResponseTemplate>>> = Default::default();
        let s = MockServer::start().await;
        nonce_mock(&s).await;
        for p in ["/api/v1/status", "/api/v1/firmware"] {
            let r = Recorder(dev(200, STATUS_AND_BUILD, Sign::Good), seen.clone());
            Mock::given(path(p)).respond_with(r).mount(&s).await;
        }
        client(&s).status().await.unwrap();
        client(&s).upload(b"image".to_vec()).await.unwrap();
        let got = seen.lock().unwrap().clone();
        got.try_into().expect("two replies")
    }

    /// Knows no token; repeats the recorded nonce, and one reply to everything.
    async fn replayer(reply: ResponseTemplate) -> MockServer {
        let s = MockServer::start().await;
        nonce_mock(&s).await;
        for p in ["/api/v1/status", "/api/v1/firmware"] {
            Mock::given(path(p)).respond_with(reply.clone()).mount(&s).await;
        }
        s
    }

    #[tokio::test]
    async fn a_recorded_reply_is_not_accepted_for_the_same_request_again() {
        let [status, upload] = recorded().await;
        let e = client(&replayer(status).await).status().await.unwrap_err();
        assert_eq!(e, DeviceError::NotGenuine);
        let e = client(&replayer(upload).await).upload(b"image".to_vec()).await.unwrap_err();
        assert_eq!(e, DeviceError::NotGenuine);
        assert!(!e.is_definite_refusal());
    }

    #[tokio::test]
    async fn a_reply_to_one_request_is_not_accepted_for_another() {
        let [status, upload] = recorded().await;
        let s = replayer(status).await;
        assert_eq!(client(&s).upload(b"image".to_vec()).await, Err(DeviceError::NotGenuine));
        assert_eq!(client(&s).dry_run().await, Err(DeviceError::NotGenuine));
        let s = replayer(upload).await;
        assert_eq!(client(&s).status().await, Err(DeviceError::NotGenuine));
        assert_eq!(client(&s).dry_run().await, Err(DeviceError::NotGenuine));
    }

    #[tokio::test]
    async fn a_recorded_refusal_is_not_accepted_either() {
        let seen: Arc<std::sync::Mutex<Vec<ResponseTemplate>>> = Default::default();
        let s = MockServer::start().await;
        nonce_mock(&s).await;
        let r = Recorder(dev(409, r#"{"error":"on_trial"}"#, Sign::Good), seen.clone());
        Mock::given(path("/api/v1/firmware")).respond_with(r).mount(&s).await;
        let e = client(&s).upload(b"image".to_vec()).await.unwrap_err();
        assert_eq!(e, DeviceError::Device("on_trial".into()));
        let reply = seen.lock().unwrap().remove(0);
        let e = client(&replayer(reply).await).upload(b"image".to_vec()).await.unwrap_err();
        assert_eq!(e, DeviceError::NotGenuine);
        assert!(!e.is_definite_refusal());
    }

    #[tokio::test]
    async fn no_two_requests_have_the_same_cnonce() {
        let s = MockServer::start().await;
        nonce_mock(&s).await;
        let refused = ResponseTemplate::new(401);
        for p in ["/api/v1/status", "/api/v1/firmware"] {
            // The first of each is refused, so it is tried again.
            Mock::given(path(p)).respond_with(refused.clone()).up_to_n_times(1).mount(&s).await;
            Mock::given(path(p)).respond_with(dev(200, STATUS_AND_BUILD, Sign::Good)).mount(&s).await;
        }
        let c = client(&s);
        for _ in 0..5 {
            c.status().await.unwrap();
            c.upload(b"image".to_vec()).await.unwrap();
            c.dry_run().await.unwrap();
            client(&s).status().await.unwrap();
        }
        let reqs = s.received_requests().await.unwrap();
        let mut seen = std::collections::HashSet::new();
        let mut signed = 0;
        for r in &reqs {
            let Some(v) = r.headers.get("x-sw-cnonce") else {
                assert_eq!(r.url.path(), "/api/v1/nonce");
                continue;
            };
            signed += 1;
            assert_eq!(r.headers.get_all("x-sw-cnonce").iter().count(), 1);
            let v = v.to_str().unwrap();
            assert!(v.len() == 32 && v.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')), "{v}");
            assert!(seen.insert(v.to_string()), "{v} was used twice");
        }
        assert_eq!(signed, 22, "20 calls and 2 retries");
    }

    #[derive(Clone, Default)]
    struct LogBuf(Arc<std::sync::Mutex<Vec<u8>>>);

    impl std::io::Write for LogBuf {
        fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(b);
            Ok(b.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[tokio::test]
    async fn the_first_401_is_logged_with_the_path_and_no_secrets() {
        let log = LogBuf::default();
        let writer = log.clone();
        let sub = tracing_subscriber::fmt().with_ansi(false).with_writer(move || writer.clone()).finish();
        // A second one, so that another test's thread can't switch the event off.
        let _second = tracing::Dispatch::new(tracing_subscriber::fmt().with_writer(std::io::sink).finish());
        let _g = tracing::subscriber::set_default(sub);
        let s = MockServer::start().await;
        nonce_mock(&s).await;
        Mock::given(path("/api/v1/firmware")).respond_with(ResponseTemplate::new(401)).mount(&s).await;
        assert_eq!(client(&s).dry_run().await, Err(DeviceError::Unauthorized));
        let text = String::from_utf8_lossy(&log.0.lock().unwrap()).into_owned();
        let lines: Vec<&str> = text.lines().filter(|l| l.contains("401")).collect();
        assert_eq!(lines.len(), 1, "only the one that is tried again: {text}");
        assert!(lines[0].contains("WARN") && lines[0].contains("/api/v1/firmware?dry_run=1"), "{text}");
        assert!(!text.contains(&TOKEN[4..]) && !text.contains(NONCE), "{text}");
        for r in s.received_requests().await.unwrap() {
            for name in ["x-sw-auth", "x-sw-cnonce"] {
                if let Some(v) = r.headers.get(name) {
                    assert!(!text.contains(v.to_str().unwrap()), "{name}: {text}");
                }
            }
        }
    }

    #[tokio::test]
    async fn two_401s_are_unauthorized_after_exactly_two_attempts() {
        let s = MockServer::start().await;
        nonce_mock(&s).await;
        Mock::given(path("/api/v1/firmware"))
            .respond_with(ResponseTemplate::new(401).set_body_string(r#"{"error":"unauthorized"}"#))
            .mount(&s)
            .await;
        let e = client(&s).upload(b"x".to_vec()).await.unwrap_err();
        assert!(matches!(e, DeviceError::Unauthorized));
        assert!(e.is_definite_refusal());
        assert_eq!(count(&s, "/api/v1/firmware").await, 2);
    }

    #[tokio::test]
    async fn wrong_token_is_unauthorized() {
        let s = serve("GET", "/api/v1/status", dev(200, STATUS, Sign::Good)).await;
        let c = DeviceClient::new(&s.address().to_string(), Token::parse(OTHER).unwrap()).unwrap();
        assert!(matches!(c.status().await, Err(DeviceError::Unauthorized)));
    }

    #[tokio::test]
    async fn bad_nonce_reply_is_bad_response() {
        for (code, body) in [(200u16, r#"{"nonce":"short"}"#), (200, "junk"), (500, r#"{"nonce":"x"}"#)] {
            let s = MockServer::start().await;
            Mock::given(path("/api/v1/nonce")).respond_with(ResponseTemplate::new(code).set_body_string(body)).mount(&s).await;
            assert!(matches!(client(&s).status().await, Err(DeviceError::BadResponse)), "{body}");
        }
    }

    #[tokio::test]
    async fn nothing_listening_is_unreachable() {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap().to_string();
        drop(l);
        let c = DeviceClient::new(&addr, Token::parse(TOKEN).unwrap()).unwrap();
        let e = c.upload(b"x".to_vec()).await.unwrap_err();
        assert!(matches!(e, DeviceError::Unreachable));
        assert!(!e.is_definite_refusal());
    }

    #[test]
    fn errors_never_show_the_token() {
        let t = Token::parse(TOKEN).unwrap();
        let c = DeviceClient::new("127.0.0.1:1", t).unwrap();
        let shown = format!("{c:?}");
        assert!(!shown.contains("030a1118"), "{shown}");
    }
}

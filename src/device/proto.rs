//! The Shedwatch wire protocol: the token, the request and response MACs, and
//! the status the device reports. See `firmware/vectors/hmac.json` for the
//! vectors shared with the firmware.

use argon2::password_hash::rand_core::{OsRng, RngCore};
use hmac::{Hmac, Mac};
use serde::{Deserialize, Deserializer, Serialize};
use sha2::{Digest, Sha256};
use std::fmt::Write;

use super::image::Chip;

/// The device's secret: the 32 bytes behind `sw1_` + 64 lowercase hex.
/// Deliberately not `Clone`, and its `Debug` shows nothing.
pub struct Token([u8; 32]);

impl std::fmt::Debug for Token {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Token(..)")
    }
}

impl Token {
    /// Exactly `sw1_` followed by 64 lowercase hex digits.
    pub fn parse(s: &str) -> Option<Token> {
        let hex = s.strip_prefix("sw1_")?;
        let mut key = [0u8; 32];
        decode_hex_lower(hex, &mut key)?;
        Some(Token(key))
    }

    fn mac(&self) -> Hmac<Sha256> {
        Hmac::<Sha256>::new_from_slice(&self.0).expect("HMAC takes any key length")
    }
}

/// Lowercase hex only, exactly `out.len() * 2` digits.
fn decode_hex_lower(s: &str, out: &mut [u8]) -> Option<()> {
    let b = s.as_bytes();
    if b.len() != out.len() * 2 {
        return None;
    }
    let nib = |c: u8| match c {
        b'0'..=b'9' => Some(c - b'0'),
        b'a'..=b'f' => Some(c - b'a' + 10),
        _ => None,
    };
    for (o, pair) in out.iter_mut().zip(b.chunks_exact(2)) {
        *o = nib(pair[0])? << 4 | nib(pair[1])?;
    }
    Some(())
}

pub(crate) fn hex(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        let _ = write!(s, "{b:02x}");
    }
    s
}

pub fn sha256_hex(body: &[u8]) -> String {
    hex(&Sha256::digest(body))
}

/// 64 lowercase hex digits (a nonce, a SHA-256, a build id).
pub(crate) fn is_hex64(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f'))
}

/// A request's cnonce: 16 fresh bytes from the operating system, as 32 hex
/// digits. It makes each request, and so the reply to it, different from every
/// earlier one, whoever chose the nonce.
pub fn new_cnonce() -> String {
    let mut b = [0u8; 16];
    OsRng.fill_bytes(&mut b);
    hex(&b)
}

/// Lowercase hex HMAC of the lines `SW1`, method, path, nonce, cnonce, length and
/// body hash, joined by newlines.
pub fn request_mac(
    t: &Token,
    method: &str,
    path: &str,
    nonce: &str,
    cnonce: &str,
    len: usize,
    body_sha: &str,
) -> String {
    let mut m = t.mac();
    m.update(format!("SW1
{method}
{path}
{nonce}
{cnonce}
{len}
{body_sha}").as_bytes());
    hex(&m.finalize().into_bytes())
}

pub(crate) fn response_mac_for_hash(t: &Token, nonce: &str, request_auth: &str, status: u16, body_sha: &str) -> String {
    hex(&response_mac_raw(t, nonce, request_auth, status, body_sha).finalize().into_bytes())
}

fn response_mac_raw(t: &Token, nonce: &str, request_auth: &str, status: u16, body_sha: &str) -> Hmac<Sha256> {
    let mut m = t.mac();
    m.update(format!("SW1R
{nonce}
{request_auth}
{status}
{body_sha}").as_bytes());
    m
}

/// What the device sends for a response: HMAC of the lines `SW1R`, the request's
/// nonce and `X-SW-Auth`, the status and the body hash, joined by newlines.
pub fn response_mac(t: &Token, nonce: &str, request_auth: &str, status: u16, body: &[u8]) -> String {
    response_mac_for_hash(t, nonce, request_auth, status, &sha256_hex(body))
}

/// True only for a lowercase 64-digit hex MAC that matches, compared in
/// constant time.
pub fn verify_response(
    t: &Token,
    nonce: &str,
    request_auth: &str,
    status: u16,
    body: &[u8],
    mac_hex: &str,
) -> bool {
    let mut given = [0u8; 32];
    if decode_hex_lower(mac_hex, &mut given).is_none() {
        return false;
    }
    response_mac_raw(t, nonce, request_auth, status, &sha256_hex(body)).verify_slice(&given).is_ok()
}

/// The running image's state. `Unknown` stands for a value this build doesn't
/// know, so that a newer device doesn't make its whole status unreadable.
/// Treat it as neither trial nor confirmed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum FwState {
    Trial,
    Confirmed,
    #[serde(other)]
    Unknown,
}

/// The outcome of the last update. `Unknown` is a value this build doesn't
/// know; treat it as unsettled-and-unconfirmed, never as success.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum UpdateResult {
    None,
    Pending,
    Confirmed,
    RolledBack,
    Failed,
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct UpdateInfo {
    pub build_id: String,
    pub result: UpdateResult,
}

/// `GET /api/v1/status`. Extra fields are ignored; missing ones are
/// an error, except those with a default, which older firmware doesn't send.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct DeviceStatus {
    pub device_id: String,
    pub version: String,
    pub build_id: String,
    pub git: String,
    pub slot: String,
    pub state: FwState,
    pub trial_remaining_s: u32,
    pub dry_run_ok: bool,
    pub update: UpdateInfo,
    pub uptime_s: u64,
    pub reset_reason: String,
    pub rssi: i32,
    pub heap_free: u64,
    /// `None` only if not sent. Empty if sent but not a chip name at all.
    #[serde(default, deserialize_with = "chip_text", skip_serializing_if = "Option::is_none")]
    pub chip: Option<String>,
    /// 0 if the device doesn't know, as with `log_bytes`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub flash_bytes: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub log_bytes: Option<u64>,
}

impl DeviceStatus {
    /// `None` if it isn't a chip this build knows. Firmware that doesn't send it
    /// is only made for the classic ESP32.
    pub fn chip(&self) -> Option<Chip> {
        self.chip.as_deref().map_or(Some(Chip::Esp32), Chip::from_name)
    }
}

/// Up to 16 of `[a-z0-9]`; anything else becomes empty, which is no chip's name
/// and, unlike `None`, doesn't stand for a classic ESP32.
fn chip_text<'de, D: Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
    let ok = |s: &&str| s.len() <= 16 && s.bytes().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit());
    let v = serde_json::Value::deserialize(d)?;
    Ok(Some(v.as_str().filter(ok).unwrap_or_default().to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    fn vectors() -> Vec<Value> {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/firmware/vectors/hmac.json");
        serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
    }

    #[test]
    fn vectors_match() {
        let all = vectors();
        assert!(all.len() >= 9);
        for v in all {
            let s = |k: &str| v[k].as_str().unwrap().to_string();
            let token = Token::parse(&s("token")).expect("vector token");
            let mac = s("mac");
            if v["kind"] == "request" {
                let got = request_mac(
                    &token,
                    &s("method"),
                    &s("path"),
                    &s("nonce"),
                    &s("cnonce"),
                    v["content_length"].as_u64().unwrap() as usize,
                    &s("body_sha256"),
                );
                assert_eq!(got, mac, "{}", s("description"));
            } else {
                // The vectors give the body's hash, not the body, so check the
                // canonical text through the hash-taking helper.
                let status = v["status"].as_u64().unwrap() as u16;
                let got = response_mac_for_hash(&token, &s("nonce"), &s("request_auth"), status, &s("body_sha256"));
                assert_eq!(got, mac, "{}", s("description"));
            }
        }
    }

    #[test]
    fn verify_response_checks_body_status_nonce_request_and_token() {
        let t = Token::parse(&format!("sw1_{}", "ab".repeat(32))).unwrap();
        let other = Token::parse(&format!("sw1_{}", "cd".repeat(32))).unwrap();
        let nonce = "0".repeat(64);
        const AUTH: &str = "d39a6f4ec10dec7ad1fc9084fa8091014920dedfc698bea8ac1f5fb65a3920f1";
        const OTHER: &str = "39a6f4ec10dec7ad1fc9084fa8091014920dedfc698bea8ac1f5fb65a3920f10";
        let mac = response_mac(&t, &nonce, AUTH, 200, b"hello");
        assert!(verify_response(&t, &nonce, AUTH, 200, b"hello", &mac));
        assert!(!verify_response(&t, &nonce, AUTH, 200, b"hellp", &mac));
        assert!(!verify_response(&t, &nonce, AUTH, 201, b"hello", &mac));
        assert!(!verify_response(&t, &"1".repeat(64), AUTH, 200, b"hello", &mac));
        assert!(!verify_response(&t, &nonce, OTHER, 200, b"hello", &mac), "the reply to another request");
        assert!(!verify_response(&other, &nonce, AUTH, 200, b"hello", &mac));
        assert!(!verify_response(&t, &nonce, AUTH, 200, b"hello", ""));
        assert!(!verify_response(&t, &nonce, AUTH, 200, b"hello", &mac[..63]));
        assert!(!verify_response(&t, &nonce, AUTH, 200, b"hello", &mac.to_uppercase()));
    }

    #[test]
    fn every_input_changes_the_request_mac() {
        let t = Token::parse(&format!("sw1_{}", "ab".repeat(32))).unwrap();
        let (n, c, sha) = ("0".repeat(64), "1".repeat(32), "2".repeat(64));
        let macs = [
            request_mac(&t, "GET", "/a", &n, &c, 0, &sha),
            request_mac(&t, "POST", "/a", &n, &c, 0, &sha),
            request_mac(&t, "GET", "/b", &n, &c, 0, &sha),
            request_mac(&t, "GET", "/a", &"3".repeat(64), &c, 0, &sha),
            request_mac(&t, "GET", "/a", &n, &"3".repeat(32), 0, &sha),
            request_mac(&t, "GET", "/a", &n, &c, 1, &sha),
            request_mac(&t, "GET", "/a", &n, &c, 0, &"3".repeat(64)),
        ];
        assert_eq!(macs.iter().collect::<std::collections::HashSet<_>>().len(), macs.len());
    }

    #[test]
    fn cnonces_are_32_lowercase_hex_digits_and_all_different() {
        let made: std::collections::HashSet<String> = (0..1000).map(|_| new_cnonce()).collect();
        assert_eq!(made.len(), 1000);
        let hex = |s: &String| s.len() == 32 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
        assert!(made.iter().all(hex));
    }

    #[test]
    fn token_parse_is_strict() {
        let good = format!("sw1_{}", "0a".repeat(32));
        assert!(Token::parse(&good).is_some());
        assert!(Token::parse(&good.to_uppercase()).is_none());
        assert!(Token::parse(&format!("{good}0")).is_none());
        assert!(Token::parse(&good[..good.len() - 1]).is_none());
        assert!(Token::parse(&format!("sw2_{}", "0a".repeat(32))).is_none());
        assert!(Token::parse(&format!("sw1_{}g", "0a".repeat(31) + "0")).is_none());
        assert!(Token::parse(&format!(" {good}")).is_none());
        assert!(Token::parse("").is_none());
    }

    #[test]
    fn token_debug_hides_secret() {
        let t = Token::parse(&format!("sw1_{}", "5e".repeat(32))).unwrap();
        assert_eq!(format!("{t:?}"), "Token(..)");
        assert_eq!(format!("{t:#?}"), "Token(..)");
    }

    const STATUS: &str = r#"{"device_id":"02005e10a1c4","version":"0.1.0","build_id":"aa","git":"abc1234","slot":"ota_0","state":"trial","trial_remaining_s":0,"dry_run_ok":false,"update":{"build_id":"","result":"none"},"uptime_s":1,"reset_reason":"poweron","rssi":-61,"heap_free":100000}"#;

    #[test]
    fn status_parses_wire_example() {
        let s: DeviceStatus = serde_json::from_str(STATUS).unwrap();
        assert_eq!(s.device_id, "02005e10a1c4");
        assert_eq!(s.state, FwState::Trial);
        assert_eq!(s.update.result, UpdateResult::None);
        assert_eq!(s.rssi, -61);
        assert_eq!(s.heap_free, 100000);
    }

    fn with_chip(chip: Value) -> DeviceStatus {
        let mut v: Value = serde_json::from_str(STATUS).unwrap();
        v["chip"] = chip;
        serde_json::from_value(v).unwrap()
    }

    #[test]
    fn a_status_without_the_chip_is_a_classic_esp32() {
        let s: DeviceStatus = serde_json::from_str(STATUS).unwrap();
        assert_eq!(s.chip(), Some(Chip::Esp32));
        assert_eq!((&s.chip, s.flash_bytes, s.log_bytes), (&None, None, None));
        let v = serde_json::to_value(&s).unwrap();
        assert!(v.get("chip").is_none() && v.get("flash_bytes").is_none() && v.get("log_bytes").is_none());
    }

    #[test]
    fn chip_and_sizes_are_read_and_shown() {
        let mut v: Value = serde_json::from_str(STATUS).unwrap();
        v["chip"] = "esp32s3".into();
        v["flash_bytes"] = 16_777_216u64.into();
        v["log_bytes"] = 0.into();
        let s: DeviceStatus = serde_json::from_value(v.clone()).unwrap();
        assert_eq!(s.chip(), Some(Chip::Esp32S3));
        assert_eq!(serde_json::to_value(&s).unwrap(), v);
        assert_eq!(with_chip("esp32".into()).chip(), Some(Chip::Esp32));
    }

    #[test]
    fn an_unknown_chip_is_shown_but_not_known() {
        for c in ["esp32c3", "a234567890123456"] {
            let s = with_chip(c.into());
            assert_eq!(s.chip(), None);
            assert_eq!(serde_json::to_value(&s).unwrap()["chip"], c);
        }
    }

    #[test]
    fn an_invalid_chip_is_unknown_and_not_echoed() {
        let long = "a".repeat(17);
        for c in [long.as_str(), "", "ESP32", "esp32-s3", "<b>", " esp32", "ésp32", "esp32 "] {
            let s = with_chip(c.into());
            assert_eq!(s.chip(), None, "{c:?}");
            assert_eq!(serde_json::to_value(&s).unwrap()["chip"], "", "{c:?}");
        }
        // Reported, but not as text: not the same as not reported.
        for c in [Value::Null, 9.into(), serde_json::json!({"x": 1})] {
            let s = with_chip(c);
            assert_eq!((s.chip(), s.chip.as_deref()), (None, Some("")));
        }
    }

    #[test]
    fn status_tolerates_extra_fields_and_unknown_enum_values() {
        let v: Value = serde_json::from_str(STATUS).unwrap();
        let mut v = v;
        v["future"] = serde_json::json!({"x": 1});
        v["state"] = "limbo".into();
        v["update"]["result"] = "exploded".into();
        let s: DeviceStatus = serde_json::from_value(v).unwrap();
        assert_eq!(s.state, FwState::Unknown);
        assert_eq!(s.update.result, UpdateResult::Unknown);
    }

    #[test]
    fn status_rejects_missing_fields() {
        let mut v: Value = serde_json::from_str(STATUS).unwrap();
        v.as_object_mut().unwrap().remove("state");
        assert!(serde_json::from_value::<DeviceStatus>(v).is_err());
    }
}

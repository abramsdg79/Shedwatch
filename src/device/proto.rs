//! The Shedwatch wire protocol: the token, the request and response MACs, and
//! the status the device reports. See `firmware/vectors/hmac.json` for the
//! vectors shared with the firmware.

use hmac::{Hmac, Mac};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fmt::Write;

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

/// Lowercase hex HMAC of the lines `SW1`, method, path, nonce, length and body hash, joined by newlines.
pub fn request_mac(t: &Token, method: &str, path: &str, nonce: &str, len: usize, body_sha: &str) -> String {
    let mut m = t.mac();
    m.update(format!("SW1
{method}
{path}
{nonce}
{len}
{body_sha}").as_bytes());
    hex(&m.finalize().into_bytes())
}

pub(crate) fn response_mac_for_hash(t: &Token, nonce: &str, status: u16, body_sha: &str) -> String {
    hex(&response_mac_raw(t, nonce, status, body_sha).finalize().into_bytes())
}

fn response_mac_raw(t: &Token, nonce: &str, status: u16, body_sha: &str) -> Hmac<Sha256> {
    let mut m = t.mac();
    m.update(format!("SW1R
{nonce}
{status}
{body_sha}").as_bytes());
    m
}

/// What the device sends for a response: HMAC of the lines `SW1R`, request nonce, status and body hash, joined by newlines.
pub fn response_mac(t: &Token, nonce: &str, status: u16, body: &[u8]) -> String {
    response_mac_for_hash(t, nonce, status, &sha256_hex(body))
}

/// True only for a lowercase 64-digit hex MAC that matches, compared in
/// constant time.
pub fn verify_response(t: &Token, nonce: &str, status: u16, body: &[u8], mac_hex: &str) -> bool {
    let mut given = [0u8; 32];
    if decode_hex_lower(mac_hex, &mut given).is_none() {
        return false;
    }
    response_mac_raw(t, nonce, status, &sha256_hex(body)).verify_slice(&given).is_ok()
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

/// `GET /api/v1/status`. Extra fields are ignored; missing ones are an error.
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
        assert!(all.len() >= 6);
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
                    v["content_length"].as_u64().unwrap() as usize,
                    &s("body_sha256"),
                );
                assert_eq!(got, mac, "{}", s("description"));
            } else {
                // The vectors give the body's hash, not the body, so check the
                // canonical text through the hash-taking helper.
                let got = response_mac_for_hash(&token, &s("nonce"), v["status"].as_u64().unwrap() as u16, &s("body_sha256"));
                assert_eq!(got, mac, "{}", s("description"));
            }
        }
    }

    #[test]
    fn verify_response_checks_body_status_nonce_and_token() {
        let t = Token::parse(&format!("sw1_{}", "ab".repeat(32))).unwrap();
        let other = Token::parse(&format!("sw1_{}", "cd".repeat(32))).unwrap();
        let nonce = "0".repeat(64);
        let mac = response_mac(&t, &nonce, 200, b"hello");
        assert!(verify_response(&t, &nonce, 200, b"hello", &mac));
        assert!(!verify_response(&t, &nonce, 200, b"hellp", &mac));
        assert!(!verify_response(&t, &nonce, 201, b"hello", &mac));
        assert!(!verify_response(&t, &"1".repeat(64), 200, b"hello", &mac));
        assert!(!verify_response(&other, &nonce, 200, b"hello", &mac));
        assert!(!verify_response(&t, &nonce, 200, b"hello", ""));
        assert!(!verify_response(&t, &nonce, 200, b"hello", &mac[..63]));
        assert!(!verify_response(&t, &nonce, 200, b"hello", &mac.to_uppercase()));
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

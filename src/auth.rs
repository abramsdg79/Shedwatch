//! Admin password (Argon2) and login sessions for the Settings tab.

use std::collections::{HashMap, VecDeque};
use std::net::IpAddr;
use std::sync::Mutex;

/// Shortest admin password accepted.
pub const MIN_PASSWORD: usize = 8;
/// How long a login lasts.
pub const SESSION_MS: i64 = 30 * 86_400_000;
/// Failed logins allowed in `LOCK_WINDOW_MS` before logins are refused.
pub const MAX_FAILURES: usize = 5;
pub const LOCK_WINDOW_MS: i64 = 15 * 60_000;
pub const COOKIE: &str = "shedwatch_session";

/// Who a login is for: `User` only views, `Admin` also changes settings.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    User,
    Admin,
}

impl Role {
    pub fn as_str(self) -> &'static str {
        match self {
            Role::User => "user",
            Role::Admin => "admin",
        }
    }

    pub fn parse(s: &str) -> Option<Role> {
        match s {
            "user" => Some(Role::User),
            "admin" => Some(Role::Admin),
            _ => None,
        }
    }
}

pub fn hash_password(pw: &str) -> anyhow::Result<String> {
    use argon2::password_hash::{PasswordHasher, SaltString, rand_core::OsRng};
    let salt = SaltString::generate(&mut OsRng);
    argon2::Argon2::default()
        .hash_password(pw.as_bytes(), &salt)
        .map(|h| h.to_string())
        .map_err(|e| anyhow::anyhow!("hashing the password: {e}"))
}

pub fn verify_password(pw: &str, hash: &str) -> bool {
    use argon2::password_hash::{PasswordHash, PasswordVerifier};
    PasswordHash::new(hash).is_ok_and(|h| argon2::Argon2::default().verify_password(pw.as_bytes(), &h).is_ok())
}

/// A new random session token (64 hex chars).
pub fn new_token() -> String {
    use argon2::password_hash::rand_core::{OsRng, RngCore};
    let mut b = [0u8; 32];
    OsRng.fill_bytes(&mut b);
    hex(&b)
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// What is stored for a token: its SHA-256, hex.
pub fn token_hash(token: &str) -> String {
    use sha2::Digest;
    hex(&sha2::Sha256::digest(token.as_bytes()))
}

/// Commands that write the database must not run as root: SQLite would leave
/// root-owned -wal/-shm files the service can't open.
pub fn not_root(uid: u32) -> anyhow::Result<()> {
    anyhow::ensure!(
        uid != 0,
        "run this as the service user, not root: sudo -u shedwatch shedwatch reset-password \
         (as root it can leave database files the service can't open)"
    );
    Ok(())
}

/// Who a login attempt is counted against.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ClientKey {
    /// A real client address: locked out after repeated failures.
    Known(IpAddr),
    /// Only a trusted proxy's address is known, so everyone behind it shares
    /// it: slowed down, never locked out.
    Shared(IpAddr),
}

/// The longest pause a shared address can be given between attempts.
pub const SHARED_MAX_DELAY_MS: i64 = 5_000;

/// Pause after `failures` recent failures on a shared address.
pub fn shared_delay_ms(failures: usize) -> i64 {
    if failures == 0 {
        return 0;
    }
    let shift = (failures - 1).min(16) as u32;
    (500i64 << shift).min(SHARED_MAX_DELAY_MS)
}

fn trusted(ip: IpAddr, nets: &[ipnet::IpNet]) -> bool {
    nets.iter().any(|n| n.contains(&ip))
}

/// The client behind `peer`. `X-Forwarded-For` counts only when the peer is a
/// trusted proxy. Walking from the rightmost entry leftwards, trusted entries
/// are skipped; the first untrusted address is the client (entries further
/// left can be forged). The walk stops with `Shared(peer)` at the first entry
/// that is neither trusted nor a plain address (a port, `unknown`, empty), and
/// when nothing usable is found. IPv4-mapped IPv6 addresses are treated as
/// their IPv4 form.
pub fn client_key(peer: IpAddr, forwarded_for: &[&str], trusted_nets: &[ipnet::IpNet]) -> ClientKey {
    let peer = peer.to_canonical();
    if !trusted(peer, trusted_nets) {
        return ClientKey::Known(peer);
    }
    for entry in forwarded_for.iter().flat_map(|v| v.split(',')).rev() {
        let Ok(ip) = entry.trim().parse::<IpAddr>() else { break };
        let ip = ip.to_canonical();
        if !trusted(ip, trusted_nets) {
            return ClientKey::Known(ip);
        }
    }
    ClientKey::Shared(peer)
}

/// Refuses login (and setup-code) attempts from a client for `LOCK_WINDOW_MS`
/// after `MAX_FAILURES` failures from it in that window. Per client, so one
/// device guessing can't lock everyone else out. Behind a reverse proxy that
/// doesn't say who the client is, all users share one address: that is only
/// slowed down (`shared_delay_ms`), never locked.
#[derive(Default)]
pub struct LoginLimiter {
    failures: Mutex<HashMap<ClientKey, VecDeque<i64>>>,
}

impl LoginLimiter {
    /// `Err(seconds to wait)` while `client` is locked out or slowed.
    pub fn check(&self, client: ClientKey, now_ms: i64) -> Result<(), i64> {
        let mut all = self.failures.lock().unwrap_or_else(|e| e.into_inner());
        // Forget old failures everywhere, so the map can't grow without bound.
        all.retain(|_, f| {
            while f.front().is_some_and(|&t| t <= now_ms - LOCK_WINDOW_MS) {
                f.pop_front();
            }
            !f.is_empty()
        });
        let Some(f) = all.get(&client) else { return Ok(()) };
        match client {
            ClientKey::Known(_) => match f.front() {
                Some(&first) if f.len() >= MAX_FAILURES => Err(((first + LOCK_WINDOW_MS - now_ms) / 1000).max(1)),
                _ => Ok(()),
            },
            ClientKey::Shared(_) => {
                let until = f.back().map_or(0, |&t| t + shared_delay_ms(f.len()));
                if now_ms < until { Err((until - now_ms + 999) / 1000) } else { Ok(()) }
            }
        }
    }

    pub fn failed(&self, client: ClientKey, now_ms: i64) {
        self.failures.lock().unwrap_or_else(|e| e.into_inner()).entry(client).or_default().push_back(now_ms);
    }

    pub fn succeeded(&self, client: ClientKey) {
        self.failures.lock().unwrap_or_else(|e| e.into_inner()).remove(&client);
    }
}

/// The one-time code needed to create the admin password, so only someone
/// who can read the monitor's log (on the machine) can claim it. Made on
/// first need and written to the log then.
#[derive(Default)]
pub struct SetupCode {
    code: Mutex<Option<String>>,
}

impl SetupCode {
    pub fn get_or_create(&self) -> String {
        let mut c = self.code.lock().unwrap_or_else(|e| e.into_inner());
        c.get_or_insert_with(|| {
            let t = new_token().to_uppercase();
            let code = format!("{}-{}", &t[..4], &t[4..8]);
            tracing::warn!(
                "Settings setup code: {code} (enter it in the Settings tab with your new admin password; \
                 find it again with: sudo journalctl -u shedwatch | grep 'setup code')"
            );
            code
        })
        .clone()
    }

    /// Whether `given` is the current code (case and dashes ignored, compared in constant time).
    pub fn matches(&self, given: &str) -> bool {
        let norm = |s: &str| s.chars().filter(|c| *c != '-' && !c.is_whitespace()).collect::<String>().to_uppercase();
        let c = self.code.lock().unwrap_or_else(|e| e.into_inner());
        let Some(code) = c.as_deref() else { return false };
        let (a, b) = (norm(code), norm(given));
        a.len() == b.len() && a.bytes().zip(b.bytes()).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hash_and_verify() {
        let h = hash_password("correct horse").unwrap();
        assert!(h.starts_with("$argon2"), "{h}");
        assert!(!h.contains("correct horse"));
        assert!(verify_password("correct horse", &h));
        assert!(!verify_password("wrong", &h));
        assert!(!verify_password("correct horse", "garbage"));
        assert_ne!(hash_password("correct horse").unwrap(), h, "salted");
    }

    #[test]
    fn tokens_are_random_hex_and_hash_stably() {
        let (a, b) = (new_token(), new_token());
        assert_eq!(a.len(), 64);
        assert!(a.chars().all(|c| c.is_ascii_hexdigit()));
        assert_ne!(a, b);
        assert_eq!(token_hash("abc"), token_hash("abc"));
        assert_eq!(token_hash("abc"), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
    }

    #[test]
    fn database_commands_refuse_root() {
        let e = format!("{:#}", not_root(0).unwrap_err());
        assert!(e.contains("sudo -u shedwatch"), "{e}");
        assert!(not_root(997).is_ok());
    }

    #[test]
    fn setup_code_is_stable_and_checked() {
        let c = SetupCode::default();
        assert!(!c.matches("anything"), "no code yet: nothing matches");
        let code = c.get_or_create();
        assert_eq!(code.len(), 9);
        assert_eq!(&code[4..5], "-");
        assert_eq!(c.get_or_create(), code);
        assert!(c.matches(&code));
        assert!(c.matches(&code.to_lowercase().replace('-', "")), "case and dash don't matter");
        assert!(!c.matches("0000-0000"));
        assert!(!c.matches(""));
    }

    const A: ClientKey = ClientKey::Known(std::net::IpAddr::V4(std::net::Ipv4Addr::new(192, 168, 1, 10)));
    const B: ClientKey = ClientKey::Known(std::net::IpAddr::V4(std::net::Ipv4Addr::new(192, 168, 1, 11)));

    fn ip(s: &str) -> IpAddr {
        s.parse().unwrap()
    }
    fn nets() -> Vec<ipnet::IpNet> {
        vec!["100.64.0.0/10".parse().unwrap()]
    }

    #[test]
    fn client_key_ignores_header_from_untrusted_peer() {
        let k = client_key(ip("203.0.113.9"), &["198.51.100.1"], &nets());
        assert_eq!(k, ClientKey::Known(ip("203.0.113.9")));
    }

    #[test]
    fn client_key_uses_rightmost_untrusted() {
        let k = client_key(ip("100.64.0.5"), &["1.1.1.1, 198.51.100.7", "100.64.0.6"], &nets());
        assert_eq!(k, ClientKey::Known(ip("198.51.100.7")));
    }

    #[test]
    fn client_key_shared_without_usable_header() {
        for h in [vec![], vec!["garbage"], vec!["100.64.0.6"]] {
            assert_eq!(client_key(ip("100.64.0.5"), &h, &nets()), ClientKey::Shared(ip("100.64.0.5")));
        }
    }

    #[test]
    fn client_key_handles_mapped_ipv4_peer_and_entries() {
        let k = client_key(ip("::ffff:100.64.0.5"), &["198.51.100.7"], &nets());
        assert_eq!(k, ClientKey::Known(ip("198.51.100.7")));
        let k = client_key(ip("100.64.0.5"), &["198.51.100.7, ::ffff:100.64.0.6"], &nets());
        assert_eq!(k, ClientKey::Known(ip("198.51.100.7")), "mapped entry is trusted");
        assert_eq!(client_key(ip("::ffff:203.0.113.9"), &[], &nets()), ClientKey::Known(ip("203.0.113.9")));
    }

    #[test]
    fn client_key_stops_at_unusable_entry() {
        for h in ["6.6.6.6, 1.2.3.4:5678", "6.6.6.6, , 100.64.0.6", "6.6.6.6, unknown"] {
            assert_eq!(client_key(ip("100.64.0.5"), &[h], &nets()), ClientKey::Shared(ip("100.64.0.5")), "{h}");
        }
    }

    #[test]
    fn client_key_ipv6() {
        let n: Vec<ipnet::IpNet> = vec!["2001:db8::/32".parse().unwrap()];
        let k = client_key(ip("2001:db8::1"), &["2001:db8:1::9, 2001:db9::7, 2001:db8::2"], &n);
        assert_eq!(k, ClientKey::Known(ip("2001:db9::7")));
    }

    #[test]
    fn shared_delay_grows_and_caps() {
        assert_eq!(shared_delay_ms(0), 0);
        assert_eq!(shared_delay_ms(1), 500);
        assert_eq!(shared_delay_ms(2), 1_000);
        assert_eq!(shared_delay_ms(4), 4_000);
        assert_eq!(shared_delay_ms(5), 5_000);
        assert_eq!(shared_delay_ms(50), 5_000);
    }

    #[test]
    fn shared_mode_slows_never_locks() {
        let l = LoginLimiter::default();
        let a = ClientKey::Shared(ip("100.64.0.5"));
        for i in 0..20 {
            l.failed(a, i * 1_000);
        }
        assert_eq!(l.check(a, 19_000), Err(5));
        assert_eq!(l.check(a, 24_000), Ok(()));
    }

    #[test]
    fn limiter_locks_after_five_failures_in_window() {
        let l = LoginLimiter::default();
        for i in 0..4 {
            l.failed(A, i * 1000);
        }
        assert!(l.check(A, 5_000).is_ok());
        l.failed(A, 5_000);
        let wait = l.check(A, 6_000).unwrap_err();
        assert!(wait > 0 && wait <= LOCK_WINDOW_MS / 1000, "{wait}");
        // Old failures fall out of the window.
        assert!(l.check(A, LOCK_WINDOW_MS + 1_000).is_ok());
        l.succeeded(A);
        assert!(l.check(A, 6_000).is_ok());
    }

    #[test]
    fn limiter_is_per_client() {
        let l = LoginLimiter::default();
        for i in 0..5 {
            l.failed(A, i);
        }
        assert!(l.check(A, 10).is_err());
        assert!(l.check(B, 10).is_ok(), "another device is not locked out");
        l.succeeded(B);
        assert!(l.check(A, 10).is_err(), "a login elsewhere does not unlock the attacker");
    }
}

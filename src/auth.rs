//! Admin password (Argon2) and login sessions for the Settings tab.

use std::collections::VecDeque;
use std::sync::Mutex;

/// Shortest admin password accepted.
pub const MIN_PASSWORD: usize = 8;
/// How long a login lasts.
pub const SESSION_MS: i64 = 30 * 86_400_000;
/// Failed logins allowed in `LOCK_WINDOW_MS` before logins are refused.
pub const MAX_FAILURES: usize = 5;
pub const LOCK_WINDOW_MS: i64 = 15 * 60_000;
pub const COOKIE: &str = "shedwatch_session";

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

/// Refuses logins for `LOCK_WINDOW_MS` after `MAX_FAILURES` failures in that window.
#[derive(Default)]
pub struct LoginLimiter {
    failures: Mutex<VecDeque<i64>>,
}

impl LoginLimiter {
    /// `Err(seconds to wait)` while locked out.
    pub fn check(&self, now_ms: i64) -> Result<(), i64> {
        let mut f = self.failures.lock().unwrap_or_else(|e| e.into_inner());
        while f.front().is_some_and(|&t| t <= now_ms - LOCK_WINDOW_MS) {
            f.pop_front();
        }
        match f.front() {
            Some(&first) if f.len() >= MAX_FAILURES => Err(((first + LOCK_WINDOW_MS - now_ms) / 1000).max(1)),
            _ => Ok(()),
        }
    }

    pub fn failed(&self, now_ms: i64) {
        self.failures.lock().unwrap_or_else(|e| e.into_inner()).push_back(now_ms);
    }

    pub fn succeeded(&self) {
        self.failures.lock().unwrap_or_else(|e| e.into_inner()).clear();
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

    #[test]
    fn limiter_locks_after_five_failures_in_window() {
        let l = LoginLimiter::default();
        for i in 0..4 {
            l.failed(i * 1000);
        }
        assert!(l.check(5_000).is_ok());
        l.failed(5_000);
        let wait = l.check(6_000).unwrap_err();
        assert!(wait > 0 && wait <= LOCK_WINDOW_MS / 1000, "{wait}");
        // Old failures fall out of the window.
        assert!(l.check(LOCK_WINDOW_MS + 1_000).is_ok());
        l.succeeded();
        assert!(l.check(6_000).is_ok());
    }
}

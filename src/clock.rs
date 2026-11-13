//! Wall-clock helper shared by the sources, poller wiring and web layer.

/// Milliseconds since the Unix epoch.
///
/// Panics with a clear message if the system clock is set before the epoch:
/// every timestamp we store or serve would be garbage, so failing loudly beats
/// silently reporting 0.
pub fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("system clock is set before the Unix epoch (1970-01-01); fix the clock")
        .as_millis() as i64
}

#[cfg(test)]
mod tests {
    #[test]
    fn now_is_after_2020() {
        assert!(super::now_ms() > 1_577_836_800_000);
    }
}

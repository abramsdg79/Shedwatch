//! Records the inverter's settings block whenever it changes.
//!
//! The poller publishes the settings it reads (about once a minute); this task
//! stores a row only when the block differs from the last stored one, so the
//! log holds one row per change plus the first read (the baseline).

use tokio::sync::watch;

use crate::poller::SettingsSnapshot;
use crate::settings::{SETTINGS_BLOCK, VOLATILE};
use crate::store::Store;

/// Whether two settings blocks differ, ignoring the registers in `VOLATILE`.
fn differs(a: &[u16], b: &[u16]) -> bool {
    a.len() != b.len()
        || a.iter().zip(b).enumerate().any(|(i, (x, y))| {
            x != y && !VOLATILE.contains(&(SETTINGS_BLOCK.0 + i as u16))
        })
}

struct Logger {
    store: Store,
    last: Option<Vec<u16>>,
}

impl Logger {
    async fn record(&mut self, snap: SettingsSnapshot) {
        let raw = snap.settings.raw;
        if self.last.as_deref().is_some_and(|last| !differs(last, &raw)) {
            return;
        }
        let store = self.store.clone();
        let row = raw.clone();
        match tokio::task::spawn_blocking(move || store.insert_settings_raw(snap.ts_ms, &row)).await {
            Ok(Ok(())) => self.last = Some(raw),
            // Left as it was, so the next read tries again.
            Ok(Err(e)) => tracing::error!("store: insert settings failed: {e:#}"),
            Err(e) => tracing::error!("store: insert settings task failed: {e}"),
        }
    }
}

pub async fn run(
    mut rx: watch::Receiver<Option<SettingsSnapshot>>,
    store: Store,
    mut stop: watch::Receiver<bool>,
) {
    let st = store.clone();
    let last = match tokio::task::spawn_blocking(move || st.latest_settings_raw()).await {
        Ok(Ok(v)) => v,
        Ok(Err(e)) => {
            tracing::warn!("store: could not read last settings: {e:#}");
            None
        }
        Err(e) => {
            tracing::warn!("store: read last settings task failed: {e}");
            None
        }
    };
    let mut logger = Logger { store, last };
    loop {
        tokio::select! {
            r = rx.changed() => if r.is_err() { break },
            _ = stop.changed() => break,
        }
        let snap = rx.borrow_and_update().clone();
        if let Some(snap) = snap {
            logger.record(snap).await;
        }
    }
    // A read published just before the stop is still recorded.
    if rx.has_changed().unwrap_or(false) {
        let snap = rx.borrow_and_update().clone();
        if let Some(snap) = snap {
            logger.record(snap).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings;

    async fn drive(store: &Store, raws: &[Vec<u16>]) {
        let (tx, rx) = watch::channel(None);
        let (stop_tx, stop_rx) = watch::channel(false);
        let task = tokio::spawn(run(rx, store.clone(), stop_rx));
        for (i, raw) in raws.iter().enumerate() {
            let settings = settings::decode(raw).unwrap();
            tx.send_replace(Some(SettingsSnapshot { ts_ms: 1000 * (i as i64 + 1), settings, clock: None }));
            // Let the logger see each value before the next replaces it.
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
        let _ = stop_tx.send(true);
        tokio::time::timeout(std::time::Duration::from_secs(5), task).await.unwrap().unwrap();
    }

    #[test]
    fn differs_compares_the_whole_block() {
        assert!(!differs(&[1, 2], &[1, 2]));
        assert!(differs(&[1, 2], &[1, 3]));
        assert!(differs(&[1, 2], &[1, 2, 3]));
    }

    #[tokio::test]
    async fn settings_log_skips_unchanged() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("db.sqlite")).unwrap();
        let a = settings::simulated().raw;
        let mut b = a.clone();
        b[(268 - settings::SETTINGS_BLOCK.0) as usize] = 60; // slot 1 SoC 100% -> 60%
        drive(&store, &[a.clone(), a.clone(), b.clone()]).await;
        // A restart sees the same settings again: nothing new to record.
        drive(&store, &[b.clone()]).await;
        let rows = store.settings_history(0, i64::MAX).unwrap();
        let raws: Vec<Vec<u16>> = rows.into_iter().map(|(_, r)| r).collect();
        assert_eq!(raws, vec![a, b]);
    }
}

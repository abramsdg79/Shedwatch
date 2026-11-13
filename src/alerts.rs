use serde_json::json;

use crate::config::AlertsConfig;
use crate::event::{Event, EventKind};
use crate::poller::Tick;
use crate::reading::Reading;

/// Formats a duration as "45s", "12m", "2h 28m" or "1d 3h".
pub fn format_duration(secs: i64) -> String {
    let secs = secs.max(0);
    if secs < 60 {
        format!("{secs}s")
    } else if secs < 3600 {
        format!("{}m", secs / 60)
    } else if secs < 86_400 {
        format!("{}h {}m", secs / 3600, (secs % 3600) / 60)
    } else {
        format!("{}d {}h", secs / 86_400, (secs % 86_400) / 3600)
    }
}

/// A grid state change seen but not yet confirmed.
struct PendingGrid {
    connected: bool,
    first_seen_ms: i64,
}

/// Turns a stream of ticks into alert events. Pure state machine: no I/O.
pub struct AlertEngine {
    cfg: AlertsConfig,
    /// ts of the first tick seen; the comms clock before any good reading.
    start_ms: Option<i64>,
    last_good_ms: Option<i64>,
    // grid
    grid: Option<bool>,
    grid_pending: Option<PendingGrid>,
    outage_start_ms: Option<i64>,
    // soc: one armed flag per configured threshold; None until initialised
    soc_armed: Option<Vec<bool>>,
    // faults
    faults: Option<Vec<String>>,
    // comms
    comms_lost_since_ms: Option<i64>,
}

impl AlertEngine {
    pub fn new(cfg: AlertsConfig) -> Self {
        Self {
            cfg,
            start_ms: None,
            last_good_ms: None,
            grid: None,
            grid_pending: None,
            outage_start_ms: None,
            soc_armed: None,
            faults: None,
            comms_lost_since_ms: None,
        }
    }

    pub fn on_tick(&mut self, tick: &Tick) -> Vec<Event> {
        let ts = tick.ts_ms;
        let start = *self.start_ms.get_or_insert(ts);
        let mut events = Vec::new();

        match &tick.reading {
            Some(r) => {
                self.last_good_ms = Some(ts);
                self.check_comms_restored(ts, &mut events);
                self.check_grid(ts, r, &mut events);
                self.check_soc(ts, r, &mut events);
                self.check_faults(ts, r, &mut events);
            }
            None => {
                if !tick.comms.ok {
                    let since = self.last_good_ms.unwrap_or(start);
                    self.check_comms_lost(ts, since, tick, &mut events);
                }
            }
        }
        events
    }

    fn check_grid(&mut self, ts: i64, r: &Reading, out: &mut Vec<Event>) {
        let Some(confirmed) = self.grid else {
            self.grid = Some(r.grid_connected);
            if !r.grid_connected {
                self.outage_start_ms = Some(ts);
            }
            return;
        };
        if r.grid_connected == confirmed {
            self.grid_pending = None;
            return;
        }
        // A pending change must hold for `grid_debounce_s`, counted in ticks
        // at 1 s spacing: it fires on the Nth consecutive tick, i.e. once
        // `ts - first_seen >= debounce*1000 - 1000`. A pending change in the
        // other direction restarts the clock.
        let pending = match &mut self.grid_pending {
            Some(p) if p.connected == r.grid_connected => p,
            slot => slot.insert(PendingGrid {
                connected: r.grid_connected,
                first_seen_ms: ts,
            }),
        };
        let held_ms = ts - pending.first_seen_ms;
        let needed_ms = (self.cfg.grid_debounce_s as i64 * 1000 - 1000).max(0);
        if held_ms < needed_ms {
            return;
        }
        let first_seen = pending.first_seen_ms;
        self.grid_pending = None;
        self.grid = Some(r.grid_connected);
        if r.grid_connected {
            let outage_s = (first_seen - self.outage_start_ms.take().unwrap_or(first_seen)) / 1000;
            out.push(Event {
                id: None,
                ts_ms: ts,
                kind: EventKind::GridRestored,
                message: format!("✅ Grid restored after {}", format_duration(outage_s)),
                data: json!({ "outage_s": outage_s }),
            });
        } else {
            self.outage_start_ms = Some(first_seen);
            out.push(Event {
                id: None,
                ts_ms: ts,
                kind: EventKind::GridLost,
                message: "⚡ Grid lost".to_string(),
                data: json!({}),
            });
        }
    }

    fn check_soc(&mut self, ts: i64, r: &Reading, out: &mut Vec<Event>) {
        let soc = r.battery_soc;
        let Some(armed) = &mut self.soc_armed else {
            // Silent init: thresholds already at or below start disarmed.
            self.soc_armed = Some(self.cfg.soc_thresholds.iter().map(|&t| soc > t).collect());
            return;
        };
        for (&t, armed) in self.cfg.soc_thresholds.iter().zip(armed.iter_mut()) {
            if *armed && soc <= t {
                *armed = false;
                out.push(Event {
                    id: None,
                    ts_ms: ts,
                    kind: EventKind::SocBelow,
                    message: format!("🔋 Battery at {soc}% (below {t}%)"),
                    data: json!({ "threshold": t, "soc": soc }),
                });
            } else if !*armed && soc as u16 >= t as u16 + self.cfg.soc_hysteresis as u16 {
                *armed = true;
                if self.cfg.soc_notify_recovery {
                    out.push(Event {
                        id: None,
                        ts_ms: ts,
                        kind: EventKind::SocAbove,
                        message: format!("🔋 Battery back above {t}% ({soc}%)"),
                        data: json!({ "threshold": t, "soc": soc }),
                    });
                }
            }
        }
    }

    fn check_faults(&mut self, ts: i64, r: &Reading, out: &mut Vec<Event>) {
        if !self.cfg.faults {
            return;
        }
        let all = r.fault_codes();
        let Some(prev) = self.faults.replace(all.clone()) else {
            return;
        };
        let new: Vec<String> = all.iter().filter(|c| !prev.contains(c)).cloned().collect();
        if !new.is_empty() {
            out.push(Event {
                id: None,
                ts_ms: ts,
                kind: EventKind::FaultSet,
                message: format!("⚠️ Inverter fault: {}", new.join(", ")),
                data: json!({ "codes": new, "all": all }),
            });
        } else if all.is_empty() && !prev.is_empty() {
            out.push(Event {
                id: None,
                ts_ms: ts,
                kind: EventKind::FaultCleared,
                message: "✅ Inverter faults cleared".to_string(),
                data: json!({ "codes": prev }),
            });
        }
    }

    fn check_comms_lost(&mut self, ts: i64, since: i64, tick: &Tick, out: &mut Vec<Event>) {
        if self.comms_lost_since_ms.is_some()
            || ts - since <= self.cfg.comms_lost_after_s as i64 * 1000
        {
            return;
        }
        let since_ms = tick.comms.failing_since_ms.unwrap_or(since);
        self.comms_lost_since_ms = Some(since_ms);
        out.push(Event {
            id: None,
            ts_ms: ts,
            kind: EventKind::CommsLost,
            message: "📡 Lost contact with inverter".to_string(),
            data: json!({ "since_ms": since_ms }),
        });
    }

    fn check_comms_restored(&mut self, ts: i64, out: &mut Vec<Event>) {
        if let Some(since) = self.comms_lost_since_ms.take() {
            let outage_s = (ts - since) / 1000;
            out.push(Event {
                id: None,
                ts_ms: ts,
                kind: EventKind::CommsRestored,
                message: format!(
                    "📡 Contact with inverter restored after {}",
                    format_duration(outage_s)
                ),
                data: json!({ "outage_s": outage_s }),
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::poller::CommsStatus;
    use crate::source::sim::SimSource;

    const T0: i64 = 1_000_000;

    fn engine() -> AlertEngine {
        AlertEngine::new(AlertsConfig::default())
    }

    fn comms(ok: bool) -> CommsStatus {
        CommsStatus { ok, last_ok_ms: None, failing_since_ms: None, last_error: None }
    }

    fn tick(t_s: i64, grid: bool, soc: u8, fault_bits: u64) -> Tick {
        let ts_ms = T0 + t_s * 1000;
        let mut r = SimSource::reading_at(0.0, ts_ms);
        r.grid_connected = grid;
        r.battery_soc = soc;
        r.fault_bits = fault_bits;
        Tick { ts_ms, reading: Some(r), comms: comms(true) }
    }

    fn fail(t_s: i64) -> Tick {
        Tick { ts_ms: T0 + t_s * 1000, reading: None, comms: comms(false) }
    }

    fn kinds(evs: &[Event]) -> Vec<EventKind> {
        evs.iter().map(|e| e.kind).collect()
    }

    #[test]
    fn no_alert_on_startup_state() {
        let mut e = engine();
        assert!(e.on_tick(&tick(0, false, 15, 1 << 16)).is_empty());
    }

    #[test]
    fn grid_lost_after_debounce() {
        let mut e = engine();
        for t in 0..10 {
            assert!(e.on_tick(&tick(t, true, 80, 0)).is_empty());
        }
        for t in 10..14 {
            assert!(e.on_tick(&tick(t, false, 80, 0)).is_empty());
        }
        let evs = e.on_tick(&tick(14, false, 80, 0));
        assert_eq!(kinds(&evs), vec![EventKind::GridLost]);
        assert_eq!(evs[0].message, "⚡ Grid lost");
        assert!(e.on_tick(&tick(15, false, 80, 0)).is_empty());
    }

    #[test]
    fn grid_flap_is_ignored() {
        let mut e = engine();
        let mut all = vec![];
        let mut t = 0;
        let mut push = |e: &mut AlertEngine, up: bool, n: i64, t: &mut i64| {
            for _ in 0..n {
                all.extend(e.on_tick(&tick(*t, up, 80, 0)));
                *t += 1;
            }
        };
        push(&mut e, true, 1, &mut t);
        push(&mut e, false, 3, &mut t);
        push(&mut e, true, 1, &mut t);
        push(&mut e, false, 3, &mut t);
        push(&mut e, true, 10, &mut t);
        assert!(all.is_empty());
    }

    #[test]
    fn grid_restored_reports_duration() {
        let mut e = engine();
        e.on_tick(&tick(0, true, 80, 0));
        let mut all = vec![];
        for t in 100..=8980 {
            all.extend(e.on_tick(&tick(t, false, 80, 0)));
        }
        for t in 8981..8986 {
            all.extend(e.on_tick(&tick(t, true, 80, 0)));
        }
        assert_eq!(kinds(&all), vec![EventKind::GridLost, EventKind::GridRestored]);
        assert!(all[1].message.contains("2h 28m"), "{}", all[1].message);
        assert_eq!(all[1].data["outage_s"], 8881);
    }

    #[test]
    fn soc_below_and_hysteresis() {
        let mut e = engine();
        let mut run = |socs: &[u8], t0: i64| -> Vec<Event> {
            socs.iter()
                .enumerate()
                .flat_map(|(i, s)| e.on_tick(&tick(t0 + i as i64, true, *s, 0)))
                .collect()
        };
        assert!(run(&[51], 0).is_empty());
        let evs = run(&[50], 1);
        assert_eq!(kinds(&evs), vec![EventKind::SocBelow]);
        assert_eq!(evs[0].message, "🔋 Battery at 50% (below 50%)");
        assert_eq!(evs[0].data, json!({"threshold": 50, "soc": 50}));
        assert!(run(&[49, 51, 54], 2).is_empty());
        let evs = run(&[55], 5);
        assert_eq!(kinds(&evs), vec![EventKind::SocAbove]);
        assert_eq!(evs[0].message, "🔋 Battery back above 50% (55%)");
        assert_eq!(kinds(&run(&[50], 6)), vec![EventKind::SocBelow]);
    }

    #[test]
    fn soc_recovery_can_be_disabled() {
        let mut cfg = AlertsConfig::default();
        cfg.soc_notify_recovery = false;
        let mut e = AlertEngine::new(cfg);
        e.on_tick(&tick(0, true, 60, 0));
        assert_eq!(e.on_tick(&tick(1, true, 50, 0)).len(), 1);
        assert!(e.on_tick(&tick(2, true, 60, 0)).is_empty());
        // re-armed silently
        assert_eq!(e.on_tick(&tick(3, true, 50, 0)).len(), 1);
    }

    #[test]
    fn soc_jump_fires_multiple() {
        let mut e = engine();
        e.on_tick(&tick(0, true, 60, 0));
        let evs = e.on_tick(&tick(1, true, 15, 0));
        assert_eq!(kinds(&evs), vec![EventKind::SocBelow, EventKind::SocBelow]);
        assert_eq!(evs[0].data["threshold"], 50);
        assert_eq!(evs[1].data["threshold"], 20);
    }

    #[test]
    fn startup_below_threshold_then_recovery() {
        let mut e = engine();
        assert!(e.on_tick(&tick(0, true, 45, 0)).is_empty());
        let evs = e.on_tick(&tick(1, true, 55, 0));
        assert_eq!(kinds(&evs), vec![EventKind::SocAbove]);
        assert_eq!(evs[0].data["threshold"], 50);
    }

    #[test]
    fn fault_set_and_cleared() {
        let mut e = engine();
        assert!(e.on_tick(&tick(0, true, 80, 0)).is_empty());
        let evs = e.on_tick(&tick(1, true, 80, 1 << 16));
        assert_eq!(kinds(&evs), vec![EventKind::FaultSet]);
        assert_eq!(evs[0].message, "⚠️ Inverter fault: F17");
        assert!(e.on_tick(&tick(2, true, 80, 1 << 16)).is_empty());
        let evs = e.on_tick(&tick(3, true, 80, 0));
        assert_eq!(kinds(&evs), vec![EventKind::FaultCleared]);
        assert_eq!(evs[0].message, "✅ Inverter faults cleared");
    }

    #[test]
    fn fault_set_lists_only_new_codes() {
        let mut e = engine();
        e.on_tick(&tick(0, true, 80, 1 << 16));
        let evs = e.on_tick(&tick(1, true, 80, (1 << 16) | (1 << 1)));
        assert_eq!(evs[0].message, "⚠️ Inverter fault: F02");
        assert_eq!(evs[0].data["all"], json!(["F02", "F17"]));
    }

    #[test]
    fn faults_disabled() {
        let mut cfg = AlertsConfig::default();
        cfg.faults = false;
        let mut e = AlertEngine::new(cfg);
        e.on_tick(&tick(0, true, 80, 0));
        assert!(e.on_tick(&tick(1, true, 80, 1)).is_empty());
    }

    #[test]
    fn comms_lost_once_and_restored() {
        let mut e = engine();
        assert!(e.on_tick(&tick(0, true, 80, 0)).is_empty());
        let mut lost = vec![];
        for t in 1..=61 {
            lost.extend(e.on_tick(&fail(t)));
        }
        assert_eq!(kinds(&lost), vec![EventKind::CommsLost]);
        assert_eq!(lost[0].message, "📡 Lost contact with inverter");
        for t in 62..100 {
            assert!(e.on_tick(&fail(t)).is_empty());
        }
        let evs = e.on_tick(&tick(100, true, 80, 0));
        assert_eq!(kinds(&evs), vec![EventKind::CommsRestored]);
        assert_eq!(evs[0].message, "📡 Contact with inverter restored after 1m");
        assert!(e.on_tick(&tick(101, true, 80, 0)).is_empty());
    }

    #[test]
    fn comms_failing_from_start() {
        let mut e = engine();
        let mut all = vec![];
        for t in 0..=61 {
            all.extend(e.on_tick(&fail(t)));
        }
        assert_eq!(kinds(&all), vec![EventKind::CommsLost]);
    }

    #[test]
    fn short_comms_blip_is_silent() {
        let mut e = engine();
        e.on_tick(&tick(0, true, 80, 0));
        for t in 1..=30 {
            assert!(e.on_tick(&fail(t)).is_empty());
        }
        assert!(e.on_tick(&tick(31, true, 80, 0)).is_empty());
    }

    #[test]
    fn no_reading_ticks_leave_grid_pending_untouched() {
        let mut e = engine();
        e.on_tick(&tick(0, true, 80, 0));
        for t in 1..=3 {
            e.on_tick(&tick(t, false, 80, 0));
        }
        e.on_tick(&fail(4));
        let evs = e.on_tick(&tick(5, false, 80, 0));
        assert_eq!(kinds(&evs), vec![EventKind::GridLost]);
    }

    #[test]
    fn format_duration_cases() {
        assert_eq!(format_duration(45), "45s");
        assert_eq!(format_duration(720), "12m");
        assert_eq!(format_duration(8880), "2h 28m");
        assert_eq!(format_duration(97200), "1d 3h");
    }
}

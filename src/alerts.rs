use std::collections::VecDeque;

use chrono::TimeZone;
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

/// An estimated length of time in whole minutes: "≈ 45 min" or "≈ 1 h 18 min".
pub fn approx_minutes(minutes: i64) -> String {
    let m = minutes.max(0);
    if m < 60 { format!("≈ {m} min") } else { format!("≈ {} h {} min", m / 60, m % 60) }
}

/// Local wall-clock "HH:MM" for a Unix timestamp in ms.
pub fn local_hhmm(ts_ms: i64) -> String {
    chrono::Local
        .timestamp_millis_opt(ts_ms)
        .single()
        .map_or_else(|| "--:--".to_string(), |d| d.format("%H:%M").to_string())
}

/// Local "HH:MM" for `ts_ms`, with the date ("16 Nov 23:50") when its local
/// day differs from `ref_ms`'s.
pub fn local_when(ts_ms: i64, ref_ms: i64) -> String {
    let (Some(t), Some(r)) = (
        chrono::Local.timestamp_millis_opt(ts_ms).single(),
        chrono::Local.timestamp_millis_opt(ref_ms).single(),
    ) else {
        return local_hhmm(ts_ms);
    };
    if t.date_naive() == r.date_naive() {
        t.format("%H:%M").to_string()
    } else {
        t.format("%-d %b %H:%M").to_string()
    }
}

const RESTART_LOST: &str = "🔁 System restarted – power outage detected";
const RESTART_RESTORED: &str = "🔁 System restarted – power restored detected";

/// The grid state found at start-up, waiting to hold for the debounce.
#[derive(Clone, Copy, Debug)]
struct PendingNotice {
    first_ts: i64,
    /// Start of the outage to report restored, if the grid is up.
    open_start_ms: Option<i64>,
    /// The outage open at shutdown and its runtime-alert state, kept so a
    /// stray "up" reading at start-up does not lose them.
    seed: Option<(i64, bool)>,
}

/// Facts from the store at start-up, for the restart notice.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Startup {
    /// Ts of the latest stored sample (when the monitor was last running).
    pub last_sample_ms: Option<i64>,
    /// When the open outage ended, if stored samples show the grid back.
    pub restored_at_ms: Option<i64>,
    /// Start of that outage (closed by the samples, so not carried on).
    pub closed_start_ms: Option<i64>,
}

/// Window of battery draw used for the outage runtime estimate.
const RUNTIME_WINDOW_MS: i64 = 5 * 60_000;
/// Data needed in the window before estimating.
const RUNTIME_MIN_DATA_MS: i64 = 60_000;
/// Below this mean draw (W) the estimate is meaningless; stay silent.
const RUNTIME_MIN_DRAW_W: f64 = 20.0;

fn ev(ts_ms: i64, kind: EventKind, message: String, data: serde_json::Value) -> Event {
    Event { id: None, ts_ms, kind, message, data }
}

/// What the runtime estimate needs to know about the battery.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BatteryParams {
    /// Usable energy at 100% (kWh); `None` when unknown.
    pub capacity_kwh: Option<f64>,
    /// SoC (%) at which the inverter cuts the battery.
    pub floor: u8,
    /// Share of battery energy that reaches the home (load-based estimates).
    pub efficiency: f64,
}

/// Highest plausible battery shutdown SoC (%) from register 217; above this
/// the value is treated as unknown (same bound as `[system] shutdown_soc`).
const MAX_SHUTDOWN_SOC: u16 = 90;

/// Battery parameters for runtime estimates. Capacity: config `battery_kwh`,
/// else the estimate from stored data. Floor: inverter register 217 from the
/// latest settings (if plausible), else config `shutdown_soc`.
pub fn battery_params(
    sys: &crate::config::SystemConfig,
    shutdown_soc_reg: Option<u16>,
    estimate_kwh: Option<f64>,
) -> BatteryParams {
    BatteryParams {
        capacity_kwh: sys.battery_kwh.or(estimate_kwh.filter(|k| *k >= crate::scheduler::MIN_ESTIMATE_KWH)),
        floor: shutdown_soc_reg.filter(|v| *v <= MAX_SHUTDOWN_SOC).map_or(sys.shutdown_soc, |v| v as u8),
        efficiency: sys.efficiency,
    }
}

/// A state change seen but not yet confirmed.
struct Pending<T> {
    value: T,
    first_seen_ms: i64,
}

/// Turns a stream of ticks into alert events. Pure state machine: no I/O.
///
/// All timing (debounce, comms-lost window, outage durations) uses the
/// wall-clock `ts_ms` of each tick. An NTP step forward or backward can
/// therefore shorten or lengthen a debounce or comms-lost window once; this is
/// acceptable on an NTP-synced x86 host with an RTC.
pub struct AlertEngine {
    cfg: AlertsConfig,
    /// Sanitised copy of `cfg.soc_thresholds`.
    thresholds: Vec<u8>,
    hysteresis: u16,
    /// ts of the first tick seen; the comms clock before any good reading.
    start_ms: Option<i64>,
    last_good_ms: Option<i64>,
    // grid
    grid: Option<bool>,
    grid_pending: Option<Pending<bool>>,
    outage_start_ms: Option<i64>,
    /// Outage start recorded before a restart; used only if the first reading has the grid down.
    seeded_outage_ms: Option<i64>,
    /// RuntimeLow already sent for the seeded outage; used only if the first reading has the grid down.
    seeded_runtime_fired: bool,
    // soc: one armed flag per threshold; None until initialised
    soc_armed: Option<Vec<bool>>,
    // faults (confirmed code list; changes are debounced like the grid)
    faults: Option<Vec<String>>,
    fault_pending: Option<Pending<Vec<String>>>,
    // comms
    comms_lost_since_ms: Option<i64>,
    // outage runtime
    battery: BatteryParams,
    /// (ts, max(0, battery W)) from good readings since the outage was confirmed.
    runtime_window: VecDeque<(i64, f64)>,
    /// RuntimeLow already sent for this outage.
    runtime_fired: bool,
    warned_no_capacity: bool,
    // restart notice
    startup: Startup,
    notice: Option<PendingNotice>,
}

impl AlertEngine {
    pub fn new(cfg: AlertsConfig) -> Self {
        let mut thresholds: Vec<u8> = Vec::new();
        for &t in &cfg.soc_thresholds {
            if t == 0 || t >= 100 {
                tracing::warn!(threshold = t, "ignoring invalid SOC alert threshold (must be 1..=99)");
            } else if !thresholds.contains(&t) {
                thresholds.push(t);
            }
        }
        let hysteresis = u16::from(cfg.soc_hysteresis).max(1);
        Self {
            cfg,
            thresholds,
            hysteresis,
            start_ms: None,
            last_good_ms: None,
            grid: None,
            grid_pending: None,
            outage_start_ms: None,
            seeded_outage_ms: None,
            seeded_runtime_fired: false,
            soc_armed: None,
            faults: None,
            fault_pending: None,
            comms_lost_since_ms: None,
            battery: BatteryParams { capacity_kwh: None, floor: 20, efficiency: 1.0 },
            runtime_window: VecDeque::new(),
            runtime_fired: false,
            warned_no_capacity: false,
            startup: Startup::default(),
            notice: None,
        }
    }

    /// Seeds the outage start from a `grid_lost` recorded before a restart, so
    /// that if the first reading shows the grid still down, the eventual
    /// "restored" message covers the whole outage. Emits nothing at startup.
    pub fn with_open_outage(mut self, outage_start_ms: Option<i64>) -> Self {
        self.seeded_outage_ms = outage_start_ms;
        self
    }

    /// Marks the seeded outage as already alerted for low runtime (a
    /// `runtime_low` stored after it began), so a restart does not repeat it.
    /// Applies only if the first reading has the grid down, like `with_open_outage`.
    pub fn with_runtime_fired(mut self, fired: bool) -> Self {
        self.seeded_runtime_fired = fired;
        self
    }

    /// Start-up facts for the restart notice (see `Startup`).
    pub fn with_startup(mut self, s: Startup) -> Self {
        self.startup = s;
        self
    }

    /// Updates the battery capacity, floor and efficiency used by the outage
    /// runtime estimate.
    pub fn set_battery(&mut self, p: BatteryParams) {
        if p.capacity_kwh.is_some() {
            self.warned_no_capacity = false;
        }
        self.battery = p;
    }

    pub fn on_tick(&mut self, tick: &Tick) -> Vec<Event> {
        let ts = tick.ts_ms;
        let start = *self.start_ms.get_or_insert(ts);
        let mut events = Vec::new();

        match &tick.reading {
            Some(r) => {
                // A gap longer than the debounce window breaks "consecutive":
                // pending changes must be re-observed from scratch.
                if let Some(prev) = self.last_good_ms {
                    if ts - prev > self.cfg.grid_debounce_s as i64 * 1000 {
                        self.grid_pending = None;
                        self.fault_pending = None;
                    }
                }
                self.last_good_ms = Some(ts);
                self.check_comms_restored(ts, &mut events);
                self.check_grid(ts, r, &mut events);
                self.check_notice(ts, r, &mut events);
                self.check_runtime(ts, r, &mut events);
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

    /// A pending change must hold for `grid_debounce_s`, counted in ticks at
    /// 1 s spacing: it fires on the Nth consecutive tick, i.e. once
    /// `ts - first_seen >= debounce*1000 - 1000`.
    fn debounce_elapsed(&self, ts: i64, first_seen_ms: i64) -> bool {
        let needed_ms = (self.cfg.grid_debounce_s as i64 * 1000 - 1000).max(0);
        ts - first_seen_ms >= needed_ms
    }

    fn check_grid(&mut self, ts: i64, r: &Reading, out: &mut Vec<Event>) {
        let Some(confirmed) = self.grid else {
            self.grid = Some(r.grid_connected);
            let seed = self.seeded_outage_ms.map(|s| (s, self.seeded_runtime_fired));
            let open_start_ms = if r.grid_connected {
                self.seeded_outage_ms.or(self.startup.closed_start_ms)
            } else {
                self.seeded_outage_ms
            };
            if !r.grid_connected || open_start_ms.is_some() {
                self.notice = Some(PendingNotice { first_ts: ts, open_start_ms, seed });
            }
            if !r.grid_connected {
                self.outage_start_ms = Some(self.seeded_outage_ms.unwrap_or(ts));
                self.runtime_fired = self.seeded_outage_ms.is_some() && self.seeded_runtime_fired;
            }
            self.seeded_outage_ms = None;
            self.seeded_runtime_fired = false;
            return;
        };
        if r.grid_connected == confirmed {
            self.grid_pending = None;
            return;
        }
        // A pending change in the other direction restarts the clock.
        let first_seen = match &self.grid_pending {
            Some(p) if p.value == r.grid_connected => p.first_seen_ms,
            _ => {
                self.grid_pending = Some(Pending { value: r.grid_connected, first_seen_ms: ts });
                ts
            }
        };
        if !self.debounce_elapsed(ts, first_seen) {
            return;
        }
        self.grid_pending = None;
        self.grid = Some(r.grid_connected);
        // A real change came first: it says more than the start-up notice.
        let notice = self.notice.take();
        if r.grid_connected {
            let start_ms = self.outage_start_ms.take().unwrap_or(first_seen);
            let outage_s = (first_seen - start_ms) / 1000;
            out.push(ev(
                ts,
                EventKind::GridRestored,
                format!("✅ Grid restored after {}", format_duration(outage_s)),
                json!({ "outage_s": outage_s, "start_ms": start_ms, "end_ms": first_seen }),
            ));
        } else if let Some((seed_start, seed_fired)) = notice.and_then(|n| n.seed) {
            // Up only briefly at start-up: still the outage open at shutdown.
            self.outage_start_ms = Some(seed_start);
            self.runtime_fired = seed_fired;
            out.push(self.restart_lost(ts, r, Some(seed_start), seed_start));
        } else {
            self.outage_start_ms = Some(first_seen);
            out.push(ev(
                ts,
                EventKind::GridLost,
                "⚡ Grid lost".to_string(),
                json!({ "soc": r.battery_soc, "load_w": r.load_power_w }),
            ));
        }
    }

    /// Once the grid state found at start-up has held for the debounce,
    /// announces it if it is down, or if an outage was open at shutdown.
    fn check_notice(&mut self, ts: i64, r: &Reading, out: &mut Vec<Event>) {
        let Some(n) = self.notice else { return };
        if self.grid != Some(r.grid_connected) || !self.debounce_elapsed(ts, n.first_ts) {
            return;
        }
        self.notice = None;
        let last = self.startup.last_sample_ms;
        let when = |t: i64| local_when(t, ts);
        if r.grid_connected {
            let Some(start_ms) = n.open_start_ms else { return };
            let back_by = n.first_ts;
            let mut data = match self.startup.restored_at_ms {
                Some(end_ms) => {
                    let outage_s = (end_ms - start_ms) / 1000;
                    json!({
                        "end_ms": end_ms,
                        "end_known": true,
                        "outage_s": outage_s,
                        "text": format!("🕒 Out {} → {} ({})", when(start_ms), when(end_ms), format_duration(outage_s)),
                    })
                }
                None => {
                    let offline = last.map_or(String::new(), |l| format!("monitor offline {}–{}, ", when(l), when(back_by)));
                    json!({
                        "end_ms": last.unwrap_or(back_by),
                        "end_known": false,
                        "outage_s": (back_by - start_ms) / 1000,
                        "text": format!(
                            "🕒 Out since {} · back by {} ({offline}exact time unknown)",
                            when(start_ms),
                            when(back_by)
                        ),
                    })
                }
            };
            data["restart"] = json!(true);
            data["start_ms"] = json!(start_ms);
            data["back_by_ms"] = json!(back_by);
            if let Some(l) = last {
                data["offline_from_ms"] = json!(l);
            }
            out.push(ev(ts, EventKind::GridRestored, RESTART_RESTORED.to_string(), data));
        } else {
            let start_ms = self.outage_start_ms.unwrap_or(n.first_ts);
            out.push(self.restart_lost(ts, r, n.open_start_ms, start_ms));
        }
    }

    /// The start-up "power outage detected" notice.
    fn restart_lost(&self, ts: i64, r: &Reading, open_start_ms: Option<i64>, start_ms: i64) -> Event {
        let last = self.startup.last_sample_ms;
        let when = |t: i64| local_when(t, ts);
        let lead = match (open_start_ms, last) {
            (Some(s), _) => format!("Grid still down · out since {}", when(s)),
            (None, Some(l)) => format!("Grid went down while the monitor was offline (after {})", when(l)),
            (None, None) => "Grid down at startup".to_string(),
        };
        let text = format!(
            "{lead} · battery {}% · home {}",
            r.battery_soc,
            crate::discord::format_power(f64::from(r.load_power_w))
        );
        let mut data = json!({
            "restart": true,
            "start_ms": start_ms,
            "soc": r.battery_soc,
            "load_w": r.load_power_w,
            "text": text,
        });
        if let Some(l) = last {
            data["offline_from_ms"] = json!(l);
        }
        ev(ts, EventKind::GridLost, RESTART_LOST.to_string(), data)
    }

    /// During a confirmed outage, alerts once when the runtime left at the
    /// recent mean battery draw falls below `outage_runtime_min`. Re-arms when
    /// the grid is confirmed back.
    fn check_runtime(&mut self, ts: i64, r: &Reading, out: &mut Vec<Event>) {
        if self.grid != Some(false) {
            self.runtime_window.clear();
            self.runtime_fired = false;
            return;
        }
        self.runtime_window.push_back((ts, f64::from(r.battery_power_w.max(0))));
        while self.runtime_window.front().is_some_and(|&(t, _)| ts - t > RUNTIME_WINDOW_MS) {
            self.runtime_window.pop_front();
        }
        if !self.cfg.outage_runtime || self.runtime_fired {
            return;
        }
        let Some(capacity) = self.battery.capacity_kwh else {
            if !self.warned_no_capacity {
                self.warned_no_capacity = true;
                tracing::info!("outage runtime alert: battery capacity unknown; staying silent");
            }
            return;
        };
        let Some(&(first, _)) = self.runtime_window.front() else { return };
        if ts - first < RUNTIME_MIN_DATA_MS {
            return;
        }
        let n = self.runtime_window.len() as f64;
        let mean_w = self.runtime_window.iter().map(|&(_, w)| w).sum::<f64>() / n;
        let soc = r.battery_soc;
        let floor = self.battery.floor;
        if soc <= floor {
            self.runtime_fired = true;
            out.push(ev(
                ts,
                EventKind::RuntimeLow,
                "🪫 Battery low on backup".to_string(),
                json!({
                    "soc": soc,
                    "minutes": 0,
                    "draw_w": mean_w.round() as i64,
                    "until_ms": ts,
                    "text": format!("Battery at shutdown level ({soc}%)"),
                }),
            ));
            return;
        }
        if mean_w < RUNTIME_MIN_DRAW_W {
            return;
        }
        // Battery-discharge draw already includes losses: efficiency 1.
        let available_kwh = f64::from(soc - floor) / 100.0 * capacity;
        let minutes_f = available_kwh / (mean_w / 1000.0) * 60.0;
        if minutes_f >= f64::from(self.cfg.outage_runtime_min) {
            return;
        }
        self.runtime_fired = true;
        let minutes = minutes_f.floor() as i64;
        let until_ms = ts + (minutes_f * 60_000.0).round() as i64;
        let text = format!(
            "Battery {soc}% · {} left at {} · until about {}",
            approx_minutes(minutes),
            crate::discord::format_power(mean_w),
            local_hhmm(until_ms)
        );
        out.push(ev(
            ts,
            EventKind::RuntimeLow,
            "🪫 Battery low on backup".to_string(),
            json!({
                "soc": soc,
                "minutes": minutes,
                "draw_w": mean_w.round() as i64,
                "until_ms": until_ms,
                "text": text,
            }),
        ));
    }

    fn check_soc(&mut self, ts: i64, r: &Reading, out: &mut Vec<Event>) {
        let soc = r.battery_soc;
        let Some(armed) = &mut self.soc_armed else {
            // Silent init: thresholds already at or below start disarmed.
            self.soc_armed = Some(self.thresholds.iter().map(|&t| soc > t).collect());
            return;
        };
        for (&t, armed) in self.thresholds.iter().zip(armed.iter_mut()) {
            if *armed && soc <= t {
                *armed = false;
                out.push(ev(
                    ts,
                    EventKind::SocBelow,
                    format!("🔋 Battery at {soc}% (reached {t}% threshold)"),
                    json!({ "threshold": t, "soc": soc }),
                ));
            } else if !*armed && u16::from(soc) >= (u16::from(t) + self.hysteresis).min(100) {
                *armed = true;
                if self.cfg.soc_notify_recovery {
                    out.push(ev(
                        ts,
                        EventKind::SocAbove,
                        format!("🔋 Battery back above {t}% ({soc}%)"),
                        json!({ "threshold": t, "soc": soc }),
                    ));
                }
            }
        }
    }

    fn check_faults(&mut self, ts: i64, r: &Reading, out: &mut Vec<Event>) {
        if !self.cfg.faults {
            return;
        }
        let all = r.fault_codes();
        let Some(confirmed) = self.faults.clone() else {
            self.faults = Some(all);
            return;
        };
        if all == confirmed {
            self.fault_pending = None;
            return;
        }
        let first_seen = match &self.fault_pending {
            Some(p) if p.value == all => p.first_seen_ms,
            _ => {
                self.fault_pending = Some(Pending { value: all.clone(), first_seen_ms: ts });
                ts
            }
        };
        if !self.debounce_elapsed(ts, first_seen) {
            return;
        }
        self.fault_pending = None;
        self.faults = Some(all.clone());
        let new: Vec<String> = all.iter().filter(|c| !confirmed.contains(c)).cloned().collect();
        if !new.is_empty() {
            out.push(ev(
                ts,
                EventKind::FaultSet,
                format!("⚠️ Inverter fault: {}", new.join(", ")),
                json!({ "codes": new, "all": all }),
            ));
        } else if all.is_empty() {
            out.push(ev(
                ts,
                EventKind::FaultCleared,
                "✅ Inverter faults cleared".to_string(),
                json!({ "codes": confirmed }),
            ));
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
        out.push(ev(
            ts,
            EventKind::CommsLost,
            "📡 Lost contact with inverter".to_string(),
            json!({ "since_ms": since_ms }),
        ));
    }

    fn check_comms_restored(&mut self, ts: i64, out: &mut Vec<Event>) {
        if let Some(since) = self.comms_lost_since_ms.take() {
            let outage_s = (ts - since) / 1000;
            out.push(ev(
                ts,
                EventKind::CommsRestored,
                format!("📡 Contact with inverter restored after {}", format_duration(outage_s)),
                json!({ "outage_s": outage_s }),
            ));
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
        assert_eq!(all[1].data["start_ms"], T0 + 100_000);
        assert_eq!(all[1].data["end_ms"], T0 + 8_981_000);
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
        assert_eq!(evs[0].message, "🔋 Battery at 50% (reached 50% threshold)");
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

    fn feed(e: &mut AlertEngine, secs: std::ops::Range<i64>, grid: bool, soc: u8, bits: u64) -> Vec<Event> {
        secs.flat_map(|t| e.on_tick(&tick(t, grid, soc, bits))).collect()
    }

    #[test]
    fn fault_set_and_cleared() {
        let mut e = engine();
        assert!(feed(&mut e, 0..5, true, 80, 0).is_empty());
        assert!(feed(&mut e, 5..9, true, 80, 1 << 16).is_empty());
        let evs = feed(&mut e, 9..10, true, 80, 1 << 16);
        assert_eq!(kinds(&evs), vec![EventKind::FaultSet]);
        assert_eq!(evs[0].message, "⚠️ Inverter fault: F17");
        assert!(feed(&mut e, 10..20, true, 80, 1 << 16).is_empty());
        assert!(feed(&mut e, 20..24, true, 80, 0).is_empty());
        let evs = feed(&mut e, 24..25, true, 80, 0);
        assert_eq!(kinds(&evs), vec![EventKind::FaultCleared]);
        assert_eq!(evs[0].message, "✅ Inverter faults cleared");
        assert_eq!(evs[0].data["codes"], json!(["F17"]));
    }

    #[test]
    fn flickering_fault_is_ignored() {
        let mut e = engine();
        e.on_tick(&tick(0, true, 80, 0));
        let evs: Vec<Event> = (1..=20)
            .flat_map(|t| e.on_tick(&tick(t, true, 80, if t % 2 == 0 { 0 } else { 1 << 16 })))
            .collect();
        assert!(evs.is_empty());
    }

    #[test]
    fn fault_set_lists_only_new_codes() {
        let mut e = engine();
        feed(&mut e, 0..5, true, 80, 1 << 16);
        let evs = feed(&mut e, 5..10, true, 80, (1 << 16) | (1 << 1));
        assert_eq!(evs.len(), 1);
        assert_eq!(evs[0].message, "⚠️ Inverter fault: F02");
        assert_eq!(evs[0].data["all"], json!(["F02", "F17"]));
    }

    #[test]
    fn faults_disabled() {
        let mut cfg = AlertsConfig::default();
        cfg.faults = false;
        let mut e = AlertEngine::new(cfg);
        feed(&mut e, 0..2, true, 80, 0);
        assert!(feed(&mut e, 2..20, true, 80, 1).is_empty());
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

    #[test]
    fn approx_minutes_cases() {
        assert_eq!(approx_minutes(0), "≈ 0 min");
        assert_eq!(approx_minutes(45), "≈ 45 min");
        assert_eq!(approx_minutes(59), "≈ 59 min");
        assert_eq!(approx_minutes(60), "≈ 1 h 0 min");
        assert_eq!(approx_minutes(78), "≈ 1 h 18 min");
        assert_eq!(approx_minutes(-3), "≈ 0 min");
    }

    fn cfg_soc(thresholds: Vec<u8>, h: u8) -> AlertEngine {
        let mut cfg = AlertsConfig::default();
        cfg.soc_thresholds = thresholds;
        cfg.soc_hysteresis = h;
        AlertEngine::new(cfg)
    }

    #[test]
    fn hysteresis_zero_does_not_spam() {
        let mut e = cfg_soc(vec![50], 0);
        feed(&mut e, 0..1, true, 60, 0);
        let evs = feed(&mut e, 1..11, true, 50, 0);
        assert_eq!(kinds(&evs), vec![EventKind::SocBelow]);
    }

    #[test]
    fn threshold_near_100_rearms() {
        let mut e = cfg_soc(vec![98], 5);
        assert!(feed(&mut e, 0..1, true, 100, 0).is_empty());
        assert_eq!(kinds(&feed(&mut e, 1..2, true, 98, 0)), vec![EventKind::SocBelow]);
        assert_eq!(kinds(&feed(&mut e, 2..3, true, 100, 0)), vec![EventKind::SocAbove]);
        assert_eq!(kinds(&feed(&mut e, 3..4, true, 97, 0)), vec![EventKind::SocBelow]);
    }

    #[test]
    fn duplicate_thresholds_fire_once() {
        let mut e = cfg_soc(vec![50, 50], 5);
        feed(&mut e, 0..1, true, 60, 0);
        assert_eq!(kinds(&feed(&mut e, 1..2, true, 40, 0)), vec![EventKind::SocBelow]);
    }

    #[test]
    fn invalid_thresholds_dropped() {
        let mut e = cfg_soc(vec![0, 100, 50], 5);
        feed(&mut e, 0..1, true, 60, 0);
        let evs = feed(&mut e, 1..2, true, 0, 0);
        assert_eq!(kinds(&evs), vec![EventKind::SocBelow]);
        assert_eq!(evs[0].data["threshold"], 50);
    }

    #[test]
    fn gap_restarts_pending_grid_change() {
        let mut e = engine();
        e.on_tick(&tick(-1, true, 80, 0));
        assert!(e.on_tick(&tick(0, false, 80, 0)).is_empty());
        assert!(e.on_tick(&tick(1, false, 80, 0)).is_empty());
        assert!(feed(&mut e, 3600..3604, false, 80, 0).is_empty());
        let evs = feed(&mut e, 3604..3605, false, 80, 0);
        assert_eq!(kinds(&evs), vec![EventKind::GridLost]);
    }

    #[test]
    fn debounce_boundary_with_jitter() {
        let mut e = engine();
        e.on_tick(&tick(0, true, 80, 0));
        let mk = |ms: i64| {
            let mut t = tick(0, false, 80, 0);
            t.ts_ms = T0 + ms;
            t.reading.as_mut().unwrap().ts_ms = T0 + ms;
            t
        };
        assert!(e.on_tick(&mk(1000)).is_empty());
        assert!(e.on_tick(&mk(2000)).is_empty());
        assert!(e.on_tick(&mk(3000)).is_empty());
        assert!(e.on_tick(&mk(4000)).is_empty());
        // 5th down tick at first_seen + 3999 ms: not yet
        assert!(e.on_tick(&mk(4999)).is_empty());
        assert_eq!(kinds(&e.on_tick(&mk(5000))), vec![EventKind::GridLost]);
    }

    #[test]
    fn comms_lost_from_start_then_first_reading_state_is_silent() {
        let mut e = engine();
        let mut all = vec![];
        for t in 0..=61 {
            all.extend(e.on_tick(&fail(t)));
        }
        assert_eq!(kinds(&all), vec![EventKind::CommsLost]);
        let evs = e.on_tick(&tick(62, false, 15, 1 << 16));
        assert_eq!(kinds(&evs), vec![EventKind::CommsRestored]);
        // Only the grid-down-at-startup notice; the first reading's SoC and
        // faults are a baseline, not alerts.
        let later = feed(&mut e, 63..80, false, 15, 1 << 16);
        assert_eq!(kinds(&later), vec![EventKind::GridLost]);
        assert_eq!(later[0].data["restart"], true);
    }

    #[test]
    fn short_failure_from_start_then_reading_is_silent() {
        let mut e = engine();
        for t in 0..30 {
            assert!(e.on_tick(&fail(t)).is_empty());
        }
        assert!(e.on_tick(&tick(30, false, 15, 1 << 16)).is_empty());
    }

    #[test]
    fn comms_uses_failing_since_from_status() {
        let mut e = engine();
        e.on_tick(&tick(0, true, 80, 0));
        let mut lost = vec![];
        for t in 1..=61 {
            let mut f = fail(t);
            f.comms.failing_since_ms = Some(T0 + 1000);
            lost.extend(e.on_tick(&f));
        }
        assert_eq!(lost.len(), 1);
        assert_eq!(lost[0].data["since_ms"], T0 + 1000);
        let evs = e.on_tick(&tick(121, true, 80, 0));
        assert_eq!(evs[0].data["outage_s"], 120);
        assert!(evs[0].message.ends_with("2m"), "{}", evs[0].message);
    }

    #[test]
    fn seeded_outage_start_used_when_grid_down_at_startup() {
        let mut e = AlertEngine::new(AlertsConfig::default()).with_open_outage(Some(T0 - 3_600_000));
        assert!(e.on_tick(&tick(0, false, 80, 0)).is_empty());
        let mut all = vec![];
        for t in 1..10 {
            all.extend(e.on_tick(&tick(t, false, 80, 0)));
        }
        for t in 10..20 {
            all.extend(e.on_tick(&tick(t, true, 80, 0)));
        }
        // The restart notice, then the restore of the seeded outage.
        assert_eq!(kinds(&all), vec![EventKind::GridLost, EventKind::GridRestored]);
        // outage began 3600 s before T0; restore first seen at t=10 s
        assert_eq!(all[1].data["outage_s"], 3610);
        assert_eq!(all[1].data["start_ms"], T0 - 3_600_000);
        assert_eq!(all[1].data["end_ms"], T0 + 10_000);
    }

    #[test]
    fn seed_with_grid_up_at_startup_announces_restore_then_tracks_new_outage() {
        let mut e = AlertEngine::new(AlertsConfig::default()).with_open_outage(Some(T0 - 3_600_000));
        let start: Vec<Event> = (0..5).flat_map(|t| e.on_tick(&tick(t, true, 80, 0))).collect();
        assert_eq!(kinds(&start), vec![EventKind::GridRestored]);
        assert_eq!(start[0].data["restart"], true);
        let mut all = vec![];
        for t in 5..10 {
            all.extend(e.on_tick(&tick(t, false, 80, 0)));
        }
        for t in 10..20 {
            all.extend(e.on_tick(&tick(t, true, 80, 0)));
        }
        assert_eq!(kinds(&all), vec![EventKind::GridLost, EventKind::GridRestored]);
        assert_eq!(all[1].data["outage_s"], 5);
        assert!(all[1].data.get("restart").is_none());
    }

    const LOST_TITLE: &str = RESTART_LOST;
    const RESTORED_TITLE: &str = RESTART_RESTORED;

    fn run(e: &mut AlertEngine, ticks: impl IntoIterator<Item = (i64, bool)>) -> Vec<Event> {
        ticks.into_iter().flat_map(|(t, g)| e.on_tick(&tick(t, g, 55, 0))).collect()
    }

    fn text(e: &Event) -> &str {
        e.data["text"].as_str().unwrap_or_default()
    }

    #[test]
    fn restart_open_outage_grid_down_announces_lost() {
        let mut e = engine().with_open_outage(Some(T0 - 3_600_000));
        let all = run(&mut e, (0..10).map(|t| (t, false)));
        assert_eq!(kinds(&all), vec![EventKind::GridLost]);
        assert_eq!(all[0].message, LOST_TITLE);
        assert_eq!(all[0].data["restart"], true);
        assert_eq!(all[0].data["start_ms"], T0 - 3_600_000);
        assert_eq!(all[0].data["soc"], 55);
        assert!(text(&all[0]).starts_with("Grid still down · out since "), "{}", text(&all[0]));
        assert!(text(&all[0]).contains("· battery 55% · home "), "{}", text(&all[0]));
        // The outage still measures from the seeded start.
        let back = run(&mut e, (10..20).map(|t| (t, true)));
        assert_eq!(back[0].data["start_ms"], T0 - 3_600_000);
    }

    #[test]
    fn restart_no_outage_grid_down_announces_lost() {
        let mut e = engine().with_startup(Startup { last_sample_ms: Some(T0 - 600_000), ..Default::default() });
        let all = run(&mut e, (0..10).map(|t| (t, false)));
        assert_eq!(kinds(&all), vec![EventKind::GridLost]);
        assert_eq!(all[0].message, LOST_TITLE);
        assert_eq!(all[0].data["start_ms"], T0);
        assert_eq!(all[0].data["offline_from_ms"], T0 - 600_000);
        let want = format!("Grid went down while the monitor was offline (after {}) · battery 55%", local_when(T0 - 600_000, T0));
        assert!(text(&all[0]).starts_with(&want), "{}", text(&all[0]));
    }

    #[test]
    fn restart_fresh_db_grid_down() {
        let mut e = engine();
        let all = run(&mut e, (0..10).map(|t| (t, false)));
        assert_eq!(kinds(&all), vec![EventKind::GridLost]);
        assert!(text(&all[0]).starts_with("Grid down at startup · battery 55%"), "{}", text(&all[0]));
    }

    #[test]
    fn restart_open_outage_grid_up_unknown_end() {
        let mut e = engine()
            .with_open_outage(Some(T0 - 3_600_000))
            .with_startup(Startup { last_sample_ms: Some(T0 - 1_200_000), ..Default::default() });
        let all = run(&mut e, (0..10).map(|t| (t, true)));
        assert_eq!(kinds(&all), vec![EventKind::GridRestored]);
        let d = &all[0].data;
        assert_eq!(all[0].message, RESTORED_TITLE);
        assert_eq!(d["restart"], true);
        assert_eq!(d["end_known"], false);
        assert_eq!(d["start_ms"], T0 - 3_600_000);
        assert_eq!(d["end_ms"], T0 - 1_200_000);
        assert_eq!(d["back_by_ms"], T0);
        assert_eq!(d["outage_s"], 3600);
        let want = format!(
            "🕒 Out since {} · back by {} (monitor offline {}–{}, exact time unknown)",
            local_when(T0 - 3_600_000, all[0].ts_ms),
            local_when(T0, all[0].ts_ms),
            local_when(T0 - 1_200_000, all[0].ts_ms),
            local_when(T0, all[0].ts_ms)
        );
        assert_eq!(text(&all[0]), want);
    }

    #[test]
    fn restart_open_outage_grid_up_known_end() {
        let mut e = engine()
            .with_startup(Startup {
                last_sample_ms: Some(T0 - 60_000),
                restored_at_ms: Some(T0 - 1_800_000),
                closed_start_ms: Some(T0 - 3_600_000),
            });
        let all = run(&mut e, (0..10).map(|t| (t, true)));
        assert_eq!(kinds(&all), vec![EventKind::GridRestored]);
        let d = &all[0].data;
        assert_eq!(d["end_known"], true);
        assert_eq!(d["end_ms"], T0 - 1_800_000);
        assert_eq!(d["outage_s"], 1800);
        assert!(text(&all[0]).starts_with("🕒 Out "), "{}", text(&all[0]));
    }

    #[test]
    fn restart_no_outage_grid_up_is_silent() {
        let mut e = engine().with_startup(Startup { last_sample_ms: Some(T0 - 60_000), ..Default::default() });
        assert!(run(&mut e, (0..20).map(|t| (t, true))).is_empty());
    }

    #[test]
    fn startup_flicker_still_announces_once() {
        let mut e = engine().with_open_outage(Some(T0 - 3_600_000));
        let pattern = [true, false, true, true, false, true, true, true, true, true, true, true];
        let all = run(&mut e, pattern.iter().enumerate().map(|(i, &g)| (i as i64, g)));
        assert_eq!(kinds(&all), vec![EventKind::GridRestored]);
        assert_eq!(all[0].data["restart"], true);
    }

    #[test]
    fn stray_up_at_startup_keeps_seeded_start() {
        let mut e = engine().with_open_outage(Some(T0 - 3_600_000)).with_runtime_fired(true);
        let mut ticks = vec![(0, true)];
        ticks.extend((1..20).map(|t| (t, false)));
        let all = run(&mut e, ticks);
        assert_eq!(kinds(&all), vec![EventKind::GridLost]);
        assert_eq!(all[0].message, LOST_TITLE);
        assert_eq!(all[0].data["start_ms"], T0 - 3_600_000);
        let back = run(&mut e, (20..30).map(|t| (t, true)));
        assert_eq!(kinds(&back), vec![EventKind::GridRestored]);
        assert_eq!(back[0].data["start_ms"], T0 - 3_600_000);
        assert_eq!(back[0].data["outage_s"], 3620);
    }

    #[test]
    fn closed_outage_then_grid_down_is_a_new_outage() {
        let mut e = engine().with_startup(Startup {
            last_sample_ms: Some(T0 - 60_000),
            restored_at_ms: Some(T0 - 1_800_000),
            closed_start_ms: Some(T0 - 3_600_000),
        });
        let all = run(&mut e, (0..10).map(|t| (t, false)));
        assert_eq!(kinds(&all), vec![EventKind::GridLost]);
        assert_eq!(all[0].data["start_ms"], T0);
        assert!(text(&all[0]).starts_with("Grid went down while the monitor was offline"), "{}", text(&all[0]));
    }

    #[test]
    fn local_when_adds_date_on_another_day() {
        let a = chrono::Local.with_ymd_and_hms(2026, 11, 16, 23, 50, 0).unwrap().timestamp_millis();
        let b = chrono::Local.with_ymd_and_hms(2026, 11, 17, 0, 20, 0).unwrap().timestamp_millis();
        assert_eq!(local_when(a, b), "16 Nov 23:50");
        assert_eq!(local_when(b, b), "00:20");
    }

    #[test]
    fn grid_lost_event_carries_soc_and_load() {
        let mut e = engine();
        for t in 0..10 {
            e.on_tick(&tick(t, true, 77, 0));
        }
        let mut evs = vec![];
        for t in 10..15 {
            evs.extend(e.on_tick(&tick(t, false, 77, 0)));
        }
        assert_eq!(evs[0].data["soc"], 77);
        assert!(evs[0].data["load_w"].is_number());
    }

    fn otick(t_s: i64, grid: bool, soc: u8, battery_w: i32) -> Tick {
        let mut t = tick(t_s, grid, soc, 0);
        t.reading.as_mut().unwrap().battery_power_w = battery_w;
        t
    }

    #[test]
    fn battery_params_prefer_config_and_register() {
        use crate::config::SystemConfig;
        let mut sys = SystemConfig::default();
        let p = battery_params(&sys, None, None);
        assert_eq!((p.capacity_kwh, p.floor, p.efficiency), (None, 20, 0.92));
        let p = battery_params(&sys, Some(15), Some(9.5));
        assert_eq!((p.capacity_kwh, p.floor), (Some(9.5), 15));
        sys.battery_kwh = Some(10.6);
        assert_eq!(battery_params(&sys, None, Some(9.5)).capacity_kwh, Some(10.6));
        assert_eq!(battery_params(&SystemConfig::default(), None, Some(0.0)).capacity_kwh, None);
        assert_eq!(battery_params(&SystemConfig::default(), None, Some(0.04)).capacity_kwh, None);
        assert_eq!(battery_params(&SystemConfig::default(), None, Some(1.0)).capacity_kwh, Some(1.0));
    }

    #[test]
    fn battery_params_ignore_implausible_register() {
        use crate::config::SystemConfig;
        let sys = SystemConfig { shutdown_soc: 25, ..SystemConfig::default() };
        assert_eq!(battery_params(&sys, Some(90), None).floor, 90);
        assert_eq!(battery_params(&sys, Some(91), None).floor, 25);
        assert_eq!(battery_params(&sys, Some(100), None).floor, 25);
        assert_eq!(battery_params(&sys, Some(0xFFFF), None).floor, 25);
        assert_eq!(battery_params(&sys, Some(0), None).floor, 0);
    }

    fn batt(capacity_kwh: Option<f64>) -> BatteryParams {
        BatteryParams { capacity_kwh, floor: 20, efficiency: 0.92 }
    }

    fn runtime(evs: &[Event]) -> Vec<&Event> {
        evs.iter().filter(|e| e.kind == EventKind::RuntimeLow).collect()
    }

    /// Grid up 0..10, then down from 10 (confirmed down at t=14).
    fn outage(e: &mut AlertEngine, secs: std::ops::Range<i64>, soc: u8, w: i32) -> Vec<Event> {
        secs.flat_map(|t| e.on_tick(&otick(t, t < 10, soc, w))).collect()
    }

    #[test]
    fn runtime_low_once_per_outage() {
        let mut e = engine();
        e.set_battery(batt(Some(11.0)));
        let all = outage(&mut e, 0..400, 25, 1000);
        let rl = runtime(&all);
        assert_eq!(rl.len(), 1, "{all:?}");
        let ev = rl[0];
        assert_eq!(ev.message, "🪫 Battery low on backup");
        // 0.55 kWh at 1 kW = 33 min
        assert_eq!(ev.data["minutes"], 33);
        assert_eq!(ev.data["soc"], 25);
        assert_eq!(ev.data["draw_w"], 1000);
        assert_eq!(ev.data["until_ms"], ev.ts_ms + 33 * 60_000);
        let text = ev.data["text"].as_str().unwrap();
        assert!(text.starts_with("Battery 25% · ≈ 33 min left at 1.00 kW · until about "), "{text}");
        // Grid back, then down again: one more.
        let mut all = vec![];
        for t in 400..410 {
            all.extend(e.on_tick(&otick(t, true, 25, 1000)));
        }
        assert!(runtime(&all).is_empty());
        for t in 410..800 {
            all.extend(e.on_tick(&otick(t, false, 25, 1000)));
        }
        assert_eq!(runtime(&all).len(), 1);
    }

    #[test]
    fn runtime_low_silent_without_capacity() {
        let mut e = engine();
        e.set_battery(batt(None));
        assert!(runtime(&outage(&mut e, 0..400, 25, 1000)).is_empty());
    }

    #[test]
    fn runtime_low_silent_above_threshold() {
        let mut e = engine();
        e.set_battery(batt(Some(11.0)));
        assert!(runtime(&outage(&mut e, 0..400, 90, 1000)).is_empty());
    }

    #[test]
    fn runtime_low_waits_for_data() {
        let mut e = engine();
        e.set_battery(batt(Some(11.0)));
        // Confirmed down at t=14; 59 s of samples by t=73.
        assert!(runtime(&outage(&mut e, 0..74, 25, 1000)).is_empty());
        assert_eq!(runtime(&outage(&mut e, 74..75, 25, 1000)).len(), 1);
    }

    #[test]
    fn runtime_low_silent_when_draw_small_or_disabled() {
        let mut e = engine();
        e.set_battery(batt(Some(11.0)));
        assert!(runtime(&outage(&mut e, 0..400, 25, 15)).is_empty());
        let mut e = AlertEngine::new(AlertsConfig { outage_runtime: false, ..AlertsConfig::default() });
        e.set_battery(batt(Some(11.0)));
        assert!(runtime(&outage(&mut e, 0..400, 25, 1000)).is_empty());
    }

    #[test]
    fn runtime_low_hours_and_charging_counts_as_zero() {
        let mut e = engine();
        e.set_battery(batt(Some(11.0)));
        // 30% of 11 kWh = 3.3 kWh; half the samples charging (count as 0): ~8 h > 60 min.
        let all: Vec<Event> =
            (0..400).flat_map(|t| e.on_tick(&otick(t, t < 10, 50, if t % 2 == 0 { 800 } else { -800 }))).collect();
        assert!(runtime(&all).is_empty());
        let mut e = AlertEngine::new(AlertsConfig { outage_runtime_min: 600, ..AlertsConfig::default() });
        e.set_battery(batt(Some(11.0)));
        let all: Vec<Event> =
            (0..400).flat_map(|t| e.on_tick(&otick(t, t < 10, 50, if t % 2 == 0 { 800 } else { -800 }))).collect();
        let rl = runtime(&all);
        assert_eq!(rl.len(), 1);
        // Fires at t=74: 61 samples, 31 at 800 W -> mean 407 W; 3.3 kWh -> 487 min.
        assert_eq!(rl[0].data["minutes"], 487);
        let text = rl[0].data["text"].as_str().unwrap();
        assert!(text.contains("≈ 8 h 7 min left at 407 W"), "{text}");
    }

    #[test]
    fn runtime_low_at_floor_reports_shutdown_level() {
        let mut e = engine();
        e.set_battery(batt(Some(11.0)));
        let rl_all = outage(&mut e, 0..400, 20, 0);
        let rl = runtime(&rl_all);
        assert_eq!(rl.len(), 1);
        assert_eq!(rl[0].data["minutes"], 0);
        assert!(rl[0].data["text"].as_str().unwrap().contains("Battery at shutdown level"));
    }

    #[test]
    fn seeded_runtime_fired_suppresses_repeat_while_grid_down() {
        let mut e = AlertEngine::new(AlertsConfig::default())
            .with_open_outage(Some(T0 - 3_600_000))
            .with_runtime_fired(true);
        e.set_battery(batt(Some(11.0)));
        let all: Vec<Event> = (0..400).flat_map(|t| e.on_tick(&otick(t, false, 25, 1000))).collect();
        assert!(runtime(&all).is_empty(), "{all:?}");
    }

    #[test]
    fn seeded_runtime_fired_does_not_cover_a_new_outage() {
        let mut e = AlertEngine::new(AlertsConfig::default())
            .with_open_outage(Some(T0 - 3_600_000))
            .with_runtime_fired(true);
        e.set_battery(batt(Some(11.0)));
        // Grid back at start-up: the seed is dropped; a new outage alerts.
        let all = outage(&mut e, 0..400, 25, 1000);
        assert_eq!(runtime(&all).len(), 1, "{all:?}");
    }

    #[test]
    fn unseeded_restart_during_outage_alerts() {
        let mut e = AlertEngine::new(AlertsConfig::default()).with_open_outage(Some(T0 - 3_600_000));
        e.set_battery(batt(Some(11.0)));
        let all: Vec<Event> = (0..400).flat_map(|t| e.on_tick(&otick(t, false, 25, 1000))).collect();
        assert_eq!(runtime(&all).len(), 1);
    }

    #[test]
    fn local_hhmm_shape() {
        let s = local_hhmm(T0);
        assert_eq!(s.len(), 5, "{s}");
        assert_eq!(&s[2..3], ":");
    }
}

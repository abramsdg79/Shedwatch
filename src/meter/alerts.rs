//! When to warn the owner that the prepaid meter needs a top-up.

use chrono::{DateTime, Local, NaiveTime, TimeZone};
use serde_json::json;

use crate::alerts::local_when;
use crate::event::{Event, EventKind};
use crate::meter::forecast::{Estimate, Forecast};
use crate::meter::{AlertState, MeterSettings, Stage};
use crate::outlook::fmt_kwh;

pub struct AlertInput<'a> {
    pub estimate: Option<&'a Estimate>,
    pub forecast: Option<&'a Forecast>,
    pub settings: &'a MeterSettings,
    /// The newest meter entry's id: a new one re-arms the alerts.
    pub latest_entry: Option<i64>,
    /// kWh on bought but not yet loaded vouchers.
    pub in_hand_kwh: f64,
    pub now_ms: i64,
    /// Local time of day for the daily warnings and reminders.
    pub summary_at: NaiveTime,
}

/// The daily notice while there is an estimate but no rates to forecast from
/// and no floor set to check it against.
pub const NO_FORECAST_TEXT: &str =
    "Shedwatch can't forecast the meter yet — not enough history. Log readings to keep it checked.";

/// The daily notice when the latest reading is `days` old, or there is none.
pub fn no_reading_text(days: Option<i64>) -> String {
    let since = match days {
        Some(n) => format!("for {n} days"),
        None => "yet".to_string(),
    };
    format!("No meter reading {since} — log one so Shedwatch can keep warning you before the floor.")
}

/// The daily check is due: at or after the summary time, nothing sent today.
fn due(prev: &AlertState, now: &DateTime<Local>, summary_at: NaiveTime) -> bool {
    now.time() >= summary_at && prev.last_sent_day != Some(now.date_naive())
}

fn event(kind: EventKind, text: String, now_ms: i64) -> Event {
    let message = match text.find(". ") {
        Some(n) => text[..=n].to_string(),
        None => text.clone(),
    };
    Event { id: None, ts_ms: now_ms, kind, message, data: json!({ "text": text }) }
}

/// A notice that the meter can't be checked fully, sent at most once a day at
/// or after the summary time. Only the day it was sent is recorded: the stage
/// and what was sent are kept, so the alerts carry on where they were.
pub fn notice(prev: &AlertState, text: &str, now_ms: i64, summary_at: NaiveTime) -> Option<(AlertState, Event)> {
    let now = Local.timestamp_millis_opt(now_ms).earliest()?;
    if !due(prev, &now, summary_at) {
        return None;
    }
    let next = AlertState { last_sent_day: Some(now.date_naive()), ..prev.clone() };
    Some((next, event(EventKind::MeterReminder, text.to_string(), now_ms)))
}

/// The alerts `step` sends.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Alert {
    Low,
    Reminder,
    BelowFloor,
    Ok,
}

impl Alert {
    fn kind(self) -> EventKind {
        match self {
            Alert::Low => EventKind::MeterLow,
            Alert::Reminder => EventKind::MeterReminder,
            Alert::BelowFloor => EventKind::MeterBelowFloor,
            Alert::Ok => EventKind::MeterOk,
        }
    }
}

/// Advance the alert state and decide on at most one event.
pub fn step(prev: &AlertState, i: &AlertInput) -> (AlertState, Option<Event>) {
    let (Some(e), Some(f)) = (i.estimate, i.forecast) else {
        return (AlertState::default(), None);
    };
    if !i.settings.enabled {
        return (AlertState::default(), None);
    }
    let Some(now) = Local.timestamp_millis_opt(i.now_ms).earliest() else {
        return (prev.clone(), None);
    };
    let today = now.date_naive();
    let s = i.settings;

    let target = if e.low <= f.floor_kwh {
        Stage::BelowFloor
    } else if f.pess_days <= s.remind_days {
        Stage::Reminding
    } else if f.typical_days <= s.warn_days {
        Stage::Warned
    } else {
        Stage::Quiet
    };
    // Below the floor is never clear, even with no use to forecast from.
    let clear = target != Stage::BelowFloor
        && f.typical_days > s.warn_days + 1.0
        && f.pess_days > s.remind_days + 1.0;
    let new_entry = i.latest_entry != prev.armed_entry;
    let stage = if clear {
        Stage::Quiet
    } else if new_entry {
        target.max(if prev.stage > Stage::Quiet { Stage::Warned } else { Stage::Quiet })
    } else {
        prev.stage.max(target)
    };

    // An entry re-arms: what was sent counts only up to the new stage, so a
    // fresh fall below the floor after a small top-up is sent at once.
    let sent = if new_entry { prev.sent.min(stage) } else { prev.sent };

    let kind = if stage == Stage::BelowFloor && sent < Stage::BelowFloor {
        Some(Alert::BelowFloor)
    } else {
        let daily = if due(prev, &now, i.summary_at) {
            match stage {
                Stage::Reminding => Some(Alert::Reminder),
                Stage::BelowFloor => Some(Alert::BelowFloor),
                Stage::Warned if sent < Stage::Warned => Some(Alert::Low),
                _ => None,
            }
        } else {
            None
        };
        // The checks run in order and the first that gives an event wins: a due
        // summary with nothing to say does not swallow the OK.
        daily.or_else(|| (clear && new_entry && prev.stage > Stage::Quiet).then_some(Alert::Ok))
    };

    let mut next = AlertState {
        stage,
        sent,
        last_sent_day: prev.last_sent_day,
        armed_entry: i.latest_entry,
    };
    if kind.is_some() {
        next.sent = sent.max(stage);
        next.last_sent_day = Some(today);
    }
    if stage == Stage::Quiet {
        next.sent = Stage::Quiet;
    }
    let event = kind.map(|k| event(k.kind(), alert_text(k, e, f, i.in_hand_kwh, i.now_ms), i.now_ms));
    (next, event)
}

/// Days to the floor, or `None` when it is never reached. Already past it is 0.
fn finite_days(d: f64) -> Option<f64> {
    if d == f64::INFINITY { None } else { Some(d.max(0.0)) }
}

/// Local time of `at_ms`, or `None` when it is never (an infinite wait).
fn when(at_ms: i64, days: f64, now_ms: i64) -> Option<String> {
    finite_days(days).filter(|_| at_ms != i64::MAX).map(|_| local_when(at_ms, now_ms))
}

fn alert_text(k: Alert, e: &Estimate, f: &Forecast, in_hand_kwh: f64, now_ms: i64) -> String {
    let mid = fmt_kwh(e.mid);
    let floor = fmt_kwh(f.floor_kwh);
    let action = |default: &str| {
        if in_hand_kwh > 0.0 {
            format!("Load the voucher you already have ({} kWh).", fmt_kwh(in_hand_kwh))
        } else {
            default.to_string()
        }
    };
    let typical = finite_days(f.typical_days);
    let pess = finite_days(f.pess_days);
    match k {
        Alert::Low => {
            let reach = match (
                when(f.pess_at_ms, f.pess_days, now_ms),
                when(f.typical_at_ms, f.typical_days, now_ms),
            ) {
                (Some(p), Some(t)) => format!("Expected to reach the {floor} kWh floor between {p} and {t}."),
                (Some(p), None) => format!("Expected to reach the {floor} kWh floor by {p} at the earliest."),
                (None, _) => format!("Not expected to reach the {floor} kWh floor at current use."),
            };
            let mut t = format!(
                "Prepaid meter: about {mid} kWh left (range {}–{}). {reach} {}",
                fmt_kwh(e.low),
                fmt_kwh(e.high),
                action("Time to top up.")
            );
            if f.floor_default {
                t.push_str(" (floor is the default: 3 days of worst-case use)");
            }
            t
        }
        Alert::Reminder => {
            // Rounded outward, as in `summary_line`: the worst case down, typical up.
            let range = match (pess, typical) {
                (Some(p), Some(t)) => format!("{:.0}–{:.0} days", p.floor(), t.ceil()),
                (Some(p), None) => format!("at least {:.0} days", p.floor()),
                (None, _) => "many days".to_string(),
            };
            format!(
                "Reminder: prepaid meter about {mid} kWh left, {range} to the {floor} kWh floor. {}",
                action("Time to top up.")
            )
        }
        Alert::BelowFloor => {
            format!("Prepaid meter below the {floor} kWh floor: about {mid} kWh left. {}", action("Top up now."))
        }
        Alert::Ok => match typical {
            Some(t) => format!("Prepaid meter back above the warning level: about {mid} kWh, {t:.0} days to the floor."),
            None => format!(
                "Prepaid meter back above the warning level: about {mid} kWh, not expected to reach the floor at current use."
            ),
        },
    }
}

/// The daily summary's meter line, e.g. "Prepaid meter: ~150 kWh, ~4–7 days to floor".
pub fn summary_line(e: Option<&Estimate>, f: Option<&Forecast>) -> Option<String> {
    let (e, f) = (e?, f?);
    let days = match (finite_days(f.pess_days), finite_days(f.typical_days)) {
        (Some(p), Some(t)) => format!("~{:.0}–{:.0} days to floor", p.floor(), t.ceil()),
        (Some(p), None) => format!("~{:.0}+ days to floor", p.floor()),
        (None, _) => "not expected to reach the floor".to_string(),
    };
    Some(format!("Prepaid meter: ~{} kWh, {days}", fmt_kwh(e.mid)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::event::EventKind;
    use crate::meter::forecast::{Estimate, Forecast};
    use crate::meter::{AlertState, MeterSettings, Stage};
    use chrono::{Local, NaiveDate, NaiveTime, TimeZone};

    /// Unix ms of a local wall-clock time in January 2026 (no DST change anywhere).
    fn ms(day: u32, hhmm: &str) -> i64 {
        let t = NaiveTime::parse_from_str(hhmm, "%H:%M").unwrap();
        let dt = NaiveDate::from_ymd_opt(2026, 1, day).unwrap().and_time(t);
        Local.from_local_datetime(&dt).earliest().unwrap().timestamp_millis()
    }

    fn date(day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(2026, 1, day).unwrap()
    }

    struct Case {
        est: Estimate,
        fc: Forecast,
        settings: MeterSettings,
        latest_entry: Option<i64>,
        in_hand_kwh: f64,
        now_ms: i64,
    }

    impl Case {
        fn on_day(mut self, day: u32, hhmm: &str) -> Case {
            self.now_ms = ms(day, hhmm);
            self
        }
        fn run(&self, prev: &AlertState) -> (AlertState, Option<Event>) {
            let i = AlertInput {
                estimate: Some(&self.est),
                forecast: Some(&self.fc),
                settings: &self.settings,
                latest_entry: self.latest_entry,
                in_hand_kwh: self.in_hand_kwh,
                now_ms: self.now_ms,
                summary_at: NaiveTime::from_hms_opt(7, 0, 0).unwrap(),
            };
            step(prev, &i)
        }
    }

    /// Floor 105, warn 7, remind 3, summary 07:00, on 1 Jan.
    fn inp(mid: f64, low: f64, typical_days: f64, pess_days: f64, latest_entry: Option<i64>, hhmm: &str) -> Case {
        let now_ms = ms(1, hhmm);
        let day = 86_400_000.0;
        let at = |d: f64| now_ms.saturating_add((d.max(0.0) * day) as i64);
        Case {
            est: Estimate { ts_ms: now_ms, mid, low, high: mid + 5.0, stale_since_ms: None },
            fc: Forecast {
                floor_kwh: 105.0,
                floor_default: false,
                typical_days,
                pess_days,
                typical_at_ms: at(typical_days),
                pess_at_ms: at(pess_days),
            },
            settings: MeterSettings { enabled: true, floor_kwh: Some(105.0), warn_days: 7.0, remind_days: 3.0 },
            latest_entry,
            in_hand_kwh: 0.0,
            now_ms,
        }
    }

    fn kind(e: &Option<Event>) -> Option<EventKind> {
        e.as_ref().map(|e| e.kind)
    }

    fn text(e: &Option<Event>) -> String {
        e.as_ref().unwrap().data["text"].as_str().unwrap().to_string()
    }

    fn state(stage: Stage, sent: Stage, last_day: u32, armed: i64) -> AlertState {
        AlertState { stage, sent, last_sent_day: Some(date(last_day)), armed_entry: Some(armed) }
    }

    #[test]
    fn warning_waits_for_summary_time() {
        let (s1, e1) = inp(150.0, 140.0, 6.0, 4.0, Some(1), "03:00").run(&AlertState::default());
        assert_eq!(s1.stage, Stage::Warned);
        assert_eq!(kind(&e1), None);
        let (s2, e2) = inp(150.0, 140.0, 6.0, 4.0, Some(1), "07:00").run(&s1);
        assert_eq!(kind(&e2), Some(EventKind::MeterLow));
        assert_eq!(s2.sent, Stage::Warned);
        assert_eq!(s2.last_sent_day, Some(date(1)));
        let t = text(&e2);
        assert!(t.starts_with("Prepaid meter: about 150 kWh left (range 140–155). Expected to reach the 105 kWh floor between "), "{t}");
        assert!(t.ends_with(". Time to top up."), "{t}");
        assert_eq!(e2.as_ref().unwrap().message, "Prepaid meter: about 150 kWh left (range 140–155).");
        let (_, e3) = inp(150.0, 140.0, 6.0, 4.0, Some(1), "07:01").run(&s2);
        assert_eq!(kind(&e3), None);
    }

    #[test]
    fn reminders_daily() {
        let c = inp(130.0, 120.0, 5.0, 2.5, Some(1), "07:00");
        let (s1, e1) = c.run(&AlertState::default());
        assert_eq!(s1.stage, Stage::Reminding);
        assert_eq!(kind(&e1), Some(EventKind::MeterReminder));
        assert_eq!(
            text(&e1),
            "Reminder: prepaid meter about 130 kWh left, 2–5 days to the 105 kWh floor. Time to top up."
        );
        // Rounded outward: the worst case down, the typical up.
        let (_, e) = inp(130.0, 120.0, 4.2, 2.9, Some(1), "07:00").run(&AlertState::default());
        assert!(text(&e).contains(", 2–5 days to the"), "{}", text(&e));
        let (s2, e2) = inp(130.0, 120.0, 5.0, 2.5, Some(1), "12:00").run(&s1);
        assert_eq!(kind(&e2), None);
        let (_, e3) = inp(130.0, 120.0, 5.0, 2.5, Some(1), "07:00").on_day(2, "07:00").run(&s2);
        assert_eq!(kind(&e3), Some(EventKind::MeterReminder));
    }

    #[test]
    fn below_floor_immediate() {
        let (s1, e1) = inp(110.0, 100.0, 1.0, -1.0, Some(1), "03:00").run(&AlertState::default());
        assert_eq!(s1.stage, Stage::BelowFloor);
        assert_eq!(kind(&e1), Some(EventKind::MeterBelowFloor));
        assert_eq!(text(&e1), "Prepaid meter below the 105 kWh floor: about 110 kWh left. Top up now.");
        let (s2, e2) = inp(110.0, 100.0, 1.0, -1.0, Some(1), "07:00").run(&s1);
        assert_eq!(kind(&e2), None);
        let (_, e3) = inp(110.0, 100.0, 1.0, -1.0, Some(1), "07:00").on_day(2, "07:00").run(&s2);
        assert_eq!(kind(&e3), Some(EventKind::MeterBelowFloor));
    }

    #[test]
    fn small_topup_no_resend() {
        let prev = state(Stage::Reminding, Stage::Reminding, 1, 1);
        let (s1, e1) = inp(150.0, 140.0, 6.0, 3.5, Some(2), "06:00").on_day(2, "06:00").run(&prev);
        assert_eq!(s1.stage, Stage::Warned);
        assert_eq!(kind(&e1), None);
        let (s2, e2) = inp(150.0, 140.0, 6.0, 3.5, Some(2), "07:00").on_day(2, "07:00").run(&s1);
        assert_eq!(s2.stage, Stage::Warned);
        assert_eq!(kind(&e2), None);
    }

    #[test]
    fn clear_after_entry_sends_ok() {
        let prev = state(Stage::Reminding, Stage::Reminding, 1, 1);
        // Already sent today: only the OK branch can fire.
        let (s1, e1) = inp(400.0, 380.0, 15.0, 9.0, Some(2), "12:00").run(&prev);
        assert_eq!(s1.stage, Stage::Quiet);
        assert_eq!(s1.sent, Stage::Quiet);
        assert_eq!(kind(&e1), Some(EventKind::MeterOk));
        assert_eq!(text(&e1), "Prepaid meter back above the warning level: about 400 kWh, 15 days to the floor.");
        // After the summary time on a new day (the daily check is due but has
        // nothing to send), the OK still goes out: the first event wins.
        let (s2, e2) = inp(400.0, 380.0, 15.0, 9.0, Some(2), "08:00").on_day(2, "08:00").run(&prev);
        assert_eq!(s2.stage, Stage::Quiet);
        assert_eq!(kind(&e2), Some(EventKind::MeterOk));
        // And only once.
        let (_, e3) = inp(400.0, 380.0, 15.0, 9.0, Some(2), "09:00").on_day(2, "09:00").run(&s2);
        assert_eq!(kind(&e3), None);
    }

    #[test]
    fn below_floor_after_small_topup_is_immediate() {
        let (s1, e1) = inp(110.0, 100.0, 1.0, -1.0, Some(1), "03:00").run(&AlertState::default());
        assert_eq!(kind(&e1), Some(EventKind::MeterBelowFloor));
        // A small top-up: not clear, stage Reminding, nothing sent.
        let (s2, e2) = inp(150.0, 140.0, 5.0, 2.5, Some(2), "10:00").run(&s1);
        assert_eq!(s2.stage, Stage::Reminding);
        assert_eq!(s2.sent, Stage::Reminding);
        assert_eq!(kind(&e2), None);
        // Falls below the floor again the same day: sent at once.
        let (s3, e3) = inp(110.0, 100.0, 1.0, -1.0, Some(2), "15:00").run(&s2);
        assert_eq!(s3.stage, Stage::BelowFloor);
        assert_eq!(kind(&e3), Some(EventKind::MeterBelowFloor));
    }

    #[test]
    fn below_floor_never_clears_even_with_infinite_days() {
        // low exactly on the floor with no worst-case use: both waits are +INF,
        // which alone would count as clear.
        let prev = state(Stage::Reminding, Stage::Reminding, 1, 1);
        let (s, e) = inp(110.0, 105.0, f64::INFINITY, f64::INFINITY, Some(2), "12:00").run(&prev);
        assert_eq!(s.stage, Stage::BelowFloor);
        assert_eq!(kind(&e), Some(EventKind::MeterBelowFloor));
    }

    #[test]
    fn hysteresis_holds_without_entry() {
        let prev = state(Stage::Warned, Stage::Warned, 1, 1);
        let (s, e) = inp(160.0, 150.0, 7.5, 5.0, Some(1), "12:00").on_day(2, "12:00").run(&prev);
        assert_eq!(s.stage, Stage::Warned);
        assert_eq!(kind(&e), None);
    }

    #[test]
    fn restart_does_not_resend() {
        let c = inp(150.0, 140.0, 6.0, 4.0, Some(1), "07:00");
        let (s1, e1) = c.run(&AlertState::default());
        assert_eq!(kind(&e1), Some(EventKind::MeterLow));
        let (s2, e2) = c.run(&s1);
        assert_eq!(kind(&e2), None);
        assert_eq!(s2, s1);
    }

    #[test]
    fn disabled_is_silent_and_resets() {
        let prev = state(Stage::Reminding, Stage::Reminding, 1, 1);
        let mut c = inp(110.0, 100.0, 1.0, -1.0, Some(1), "07:00").on_day(2, "07:00");
        c.settings.enabled = false;
        let (s, e) = c.run(&prev);
        assert_eq!(s, AlertState::default());
        assert_eq!(kind(&e), None);
    }

    #[test]
    fn no_forecast_is_silent_and_resets() {
        let prev = state(Stage::Reminding, Stage::Reminding, 1, 1);
        let c = inp(110.0, 100.0, 1.0, -1.0, Some(1), "07:00");
        let i = AlertInput {
            estimate: Some(&c.est),
            forecast: None,
            settings: &c.settings,
            latest_entry: c.latest_entry,
            in_hand_kwh: 0.0,
            now_ms: c.now_ms,
            summary_at: NaiveTime::from_hms_opt(7, 0, 0).unwrap(),
        };
        let (s, e) = step(&prev, &i);
        assert_eq!(s, AlertState::default());
        assert_eq!(kind(&e), None);
    }

    #[test]
    fn in_hand_voucher_changes_alert_text() {
        let mut c = inp(130.0, 120.0, 5.0, 2.5, Some(1), "07:00");
        c.in_hand_kwh = 370.0;
        let (_, e) = c.run(&AlertState::default());
        let t = text(&e);
        assert!(t.contains("Load the voucher you already have (370 kWh)"), "{t}");
        assert!(!t.contains("Time to top up"), "{t}");

        let mut c = inp(110.0, 100.0, 1.0, -1.0, Some(1), "03:00");
        c.in_hand_kwh = 370.0;
        let (_, e) = c.run(&AlertState::default());
        assert_eq!(
            text(&e),
            "Prepaid meter below the 105 kWh floor: about 110 kWh left. Load the voucher you already have (370 kWh)."
        );
    }

    #[test]
    fn default_floor_note_on_low_warning() {
        let mut c = inp(150.0, 140.0, 6.0, 4.0, Some(1), "07:00");
        c.fc.floor_default = true;
        let (_, e) = c.run(&AlertState::default());
        assert!(text(&e).ends_with("Time to top up. (floor is the default: 3 days of worst-case use)"), "{}", text(&e));
    }

    #[test]
    fn infinite_days_never_panic_or_print_inf() {
        // No typical use: the typical wait is infinite and its time i64::MAX.
        let prev = AlertState { stage: Stage::Warned, sent: Stage::Quiet, last_sent_day: None, armed_entry: Some(1) };
        let c = inp(150.0, 140.0, f64::INFINITY, 3.8, Some(1), "07:00");
        assert_eq!(c.fc.typical_at_ms, i64::MAX);
        let (s, e) = c.run(&prev);
        assert_eq!(s.stage, Stage::Warned);
        assert_eq!(kind(&e), Some(EventKind::MeterLow));
        let t = text(&e);
        assert!(!t.contains("inf") && !t.contains("--:--"), "{t}");
        assert!(t.contains("by ") && t.contains(" at the earliest."), "{t}");

        // No use at all: both infinite, nothing to warn about, stays quiet.
        let (s, e) = inp(150.0, 140.0, f64::INFINITY, f64::INFINITY, Some(1), "07:00").run(&AlertState::default());
        assert_eq!(s.stage, Stage::Quiet);
        assert_eq!(kind(&e), None);

        // A clear with infinite typical days still reads well.
        let prev = state(Stage::Warned, Stage::Warned, 1, 1);
        let (_, e) = inp(400.0, 380.0, f64::INFINITY, f64::INFINITY, Some(2), "12:00").run(&prev);
        assert_eq!(
            text(&e),
            "Prepaid meter back above the warning level: about 400 kWh, not expected to reach the floor at current use."
        );
    }

    #[test]
    fn notice_once_a_day_after_summary_time() {
        let prev = state(Stage::Reminding, Stage::Reminding, 1, 1);
        let t = no_reading_text(Some(42));
        assert_eq!(t, "No meter reading for 42 days — log one so Shedwatch can keep warning you before the floor.");
        assert_eq!(
            no_reading_text(None),
            "No meter reading yet — log one so Shedwatch can keep warning you before the floor."
        );
        // Before the summary time, and on a day one was already sent: nothing.
        assert!(notice(&prev, &t, ms(2, "06:59"), NaiveTime::from_hms_opt(7, 0, 0).unwrap()).is_none());
        assert!(notice(&prev, &t, ms(1, "08:00"), NaiveTime::from_hms_opt(7, 0, 0).unwrap()).is_none());
        let (next, ev) = notice(&prev, &t, ms(2, "07:00"), NaiveTime::from_hms_opt(7, 0, 0).unwrap()).unwrap();
        assert_eq!(ev.kind, EventKind::MeterReminder);
        assert_eq!(ev.message, t);
        assert_eq!(ev.data["text"], t);
        // Only the day is recorded: the stage and what was sent are kept.
        assert_eq!(next, AlertState { last_sent_day: Some(date(2)), ..prev.clone() });
        assert!(notice(&next, &t, ms(2, "12:00"), NaiveTime::from_hms_opt(7, 0, 0).unwrap()).is_none());
        assert_eq!(
            NO_FORECAST_TEXT,
            "Shedwatch can't forecast the meter yet — not enough history. Log readings to keep it checked."
        );
    }

    #[test]
    fn summary_line_rounds_outward() {
        let c = inp(150.0, 140.0, 6.2, 4.7, Some(1), "07:00");
        assert_eq!(
            summary_line(Some(&c.est), Some(&c.fc)).unwrap(),
            "Prepaid meter: ~150 kWh, ~4–7 days to floor"
        );
        let c = inp(150.0, 140.0, f64::INFINITY, 4.7, Some(1), "07:00");
        assert_eq!(summary_line(Some(&c.est), Some(&c.fc)).unwrap(), "Prepaid meter: ~150 kWh, ~4+ days to floor");
        let c = inp(150.0, 140.0, f64::INFINITY, f64::INFINITY, Some(1), "07:00");
        assert_eq!(
            summary_line(Some(&c.est), Some(&c.fc)).unwrap(),
            "Prepaid meter: ~150 kWh, not expected to reach the floor"
        );
        let c = inp(100.0, 90.0, -1.0, -2.0, Some(1), "07:00");
        assert_eq!(summary_line(Some(&c.est), Some(&c.fc)).unwrap(), "Prepaid meter: ~100 kWh, ~0–0 days to floor");
        assert_eq!(summary_line(None, Some(&c.fc)), None);
        assert_eq!(summary_line(Some(&c.est), None), None);
    }
}

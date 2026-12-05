//! Prepaid electricity meter tracking: types and tuning constants.

pub mod alerts;
pub mod forecast;
pub mod ledger;
pub mod photos;
pub mod service;
pub mod vouchers;

use serde::{Deserialize, Serialize};

/// A gap between samples longer than this (seconds) is not counted as continuous.
pub const GAP_S: i64 = 300;
pub const TOL_KWH: f64 = 2.0;
pub const TOL_FRAC: f64 = 0.05;
pub const TOPUP_KWH: f64 = 10.0;
pub const TOPUP_FRAC: f64 = 0.10;
pub const FACTOR_MIN_IMPORT_KWH: f64 = 20.0;
pub const FACTOR_PAIRS: usize = 5;
pub const BYPASS_RATIO: f64 = 1.05;
pub const BYPASS_COUNT: usize = 3;
pub const UNDER_RATIO: f64 = 0.95;
pub const TYPICAL_DAYS: usize = 14;
pub const WORST_DAYS: usize = 30;
pub const MIN_HISTORY_DAYS: usize = 3;
pub const FLOOR_DAYS: f64 = 3.0;
pub const FLOOR_ROUND_KWH: f64 = 5.0;
pub const DOUBLE_SERVICE: f64 = 1.8;
pub const TARIFF_TOL: f64 = 0.03;
/// With no reading for longer than this many days, a daily notice asks for one.
pub const STALE_ANCHOR_DAYS: i64 = 30;
pub const PHOTO_MAX_BYTES: usize = 3 * 1024 * 1024;
/// Browser-side photo downscale (long edge, pixels).
pub const PHOTO_LONG_EDGE: u32 = 2400;
/// Browser-side: EXIF timestamps older than this many days are not trusted.
pub const EXIF_MAX_AGE_DAYS: u32 = 7;

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EntryKind {
    Topup,
    Reading,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Label {
    Match,
    Discrepancy,
    UnrecordedTopup,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Entry {
    pub id: i64,
    pub ts_ms: i64,
    pub kind: EntryKind,
    pub balance_kwh: Option<f64>,
    pub loaded_kwh: Option<f64>,
    pub amount_rand: Option<f64>,
    pub voucher_id: Option<i64>,
    pub photo: Option<String>,
    pub note: Option<String>,
    /// Only an Admin override: `UnrecordedTopup` or `Discrepancy`.
    pub label: Option<Label>,
    pub created_ms: i64,
    /// `"admin"`, `"user"` or `"open"`.
    pub role: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct NewEntry {
    pub ts_ms: i64,
    pub kind: EntryKind,
    pub balance_kwh: Option<f64>,
    pub loaded_kwh: Option<f64>,
    pub amount_rand: Option<f64>,
    pub voucher_id: Option<i64>,
    pub photo: Option<String>,
    pub note: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Voucher {
    pub id: i64,
    pub purchased_ms: i64,
    pub vendor: Option<String>,
    pub amount_rand: Option<f64>,
    pub kwh: Option<f64>,
    pub service_rand: Option<f64>,
    pub other_rand: Option<f64>,
    pub token: Option<String>,
    pub photo: Option<String>,
    pub note: Option<String>,
    pub created_ms: i64,
    pub role: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct NewVoucher {
    pub purchased_ms: i64,
    pub vendor: Option<String>,
    pub amount_rand: Option<f64>,
    pub kwh: Option<f64>,
    pub service_rand: Option<f64>,
    pub other_rand: Option<f64>,
    pub token: Option<String>,
    pub photo: Option<String>,
    pub note: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MeterSettings {
    pub enabled: bool,
    /// `None` means the default floor.
    pub floor_kwh: Option<f64>,
    pub warn_days: f64,
    pub remind_days: f64,
}

impl Default for MeterSettings {
    fn default() -> Self {
        MeterSettings { enabled: true, floor_kwh: None, warn_days: 7.0, remind_days: 3.0 }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Stage {
    Quiet,
    Warned,
    Reminding,
    BelowFloor,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AlertState {
    pub stage: Stage,
    pub sent: Stage,
    pub last_sent_day: Option<chrono::NaiveDate>,
    pub armed_entry: Option<i64>,
}

impl Default for AlertState {
    fn default() -> Self {
        AlertState { stage: Stage::Quiet, sent: Stage::Quiet, last_sent_day: None, armed_entry: None }
    }
}

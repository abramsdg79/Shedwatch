use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EventKind {
    GridLost,
    GridRestored,
    SocBelow,
    SocAbove,
    FaultSet,
    FaultCleared,
    CommsLost,
    CommsRestored,
    RuntimeLow,
    BackupShort,
    DailySummary,
    MeterLow,
    MeterReminder,
    MeterBelowFloor,
    MeterOk,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Event {
    pub id: Option<i64>,
    pub ts_ms: i64,
    pub kind: EventKind,
    pub message: String,
    pub data: serde_json::Value,
}

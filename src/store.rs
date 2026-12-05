use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex};

use anyhow::{Context, anyhow};
use rusqlite::{Connection, OptionalExtension, Row, params};

use crate::aggregate::Sample;
use crate::auth::Role;
use crate::event::{Event, EventKind};
use crate::meter::{
    AlertState, Entry, EntryKind, Label, MeterSettings, NewEntry, NewVoucher, Voucher,
};

const SAMPLE_SECS: i64 = 30;
const SCHEMA_VERSION: i64 = 8;

/// Grid voltage below this is a sag, above `SWELL_V` a swell (230 V ± 10%, NRS 048).
pub const SAG_V: f32 = 207.0;
pub const SWELL_V: f32 = 253.0;
/// Sags and swells listed per range (the most recent kept); one more is
/// returned so the UI can tell "exactly 200" from "more than 200".
const MAX_EVENTS: usize = 200;

#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize)]
pub struct MinMax {
    pub min: f32,
    pub max: f32,
}

/// Extremes over a range of samples; a field is `None` when no sample has it.
#[derive(Clone, Debug, Default, PartialEq, serde::Serialize)]
pub struct Health {
    pub battery_v: Option<MinMax>,
    pub battery_temp_c: Option<MinMax>,
    pub dc_temp_c: Option<MinMax>,
    pub radiator_temp_c: Option<MinMax>,
    /// Grid-connected samples only.
    pub grid_v: Option<MinMax>,
    pub grid_hz: Option<MinMax>,
    /// (sample ts, grid_v_min) for samples dipping below `SAG_V`, oldest
    /// first: the most recent 201 at most (201 means more than 200).
    pub sags: Vec<(i64, f32)>,
    /// (sample ts, grid_v_max) for samples rising above `SWELL_V`, as `sags`.
    pub swells: Vec<(i64, f32)>,
    /// Every fault bit seen in the range.
    pub fault_bits: u64,
    /// Grid-connected samples in the range.
    pub connected_samples: i64,
    /// Of those, samples with grid extremes (stored after migration 2); sags
    /// and swells can only be seen in these.
    pub extremes_samples: i64,
    /// The first sample in the range with grid extremes.
    pub extremes_since: Option<i64>,
}

#[derive(Clone)]
pub struct Store {
    conn: Arc<Mutex<Connection>>,
}

const MIGRATION_1: &str = "
CREATE TABLE samples (
    ts INTEGER PRIMARY KEY,
    n INTEGER NOT NULL,
    pv1_w REAL NOT NULL, pv2_w REAL NOT NULL, pv_w REAL NOT NULL,
    load_w REAL NOT NULL, grid_w REAL NOT NULL, battery_w REAL NOT NULL,
    inverter_w REAL NOT NULL,
    soc INTEGER NOT NULL,
    battery_v REAL NOT NULL, battery_temp_c REAL NOT NULL,
    grid_v REAL NOT NULL, grid_hz REAL NOT NULL,
    grid_connected INTEGER NOT NULL,
    inverter_state INTEGER NOT NULL,
    dc_temp_c REAL NOT NULL, radiator_temp_c REAL NOT NULL,
    fault_bits INTEGER NOT NULL,
    day_pv_kwh REAL NOT NULL, day_load_kwh REAL NOT NULL,
    day_grid_import_kwh REAL NOT NULL, day_grid_export_kwh REAL NOT NULL,
    day_battery_charge_kwh REAL NOT NULL, day_battery_discharge_kwh REAL NOT NULL
);
CREATE TABLE events (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    ts_ms INTEGER NOT NULL,
    kind TEXT NOT NULL,
    message TEXT NOT NULL,
    data TEXT NOT NULL
);
CREATE INDEX events_ts_ms ON events(ts_ms);
";

/// Grid voltage/frequency extremes per sample (NULL for samples stored before
/// this migration) and a log of the inverter's settings block (registers
/// 217..=280 as a JSON array), one row per change.
const MIGRATION_2: &str = "
ALTER TABLE samples ADD COLUMN grid_v_min REAL;
ALTER TABLE samples ADD COLUMN grid_v_max REAL;
ALTER TABLE samples ADD COLUMN grid_hz_min REAL;
ALTER TABLE samples ADD COLUMN grid_hz_max REAL;
CREATE TABLE settings_log (
    ts_ms INTEGER PRIMARY KEY,
    raw TEXT NOT NULL
);
";

/// Settings saved in the app, the admin password and login sessions.
const MIGRATION_3: &str = "
CREATE TABLE app_config (
    section TEXT PRIMARY KEY,
    data TEXT NOT NULL,
    updated_ms INTEGER NOT NULL
);
CREATE TABLE admin (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    password_hash TEXT NOT NULL
);
CREATE TABLE sessions (
    token_hash TEXT PRIMARY KEY,
    expires_ms INTEGER NOT NULL
);
";

/// One password per role, and the role each login session was made for.
const MIGRATION_4: &str = "
CREATE TABLE passwords (
    role TEXT PRIMARY KEY CHECK (role IN ('admin', 'user')),
    password_hash TEXT NOT NULL
);
INSERT INTO passwords (role, password_hash) SELECT 'admin', password_hash FROM admin;
DROP TABLE admin;
ALTER TABLE sessions ADD COLUMN role TEXT NOT NULL DEFAULT 'admin';
";

/// ESP32 devices. `token` is the device's secret and is never logged or shown.
/// `device_id` is pinned from the device's first status. `pending_build` is set
/// from the start of an update until it settles.
const MIGRATION_5: &str = "
CREATE TABLE devices (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    name TEXT NOT NULL,
    address TEXT NOT NULL,
    token TEXT NOT NULL,
    device_id TEXT,
    created_ms INTEGER NOT NULL,
    pending_build TEXT,
    update_state TEXT NOT NULL DEFAULT 'idle' CHECK (update_state IN
        ('idle', 'uploading', 'restarting', 'trial', 'confirmed', 'rolled_back', 'failed')),
    update_started_ms INTEGER,
    last_result TEXT
);
";

/// The build of the last update, while it is confirmed and the device hasn't
/// been seen to move on from it. Unknown for updates confirmed before this.
const MIGRATION_6: &str = "ALTER TABLE devices ADD COLUMN confirmed_build TEXT;";

/// The same, until the device's record of that update has been seen as confirmed.
/// A device may run an update confirmed before it could save that.
const MIGRATION_7: &str = "ALTER TABLE devices ADD COLUMN unrecorded_build TEXT;";

/// Prepaid meter: vouchers, readings and top-ups, settings, and the alert state.
/// A voucher can be loaded once, and a loaded voucher cannot be deleted.
const MIGRATION_8: &str = "
CREATE TABLE meter_vouchers (
    id INTEGER PRIMARY KEY, purchased_ms INTEGER NOT NULL, vendor TEXT, amount_rand REAL,
    kwh REAL, service_rand REAL, other_rand REAL, token TEXT, photo TEXT, note TEXT,
    created_ms INTEGER NOT NULL, role TEXT NOT NULL);
CREATE TABLE meter_entries (
    id INTEGER PRIMARY KEY, ts_ms INTEGER NOT NULL,
    kind TEXT NOT NULL CHECK (kind IN ('topup','reading')),
    balance_kwh REAL, loaded_kwh REAL, amount_rand REAL,
    voucher_id INTEGER UNIQUE REFERENCES meter_vouchers(id) ON DELETE RESTRICT,
    photo TEXT, note TEXT, label TEXT CHECK (label IN ('discrepancy','unrecorded_topup')),
    created_ms INTEGER NOT NULL, role TEXT NOT NULL,
    CHECK ((kind = 'reading' AND balance_kwh IS NOT NULL AND loaded_kwh IS NULL)
        OR (kind = 'topup' AND loaded_kwh IS NOT NULL)));
CREATE INDEX meter_entries_ts ON meter_entries(ts_ms);
CREATE TABLE meter_settings (id INTEGER PRIMARY KEY CHECK (id = 1), json TEXT NOT NULL);
CREATE TABLE meter_alert (id INTEGER PRIMARY KEY CHECK (id = 1), json TEXT NOT NULL);
";

const RAW_COLS: &str = "ts, n, pv1_w, pv2_w, pv_w, load_w, grid_w, battery_w, inverter_w, soc, \
battery_v, battery_temp_c, grid_v, grid_hz, grid_connected, inverter_state, dc_temp_c, \
radiator_temp_c, fault_bits, day_pv_kwh, day_load_kwh, day_grid_import_kwh, \
day_grid_export_kwh, day_battery_charge_kwh, day_battery_discharge_kwh, \
grid_v_min, grid_v_max, grid_hz_min, grid_hz_max";

/// Number of columns in RAW_COLS / BUCKET_COLS.
const N_COLS: usize = 29;

// Same column order as RAW_COLS, aggregated per bucket (fault_bits is OR-folded in Rust).
const BUCKET_COLS: &str = "MAX(ts), SUM(n), AVG(pv1_w), AVG(pv2_w), AVG(pv_w), AVG(load_w), \
AVG(grid_w), AVG(battery_w), AVG(inverter_w), CAST(ROUND(AVG(soc)) AS INTEGER), AVG(battery_v), \
AVG(battery_temp_c), AVG(grid_v), AVG(grid_hz), MIN(grid_connected), MAX(inverter_state), \
AVG(dc_temp_c), AVG(radiator_temp_c), 0, MAX(day_pv_kwh), MAX(day_load_kwh), \
MAX(day_grid_import_kwh), MAX(day_grid_export_kwh), MAX(day_battery_charge_kwh), \
MAX(day_battery_discharge_kwh), MIN(grid_v_min), MAX(grid_v_max), MIN(grid_hz_min), \
MAX(grid_hz_max)";

const UPDATE_STATES: [&str; 7] = ["idle", "uploading", "restarting", "trial", "confirmed", "rolled_back", "failed"];

/// A device row. It has no `Serialize` and its `Debug` hides the token.
#[derive(Clone)]
pub struct DeviceRow {
    pub id: i64,
    pub name: String,
    pub address: String,
    pub token: String,
    pub device_id: Option<String>,
    pub created_ms: i64,
    pub pending_build: Option<String>,
    pub update_state: String,
    pub update_started_ms: Option<i64>,
    pub last_result: Option<String>,
    pub confirmed_build: Option<String>,
    pub unrecorded_build: Option<String>,
}

impl std::fmt::Debug for DeviceRow {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DeviceRow")
            .field("id", &self.id)
            .field("name", &self.name)
            .field("address", &self.address)
            .field("token", &"<hidden>")
            .field("device_id", &self.device_id)
            .field("created_ms", &self.created_ms)
            .field("pending_build", &self.pending_build)
            .field("update_state", &self.update_state)
            .field("update_started_ms", &self.update_started_ms)
            .field("last_result", &self.last_result)
            .field("confirmed_build", &self.confirmed_build)
            .field("unrecorded_build", &self.unrecorded_build)
            .finish()
    }
}

/// What an edit or delete of a device did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeviceChange {
    Done,
    NotFound,
    /// Refused: an update is in progress on the device.
    UpdatePending,
    /// Refused: the row's address or token changed after it was read.
    Outdated,
    /// Refused: the row is pinned to another device.
    OtherDevice,
    /// Refused: the device is pinned to another row.
    Duplicate,
}

const DEVICE_COLS: &str = "id, name, address, token, device_id, created_ms, pending_build, \
update_state, update_started_ms, last_result, confirmed_build, unrecorded_build";

fn device_from_row(r: &Row) -> rusqlite::Result<DeviceRow> {
    Ok(DeviceRow {
        id: r.get(0)?,
        name: r.get(1)?,
        address: r.get(2)?,
        token: r.get(3)?,
        device_id: r.get(4)?,
        created_ms: r.get(5)?,
        pending_build: r.get(6)?,
        update_state: r.get(7)?,
        update_started_ms: r.get(8)?,
        last_result: r.get(9)?,
        confirmed_build: r.get(10)?,
        unrecorded_build: r.get(11)?,
    })
}

fn check_update_state(state: &str) -> anyhow::Result<()> {
    if UPDATE_STATES.contains(&state) {
        Ok(())
    } else {
        anyhow::bail!("unknown update state")
    }
}

fn sample_from_row(r: &Row) -> rusqlite::Result<Sample> {
    let f = |i: usize| r.get::<_, f64>(i).map(|v| v as f32);
    let opt = |i: usize| r.get::<_, Option<f64>>(i).map(|v| v.map(|v| v as f32));
    Ok(Sample {
        ts: r.get(0)?,
        n: r.get(1)?,
        pv1_w: f(2)?,
        pv2_w: f(3)?,
        pv_w: f(4)?,
        load_w: f(5)?,
        grid_w: f(6)?,
        battery_w: f(7)?,
        inverter_w: f(8)?,
        soc: r.get(9)?,
        battery_v: f(10)?,
        battery_temp_c: f(11)?,
        grid_v: f(12)?,
        grid_hz: f(13)?,
        grid_connected: r.get::<_, i64>(14)? != 0,
        inverter_state: r.get(15)?,
        dc_temp_c: f(16)?,
        radiator_temp_c: f(17)?,
        fault_bits: r.get::<_, i64>(18)? as u64,
        day_pv_kwh: f(19)?,
        day_load_kwh: f(20)?,
        day_grid_import_kwh: f(21)?,
        day_grid_export_kwh: f(22)?,
        day_battery_charge_kwh: f(23)?,
        day_battery_discharge_kwh: f(24)?,
        grid_v_min: opt(25)?,
        grid_v_max: opt(26)?,
        grid_hz_min: opt(27)?,
        grid_hz_max: opt(28)?,
    })
}

/// Runs one migration and sets the schema version in a single transaction; if
/// any statement fails the connection is left mid-transaction and the caller
/// drops it, which rolls everything back.
fn apply_migration(conn: &Connection, to: i64, sql: &str) -> rusqlite::Result<()> {
    conn.execute_batch(&format!("BEGIN; {sql} PRAGMA user_version = {to}; COMMIT;"))
}

impl Store {
    pub fn open(path: &Path) -> anyhow::Result<Store> {
        if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
            std::fs::create_dir_all(parent)
                .with_context(|| format!("creating {}", parent.display()))?;
        }
        let conn = Connection::open(path).with_context(|| format!("opening {}", path.display()))?;
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        let version: i64 = conn.pragma_query_value(None, "user_version", |r| r.get(0))?;
        if version > SCHEMA_VERSION {
            anyhow::bail!(
                "database schema version {version} is newer than supported version {SCHEMA_VERSION}"
            );
        }
        for (to, migration) in [
            (1, MIGRATION_1),
            (2, MIGRATION_2),
            (3, MIGRATION_3),
            (4, MIGRATION_4),
            (5, MIGRATION_5),
            (6, MIGRATION_6),
            (7, MIGRATION_7),
            (8, MIGRATION_8),
        ] {
            if version < to {
                apply_migration(&conn, to, migration)
                    .with_context(|| format!("migrating database to schema {to}"))?;
            }
        }
        Ok(Store {
            conn: Arc::new(Mutex::new(conn)),
        })
    }

    pub fn insert_sample(&self, s: &Sample) -> anyhow::Result<()> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| anyhow!("store lock poisoned"))?;
        conn.execute(
            &format!(
                "INSERT OR REPLACE INTO samples ({RAW_COLS}) VALUES \
                 (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19,?20,?21,?22,?23,?24,?25,\
                 ?26,?27,?28,?29)"
            ),
            params![
                s.ts,
                s.n,
                s.pv1_w,
                s.pv2_w,
                s.pv_w,
                s.load_w,
                s.grid_w,
                s.battery_w,
                s.inverter_w,
                s.soc,
                s.battery_v,
                s.battery_temp_c,
                s.grid_v,
                s.grid_hz,
                s.grid_connected,
                s.inverter_state,
                s.dc_temp_c,
                s.radiator_temp_c,
                s.fault_bits as i64,
                s.day_pv_kwh,
                s.day_load_kwh,
                s.day_grid_import_kwh,
                s.day_grid_export_kwh,
                s.day_battery_charge_kwh,
                s.day_battery_discharge_kwh,
                s.grid_v_min,
                s.grid_v_max,
                s.grid_hz_min,
                s.grid_hz_max,
            ],
        )?;
        Ok(())
    }

    pub fn insert_event(&self, e: &Event) -> anyhow::Result<i64> {
        let kind = serde_json::to_value(e.kind)?
            .as_str()
            .ok_or_else(|| anyhow!("event kind did not serialize to a string"))?
            .to_owned();
        let data = serde_json::to_string(&e.data)?;
        let conn = self
            .conn
            .lock()
            .map_err(|_| anyhow!("store lock poisoned"))?;
        conn.execute(
            "INSERT INTO events (ts_ms, kind, message, data) VALUES (?1,?2,?3,?4)",
            params![e.ts_ms, kind, e.message, data],
        )?;
        Ok(conn.last_insert_rowid())
    }

    pub fn history(&self, from: i64, to: i64, max_points: usize) -> anyhow::Result<Vec<Sample>> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| anyhow!("store lock poisoned"))?;
        let span = to.saturating_sub(from).max(0);
        let max_points = i64::try_from(max_points).unwrap_or(i64::MAX).max(1);
        // Range is inclusive, so a span holds up to span/30 + 1 aligned samples.
        if (span / SAMPLE_SECS).saturating_add(1) <= max_points {
            let mut stmt = conn.prepare(&format!(
                "SELECT {RAW_COLS} FROM samples WHERE ts >= ?1 AND ts <= ?2 ORDER BY ts"
            ))?;
            let rows = stmt.query_map(params![from, to], sample_from_row)?;
            return Ok(rows.collect::<rusqlite::Result<_>>()?);
        }
        let points = span.saturating_add(1);
        let bucket = (points / max_points + i64::from(points % max_points != 0)).max(1);
        let bucket = (bucket + SAMPLE_SECS - 1) / SAMPLE_SECS * SAMPLE_SECS;
        let mut stmt = conn.prepare(&format!(
            "SELECT {BUCKET_COLS}, (MAX(ts) - ?1) / ?3 FROM samples WHERE ts >= ?1 AND ts <= ?2 \
             GROUP BY (ts - ?1) / ?3 ORDER BY MAX(ts)"
        ))?;
        let mut rows: Vec<(i64, Sample)> = stmt
            .query_map(params![from, to, bucket], |r| {
                Ok((r.get::<_, i64>(N_COLS)?, sample_from_row(r)?))
            })?
            .collect::<rusqlite::Result<_>>()?;
        // SQLite has no bitwise-OR aggregate, so fold fault bits per bucket here.
        let mut stmt = conn.prepare(
            "SELECT (ts - ?1) / ?3, fault_bits FROM samples WHERE ts >= ?1 AND ts <= ?2",
        )?;
        let mut faults: HashMap<i64, u64> = HashMap::new();
        for row in stmt.query_map(params![from, to, bucket], |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)? as u64))
        })? {
            let (b, bits) = row?;
            *faults.entry(b).or_insert(0) |= bits;
        }
        for (b, s) in &mut rows {
            s.fault_bits = faults.get(b).copied().unwrap_or(0);
        }
        Ok(rows.into_iter().map(|(_, s)| s).collect())
    }

    /// Extremes, grid sags/swells and fault bits over samples in `from..=to` (unix s).
    pub fn health(&self, from: i64, to: i64) -> anyhow::Result<Health> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| anyhow!("store lock poisoned"))?;
        let mm = |r: &Row, i: usize| -> rusqlite::Result<Option<MinMax>> {
            let lo = r.get::<_, Option<f64>>(i)?;
            let hi = r.get::<_, Option<f64>>(i + 1)?;
            Ok(lo.zip(hi).map(|(lo, hi)| MinMax { min: lo as f32, max: hi as f32 }))
        };
        let mut h = conn.query_row(
            "SELECT MIN(battery_v), MAX(battery_v), MIN(battery_temp_c), MAX(battery_temp_c), \
             MIN(dc_temp_c), MAX(dc_temp_c), MIN(radiator_temp_c), MAX(radiator_temp_c), \
             MIN(CASE WHEN grid_connected = 1 THEN COALESCE(grid_v_min, grid_v) END), \
             MAX(CASE WHEN grid_connected = 1 THEN COALESCE(grid_v_max, grid_v) END), \
             MIN(CASE WHEN grid_connected = 1 THEN COALESCE(grid_hz_min, grid_hz) END), \
             MAX(CASE WHEN grid_connected = 1 THEN COALESCE(grid_hz_max, grid_hz) END), \
             COALESCE(SUM(grid_connected = 1), 0), \
             COUNT(CASE WHEN grid_connected = 1 THEN grid_v_min END), \
             MIN(CASE WHEN grid_v_min IS NOT NULL THEN ts END) \
             FROM samples WHERE ts >= ?1 AND ts <= ?2",
            params![from, to],
            |r| {
                Ok(Health {
                    battery_v: mm(r, 0)?,
                    battery_temp_c: mm(r, 2)?,
                    dc_temp_c: mm(r, 4)?,
                    radiator_temp_c: mm(r, 6)?,
                    grid_v: mm(r, 8)?,
                    grid_hz: mm(r, 10)?,
                    connected_samples: r.get(12)?,
                    extremes_samples: r.get(13)?,
                    extremes_since: r.get(14)?,
                    ..Health::default()
                })
            },
        )?;
        let events = |col: &str, cond: &str| -> anyhow::Result<Vec<(i64, f32)>> {
            let mut stmt = conn.prepare(&format!(
                "SELECT ts, {col} FROM samples WHERE ts >= ?1 AND ts <= ?2 AND {col} {cond} \
                 ORDER BY ts DESC LIMIT ?3"
            ))?;
            let mut v = stmt
                .query_map(params![from, to, MAX_EVENTS as i64 + 1], |r| {
                    Ok((r.get::<_, i64>(0)?, r.get::<_, f64>(1)? as f32))
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            v.reverse();
            Ok(v)
        };
        h.sags = events("grid_v_min", &format!("< {SAG_V}"))?;
        h.swells = events("grid_v_max", &format!("> {SWELL_V}"))?;
        // SQLite has no bitwise-OR aggregate.
        let mut stmt = conn.prepare(
            "SELECT DISTINCT fault_bits FROM samples WHERE ts >= ?1 AND ts <= ?2 AND fault_bits != 0",
        )?;
        for bits in stmt.query_map(params![from, to], |r| r.get::<_, i64>(0))? {
            h.fault_bits |= bits? as u64;
        }
        Ok(h)
    }

    /// The most recently logged settings block, if any.
    pub fn latest_settings_raw(&self) -> anyhow::Result<Option<Vec<u16>>> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| anyhow!("store lock poisoned"))?;
        let raw = conn
            .query_row(
                "SELECT raw FROM settings_log ORDER BY ts_ms DESC LIMIT 1",
                [],
                |r| r.get::<_, String>(0),
            )
            .optional()?;
        raw.map(|s| serde_json::from_str(&s).context("decoding settings_log.raw"))
            .transpose()
    }

    pub fn insert_settings_raw(&self, ts_ms: i64, raw: &[u16]) -> anyhow::Result<()> {
        let json = serde_json::to_string(raw)?;
        let conn = self
            .conn
            .lock()
            .map_err(|_| anyhow!("store lock poisoned"))?;
        conn.execute(
            "INSERT OR REPLACE INTO settings_log (ts_ms, raw) VALUES (?1, ?2)",
            params![ts_ms, json],
        )?;
        Ok(())
    }

    /// Logged settings in `from_ms..=to_ms`, oldest first, preceded by the
    /// newest row before `from_ms` (the settings in force at `from_ms`).
    pub fn settings_history(
        &self,
        from_ms: i64,
        to_ms: i64,
    ) -> anyhow::Result<Vec<(i64, Vec<u16>)>> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| anyhow!("store lock poisoned"))?;
        let mut stmt = conn.prepare(
            "SELECT ts_ms, raw FROM settings_log WHERE ts_ms <= ?2 AND ts_ms >= \
             (SELECT COALESCE(MAX(ts_ms), ?1) FROM settings_log WHERE ts_ms < ?1) \
             ORDER BY ts_ms",
        )?;
        let rows = stmt.query_map(params![from_ms, to_ms], |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))
        })?;
        let mut out = Vec::new();
        for row in rows {
            let (ts, raw) = row?;
            out.push((ts, serde_json::from_str(&raw).context("decoding settings_log.raw")?));
        }
        Ok(out)
    }

    /// The latest `grid_lost` (ts_ms, data) if no `grid_restored` came after it.
    pub fn open_outage(&self) -> anyhow::Result<Option<(i64, serde_json::Value)>> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| anyhow!("store lock poisoned"))?;
        let row = conn
            .query_row(
                "SELECT kind, ts_ms, data FROM events WHERE kind IN ('grid_lost', 'grid_restored') \
                 ORDER BY ts_ms DESC, id DESC LIMIT 1",
                [],
                |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?, r.get::<_, String>(2)?)),
            )
            .optional()?;
        match row {
            Some((kind, ts, data)) if kind == "grid_lost" => {
                Ok(Some((ts, serde_json::from_str(&data).context("decoding events.data")?)))
            }
            _ => Ok(None),
        }
    }

    /// The latest stored sample.
    pub fn last_sample(&self) -> anyhow::Result<Option<Sample>> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| anyhow!("store lock poisoned"))?;
        Ok(conn
            .query_row(&format!("SELECT {RAW_COLS} FROM samples ORDER BY ts DESC LIMIT 1"), [], sample_from_row)
            .optional()?)
    }

    /// Ts (s) of the first grid-connected sample after both `ts_s` and the last
    /// disconnected sample after `ts_s`: when the grid came back for good. A
    /// sample's state is its last reading, so a brief blip can show as one
    /// connected sample between disconnected ones; it is skipped.
    pub fn grid_back_sample_after(&self, ts_s: i64) -> anyhow::Result<Option<i64>> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| anyhow!("store lock poisoned"))?;
        Ok(conn.query_row(
            "SELECT MIN(ts) FROM samples WHERE grid_connected = 1 AND ts > MAX(?1, \
             COALESCE((SELECT MAX(ts) FROM samples WHERE ts > ?1 AND grid_connected = 0), ?1))",
            params![ts_s],
            |r| r.get::<_, Option<i64>>(0),
        )?)
    }

    /// Timestamp (ms) of the latest stored event of `kind`, if any.
    pub fn last_event_ms(&self, kind: EventKind) -> anyhow::Result<Option<i64>> {
        let kind = serde_json::to_value(kind)?
            .as_str()
            .ok_or_else(|| anyhow!("event kind did not serialize to a string"))?
            .to_owned();
        let conn = self
            .conn
            .lock()
            .map_err(|_| anyhow!("store lock poisoned"))?;
        let ts = conn.query_row("SELECT MAX(ts_ms) FROM events WHERE kind = ?1", params![kind], |r| {
            r.get::<_, Option<i64>>(0)
        })?;
        Ok(ts)
    }

    /// Settings sections saved in the app: (section, JSON), by section name.
    pub fn get_overrides(&self) -> anyhow::Result<Vec<(String, String)>> {
        let conn = self.conn.lock().map_err(|_| anyhow!("store lock poisoned"))?;
        let mut stmt = conn.prepare("SELECT section, data FROM app_config ORDER BY section")?;
        let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn put_override(&self, section: &str, json: &str, now_ms: i64) -> anyhow::Result<()> {
        let conn = self.conn.lock().map_err(|_| anyhow!("store lock poisoned"))?;
        conn.execute(
            "INSERT INTO app_config (section, data, updated_ms) VALUES (?1, ?2, ?3) \
             ON CONFLICT(section) DO UPDATE SET data = excluded.data, updated_ms = excluded.updated_ms",
            params![section, json, now_ms],
        )?;
        Ok(())
    }

    /// Whether a row was removed.
    pub fn delete_override(&self, section: &str) -> anyhow::Result<bool> {
        let conn = self.conn.lock().map_err(|_| anyhow!("store lock poisoned"))?;
        Ok(conn.execute("DELETE FROM app_config WHERE section = ?1", params![section])? > 0)
    }

    pub fn password_hash(&self, role: Role) -> anyhow::Result<Option<String>> {
        let conn = self.conn.lock().map_err(|_| anyhow!("store lock poisoned"))?;
        Ok(conn
            .query_row("SELECT password_hash FROM passwords WHERE role = ?1", params![role.as_str()], |r| r.get(0))
            .optional()?)
    }

    /// Sets the Admin password hash unless one is set; whether it was set.
    pub fn set_admin_hash_if_none(&self, hash: &str) -> anyhow::Result<bool> {
        let conn = self.conn.lock().map_err(|_| anyhow!("store lock poisoned"))?;
        Ok(conn.execute(
            "INSERT OR IGNORE INTO passwords (role, password_hash) VALUES ('admin', ?1)",
            params![hash],
        )? > 0)
    }

    /// Sets or replaces the User password hash and logs every User out.
    pub fn set_user_hash(&self, hash: &str) -> anyhow::Result<()> {
        let mut conn = self.conn.lock().map_err(|_| anyhow!("store lock poisoned"))?;
        let tx = conn.transaction()?;
        tx.execute("INSERT OR REPLACE INTO passwords (role, password_hash) VALUES ('user', ?1)", params![hash])?;
        tx.execute("DELETE FROM sessions WHERE role = 'user'", [])?;
        tx.commit()?;
        Ok(())
    }

    /// Removes the User password and logs every User out.
    pub fn remove_user_hash(&self) -> anyhow::Result<()> {
        let mut conn = self.conn.lock().map_err(|_| anyhow!("store lock poisoned"))?;
        let tx = conn.transaction()?;
        tx.execute("DELETE FROM passwords WHERE role = 'user'", [])?;
        tx.execute("DELETE FROM sessions WHERE role = 'user'", [])?;
        tx.commit()?;
        Ok(())
    }

    /// Removes the Admin password and every session; the User password is kept.
    pub fn reset_admin(&self) -> anyhow::Result<()> {
        let mut conn = self.conn.lock().map_err(|_| anyhow!("store lock poisoned"))?;
        let tx = conn.transaction()?;
        tx.execute("DELETE FROM passwords WHERE role = 'admin'", [])?;
        tx.execute("DELETE FROM sessions", [])?;
        tx.commit()?;
        Ok(())
    }

    pub fn devices(&self) -> anyhow::Result<Vec<DeviceRow>> {
        let conn = self.conn.lock().map_err(|_| anyhow!("store lock poisoned"))?;
        let mut stmt = conn.prepare(&format!("SELECT {DEVICE_COLS} FROM devices ORDER BY id"))?;
        Ok(stmt.query_map([], device_from_row)?.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    pub fn device(&self, id: i64) -> anyhow::Result<Option<DeviceRow>> {
        let conn = self.conn.lock().map_err(|_| anyhow!("store lock poisoned"))?;
        Ok(conn
            .query_row(&format!("SELECT {DEVICE_COLS} FROM devices WHERE id = ?1"), params![id], device_from_row)
            .optional()?)
    }

    pub fn add_device(
        &self,
        name: &str,
        address: &str,
        token: &str,
        device_id: Option<&str>,
        now_ms: i64,
    ) -> anyhow::Result<i64> {
        let conn = self.conn.lock().map_err(|_| anyhow!("store lock poisoned"))?;
        conn.execute(
            "INSERT INTO devices (name, address, token, device_id, created_ms) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![name, address, token, device_id, now_ms],
        )?;
        Ok(conn.last_insert_rowid())
    }

    /// Adds a device known to be `device_id`, unless another row is pinned to it
    /// (`None`; checked in the same statement).
    pub fn add_tested_device(
        &self,
        name: &str,
        address: &str,
        token: &str,
        device_id: &str,
        now_ms: i64,
    ) -> anyhow::Result<Option<i64>> {
        let conn = self.conn.lock().map_err(|_| anyhow!("store lock poisoned"))?;
        let n = conn.execute(
            "INSERT INTO devices (name, address, token, device_id, created_ms) SELECT ?1, ?2, ?3, ?4, ?5 \
             WHERE NOT EXISTS (SELECT 1 FROM devices WHERE device_id = ?4)",
            params![name, address, token, device_id, now_ms],
        )?;
        Ok((n > 0).then(|| conn.last_insert_rowid()))
    }

    /// Changes name and address, and the token when given, unless an update is
    /// pending (checked in the same statement). The pinned device ID is left as
    /// it is. `NotFound` and `UpdatePending` are told apart.
    pub fn try_edit_device(
        &self,
        id: i64,
        name: &str,
        address: &str,
        token: Option<&str>,
    ) -> anyhow::Result<DeviceChange> {
        let conn = self.conn.lock().map_err(|_| anyhow!("store lock poisoned"))?;
        let n = conn.execute(
            "UPDATE devices SET name = ?2, address = ?3, token = COALESCE(?4, token) \
             WHERE id = ?1 AND pending_build IS NULL",
            params![id, name, address, token],
        )?;
        Ok(if n > 0 { DeviceChange::Done } else { Self::why_not(&conn, id)? })
    }

    /// `try_edit_device` for a row read earlier: refused if its address or token
    /// is no longer the one in `read`, since the edit was decided on those. With
    /// a `device_id` (what answered a test) the row is pinned to it, unless it
    /// is pinned to another device, or that device to another row. All in one
    /// statement: when refused, nothing changes.
    pub fn try_edit_read_device(
        &self,
        read: &DeviceRow,
        name: &str,
        address: &str,
        token: Option<&str>,
        device_id: Option<&str>,
    ) -> anyhow::Result<DeviceChange> {
        let conn = self.conn.lock().map_err(|_| anyhow!("store lock poisoned"))?;
        let n = conn.execute(
            "UPDATE devices SET name = ?2, address = ?3, token = COALESCE(?4, token), \
             device_id = COALESCE(?5, device_id) \
             WHERE id = ?1 AND pending_build IS NULL AND address = ?6 AND token = ?7 \
             AND (?5 IS NULL OR device_id IS NULL OR device_id = ?5) \
             AND NOT EXISTS (SELECT 1 FROM devices WHERE device_id = ?5 AND id <> ?1)",
            params![read.id, name, address, token, device_id, read.address, read.token],
        )?;
        if n > 0 {
            return Ok(DeviceChange::Done);
        }
        // The store lock is held, so the row is still as the statement saw it.
        let row = conn
            .query_row(&format!("SELECT {DEVICE_COLS} FROM devices WHERE id = ?1"), params![read.id], device_from_row)
            .optional()?;
        Ok(match row {
            None => DeviceChange::NotFound,
            Some(r) if r.pending_build.is_some() => DeviceChange::UpdatePending,
            Some(r) if r.address != read.address || r.token != read.token => DeviceChange::Outdated,
            Some(r) if r.device_id.is_some() && r.device_id.as_deref() != device_id => DeviceChange::OtherDevice,
            Some(_) => DeviceChange::Duplicate,
        })
    }

    /// `try_edit_device` as a bool: whether the device was changed.
    pub fn edit_device(&self, id: i64, name: &str, address: &str, token: Option<&str>) -> anyhow::Result<bool> {
        Ok(self.try_edit_device(id, name, address, token)? == DeviceChange::Done)
    }

    /// Removes a device unless an update is pending.
    pub fn try_delete_device(&self, id: i64) -> anyhow::Result<DeviceChange> {
        let conn = self.conn.lock().map_err(|_| anyhow!("store lock poisoned"))?;
        let n = conn.execute("DELETE FROM devices WHERE id = ?1 AND pending_build IS NULL", params![id])?;
        Ok(if n > 0 { DeviceChange::Done } else { Self::why_not(&conn, id)? })
    }

    /// `try_delete_device` as a bool: whether the device was removed.
    pub fn delete_device(&self, id: i64) -> anyhow::Result<bool> {
        Ok(self.try_delete_device(id)? == DeviceChange::Done)
    }

    /// Why a guarded statement changed no row. The caller holds the store lock,
    /// so nothing changes between the statement and this check.
    fn why_not(conn: &Connection, id: i64) -> anyhow::Result<DeviceChange> {
        let exists = conn
            .query_row("SELECT 1 FROM devices WHERE id = ?1", params![id], |_| Ok(()))
            .optional()?
            .is_some();
        Ok(if exists { DeviceChange::UpdatePending } else { DeviceChange::NotFound })
    }

    /// Pins the device's own ID if none is set; true if the row now has exactly
    /// this ID. A different ID already pinned is never replaced, and nothing is
    /// pinned unless the row still has the address and token that the device
    /// answered with (false).
    pub fn pin_device_id(&self, id: i64, device_id: &str, address: &str, token: &str) -> anyhow::Result<bool> {
        let conn = self.conn.lock().map_err(|_| anyhow!("store lock poisoned"))?;
        Ok(conn.execute(
            "UPDATE devices SET device_id = ?2 WHERE id = ?1 AND (device_id IS NULL OR device_id = ?2) \
             AND address = ?3 AND token = ?4",
            params![id, device_id, address, token],
        )? > 0)
    }

    /// Starts an update in one statement: false if one is already pending (or
    /// the device is gone). Clears the previous result.
    pub fn begin_update(&self, id: i64, build: &str, now_ms: i64) -> anyhow::Result<bool> {
        if !crate::device::proto::is_hex64(build) {
            anyhow::bail!("not a build ID");
        }
        let conn = self.conn.lock().map_err(|_| anyhow!("store lock poisoned"))?;
        Ok(conn.execute(
            "UPDATE devices SET pending_build = ?2, update_state = 'uploading', update_started_ms = ?3, \
             last_result = NULL, confirmed_build = NULL, unrecorded_build = NULL \
             WHERE id = ?1 AND pending_build IS NULL",
            params![id, build, now_ms],
        )? > 0)
    }

    /// Changes only the update state, and only while an update is pending (a
    /// settled or never-started device is left alone); whether a row changed.
    /// Not tied to a build: the caller (one task per device) owns the update.
    pub fn set_update_state(&self, id: i64, state: &str) -> anyhow::Result<bool> {
        check_update_state(state)?;
        let conn = self.conn.lock().map_err(|_| anyhow!("store lock poisoned"))?;
        Ok(conn.execute(
            "UPDATE devices SET update_state = ?2 WHERE id = ?1 AND pending_build IS NOT NULL",
            params![id, state],
        )? > 0)
    }

    /// Settles a pending update: sets a final state (`confirmed`, `rolled_back`
    /// or `failed`; anything else is an error) and the result, and clears the
    /// pending build, which is kept as the unrecorded one if it was confirmed.
    /// Does nothing if none is pending; whether a row changed.
    pub fn finish_update(&self, id: i64, state: &str, result: &str) -> anyhow::Result<bool> {
        if !["confirmed", "rolled_back", "failed"].contains(&state) {
            anyhow::bail!("not a final update state");
        }
        let conn = self.conn.lock().map_err(|_| anyhow!("store lock poisoned"))?;
        Ok(conn.execute(
            "UPDATE devices SET update_state = ?2, last_result = ?3, pending_build = NULL, \
             confirmed_build = NULL, unrecorded_build = CASE ?2 WHEN 'confirmed' THEN pending_build END \
             WHERE id = ?1 AND pending_build IS NOT NULL",
            params![id, state, result],
        )? > 0)
    }

    /// Counts `build` as confirmed, now that the device's record says so. Does
    /// nothing unless that was still missing; whether a row changed.
    pub fn record_confirmed(&self, id: i64, build: &str) -> anyhow::Result<bool> {
        let conn = self.conn.lock().map_err(|_| anyhow!("store lock poisoned"))?;
        Ok(conn.execute(
            "UPDATE devices SET confirmed_build = unrecorded_build, unrecorded_build = NULL \
             WHERE id = ?1 AND unrecorded_build = ?2",
            params![id, build],
        )? > 0)
    }

    /// Turns a confirmed update to `build` into a rolled back one. Does nothing
    /// if the row isn't that any more; whether a row changed.
    pub fn undo_confirmed(&self, id: i64, build: &str, result: &str) -> anyhow::Result<bool> {
        let conn = self.conn.lock().map_err(|_| anyhow!("store lock poisoned"))?;
        Ok(conn.execute(
            "UPDATE devices SET update_state = 'rolled_back', last_result = ?3, confirmed_build = NULL \
             WHERE id = ?1 AND pending_build IS NULL AND update_state = 'confirmed' AND confirmed_build = ?2",
            params![id, build, result],
        )? > 0)
    }

    /// Forgets which build was confirmed, so that the result stays as it is;
    /// whether a row changed.
    pub fn forget_confirmed(&self, id: i64, build: &str) -> anyhow::Result<bool> {
        let conn = self.conn.lock().map_err(|_| anyhow!("store lock poisoned"))?;
        Ok(conn.execute(
            "UPDATE devices SET confirmed_build = NULL, unrecorded_build = NULL \
             WHERE id = ?1 AND (confirmed_build = ?2 OR unrecorded_build = ?2)",
            params![id, build],
        )? > 0)
    }

    /// `token_hash` is the SHA-256 of the cookie token, never the token.
    pub fn put_session(&self, token_hash: &str, role: Role, expires_ms: i64) -> anyhow::Result<()> {
        let conn = self.conn.lock().map_err(|_| anyhow!("store lock poisoned"))?;
        conn.execute(
            "INSERT OR REPLACE INTO sessions (token_hash, expires_ms, role) VALUES (?1, ?2, ?3)",
            params![token_hash, expires_ms, role.as_str()],
        )?;
        Ok(())
    }

    /// The role of the session if it exists and has not expired (expired ones are removed).
    pub fn session_role(&self, token_hash: &str, now_ms: i64) -> anyhow::Result<Option<Role>> {
        let conn = self.conn.lock().map_err(|_| anyhow!("store lock poisoned"))?;
        conn.execute("DELETE FROM sessions WHERE expires_ms <= ?1", params![now_ms])?;
        let role: Option<String> = conn
            .query_row("SELECT role FROM sessions WHERE token_hash = ?1", params![token_hash], |r| r.get(0))
            .optional()?;
        Ok(role.as_deref().and_then(Role::parse))
    }

    /// Logs out every session of the role.
    pub fn delete_sessions(&self, role: Role) -> anyhow::Result<()> {
        let conn = self.conn.lock().map_err(|_| anyhow!("store lock poisoned"))?;
        conn.execute("DELETE FROM sessions WHERE role = ?1", params![role.as_str()])?;
        Ok(())
    }

    pub fn delete_session(&self, token_hash: &str) -> anyhow::Result<()> {
        let conn = self.conn.lock().map_err(|_| anyhow!("store lock poisoned"))?;
        conn.execute("DELETE FROM sessions WHERE token_hash = ?1", params![token_hash])?;
        Ok(())
    }

    pub fn events(&self, from_ms: i64, to_ms: i64) -> anyhow::Result<Vec<Event>> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| anyhow!("store lock poisoned"))?;
        let mut stmt = conn.prepare(
            "SELECT id, ts_ms, kind, message, data FROM events \
             WHERE ts_ms >= ?1 AND ts_ms <= ?2 ORDER BY ts_ms, id",
        )?;
        let rows = stmt.query_map(params![from_ms, to_ms], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, String>(4)?,
            ))
        })?;
        let mut out = Vec::new();
        for row in rows {
            let (id, ts_ms, kind, message, data) = row?;
            // An unknown kind (e.g. written by a newer build before a rollback)
            // must not hide the rest of the range.
            let kind = match serde_json::from_value::<EventKind>(serde_json::Value::String(kind.clone())) {
                Ok(k) => k,
                Err(_) => {
                    tracing::warn!(id, kind = %kind, "store: skipping event with unknown kind");
                    continue;
                }
            };
            out.push(Event {
                id: Some(id),
                ts_ms,
                kind,
                message,
                data: serde_json::from_str(&data)?,
            });
        }
        Ok(out)
    }

    // ---- Prepaid meter -------------------------------------------------

    pub fn meter_entries(&self) -> anyhow::Result<Vec<Entry>> {
        let conn = self.conn.lock().map_err(|_| anyhow!("store lock poisoned"))?;
        let mut stmt = conn.prepare(&format!(
            "SELECT {ENTRY_COLS} FROM meter_entries ORDER BY ts_ms, id"
        ))?;
        let rows = stmt.query_map([], entry_row)?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }

    pub fn add_meter_entry(&self, e: &NewEntry, role: &str, now_ms: i64) -> anyhow::Result<i64> {
        let conn = self.conn.lock().map_err(|_| anyhow!("store lock poisoned"))?;
        conn.execute(
            "INSERT INTO meter_entries (ts_ms, kind, balance_kwh, loaded_kwh, amount_rand, \
             voucher_id, photo, note, created_ms, role) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)",
            params![
                e.ts_ms,
                kind_str(e.kind),
                e.balance_kwh,
                e.loaded_kwh,
                e.amount_rand,
                e.voucher_id,
                e.photo,
                e.note,
                now_ms,
                role
            ],
        )?;
        Ok(conn.last_insert_rowid())
    }

    /// Replaces an entry's fields and its Admin label. False if there is no such entry.
    pub fn edit_meter_entry(
        &self,
        id: i64,
        e: &NewEntry,
        label: Option<Label>,
    ) -> anyhow::Result<bool> {
        let conn = self.conn.lock().map_err(|_| anyhow!("store lock poisoned"))?;
        let n = conn.execute(
            "UPDATE meter_entries SET ts_ms=?2, kind=?3, balance_kwh=?4, loaded_kwh=?5, \
             amount_rand=?6, voucher_id=?7, photo=?8, note=?9, label=?10 WHERE id=?1",
            params![
                id,
                e.ts_ms,
                kind_str(e.kind),
                e.balance_kwh,
                e.loaded_kwh,
                e.amount_rand,
                e.voucher_id,
                e.photo,
                e.note,
                label_str(label)?
            ],
        )?;
        Ok(n > 0)
    }

    /// Deletes an entry and returns it, so its photo can be removed.
    pub fn delete_meter_entry(&self, id: i64) -> anyhow::Result<Option<Entry>> {
        let conn = self.conn.lock().map_err(|_| anyhow!("store lock poisoned"))?;
        let old = conn
            .query_row(
                &format!("SELECT {ENTRY_COLS} FROM meter_entries WHERE id = ?1"),
                [id],
                entry_row,
            )
            .optional()?;
        if old.is_some() {
            conn.execute("DELETE FROM meter_entries WHERE id = ?1", [id])?;
        }
        Ok(old)
    }

    pub fn meter_vouchers(&self) -> anyhow::Result<Vec<Voucher>> {
        let conn = self.conn.lock().map_err(|_| anyhow!("store lock poisoned"))?;
        let mut stmt = conn.prepare(&format!(
            "SELECT {VOUCHER_COLS} FROM meter_vouchers ORDER BY purchased_ms, id"
        ))?;
        let rows = stmt.query_map([], voucher_row)?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }

    pub fn add_meter_voucher(&self, v: &NewVoucher, role: &str, now_ms: i64) -> anyhow::Result<i64> {
        let conn = self.conn.lock().map_err(|_| anyhow!("store lock poisoned"))?;
        conn.execute(
            "INSERT INTO meter_vouchers (purchased_ms, vendor, amount_rand, kwh, service_rand, \
             other_rand, token, photo, note, created_ms, role) \
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11)",
            params![
                v.purchased_ms,
                v.vendor,
                v.amount_rand,
                v.kwh,
                v.service_rand,
                v.other_rand,
                v.token,
                v.photo,
                v.note,
                now_ms,
                role
            ],
        )?;
        Ok(conn.last_insert_rowid())
    }

    pub fn edit_meter_voucher(&self, id: i64, v: &NewVoucher) -> anyhow::Result<bool> {
        let conn = self.conn.lock().map_err(|_| anyhow!("store lock poisoned"))?;
        let n = conn.execute(
            "UPDATE meter_vouchers SET purchased_ms=?2, vendor=?3, amount_rand=?4, kwh=?5, \
             service_rand=?6, other_rand=?7, token=?8, photo=?9, note=?10 WHERE id=?1",
            params![
                id,
                v.purchased_ms,
                v.vendor,
                v.amount_rand,
                v.kwh,
                v.service_rand,
                v.other_rand,
                v.token,
                v.photo,
                v.note
            ],
        )?;
        Ok(n > 0)
    }

    /// Deletes a voucher and returns it. Fails while an entry has loaded it.
    pub fn delete_meter_voucher(&self, id: i64) -> anyhow::Result<Option<Voucher>> {
        let conn = self.conn.lock().map_err(|_| anyhow!("store lock poisoned"))?;
        let old = conn
            .query_row(
                &format!("SELECT {VOUCHER_COLS} FROM meter_vouchers WHERE id = ?1"),
                [id],
                voucher_row,
            )
            .optional()?;
        if old.is_some() {
            conn.execute("DELETE FROM meter_vouchers WHERE id = ?1", [id])?;
        }
        Ok(old)
    }

    pub fn meter_settings(&self) -> anyhow::Result<MeterSettings> {
        let conn = self.conn.lock().map_err(|_| anyhow!("store lock poisoned"))?;
        let json: Option<String> = conn
            .query_row("SELECT json FROM meter_settings WHERE id = 1", [], |r| r.get(0))
            .optional()?;
        match json {
            Some(j) => Ok(serde_json::from_str(&j)?),
            None => Ok(MeterSettings::default()),
        }
    }

    pub fn put_meter_settings(&self, s: &MeterSettings) -> anyhow::Result<()> {
        let conn = self.conn.lock().map_err(|_| anyhow!("store lock poisoned"))?;
        conn.execute(
            "INSERT OR REPLACE INTO meter_settings (id, json) VALUES (1, ?1)",
            [serde_json::to_string(s)?],
        )?;
        Ok(())
    }

    pub fn meter_alert_state(&self) -> anyhow::Result<AlertState> {
        let conn = self.conn.lock().map_err(|_| anyhow!("store lock poisoned"))?;
        let json: Option<String> = conn
            .query_row("SELECT json FROM meter_alert WHERE id = 1", [], |r| r.get(0))
            .optional()?;
        match json {
            Some(j) => Ok(serde_json::from_str(&j)?),
            None => Ok(AlertState::default()),
        }
    }

    pub fn put_meter_alert_state(&self, s: &AlertState) -> anyhow::Result<()> {
        let conn = self.conn.lock().map_err(|_| anyhow!("store lock poisoned"))?;
        conn.execute(
            "INSERT OR REPLACE INTO meter_alert (id, json) VALUES (1, ?1)",
            [serde_json::to_string(s)?],
        )?;
        Ok(())
    }

    /// Whether any entry or voucher still refers to this photo file.
    pub fn meter_photo_referenced(&self, name: &str) -> anyhow::Result<bool> {
        let conn = self.conn.lock().map_err(|_| anyhow!("store lock poisoned"))?;
        let n: i64 = conn.query_row(
            "SELECT (SELECT COUNT(*) FROM meter_entries WHERE photo = ?1) \
                  + (SELECT COUNT(*) FROM meter_vouchers WHERE photo = ?1)",
            [name],
            |r| r.get(0),
        )?;
        Ok(n > 0)
    }
}

const ENTRY_COLS: &str = "id, ts_ms, kind, balance_kwh, loaded_kwh, amount_rand, voucher_id, \
photo, note, label, created_ms, role";
const VOUCHER_COLS: &str = "id, purchased_ms, vendor, amount_rand, kwh, service_rand, other_rand, \
token, photo, note, created_ms, role";

fn kind_str(k: EntryKind) -> &'static str {
    match k {
        EntryKind::Topup => "topup",
        EntryKind::Reading => "reading",
    }
}

/// Only the two Admin overrides are stored; a match is the absence of a label.
fn label_str(l: Option<Label>) -> anyhow::Result<Option<&'static str>> {
    match l {
        None => Ok(None),
        Some(Label::Discrepancy) => Ok(Some("discrepancy")),
        Some(Label::UnrecordedTopup) => Ok(Some("unrecorded_topup")),
        Some(Label::Match) => Err(anyhow!("a match is not stored as a label")),
    }
}

fn entry_row(r: &Row) -> rusqlite::Result<Entry> {
    let kind: String = r.get(2)?;
    let label: Option<String> = r.get(9)?;
    Ok(Entry {
        id: r.get(0)?,
        ts_ms: r.get(1)?,
        kind: if kind == "topup" { EntryKind::Topup } else { EntryKind::Reading },
        balance_kwh: r.get(3)?,
        loaded_kwh: r.get(4)?,
        amount_rand: r.get(5)?,
        voucher_id: r.get(6)?,
        photo: r.get(7)?,
        note: r.get(8)?,
        label: label.and_then(|l| match l.as_str() {
            "discrepancy" => Some(Label::Discrepancy),
            "unrecorded_topup" => Some(Label::UnrecordedTopup),
            _ => None,
        }),
        created_ms: r.get(10)?,
        role: r.get(11)?,
    })
}

fn voucher_row(r: &Row) -> rusqlite::Result<Voucher> {
    Ok(Voucher {
        id: r.get(0)?,
        purchased_ms: r.get(1)?,
        vendor: r.get(2)?,
        amount_rand: r.get(3)?,
        kwh: r.get(4)?,
        service_rand: r.get(5)?,
        other_rand: r.get(6)?,
        token: r.get(7)?,
        photo: r.get(8)?,
        note: r.get(9)?,
        created_ms: r.get(10)?,
        role: r.get(11)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn sample(ts: i64) -> Sample {
        Sample {
            ts,
            n: 6,
            pv1_w: 100.5,
            pv2_w: 200.25,
            pv_w: 300.75,
            load_w: 400.0,
            grid_w: -50.5,
            battery_w: 60.0,
            inverter_w: 410.0,
            soc: 55,
            battery_v: 52.4,
            battery_temp_c: 25.5,
            grid_v: 230.1,
            grid_hz: 50.01,
            grid_connected: true,
            inverter_state: 2,
            dc_temp_c: 40.0,
            radiator_temp_c: 35.0,
            fault_bits: 1 << 63 | 5,
            day_pv_kwh: 1.5,
            day_load_kwh: 2.5,
            day_grid_import_kwh: 0.5,
            day_grid_export_kwh: 0.25,
            day_battery_charge_kwh: 1.0,
            day_battery_discharge_kwh: 0.75,
            grid_v_min: Some(228.5),
            grid_v_max: Some(231.25),
            grid_hz_min: Some(49.95),
            grid_hz_max: Some(50.05),
        }
    }

    #[test]
    fn app_config_round_trip() {
        let (_d, store) = open_tmp();
        assert!(store.get_overrides().unwrap().is_empty());
        store.put_override("system", r#"{"name":"Home"}"#, 1000).unwrap();
        store.put_override("alerts", r#"{}"#, 1000).unwrap();
        store.put_override("system", r#"{"name":"Cabin"}"#, 2000).unwrap();
        let rows = store.get_overrides().unwrap();
        assert_eq!(rows, vec![("alerts".to_string(), "{}".to_string()), ("system".to_string(), r#"{"name":"Cabin"}"#.to_string())]);
        assert!(store.delete_override("system").unwrap());
        assert!(!store.delete_override("system").unwrap());
        assert_eq!(store.get_overrides().unwrap().len(), 1);
    }

    #[test]
    fn roles_and_sessions() {
        let (_d, store) = open_tmp();
        assert_eq!(store.password_hash(Role::Admin).unwrap(), None);
        assert_eq!(store.password_hash(Role::User).unwrap(), None);
        assert!(store.set_admin_hash_if_none("h1").unwrap());
        assert!(!store.set_admin_hash_if_none("h2").unwrap(), "second setup refused");
        store.set_user_hash("u1").unwrap();
        assert_eq!(store.password_hash(Role::User).unwrap().as_deref(), Some("u1"));
        assert_eq!(store.password_hash(Role::Admin).unwrap().as_deref(), Some("h1"));
        store.put_session("a", Role::Admin, 9_000).unwrap();
        store.put_session("u", Role::User, 5_000).unwrap();
        assert_eq!(store.session_role("a", 4_000).unwrap(), Some(Role::Admin));
        assert_eq!(store.session_role("u", 4_000).unwrap(), Some(Role::User));
        assert_eq!(store.session_role("u", 5_000).unwrap(), None, "expired");
        store.put_session("u", Role::User, 9_000).unwrap();
        store.set_user_hash("u2").unwrap();
        assert_eq!(store.session_role("u", 1).unwrap(), None, "new User password drops User sessions");
        assert_eq!(store.session_role("a", 1).unwrap(), Some(Role::Admin));
        store.delete_sessions(Role::Admin).unwrap();
        assert_eq!(store.session_role("a", 1).unwrap(), None);
        store.put_session("u", Role::User, 9_000).unwrap();
        store.remove_user_hash().unwrap();
        assert_eq!(store.password_hash(Role::User).unwrap(), None);
        assert_eq!(store.session_role("u", 1).unwrap(), None);
        store.put_session("t", Role::Admin, 9_000).unwrap();
        store.delete_session("t").unwrap();
        assert_eq!(store.session_role("t", 1).unwrap(), None);
    }

    #[test]
    fn reset_admin_keeps_user_password() {
        let (_d, store) = open_tmp();
        assert!(store.set_admin_hash_if_none("h").unwrap());
        store.set_user_hash("u").unwrap();
        store.put_session("a", Role::Admin, 9_000).unwrap();
        store.put_session("u", Role::User, 9_000).unwrap();
        store.reset_admin().unwrap();
        assert_eq!(store.password_hash(Role::Admin).unwrap(), None);
        assert_eq!(store.password_hash(Role::User).unwrap().as_deref(), Some("u"));
        assert_eq!(store.session_role("a", 1).unwrap(), None);
        assert_eq!(store.session_role("u", 1).unwrap(), None);
    }

    #[test]
    fn migration_4_keeps_admin_and_sessions() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("db.sqlite");
        {
            let conn = Connection::open(&path).unwrap();
            conn.execute_batch(&format!(
                "BEGIN; {MIGRATION_1} {MIGRATION_2} {MIGRATION_3} PRAGMA user_version = 3; COMMIT;"
            ))
            .unwrap();
            conn.execute("INSERT INTO admin (id, password_hash) VALUES (1, 'h')", []).unwrap();
            conn.execute("INSERT INTO sessions (token_hash, expires_ms) VALUES ('t', 9000)", []).unwrap();
        }
        let store = Store::open(&path).unwrap();
        assert_eq!(store.password_hash(Role::Admin).unwrap().as_deref(), Some("h"));
        assert_eq!(store.session_role("t", 1).unwrap(), Some(Role::Admin));
        assert_eq!(store.password_hash(Role::User).unwrap(), None);
        let version: i64 = store
            .conn
            .lock()
            .unwrap()
            .pragma_query_value(None, "user_version", |r| r.get(0))
            .unwrap();
        assert_eq!(version, SCHEMA_VERSION);
    }

    fn open_tmp() -> (tempfile::TempDir, Store) {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("sub/db.sqlite")).unwrap();
        (dir, store)
    }

    #[test]
    fn roundtrip_sample() {
        let (_d, store) = open_tmp();
        let s = sample(30);
        store.insert_sample(&s).unwrap();
        assert_eq!(store.history(0, 60, 500).unwrap(), vec![s]);
    }

    #[test]
    fn last_event_ms_per_kind() {
        let (_d, store) = open_tmp();
        assert_eq!(store.last_event_ms(EventKind::BackupShort).unwrap(), None);
        let ev = |ts_ms, kind| Event { id: None, ts_ms, kind, message: "m".into(), data: json!({}) };
        store.insert_event(&ev(5_000, EventKind::BackupShort)).unwrap();
        store.insert_event(&ev(9_000, EventKind::BackupShort)).unwrap();
        store.insert_event(&ev(7_000, EventKind::BackupShort)).unwrap();
        store.insert_event(&ev(12_000, EventKind::DailySummary)).unwrap();
        assert_eq!(store.last_event_ms(EventKind::BackupShort).unwrap(), Some(9_000));
        assert_eq!(store.last_event_ms(EventKind::DailySummary).unwrap(), Some(12_000));
        assert_eq!(store.last_event_ms(EventKind::GridLost).unwrap(), None);
    }

    #[test]
    fn events_skip_unknown_kind() {
        let (_d, store) = open_tmp();
        let ev = |ts_ms, kind| Event { id: None, ts_ms, kind, message: "m".into(), data: json!({}) };
        store.insert_event(&ev(1_000, EventKind::GridLost)).unwrap();
        store
            .conn
            .lock()
            .unwrap()
            .execute(
                "INSERT INTO events (ts_ms, kind, message, data) VALUES (2000, 'from_the_future', 'x', '{}')",
                [],
            )
            .unwrap();
        store.insert_event(&ev(3_000, EventKind::GridRestored)).unwrap();
        let got = store.events(0, 5_000).unwrap();
        let kinds: Vec<_> = got.iter().map(|e| e.kind).collect();
        assert_eq!(kinds, vec![EventKind::GridLost, EventKind::GridRestored]);
    }

    #[test]
    fn roundtrip_event() {
        let (_d, store) = open_tmp();
        let e = Event {
            id: None,
            ts_ms: 1234,
            kind: EventKind::GridLost,
            message: "grid lost".into(),
            data: json!({"v": 0.5, "list": [1, 2]}),
        };
        let id = store.insert_event(&e).unwrap();
        let got = store.events(0, 2000).unwrap();
        assert_eq!(got, vec![Event { id: Some(id), ..e }]);
        let conn = store.conn.lock().unwrap();
        let kind: String = conn
            .query_row("SELECT kind FROM events", [], |r| r.get(0))
            .unwrap();
        assert_eq!(kind, "grid_lost");
    }

    #[test]
    fn duplicate_ts_replaces() {
        let (_d, store) = open_tmp();
        store
            .insert_sample(&Sample {
                soc: 10,
                ..sample(30)
            })
            .unwrap();
        store
            .insert_sample(&Sample {
                soc: 20,
                ..sample(30)
            })
            .unwrap();
        let rows = store.history(0, 60, 500).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].soc, 20);
    }

    #[test]
    fn history_downsamples() {
        let (_d, store) = open_tmp();
        for i in 0..2880 {
            store.insert_sample(&sample(i * 30)).unwrap();
        }
        let to = 2880 * 30;
        let rows = store.history(0, to, 500).unwrap();
        assert!(!rows.is_empty() && rows.len() <= 500, "{}", rows.len());
        assert!(rows.iter().all(|s| s.ts >= 0 && s.ts <= to));
        assert!(rows.windows(2).all(|w| w[0].ts < w[1].ts));
        assert_eq!(rows.iter().map(|s| s.n).sum::<u32>(), 2880 * 6);
        assert_eq!(store.history(0, to, 5000).unwrap().len(), 2880);
    }

    #[test]
    fn history_bucket_keeps_outage() {
        let (_d, store) = open_tmp();
        for i in 0..2880 {
            let mut s = sample(i * 30);
            s.grid_connected = i != 1000;
            store.insert_sample(&s).unwrap();
        }
        let rows = store.history(0, 2880 * 30, 500).unwrap();
        assert_eq!(rows.iter().filter(|s| !s.grid_connected).count(), 1);
    }

    #[test]
    fn reopen_is_idempotent() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("db.sqlite");
        let a = Store::open(&path).unwrap();
        a.insert_sample(&sample(30)).unwrap();
        let b = Store::open(&path).unwrap();
        assert_eq!(b.history(0, 60, 500).unwrap().len(), 1);
    }

    fn count(store: &Store, from: i64, to: i64, max: usize) -> usize {
        store.history(from, to, max).unwrap().len()
    }

    #[test]
    fn history_never_exceeds_max_points() {
        let (_d, store) = open_tmp();
        for i in 0..=2880 {
            store.insert_sample(&sample(i * 30)).unwrap();
        }
        // exact-division bucket boundary, samples at both ends
        assert!(count(&store, 0, 86400, 720) <= 720);
        // raw-path boundary: span = 30 * max_points
        assert!(count(&store, 0, 30 * 100, 100) <= 100);
        assert!(count(&store, 0, 30 * 100 - 30, 100) <= 100);
        // unaligned from/to
        for max in [1, 7, 100, 500] {
            assert!(count(&store, 7, 86393, max) <= max, "max {max}");
        }
    }

    #[test]
    fn bucket_fault_bits_is_bitwise_or() {
        let (_d, store) = open_tmp();
        for (i, bits) in [0x1u64, 0x2, 0, 1 << 63].into_iter().enumerate() {
            store
                .insert_sample(&Sample {
                    fault_bits: bits,
                    ..sample(i as i64 * 30)
                })
                .unwrap();
        }
        let rows = store.history(0, 90, 1).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].fault_bits, 0x8000_0000_0000_0003);
    }

    fn user_version(store: &Store) -> i64 {
        store.conn.lock().unwrap().pragma_query_value(None, "user_version", |r| r.get(0)).unwrap()
    }

    #[test]
    fn migration_5_keeps_data() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("db.sqlite");
        {
            let conn = Connection::open(&path).unwrap();
            conn.execute_batch(&format!(
                "BEGIN; {MIGRATION_1} {MIGRATION_2} {MIGRATION_3} {MIGRATION_4} PRAGMA user_version = 4; COMMIT;"
            ))
            .unwrap();
            conn.execute("INSERT INTO samples (ts, n, pv1_w, pv2_w, pv_w, load_w, grid_w, battery_w, inverter_w, soc, battery_v, battery_temp_c, grid_v, grid_hz, grid_connected, inverter_state, dc_temp_c, radiator_temp_c, fault_bits, day_pv_kwh, day_load_kwh, day_grid_import_kwh, day_grid_export_kwh, day_battery_charge_kwh, day_battery_discharge_kwh, grid_v_min) VALUES (60, 2, 1,2,3,4,5,6,7, 55, 51.0, 20.0, 230.0, 50.0, 1, 2, 30.0, 31.0, 0, 1,2,3,4,5,6, 229.0)", []).unwrap();
            conn.execute("INSERT INTO events (ts_ms, kind, message, data) VALUES (1000, 'grid_lost', 'm', '{}')", []).unwrap();
            conn.execute("INSERT INTO settings_log (ts_ms, raw) VALUES (2000, '[1]')", []).unwrap();
            conn.execute("INSERT INTO app_config (section, data, updated_ms) VALUES ('s', '{}', 3000)", []).unwrap();
            conn.execute("INSERT INTO passwords (role, password_hash) VALUES ('admin', 'h')", []).unwrap();
            conn.execute("INSERT INTO sessions (token_hash, expires_ms, role) VALUES ('t', 9000, 'admin')", []).unwrap();
        }
        let store = Store::open(&path).unwrap();
        assert_eq!(user_version(&store), SCHEMA_VERSION);
        assert_eq!(store.last_sample().unwrap().unwrap().ts, 60);
        assert_eq!(store.events(0, 5000).unwrap().len(), 1);
        assert_eq!(store.latest_settings_raw().unwrap(), Some(vec![1]));
        assert_eq!(store.get_overrides().unwrap().len(), 1);
        assert_eq!(store.password_hash(Role::Admin).unwrap().as_deref(), Some("h"));
        assert_eq!(store.session_role("t", 1).unwrap(), Some(Role::Admin));
        assert!(store.devices().unwrap().is_empty());
        let id = store.add_device("Shed", "10.0.0.5", TOKEN, None, 7).unwrap();
        assert_eq!(store.device(id).unwrap().unwrap().name, "Shed");
        // Reopening changes nothing.
        drop(store);
        let store = Store::open(&path).unwrap();
        assert_eq!(user_version(&store), SCHEMA_VERSION);
        assert_eq!(store.devices().unwrap().len(), 1);
    }

    #[test]
    fn migration_6_keeps_devices() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("db.sqlite");
        {
            let conn = Connection::open(&path).unwrap();
            conn.execute_batch(&format!(
                "BEGIN; {MIGRATION_1} {MIGRATION_2} {MIGRATION_3} {MIGRATION_4} {MIGRATION_5} \
                 INSERT INTO devices (name, address, token, device_id, created_ms, update_state, \
                 update_started_ms, last_result) \
                 VALUES ('Shed', '10.0.0.5', '{TOKEN}', '02005e10a1c4', 1234, 'confirmed', 5678, 'update confirmed'); \
                 PRAGMA user_version = 5; COMMIT;"
            ))
            .unwrap();
        }
        let store = Store::open(&path).unwrap();
        assert_eq!(user_version(&store), SCHEMA_VERSION);
        let row = store.devices().unwrap().remove(0);
        let id = row.id;
        assert_eq!((row.name.as_str(), row.address.as_str(), row.token.as_str()), ("Shed", "10.0.0.5", TOKEN));
        assert_eq!((row.device_id.as_deref(), row.created_ms), (Some("02005e10a1c4"), 1234));
        assert_eq!((row.update_state.as_str(), row.last_result.as_deref()), ("confirmed", Some("update confirmed")));
        assert_eq!((row.pending_build, row.update_started_ms), (None, Some(5678)));
        // Which build that was isn't known, so nothing can undo it.
        assert_eq!((row.confirmed_build, row.unrecorded_build), (None, None));
        assert!(!store.record_confirmed(id, B1).unwrap());
        assert!(!store.undo_confirmed(id, B1, "x").unwrap());
        // A later update is confirmed, and goes back later.
        assert!(store.begin_update(id, B1, 1).unwrap());
        assert!(store.finish_update(id, "confirmed", "ok").unwrap());
        assert!(store.record_confirmed(id, B1).unwrap());
        assert!(store.undo_confirmed(id, B1, "later").unwrap());
        // So does one after a restart.
        drop(store);
        let store = Store::open(&path).unwrap();
        let row = store.device(id).unwrap().unwrap();
        assert_eq!((row.update_state.as_str(), row.last_result.as_deref()), ("rolled_back", Some("later")));
        assert!(store.begin_update(id, B2, 1).unwrap());
        assert!(store.finish_update(id, "rolled_back", "r").unwrap());
        let row = store.device(id).unwrap().unwrap();
        assert_eq!((row.update_state.as_str(), row.last_result.as_deref()), ("rolled_back", Some("r")));
        assert_eq!((row.device_id.as_deref(), row.token.as_str()), (Some("02005e10a1c4"), TOKEN));
    }

    #[test]
    fn the_confirmed_build_is_kept_only_while_it_counts() {
        let (_d, s, id) = with_device();
        let row = || s.device(id).unwrap().unwrap();
        for other in ["failed", "rolled_back"] {
            s.begin_update(id, B1, 1).unwrap();
            s.finish_update(id, other, "r").unwrap();
            assert_eq!(row().confirmed_build, None);
            assert!(!s.undo_confirmed(id, B1, "x").unwrap());
        }
        s.begin_update(id, B1, 1).unwrap();
        assert!(!s.undo_confirmed(id, B1, "x").unwrap());
        s.finish_update(id, "confirmed", "ok").unwrap();
        // Not before the device's record was seen to say so.
        assert_eq!((row().confirmed_build, row().unrecorded_build.as_deref()), (None, Some(B1)));
        assert!(!s.undo_confirmed(id, B1, "x").unwrap());
        assert!(!s.record_confirmed(id, B2).unwrap());
        assert!(!s.record_confirmed(999, B1).unwrap());
        assert!(s.record_confirmed(id, B1).unwrap());
        assert!(!s.record_confirmed(id, B1).unwrap());
        assert_eq!((row().confirmed_build.as_deref(), row().unrecorded_build), (Some(B1), None));
        assert!(!s.undo_confirmed(id, B2, "x").unwrap());
        assert!(!s.undo_confirmed(999, B1, "x").unwrap());
        assert!(!s.forget_confirmed(id, B2).unwrap());
        assert!(s.undo_confirmed(id, B1, "later").unwrap());
        assert_eq!((row().update_state.as_str(), row().last_result.as_deref()), ("rolled_back", Some("later")));
        assert_eq!(row().confirmed_build, None);
        assert!(!s.undo_confirmed(id, B1, "again").unwrap());

        for recorded in [false, true] {
            s.begin_update(id, B1, 1).unwrap();
            s.finish_update(id, "confirmed", "ok").unwrap();
            assert!(!recorded || s.record_confirmed(id, B1).unwrap());
            // The next update clears it.
            s.begin_update(id, B2, 1).unwrap();
            assert_eq!((row().confirmed_build, row().unrecorded_build), (None, None));
            s.finish_update(id, "confirmed", "ok").unwrap();
            assert!(!recorded || s.record_confirmed(id, B2).unwrap());
            assert!(!s.forget_confirmed(id, B1).unwrap());
            assert!(s.forget_confirmed(id, B2).unwrap());
            assert!(!s.forget_confirmed(id, B2).unwrap());
            assert!(!s.record_confirmed(id, B2).unwrap());
            assert!(!s.undo_confirmed(id, B2, "x").unwrap());
        }
        assert_eq!((row().update_state.as_str(), row().last_result.as_deref()), ("confirmed", Some("ok")));
    }

    #[test]
    fn a_migration_that_fails_part_way_is_rolled_back() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("db.sqlite");
        {
            let conn = Connection::open(&path).unwrap();
            conn.execute_batch(&format!(
                "BEGIN; {MIGRATION_1} {MIGRATION_2} {MIGRATION_3} {MIGRATION_4} PRAGMA user_version = 4; COMMIT;"
            ))
            .unwrap();
            // Two statements: the first succeeds, the second fails.
            let two = "CREATE TABLE half_done (x); INSERT INTO no_such_table VALUES (1);";
            assert!(apply_migration(&conn, 5, two).is_err());
        }
        // A fresh connection (the failed one was dropped) sees neither the
        // table nor the new version.
        let conn = Connection::open(&path).unwrap();
        let v: i64 = conn.pragma_query_value(None, "user_version", |r| r.get(0)).unwrap();
        assert_eq!(v, 4);
        let n: i64 = conn
            .query_row("SELECT COUNT(*) FROM sqlite_master WHERE name = 'half_done'", [], |r| r.get(0))
            .unwrap();
        assert_eq!(n, 0, "the first statement was rolled back");
        // And the real open still migrates it cleanly.
        drop(conn);
        assert_eq!(user_version(&Store::open(&path).unwrap()), SCHEMA_VERSION);
    }

    #[test]
    fn open_fails_when_a_migration_fails() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("db.sqlite");
        {
            let conn = Connection::open(&path).unwrap();
            conn.execute_batch(&format!(
                "BEGIN; {MIGRATION_1} {MIGRATION_2} {MIGRATION_3} {MIGRATION_4} PRAGMA user_version = 4; COMMIT;"
            ))
            .unwrap();
            // Already there, so migration 5's CREATE TABLE fails.
            conn.execute_batch("CREATE TABLE devices (x)").unwrap();
        }
        let err = match Store::open(&path) {
            Ok(_) => panic!("a failed migration must not open"),
            Err(e) => format!("{e:#}"),
        };
        assert!(err.contains("migrating database to schema 5"), "{err}");
        let conn = Connection::open(&path).unwrap();
        let v: i64 = conn.pragma_query_value(None, "user_version", |r| r.get(0)).unwrap();
        assert_eq!(v, 4);
        // And the table that was in the way is untouched.
        let n: i64 = conn.query_row("SELECT COUNT(*) FROM pragma_table_info('devices')", [], |r| r.get(0)).unwrap();
        assert_eq!(n, 1);
    }

    const TOKEN: &str = "sw1_0000000000000000000000000000000000000000000000000000000000000001";
    const B1: &str = "abababababababababababababababababababababababababababababababab";
    const B2: &str = "2222222222222222222222222222222222222222222222222222222222222222";

    fn with_device() -> (tempfile::TempDir, Store, i64) {
        let (d, s) = open_tmp();
        let id = s.add_device("Shed", "10.0.0.5", TOKEN, None, 100).unwrap();
        (d, s, id)
    }

    #[test]
    fn device_crud() {
        let (_d, s, id) = with_device();
        let row = s.device(id).unwrap().unwrap();
        assert_eq!(row.id, id);
        assert_eq!(row.name, "Shed");
        assert_eq!(row.address, "10.0.0.5");
        assert_eq!(row.token, TOKEN);
        assert_eq!(row.device_id, None);
        assert_eq!(row.created_ms, 100);
        assert_eq!(row.pending_build, None);
        assert_eq!(row.update_state, "idle");
        assert_eq!(row.update_started_ms, None);
        assert_eq!(row.last_result, None);
        let id2 = s.add_device("Roof", "roof.local", TOKEN, Some("02005e10a1c4"), 50).unwrap();
        assert_ne!(id, id2);
        let all = s.devices().unwrap();
        assert_eq!(all.iter().map(|d| d.id).collect::<Vec<_>>(), vec![id, id2]);
        assert_eq!(all[1].device_id.as_deref(), Some("02005e10a1c4"));
        assert!(s.device(999).unwrap().is_none());
        assert!(s.edit_device(id, "Shed 2", "10.0.0.6", Some("sw1_new")).unwrap());
        let row = s.device(id).unwrap().unwrap();
        assert_eq!((row.name.as_str(), row.address.as_str(), row.token.as_str()), ("Shed 2", "10.0.0.6", "sw1_new"));
        assert!(!s.edit_device(999, "x", "y", None).unwrap());
        assert!(s.delete_device(id).unwrap());
        assert!(!s.delete_device(id).unwrap());
        assert!(s.device(id).unwrap().is_none());
        assert_eq!(s.devices().unwrap().len(), 1);
    }

    #[test]
    fn deleted_ids_are_not_reused() {
        let (_d, s, id) = with_device();
        assert!(s.delete_device(id).unwrap());
        let id2 = s.add_device("B", "b", TOKEN, None, 1).unwrap();
        assert!(id2 > id);
    }

    #[test]
    fn edit_without_token_keeps_it() {
        let (_d, s, id) = with_device();
        assert!(s.edit_device(id, "Renamed", "10.0.0.9", None).unwrap());
        let row = s.device(id).unwrap().unwrap();
        assert_eq!(row.token, TOKEN);
        assert_eq!(row.name, "Renamed");
        assert_eq!(row.address, "10.0.0.9");
    }

    #[test]
    fn begin_update_is_exclusive() {
        let (_d, s, id) = with_device();
        assert!(s.begin_update(id, B1, 1000).unwrap());
        let row = s.device(id).unwrap().unwrap();
        assert_eq!(row.pending_build.as_deref(), Some(B1));
        assert_eq!(row.update_state, "uploading");
        assert_eq!(row.update_started_ms, Some(1000));
        assert!(!s.begin_update(id, B2, 2000).unwrap());
        let row = s.device(id).unwrap().unwrap();
        assert_eq!(row.pending_build.as_deref(), Some(B1));
        assert_eq!(row.update_started_ms, Some(1000));
        assert!(!s.begin_update(999, B1, 1).unwrap());
    }

    #[test]
    fn begin_update_refuses_a_malformed_build_id() {
        let (_d, s, id) = with_device();
        assert!(s.begin_update(id, "../x", 1).is_err());
        assert!(s.begin_update(id, &B1.to_uppercase(), 1).is_err());
        assert_eq!(s.device(id).unwrap().unwrap().pending_build, None);
    }

    #[test]
    fn update_lifecycle_and_last_result() {
        let (_d, s, id) = with_device();
        s.begin_update(id, B1, 1000).unwrap();
        assert!(s.set_update_state(id, "restarting").unwrap());
        let row = s.device(id).unwrap().unwrap();
        assert_eq!(row.update_state, "restarting");
        assert_eq!(row.pending_build.as_deref(), Some(B1));
        assert_eq!(row.update_started_ms, Some(1000));
        assert!(s.set_update_state(id, "trial").unwrap());
        assert!(s.finish_update(id, "failed", "device refused").unwrap());
        let row = s.device(id).unwrap().unwrap();
        assert_eq!(row.update_state, "failed");
        assert_eq!(row.last_result.as_deref(), Some("device refused"));
        assert_eq!(row.pending_build, None);
        // A new update starts clean and clears the old result.
        assert!(s.begin_update(id, B2, 5000).unwrap());
        let row = s.device(id).unwrap().unwrap();
        assert_eq!(row.last_result, None);
        assert_eq!(row.update_state, "uploading");
        assert_eq!(row.update_started_ms, Some(5000));
        assert!(!s.set_update_state(999, "idle").unwrap());
        assert!(!s.finish_update(999, "failed", "x").unwrap());
    }

    #[test]
    fn update_states_are_checked() {
        let (_d, s, id) = with_device();
        assert!(s.begin_update(id, B1, 1).unwrap());
        for ok in ["idle", "uploading", "restarting", "trial", "confirmed", "rolled_back", "failed"] {
            assert!(s.set_update_state(id, ok).unwrap(), "{ok}");
        }
        assert!(s.set_update_state(id, "weird").is_err());
        assert!(s.finish_update(id, "weird", "x").is_err());
        assert_eq!(s.device(id).unwrap().unwrap().update_state, "failed");
    }

    #[test]
    fn set_and_finish_do_nothing_unless_an_update_is_pending() {
        let (_d, s, id) = with_device();
        assert!(!s.set_update_state(id, "trial").unwrap());
        assert!(!s.finish_update(id, "confirmed", "ok").unwrap());
        let row = s.device(id).unwrap().unwrap();
        assert_eq!((row.update_state.as_str(), row.last_result), ("idle", None));
        // After an update has settled, a late call cannot change the result.
        s.begin_update(id, B1, 1).unwrap();
        assert!(s.finish_update(id, "failed", "device refused").unwrap());
        assert!(!s.finish_update(id, "confirmed", "late").unwrap());
        assert!(!s.set_update_state(id, "trial").unwrap());
        let row = s.device(id).unwrap().unwrap();
        assert_eq!(row.update_state, "failed");
        assert_eq!(row.last_result.as_deref(), Some("device refused"));
    }

    #[test]
    fn finish_accepts_only_final_states() {
        let (_d, s, id) = with_device();
        s.begin_update(id, B1, 1).unwrap();
        for bad in ["idle", "uploading", "restarting", "trial"] {
            assert!(s.finish_update(id, bad, "x").is_err(), "{bad}");
        }
        let row = s.device(id).unwrap().unwrap();
        assert_eq!(row.pending_build.as_deref(), Some(B1));
        assert_eq!(row.update_state, "uploading");
        for ok in ["confirmed", "rolled_back", "failed"] {
            assert!(s.begin_update(id, B1, 1).unwrap() || ok == "confirmed");
            assert!(s.finish_update(id, ok, "r").unwrap(), "{ok}");
            assert_eq!(s.device(id).unwrap().unwrap().update_state, ok);
            assert_eq!(s.device(id).unwrap().unwrap().pending_build, None);
        }
    }

    #[test]
    fn delete_and_edit_are_refused_while_pending() {
        let (_d, s, id) = with_device();
        s.begin_update(id, B1, 1000).unwrap();
        assert!(!s.delete_device(id).unwrap());
        assert!(!s.edit_device(id, "New", "new", Some("t")).unwrap());
        let row = s.device(id).unwrap().unwrap();
        assert_eq!((row.name.as_str(), row.address.as_str(), row.token.as_str()), ("Shed", "10.0.0.5", TOKEN));
        assert_eq!(s.try_edit_device(id, "n", "a", None).unwrap(), DeviceChange::UpdatePending);
        assert_eq!(s.try_delete_device(id).unwrap(), DeviceChange::UpdatePending);
        assert_eq!(s.try_edit_device(999, "n", "a", None).unwrap(), DeviceChange::NotFound);
        assert_eq!(s.try_delete_device(999).unwrap(), DeviceChange::NotFound);
        s.finish_update(id, "confirmed", "ok").unwrap();
        assert_eq!(s.try_edit_device(id, "New", "new", None).unwrap(), DeviceChange::Done);
        assert_eq!(s.try_delete_device(id).unwrap(), DeviceChange::Done);
    }

    #[test]
    fn pin_device_id_never_replaces_a_different_one() {
        let (_d, s, id) = with_device();
        assert!(s.pin_device_id(id, "aaaaaaaaaaaa", "10.0.0.5", TOKEN).unwrap());
        assert_eq!(s.device(id).unwrap().unwrap().device_id.as_deref(), Some("aaaaaaaaaaaa"));
        assert!(s.pin_device_id(id, "aaaaaaaaaaaa", "10.0.0.5", TOKEN).unwrap(), "same again still matches");
        assert!(!s.pin_device_id(id, "bbbbbbbbbbbb", "10.0.0.5", TOKEN).unwrap());
        assert_eq!(s.device(id).unwrap().unwrap().device_id.as_deref(), Some("aaaaaaaaaaaa"));
        assert!(!s.pin_device_id(999, "aaaaaaaaaaaa", "10.0.0.5", TOKEN).unwrap());
    }

    #[test]
    fn pin_device_id_needs_the_address_and_token_it_was_seen_with() {
        let (_d, s, id) = with_device();
        for pinned in [false, true] {
            assert!(!s.pin_device_id(id, "aaaaaaaaaaaa", "10.0.0.6", TOKEN).unwrap());
            assert!(!s.pin_device_id(id, "aaaaaaaaaaaa", "10.0.0.5", "sw1_other").unwrap());
            if !pinned {
                assert_eq!(s.device(id).unwrap().unwrap().device_id, None);
                assert!(s.pin_device_id(id, "aaaaaaaaaaaa", "10.0.0.5", TOKEN).unwrap());
            }
        }
    }

    #[test]
    fn editing_address_or_token_keeps_the_pin() {
        let (_d, s, id) = with_device();
        s.pin_device_id(id, "aaaaaaaaaaaa", "10.0.0.5", TOKEN).unwrap();
        s.edit_device(id, "Shed", "10.9.9.9", Some("sw1_other")).unwrap();
        assert_eq!(s.device(id).unwrap().unwrap().device_id.as_deref(), Some("aaaaaaaaaaaa"));
        assert!(!s.pin_device_id(id, "bbbbbbbbbbbb", "10.9.9.9", "sw1_other").unwrap());
    }

    #[test]
    fn duplicates_are_allowed_in_storage() {
        let (_d, s, _id) = with_device();
        s.add_device("Same", "10.0.0.5", TOKEN, Some("aaaaaaaaaaaa"), 1).unwrap();
        s.add_device("Same", "10.0.0.5", TOKEN, Some("aaaaaaaaaaaa"), 1).unwrap();
        assert_eq!(s.devices().unwrap().len(), 3);
    }

    #[test]
    fn device_row_debug_hides_the_token() {
        let (_d, s, id) = with_device();
        let row = s.device(id).unwrap().unwrap();
        let shown = format!("{row:?} {:?}", s.devices().unwrap());
        assert!(!shown.contains(TOKEN));
        assert!(!shown.contains("sw1_"));
        assert!(shown.contains("Shed"));
    }

    #[test]
    fn newer_schema_is_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("db.sqlite");
        Store::open(&path).unwrap();
        Connection::open(&path)
            .unwrap()
            .pragma_update(None, "user_version", 99)
            .unwrap();
        assert!(Store::open(&path).is_err());
    }

    fn put_ev(store: &Store, ts: i64, kind: EventKind, data: serde_json::Value) {
        store.insert_event(&Event { id: None, ts_ms: ts, kind, message: "m".into(), data }).unwrap();
    }

    #[test]
    fn open_outage_ignores_samples_and_pairs_restore() {
        let (_d, store) = open_tmp();
        let ts = |o: Option<(i64, serde_json::Value)>| o.map(|(t, _)| t);
        assert_eq!(ts(store.open_outage().unwrap()), None);
        put_ev(&store, 100, EventKind::GridLost, json!({}));
        assert_eq!(ts(store.open_outage().unwrap()), Some(100));
        // A grid-connected sample no longer closes it (a restart notice does).
        store.insert_sample(&Sample { grid_connected: true, ..sample(150) }).unwrap();
        assert_eq!(ts(store.open_outage().unwrap()), Some(100));
        put_ev(&store, 200, EventKind::GridRestored, json!({}));
        assert_eq!(ts(store.open_outage().unwrap()), None);
        put_ev(&store, 300, EventKind::SocBelow, json!({}));
        put_ev(&store, 400, EventKind::GridLost, json!({}));
        assert_eq!(ts(store.open_outage().unwrap()), Some(400));
    }

    #[test]
    fn open_outage_returns_data() {
        let (_d, store) = open_tmp();
        put_ev(&store, 100, EventKind::GridLost, json!({}));
        put_ev(&store, 500, EventKind::GridLost, json!({"restart": true, "start_ms": 90}));
        let (t, d) = store.open_outage().unwrap().unwrap();
        assert_eq!(t, 500);
        assert_eq!(d["start_ms"], 90);
    }

    #[test]
    fn last_sample_and_first_grid_up_after() {
        let (_d, store) = open_tmp();
        assert!(store.last_sample().unwrap().is_none());
        store.insert_sample(&Sample { grid_connected: true, ..sample(90) }).unwrap();
        store.insert_sample(&Sample { grid_connected: false, ..sample(120) }).unwrap();
        store.insert_sample(&Sample { grid_connected: true, ..sample(150) }).unwrap();
        store.insert_sample(&Sample { grid_connected: true, ..sample(180) }).unwrap();
        assert_eq!(store.last_sample().unwrap().unwrap().ts, 180);
        assert_eq!(store.grid_back_sample_after(100).unwrap(), Some(150));
        assert_eq!(store.grid_back_sample_after(180).unwrap(), None);
        // A blip: up between downs is not the restore.
        store.insert_sample(&Sample { grid_connected: false, ..sample(210) }).unwrap();
        assert_eq!(store.grid_back_sample_after(100).unwrap(), None);
    }

    #[test]
    fn migration_2_adds_columns_and_table() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("db.sqlite");
        {
            // A database as schema 1 left it, with one sample in it.
            let conn = Connection::open(&path).unwrap();
            conn.execute_batch(&format!("BEGIN; {MIGRATION_1} PRAGMA user_version = 1; COMMIT;"))
                .unwrap();
            conn.execute(
                "INSERT INTO samples VALUES (30,6,1,2,3,4,5,6,7,55,52.4,25.5,230.1,50.01,1,2,40,35,0,\
                 1.5,2.5,0.5,0.25,1.0,0.75)",
                [],
            )
            .unwrap();
        }
        let store = Store::open(&path).unwrap();
        let rows = store.history(0, 60, 500).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].soc, 55);
        assert_eq!(
            (rows[0].grid_v_min, rows[0].grid_v_max, rows[0].grid_hz_min, rows[0].grid_hz_max),
            (None, None, None, None)
        );
        let version: i64 = store
            .conn
            .lock()
            .unwrap()
            .pragma_query_value(None, "user_version", |r| r.get(0))
            .unwrap();
        assert_eq!(version, SCHEMA_VERSION);
        store.insert_settings_raw(1000, &[1, 2, 3]).unwrap();
        assert_eq!(store.latest_settings_raw().unwrap(), Some(vec![1, 2, 3]));
        // Reopening a schema-2 database is a no-op.
        drop(store);
        assert_eq!(Store::open(&path).unwrap().history(0, 60, 500).unwrap().len(), 1);
    }

    #[test]
    fn settings_history_includes_baseline() {
        let (_d, store) = open_tmp();
        assert_eq!(store.latest_settings_raw().unwrap(), None);
        for (ts, v) in [(1000, 1u16), (2000, 2), (3000, 3)] {
            store.insert_settings_raw(ts, &[v, 0]).unwrap();
        }
        let h = store.settings_history(2500, 4000).unwrap();
        assert_eq!(h, vec![(2000, vec![2, 0]), (3000, vec![3, 0])]);
        assert_eq!(store.latest_settings_raw().unwrap(), Some(vec![3, 0]));
        // No row before `from`: no baseline. Rows after `to` are left out.
        assert_eq!(store.settings_history(0, 1500).unwrap(), vec![(1000, vec![1, 0])]);
    }

    #[test]
    fn store_health_minmax_and_sags() {
        let (_d, store) = open_tmp();
        assert_eq!(store.health(0, 1000).unwrap(), Health::default());
        let rows = [
            // (ts, grid_v, v_min, v_max, connected, battery_v, fault_bits)
            (30, 220.0, Some(205.0), Some(231.0), true, 51.0, 1u64),
            (60, 232.0, Some(230.0), Some(255.5), true, 53.5, 4),
            // stored before migration 2: no extremes, falls back to grid_v
            (90, 200.0, None, None, true, 52.0, 0),
            // off grid: left out of the grid extremes
            (120, 0.0, None, None, false, 50.0, 0),
            // outside the range
            (2000, 100.0, Some(100.0), Some(300.0), true, 40.0, 8),
        ];
        for (ts, grid_v, lo, hi, connected, battery_v, fault_bits) in rows {
            store
                .insert_sample(&Sample {
                    grid_v,
                    grid_v_min: lo,
                    grid_v_max: hi,
                    grid_hz_min: lo.map(|_| 49.9),
                    grid_hz_max: hi.map(|_| 50.2),
                    grid_connected: connected,
                    battery_v,
                    fault_bits,
                    ..sample(ts)
                })
                .unwrap();
        }
        let h = store.health(0, 1000).unwrap();
        assert_eq!(h.grid_v, Some(MinMax { min: 200.0, max: 255.5 }));
        assert_eq!(h.sags, vec![(30, 205.0)]);
        assert_eq!(h.swells, vec![(60, 255.5)]);
        assert_eq!(h.battery_v, Some(MinMax { min: 50.0, max: 53.5 }));
        let hz = h.grid_hz.unwrap();
        assert!((hz.min - 49.9).abs() < 1e-4 && (hz.max - 50.2).abs() < 1e-4, "{hz:?}");
        assert_eq!(h.fault_bits, 5);
        assert_eq!(h.dc_temp_c, Some(MinMax { min: 40.0, max: 40.0 }));
        // rows 30 and 60 have extremes; 90 (old) and 120 (off grid) don't
        assert_eq!((h.extremes_samples, h.connected_samples, h.extremes_since), (2, 3, Some(30)));
    }

    #[test]
    fn store_health_old_rows_have_no_extremes() {
        let (_d, store) = open_tmp();
        for ts in [30, 60] {
            store
                .insert_sample(&Sample { grid_v_min: None, grid_v_max: None, grid_hz_min: None, grid_hz_max: None, ..sample(ts) })
                .unwrap();
        }
        let h = store.health(0, 100).unwrap();
        assert_eq!((h.extremes_samples, h.connected_samples, h.extremes_since), (0, 2, None));
        assert!(h.sags.is_empty() && h.swells.is_empty());
        assert!(h.grid_v.is_some(), "falls back to grid_v");
    }

    #[test]
    fn store_health_returns_one_past_200_sags() {
        let (_d, store) = open_tmp();
        for i in 0..250 {
            store.insert_sample(&Sample { grid_v_min: Some(200.0), ..sample(i * 30) }).unwrap();
        }
        let h = store.health(0, 250 * 30).unwrap();
        // 201 = "more than 200"
        assert_eq!(h.sags.len(), 201);
        assert_eq!(h.sags.first().unwrap().0, 49 * 30);
        assert_eq!(h.sags.last().unwrap().0, 249 * 30);
    }

    #[test]
    fn bucket_grid_extremes_are_min_max() {
        let (_d, store) = open_tmp();
        for (i, (lo, hi)) in [(Some(220.0), Some(235.0)), (None, None), (Some(205.0), Some(231.0))]
            .into_iter()
            .enumerate()
        {
            store
                .insert_sample(&Sample {
                    grid_v_min: lo,
                    grid_v_max: hi,
                    ..sample(i as i64 * 30)
                })
                .unwrap();
        }
        let rows = store.history(0, 90, 1).unwrap();
        assert_eq!((rows[0].grid_v_min, rows[0].grid_v_max), (Some(205.0), Some(235.0)));
    }

    fn new_reading(ts_ms: i64, balance: f64) -> NewEntry {
        NewEntry {
            ts_ms,
            kind: EntryKind::Reading,
            balance_kwh: Some(balance),
            loaded_kwh: None,
            amount_rand: None,
            voucher_id: None,
            photo: None,
            note: None,
        }
    }

    fn new_topup(ts_ms: i64, loaded: f64, voucher_id: Option<i64>) -> NewEntry {
        NewEntry {
            ts_ms,
            kind: EntryKind::Topup,
            balance_kwh: None,
            loaded_kwh: Some(loaded),
            amount_rand: None,
            voucher_id,
            photo: None,
            note: None,
        }
    }

    fn new_voucher() -> NewVoucher {
        NewVoucher {
            purchased_ms: 100,
            vendor: None,
            amount_rand: Some(100.0),
            kwh: Some(40.0),
            service_rand: None,
            other_rand: None,
            token: None,
            photo: None,
            note: None,
        }
    }

    #[test]
    fn meter_entries_round_trip() {
        let (_d, store) = open_tmp();
        let reading = store.add_meter_entry(&new_reading(1_000, 170.0), "admin", 9).unwrap();
        let topup = store.add_meter_entry(&new_topup(500, 50.0, None), "user", 8).unwrap();
        let all = store.meter_entries().unwrap();
        assert_eq!(all.iter().map(|e| e.id).collect::<Vec<_>>(), vec![topup, reading]);
        assert_eq!((all[0].kind, all[0].loaded_kwh, all[0].role.as_str()), (EntryKind::Topup, Some(50.0), "user"));
        assert_eq!((all[1].balance_kwh, all[1].role.as_str(), all[1].created_ms), (Some(170.0), "admin", 9));
        assert!(all.iter().all(|e| e.label.is_none()));

        assert!(store.edit_meter_entry(reading, &new_reading(1_000, 170.0), Some(Label::Discrepancy)).unwrap());
        let e = &store.meter_entries().unwrap()[1];
        assert_eq!(e.label, Some(Label::Discrepancy));
        assert!(!store.edit_meter_entry(999, &new_reading(1, 1.0), None).unwrap());

        let gone = store.delete_meter_entry(reading).unwrap().unwrap();
        assert_eq!(gone.id, reading);
        assert!(store.delete_meter_entry(reading).unwrap().is_none());
    }

    #[test]
    fn voucher_loaded_once() {
        let (_d, store) = open_tmp();
        let v = store.add_meter_voucher(&new_voucher(), "admin", 1).unwrap();
        store.add_meter_entry(&new_topup(200, 40.0, Some(v)), "admin", 2).unwrap();
        assert!(store.add_meter_entry(&new_topup(300, 40.0, Some(v)), "admin", 3).is_err());
        assert!(store.delete_meter_voucher(v).is_err());
        assert_eq!(store.meter_vouchers().unwrap().len(), 1);
        let other = store.add_meter_voucher(&new_voucher(), "admin", 1).unwrap();
        assert_eq!(store.delete_meter_voucher(other).unwrap().unwrap().id, other);
    }

    #[test]
    fn meter_settings_default_then_put() {
        let (_d, store) = open_tmp();
        assert_eq!(store.meter_settings().unwrap(), MeterSettings::default());
        let s = MeterSettings { floor_kwh: Some(80.0), ..MeterSettings::default() };
        store.put_meter_settings(&s).unwrap();
        assert_eq!(store.meter_settings().unwrap(), s);
    }

    #[test]
    fn alert_state_survives_reload() {
        use crate::meter::Stage;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("db.sqlite");
        let state = AlertState {
            stage: Stage::Reminding,
            sent: Stage::Reminding,
            last_sent_day: chrono::NaiveDate::from_ymd_opt(2026, 12, 5),
            armed_entry: Some(3),
        };
        {
            let store = Store::open(&path).unwrap();
            assert_eq!(store.meter_alert_state().unwrap(), AlertState::default());
            store.put_meter_alert_state(&state).unwrap();
        }
        assert_eq!(Store::open(&path).unwrap().meter_alert_state().unwrap(), state);
    }

    #[test]
    fn meter_photo_reference_check() {
        let (_d, store) = open_tmp();
        let mut r = new_reading(1, 1.0);
        r.photo = Some("a.jpg".into());
        store.add_meter_entry(&r, "open", 1).unwrap();
        assert!(store.meter_photo_referenced("a.jpg").unwrap());
        assert!(!store.meter_photo_referenced("b.jpg").unwrap());
    }

    #[test]
    fn migration_8_from_7() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("db.sqlite");
        {
            let conn = Connection::open(&path).unwrap();
            conn.execute_batch(&format!(
                "BEGIN; {MIGRATION_1} {MIGRATION_2} {MIGRATION_3} {MIGRATION_4} {MIGRATION_5} \
                 {MIGRATION_6} {MIGRATION_7} PRAGMA user_version = 7; COMMIT;"
            ))
            .unwrap();
        }
        let store = Store::open(&path).unwrap();
        assert_eq!(user_version(&store), 8);
        assert!(store.meter_entries().unwrap().is_empty());
    }
}

# Sunsynk Monitor Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** A single Rust binary that polls a Sunsynk-5K-SG01LP1 over RS-485 every second (read-only), stores 30-second rows in SQLite, serves a live Svelte dashboard, and posts alerts to Discord.

**Architecture:** One tokio process. A poller task owns the serial port and emits a `Tick` every second onto a broadcast channel; an aggregator task writes 30 s `Sample`s to SQLite; an alert task turns ticks into `Event`s (stored + sent to a Discord webhook); an axum server streams ticks over SSE and serves history/events plus the Svelte app embedded with rust-embed.

**Tech Stack:** Rust (stable, edition 2021): tokio, tokio-serial, tokio-modbus (RTU), axum, rusqlite (`bundled`), reqwest (rustls), serde/serde_json/toml, rust-embed, clap, tracing, anyhow/thiserror; dev: tempfile, wiremock, tower. Frontend: Vite + Svelte 5 + TypeScript, uPlot, vitest. Use current crate/package versions at implementation time; `Cargo.lock` and `package-lock.json` are committed.

**Spec:** `docs/superpowers/specs/2026-11-13-sunsynk-monitor-design.md` — read it before starting any task.

## Global Constraints

- **Read-only:** the only Modbus function used anywhere is 0x03 (read holding registers). No code path may issue a Modbus write.
- Serial defaults: `/dev/ttyUSB0`, 9600 baud, 8N1, slave ID 1, request timeout 500 ms.
- Poll every 1000 ms; missed ticks are skipped, never queued (`MissedTickBehavior::Skip`).
- Read blocks: **59–116 (58 regs)** and **150–194 (45 regs)**.
- Store one `samples` row per 30 s window: power fields averaged, all other fields latest; windows with no good readings are not written.
- Alerts never fire from the state observed at startup (except comms-lost, which is a real condition).
- Discord failures never block polling, storage or the web server.
- HTTP binds `0.0.0.0:8080`, no auth.
- Config file `/etc/sunsynk-monitor/config.toml`; DB `/var/lib/sunsynk-monitor/sunsynk.db` (WAL).
- UI: dark theme, responsive to phone width (≥ 360 px, no horizontal scroll).
- Timestamps: Rust/JSON use unix milliseconds (`ts_ms`) for ticks/events and unix seconds (`ts`) for samples.

## Review Focus

1. **Garbage frames while the inverter boots or the bus is noisy** (SOC 0 or > 100, battery voltage 0) — expect the reading to be rejected as implausible, not to fire a "battery below 20%" alert. Test in Task 2.
2. **Moxa unplugged / replugged mid-run** — expect one "comms lost" and one "comms restored", automatic reconnect, no crash, no alert storm. Tests in Tasks 5 and 8.
3. **Discord unreachable or webhook wrong** — expect events still stored and shown in the event log; polling unaffected. Test in Task 9.
4. **Dashboard tab left open across a server restart** — expect it to reconnect by itself and show "stale" (red) while disconnected. Test in Task 12.
5. **System clock jumps backwards (NTP) or a duplicate window timestamp** — expect no panic and no duplicate-key error; the row is replaced. Tests in Tasks 6 and 7.

---

## File Structure

```
Cargo.toml, build.rs            build.rs ensures web/dist exists for rust-embed
src/main.rs                     CLI: `run` (default) and `probe`
src/config.rs                   Config structs, load + defaults + env override
src/reading.rs                  Reading struct (+ derived helpers)
src/registers.rs                block constants, decode(), fault codes, plausibility
src/source/mod.rs               Source enum (Modbus | Sim | Scripted[test])
src/source/modbus.rs            Modbus RTU client over tokio-serial
src/source/sim.rs               deterministic simulator
src/poller.rs                   Tick, CommsStatus, Hub, run_poller()
src/aggregate.rs                Sample, Aggregator
src/store.rs                    SQLite schema/migrations, inserts, queries
src/event.rs                    Event, EventKind
src/alerts.rs                   AlertEngine
src/discord.rs                  embed_for(), DiscordNotifier
src/web.rs                      axum router, handlers, SSE, embedded assets
src/app.rs                      wires tasks together; run(config)
tests/app_integration.rs        end-to-end with simulator
web/                            Vite + Svelte app (see Tasks 12–14)
deploy/                         systemd unit, udev rule, example config
docs/hardware.md                RS-485 bring-up findings (Task 4)
Makefile, README.md
```

---

### Task 1: Toolchain, repo, and config

**Files:**
- Create: `.gitignore`, `Cargo.toml`, `build.rs`, `src/main.rs`, `src/config.rs`, `deploy/config.example.toml`

**Interfaces:**
- Produces:
  - `config::Config { serial: SerialConfig, poll: PollConfig, storage: StorageConfig, http: HttpConfig, discord: DiscordConfig, alerts: AlertsConfig }`, all `#[derive(Deserialize, Clone, Debug)]` with `#[serde(default)]`.
  - `SerialConfig { port: String, baud: u32, slave_id: u8, timeout_ms: u64 }` — `port == "simulate"` selects the simulator.
  - `PollConfig { interval_ms: u64, store_every_s: u32 }`
  - `StorageConfig { path: PathBuf }`, `HttpConfig { bind: String }`, `DiscordConfig { webhook_url: Option<String> }`
  - `AlertsConfig { grid_debounce_s: u64, soc_thresholds: Vec<u8>, soc_hysteresis: u8, soc_notify_recovery: bool, faults: bool, comms_lost_after_s: u64 }`
  - `Config::load(path: &Path) -> anyhow::Result<Config>`; env var `SUNSYNK_DISCORD_WEBHOOK` overrides `discord.webhook_url`.

- [ ] **Step 1: Install toolchains (no sudo needed)**

Run: `curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y` then `source ~/.cargo/env && cargo --version`.
Install Node 22 LTS user-locally via fnm: `curl -fsSL https://fnm.vercel.app/install | bash`, then `fnm install 22 && node --version`.
Expected: cargo and `v22.x` print versions.

- [ ] **Step 2: Ask the user to add themselves to `dialout`**

The user runs `! sudo usermod -aG dialout dale` and logs out/in (needed for `probe` in Task 3/4). Do not block other tasks on this.

- [ ] **Step 3: `git init`, `.gitignore` (`/target`, `web/node_modules`, `web/dist`, `.superpowers/`, `*.db*`), `cargo init --name sunsynk-monitor`, add dependencies; `build.rs` does `std::fs::create_dir_all("web/dist")`.**

- [ ] **Step 4: Write failing tests in `src/config.rs`**

```rust
#[test]
fn defaults_match_spec() {
    let c: Config = toml::from_str("").unwrap();
    assert_eq!(c.serial.port, "/dev/ttyUSB0");
    assert_eq!((c.serial.baud, c.serial.slave_id, c.serial.timeout_ms), (9600, 1, 500));
    assert_eq!((c.poll.interval_ms, c.poll.store_every_s), (1000, 30));
    assert_eq!(c.storage.path, PathBuf::from("/var/lib/sunsynk-monitor/sunsynk.db"));
    assert_eq!(c.http.bind, "0.0.0.0:8080");
    assert_eq!(c.discord.webhook_url, None);
    assert_eq!(c.alerts.soc_thresholds, vec![50, 20]);
    assert_eq!((c.alerts.grid_debounce_s, c.alerts.soc_hysteresis, c.alerts.comms_lost_after_s), (5, 5, 60));
    assert!(c.alerts.soc_notify_recovery && c.alerts.faults);
}

#[test]
fn partial_file_overrides_only_given_keys() {
    let c: Config = toml::from_str("[serial]\nport = \"simulate\"\n[alerts]\nsoc_thresholds = [40]").unwrap();
    assert_eq!(c.serial.port, "simulate");
    assert_eq!(c.serial.baud, 9600);
    assert_eq!(c.alerts.soc_thresholds, vec![40]);
}
```

- [ ] **Step 5: Run `cargo test config` — expect FAIL (types missing).**
- [ ] **Step 6: Implement config types with `Default` impls holding the spec values; `Config::load` reads the file (missing file → error naming the path) and applies the env override.**
- [ ] **Step 7: Run `cargo test config` — expect PASS. Write `deploy/config.example.toml` (copy of the spec's config block).**
- [ ] **Step 8: Commit** — `git add -A && git commit -m "chore: scaffold project and config"`. (The spec and this plan are committed in this first commit too.)

---

### Task 2: Reading struct and register decoding

**Files:**
- Create: `src/reading.rs`, `src/registers.rs`

**Interfaces:**
- Produces:
  - `reading::Reading` — `#[derive(Clone, Debug, PartialEq, Serialize)]`, fields: `ts_ms: i64, inverter_state: u16, grid_connected: bool, grid_voltage: f32, grid_frequency: f32, grid_power_w: i32, inverter_voltage: f32, inverter_power_w: i32, load_power_w: i32, pv1_voltage: f32, pv1_current: f32, pv1_power_w: i32, pv2_voltage: f32, pv2_current: f32, pv2_power_w: i32, battery_soc: u8, battery_voltage: f32, battery_current_a: f32, battery_power_w: i32, battery_temp_c: f32, dc_temp_c: f32, radiator_temp_c: f32, fault_bits: u64, day_pv_kwh: f32, day_load_kwh: f32, day_grid_import_kwh: f32, day_grid_export_kwh: f32, day_battery_charge_kwh: f32, day_battery_discharge_kwh: f32`.
  - `Reading::pv_power_w(&self) -> i32` (pv1 + pv2); `Reading::fault_codes(&self) -> Vec<String>`.
  - `registers::BLOCK1: (u16, u16) = (59, 58)`, `registers::BLOCK2: (u16, u16) = (150, 45)`.
  - `registers::decode(ts_ms: i64, b1: &[u16], b2: &[u16]) -> Result<Reading, DecodeError>`
  - `registers::DecodeError` (thiserror): `WrongLength { block: u8, got: usize }`, `Implausible(String)`.

Decoding rules (from the spec's register table): index into a block = `reg - block_start`. Signed fields cast raw `as i16`. Temperatures (90, 91, 182) = `(raw as f32 - 1000.0) / 10.0`. `fault_bits = r103 | r104<<16 | r105<<32 | r106<<48`; `fault_codes` = for each set bit `b`, `format!("F{:02}", b + 1)`. Plausibility: reject when `battery_soc > 100` or `battery_voltage < 30.0 || > 70.0`.

- [ ] **Step 1: Write failing tests in `src/registers.rs`** using a helper `fn blocks() -> (Vec<u16>, Vec<u16>)` that returns a plausible baseline (soc 78, battery voltage raw 5260) and a `set(&mut b, reg, raw)` helper.

```rust
#[test] fn decodes_scaled_and_signed_values() {
    let (mut b1, mut b2) = blocks();
    set2(&mut b2, 169, 0xFF9C);  // grid power -100 W
    set2(&mut b2, 182, 1245);    // battery temp 24.5 °C
    set2(&mut b2, 183, 5260);    // 52.60 V
    set2(&mut b2, 184, 78);
    set2(&mut b2, 190, 0xF880);  // battery power -1920 W
    set2(&mut b2, 194, 1);
    set1(&mut b1, 79, 5000);     // 50.00 Hz
    set1(&mut b1, 108, 184);     // 18.4 kWh
    let r = decode(1_000, &b1, &b2).unwrap();
    assert_eq!(r.grid_power_w, -100);
    assert!((r.battery_temp_c - 24.5).abs() < 1e-4);
    assert!((r.battery_voltage - 52.6).abs() < 1e-4);
    assert_eq!(r.battery_soc, 78);
    assert_eq!(r.battery_power_w, -1920);
    assert!(r.grid_connected);
    assert!((r.grid_frequency - 50.0).abs() < 1e-4);
    assert!((r.day_pv_kwh - 18.4).abs() < 1e-4);
}
#[test] fn fault_word_maps_to_codes() {
    let (mut b1, b2) = blocks();
    set1(&mut b1, 104, 0x0001);
    set1(&mut b1, 103, 0x0002);
    let r = decode(0, &b1, &b2).unwrap();
    assert_eq!(r.fault_codes(), vec!["F02", "F17"]);
}
#[test] fn wrong_length_is_error() {
    let (b1, b2) = blocks();
    assert!(matches!(decode(0, &b1[..10], &b2), Err(DecodeError::WrongLength { block: 1, got: 10 })));
}
#[test] fn implausible_soc_rejected() {
    let (b1, mut b2) = blocks(); set2(&mut b2, 184, 255);
    assert!(matches!(decode(0, &b1, &b2), Err(DecodeError::Implausible(_))));
}
#[test] fn zero_battery_voltage_rejected() {
    let (b1, mut b2) = blocks(); set2(&mut b2, 183, 0);
    assert!(matches!(decode(0, &b1, &b2), Err(DecodeError::Implausible(_))));
}
```

- [ ] **Step 2: Run `cargo test registers` — expect FAIL.**
- [ ] **Step 3: Implement `Reading` and `decode` per the rules above.**
- [ ] **Step 4: Run `cargo test registers` — expect PASS.**
- [ ] **Step 5: Commit** — `feat: decode Sunsynk single-phase registers`.

---

### Task 3: Sources (Modbus, simulator) and `probe`

**Files:**
- Create: `src/source/mod.rs`, `src/source/modbus.rs`, `src/source/sim.rs`
- Modify: `src/main.rs`

**Interfaces:**
- Consumes: `SerialConfig`, `registers::{BLOCK1, BLOCK2, decode}`, `Reading`.
- Produces:
  - `source::Source` enum: `Modbus(ModbusSource)`, `Sim(SimSource)`, `#[cfg(test)] Scripted(VecDeque<anyhow::Result<Reading>>)`.
  - `Source::from_config(cfg: &SerialConfig) -> anyhow::Result<Source>` (`"simulate"` → Sim).
  - `async fn Source::read(&mut self) -> anyhow::Result<Reading>`
  - `async fn Source::reconnect(&mut self) -> anyhow::Result<()>` (no-op for Sim/Scripted)
  - `sim::SimSource::reading_at(t_s: f64, ts_ms: i64) -> Reading` — pure function of seconds since sim start.
  - CLI: `sunsynk-monitor [--config PATH] [run]` and `sunsynk-monitor [--config PATH] probe` (clap; default config path `/etc/sunsynk-monitor/config.toml`). `probe` reads both blocks once and prints raw registers (reg number + hex + decimal) and the decoded `Reading` as pretty JSON; exits non-zero on error with the error text.

ModbusSource: open with `tokio_serial::new(port, baud)` (8N1, no flow control), `tokio_modbus::client::rtu::attach_slave(stream, Slave(slave_id))`; each read wraps `read_holding_registers(start, count)` in `tokio::time::timeout(timeout_ms)`; flatten the nested Modbus exception result into `anyhow` errors.

Simulator scenario (20-minute cycle, `c = t_s % 1200`): grid down for `c ∈ [300, 480)`; SOC = 60 at c=0, falls linearly to 40 at c=600, rises back to 60 at c=1200; PV = 3000 W × sin bell over the cycle; load ≈ 1500 W with a 4000 W spike for `c ∈ [700, 720)`; battery power = load − pv − grid (sign: + discharge); all other fields plausible constants.

- [ ] **Step 1: Write failing tests in `src/source/sim.rs`**

```rust
#[test] fn sim_grid_outage_window() {
    assert!(SimSource::reading_at(299.0, 0).grid_connected);
    assert!(!SimSource::reading_at(300.0, 0).grid_connected);
    assert!(SimSource::reading_at(480.0, 0).grid_connected);
}
#[test] fn sim_soc_crosses_50_down_and_up() {
    assert!(SimSource::reading_at(200.0, 0).battery_soc > 50);
    assert!(SimSource::reading_at(400.0, 0).battery_soc <= 50);
    assert!(SimSource::reading_at(1100.0, 0).battery_soc >= 55);
}
#[test] fn sim_readings_are_plausible() {
    for t in (0..1200).step_by(7) {
        let r = SimSource::reading_at(t as f64, 0);
        assert!(r.battery_soc <= 100 && (30.0..=70.0).contains(&r.battery_voltage));
    }
}
```

- [ ] **Step 2: Run `cargo test sim` — expect FAIL. Step 3: Implement sources and `probe`. Step 4: `cargo test` — expect PASS.**
- [ ] **Step 5: Verify probe against the simulator:** `cargo run -- --config <tmp toml with port="simulate"> probe` — expect pretty JSON with `battery_soc` and exit 0. With `port="/dev/ttyUSB0"` and nothing wired, expect a timeout error and non-zero exit (not a hang).
- [ ] **Step 6: Commit** — `feat: modbus and simulated sources, probe command`.

---

### Task 4: Hardware bring-up spike (needs the user — can run in parallel with Tasks 5–14)

**Files:**
- Create: `docs/hardware.md`
- Possibly modify: `src/source/modbus.rs`, `src/config.rs`, `deploy/` (only if the findings require it)

Facts already established: UPort 1150 = USB `110a:1150`, bound by in-kernel `ti_usb_3410_5052`, appears as `/dev/ttyUSB0`, USB serial number string is empty (udev rule must match vendor/product, not serial). The mainline driver may leave the 1150 in RS-232 mode.

- [ ] **Step 1: Establish how to put the 1150 into RS-485 2-wire mode on this kernel.** Check, in this order, and stop at the first that works: (a) the mainline driver source for the running kernel (`ti_usb_3410_5052.c`: UART mode handling, `TIOCSRS485` / `rs485_config` support); (b) Moxa's Linux driver/utility for UPort 1100 series (sets interface with its own tool); (c) any persisting mechanism (udev `RUN+=` or a systemd `ExecStartPre=`). Record the exact command and how it survives replug/reboot in `docs/hardware.md`.
- [ ] **Step 2: Ask the user to wire** UPort terminal block D+/D− (and GND) to the inverter's **RS-485** port (not the BMS port), per the inverter manual's pinout; record the pinout used in `docs/hardware.md`.
- [ ] **Step 3: Run `probe` against the inverter.** Expected: exit 0, decoded values. If timeout: swap A/B, check slave ID/baud in inverter settings, re-check mode.
- [ ] **Step 4: Validate against the inverter screen with the user:** battery SOC, battery voltage, battery temp (confirms the −1000 offset), PV1/PV2 W, load W, grid V/Hz, and the **sign of battery power while charging and while discharging** and of grid power while importing. If any sign/offset differs from the spec, fix `registers.rs` and its tests, and update the spec table.
- [ ] **Step 5: Commit** — `docs: RS-485 bring-up notes` (plus any decoding fixes).

This task's outcome gates calling the project done (Task 15 Step 4), not the other tasks.

---

### Task 5: Poller and hub

**Files:**
- Create: `src/poller.rs`

**Interfaces:**
- Consumes: `Source`, `Reading`.
- Produces:
  - `#[derive(Clone, Debug, Serialize)] pub struct CommsStatus { pub ok: bool, pub last_ok_ms: Option<i64>, pub failing_since_ms: Option<i64>, pub last_error: Option<String> }`
  - `#[derive(Clone, Debug, Serialize)] pub struct Tick { pub ts_ms: i64, pub reading: Option<Reading>, pub comms: CommsStatus }` — emitted for **every** poll attempt (success or failure).
  - `pub struct Hub { pub tx: broadcast::Sender<Tick>, pub latest: watch::Receiver<Option<Tick>> }`; `Hub::new() -> (Hub, HubWriter)` (capacity 64).
  - `pub async fn run_poller(source: Source, interval: Duration, writer: HubWriter, now_ms: impl Fn() -> i64)`

Behaviour: interval with `MissedTickBehavior::Skip`; on error, emit a failing Tick, then after ≥ 3 consecutive failures call `reconnect()` with backoff (1 s, 2 s, 5 s, capped at 5 s) without blocking tick emission for more than one interval. `failing_since_ms` is set at the first failure and cleared on success.

- [ ] **Step 1: Failing tests (tokio `start_paused = true`) using `Source::Scripted`:**
  - `emits_one_tick_per_attempt`: 3 Ok readings → 3 ticks, all `comms.ok`.
  - `failure_sets_failing_since_and_success_clears_it`: Ok, Err, Err, Ok → tick 2 and 3 have `failing_since_ms == Some(t2)`, tick 4 `ok && failing_since_ms.is_none()`, `last_ok_ms` advances only on Ok.
  - `replug_recovers`: Ok, Err×5, Ok → poller still running, final tick ok (Review Focus #2).
- [ ] **Step 2: `cargo test poller` FAIL → Step 3: implement → Step 4: PASS.**
- [ ] **Step 5: Commit** — `feat: poller with comms status`.

---

### Task 6: 30-second aggregator

**Files:**
- Create: `src/aggregate.rs`

**Interfaces:**
- Consumes: `Reading`.
- Produces:
  - `#[derive(Clone, Debug, PartialEq, Serialize)] pub struct Sample { pub ts: i64, pub n: u32, pub pv1_w: f32, pub pv2_w: f32, pub pv_w: f32, pub load_w: f32, pub grid_w: f32, pub battery_w: f32, pub inverter_w: f32, pub soc: u8, pub battery_v: f32, pub battery_temp_c: f32, pub grid_v: f32, pub grid_hz: f32, pub grid_connected: bool, pub inverter_state: u16, pub dc_temp_c: f32, pub radiator_temp_c: f32, pub fault_bits: u64, pub day_pv_kwh: f32, pub day_load_kwh: f32, pub day_grid_import_kwh: f32, pub day_grid_export_kwh: f32, pub day_battery_charge_kwh: f32, pub day_battery_discharge_kwh: f32 }`
  - `Aggregator::new(window_s: u32)`; `fn push(&mut self, r: &Reading) -> Option<Sample>`.

Windows are aligned to wall-clock multiples of `window_s`: a reading with `ts_s = ts_ms/1000` belongs to window ending `(ts_s / window_s + 1) * window_s`. When a reading belongs to a different window than the open one (later **or earlier**), the open window is closed and returned, and a new one starts. Averaged: pv1, pv2, pv (pv1+pv2), load, grid, battery, inverter; everything else is the latest reading's value.

- [ ] **Step 1: Failing tests:**
  - `averages_power_over_window`: readings at ts_s 0..=29 with load 1000 except ts 10 = 4000, then one at ts 30 → returns `Sample { ts: 30, n: 30, load_w: 1100.0, .. }`.
  - `latest_values_are_last_in_window`: soc 60 at ts 0, 59 at ts 29 → sample soc 59.
  - `empty_windows_are_skipped`: readings at ts 5 and ts 95 → push(95) returns sample ts 30; nothing for 60 or 90.
  - `clock_going_backwards_closes_window` (Review Focus #5): readings at ts 40 then ts 10 → second push returns the ts-60 sample, no panic.
- [ ] **Step 2 FAIL → Step 3 implement → Step 4 PASS → Step 5: Commit** — `feat: 30s aggregator`.

---

### Task 7: SQLite store

**Files:**
- Create: `src/store.rs`, `src/event.rs`

**Interfaces:**
- Consumes: `Sample`.
- Produces:
  - `event::EventKind` (serde `snake_case`): `GridLost, GridRestored, SocBelow, SocAbove, FaultSet, FaultCleared, CommsLost, CommsRestored`.
  - `#[derive(Clone, Debug, PartialEq, Serialize)] pub struct Event { pub id: Option<i64>, pub ts_ms: i64, pub kind: EventKind, pub message: String, pub data: serde_json::Value }`
  - `Store` (`Clone`, wraps `Arc<Mutex<rusqlite::Connection>>`): `open(path: &Path) -> anyhow::Result<Store>` (creates parent dir, `journal_mode=WAL`, migrations via `PRAGMA user_version`); `insert_sample(&self, &Sample)`; `insert_event(&self, &Event) -> anyhow::Result<i64>`; `history(&self, from: i64, to: i64, max_points: usize) -> anyhow::Result<Vec<Sample>>`; `events(&self, from_ms: i64, to_ms: i64) -> anyhow::Result<Vec<Event>>`. All sync; callers use `spawn_blocking`.

Schema: `samples(ts INTEGER PRIMARY KEY, …one column per Sample field…)` with `INSERT OR REPLACE`; `events(id INTEGER PRIMARY KEY AUTOINCREMENT, ts_ms INTEGER NOT NULL, kind TEXT NOT NULL, message TEXT NOT NULL, data TEXT NOT NULL)` + index on `ts_ms`. `history` returns raw rows when `(to-from)/30 <= max_points`, otherwise buckets of `ceil((to-from)/max_points/30)*30` seconds: `AVG` for float fields, `MAX` for `ts`, day_* counters and `fault_bits`, `MIN(grid_connected)` (so any outage in a bucket shows), latest-in-bucket is not required.

- [ ] **Step 1: Failing tests (tempfile DB):**
  - `roundtrip_sample` and `roundtrip_event` (data JSON preserved, kind stored as `"grid_lost"`).
  - `duplicate_ts_replaces` (Review Focus #5): insert ts 30 twice with different soc → one row, second soc.
  - `history_downsamples`: 2880 rows (24 h) with `max_points = 500` → `len() <= 500` and every `ts` within range; with `max_points = 5000` → 2880 rows.
  - `history_bucket_keeps_outage`: a bucket containing one `grid_connected=false` row reports false.
  - `reopen_is_idempotent`: open twice on the same file → no migration error.
- [ ] **Step 2 FAIL → Step 3 implement → Step 4 PASS → Step 5: Commit** — `feat: sqlite store`.

---

### Task 8: Alert engine

**Files:**
- Create: `src/alerts.rs`

**Interfaces:**
- Consumes: `Tick`, `AlertsConfig`, `Event`, `EventKind`.
- Produces: `AlertEngine::new(cfg: AlertsConfig) -> Self`; `fn on_tick(&mut self, tick: &Tick) -> Vec<Event>`; `pub fn format_duration(secs: i64) -> String` (`"45s"`, `"12m"`, `"2h 28m"`, `"1d 3h"`).

Rules (all times from `tick.ts_ms`):
- **Initialisation:** the first tick with a reading sets grid/SOC/fault state silently. A SOC threshold the battery is already at or below starts disarmed.
- **Grid:** a changed `grid_connected` must persist for `grid_debounce_s` before firing. `GridLost` message `"⚡ Grid lost"`; `GridRestored` message `"✅ Grid restored after {format_duration}"`, where duration runs from the first tick of the outage (not the debounced moment). `data` includes `outage_s`.
- **SOC:** for each threshold `t`: armed and `soc <= t` → `SocBelow` (`"🔋 Battery at {soc}% (below {t}%)"`), disarm; disarmed and `soc >= t + hysteresis` → re-arm and, if `soc_notify_recovery`, `SocAbove` (`"🔋 Battery back above {t}% ({soc}%)"`). Multiple thresholds can fire on one tick.
- **Faults** (if enabled): new codes appearing → `FaultSet` listing the new codes; fault word returning to 0 from non-zero → `FaultCleared`.
- **Comms:** tick with `comms.ok == false` and no good reading for `> comms_lost_after_s` (measured from last good reading, or from engine start if none yet) → `CommsLost` once; next ok tick after that → `CommsRestored` with duration. Ticks without a reading leave grid/SOC/fault state untouched.

- [ ] **Step 1: Failing tests** (helper builds ticks at 1 s spacing):
  - `no_alert_on_startup_state`: first tick grid down, SOC 15, fault set → `[]`.
  - `grid_lost_after_debounce`: up ×10, down ×4 → nothing; 5th down tick → one `GridLost`.
  - `grid_flap_is_ignored`: down ×3, up, down ×3, up ×10 → `[]`.
  - `grid_restored_reports_duration`: down from t=100 s to t=8980 s then up ×5 → `GridRestored` message contains `"2h 28m"`.
  - `soc_below_and_hysteresis`: 51, 50 → `SocBelow(50)`; 49, 51, 54 → nothing; 55 → `SocAbove(50)`; 50 → `SocBelow(50)` again.
  - `soc_jump_fires_multiple`: 60 → 15 → `SocBelow` for 50 and 20.
  - `startup_below_threshold_then_recovery`: first tick 45, then 55 → `SocAbove(50)` only.
  - `fault_set_and_cleared`: 0 → F17 → `FaultSet` "F17"; → 0 → `FaultCleared`.
  - `comms_lost_once_and_restored` (Review Focus #2): ok tick, then failing ticks for 61 s → exactly one `CommsLost`; more failing → nothing; ok → `CommsRestored`.
  - `comms_failing_from_start`: no reading ever, 61 s of failing ticks → `CommsLost`.
  - `format_duration_cases`: 45→"45s", 720→"12m", 8880→"2h 28m", 97200→"1d 3h".
- [ ] **Step 2 FAIL → Step 3 implement → Step 4 PASS → Step 5: Commit** — `feat: alert engine`.

---

### Task 9: Discord notifier

**Files:**
- Create: `src/discord.rs`

**Interfaces:**
- Consumes: `Event`, `EventKind`.
- Produces: `pub fn embed_for(e: &Event) -> serde_json::Value` (webhook body `{"embeds":[{"title","description","color","timestamp"}]}`); `DiscordNotifier::spawn(webhook_url: Option<String>) -> DiscordHandle`; `DiscordHandle::notify(&self, e: Event)` — non-blocking `try_send` into an mpsc(100); full queue or no URL → log at warn and drop.

Colours: red `0xE74C3C` for `GridLost, FaultSet, CommsLost`; green `0x2ECC71` for `GridRestored, FaultCleared, CommsRestored, SocAbove`; amber `0xF39C12` for `SocBelow`. Title = message; timestamp RFC 3339 from `ts_ms`. Sending: up to 4 attempts with 2 s/4 s/8 s backoff; on HTTP 429 wait `retry_after` from the JSON body; 2xx = success; give up after the last attempt with an error log.

- [ ] **Step 1: Failing tests:**
  - `embed_colours_and_title`: GridLost → color 15158332, title "⚡ Grid lost"; SocBelow → 15965202.
  - `retries_then_succeeds` (wiremock, tokio paused time): 500 then 204 → exactly 2 requests received.
  - `notify_never_blocks_when_endpoint_dead` (Review Focus #3): URL pointing at an unroutable/closed port; 200 `notify` calls return immediately (whole loop < 50 ms).
- [ ] **Step 2 FAIL → Step 3 implement → Step 4 PASS → Step 5: Commit** — `feat: discord webhook notifier`.

---

### Task 10: Web API, SSE, embedded UI

**Files:**
- Create: `src/web.rs`

**Interfaces:**
- Consumes: `Hub`, `Store`, `Tick`, `Sample`, `Event`.
- Produces: `pub fn router(state: AppState) -> axum::Router`; `#[derive(Clone)] pub struct AppState { pub hub_tx: broadcast::Sender<Tick>, pub latest: watch::Receiver<Option<Tick>>, pub store: Store }`.

Routes:
- `GET /api/latest` → 200 JSON `Tick`, or 200 `null` before the first tick.
- `GET /api/live` → SSE; each Tick sent as `event: tick`, `data: <Tick JSON>`; first message is the latest tick if any; keep-alive every 15 s; on broadcast `Lagged`, skip and continue.
- `GET /api/history?from=<unix s>&to=<unix s>&max_points=<n, default 2000, max 5000>` → JSON `[Sample]`; defaults to the last 24 h; `from >= to` → 400.
- `GET /api/events?from=<ms>&to=<ms>` → JSON `[Event]`; defaults to the last 24 h; `from >= to` → 400.
- Everything else: files from rust-embed `#[folder = "web/dist"]` with correct content-type; unknown non-`/api` path → `index.html`; unknown `/api/*` → 404.

- [ ] **Step 1: Failing tests** (`tower::ServiceExt::oneshot`, temp Store):
  - `latest_null_before_first_tick`, `latest_returns_tick`.
  - `history_rejects_inverted_range` → 400; `history_returns_samples` after inserting 3 samples.
  - `events_returns_inserted_event`.
  - `live_streams_tick`: subscribe, send a Tick on `hub_tx`, read the body stream until a chunk containing `event: tick`.
  - `unknown_api_is_404`.
- [ ] **Step 2 FAIL → Step 3 implement → Step 4 PASS → Step 5: Commit** — `feat: http api and sse`.

---

### Task 11: App wiring and end-to-end test

**Files:**
- Create: `src/app.rs`, `tests/app_integration.rs`, `src/lib.rs` (declares all modules so the integration test can use them; `main.rs` uses the lib crate)
- Modify: `src/main.rs` (`run` calls `app::run`)

**Interfaces:**
- Produces: `pub async fn run(cfg: Config, shutdown: impl Future<Output=()>) -> anyhow::Result<std::net::SocketAddr>`-style entry. The implementer may split it into `start(cfg) -> RunningApp { addr, handle }` for testability; the integration test needs the bound address and a way to stop it.

Wiring: open Store → build Source → spawn `run_poller` → spawn aggregator task (subscribe; on `Some(sample)` → `spawn_blocking(insert_sample)`; DB errors logged, never fatal) → spawn alert task (subscribe → `on_tick` → for each event `insert_event` then `discord.notify`) → bind HTTP. Ctrl-C/SIGTERM shuts down. Log startup config (with the webhook URL masked).

- [ ] **Step 1: Failing integration test** `simulator_end_to_end`: config with `port="simulate"`, `interval_ms=100`, `store_every_s=1`, temp DB, `bind="127.0.0.1:0"`; start; after 2.5 s: `GET /api/latest` has `reading.battery_soc`, `GET /api/history?from=0&to=<now+10>` returns ≥ 1 sample; shut down cleanly.
- [ ] **Step 2 FAIL → Step 3 implement → Step 4 `cargo test` (all) PASS.**
- [ ] **Step 5: Manual:** `cargo run -- --config <sim config> run`, then `curl -N localhost:8080/api/live` shows a tick per second.
- [ ] **Step 6: Commit** — `feat: wire up app`.

---

### Task 12: Frontend scaffold, live data, helpers

**Files:**
- Create: `web/` via `npm create vite@latest web -- --template svelte-ts`; add `uplot`, `vitest`.
- Create: `web/src/lib/types.ts`, `web/src/lib/api.ts`, `web/src/lib/live.svelte.ts`, `web/src/lib/format.ts`, `web/src/lib/flow.ts`, `web/src/lib/*.test.ts`
- Modify: `web/vite.config.ts` (dev proxy `/api` → `http://localhost:8080`)

**Interfaces:**
- Consumes: JSON shapes of `Tick`, `Reading`, `Sample`, `Event` from Tasks 2/5/6/7 (mirror them in `types.ts`, same snake_case names).
- Produces:
  - `live` (Svelte 5 runes module): `live.tick: Tick | null`, `live.connected: boolean`, `live.lastTickAt: number | null`; starts an `EventSource('/api/live')`, which reconnects on its own; `connected` false on `error`.
  - `api.history(from: number, to: number): Promise<Sample[]>`, `api.events(fromMs: number, toMs: number): Promise<Event[]>`.
  - `format.power(w: number): string` — `|w| < 1000` → `"870 W"`, else `"3.84 kW"`; `format.kwh(x)` → `"18.4 kWh"`; `format.ago(ms)`.
  - `isStale(lastTickAt: number | null, now: number, readingOk: boolean): boolean` — true if no tick for > 5000 ms or the latest tick has no reading.
  - `flows(r: Reading): { pv: Flow, battery: Flow, grid: Flow, load: Flow }` where `Flow = { dir: 'in' | 'out' | 'idle', w: number }` relative to the inverter; idle when `|w| < 20`. PV in when > 0; battery `battery_power_w > 0` → in (discharging), `< 0` → out (charging); grid `> 0` → in (import), `< 0` → out (export); load out.
  - `outagePeriods(events: Event[], fromMs: number, toMs: number): [number, number][]` — pairs `grid_lost`→`grid_restored`; an unclosed loss extends to `toMs`; a restore without a prior loss in range starts at `fromMs`.

- [ ] **Step 1: Failing vitest tests** for `format.power` (870 → "870 W", 3840 → "3.84 kW", −1920 → "1.92 kW"), `isStale` (4 s → false, 6 s → true, null → true, `readingOk=false` → true: Review Focus #4), `flows` (charging battery = out, import = in, 10 W = idle), and `outagePeriods` (closed pair, open-ended loss, restore-only).
- [ ] **Step 2: `npm test` FAIL → Step 3 implement → Step 4 PASS.**
- [ ] **Step 5: `npm run build` produces `web/dist/index.html`; `cargo build` embeds it; opening `http://localhost:8080` serves the placeholder app.**
- [ ] **Step 6: Commit** — `feat: frontend scaffold and live data`.

---

### Task 13: Dashboard top section (power flow, tiles, status)

**Files:**
- Create: `web/src/components/StatusBar.svelte`, `PowerFlow.svelte`, `TodayTiles.svelte`, `web/src/app.css`
- Modify: `web/src/App.svelte`

**Interfaces:**
- Consumes: `live`, `flows`, `format`, `isStale`.

Invoke the `frontend-design:frontend-design` skill before styling. Follow mockup A in `.superpowers/mockups/dashboard-directions.html` (colours: PV `#f5b301`, battery `#22c55e`, grid `#60a5fa`, load `#c084fc`, bad `#ef4444`; bg `#0b0f14`; Inter + JetBrains Mono for numbers).
- **StatusBar:** name; pill "● Grid connected" (green) / "● Grid DOWN · hh:mm:ss" (red, timer from the most recent `grid_lost` event or the first tick seen with grid down); "updated Ns ago" that turns red when `isStale`.
- **PowerFlow:** SVG with inverter centre and four nodes; animated dashed lines whose direction follows `flows()`; idle lines dimmed and not animated; animation speed scales with `|w|` (clamped); node labels: PV total + PV1/PV2, battery W + SOC% + V, home W, grid W + V/Hz. `prefers-reduced-motion` disables animation.
- **TodayTiles:** solar, home, grid import, grid export, battery charged, battery discharged from `day_*`.
- Layout: two columns ≥ 900 px, stacked below; no horizontal scroll at 360 px.

- [ ] **Step 1: Implement components.**
- [ ] **Step 2: Verify visually** with the simulator backend: `cargo run -- --config <sim> run` + `npm run dev`; check (screenshot via the `run` skill or browser) at 1280 px and 375 px: flows animate, numbers update each second; during the sim outage (minutes 5–8 of each 20-min cycle) the pill turns red with a timer; stopping the backend turns "updated" red within ~6 s and recovers when restarted.
- [ ] **Step 3: Commit** — `feat: power flow dashboard`.

---

### Task 14: Timeline and event log

**Files:**
- Create: `web/src/components/Timeline.svelte`, `EventLog.svelte`
- Modify: `web/src/App.svelte`

**Interfaces:**
- Consumes: `api.history`, `api.events`, `outagePeriods`, `live`.

- **Timeline:** range tabs Today (local midnight → now) / 24h / 7d / 30d / Custom (two `datetime-local` inputs). uPlot chart: solar, home, grid (W, left axis) and SOC (%, right axis 0–100, dashed); outage periods drawn as red translucent bands (uPlot draw hook); drag-to-zoom with a reset button; legend with live cursor values. On Today/24h, append each live tick's values (1 s points) to the series. Refetch on range change. Resizes with its container.
- **EventLog:** events for the visible range, newest first: time, coloured icon by kind, message. New events arriving while open: refetch events when a tick shows `grid_connected` or SOC threshold changes, or simply poll `/api/events` every 30 s (implementer's choice).

- [ ] **Step 1: Implement.**
- [ ] **Step 2: Verify** with the simulator running ≥ 25 min (or a DB seeded by running the sim with `store_every_s=1`): outage bands line up with `grid_lost`/`grid_restored` in the event log; 7d/30d ranges load in < 1 s (server downsampling); zoom and reset work; layout fine at 375 px.
- [ ] **Step 3: Commit** — `feat: timeline and event log`.

---

### Task 15: Packaging, service, install, final verification

**Files:**
- Create: `Makefile`, `deploy/sunsynk-monitor.service`, `deploy/99-sunsynk.rules`, `README.md`

- `Makefile`: `web` (`cd web && npm ci && npm run build`), `build` (`web` then `cargo build --release`), `test` (`cargo test && cd web && npm test`), `install` (needs sudo: copy binary to `/usr/local/bin/`, unit to `/etc/systemd/system/`, udev rule to `/etc/udev/rules.d/`, example config to `/etc/sunsynk-monitor/config.toml` if absent; create system user `sunsynk` in `dialout`).
- udev: `SUBSYSTEM=="tty", ATTRS{idVendor}=="110a", ATTRS{idProduct}=="1150", SYMLINK+="sunsynk", GROUP="dialout", MODE="0660"` plus the RS-485 mode command from `docs/hardware.md` if it belongs in udev. Config example uses `port = "/dev/sunsynk"`.
- systemd: `User=sunsynk`, `SupplementaryGroups=dialout`, `StateDirectory=sunsynk-monitor`, `ExecStart=/usr/local/bin/sunsynk-monitor --config /etc/sunsynk-monitor/config.toml run`, `Restart=always`, `RestartSec=5`, plus any `ExecStartPre=` from `docs/hardware.md`.
- README: prerequisites, wiring (link `docs/hardware.md`), build, install, config incl. Discord webhook creation, `probe`, troubleshooting.

- [ ] **Step 1: Write files; `make test` passes; `make build` succeeds.**
- [ ] **Step 2: User runs `! sudo make install`, edits the webhook into the config, `! sudo systemctl enable --now sunsynk-monitor`.**
- [ ] **Step 3: Verify:** `systemctl status sunsynk-monitor` active; `journalctl -u sunsynk-monitor` shows ticks without errors; dashboard reachable from another device on the LAN; after 60 s a row exists in `samples`.
- [ ] **Step 4: Live checks with the user (requires Task 4 done):** values match the inverter screen; unplug the UPort for > 60 s → Discord "comms lost", replug → "comms restored"; a test Discord message arrives (e.g. temporarily set `soc_thresholds` above current SOC and restart, then restore). Grid-loss is verified opportunistically at the next real outage (or by flipping the inverter's grid breaker if the user chooses to).
- [ ] **Step 5: Commit** — `chore: packaging and service`.

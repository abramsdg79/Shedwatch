# Sunsynk Monitor — Design

Date: 2026-11-13
Status: Ready for approval (builder check done)

## Intent

A self-hosted monitor for a **Sunsynk-5K-SG01LP1** (single-phase 5 kW hybrid, 48 V low-voltage battery) at home. It reads the inverter continuously, keeps a long-term history, shows a polished live dashboard on the home network, and posts to Discord when things that matter happen (grid drops/returns, battery hits thresholds). Primary motivation: knowing about grid outages and battery state without walking to the inverter, and seeing how the system behaves over a day.

## Goals

- Read the inverter every **1 second**, continuously, over RS-485 (Modbus RTU).
- Persist one row to **SQLite every 30 seconds** (power values averaged over the window, state values as latest).
- Serve a polished web dashboard that updates live every second.
- Send **Discord** notifications for grid loss/restore, battery SOC thresholds, inverter faults, and loss of communication with the inverter.
- Run as a single binary on this Linux PC, started on boot by systemd.

## Non-goals (for now)

- **Writing** any inverter setting. The program is strictly read-only: it only issues Modbus function 0x03 (read holding registers). No code path issues writes.
- Authentication. Dashboard is home-network only; remote access is via Tailscale (user-managed).
- Multiple inverters, three-phase models, other brands.
- Home Assistant / MQTT integration.

## Anti-goals (failure even if it "works")

- Alert spam: repeated notifications while a value hovers near a threshold, or a flood of alerts after a restart.
- A dashboard that silently shows stale numbers when readings have stopped.
- Anything that could change inverter behaviour.

## Constraints

- **Hardware:** Moxa UPort 1150 (USB → RS-232/422/485), USB ID `110a:1150`. Verified on this PC: bound by the in-kernel **`ti_usb_3410_5052`** driver (firmware loads), appears as `/dev/ttyUSB0` (`root:dialout`). Not yet wired to the inverter; the link is **unproven**.
- **RS-485 mode is an open hardware question.** The mainline driver may default the 1150 to RS-232; how to put it into RS-485 2-wire mode (driver ioctl/`TIOCSRS485`, Moxa's own driver/tool, or otherwise) and make that survive replug/reboot must be established in the first bring-up step, before anything is built on top.
- The user (`dale`) is **not in `dialout`**; the service user must be, and the user should be added for `--probe` during development.
- **Power:** this PC and the router run from the inverter's backup output, so they stay up during grid outages; grid-loss alerts are sent live. No "catch-up after reboot" logic is needed.
- **Battery:** lithium with BMS; the inverter's SOC is accurate, so plain threshold + hysteresis is sufficient (no smoothing).
- **Bus:** no Wi-Fi dongle or other Modbus master is connected; which inverter RS-485 port to use (vs. the BMS port) is confirmed during bring-up wiring.
- **Bus:** Modbus RTU, default 9600 8N1, slave ID 1 (all configurable). RS-485 is single-master: this program is the only reader.
- **Host:** this Linux PC (x86_64). Rust and Node.js are **not yet installed**; Node is needed only at build time.
- No git repo exists yet.

## Approaches considered

1. **Single Rust binary with a Svelte frontend embedded** — *chosen*. One process owns the serial port, polls at 1 Hz, writes SQLite, serves the UI and a live stream, sends Discord webhooks. The Svelte app is compiled at build time and embedded in the binary. Polished UI, one file to deploy.
2. Rust binary with hand-written HTML/JS — no Node at all, but slower to reach "polished" and harder to grow.
3. Rust collector + Grafana — little UI work, but a second service to run and a less tailored live view.
4. Rust API + separately deployed SPA — two artifacts to deploy for no real benefit at this size.

An earlier idea of adapting the poll rate to whether anyone is viewing was dropped: polling at a constant 1 s is simpler and gives 1-second alert latency.

## Architecture

```
/dev/ttyUSB0 ──► Poller task (1 Hz, Modbus RTU, read-only)
                    │  Reading { ts, values… }
                    ▼
            tokio::sync::watch / broadcast
          ┌─────────┼──────────────┬───────────────┐
          ▼         ▼              ▼               ▼
     Aggregator  Alert engine   Web: SSE/WS     Web: "latest"
     (30 s →     (rules →       live stream      snapshot API
      SQLite)     events table   to browsers
                  + Discord)
                                 axum HTTP server
                                 ├─ embedded Svelte UI
                                 ├─ /api/live    (stream, 1 Hz)
                                 ├─ /api/latest
                                 ├─ /api/history?from&to
                                 └─ /api/events?from&to
```

Rust crates (builder may substitute equivalents): `tokio`, `tokio-serial`, `tokio-modbus` (RTU client), `axum`, `rusqlite` (bundled) or `sqlx`, `reqwest` (Discord webhook), `serde`/`toml` (config), `rust-embed` (UI assets), `tracing`.

### Poller

- Each tick reads two contiguous blocks of holding registers (function 0x03):
  - **Block 1: 59–116** (58 regs) — state, daily/total energy, temperatures, faults, PV V/I.
  - **Block 2: 150–194** (45 regs) — grid/inverter V/F/P, load, battery, PV power, grid-connected flag.
- At 9600 baud that's ~0.25–0.35 s per cycle; fits in 1 s.
- If a cycle overruns or errors, skip ticks rather than queue (`MissedTickBehavior::Skip`). Per-request timeout ~500 ms.
- On serial errors, back off and reopen the port; keep retrying forever. Publish a "comms status" (ok / failing since T) alongside readings.

### Register map (single-phase; from the kellerza/sunsynk definitions)

Scaling: `value = raw × scale`; "signed" means interpret raw as i16.

| Field | Reg | Scale | Signed | Notes |
|---|---|---|---|---|
| inverter_state | 59 | — | | 0 standby, 1 self-test, 2 normal, 3 alarm, 4 fault |
| day_battery_charge_kwh | 70 | 0.1 | | |
| day_battery_discharge_kwh | 71 | 0.1 | | |
| day_grid_import_kwh | 76 | 0.1 | | |
| day_grid_export_kwh | 77 | 0.1 | | |
| grid_frequency_hz | 79 | 0.01 | | |
| day_load_kwh | 84 | 0.1 | | |
| dc_transformer_temp_c | 90 | 0.1 | | raw has +1000 offset: (raw−1000)/10 |
| radiator_temp_c | 91 | 0.1 | | same offset |
| fault_bits | 103–106 | — | | 64-bit fault word |
| day_pv_kwh | 108 | 0.1 | | |
| pv1_voltage / pv1_current | 109 / 110 | 0.1 / 0.1 | | |
| pv2_voltage / pv2_current | 111 / 112 | 0.1 / 0.1 | | |
| grid_voltage | 150 | 0.1 | | |
| inverter_voltage | 154 | 0.1 | | |
| grid_power_w | 169 | 1 | yes | + import, − export |
| inverter_power_w | 175 | 1 | yes | |
| load_power_w | 178 | 1 | yes | |
| battery_temp_c | 182 | 0.1 | | (raw−1000)/10 |
| battery_voltage | 183 | 0.01 | | |
| battery_soc | 184 | 1 | | % |
| pv1_power_w / pv2_power_w | 186 / 187 | 1 | yes | |
| battery_power_w | 190 | 1 | yes | + discharge, − charge (sign to be confirmed on hardware) |
| battery_current_a | 191 | 0.01 | yes | |
| grid_connected | 194 | — | | 1 = connected |

Total-energy counters (63–64, 72–75, 78/80, 81–82, 85–86, 96–97) are in block 1 and may be stored too. Temperature offsets and power sign conventions **must be verified against the live inverter** during bring-up (see Bring-up).

### Aggregation & storage

SQLite file (default `/var/lib/sunsynk-monitor/sunsynk.db`), WAL mode.

- `samples` — one row per 30 s window: `ts` (window end, unix seconds), averaged power fields (pv1, pv2, pv_total, load, grid, battery, inverter), latest-value fields (soc, voltages, frequency, temperatures, daily counters, inverter_state, grid_connected), and `n` (number of good readings in the window). Windows with zero good readings are not written.
- `events` — `id, ts, kind, message, data_json` (grid_lost, grid_restored, soc_below, soc_above, fault_set, fault_cleared, comms_lost, comms_restored).
- Retention: keep forever (≈1 M rows/year, tens of MB). *(Builder's call; revisit if size matters.)*

### Alert engine

Evaluates every reading. Rules, each enabled/disabled and tuned in config:

- **Grid lost / restored** — on `grid_connected` change, debounced (must hold for N seconds, default 5). Restore message includes outage duration.
- **SOC thresholds** — list of thresholds (default `[50, 20]`). Fire "below X%" on crossing down; re-arm only after SOC ≥ X + hysteresis (default 5); optionally fire "back above X%" on recovery.
- **Fault** — fault word becomes non-zero / returns to zero; message includes fault code(s).
- **Comms lost / restored** — no good reading for > 60 s.

On startup, rule state is initialised from the first good reading **without firing** (no alert storm after restarts). Every fired alert is written to `events` and posted to Discord; Discord failures are retried with backoff and logged, but never block polling.

Discord: incoming **webhook URL** in config. Messages as embeds, colour-coded (red loss/fault, green restore, amber battery).

### Web / API

- `GET /` — embedded Svelte app.
- `GET /api/live` — Server-Sent Events, one message per reading (1 Hz) plus comms status.
- `GET /api/latest` — last reading as JSON.
- `GET /api/history?from=&to=` — samples, downsampled server-side to ≤ ~2000 points for wide ranges.
- `GET /api/events?from=&to=`.
- Binds `0.0.0.0:8080` by default (configurable). No auth.

### Dashboard (approved direction: "A + C")

Mockup reference: `.superpowers/mockups/dashboard-directions.html`.

- **Header:** name, grid status pill ("Grid connected" / "Grid DOWN · hh:mm:ss"), "updated Ns ago" indicator that turns red when stale (> 5 s).
- **Top (A):** animated power-flow diagram — Solar, Battery, Home, Grid around the inverter; dots flow in the direction of energy, speed/thickness hinting at magnitude; live values on each node (PV1/PV2 split, SOC & battery voltage, grid V/Hz). Beside it, today's tiles: solar, home, grid import, grid export, battery charged, battery discharged.
- **Below (C):** large zoomable timeline (Today / 24h / 7d / 30d / Custom) with solar, home, grid power and battery SOC (secondary axis); grid-down periods shaded red (derived from events). "Today" appends live data while open.
- **Event log:** list of events for the visible range.
- Dark theme, responsive down to phone width. Chart library: builder's choice (uPlot or ECharts suggested).

### Configuration

`/etc/sunsynk-monitor/config.toml`:

```toml
[serial]
port = "/dev/ttyUSB0"
baud = 9600
slave_id = 1
timeout_ms = 500

[poll]
interval_ms = 1000
store_every_s = 30

[storage]
path = "/var/lib/sunsynk-monitor/sunsynk.db"

[http]
bind = "0.0.0.0:8080"

[discord]
webhook_url = "https://discord.com/api/webhooks/..."

[alerts]
grid_debounce_s = 5
soc_thresholds = [50, 20]
soc_hysteresis = 5
soc_notify_recovery = true
faults = true
comms_lost_after_s = 60
```

### Deployment

- Build: `npm ci && npm run build` in `web/`, then `cargo build --release` (embeds `web/dist`). A `Makefile`/`justfile` wraps both.
- Install binary to `/usr/local/bin/sunsynk-monitor`; systemd unit runs as a dedicated user in the `dialout` group, `Restart=always`.
- Stable device path recommended: udev rule creating `/dev/sunsynk` for the UPort (by serial number).
- Prerequisites to install: Rust (rustup), Node.js LTS.

## Bring-up / verification

**Build order:** the first plan step is a hardware spike — get the UPort into RS-485 2-wire mode, wire it to the inverter's RS-485 (not BMS) port, and read a few registers with `--probe`. Everything else (simulator, UI, alerts) can proceed in parallel against the simulator, but nothing is called done until the probe reads real values.

- A `--probe` CLI mode that reads the two blocks once and prints decoded values, for checking wiring, slave ID, temperature offsets and sign conventions against the inverter's screen.
- Unit tests for register decoding, the 30 s aggregator, and every alert rule (crossing, hysteresis, debounce, no-fire-on-startup).
- A fake inverter source (config `serial.port = "simulate"`) producing plausible readings incl. a grid outage, so the UI and alerts can be developed without hardware.

## Decided by the user

- Rust backend; Svelte frontend embedded in the binary.
- Poll every 1 s always; store every 30 s; power values averaged, state values latest.
- Dashboard: A's power-flow on top, C's timeline and event log below.
- Read-only for now.
- Home network only, no auth; Tailscale for remote access.
- Runs on this Linux PC; PC and router are on the inverter's backup output.
- No Wi-Fi dongle on the inverter; lithium battery with BMS.
- Alerts: grid lost/restored, SOC 50% (and the proposed set below, unless the user objects).

## Builder's calls (marked so the user can check)

- Alert set beyond the user's examples: SOC 20%, fault set/clear, comms lost/restored; 5 s grid debounce; 5% hysteresis.
- Retention forever; SSE (not WebSocket) for live stream; port 8080.
- Register list and the two read blocks above.
- Simulator mode and `--probe` mode.
